//! Known vulnerabilities, via the registry's bulk advisory endpoint.

use indexmap::IndexMap;
use hoistpm_lockfile::Lockfile;
use hoistpm_semver::Range;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Low,
    Moderate,
    High,
    Critical,
}

impl Severity {
    pub const ALL: [Severity; 5] = [Severity::Info, Severity::Low, Severity::Moderate, Severity::High, Severity::Critical];
    pub fn as_str(self) -> &'static str {
        ["info", "low", "moderate", "high", "critical"][self as usize]
    }
    pub fn parse(s: &str) -> Option<Severity> {
        Self::ALL.into_iter().find(|x| x.as_str() == s)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Advisory {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub severity: Severity,
    pub vulnerable_versions: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Vulnerability {
    pub name: String,
    pub severity: Severity,
    pub advisories: Vec<Advisory>,
    pub versions: Vec<String>,
    pub locations: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AuditReport {
    pub vulnerabilities: BTreeMap<String, Vulnerability>,
    pub audited: usize,
}

/// `{ name: [versions] }` for everything installed.
pub fn bulk_request(l: &Lockfile, omit: &[String]) -> Value {
    let mut m: IndexMap<&str, Vec<&str>> = IndexMap::new();
    for (loc, e) in l.packages.iter().filter(|(k, e)| k.contains("node_modules/") && !e.link && !e.omitted(omit)) {
        // Packages from elsewhere are not the registry's business.
        if e.version().is_empty() || (!e.in_bundle && !e.resolved.as_deref().unwrap_or("http").starts_with("http")) {
            continue;
        }
        let v = m.entry(e.package_name(loc)).or_default();
        if !v.contains(&e.version()) {
            v.push(e.version());
        }
    }
    json!(m)
}

impl AuditReport {
    pub fn new(l: &Lockfile, omit: &[String], response: &Value) -> AuditReport {
        let mut r = AuditReport::default();
        for (loc, e) in l.packages.iter().filter(|(k, e)| k.contains("node_modules/") && !e.link && !e.omitted(omit)) {
            r.audited += 1;
            let name = e.package_name(loc);
            let Some(v) = &e.manifest.parsed else { continue };
            for a in response.get(name).and_then(Value::as_array).into_iter().flatten() {
                let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let range = s("vulnerable_versions");
                if !Range::parse_with(&range, true, true).is_some_and(|r| r.satisfies(v)) {
                    continue;
                }
                let adv = Advisory {
                    id: a.get("id").and_then(Value::as_u64).unwrap_or(0),
                    title: s("title"),
                    url: s("url"),
                    severity: Severity::parse(&s("severity")).unwrap_or(Severity::High),
                    vulnerable_versions: range,
                };
                let x = r.vulnerabilities.entry(name.to_string()).or_insert_with(|| Vulnerability {
                    name: name.into(),
                    severity: adv.severity,
                    advisories: vec![],
                    versions: vec![],
                    locations: vec![],
                });
                x.severity = x.severity.max(adv.severity);
                if !x.advisories.iter().any(|o| o.id == adv.id && o.url == adv.url) {
                    x.advisories.push(adv);
                }
                if !x.locations.contains(loc) {
                    x.locations.push(loc.clone());
                }
                if !x.versions.iter().any(|o| o == e.version()) {
                    x.versions.push(e.version().into());
                }
            }
        }
        r
    }
    pub fn count(&self, s: Severity) -> usize {
        self.vulnerabilities.values().filter(|v| v.severity == s).count()
    }
    /// Whether anything is at or above the reporting threshold.
    pub fn fails(&self, level: Option<&str>) -> bool {
        match level {
            Some("none") => false,
            l => {
                let min = l.and_then(Severity::parse).unwrap_or(Severity::Info);
                self.vulnerabilities.values().any(|v| v.severity >= min)
            }
        }
    }
    pub fn summary(&self) -> String {
        let n = self.vulnerabilities.len();
        if n == 0 {
            return "found 0 vulnerabilities".into();
        }
        let parts: Vec<String> = Severity::ALL
            .iter()
            .filter(|s| self.count(**s) > 0)
            .map(|s| format!("{} {}", self.count(*s), s.as_str()))
            .collect();
        match parts.len() {
            1 => format!("{n} {} severity vulnerabilit{}", parts[0].split(' ').nth(1).unwrap(), if n == 1 { "y" } else { "ies" }),
            _ => format!("{n} vulnerabilities ({})", parts.join(", ")),
        }
    }
    /// Ranges to steer clear of when fixing.
    pub fn avoid(&self) -> Vec<(String, Range)> {
        let it = self.vulnerabilities.values().flat_map(|v| v.advisories.iter().map(move |a| (v, a)));
        it.filter_map(|(v, a)| Some((v.name.clone(), Range::parse_with(&a.vulnerable_versions, true, true)?))).collect()
    }
    pub fn to_json(&self) -> Value {
        let mut c: serde_json::Map<String, Value> = Severity::ALL.iter().map(|s| (s.as_str().into(), json!(self.count(*s)))).collect();
        c.insert("total".into(), json!(self.vulnerabilities.len()));
        json!({"auditReportVersion": 2, "vulnerabilities": self.vulnerabilities, "metadata": {"vulnerabilities": c, "dependencies": {"total": self.audited}}})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report() {
        let l = Lockfile::parse(r#"{"lockfileVersion":3,"packages":{"":{},"node_modules/a":{"version":"1.0.0"},"node_modules/b/node_modules/a":{"version":"2.0.0"},"node_modules/d":{"version":"1.0.0","dev":true}}}"#).unwrap();
        assert_eq!(bulk_request(&l, &["dev".into()]), json!({"a": ["1.0.0", "2.0.0"]}));
        let res = json!({"a": [{"id": 1, "title": "x", "url": "u", "severity": "high", "vulnerable_versions": "<1.0.1"}], "d": [{"id": 2, "severity": "low", "vulnerable_versions": "*"}]});
        let r = AuditReport::new(&l, &[], &res);
        assert_eq!(r.vulnerabilities["a"].locations, ["node_modules/a"]);
        assert_eq!(r.summary(), "2 vulnerabilities (1 low, 1 high)");
        assert!(r.fails(Some("high")) && !r.fails(Some("critical")) && !r.fails(Some("none")));
    }
}
