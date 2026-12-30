use indexmap::IndexMap;
use hoistpm_semver::Version;
use serde_json::{json, Map, Value};
use std::path::Path;

use crate::CodeError;

pub type Deps = IndexMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DepType {
    Workspace,
    Peer,
    PeerOptional,
    Prod,
    Optional,
    Dev,
}

impl DepType {
    pub fn is_peer(self) -> bool {
        matches!(self, DepType::Peer | DepType::PeerOptional)
    }
    pub fn is_optional(self) -> bool {
        matches!(self, DepType::Optional | DepType::PeerOptional)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            DepType::Workspace => "workspace",
            DepType::Peer => "peer",
            DepType::PeerOptional => "peerOptional",
            DepType::Prod => "prod",
            DepType::Optional => "optional",
            DepType::Dev => "dev",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Dist {
    pub tarball: Option<String>,
    pub integrity: Option<String>,
    pub shasum: Option<String>,
    pub unpacked_size: Option<u64>,
}

/// A normalized package manifest. Registry data is full of malformed fields,
/// so anything of an unexpected type is ignored rather than rejected.
#[derive(Clone, Debug, Default)]
pub struct Manifest {
    pub name: Option<String>,
    pub version: Option<String>,
    pub parsed: Option<Version>,
    pub dependencies: Deps,
    pub dev_dependencies: Deps,
    pub optional_dependencies: Deps,
    pub peer_dependencies: Deps,
    pub peer_optional: Vec<String>,
    pub accept_dependencies: Deps,
    pub bundle: Vec<String>,
    /// Normalized to `{ command: relative path }`.
    pub bin: IndexMap<String, String>,
    pub engines: Value,
    pub os: Vec<String>,
    pub cpu: Vec<String>,
    pub libc: Vec<String>,
    pub has_install_script: bool,
    pub has_shrinkwrap: bool,
    pub deprecated: Option<String>,
    pub funding: Value,
    pub license: Option<String>,
    pub scripts: IndexMap<String, String>,
    pub workspaces: Value,
    pub overrides: Value,
    pub dist: Dist,
}

fn strs(v: Option<&Value>) -> IndexMap<String, String> {
    let mut out = IndexMap::new();
    if let Some(Value::Object(m)) = v {
        for (k, v) in m {
            if let Value::String(s) = v {
                out.insert(k.clone(), s.clone());
            }
        }
    }
    out
}
fn list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        _ => vec![],
    }
}

impl Manifest {
    pub fn read(dir: &Path) -> Result<Manifest, CodeError> {
        Self::read_value(dir).map(|v| Manifest::from_value(&v))
    }

    pub fn read_value(dir: &Path) -> Result<Value, CodeError> {
        let p = dir.join("package.json");
        let s = std::fs::read_to_string(&p).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                CodeError::new("ENOENT", format!("Could not read package.json: no such file {}", p.display()))
            }
            _ => CodeError::new("EACCES", format!("Could not read {}: {e}", p.display())),
        })?;
        crate::json::parse(&s)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| {
                let why = crate::json::parse(&s).err().map(|e| e.to_string()).unwrap_or("not a JSON object".into());
                CodeError::new("EJSONPARSE", format!("Invalid package.json at {}: {why}", p.display()))
            })
    }

    pub fn from_value(v: &Value) -> Manifest {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        let name = s("name").filter(|n| !n.is_empty());
        let version = s("version").map(|v| Version::parse_loose(&v).map(|p| p.to_string()).unwrap_or(v));
        let mut dependencies = strs(v.get("dependencies"));
        let optional_dependencies = strs(v.get("optionalDependencies"));
        dependencies.retain(|k, _| !optional_dependencies.contains_key(k));
        let bundle = match v.get("bundleDependencies").or_else(|| v.get("bundledDependencies")) {
            Some(Value::Bool(true)) => dependencies.keys().chain(optional_dependencies.keys()).cloned().collect(),
            o => list(o),
        };
        let peer_optional = match v.get("peerDependenciesMeta") {
            Some(Value::Object(m)) => m
                .iter()
                .filter(|(_, v)| v.get("optional").and_then(Value::as_bool) == Some(true))
                .map(|(k, _)| k.clone())
                .collect(),
            _ => vec![],
        };
        let scripts = strs(v.get("scripts"));
        let has_install_script = v.get("hasInstallScript").and_then(Value::as_bool).unwrap_or(false)
            || ["preinstall", "install", "postinstall"].iter().any(|k| scripts.get(*k).is_some_and(|s| !s.is_empty()));
        let license = match v.get("license").or_else(|| v.get("licenses").and_then(|l| l.get(0))) {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(o) => o.get("type").and_then(Value::as_str).map(String::from),
            None => None,
        };
        let dist = v.get("dist").map(|d| {
            let s = |k: &str| d.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
            Dist {
                tarball: s("tarball"),
                integrity: s("integrity"),
                shasum: s("shasum"),
                unpacked_size: d.get("unpackedSize").and_then(Value::as_u64),
            }
        });
        Manifest {
            bin: normalize_bin(v.get("bin"), name.as_deref()),
            parsed: version.as_deref().and_then(Version::parse_loose),
            name,
            version,
            dependencies,
            optional_dependencies,
            bundle,
            peer_optional,
            has_install_script,
            scripts,
            license,
            dev_dependencies: strs(v.get("devDependencies")),
            peer_dependencies: strs(v.get("peerDependencies")),
            accept_dependencies: strs(v.get("acceptDependencies")),
            engines: v.get("engines").filter(|e| nonempty(e)).cloned().unwrap_or(Value::Null),
            os: list(v.get("os")),
            cpu: list(v.get("cpu")),
            libc: list(v.get("libc")),
            has_shrinkwrap: ["_hasShrinkwrap", "hasShrinkwrap"].iter().any(|k| v.get(*k) == Some(&Value::Bool(true))),
            deprecated: match v.get("deprecated") {
                Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                Some(Value::Bool(true)) => Some("this version is deprecated".into()),
                _ => None,
            },
            funding: match v.get("funding") {
                Some(Value::String(s)) => json!({ "url": s }),
                Some(f) if nonempty(f) => f.clone(),
                _ => Value::Null,
            },
            workspaces: v.get("workspaces").cloned().unwrap_or(Value::Null),
            overrides: v.get("overrides").cloned().unwrap_or(Value::Null),
            dist: dist.unwrap_or_default(),
        }
    }

    pub fn engines_node(&self) -> Option<&str> {
        self.engines.get("node").and_then(Value::as_str)
    }
    pub fn id(&self) -> String {
        format!("{}@{}", self.name.as_deref().unwrap_or("(unnamed)"), self.version.as_deref().unwrap_or("0.0.0"))
    }

    /// The fields npm copies into a lockfile's `packages` entry.
    pub fn lock_fields(&self, top: bool) -> Map<String, Value> {
        let mut m = Map::new();
        let mut put = |k: &str, v: Value| {
            if nonempty(&v) {
                m.insert(k.into(), v);
            }
        };
        put("version", json!(self.version));
        put("dependencies", json!(self.dependencies));
        put("optionalDependencies", json!(self.optional_dependencies));
        put("peerDependencies", json!(self.peer_dependencies));
        let meta: Map<String, Value> =
            self.peer_optional.iter().map(|k| (k.clone(), json!({ "optional": true }))).collect();
        put("peerDependenciesMeta", Value::Object(meta));
        put("acceptDependencies", json!(self.accept_dependencies));
        put("bundleDependencies", json!(self.bundle));
        put("bin", json!(self.bin));
        put("engines", self.engines.clone());
        put("os", json!(self.os));
        put("cpu", json!(self.cpu));
        put("libc", json!(self.libc));
        put("license", json!(self.license));
        put("deprecated", json!(self.deprecated));
        put("funding", self.funding.clone());
        if self.has_install_script {
            put("hasInstallScript", json!(true));
        }
        if self.has_shrinkwrap {
            put("hasShrinkwrap", json!(true));
        }
        put("workspaces", self.workspaces.clone());
        if top {
            put("devDependencies", json!(self.dev_dependencies));
        }
        m
    }
}

