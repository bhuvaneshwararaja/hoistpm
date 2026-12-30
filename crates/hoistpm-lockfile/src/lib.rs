//! `package-lock.json` / `npm-shrinkwrap.json`: reads v1, v2 and v3, writes v2
//! and v3 byte-compatibly with npm.

use anyhow::{Context, Result};
use indexmap::IndexMap;
use hoistpm_manifest::json::{self, Style};
use hoistpm_manifest::{fail, fsutil, Manifest};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const HIDDEN: &str = "node_modules/.package-lock.json";

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub manifest: Arc<Manifest>,
    /// Package name when it differs from the folder name (aliases, workspaces).
    pub name: Option<String>,
    pub resolved: Option<String>,
    pub integrity: Option<String>,
    pub link: bool,
    pub in_bundle: bool,
    pub dev: bool,
    pub optional: bool,
    pub dev_optional: bool,
    pub peer: bool,
    pub extraneous: bool,
}

#[derive(Clone, Debug)]
pub struct Lockfile {
    pub version: u8,
    pub name: Option<String>,
    pub project_version: Option<String>,
    pub packages: IndexMap<String, Entry>,
    /// The nested v1-style tree that v2 files carry for old npm versions.
    pub legacy: Option<Value>,
    pub style: Style,
    /// Dependency metadata is missing (v1) and must be fetched.
    pub needs_inflate: bool,
}

impl Default for Lockfile {
    fn default() -> Self {
        Lockfile {
            version: 3,
            name: None,
            project_version: None,
            packages: IndexMap::new(),
            legacy: None,
            style: Style::default(),
            needs_inflate: false,
        }
    }
}

/// Folder name for a location: `a/node_modules/@s/b` is `@s/b`.
pub fn name_of(location: &str) -> &str {
    location.rsplit_once("node_modules/").map_or(location, |(_, n)| n)
}

impl Entry {
    pub fn from_value(v: &Value) -> Entry {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        let b = |k: &str| v.get(k) == Some(&Value::Bool(true));
        Entry {
            manifest: Arc::new(Manifest::from_value(v)),
            name: s("name"),
            resolved: s("resolved"),
            integrity: s("integrity"),
            link: b("link"),
            in_bundle: b("inBundle"),
            dev: b("dev"),
            optional: b("optional"),
            dev_optional: b("devOptional"),
            peer: b("peer"),
            extraneous: b("extraneous"),
        }
    }
    pub fn to_value(&self, location: &str) -> Value {
        if self.link {
            return json!({ "resolved": self.resolved, "link": true });
        }
        let mut m = self.manifest.lock_fields(!location.contains("node_modules/"));
        let mut put = |k: &str, v: &Option<String>| {
            if let Some(v) = v {
                m.insert(k.into(), json!(v));
            }
        };
        put("name", &self.name);
        put("resolved", &self.resolved);
        put("integrity", &self.integrity);
        let flags = [
            ("inBundle", self.in_bundle),
            ("extraneous", self.extraneous),
            ("peer", self.peer),
            ("dev", self.dev),
            ("optional", self.optional),
            ("devOptional", self.dev_optional),
        ];
        for (k, _) in flags.iter().filter(|f| f.1) {
            m.insert((*k).into(), json!(true));
        }
        Value::Object(m)
    }
    /// The registry name of this package, looking through aliases.
    pub fn package_name<'a>(&'a self, location: &'a str) -> &'a str {
        self.name.as_deref().unwrap_or_else(|| name_of(location))
    }
    pub fn version(&self) -> &str {
        self.manifest.version.as_deref().unwrap_or("")
    }
    pub fn omitted(&self, omit: &[String]) -> bool {
        let o = |k: &str| omit.iter().any(|x| x == k);
        (self.dev && o("dev"))
            || (self.optional && o("optional"))
            || (self.peer && o("peer"))
            || (self.dev_optional && o("dev") && o("optional"))
    }
}

impl Lockfile {
    pub fn path(dir: &Path) -> PathBuf {
        let sw = dir.join("npm-shrinkwrap.json");
        if sw.exists() {
            sw
        } else {
            dir.join("package-lock.json")
        }
    }

