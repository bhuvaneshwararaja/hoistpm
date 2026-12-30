//! The ideal-tree build loop and virtual peer sets.

use crate::tree::*;
use crate::{Provider, Resolved};
use crate::place::Verdict;
use hoistpm_manifest::{collation_key, locale_cmp, CodeError, DepType, Platform, SpecKind};
use hoistpm_workspace::Workspaces;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub force: bool,
    pub strict_peer_deps: bool,
    pub prefer_dedupe: bool,
    /// npm's `install-strategy=nested`.
    pub nested: bool,
    /// Names to move to the newest version their ranges allow.
    pub update: Vec<String>,
    /// Package versions to move away from, as `(name, vulnerable range)`.
    pub avoid: Vec<(String, hoistpm_semver::Range)>,
    /// Direct dependencies named on the command line: `(importer dir, name)`.
    pub explicit: Vec<(String, String)>,
    pub engine_strict: bool,
}

impl Options {
    pub(crate) fn wants_update(&self, t: &Tree, n: NodeId) -> bool {
        let node = t.node(n);
        self.update.iter().any(|u| **u == *node.name) || self.vulnerable(t, n)
    }
    fn vulnerable(&self, t: &Tree, n: NodeId) -> bool {
        let m = &t.node(n).manifest;
        self.avoid.iter().any(|(name, r)| m.name.as_deref() == Some(name) && m.parsed.as_ref().is_some_and(|v| r.satisfies(v)))
    }
}

pub struct Resolution {
    pub tree: Tree,
    pub warnings: Vec<String>,
    /// Whether anything was added, replaced or removed relative to the input.
    pub changed: bool,
}

/// Shallow nodes first, then by path, then in order of arrival.
type Visit = (u32, Vec<u8>, u32, NodeId);

struct Builder<'a> {
    t: Tree,
    p: &'a dyn Provider,
    o: &'a Options,
    queue: BinaryHeap<Reverse<Visit>>,
    seq: u32,
    seen: FxHashSet<NodeId>,
    failures: Vec<NodeId>,
    virtual_roots: FxHashMap<NodeId, NodeId>,
    links: Vec<NodeId>,
    explicit: FxHashSet<EdgeId>,
    changed: bool,
}

/// Complete `tree` so that every dependency is satisfied.
pub fn resolve(tree: Tree, provider: &dyn Provider, platform: &Platform, o: &Options) -> Result<Resolution, CodeError> {
    let mut b = Builder {
        t: tree,
        p: provider,
        o,
        queue: BinaryHeap::new(),
        seq: 0,
        seen: Default::default(),
        failures: vec![],
        virtual_roots: Default::default(),
        links: vec![],
        explicit: Default::default(),
        changed: false,
    };
    let root = b.t.root;
    for e in b.t.edges_out(root) {
        if !e.spec.raw.is_empty() && e.spec != e.raw_spec && b.t.overrides.value(e.rule.unwrap_or(0), &e.name).is_some_and(|v| !v.starts_with('$')) {
            return Err(CodeError::new("EOVERRIDE", format!("Override for {}@{} conflicts with direct dependency", e.name, e.raw_spec.raw)));
        }
    }
    for n in b.t.inventory() {
        if b.t.edges_out(n).any(|e| !b.t.valid(e)) || b.t.edges_out(n).any(|e| e.to.is_some_and(|t| o.wants_update(&b.t, t))) {
            // Link targets are visited after the root, through their links.
            if b.t.node(n).parent.is_some() || n == root {
                b.push(n);
            }
        }
        if b.t.node(n).link.as_ref().is_some_and(|l| l.1.is_some()) {
            b.links.push(n);
        }
    }
    for (dir, name) in &o.explicit {
        if let Some(top) = b.t.top_at(dir) {
            let k = b.t.sym(name);
            b.explicit.extend(b.t.edge_named(top, k));
            b.push(top);
        }
    }
    b.push(root);
    b.run()?;
    b.finish(platform)
}

