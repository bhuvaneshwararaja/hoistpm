//! The resolved dependency graph of a lockfile, for the query commands.

use hoistpm_lockfile::Lockfile;
use hoistpm_manifest::DepType;
use std::collections::{HashMap, VecDeque};

pub struct GraphEdge {
    pub from: usize,
    pub to: usize,
    pub ty: DepType,
    pub name: String,
    pub spec: String,
}

/// Links are looked through: edges point at the linked package itself.
pub struct Graph<'a> {
    pub lock: &'a Lockfile,
    pub locs: Vec<&'a str>,
    pub edges: Vec<GraphEdge>,
    pub out: Vec<Vec<usize>>,
    pub inc: Vec<Vec<usize>>,
    /// Required but absent: `(from, name, spec)`.
    pub missing: Vec<(usize, String, String)>,
    index: HashMap<&'a str, usize>,
}

impl<'a> Graph<'a> {
    pub fn new(lock: &'a Lockfile) -> Graph<'a> {
        let locs: Vec<&str> = lock.packages.iter().filter(|(_, e)| !e.link).map(|(k, _)| k.as_str()).collect();
        let index: HashMap<&str, usize> = locs.iter().enumerate().map(|(i, l)| (*l, i)).collect();
        let mut g = Graph { lock, edges: vec![], out: vec![vec![]; locs.len()], inc: vec![vec![]; locs.len()], missing: vec![], locs, index };
        for i in 0..g.locs.len() {
            let loc = g.locs[i];
            let m = &lock.packages[loc].manifest;
            let top = !loc.contains("node_modules/");
            let mut deps: Vec<(&String, &String, DepType)> = m.dependencies.iter().map(|(k, v)| (k, v, DepType::Prod)).collect();
            deps.extend(m.optional_dependencies.iter().map(|(k, v)| (k, v, DepType::Optional)));
            if top {
                deps.extend(m.dev_dependencies.iter().filter(|(k, _)| !m.dependencies.contains_key(*k)).map(|(k, v)| (k, v, DepType::Dev)));
            }
            for (k, v) in &m.peer_dependencies {
                if !deps.iter().any(|d| d.0 == k) {
                    deps.push((k, v, if m.peer_optional.contains(k) { DepType::PeerOptional } else { DepType::Peer }));
                }
            }
            for (name, spec, ty) in deps {
                match lock.resolve(loc, name).and_then(|l| g.index.get(lock.follow(&l)).copied()) {
                    Some(to) => {
                        let id = g.edges.len();
                        g.edges.push(GraphEdge { from: i, to, ty, name: name.clone(), spec: spec.clone() });
                        g.out[i].push(id);
                        g.inc[to].push(id);
                    }
                    None if !ty.is_optional() => g.missing.push((i, name.clone(), spec.clone())),
                    None => {}
                }
            }
        }
        g.workspace_edges();
        g
    }
    fn workspace_edges(&mut self) {
        let Some(root) = self.index.get("").copied() else { return };
        for (k, e) in self.lock.packages.iter().filter(|(k, e)| e.link && !k[13.min(k.len())..].contains("node_modules/")) {
            let Some(to) = e.resolved.as_deref().and_then(|r| self.index.get(r)).copied() else { continue };
            if self.locs[to].starts_with("..") || self.out[root].iter().any(|x| self.edges[*x].to == to) {
                continue;
            }
            let id = self.edges.len();
            let name = hoistpm_lockfile::name_of(k).to_string();
            self.edges.push(GraphEdge { from: root, to, ty: DepType::Workspace, name, spec: "workspace".into() });
            self.out[root].push(id);
            self.inc[to].push(id);
        }
    }

    pub fn root(&self) -> Option<usize> {
        self.index.get("").copied()
    }
    pub fn name(&self, i: usize) -> &str {
        let e = &self.lock.packages[self.locs[i]];
        if self.locs[i].is_empty() {
            return self.lock.name.as_deref().or(e.name.as_deref()).unwrap_or("(root)");
        }
        if !self.locs[i].contains("node_modules/") {
            return e.manifest.name.as_deref().unwrap_or(self.locs[i]);
        }
        e.package_name(self.locs[i])
    }
    pub fn version(&self, i: usize) -> &str {
        self.lock.packages[self.locs[i]].version()
    }
    pub fn id(&self, i: usize) -> String {
        format!("{}@{}", self.name(i), self.version(i))
    }
    /// Nodes matching `name` or `name@range`.
    pub fn find(&self, arg: &str) -> Vec<usize> {
        let (n, r) = match arg.get(1..).and_then(|s| s.find('@')) {
            Some(i) => (&arg[..i + 1], &arg[i + 2..]),
            None => (arg, "*"),
        };
        (0..self.locs.len())
            .filter(|i| !self.locs[*i].is_empty() && (self.name(*i) == n || hoistpm_lockfile::name_of(self.locs[*i]) == n || self.locs[*i] == arg))
            .filter(|i| r == "*" || hoistpm_semver::satisfies(self.version(*i), r))
            .collect()
    }
    /// Everything that directly or transitively depends on the given nodes.
    pub fn dependents(&self, of: &[usize]) -> Vec<usize> {
        let mut seen = vec![false; self.locs.len()];
        let mut q: VecDeque<usize> = of.iter().copied().collect();
        let mut out = vec![];
        while let Some(n) = q.pop_front() {
            for e in &self.inc[n] {
                let f = self.edges[*e].from;
                if !seen[f] && !of.contains(&f) {
                    seen[f] = true;
                    out.push(f);
                    q.push_back(f);
                }
            }
        }
        out
    }
    /// Shortest chain from the root to a node.
    pub fn path_to(&self, n: usize) -> Vec<usize> {
        let Some(root) = self.root() else { return vec![n] };
        let mut prev: HashMap<usize, usize> = HashMap::new();
        let mut q = VecDeque::from([root]);
        while let Some(x) = q.pop_front() {
            if x == n {
                break;
            }
            for e in &self.out[x] {
                let t = self.edges[*e].to;
                if t != root && !prev.contains_key(&t) {
                    prev.insert(t, x);
                    q.push_back(t);
                }
            }
        }
        let mut p = vec![n];
        while let Some(x) = prev.get(p.last().unwrap()) {
            p.push(*x);
        }
        p.reverse();
        p
    }
}
