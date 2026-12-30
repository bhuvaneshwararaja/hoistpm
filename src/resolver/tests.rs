use crate::resolver::build::Resolution;
use crate::resolver::*;
use crate::lockfile::Lockfile;
use crate::manifest::{Manifest, Platform, SpecKind};
use crate::semver::Version;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;

#[derive(Default)]
struct Mock {
    pkgs: BTreeMap<String, Vec<Manifest>>,
    bundles: BTreeMap<String, Vec<(String, Arc<Manifest>)>>,
    asked: Mutex<Vec<String>>,
}

impl Mock {
    /// `name@version` => fields of the published package.json.
    fn new(pkgs: Value) -> Mock {
        let mut m = Mock::default();
        for (id, v) in pkgs.as_object().unwrap() {
            let (name, version) = id.rsplit_once('@').unwrap();
            let mut v = v.clone();
            (v["name"], v["version"]) = (json!(name), json!(version));
            m.pkgs.entry(name.into()).or_default().push(Manifest::from_value(&v));
        }
        m
    }
    fn run(&self, root: Value, lock: Option<&Lockfile>, o: Options) -> Result<Resolution, CodeError> {
        let mut t = Tree::new(Path::new("/proj"), Manifest::from_value(&root), false, false)?;
        load_lock(&mut t, lock.unwrap_or(&Lockfile::default()), self)?;
        t.add_workspaces(&Default::default());
        let mut p = Platform::current();
        p.node = Version::parse("20.0.0");
        resolve(t, self, &p, &o)
    }
    fn tree(&self, root: Value) -> String {
        self.run(root, None, Options::default()).map(|r| show(&r)).unwrap_or_else(|e| e.code.into())
    }
}

impl Provider for Mock {
    fn fetch(&self, name: &str, spec: &Spec) -> Result<Resolved, CodeError> {
        self.asked.lock().unwrap().push(format!("{name}@{}", spec.raw));
        let (real, kind) = spec.target(name);
        let ok = |m: &&Manifest| match kind {
            SpecKind::Range(r) => r.satisfies(m.parsed.as_ref().unwrap()),
            SpecKind::Version(v) => m.parsed.as_ref() == Some(v),
            _ => false,
        };
        let m = self.pkgs.get(real).into_iter().flatten().filter(ok).max_by(|a, b| a.parsed.cmp(&b.parsed));
        let m = m.ok_or_else(|| CodeError::new("ETARGET", format!("{name}@{}", spec.raw)))?;
        let id = m.id();
        Ok(Resolved { manifest: Arc::new(m.clone()), resolved: Some(format!("https://r/{id}.tgz")), integrity: Some(format!("sha512-{id}")) })
    }
    fn bundled(&self, p: &Resolved) -> Result<Vec<(String, Arc<Manifest>)>, CodeError> {
        Ok(self.bundles.get(p.manifest.name.as_deref().unwrap()).cloned().unwrap_or_default())
    }
}

/// `a@1.0.0 a>b@2.0.0`, with `b` nested in `a`.
fn show(r: &Resolution) -> String {
    let l = r.tree.to_lock(&Lockfile::default(), 3);
    let mut v: Vec<String> = l
        .packages
        .iter()
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, e)| format!("{}@{}", k.replace("/node_modules/", ">").replace("node_modules/", ""), e.version()))
        .collect();
    v.sort();
    v.join(" ")
}

fn deps(v: Value) -> Value {
    json!({ "dependencies": v })
}

#[test]
fn hoists_and_nests() {
    let m = Mock::new(json!({"a@1.0.0": deps(json!({"c": "^1"})), "b@1.0.0": deps(json!({"c": "^2"})), "c@1.0.0": {}, "c@1.5.0": {}, "c@2.0.0": {}}));
    assert_eq!(m.tree(deps(json!({"a": "1", "b": "1"}))), "a@1.0.0 b>c@2.0.0 b@1.0.0 c@1.5.0");
    // A direct dependency claims the top level.
    assert_eq!(m.tree(deps(json!({"a": "1", "b": "1", "c": "2"}))), "a>c@1.5.0 a@1.0.0 b@1.0.0 c@2.0.0");
}

#[test]
fn cycles_end() {
    let m = Mock::new(json!({"a@1.0.0": deps(json!({"b": "1"})), "b@1.0.0": deps(json!({"a": "1"})), "b@2.0.0": deps(json!({"a": "1"}))}));
    assert_eq!(m.tree(deps(json!({"a": "1", "b": "2"}))), "a>b@1.0.0 a@1.0.0 b@2.0.0");
}