impl Builder<'_> {
    fn push(&mut self, n: NodeId) {
        self.seq += 1;
        let k = (self.t.depth(n), collation_key(&self.t.location(n)), self.seq, n);
        self.queue.push(Reverse(k));
    }

    fn run(&mut self) -> Result<(), CodeError> {
        loop {
            while let Some(Reverse((_, _, _, n))) = self.queue.pop() {
                if self.t.node(n).root == self.t.root && self.seen.insert(n) {
                    self.step(n)?;
                }
            }
            for l in std::mem::take(&mut self.links) {
                if self.t.node(l).root != self.t.root {
                    continue;
                }
                let Some(target) = self.t.node(l).link.as_ref().and_then(|l| l.1) else { continue };
                let owned = self.t.node(target).parent.is_some() || self.t.node(target).fs_parent.is_some();
                if owned && !self.seen.contains(&target) {
                    self.push(target);
                }
            }
            if self.queue.is_empty() {
                return Ok(());
            }
        }
    }

    fn problem_edges(&self, n: NodeId) -> Vec<EdgeId> {
        let t = &self.t;
        let node = t.node(n);
        let own = n == t.root || node.is_workspace;
        let ids = node.edges_out.values().copied();
        ids.filter(|id| {
            let e = t.edge(*id);
            if !own && node.manifest.bundle.iter().any(|b| **b == *e.name) && e.to.is_some_and(|x| t.node(x).in_bundle) {
                return false;
            }
            let Some(to) = e.to else { return e.ty != DepType::PeerOptional || self.explicit.contains(id) };
            if self.failures.contains(&to) || t.node(to).in_shrinkwrap {
                return false;
            }
            if !t.valid(e) {
                return true;
            }
            !t.node(to).is_workspace && (self.o.wants_update(t, to) || self.explicit.contains(id))
        })
        .collect()
    }

    fn step(&mut self, n: NodeId) -> Result<(), CodeError> {
        self.load_bundle(n)?;
        let mut tasks: Vec<(EdgeId, NodeId)> = vec![];
        for id in self.problem_edges(n) {
            let e = self.t.edge(id).clone();
            if e.peer_conflicted {
                continue;
            }
            let vr = self.virtual_root(n, true);
            // Reuse what an earlier sibling already pulled in as a peer.
            let have = self.t.edge_named(vr, e.key).map(|x| self.t.edge(x)).filter(|x| self.t.valid(x)).and_then(|x| x.to);
            let have = have.filter(|d| self.t.satisfied_by(&e, *d));
            let dep = match have.or_else(|| self.existing_peer(id)) {
                Some(d) => d,
                None => {
                    let mut required = FxHashSet::from_iter([n]);
                    self.node_from_edge(id, e.ty.is_peer().then_some(vr), None, &mut required)?
                }
            };
            tasks.push((id, dep));
        }
        tasks.sort_by(|a, b| locale_cmp(&self.t.edge(a.0).name, &self.t.edge(b.0).name));
        for (id, dep) in tasks {
            let mut placed = vec![];
            self.t.place_dep(id, dep, self.explicit.contains(&id), self.o, &mut placed)?;
            for p in placed {
                self.changed = true;
                if self.t.node(p.placed).error.is_some() {
                    self.failures.push(p.placed);
                }
                // Dependents that no longer resolve correctly are revisited.
                for i in self.t.node(p.placed).edges_in.iter().copied().collect::<Vec<_>>() {
                    let e = self.t.edge(i);
                    if i == p.edge || e.peer_conflicted || self.t.valid(e) {
                        continue;
                    }
                    let from = e.from;
                    self.seen.remove(&from);
                    self.push(from);
                }
                debug_assert_ne!(p.verdict, Verdict::Conflict);
                self.push(p.placed);
                for d in p.need_evaluation {
                    self.seen.remove(&d);
                    self.push(d);
                }
            }
        }
        for t in self.t.edges_out(n).filter_map(|e| e.to).collect::<Vec<_>>() {
            if self.t.node(t).link.as_ref().is_some_and(|l| l.1.is_some()) {
                self.links.push(t);
            }
        }
        Ok(())
    }

    /// A copy elsewhere in the tree that an optional peer dependency accepts.
    /// Using it avoids adding a package that nobody asked for.
    fn existing_peer(&self, id: EdgeId) -> Option<NodeId> {
        let e = self.t.edge(id);
        if e.ty != DepType::PeerOptional || self.explicit.contains(&id) || e.to.is_some_and(|t| self.o.wants_update(&self.t, t)) {
            return None;
        }
        let mut queue: VecDeque<NodeId> = self.t.children(self.t.resolve_parent(e.from).unwrap_or(e.from)).collect();
        while let Some(n) = queue.pop_front() {
            if self.t.node(n).key == e.key && !self.t.node(n).in_bundle && self.t.satisfied_by(e, n) {
                return Some(n);
            }
            queue.extend(self.t.children(n));
        }
        None
    }

    /// A stand-in for `n` whose children are candidate dependencies.
    fn virtual_root(&mut self, n: NodeId, reuse: bool) -> NodeId {
        if let Some(v) = self.virtual_roots.get(&n).filter(|_| reuse) {
            return *v;
        }
        let src = self.t.node(n).source_ref.unwrap_or(n);
        let (name, m, rule) = (self.t.node(n).name.clone(), self.t.node(n).manifest.clone(), self.t.node(n).rule);
        let v = self.t.new_node(&name, m);
        (self.t.node_mut(v).source_ref, self.t.node_mut(v).rule) = (Some(src), rule);
        self.t.load_edges(v, &[]);
        self.virtual_roots.insert(n, v);
        v
    }

    fn node_from_edge(&mut self, edge: EdgeId, parent: Option<NodeId>, second: Option<EdgeId>, required: &mut FxHashSet<NodeId>) -> Result<NodeId, CodeError> {
        let from = self.t.edge(edge).from;
        let parent = parent.unwrap_or_else(|| self.virtual_root(from, false));
        let first = self.node_from_spec(edge, parent);
        let mut node = first;
        if let Some(s) = second.filter(|s| !self.t.valid(self.t.edge(*s))) {
            let alt = self.node_from_spec(s, parent);
            // Prefer the narrower choice if both dependents accept it.
            if self.t.valid(self.t.edge(edge)) {
                node = alt;
            }
        }
        self.t.attach(parent, node);
        let req = |s: &Self, e: EdgeId| required.contains(&s.t.edge(e).from) && s.t.edge(e).ty != DepType::PeerOptional;
        if req(self, edge) || second.is_some_and(|s| req(self, s)) {
            required.insert(node);
        }
        if self.t.global && from == self.t.root {
            return Ok(node);
        }
        self.load_peer_set(node, required)?;
        Ok(node)
    }

    /// Load a node's peers next to it, recursively.
    fn load_peer_set(&mut self, node: NodeId, required: &mut FxHashSet<NodeId>) -> Result<(), CodeError> {
        let mut peers: Vec<EdgeId> = self.t.node(node).edges_out.values().copied().collect();
        peers.retain(|e| {
            let e = self.t.edge(*e);
            e.ty.is_peer() && !(e.to.is_some() && self.t.valid(e))
        });
        peers.sort_by(|a, b| locale_cmp(&self.t.edge(*a).name, &self.t.edge(*b).name));
        for id in peers {
            let Some(parent) = self.t.node(node).parent else { break };
            let e = self.t.edge(id).clone();
            if e.to.is_some() && self.t.valid(&e) {
                continue;
            }
            let parent_edge = self.t.edge_named(parent, e.key);
            let src = self.t.node(parent).source_ref.unwrap_or(parent);
            let mine = src == self.t.root || self.t.node(src).is_workspace;
            let conflict_ok = self.o.force || (!mine && !self.o.strict_peer_deps);
            if e.to.is_none() {
                let Some(pe) = parent_edge else {
                    // An optional peer matters only if the real tree has a copy
                    // that does not fit: the set must then be nested.
                    if e.ty == DepType::PeerOptional && self.t.resolve(src, e.key).is_none_or(|c| self.t.satisfied_by(&e, c)) {
                        continue;
                    }
                    self.node_from_edge(id, Some(parent), None, required)?;
                    continue;
                };
                let dep = self.node_from_edge(pe, Some(parent), Some(id), required)?;
                if self.t.valid(self.t.edge(id)) {
                    continue;
                }
                if conflict_ok || !required.contains(&dep) || self.failures.contains(&dep) {
                    self.t.edges[id as usize].peer_conflicted = true;
                    continue;
                }
                if self.t.node(node).parent.is_none() {
                    break; // replaced by a compatible peer meanwhile
                }
                let e = self.t.edge(id);
                return Err(self.t.eresolve(src, e, e.to));
            }
            // Something is there that does not fit; look for a version that
            // satisfies everyone.
            let current = e.to.unwrap();
            let dep = self.node_from_edge(id, None, None, required)?;
            if self.t.can_replace(dep, current, &[]) {
                self.node_from_edge(id, Some(parent), None, required)?;
                continue;
            }
            if conflict_ok || !required.contains(&e.from) || self.failures.contains(&current) {
                continue;
            }
            return Err(self.t.eresolve(src, &e, Some(current)));
        }
        Ok(())
    }

    /// Fetch the package an edge asks for and add it to a virtual root.
    fn node_from_spec(&mut self, edge: EdgeId, parent: NodeId) -> NodeId {
        let e = self.t.edge(edge).clone();
        let fail = |b: &mut Self, er: CodeError| {
            let from = b.t.describe(e.from);
            let msg = if er.message.contains("\n") { er.message.clone() } else { format!("{}\n  required by {from}", er.message) };
            let n = b.t.new_node(&e.name, Default::default());
            b.t.node_mut(n).error = Some(Rc::new(CodeError { code: er.code, message: msg }));
            b.t.attach(parent, n);
            b.failures.push(n);
            n
        };
        if let Some(b) = &e.bad {
            return fail(self, (**b).clone());
        }
        // A workspace that satisfies the range always wins over the registry.
        let k = e.key;
        let ws = self.t.edge_named(self.t.root, k).map(|x| self.t.edge(x)).filter(|x| x.ty == DepType::Workspace);
        let ws = ws.and_then(|x| x.to).filter(|w| self.t.satisfied_by(&e, *w));
        let dir = match (&e.spec.kind, ws) {
            (SpecKind::Directory(p), _) => Some(p.clone()),
            (_, Some(w)) => self.t.node(w).link.as_ref().map(|l| l.0.clone()),
            _ => None,
        };
        if let Some(dir) = dir {
            let m = match self.p.read_dir(&dir) {
                Ok(m) => m,
                Err(er) if e.ty == DepType::Workspace => return fail(self, er),
                Err(_) if dir.is_dir() => Default::default(),
                Err(_) => return fail(self, CodeError::new("ENOENT", format!("Could not find {} at {}", e.name, dir.display()))),
            };
            let n = self.t.new_node(&e.name, Arc::new(m));
            self.t.node_mut(n).link = Some((dir, None));
            self.t.attach(parent, n);
            return n;
        }
        match self.p.fetch(&e.name, &e.spec) {
            Ok(r) => {
                let n = self.t.new_node(&e.name, r.manifest);
                let node = self.t.node_mut(n);
                (node.resolved, node.integrity, node.rule) = (r.resolved, r.integrity, e.rule);
                self.t.attach(parent, n);
                self.t.load_edges(n, &[]);
                n
            }
            Err(er) => fail(self, er),
        }
    }

    /// Bundled packages come with the tarball and are not resolved.
    fn load_bundle(&mut self, n: NodeId) -> Result<(), CodeError> {
        let node = self.t.node(n);
        if node.manifest.bundle.is_empty() || node.parent.is_none() || node.link.is_some() || node.in_bundle || node.error.is_some() {
            return Ok(());
        }
        if self.t.children(n).any(|c| self.t.node(c).in_bundle) {
            return Ok(());
        }
        let r = Resolved { manifest: node.manifest.clone(), resolved: node.resolved.clone(), integrity: node.integrity.clone() };
        for (loc, m) in self.p.bundled(&r)? {
            let mut at = n;
            let names: Vec<&str> = loc.split("node_modules/").skip(1).map(|s| s.trim_end_matches('/')).collect();
            let Some((name, up)) = names.split_last() else { continue };
            if !up.iter().all(|u| self.t.child(at, u).map(|c| at = c).is_some()) {
                continue;
            }
            let c = self.t.new_node(name, m);
            self.t.node_mut(c).in_bundle = true;
            self.t.attach(at, c);
            self.t.load_edges(c, &[]);
        }
        Ok(())
    }

    fn finish(mut self, platform: &Platform) -> Result<Resolution, CodeError> {
        let before = self.t.inventory().len();
        let kept: FxHashSet<NodeId> = self.t.inventory().into_iter().filter(|n| self.t.node(*n).locked_extraneous).collect();
        self.t.calc_flags();
        // Like npm, a tree built from scratch keeps packages that are only
        // there to satisfy an optional peer, and so does an unchanged one.
        let prune = |n: NodeId| self.t.from_lock && (self.changed || !kept.contains(&n));
        let doomed: Vec<NodeId> = self.t.inventory().into_iter().filter(|n| prune(*n)).collect();
        for n in doomed {
            if self.t.node(n).extraneous && n != self.t.root && self.t.node(n).root == self.t.root {
                if self.t.node(n).parent.is_none() {
                    self.t.tops.retain(|t| *t != n);
                }
                self.t.detach(n);
            }
        }
        // Optional dependencies that failed to load take their dependents with
        // them, up to the optional edge; anything else is fatal.
        for f in std::mem::take(&mut self.failures) {
            if self.t.node(f).root != self.t.root {
                continue;
            }
            if !self.t.node(f).optional {
                return Err((**self.t.node(f).error.as_ref().unwrap()).clone());
            }
            for d in self.t.optional_set(f) {
                if !self.t.is_top(d) {
                    self.t.detach(d);
                }
            }
        }
        let mut warnings = vec![];
        for n in self.t.inventory() {
            let node = self.t.node(n);
            if node.optional || node.parent.is_none() || node.link.is_some() || node.in_bundle {
                continue;
            }
            if !platform.supports(&node.manifest) && !self.o.force {
                let m = &node.manifest;
                return Err(CodeError::new("EBADPLATFORM", format!(
                    "Unsupported platform for {}: wanted {{\"os\":{:?},\"cpu\":{:?}}} (current: {{\"os\":\"{}\",\"cpu\":\"{}\"}})",
                    m.id(), m.os, m.cpu, platform.os, platform.cpu
                )));
            }
            if !platform.engine_ok(&node.manifest) {
                let msg = format!(
                    "EBADENGINE Unsupported engine: {} requires node {} (current: v{})",
                    node.manifest.id(), node.manifest.engines_node().unwrap_or(""), platform.node.as_ref().unwrap()
                );
                if self.o.engine_strict {
                    return Err(CodeError::new("EBADENGINE", msg));
                }
                warnings.push(msg);
            }
        }
        let changed = self.changed || self.t.inventory().len() != before;
        Ok(Resolution { tree: self.t, warnings, changed })
    }
}

