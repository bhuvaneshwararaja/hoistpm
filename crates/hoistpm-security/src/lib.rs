//! Supply-chain controls: organization policies, lifecycle script approval,
//! advisories, license checks and SBOMs.

mod audit;
mod license;
mod sbom;
pub use audit::{bulk_request, Advisory, AuditReport, Severity, Vulnerability};
pub use license::license_ok;
pub use sbom::{cyclonedx, spdx, Component};

use anyhow::{Context, Result};
use globset::Glob;
use hoistpm_lockfile::Lockfile;
use hoistpm_manifest::{CodeError, Spec, SpecKind};
use hoistpm_semver::{Range, Version};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptMode {
    /// npm's behaviour: every dependency may run its install scripts.
    #[default]
    All,
    /// Only approved packages may.
    Approved,
    None,
}

/// `hoistpm-policy.json`. Unknown fields are errors, so that a typo cannot
/// silently disable a rule.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Policy {
    #[serde(rename = "$schema", skip_serializing)]
    pub schema: Option<String>,
    pub blocked_packages: Vec<Blocked>,
    /// If not empty, packages may only come from these URL prefixes.
    pub allowed_registries: Vec<String>,
    pub licenses: Licenses,
    /// Only consider versions published at least this many days ago.
    pub minimum_release_age_days: f64,
    pub scripts: ScriptMode,
    /// `name` or `name@range` entries that may run install scripts.
    pub allow_scripts: Vec<String>,
    /// Fail when a package has no integrity in the lockfile.
    pub require_integrity: bool,
    /// Script rules of merged policies; every layer has to agree.
    #[serde(skip)]
    script_layers: Vec<(ScriptMode, Vec<String>)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Blocked {
    Spec(String),
    Reason { package: String, reason: String },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Licenses {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    /// Package names exempt from license rules.
    pub exceptions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Violation {
    pub rule: &'static str,
    pub package: String,
    pub location: String,
    pub message: String,
}

fn name_and_range(s: &str) -> (&str, &str) {
    match s.get(1..).and_then(|r| r.find('@')) {
        Some(i) => (&s[..i + 1], &s[i + 2..]),
        None => (s, "*"),
    }
}

/// `pattern` may use globs in the name: `@evil/*`, `lodash@<4.17.21`.
fn matches(pattern: &str, name: &str, version: &str) -> bool {
    let (n, r) = name_and_range(pattern);
    let name_ok = n == name || (n.contains('*') && Glob::new(n).is_ok_and(|g| g.compile_matcher().is_match(name)));
    name_ok
        && (r == "*"
            || match (Range::parse_with(r, true, true), Version::parse_loose(version)) {
                (Some(r), Some(v)) => r.satisfies(&v),
                // An unreadable rule must not turn into a silent pass.
                _ => true,
            })
}

impl Policy {
    pub fn parse(text: &str, origin: &str) -> Result<Policy> {
        let p: Policy = serde_json::from_str(text).with_context(|| format!("invalid policy {origin}"))?;
        for b in &p.blocked_packages {
            let s = b.spec();
            let (n, r) = name_and_range(s);
            if n.is_empty() || Range::parse_with(r, false, true).is_none() || (n.contains('*') && Glob::new(n).is_err()) {
                anyhow::bail!("invalid policy {origin}: cannot parse blocked package {s:?}");
            }
        }
        Ok(p)
    }
    pub fn load(path: &Path) -> Result<Option<Policy>> {
        match std::fs::read_to_string(path) {
            Ok(t) => Policy::parse(&t, &path.display().to_string()).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("cannot read policy {}", path.display())),
        }
    }
    /// Combine two policies so that neither can weaken the other.
    pub fn merge(mut self, o: Policy) -> Policy {
        let intersect = |a: Vec<String>, b: Vec<String>| match (a.is_empty(), b.is_empty()) {
            (true, _) => b,
            (_, true) => a,
            _ => {
                let both: Vec<String> = a.into_iter().filter(|x| b.contains(x)).collect();
                // Two allow-lists with nothing in common allow nothing.
                if both.is_empty() { vec!["\0none".into()] } else { both }
            }
        };
        self.blocked_packages.extend(o.blocked_packages);
        self.allowed_registries = intersect(self.allowed_registries, o.allowed_registries);
        self.licenses.allow = intersect(self.licenses.allow, o.licenses.allow);
        self.licenses.deny.extend(o.licenses.deny);
        self.licenses.exceptions.extend(o.licenses.exceptions);
        self.minimum_release_age_days = self.minimum_release_age_days.max(o.minimum_release_age_days);
        self.script_layers.push((o.scripts, o.allow_scripts));
        self.script_layers.extend(o.script_layers);
        self.require_integrity |= o.require_integrity;
        self
    }

    pub fn needs_licenses(&self) -> bool {
        !self.licenses.allow.is_empty() || !self.licenses.deny.is_empty()
    }

    /// Everything that can be decided from the lockfile alone, before any
    /// package content is trusted.
    pub fn check(&self, l: &Lockfile) -> Vec<Violation> {
        let mut out = vec![];
        for (loc, e) in l.packages.iter().filter(|(k, e)| k.contains("node_modules/") && !e.link) {
            let (name, version) = (e.package_name(loc), e.version());
            let mut add = |rule, message| {
                out.push(Violation { rule, package: format!("{name}@{version}"), location: loc.clone(), message })
            };
            for b in self.blocked_packages.iter().filter(|b| matches(b.spec(), name, version)) {
                let why = if let Blocked::Reason { reason, .. } = b { format!(": {reason}") } else { String::new() };
                add("blocked-package", format!("blocked by rule {:?}{why}", b.spec()));
            }
            let src = e.resolved.as_deref().unwrap_or("");
            if !self.allowed_registries.is_empty() && !e.in_bundle && !self.allowed_registries.iter().any(|r| from_registry(src, r)) {
                add("registry", format!("comes from {src:?}, which is not an allowed registry"));
            }
            if self.require_integrity && e.integrity.is_none() && !e.in_bundle {
                add("integrity", "has no integrity hash".into());
            }
        }
        out
    }

    pub fn check_license(&self, name: &str, license: Option<&str>) -> Option<String> {
        if self.licenses.exceptions.iter().any(|x| x == name) || !self.needs_licenses() {
            return None;
        }
        (!license_ok(license, &self.licenses.allow, &self.licenses.deny))
            .then(|| format!("license {} is not permitted", license.unwrap_or("(none declared)")))
    }

    /// Whether a package may run install scripts.
    pub fn scripts_allowed(&self, name: &str, version: &str) -> bool {
        let ok = |mode: ScriptMode, list: &[String]| match mode {
            ScriptMode::All => true,
            ScriptMode::None => false,
            ScriptMode::Approved => list.iter().any(|a| matches(a, name, version)),
        };
        ok(self.scripts, &self.allow_scripts) && self.script_layers.iter().all(|(m, l)| ok(*m, l))
    }

    /// Project-level approvals: `"hoistpm": { "allowScripts": ["esbuild"] }`.
    /// Declaring the list, even empty, opts in to approval.
    pub fn with_project(mut self, package_json: &Value) -> Policy {
        if let Some(a) = package_json.pointer("/hoistpm/allowScripts").and_then(Value::as_array) {
            let list = a.iter().filter_map(Value::as_str).map(String::from).collect();
            self.script_layers.push((ScriptMode::Approved, list));
        }
        self
    }
}

/// Compare whole path segments: `https://r.io/a` must not allow `r.io.evil`.
fn from_registry(src: &str, allowed: &str) -> bool {
    let a = allowed.trim_end_matches('/');
    src.strip_prefix(a).is_some_and(|r| r.starts_with('/'))
}

impl Blocked {
    fn spec(&self) -> &str {
        match self {
            Blocked::Spec(s) | Blocked::Reason { package: s, .. } => s,
        }
    }
}

pub fn violations_error(v: &[Violation]) -> CodeError {
    let l: Vec<String> = v.iter().map(|v| format!("  {} ({}) {}", v.package, v.location, v.message)).collect();
    CodeError::new("EPOLICY", format!("{} package(s) violate the dependency policy:\n{}", v.len(), l.join("\n")))
}

/// Direct dependency specifiers that bypass the registry.
pub fn is_registry_spec(s: &Spec) -> bool {
    !matches!(s.kind, SpecKind::Git(_) | SpecKind::Remote(_) | SpecKind::File(_) | SpecKind::Directory(_))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn lock() -> Lockfile {
        Lockfile::parse(r#"{"lockfileVersion":3,"packages":{"":{},
          "node_modules/lodash":{"version":"4.17.20","resolved":"https://registry.npmjs.org/lodash/-/lodash-4.17.20.tgz","integrity":"sha512-x"},
          "node_modules/ok":{"name":"@evil/x","version":"1.0.0","resolved":"https://registry.npmjs.org.evil.io/x.tgz"}}}"#).unwrap()
    }
    #[test]
    fn rules() {
        let p = Policy::parse(r#"{"blockedPackages":["lodash@<4.17.21",{"package":"@evil/*","reason":"malware"}],"allowedRegistries":["https://registry.npmjs.org"],"requireIntegrity":true}"#, "t").unwrap();
        let v = p.check(&lock());
        let r: Vec<_> = v.iter().map(|v| (v.package.as_str(), v.rule)).collect();
        assert_eq!(r, [("lodash@4.17.20", "blocked-package"), ("@evil/x@1.0.0", "blocked-package"), ("@evil/x@1.0.0", "registry"), ("@evil/x@1.0.0", "integrity")]);
        assert!(v[1].message.contains("malware"));
    }
    #[test]
    fn typos_are_errors() {
        assert!(Policy::parse(r#"{"blockedPackage":[]}"#, "t").is_err());
        assert!(Policy::parse(r#"{"blockedPackages":["a@not a range"]}"#, "t").is_err());
    }
    #[test]
    fn merging_only_tightens() {
        let org = Policy::parse(r#"{"scripts":"approved","allowScripts":["esbuild"],"licenses":{"allow":["MIT"]}}"#, "o").unwrap();
        let proj = Policy::parse(r#"{"scripts":"all","licenses":{"allow":["GPL-3.0"]}}"#, "p").unwrap();
        let p = org.merge(proj);
        assert!(p.scripts_allowed("esbuild", "1.0.0") && !p.scripts_allowed("other", "1.0.0"));
        assert!(p.check_license("a", Some("MIT")).is_some() && p.check_license("a", Some("GPL-3.0")).is_some());
        // A project cannot approve what the organization has not.
        let own = p.clone().with_project(&serde_json::json!({"hoistpm": {"allowScripts": ["esbuild", "other"]}}));
        assert!(own.scripts_allowed("esbuild", "1.0.0") && !own.scripts_allowed("other", "1.0.0"));
        let q = Policy::default().with_project(&serde_json::json!({"hoistpm": {"allowScripts": ["a@^1"]}}));
        assert!(q.scripts_allowed("a", "1.2.0") && !q.scripts_allowed("a", "2.0.0"));
    }
}