#[test]
fn peers_are_installed_beside() {
    let m = Mock::new(json!({"plugin@1.0.0": {"peerDependencies": {"host": "^1"}}, "host@1.0.0": {}, "host@1.2.0": {}, "host@2.0.0": {}}));
    assert_eq!(m.tree(deps(json!({"plugin": "1"}))), "host@1.2.0 plugin@1.0.0");
    assert_eq!(m.tree(deps(json!({"plugin": "1", "host": "1.0.0"}))), "host@1.0.0 plugin@1.0.0");
    assert_eq!(m.tree(deps(json!({"plugin": "1", "host": "2"}))), "ERESOLVE");
    let r = m.run(deps(json!({"plugin": "1", "host": "2"})), None, Options { force: true, ..Default::default() }).unwrap();
    assert!(show(&r).contains("host@2.0.0"));
}

#[test]
fn optional_peers_are_not_installed_but_respected() {
    let m = Mock::new(json!({"p@1.0.0": {"peerDependencies": {"x": "1"}, "peerDependenciesMeta": {"x": {"optional": true}}}, "x@1.0.0": {}, "y@1.0.0": deps(json!({"x": "1"}))}));
    assert_eq!(m.tree(deps(json!({"p": "1"}))), "p@1.0.0");
    assert_eq!(m.tree(deps(json!({"p": "1", "y": "1"}))), "p@1.0.0 x@1.0.0 y@1.0.0");
}

#[test]
fn dev_dependencies_of_dependencies_are_ignored() {
    // `b` replaces a nested copy once the peer set moves it, which reloads
    // its edges while it is not attached to the tree.
    let m = Mock::new(json!({
        "a@1.0.0": deps(json!({"t": "^1"})), "b@1.0.0": deps(json!({"t": "1.0.0"})), "c@1.0.0": {"peerDependencies": {"t": "1.0.0"}},
        "t@1.0.0": {"devDependencies": {"junk": "1"}}, "t@1.1.0": {"devDependencies": {"junk": "1"}}, "junk@1.0.0": {}
    }));
    let lock = m.run(deps(json!({"a": "1"})), None, Options::default()).unwrap();
    assert_eq!(show(&lock), "a@1.0.0 t@1.1.0");
    let l = lock.tree.to_lock(&Lockfile::default(), 3);
    let r = m.run(deps(json!({"a": "1", "b": "1", "c": "1"})), Some(&l), Options::default()).unwrap();
    assert_eq!(show(&r), "a@1.0.0 b@1.0.0 c@1.0.0 t@1.0.0");
}

#[test]
fn optional_failures_are_dropped() {
    let m = Mock::new(json!({"a@1.0.0": {"optionalDependencies": {"gone": "1"}}, "x@1.0.0": deps(json!({"gone": "1"}))}));
    assert_eq!(m.tree(deps(json!({"a": "1"}))), "a@1.0.0");
    assert_eq!(m.tree(json!({"optionalDependencies": {"x": "1"}, "dependencies": {"a": "1"}})), "a@1.0.0");
    assert_eq!(m.tree(deps(json!({"x": "1"}))), "ETARGET");
}

#[test]
fn overrides_apply() {
    let m = Mock::new(json!({"a@1.0.0": deps(json!({"c": "^1"})), "b@1.0.0": deps(json!({"c": "^1"})), "c@1.0.0": {}, "c@1.9.0": {}, "c@3.0.0": {}}));
    let root = |o: Value| json!({"dependencies": {"a": "1", "b": "1"}, "overrides": o});
    assert_eq!(m.tree(root(json!({"c": "3.0.0"}))), "a@1.0.0 b@1.0.0 c@3.0.0");
    assert_eq!(m.tree(root(json!({"b": {"c": "1.0.0"}}))), "a@1.0.0 b>c@1.0.0 b@1.0.0 c@1.9.0");
    assert_eq!(m.tree(json!({"dependencies": {"c": "^1"}, "overrides": {"c": "3.0.0"}})), "EOVERRIDE");
}

#[test]
fn aliases_and_bundles() {
    let mut m = Mock::new(json!({"a@1.0.0": {"dependencies": {"in": "1", "out": "1"}, "bundleDependencies": ["in"]}, "out@1.0.0": {}, "react@17.0.0": {}, "react@18.0.0": {}}));
    m.bundles.insert("a".into(), vec![("node_modules/in".into(), Arc::new(Manifest::from_value(&json!({"name": "in", "version": "1.0.0"}))))]);
    assert_eq!(m.tree(deps(json!({"a": "1", "react": "18", "old": "npm:react@17"}))), "a>in@1.0.0 a@1.0.0 old@17.0.0 out@1.0.0 react@18.0.0");
}