impl Tree {
    /// The node for a linked directory, created on first use.
    pub(crate) fn link_target(&mut self, path: &Path, _o: &Options) -> Result<NodeId, CodeError> {
        let dir = self.rel(path);
        if let Some(t) = self.top_at(&dir) {
            return Ok(t);
        }
        let m = hoistpm_manifest::Manifest::read(path).unwrap_or_default();
        let name = m.name.clone().unwrap_or_else(|| hoistpm_workspace::folder_name(path));
        let n = self.new_node(&name, Arc::new(m));
        self.attach_top(n, dir);
        self.load_edges(n, &[]);
        Ok(n)
    }

    /// Register workspaces: the root gets an edge to each, and their
    /// directories become nodes even before they are linked.
    pub fn add_workspaces(&mut self, ws: &Workspaces) {
        let list: Vec<_> = ws.values().map(|w| (w.name.clone(), w.path.clone())).collect();
        for w in ws.values() {
            let n = match self.top_at(&w.location) {
                Some(n) => {
                    self.node_mut(n).manifest = Arc::new(w.manifest.clone());
                    n
                }
                None => {
                    let n = self.new_node(&w.name, Arc::new(w.manifest.clone()));
                    self.attach_top(n, w.location.clone());
                    n
                }
            };
            self.node_mut(n).is_workspace = true;
            self.node_mut(n).rule = self.node(self.root).rule;
            self.load_edges(n, &[]);
        }
        let root = self.root;
        self.load_edges(root, &list);
        for (name, path) in list {
            // Place links up front: they never conflict and are always wanted.
            let k = self.sym(&name);
            let have = self.node(root).children.get(&k).copied();
            if have.is_some_and(|h| self.node(h).link.as_ref().is_some_and(|l| l.0 == path)) {
                self.node_mut(have.unwrap()).is_workspace = true;
                continue;
            }
            let t = self.top_at(&self.rel(&path)).unwrap();
            let l = self.new_node(&name, self.node(t).manifest.clone());
            self.node_mut(l).link = Some((path, Some(t)));
            self.node_mut(l).is_workspace = true;
            self.attach(root, l);
        }
        self.propagate_overrides();
    }

