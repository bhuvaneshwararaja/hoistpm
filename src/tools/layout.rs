//! What Node.js finds in an installed project, whatever installed it. Works for
//! flat, nested and symlinked `node_modules`.

use crate::manifest::{fsutil, Manifest};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub struct Package {
    pub name: String,
    pub version: String,
    /// What each dependency resolves to.
    pub deps: BTreeMap<String, Option<usize>>,
    /// Dependencies that must be there.
    pub required: BTreeSet<String>,
    pub peers: BTreeSet<String>,
}

pub struct Layout {
    root: PathBuf,
    /// The project and its workspaces come first.
    pub packages: Vec<Package>,
    pub importers: usize,
}

impl Layout {
    /// `importers` are locations relative to `root`, starting with the root itself.
    pub fn read(root: &Path, importers: &[String]) -> std::io::Result<Layout> {
        let root = fsutil::canonicalize(root)?;
        let mut l = Layout { root, packages: vec![], importers: importers.len() };
        let mut dirs: Vec<PathBuf> = importers.iter().map(|i| if i.is_empty() { l.root.clone() } else { l.root.join(i) }).collect();
        let mut index: HashMap<PathBuf, usize> = dirs.iter().cloned().zip(0..).collect();
        let mut at = 0;
        while at < dirs.len() {
            let dir = dirs[at].clone();
            let m = Manifest::read(&dir).unwrap_or_default();
            let mut deps = BTreeMap::new();
            let own = [&m.dependencies, &m.optional_dependencies, &m.peer_dependencies];
            let dev = (at < l.importers).then_some(&m.dev_dependencies);
            for name in own.into_iter().chain(dev).flat_map(|d| d.keys()) {
                let to = l.find(&dir, name).map(|d| {
                    *index.entry(d.clone()).or_insert_with(|| {
                        dirs.push(d);
                        dirs.len() - 1
                    })
                });
                deps.insert(name.clone(), to);
            }
            let optional = |n: &String| m.optional_dependencies.contains_key(n) || (m.peer_optional.contains(n) && !m.dependencies.contains_key(n));
            l.packages.push(Package {
                name: m.name.clone().unwrap_or_default(),
                version: m.version.clone().unwrap_or_default(),
                required: deps.keys().filter(|n| !optional(n)).cloned().collect(),
                peers: m.peer_dependencies.keys().filter(|n| !m.dependencies.contains_key(*n)).cloned().collect(),
                deps,
            });
            at += 1;
        }
        Ok(l)
    }

    /// The directory `require(name)` leads to from a file in `from`.
    fn find(&self, from: &Path, name: &str) -> Option<PathBuf> {
        from.ancestors()
            .take_while(|d| d.starts_with(&self.root))
            .filter(|d| !d.ends_with("node_modules"))
            .map(|d| d.join("node_modules").join(name))
            .find(|d| d.join("package.json").is_file())
            .and_then(|d| fsutil::canonicalize(&d).ok())
    }

    /// Whether code in an importer can load a package.
    pub fn provides(&self, importer: &str, name: &str) -> bool {
        self.find(&if importer.is_empty() { self.root.clone() } else { self.root.join(importer) }, name).is_some()
    }

    pub fn id(&self, i: usize) -> String {
        format!("{}@{}", self.packages[i].name, self.packages[i].version)
    }
    /// Installed versions by name, without the project's own packages.
    pub fn versions(&self) -> BTreeMap<&str, BTreeSet<&str>> {
        let mut out: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for p in &self.packages[self.importers..] {
            out.entry(&p.name).or_default().insert(&p.version);
        }
        out
    }
    /// Required dependencies that cannot be loaded: `(package, dependency)`.
    pub fn missing(&self) -> BTreeSet<(String, String)> {
        let all = (0..self.packages.len()).flat_map(|i| self.packages[i].deps.iter().map(move |d| (i, d)));
        all.filter(|(i, (n, to))| to.is_none() && self.packages[*i].required.contains(*n)).map(|(i, (n, _))| (self.id(i), n.clone())).collect()
    }
    /// Packages whose peer dependency is another copy than the one their user
    /// loads: `(package, peer, user)`.
    pub fn mixed(&self) -> BTreeSet<(String, String, String)> {
        let mut out = BTreeSet::new();
        for (u, user) in self.packages.iter().enumerate() {
            for lib in user.deps.values().flatten() {
                for peer in &self.packages[*lib].peers {
                    let (Some(Some(a)), Some(Some(b))) = (self.packages[*lib].deps.get(peer), user.deps.get(peer)) else { continue };
                    if a != b {
                        out.insert((self.id(*lib), peer.clone(), self.id(u)));
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(dir: &Path, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("package.json"), text).unwrap();
    }

    #[test]
    fn follows_node_resolution() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        package(r, r#"{"name": "app", "dependencies": {"ui": "1", "react": "18"}, "optionalDependencies": {"gone": "1"}}"#);
        package(&r.join("node_modules/ui"), r#"{"name": "ui", "version": "1.0.0", "peerDependencies": {"react": "*"}, "dependencies": {"lost": "1"}}"#);
        package(&r.join("node_modules/ui/node_modules/react"), r#"{"name": "react", "version": "17.0.0"}"#);
        package(&r.join("node_modules/react"), r#"{"name": "react", "version": "18.0.0"}"#);
        let l = Layout::read(r, &["".into()]).unwrap();
        assert_eq!(l.versions()["react"], BTreeSet::from(["17.0.0", "18.0.0"]));
        assert_eq!(l.missing(), BTreeSet::from([("ui@1.0.0".into(), "lost".into())]));
        assert_eq!(l.mixed(), BTreeSet::from([("ui@1.0.0".into(), "react".into(), "app@".into())]));
        assert!(l.provides("", "react") && !l.provides("", "gone"));
    }
}
