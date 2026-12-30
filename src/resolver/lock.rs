//! Conversion between lockfiles and trees.

use crate::resolver::{tree::*, Provider};
use crate::lockfile::{name_of, Entry, Lockfile};
use crate::manifest::{fsutil, CodeError, DepType, Spec, SpecKind};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;

/// Populate a tree (holding only the root) with the packages of a lockfile.
pub fn load_lock(t: &mut Tree, lock: &Lockfile, p: &dyn Provider) -> Result<(), CodeError> {
    let abs = |t: &Tree, r: &str| match r.strip_prefix("file:") {
        Some(f) => format!("file:{}", fsutil::normalize(&t.root_path.join(f)).display()),
        None => r.to_string(),
    };
    let mut locs: Vec<(&String, &Entry)> = lock.packages.iter().filter(|(k, _)| !k.is_empty()).collect();
    // Directories first, then node_modules from the outside in, then links.
    locs.sort_by_key(|(k, e)| (k.contains("node_modules/"), e.link, k.matches("node_modules/").count()));
    let mut at: HashMap<&str, NodeId> = HashMap::from([("", t.root)]);
    for (loc, e) in locs {
        let in_nm = loc.contains("node_modules/");
        let mut manifest = e.manifest.clone();
        if !in_nm {
            let dir = t.root_path.join(loc);
            // The files on disk are authoritative for local packages.
            let Ok(m) = p.read_dir(&dir) else { continue };
            let name = m.name.clone().unwrap_or_else(|| crate::workspace::folder_name(&dir));
            let n = t.new_node(&name, std::sync::Arc::new(m));
            t.attach_top(n, loc.clone());
            t.load_edges(n, &[]);
            at.insert(loc, n);
            continue;
        }
        let name = name_of(loc);
        let parent = loc[..loc.len() - name.len() - "node_modules/".len()].trim_end_matches('/');
        let Some(parent) = at.get(parent).copied() else { continue };
        if e.link {
            let Some(r) = &e.resolved else { continue };
            let path = fsutil::normalize(&t.root_path.join(r.strip_prefix("file:").unwrap_or(r)));
            let target = match at.get(t.rel(&path).as_str()).copied() {
                Some(n) => n,
                None if path.join("package.json").exists() => t.link_target(&path, &Default::default())?,
                None => continue,
            };
            let n = t.new_node(name, t.node(target).manifest.clone());
            t.node_mut(n).link = Some((path, Some(target)));
            t.attach(parent, n);
            continue;
        }
        let mut resolved = e.resolved.as_deref().map(|r| abs(t, r));
        let mut integrity = e.integrity.clone();
        if lock.needs_inflate {
            // v1 lockfiles do not record dependencies; ask the registry once.
            let raw = match (&e.resolved, e.version()) {
                (Some(r), "") => r.clone(),
                (_, v) => v.to_string(),
            };
            let real = e.name.as_deref().unwrap_or(name);
            if let Ok(r) = Spec::resolve(Some(real), &raw, &t.root_path).and_then(|s| p.fetch(real, &s)) {
                manifest = r.manifest;
                resolved = resolved.filter(|r| r.contains(':')).or(r.resolved);
                integrity = integrity.or(r.integrity);
            }
        } else if manifest.name.is_none() {
            let mut m = (*manifest).clone();
            m.name = Some(e.package_name(loc).to_string());
            manifest = std::sync::Arc::new(m);
        }
        let n = t.new_node(name, manifest);
        let node = t.node_mut(n);
        (node.resolved, node.integrity, node.in_bundle) = (resolved, integrity, e.in_bundle);
        node.locked_extraneous = e.extraneous;
        t.from_lock = true;
        t.attach(parent, n);
        t.load_edges(n, &[]);
        at.insert(loc, n);
    }
    Ok(())
}

impl Tree {
    /// Assign override rules top-down, as if the tree had just been resolved.
    pub(crate) fn propagate_overrides(&mut self) {
        if self.overrides.is_empty() {
            return;
        }
        let mut queue = vec![self.root];
        queue.extend(self.tops.iter().filter(|t| self.node(**t).is_workspace));
        let mut i = 0;
        while i < queue.len() {
            let n = queue[i];
            i += 1;
            for e in self.node(n).edges_out.values().copied().collect::<Vec<_>>() {
                self.apply_override(e);
                let (to, rule) = (self.edge(e).to, self.edge(e).rule);
                if let Some(t) = to.filter(|t| self.node(*t).rule.is_none()) {
                    self.node_mut(t).rule = rule;
                    queue.push(t);
                }
            }
        }
    }

    fn portable(&self, r: &str) -> String {
        match r.strip_prefix("file:") {
            Some(f) => format!("file:{}", self.rel(Path::new(f))),
            None => r.to_string(),
        }
    }