    pub(crate) fn calc_flags(&mut self) {
        for n in self.inventory() {
            let x = self.node_mut(n);
            (x.dev, x.optional, x.dev_optional, x.peer, x.extraneous) = (true, true, true, true, true);
        }
        let r = self.root;
        let x = self.node_mut(r);
        (x.dev, x.optional, x.dev_optional, x.peer, x.extraneous) = (false, false, false, false, false);
        let mut queue = vec![r];
        while let Some(n) = queue.pop() {
            let node = self.node(n).clone();
            if let Some((_, t)) = node.link {
                let Some(t) = t else { continue };
                let x = self.node_mut(t);
                let old = (x.dev, x.optional, x.dev_optional, x.peer, x.extraneous);
                let new = (
                    x.dev && node.dev,
                    x.optional && node.optional,
                    x.dev_optional && node.dev_optional,
                    x.peer && node.peer,
                    x.extraneous && node.extraneous,
                );
                if new != old {
                    (x.dev, x.optional, x.dev_optional, x.peer, x.extraneous) = new;
                    queue.push(t);
                }
                continue;
            }
            for id in node.edges_out.values() {
                let e = self.edge(*id);
                let (dev, optional, peer) = (e.ty == DepType::Dev, e.ty.is_optional(), e.ty.is_peer());
                let Some(t) = e.to else { continue };
                let x = self.node_mut(t);
                let mut ch = false;
                let mut unset = |f: &mut bool, c: bool| {
                    ch |= *f && c;
                    *f &= !c;
                };
                unset(&mut x.extraneous, !node.extraneous && !(peer && optional));
                unset(&mut x.dev, !node.dev && !dev);
                unset(&mut x.optional, !node.optional && !optional);
                unset(&mut x.dev_optional, !node.dev_optional && !node.dev && !node.optional && !dev && !optional);
                unset(&mut x.peer, !node.peer && !peer);
                if ch {
                    queue.push(t);
                }
            }
        }
        for n in self.inventory() {
            let x = self.node_mut(n);
            if x.dev || x.optional {
                x.dev_optional = false;
            }
        }
    }

    /// The nodes to drop when an optional dependency cannot be installed.
    pub fn optional_set(&self, n: NodeId) -> Vec<NodeId> {
        let mut set = vec![n];
        let mut i = 0;
        while i < set.len() {
            for e in self.edges_in(set[i]).filter(|e| !e.ty.is_optional()) {
                if !set.contains(&e.from) {
                    set.push(e.from);
                }
            }
            i += 1;
        }
        let s = set.clone();
        self.dep_set(set, |e| !e.to.is_some_and(|t| s.contains(&t))).into_iter().collect()
    }

    /// Edges that a frozen install (`ci`) would have to fix.
    pub fn problems(&self) -> Vec<String> {
        let mut out = vec![];
        for n in self.inventory() {
            let ext = self.node(n).parent.is_none() && self.node(n).dir.starts_with("..");
            for e in self.edges_out(n) {
                if ext || self.valid(e) || (e.ty.is_peer() && !self.is_top(n)) {
                    continue;
                }
                let id = format!("{}@{}", e.name, e.spec.raw);
                out.push(match e.to {
                    None => format!("Missing: {id} from lock file"),
                    Some(t) => format!("Invalid: lock file's {} does not satisfy {id}", self.node(t).manifest.id()),
                });
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