fn nonempty(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    }
}

/// Bin entries come from untrusted packages: the command must be a plain file
/// name and the target must stay inside the package.
fn normalize_bin(v: Option<&Value>, name: Option<&str>) -> IndexMap<String, String> {
    let mut raw: Vec<(String, String)> = vec![];
    match v {
        Some(Value::String(s)) => raw.extend(name.map(|n| (n.to_string(), s.clone()))),
        Some(Value::Object(m)) => {
            raw.extend(m.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))))
        }
        Some(Value::Array(a)) => raw.extend(
            a.iter().filter_map(Value::as_str).map(|s| (s.rsplit('/').next().unwrap_or(s).to_string(), s.to_string())),
        ),
        _ => {}
    }
    let mut out = IndexMap::new();
    for (k, t) in raw {
        let cmd = k.replace(['\\', ':'], "/");
        let cmd = cmd.rsplit('/').next().unwrap_or("");
        let mut parts: Vec<&str> = vec![];
        let target = t.replace('\\', "/");
        for p in target.split('/') {
            match p {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                p => parts.push(p),
            }
        }
        if !cmd.is_empty() && cmd != "." && cmd != ".." && !parts.is_empty() {
            out.insert(cmd.to_string(), parts.join("/"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalizes_registry_garbage() {
        let m = Manifest::from_value(&json!({
            "name": "@s/pkg", "version": "v1.2.3", "bin": "./cli.js", "engines": ["node >= 0.6"],
            "dependencies": {"a": "1", "b": 3, "o": "1"}, "optionalDependencies": {"o": "1"},
            "peerDependencies": {"p": "*"}, "peerDependenciesMeta": {"p": {"optional": true}},
            "funding": "https://x", "license": {"type": "MIT"}, "os": "linux", "devDependencies": []
        }));
        assert_eq!(m.version.as_deref(), Some("1.2.3"));
        assert_eq!(m.bin["pkg"], "cli.js");
        assert_eq!(m.dependencies.keys().collect::<Vec<_>>(), ["a"]);
        assert_eq!(m.peer_optional, ["p"]);
        assert_eq!(m.license.as_deref(), Some("MIT"));
        assert_eq!(m.engines_node(), None);
        assert_eq!(m.funding["url"], "https://x");
    }
    #[test]
    fn bins_cannot_escape() {
        let m = Manifest::from_value(&json!({"name":"x","bin":{"../../evil":"../../../etc/passwd","..":"a","ok":"b/../c.js"}}));
        assert_eq!(m.bin["evil"], "etc/passwd");
        assert_eq!(m.bin["ok"], "c.js");
        assert_eq!(m.bin.len(), 2);
    }
}
