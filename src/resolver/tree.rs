//! Arena-allocated dependency tree. Edges are kept resolved incrementally:
//! every mutation re-resolves exactly the edges whose name was affected.

use crate::resolver::overrides::{Overrides, RuleId};
use indexmap::{IndexMap, IndexSet};
use crate::manifest::{fsutil, CodeError, DepType, Manifest, Spec, SpecKind};
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

pub type NodeId = u32;
pub type EdgeId = u32;
/// Interned, case-folded package name: `node_modules` must be unambiguous on
/// case-insensitive filesystems.
pub(crate) type Sym = u32;
type FxIndexMap<K, V> = IndexMap<K, V, FxBuildHasher>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeError {
    Missing,
    PeerLocal,
    Invalid,
}

#[derive(Clone, Debug)]
pub struct Edge {
    pub from: NodeId,
    pub name: Rc<str>,
    pub(crate) key: Sym,
    pub ty: DepType,
    /// Requested specifier after overrides.
    pub spec: Rc<Spec>,
    pub raw_spec: Rc<Spec>,
    pub(crate) accept: Option<Rc<Spec>>,
    /// The specifier is unusable; reported when the package is needed.
    pub(crate) bad: Option<Rc<CodeError>>,
    pub to: Option<NodeId>,
    err: Cell<Option<Option<EdgeError>>>,
    pub peer_conflicted: bool,
    pub(crate) rule: Option<RuleId>,
    detached: bool,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub name: Rc<str>,
    pub(crate) key: Sym,
    pub manifest: Arc<Manifest>,
    pub resolved: Option<String>,
    pub integrity: Option<String>,
    pub parent: Option<NodeId>,
    pub fs_parent: Option<NodeId>,
    pub(crate) children: FxIndexMap<Sym, NodeId>,
    pub(crate) fs_children: Vec<NodeId>,
    pub(crate) edges_out: FxIndexMap<Sym, EdgeId>,
    pub(crate) edges_in: IndexSet<EdgeId, FxBuildHasher>,
    /// For links: the absolute directory pointed to, and its node once placed.
    pub link: Option<(PathBuf, Option<NodeId>)>,
    pub(crate) root: NodeId,
    pub(crate) source_ref: Option<NodeId>,
    /// Location relative to the project, for nodes outside any `node_modules`.
    pub(crate) dir: String,
    pub is_workspace: bool,
    pub in_bundle: bool,
    pub(crate) in_shrinkwrap: bool,
    pub(crate) error: Option<Rc<CodeError>>,
    pub(crate) rule: Option<RuleId>,
    pub dev: bool,
    pub optional: bool,
    pub dev_optional: bool,
    pub peer: bool,
    pub extraneous: bool,
    /// The lockfile lists this package as extraneous.
    pub(crate) locked_extraneous: bool,
}

pub struct Tree {
    pub(crate) nodes: Vec<Node>,
    pub(crate) edges: Vec<Edge>,
    pub root: NodeId,
    pub root_path: PathBuf,
    pub(crate) tops: Vec<NodeId>,
    pub(crate) overrides: Overrides,
    pub legacy_peer_deps: bool,
    pub(crate) global: bool,
    /// Loaded from a lockfile, rather than built from scratch.
    pub(crate) from_lock: bool,
    syms: FxHashMap<Rc<str>, Sym>,
    specs: FxHashMap<Rc<str>, Rc<Spec>>,
    by_edge_name: FxHashMap<(NodeId, Sym), Vec<EdgeId>>,
    by_node_name: FxHashMap<Sym, Vec<NodeId>>,
    /// Nodes of the real tree whose dedupability may have changed.
    pub(crate) dirty: FxHashSet<NodeId>,
}

impl Tree {
    pub fn new(root_path: &Path, manifest: Manifest, legacy_peer_deps: bool, global: bool) -> Result<Tree, CodeError> {
        let overrides = Overrides::parse(&manifest.overrides)?;
        let mut t = Tree {
            nodes: vec![],
            edges: vec![],
            root: 0,
            root_path: root_path.into(),
            tops: vec![0],
            from_lock: false,
            overrides,
            legacy_peer_deps,
            global,
            syms: Default::default(),
            specs: Default::default(),
            by_edge_name: Default::default(),
            by_node_name: Default::default(),
            dirty: Default::default(),
        };
        let name = manifest.name.clone().unwrap_or_else(|| crate::workspace::folder_name(root_path));
        let r = t.new_node(&name, Arc::new(manifest));
        t.nodes[r as usize].rule = (!t.overrides.is_empty()).then_some(0);
        Ok(t)
    }