#[test]
fn locked_versions_stay_until_updated() {
    let old = Mock::new(json!({"a@1.0.0": deps(json!({"c": "^1"})), "c@1.0.0": {}}));
    let l = old.run(deps(json!({"a": "1"})), None, Options::default()).unwrap().tree.to_lock(&Lockfile::default(), 3);
    let new = Mock::new(json!({"a@1.0.0": deps(json!({"c": "^1"})), "a@1.1.0": deps(json!({"c": "^1"})), "c@1.0.0": {}, "c@1.1.0": {}}));
    let same = new.run(deps(json!({"a": "1"})), Some(&l), Options::default()).unwrap();
    assert_eq!(show(&same), "a@1.0.0 c@1.0.0");
    // A complete lockfile needs no metadata at all.
    assert!(new.asked.lock().unwrap().is_empty());
    let up = |n: &str| show(&new.run(deps(json!({"a": "1"})), Some(&l), Options { update: vec![n.into()], ..Default::default() }).unwrap());
    assert_eq!(up("c"), "a@1.0.0 c@1.1.0");
    assert_eq!(up("a"), "a@1.1.0 c@1.0.0");
    let avoid = Options { avoid: vec![("c".into(), crate::semver::Range::parse_loose("<1.1").unwrap())], ..Default::default() };
    assert_eq!(show(&new.run(deps(json!({"a": "1"})), Some(&l), avoid).unwrap()), "a@1.0.0 c@1.1.0");
    // Dropping the dependency drops what only it needed.
    assert_eq!(show(&new.run(json!({}), Some(&l), Options::default()).unwrap()), "");
}

#[test]
fn dedupe_and_flags() {
    let m = Mock::new(json!({"a@1.0.0": deps(json!({"c": "*"})), "c@1.0.0": {}, "c@2.0.0": {}, "d@1.0.0": deps(json!({"e": "1"})), "e@1.0.0": {}}));
    let r = m.run(json!({"dependencies": {"a": "1", "c": "1"}, "devDependencies": {"d": "1"}}), None, Options::default()).unwrap();
    assert_eq!(show(&r), "a@1.0.0 c@1.0.0 d@1.0.0 e@1.0.0");
    let l = r.tree.to_lock(&Lockfile::default(), 3);
    assert!(l.packages["node_modules/e"].dev && !l.packages["node_modules/c"].dev);
}

#[test]
fn optional_peer_copies_are_kept_like_npm() {
    let m = Mock::new(json!({
        "a@1.0.0": deps(json!({"q": "1", "z": "1"})), "z@1.0.0": {},
        "q@1.0.0": {"peerDependencies": {"z": "2"}, "peerDependenciesMeta": {"z": {"optional": true}}}, "z@2.0.0": {}, "n@1.0.0": {}
    }));
    let root = deps(json!({"a": "1", "z": "1"}));
    let first = m.run(root.clone(), None, Options::default()).unwrap();
    let l = first.tree.to_lock(&Lockfile::default(), 3);
    // Whatever was decided from scratch is stable while nothing changes.
    let again = m.run(root, Some(&l), Options::default()).unwrap();
    assert_eq!(show(&first), show(&again));
    let more = m.run(deps(json!({"a": "1", "z": "1", "n": "1"})), Some(&l), Options::default()).unwrap();
    assert!(show(&more).contains("n@1.0.0"));
}

#[test]
fn unused_optional_peers_do_not_push_a_package_down() {
    // Since npm 11.21 nobody looks at `tn` here, whose own peer would conflict.
    let optional = json!({"peerDependencies": {"tn": "1"}, "peerDependenciesMeta": {"tn": {"optional": true}}});
    let pkgs = |more: &str| {
        let tn = json!({"peerDependencies": {"ts": "1"}});
        Mock::new(json!({"a@1.0.0": deps(json!({"cfg": "1"})), "cfg@1.0.0": optional, "tn@1.0.0": tn, more: {}, "ts@1.0.0": {}, "ts@2.0.0": {}}))
    };
    assert_eq!(pkgs("x@1.0.0").tree(deps(json!({"a": "1", "ts": "2"}))), "a@1.0.0 cfg@1.0.0 ts@2.0.0");
    // A copy that does not fit is in use, so the whole group is nested.
    assert_eq!(pkgs("tn@2.0.0").tree(deps(json!({"a": "1", "tn": "2", "ts": "2"}))), "a>cfg@1.0.0 a>tn@1.0.0 a>ts@1.0.0 a@1.0.0 tn@2.0.0 ts@2.0.0");
}