    pub fn load(path: &Path) -> Result<Option<Lockfile>> {
        match std::fs::read_to_string(path) {
            Ok(s) => Lockfile::parse(&s).with_context(|| format!("while reading {}", path.display())).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn parse(s: &str) -> Result<Lockfile> {
        if s.lines().any(|l| l.starts_with("<<<<<<< ")) {
            fail!("ELOCKCONFLICT", "The lockfile contains merge conflict markers. Resolve them, or delete the file and run `hoistpm install`.");
        }
        let v = match json::parse(s) {
            Ok(v) if v.is_object() => v,
            r => fail!("EJSONPARSE", "Invalid lockfile: {}", r.err().map(|e| e.to_string()).unwrap_or("not an object".into())),
        };
        let st = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        let mut l = Lockfile {
            version: v.get("lockfileVersion").and_then(Value::as_u64).unwrap_or(1).min(255) as u8,
            name: st("name"),
            project_version: st("version"),
            style: Style::detect(s),
            ..Default::default()
        };
        if l.version > 3 {
            fail!("ELOCKVERSION", "Unsupported lockfileVersion {}", l.version);
        }
        match v.get("packages") {
            Some(Value::Object(p)) => {
                for (loc, e) in p {
                    if !safe_location(loc) {
                        fail!("EBADLOCK", "Refusing lockfile with unsafe package location {loc:?}");
                    }
                    l.packages.insert(loc.clone(), Entry::from_value(e));
                }
            }
            _ => {
                l.needs_inflate = true;
                l.packages.insert(String::new(), Entry::default());
                from_v1(v.get("dependencies"), "", &mut l.packages);
                l.packages.retain(|k, _| safe_location(k));
            }
        }
        Ok(l)
    }

    pub fn to_text(&self) -> String {
        let mut m = Map::new();
        if let Some(n) = &self.name {
            m.insert("name".into(), json!(n));
        }
        if let Some(v) = &self.project_version {
            m.insert("version".into(), json!(v));
        }
        m.insert("lockfileVersion".into(), json!(self.version));
        m.insert("requires".into(), json!(true));
        let p: Map<_, _> = self.packages.iter().map(|(k, e)| (k.clone(), e.to_value(k))).collect();
        m.insert("packages".into(), Value::Object(p));
        if let Some(d) = self.legacy.as_ref().filter(|_| self.version == 2) {
            m.insert("dependencies".into(), d.clone());
        }
        json::to_string(&json::sort_nice(Value::Object(m)), &self.style)
    }

    /// Write only if the content changed; returns whether it did.
    pub fn save(&self, path: &Path) -> Result<bool> {
        let t = self.to_text();
        if std::fs::read_to_string(path).is_ok_and(|o| o == t) {
            return Ok(false);
        }
        fsutil::write_atomic(path, t.as_bytes()).with_context(|| format!("cannot write {}", path.display()))?;
        Ok(true)
    }

    /// Location that `name` resolves to when required from `from`.
    pub fn resolve(&self, from: &str, name: &str) -> Option<String> {
        let mut dir = from;
        loop {
            let loc = if dir.is_empty() { format!("node_modules/{name}") } else { format!("{dir}/node_modules/{name}") };
            if self.packages.contains_key(&loc) {
                return Some(loc);
            }
            if dir.is_empty() || dir.starts_with("..") {
                return None;
            }
            // Step out of `x/node_modules/y` as a whole, else one directory.
            dir = match dir.rfind("node_modules/") {
                Some(i) if !dir[i + 13..].trim_start_matches('@').contains('/') || dir[i + 13..].starts_with('@') => dir[..i].trim_end_matches('/'),
                _ => dir.rsplit_once('/').map_or("", |d| d.0),
            };
        }
    }
    /// Follow a link entry to the directory it points at.
    pub fn follow<'a>(&'a self, loc: &'a str) -> &'a str {
        match self.packages.get(loc) {
            Some(e) if e.link => e.resolved.as_deref().unwrap_or(loc),
            _ => loc,
        }
    }

    /// The record of what is in `node_modules`, shared with npm.
    pub fn hidden(&self) -> Lockfile {
        let mut l = self.clone();
        l.packages.shift_remove("");
        (l.version, l.legacy, l.style) = (3, None, Style::default());
        l
    }
}

/// Every `node_modules` segment must be followed by a real package name, so a
/// crafted lockfile cannot direct writes elsewhere.
fn safe_location(loc: &str) -> bool {
    if loc.is_empty() {
        return true;
    }
    if loc.starts_with('/') || loc.contains(['\\', '\0']) || loc.get(1..2) == Some(":") {
        return false;
    }
    let (top, rest) = match loc.find("node_modules/") {
        Some(i) => (&loc[..i], &loc[i..]),
        None => (loc, ""),
    };
    // Link targets may live outside the project (`../lib`), but `..` may only lead.
    let mut seen = false;
    for s in top.split('/').filter(|s| !s.is_empty()) {
        if s == ".." && seen {
            return false;
        }
        seen |= s != "..";
    }
    rest.is_empty()
        || rest.split("node_modules/").skip(1).all(|n| {
            let n = n.trim_end_matches('/');
            let mut p = n.split('/');
            let ok = |s: Option<&str>| s.is_some_and(|s| !s.is_empty() && !s.starts_with('.'));
            if n.starts_with('@') { ok(p.next()) && ok(p.next()) && p.next().is_none() } else { ok(p.next()) && p.next().is_none() }
        })
}

fn from_v1(deps: Option<&Value>, prefix: &str, out: &mut IndexMap<String, Entry>) {
    for (name, d) in deps.and_then(Value::as_object).into_iter().flatten() {
        let loc = format!("{prefix}node_modules/{name}");
        let s = |k: &str| d.get(k).and_then(Value::as_str).map(String::from);
        let b = |k: &str| d.get(k) == Some(&Value::Bool(true));
        let mut e = Entry {
            resolved: s("resolved"),
            integrity: s("integrity"),
            in_bundle: b("bundled"),
            dev: b("dev"),
            optional: b("optional"),
            ..Default::default()
        };
        let mut m = Manifest::default();
        let v = s("version").unwrap_or_default();
        if let Some(a) = v.strip_prefix("npm:") {
            let at = a.rfind('@').filter(|i| *i > 0).unwrap_or(a.len());
            e.name = Some(a[..at].into());
            m = Manifest::from_value(&json!({"version": a.get(at + 1..)}));
        } else if let Some(p) = v.strip_prefix("file:").filter(|p| !p.ends_with("gz") && !p.ends_with(".tar")) {
            e.link = true;
            e.resolved = Some(p.into());
        } else if v.contains(':') {
            e.resolved = Some(v);
        } else {
            m = Manifest::from_value(&json!({ "version": v }));
        }
        e.manifest = Arc::new(m);
        out.insert(loc.clone(), e);
        from_v1(d.get("dependencies"), &format!("{loc}/"), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const L: &str = r#"{
  "name": "x",
  "version": "1.0.0",
  "lockfileVersion": 3,
  "requires": true,
  "packages": {
    "": {
      "name": "x",
      "version": "1.0.0",
      "dependencies": {
        "a": "^1.0.0"
      }
    },
    "node_modules/a": {
      "version": "1.0.0",
      "resolved": "https://registry.npmjs.org/a/-/a-1.0.0.tgz",
      "integrity": "sha512-x",
      "dev": true,
      "license": "MIT",
      "bin": {
        "a": "cli.js"
      },
      "engines": {
        "node": ">=4"
      }
    }
  }
}
"#;
    #[test]
    fn roundtrip_is_byte_identical() {
        assert_eq!(Lockfile::parse(L).unwrap().to_text(), L);
        let tabs = L.replace("  ", "\t").replace('\n', "\r\n");
        assert_eq!(Lockfile::parse(&tabs).unwrap().to_text(), tabs);
    }
    #[test]
    fn v1() {
        let l = Lockfile::parse(r#"{"lockfileVersion":1,"dependencies":{"a":{"version":"1.0.0","dependencies":{"b":{"version":"npm:c@2.0.0"}}}}}"#).unwrap();
        assert!(l.needs_inflate);
        let b = &l.packages["node_modules/a/node_modules/b"];
        assert_eq!((b.name.as_deref(), b.version()), (Some("c"), "2.0.0"));
    }
    #[test]
    fn resolution_walks_up() {
        let mut l = Lockfile::default();
        for k in ["node_modules/a", "node_modules/@s/b", "node_modules/@s/b/node_modules/a", "packages/w/node_modules/c"] {
            l.packages.insert(k.into(), Entry::default());
        }
        assert_eq!(l.resolve("node_modules/@s/b", "a").unwrap(), "node_modules/@s/b/node_modules/a");
        assert_eq!(l.resolve("node_modules/@s/b/node_modules/a", "@s/b").unwrap(), "node_modules/@s/b");
        assert_eq!(l.resolve("packages/w", "a").unwrap(), "node_modules/a");
        assert_eq!(l.resolve("packages/w", "c").unwrap(), "packages/w/node_modules/c");
        assert_eq!(l.resolve("node_modules/a", "c"), None);
    }
    #[test]
    fn hostile_locations() {
        for l in ["node_modules/../../etc", "/etc", "node_modules/a/../../../x", "a/../../b", "node_modules/a/b", "node_modules/.bin", "C:/x"] {
            assert!(!safe_location(l), "{l}");
        }
        for l in ["", "packages/a", "../lib", "../../x/y", "node_modules/@s/a/node_modules/b", "packages/a/node_modules/b"] {
            assert!(safe_location(l), "{l}");
        }
    }
}