    pub fn to_lock(&self, base: &Lockfile, version: u8) -> Lockfile {
        let root = self.node(self.root);
        let mut l = Lockfile {
            version,
            name: Some(root.name.to_string()),
            project_version: root.manifest.version.clone(),
            style: base.style.clone(),
            ..Default::default()
        };
        for n in self.inventory() {
            let node = self.node(n);
            let loc = self.location(n);
            if let Some((path, target)) = &node.link {
                let resolved = target.map_or_else(|| self.rel(path), |t| self.location(t));
                l.packages.insert(loc, Entry { resolved: Some(resolved), link: true, manifest: node.manifest.clone(), ..Default::default() });
                continue;
            }
            let m = &node.manifest;
            let folder = match node.parent {
                Some(_) => node.name.to_string(),
                None => crate::workspace::folder_name(&self.root_path.join(&loc)),
            };
            let name = m.name.clone().filter(|x| n == self.root || *x != folder);
            // npm does not record integrity for git dependencies.
            let git = node.resolved.as_deref().is_some_and(|r| r.starts_with("git"));
            l.packages.insert(loc, Entry {
                manifest: m.clone(),
                name,
                resolved: node.resolved.as_deref().map(|r| self.portable(r)),
                integrity: node.integrity.clone().filter(|_| !git),
                link: false,
                in_bundle: node.in_bundle,
                dev: node.dev && !node.extraneous,
                optional: node.optional && !node.extraneous,
                dev_optional: node.dev_optional && !node.extraneous,
                peer: node.peer && !node.extraneous,
                extraneous: node.extraneous,
            });
        }
        if version == 2 {
            l.legacy = self.legacy(self.root, &mut vec![]).get("dependencies").cloned();
        }
        l
    }

    /// The nested tree format of lockfile v1, embedded in v2 files.
    fn legacy(&self, n: NodeId, path: &mut Vec<NodeId>) -> Map<String, Value> {
        let node = self.node(n);
        let mut m = Map::new();
        let mut edges: Vec<&Edge> = self.edges_in(n).filter(|e| self.valid(e)).collect();
        edges.sort_by(|a, b| {
            let k = |e: &Edge| {
                let l = self.location(e.from);
                (l.matches("node_modules").count(), crate::manifest::collation_key(l.rsplit("node_modules").next().unwrap()))
            };
            k(a).cmp(&k(b))
        });
        let spec = edges.first().map(|e| &e.spec);
        let version = node.manifest.version.clone().unwrap_or_default();
        let mut plain = false;
        let v = match (&node.link, node.resolved.as_deref(), spec.map(|s| &s.kind)) {
            (Some((p, _)), ..) => format!("file:{}", self.rel(p)),
            (_, Some(r), _) if r.starts_with("git") => {
                m.insert("from".into(), json!(spec.map(|s| match &s.name {
                    Some(n) => format!("{n}@{}", s.raw),
                    None => s.raw.clone(),
                })));
                r.to_string()
            }
            (_, Some(r), Some(SpecKind::File(_) | SpecKind::Remote(_))) => self.portable(r),
            (_, Some(r), None) if r.starts_with("file:") => self.portable(r),
            _ => {
                plain = true;
                match &node.manifest.name {
                    Some(real) if **real != *node.name => format!("npm:{real}@{version}"),
                    _ => version,
                }
            }
        };
        m.insert("version".into(), json!(v));
        if node.in_bundle {
            m.insert("bundled".into(), json!(true));
        }
        if node.link.is_none() {
            if let Some(r) = node.resolved.as_ref().filter(|_| plain) {
                m.insert("resolved".into(), json!(r));
            }
            if let Some(i) = node.integrity.as_ref().filter(|_| !v.starts_with("git")) {
                m.insert("integrity".into(), json!(i));
            }
            let flags = [("peer", node.peer), ("devOptional", node.dev_optional), ("dev", node.dev), ("optional", node.optional)];
            for (k, _) in flags.iter().filter(|f| f.1) {
                m.insert((*k).into(), json!(true));
            }
        }
        let depender = node.link.as_ref().and_then(|l| l.1).unwrap_or(n);
        if !self.node(depender).edges_out.is_empty() {
            let req: Map<_, _> = self
                .edges_out(depender)
                .filter(|e| !e.ty.is_peer() && e.ty != DepType::Workspace)
                .map(|e| (e.name.to_string(), json!(e.spec.raw)))
                .collect();
            m.insert("requires".into(), Value::Object(req));
        }
        path.push(depender);
        let mut kids = Map::new();
        for c in self.children(depender) {
            let target = self.node(c).link.as_ref().and_then(|l| l.1).unwrap_or(c);
            if !path.contains(&target) {
                kids.insert(self.node(c).name.to_string(), Value::Object(self.legacy(c, path)));
            }
        }
        path.pop();
        if !kids.is_empty() {
            m.insert("dependencies".into(), Value::Object(kids));
        }
        m
    }
}