    pub fn node(&self, n: NodeId) -> &Node {
        &self.nodes[n as usize]
    }
    pub(crate) fn node_mut(&mut self, n: NodeId) -> &mut Node {
        &mut self.nodes[n as usize]
    }
    pub fn edge(&self, e: EdgeId) -> &Edge {
        &self.edges[e as usize]
    }
    pub(crate) fn sym(&mut self, name: &str) -> Sym {
        let folded = if name.is_ascii() && !name.bytes().any(|b| b.is_ascii_uppercase()) {
            None
        } else {
            Some(name.to_lowercase())
        };
        let k = folded.as_deref().unwrap_or(name);
        if let Some(s) = self.syms.get(k) {
            return *s;
        }
        let id = self.syms.len() as Sym;
        self.syms.insert(k.into(), id);
        id
    }

    pub(crate) fn new_node(&mut self, name: &str, manifest: Arc<Manifest>) -> NodeId {
        let id = self.nodes.len() as NodeId;
        let key = self.sym(name);
        self.nodes.push(Node {
            name: name.into(),
            key,
            manifest,
            resolved: None,
            integrity: None,
            parent: None,
            fs_parent: None,
            children: Default::default(),
            fs_children: vec![],
            edges_out: Default::default(),
            edges_in: Default::default(),
            link: None,
            root: id,
            source_ref: None,
            dir: String::new(),
            is_workspace: false,
            in_bundle: false,
            in_shrinkwrap: false,
            error: None,
            rule: None,
            dev: true,
            optional: true,
            dev_optional: true,
            peer: true,
            extraneous: true,
            locked_extraneous: false,
        });
        id
    }

    // ---- structure queries ----

