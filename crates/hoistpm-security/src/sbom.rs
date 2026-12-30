//! CycloneDX 1.5 and SPDX 2.3 documents.

use hoistpm_lockfile::Lockfile;
use serde_json::{json, Value};

pub struct Component {
    pub name: String,
    pub version: String,
    pub license: Option<String>,
    pub resolved: Option<String>,
    pub integrity: Option<String>,
    pub dev: bool,
    pub optional: bool,
    pub depends_on: Vec<String>,
}

impl Component {
    pub fn id(&self) -> String {
        format!("{}@{}", self.name, self.version)
    }
    fn purl(&self) -> String {
        format!("pkg:npm/{}@{}", self.name.replace('@', "%40"), self.version)
    }
    /// `(algorithm, lowercase hex digest)`
    fn hash(&self) -> Option<(String, String)> {
        use base64_lite as b;
        let (a, d) = self.integrity.as_deref()?.split_whitespace().next()?.split_once('-')?;
        Some((a.to_uppercase(), hex::encode(b::decode(d)?)))
    }
}

/// Just enough base64 for integrity strings.
mod base64_lite {
    pub fn decode(s: &str) -> Option<Vec<u8>> {
        let (mut out, mut acc, mut n) = (vec![], 0u32, 0);
        for c in s.bytes().take_while(|c| *c != b'=') {
            let v = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".iter().position(|x| *x == c)?;
            acc = (acc << 6) | v as u32;
            n += 6;
            if n >= 8 {
                n -= 8;
                out.push((acc >> n) as u8);
            }
        }
        Some(out)
    }
}

fn uuid(l: &Lockfile) -> String {
    use sha1::{Digest, Sha1};
    // Derived from the content, so identical trees give identical documents.
    let mut h: [u8; 20] = Sha1::digest(l.to_text().as_bytes()).into();
    h[6] = (h[6] & 0x0f) | 0x50;
    h[8] = (h[8] & 0x3f) | 0x80;
    let x = hex::encode(&h[..16]);
    format!("{}-{}-{}-{}-{}", &x[..8], &x[8..12], &x[12..16], &x[16..20], &x[20..32])
}

pub fn cyclonedx(l: &Lockfile, root: &Component, all: &[Component], timestamp: &str) -> Value {
    let comp = |c: &Component, ty: &str| {
        let mut v = json!({"bom-ref": c.id(), "type": ty, "name": c.name, "version": c.version, "purl": c.purl(),
            "scope": if c.optional { "optional" } else { "required" }});
        if let Some(li) = &c.license {
            let expr = li.contains(' ');
            v["licenses"] = if expr { json!([{"expression": li}]) } else { json!([{"license": {"id": li}}]) };
        }
        if let Some((a, h)) = c.hash() {
            v["hashes"] = json!([{"alg": a.replacen("SHA", "SHA-", 1), "content": h}]);
        }
        if let Some(r) = &c.resolved {
            v["externalReferences"] = json!([{"type": "distribution", "url": r}]);
        }
        if c.dev {
            v["properties"] = json!([{"name": "cdx:npm:package:development", "value": "true"}]);
        }
        v
    };
    json!({
        "$schema": "http://cyclonedx.org/schema/bom-1.5.schema.json",
        "bomFormat": "CycloneDX", "specVersion": "1.5", "serialNumber": format!("urn:uuid:{}", uuid(l)), "version": 1,
        "metadata": {"timestamp": timestamp, "lifecycles": [{"phase": "build"}],
            "tools": [{"vendor": "hoistpm", "name": "hoistpm", "version": env!("CARGO_PKG_VERSION")}],
            "component": comp(root, "application")},
        "components": all.iter().map(|c| comp(c, "library")).collect::<Vec<_>>(),
        "dependencies": std::iter::once(root).chain(all).map(|c| json!({"ref": c.id(), "dependsOn": c.depends_on})).collect::<Vec<_>>()
    })
}

pub fn spdx(l: &Lockfile, root: &Component, all: &[Component], timestamp: &str) -> Value {
    let sid = |id: &str| {
        let s: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' }).collect();
        format!("SPDXRef-Package-{}", s.trim_start_matches('-'))
    };
    let pkg = |c: &Component| {
        let mut v = json!({
            "name": c.name, "SPDXID": sid(&c.id()), "versionInfo": c.version, "filesAnalyzed": false,
            "downloadLocation": c.resolved.as_deref().unwrap_or("NOASSERTION"),
            "licenseDeclared": c.license.as_deref().unwrap_or("NOASSERTION"), "licenseConcluded": "NOASSERTION", "copyrightText": "NOASSERTION",
            "externalRefs": [{"referenceCategory": "PACKAGE-MANAGER", "referenceType": "purl", "referenceLocator": c.purl()}]
        });
        if let Some((a, h)) = c.hash() {
            v["checksums"] = json!([{"algorithm": a, "checksumValue": h}]);
        }
        v
    };
    let mut rel = vec![json!({"spdxElementId": "SPDXRef-DOCUMENT", "relatedSpdxElement": sid(&root.id()), "relationshipType": "DESCRIBES"})];
    for c in std::iter::once(root).chain(all) {
        for d in &c.depends_on {
            rel.push(json!({"spdxElementId": sid(&c.id()), "relatedSpdxElement": sid(d), "relationshipType": "DEPENDS_ON"}));
        }
    }
    json!({
        "spdxVersion": "SPDX-2.3", "dataLicense": "CC0-1.0", "SPDXID": "SPDXRef-DOCUMENT", "name": root.id(),
        "documentNamespace": format!("http://spdx.org/spdxdocs/{}-{}", root.name.trim_start_matches('@').replace('/', "-"), uuid(l)),
        "creationInfo": {"created": timestamp, "creators": [format!("Tool: hoistpm-{}", env!("CARGO_PKG_VERSION"))]},
        "documentDescribes": [sid(&root.id())],
        "packages": std::iter::once(root).chain(all).map(pkg).collect::<Vec<_>>(), "relationships": rel
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn documents() {
        let c = |n: &str, d: &[&str]| Component {
            name: n.into(), version: "1.0.0".into(), license: Some("MIT".into()), resolved: None,
            integrity: Some("sha1-qqqqqqqqqqqqqqqqqqqqqqqqqqo=".into()), dev: false, optional: false,
            depends_on: d.iter().map(|s| s.to_string()).collect(),
        };
        let (r, a) = (c("app", &["@s/a@1.0.0"]), [c("@s/a", &[])]);
        let l = Lockfile::default();
        let b = cyclonedx(&l, &r, &a, "t");
        assert_eq!(b["components"][0]["purl"], "pkg:npm/%40s/a@1.0.0");
        assert_eq!(b["components"][0]["hashes"][0]["alg"], "SHA-1");
        assert_eq!(b["components"][0]["hashes"][0]["content"].as_str().unwrap().len(), 40);
        let s = spdx(&l, &r, &a, "t");
        assert_eq!(s["relationships"][1]["relatedSpdxElement"], "SPDXRef-Package-s-a-1.0.0");
        assert_eq!(cyclonedx(&l, &r, &a, "t"), b);
    }
}