    pub fn is_global_top(&self, n: NodeId) -> bool {
        self.global && self.node(n).parent == Some(self.root)
    }
    pub fn is_top(&self, n: NodeId) -> bool {
        self.node(n).parent.is_none() || self.is_global_top(n)
    }
    pub(crate) fn is_project_root(&self, n: NodeId) -> bool {
        self.node(n).root == n
    }
    pub fn resolve_parent(&self, n: NodeId) -> Option<NodeId> {
        let n = self.node(n);
        n.parent.or(n.fs_parent)
    }
    pub(crate) fn is_descendant(&self, n: NodeId, of: NodeId) -> bool {
        let mut c = Some(n);
        while let Some(x) = c {
            if x == of {
                return true;
            }
            c = self.resolve_parent(x);
        }
        false
    }
    pub(crate) fn resolve(&self, from: NodeId, key: Sym) -> Option<NodeId> {
        let mut c = Some(from);
        while let Some(x) = c {
            if let Some(n) = self.node(x).children.get(&key) {
                return Some(*n);
            }
            c = self.resolve_parent(x);
        }
        None
    }
    pub fn child(&self, n: NodeId, name: &str) -> Option<NodeId> {
        let k = self.syms.get(name.to_lowercase().as_str())?;
        self.node(n).children.get(k).copied()
    }
    pub(crate) fn edge_named(&self, n: NodeId, key: Sym) -> Option<EdgeId> {
        self.node(n).edges_out.get(&key).copied()
    }
    pub fn edges_out(&self, n: NodeId) -> impl Iterator<Item = &Edge> + '_ {
        self.node(n).edges_out.values().map(|e| self.edge(*e))
    }
    pub fn edges_in(&self, n: NodeId) -> impl Iterator<Item = &Edge> + '_ {
        self.node(n).edges_in.iter().map(|e| self.edge(*e))
    }
    pub fn children(&self, n: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.node(n).children.values().copied()
    }
    pub fn depth(&self, n: NodeId) -> u32 {
        let (mut d, mut c) = (0, n);
        while !self.is_top(c) {
            d += 1;
            c = self.node(c).parent.unwrap();
        }
        d
    }
    pub fn location(&self, n: NodeId) -> String {
        let node = self.node(n);
        match node.parent {
            Some(p) => {
                let mut l = self.location(p);
                if !l.is_empty() {
                    l.push('/');
                }
                l.push_str("node_modules/");
                l.push_str(&node.name);
                l
            }
            None => node.dir.clone(),
        }
    }
    pub fn is_link(&self, n: NodeId) -> bool {
        self.node(n).link.is_some()
    }
    /// Every node of the real tree, including link targets outside the project.
    pub fn inventory(&self) -> Vec<NodeId> {
        let mut out = vec![];
        let mut stack: Vec<NodeId> = self.tops.iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.node(n).children.values().rev());
        }
        out
    }
    /// Directory that `file:` specifiers declared by this node are relative to.
    fn spec_dir(&self, n: NodeId) -> PathBuf {
        let n = self.node(n).source_ref.unwrap_or(n);
        match self.node(n).resolved.as_deref().and_then(|r| r.strip_prefix("file:")) {
            Some(f) => Path::new(f).parent().map(Path::to_path_buf).unwrap_or_default(),
            None => self.root_path.join(self.location(n)),
        }
    }
    pub(crate) fn nodes_named(&mut self, key: Sym) -> Vec<NodeId> {
        let root = self.root;
        let nodes = &self.nodes;
        match self.by_node_name.get_mut(&key) {
            Some(v) => {
                v.retain(|n| nodes[*n as usize].root == root);
                v.clone()
            }
            None => vec![],
        }
    }

    // ---- edges ----

    pub(crate) fn parse_spec(&mut self, name: &str, raw: &str, from: NodeId) -> Result<Rc<Spec>, Rc<CodeError>> {
        if let Some(s) = self.specs.get(raw) {
            return Ok(s.clone());
        }
        // Registry specifiers do not depend on who declares them.
        let cacheable = !raw.starts_with(['.', '/', '~']) && !raw.contains("file:") && !raw.contains('/');
        let dir = if cacheable { PathBuf::from("/") } else { self.spec_dir(from) };
        let s = Rc::new(Spec::resolve(if cacheable { None } else { Some(name) }, raw, &dir)?);
        if cacheable && s.is_registry() {
            self.specs.insert(raw.into(), s.clone());
        }
        Ok(s)
    }

    /// Create the outgoing edges of a node from its manifest.
    pub(crate) fn load_edges(&mut self, n: NodeId, workspaces: &[(String, PathBuf)]) {
        for e in std::mem::take(&mut self.node_mut(n).edges_out).into_values() {
            self.unlink_edge(e);
            self.edges[e as usize].detached = true;
        }
        if self.is_link(n) {
            return;
        }
        let m = self.node(n).manifest.clone();
        // Later types override earlier ones and move to the end, as in npm.
        let mut plan: IndexMap<&str, (&str, DepType)> = IndexMap::new();
        let mut put = |k, v, t| {
            plan.shift_remove(k);
            plan.insert(k, (v, t));
        };
        if !self.legacy_peer_deps {
            for opt in [false, true] {
                for (k, v) in &m.peer_dependencies {
                    if m.peer_optional.contains(k) == opt {
                        put(k.as_str(), v.as_str(), if opt { DepType::PeerOptional } else { DepType::Peer });
                    }
                }
            }
        }
        m.dependencies.iter().for_each(|(k, v)| put(k, v, DepType::Prod));
        m.optional_dependencies.iter().for_each(|(k, v)| put(k, v, DepType::Optional));
        // Only project directories have dev dependencies. Having no parent is
        // not enough: a node about to replace another has none either.
        let src = self.node(n).source_ref.unwrap_or(n);
        if self.is_top(n) && (src == self.root || self.tops.contains(&src)) {
            m.dev_dependencies.iter().for_each(|(k, v)| put(k, v, DepType::Dev));
        }
        let accept = m.accept_dependencies.clone();
        for (name, path) in workspaces {
            plan.shift_remove(name.as_str());
            let spec = Rc::new(Spec { name: Some(name.clone()), raw: String::new(), kind: SpecKind::Directory(path.clone()) });
            self.add_edge(n, name, DepType::Workspace, spec.clone(), spec, None, None);
        }
        for (name, (raw, ty)) in plan {
            let (raw_spec, bad) = match self.parse_spec(name, raw, n) {
                Ok(s) => (s, None),
                Err(e) => (Rc::new(Spec { name: None, raw: raw.into(), kind: SpecKind::Tag(raw.into()) }), Some(e)),
            };
            let acc = accept.get(name).and_then(|a| self.parse_spec(name, a, n).ok());
            self.add_edge(n, name, ty, raw_spec.clone(), raw_spec, acc, bad);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_edge(&mut self, n: NodeId, name: &str, ty: DepType, spec: Rc<Spec>, raw: Rc<Spec>, accept: Option<Rc<Spec>>, bad: Option<Rc<CodeError>>) {
        let id = self.edges.len() as EdgeId;
        let key = self.sym(name);
        self.edges.push(Edge {
            from: n,
            name: name.into(),
            key,
            ty,
            spec,
            raw_spec: raw,
            accept,
            bad,
            to: None,
            err: Cell::new(None),
            peer_conflicted: false,
            rule: None,
            detached: false,
        });
        self.node_mut(n).edges_out.insert(key, id);
        self.apply_override(id);
        let root = self.node(n).root;
        self.by_edge_name.entry((root, key)).or_default().push(id);
        self.reload(id);
    }

    /// Recompute the effective specifier from the owner's override rules.
    pub(crate) fn apply_override(&mut self, e: EdgeId) {
        let Edge { from, name, raw_spec, ty, .. } = self.edge(e).clone();
        let Some(set) = self.node(from).rule else { return };
        if ty == DepType::Workspace {
            return;
        }
        let rule = self.overrides.edge_rule(set, &name, &raw_spec);
        let mut spec = raw_spec;
        let mut bad = None;
        if let Some(v) = self.overrides.value(rule, &name).map(String::from) {
            let m = self.node(self.root).manifest.clone();
            let v = match v.strip_prefix('$') {
                Some(r) => [&m.dev_dependencies, &m.optional_dependencies, &m.dependencies, &m.peer_dependencies]
                    .iter()
                    .find_map(|d| d.get(r).cloned()),
                None => Some(v.clone()),
            }
            .ok_or(v);
            // Paths in overrides are relative to the project.
            match v.map_err(|v| Rc::new(CodeError::new("EOVERRIDE", format!("Unable to resolve reference {v}")))).and_then(|v| self.parse_spec(&name, &v, self.root)) {
                Ok(s) => spec = s,
                Err(e) => bad = Some(e),
            }
        }
        let edge = &mut self.edges[e as usize];
        (edge.rule, edge.spec) = (Some(rule), spec);
        if bad.is_some() {
            edge.bad = bad;
        }
        edge.err.set(None);
    }

    fn unlink_edge(&mut self, e: EdgeId) {
        if let Some(t) = self.edges[e as usize].to.take() {
            self.node_mut(t).edges_in.shift_remove(&e);
            self.dirty.insert(t);
        }
        self.edges[e as usize].err.set(None);
    }
    fn reload(&mut self, e: EdgeId) {
        let Edge { from, key, to, .. } = self.edges[e as usize];
        let new = self.resolve(from, key);
        if new != to {
            self.unlink_edge(e);
            self.edges[e as usize].to = new;
            if let Some(t) = new {
                self.node_mut(t).edges_in.insert(e);
                self.dirty.insert(t);
            }
        }
        self.edges[e as usize].err.set(None);
    }
    /// Re-resolve every edge called `key` below `root`.
    fn reload_named(&mut self, root: NodeId, key: Sym) {
        let Some(mut v) = self.by_edge_name.remove(&(root, key)) else { return };
        v.retain(|e| {
            let e = &self.edges[*e as usize];
            !e.detached && self.nodes[e.from as usize].root == root
        });
        for e in &v {
            self.reload(*e);
        }
        self.by_edge_name.insert((root, key), v);
    }

    pub fn edge_error(&self, e: &Edge) -> Option<EdgeError> {
        if let Some(c) = e.err.get() {
            return c;
        }
        let r = match e.to {
            None if e.ty.is_optional() => None,
            None => Some(EdgeError::Missing),
            Some(t) if e.ty.is_peer() && self.node(t).parent == Some(e.from) && !self.is_top(e.from) => {
                Some(EdgeError::PeerLocal)
            }
            Some(t) if !self.satisfied_by(e, t) => Some(EdgeError::Invalid),
            Some(_) => None,
        };
        e.err.set(Some(r));
        r
    }
    pub fn valid(&self, e: &Edge) -> bool {
        self.edge_error(e).is_none()
    }
    pub(crate) fn satisfied_by(&self, e: &Edge, n: NodeId) -> bool {
        let node = self.node(n);
        if node.key != e.key || e.bad.is_some() {
            return false;
        }
        let ok = |s: &Spec| dep_valid(node, s) || e.accept.as_ref().is_some_and(|a| dep_valid(node, a));
        if node.in_bundle || node.in_shrinkwrap {
            return ok(&e.raw_spec);
        }
        if ok(&e.spec) {
            return true;
        }
        // An override limited to some versions leaves the others alone.
        match (e.rule.and_then(|r| self.overrides.key_range(r)), &node.manifest.parsed) {
            (Some(k), Some(v)) => ok(&e.raw_spec) && !k.satisfies(v),
            _ => false,
        }
    }

    // ---- mutation ----

    /// Every node moving along with `n`.
    fn subtree(&self, n: NodeId) -> Vec<NodeId> {
        let mut out = vec![n];
        let mut i = 0;
        while i < out.len() {
            let x = self.node(out[i]);
            out.extend(x.children.values().chain(&x.fs_children));
            i += 1;
        }
        out
    }

    fn adopt(&mut self, n: NodeId, root: NodeId) {
        let sub = self.subtree(n);
        for x in &sub {
            self.node_mut(*x).root = root;
            if root == self.root {
                let k = self.node(*x).key;
                let v = self.by_node_name.entry(k).or_default();
                if !v.contains(x) {
                    v.push(*x);
                }
                self.dirty.insert(*x);
            }
        }
        for x in &sub {
            let edges: Vec<EdgeId> = self.node(*x).edges_out.values().copied().collect();
            for e in edges {
                let k = self.edges[e as usize].key;
                let v = self.by_edge_name.entry((root, k)).or_default();
                if !v.contains(&e) {
                    v.push(e);
                }
                self.reload(e);
            }
        }
        // Edges from outside that used to point into the subtree.
        for x in &sub {
            let inc: Vec<EdgeId> = self.node(*x).edges_in.iter().copied().collect();
            for e in inc {
                self.reload(e);
            }
        }
    }

    /// Put `n` at `parent/node_modules/<name>`, evicting what is there.
    pub(crate) fn attach(&mut self, parent: NodeId, n: NodeId) {
        let key = self.node(n).key;
        if let Some(old) = self.node(parent).children.get(&key).copied() {
            if old == n {
                return;
            }
            self.detach(old);
        }
        if self.node(n).parent.is_some() {
            self.detach(n);
        }
        let root = self.node(parent).root;
        self.node_mut(n).parent = Some(parent);
        self.node_mut(parent).children.insert(key, n);
        self.adopt(n, root);
        self.reload_named(root, key);
        self.touch_named(root, key);
    }

    /// Register a directory outside `node_modules` (workspace or link target).
    pub(crate) fn attach_top(&mut self, n: NodeId, dir: String) {
        let mut best = None;
        if !dir.starts_with("..") {
            for t in &self.tops {
                let d = &self.node(*t).dir;
                let inside = d.is_empty() || dir.strip_prefix(d.as_str()).is_some_and(|r| r.starts_with('/'));
                if inside && best.is_none_or(|b: NodeId| self.node(b).dir.len() < d.len()) {
                    best = Some(*t);
                }
            }
        }
        self.node_mut(n).dir = dir;
        self.node_mut(n).fs_parent = best;
        if let Some(p) = best {
            self.node_mut(p).fs_children.push(n);
        }
        self.tops.push(n);
        self.adopt(n, self.root);
    }
    pub fn top_at(&self, dir: &str) -> Option<NodeId> {
        self.tops.iter().copied().find(|t| self.node(*t).dir == dir)
    }
    pub(crate) fn rel(&self, abs: &Path) -> String {
        fsutil::relative(&self.root_path, abs)
    }

    /// Remove `n` and everything below it from its tree.
    pub(crate) fn detach(&mut self, n: NodeId) {
        let (old_root, key) = (self.node(n).root, self.node(n).key);
        if let Some(p) = self.node_mut(n).parent.take() {
            self.node_mut(p).children.shift_remove(&key);
        } else if let Some(p) = self.node_mut(n).fs_parent.take() {
            self.node_mut(p).fs_children.retain(|c| *c != n);
        } else if old_root == n {
            return;
        }
        self.tops.retain(|t| *t != n);
        self.adopt(n, n);
        self.reload_named(old_root, key);
        self.touch_named(old_root, key);
    }

    /// Move the children of `old` to `new`, then put `new` in its place.
    pub(crate) fn replace(&mut self, old: NodeId, new: NodeId) {
        let parent = self.node(old).parent.expect("only nodes in node_modules are replaced");
        if !self.is_link(new) {
            for (k, c) in std::mem::take(&mut self.node_mut(old).children) {
                self.node_mut(c).parent = Some(new);
                self.node_mut(new).children.insert(k, c);
            }
        }
        self.attach(parent, new);
    }

    fn touch_named(&mut self, root: NodeId, key: Sym) {
        if root == self.root {
            let v = self.nodes_named(key);
            self.dirty.extend(v);
        }
    }

    // ---- relations between nodes ----

    /// Same package at the same version.
    pub(crate) fn matches(&self, a: NodeId, b: NodeId) -> bool {
        if a == b {
            return true;
        }
        let (x, y) = (self.node(a), self.node(b));
        if x.key != y.key {
            return false;
        }
        match (&x.link, &y.link) {
            (Some(l), Some(r)) => return l.0 == r.0,
            (None, None) => {}
            _ => return false,
        }
        if let (Some(i), Some(j)) = (&x.integrity, &y.integrity) {
            return i == j;
        }
        if let (Some(i), Some(j)) = (&x.resolved, &y.resolved) {
            return i == j;
        }
        x.manifest.name.is_some() && x.manifest.name == y.manifest.name && x.manifest.version.is_some() && x.manifest.version == y.manifest.version
    }

    /// `set` plus everything only it depends on (following accepted edges).
    pub(crate) fn dep_set(&self, set: impl IntoIterator<Item = NodeId>, keep: impl Fn(&Edge) -> bool) -> IndexSet<NodeId, FxBuildHasher> {
        let mut deps: IndexSet<NodeId, FxBuildHasher> = set.into_iter().collect();
        let mut i = 0;
        while i < deps.len() {
            for e in self.edges_out(deps[i]) {
                if let Some(t) = e.to.filter(|_| keep(e)) {
                    deps.insert(t);
                }
            }
            i += 1;
        }
        // Drop whatever is also needed from outside, transitively.
        let mut work: Vec<NodeId> = deps.iter().copied().collect();
        while let Some(n) = work.pop() {
            if deps.contains(&n) && self.edges_in(n).any(|e| !deps.contains(&e.from) && keep(e)) {
                deps.shift_remove(&n);
                work.extend(self.edges_out(n).filter_map(|e| e.to).filter(|t| deps.contains(t)));
            }
        }
        deps
    }

    /// Whether everything depending on `old` would also accept `new`.
    pub(crate) fn can_replace(&self, new: NodeId, old: NodeId, ignore_peers: &[Sym]) -> bool {
        let (a, b) = (self.node(new), self.node(old));
        if a.key != b.key || a.manifest.name != b.manifest.name {
            return false;
        }
        if !b.edges_out.is_empty() && a.rule != b.rule {
            return false;
        }
        let unhappy: Vec<&Edge> = self
            .edges_in(old)
            .filter(|e| {
                let from = self.node(e.from);
                let ignored = !self.is_top(old) && from.parent == b.parent && e.ty.is_peer() && ignore_peers.contains(&from.key);
                !ignored && !self.satisfied_by(e, new)
            })
            .collect();
        if unhappy.is_empty() {
            return true;
        }
        // Dependents that would disappear together with `old` do not count.
        let own = self.dep_set([old], |e| e.to != Some(old) && self.valid(e));
        unhappy.iter().all(|e| own.contains(&e.from))
    }

    /// Whether `n` is redundant given a copy further up the tree.
    pub(crate) fn can_dedupe(&self, n: NodeId, prefer_dedupe: bool, explicit: bool) -> bool {
        let node = self.node(n);
        if node.in_bundle || node.in_shrinkwrap {
            return false;
        }
        let Some(above) = self.resolve_parent(n).and_then(|p| self.resolve_parent(p)) else { return false };
        if node.edges_in.is_empty() {
            return true;
        }
        let Some(other) = self.resolve(above, node.key) else { return false };
        if self.matches(other, n) {
            return true;
        }
        if !self.can_replace(other, n, &[]) {
            return false;
        }
        let (o, v) = (&self.node(other).manifest.parsed, &node.manifest.parsed);
        if prefer_dedupe || explicit || o == v {
            return true;
        }
        let overridden = node.rule.is_some_and(|r| self.overrides.value(r, &node.name).is_some());
        !overridden && matches!((o, v), (Some(o), Some(v)) if o > v)
    }

    /// Entry points (non-peer edges) into the peer group around `n`, each with
    /// the members of the group it brings in.
    pub(crate) fn peer_entry_sets(&self, n: NodeId) -> Vec<(EdgeId, Vec<NodeId>)> {
        let mut union: IndexSet<NodeId, FxBuildHasher> = [n].into_iter().collect();
        let mut i = 0;
        while i < union.len() {
            let x = union[i];
            for e in self.edges_out(x).filter(|e| e.ty.is_peer() && self.valid(e)) {
                union.extend(e.to);
            }
            for e in self.edges_in(x).filter(|e| e.ty.is_peer() && self.valid(e)) {
                union.insert(e.from);
            }
            i += 1;
        }
        let mut out = vec![];
        for p in &union {
            for id in &self.node(*p).edges_in {
                let e = self.edge(*id);
                if !self.valid(e) || (e.ty.is_peer() && !self.is_top(e.from)) {
                    continue;
                }
                let mut sub: IndexSet<NodeId, FxBuildHasher> = [*p].into_iter().collect();
                let mut i = 0;
                while i < sub.len() {
                    for e in self.edges_out(sub[i]).filter(|e| e.ty.is_peer() && self.valid(e)) {
                        sub.extend(e.to);
                    }
                    i += 1;
                }
                if sub.contains(&n) {
                    out.push((*id, sub.into_iter().collect()));
                }
            }
        }
        out
    }

    pub fn describe(&self, n: NodeId) -> String {
        let node = self.node(node_ref(self, n));
        if node.parent.is_none() && node.dir.is_empty() {
            return "the root project".into();
        }
        node.manifest.id()
    }
}

fn node_ref(t: &Tree, n: NodeId) -> NodeId {
    t.node(n).source_ref.unwrap_or(n)
}

fn dep_valid(n: &Node, s: &Spec) -> bool {
    match &s.kind {
        SpecKind::Range(r) => s.is_any() || n.manifest.parsed.as_ref().is_some_and(|v| r.satisfies(v)),
        SpecKind::Version(v) => n.manifest.parsed.as_ref() == Some(v) || n.manifest.parsed.as_ref().is_some_and(|p| p.cmp(v).is_eq()),
        SpecKind::Alias(s) => dep_valid(n, s),
        SpecKind::Directory(p) => n.link.as_ref().is_some_and(|l| l.0 == *p),
        SpecKind::File(p) => {
            n.link.is_none() && n.resolved.as_deref().and_then(|r| r.strip_prefix("file:")).is_some_and(|r| Path::new(r) == p)
        }
        SpecKind::Tag(_) => n.link.is_none() && n.resolved.as_deref().is_some_and(|r| r.starts_with("http")),
        SpecKind::Remote(u) => n.resolved.as_deref() == Some(u),
        SpecKind::Git(g) => {
            let Some(r) = n.resolved.as_deref().filter(|r| r.starts_with("git")) else { return false };
            let Ok(Spec { kind: SpecKind::Git(r), .. }) = Spec::resolve(None, r, Path::new("/")) else { return false };
            let is_sha = |c: &str| c.len() >= 40 && c.bytes().all(|b| b.is_ascii_hexdigit());
            g.same_repo(&r)
                && g.committish.as_deref().filter(|c| is_sha(c)).is_none_or(|c| r.committish.as_deref() == Some(c))
                && g.range.as_deref().is_none_or(|x| {
                    n.manifest.parsed.as_ref().is_some_and(|v| crate::semver::Range::parse_loose(x).is_some_and(|x| x.satisfies(v)))
                })
        }
    }
}
