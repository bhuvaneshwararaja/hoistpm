//! Deciding where a dependency goes (`CanPlaceDep`) and putting it there
//! (`PlaceDep`).

use crate::resolver::build::Options;
use crate::resolver::tree::*;
use crate::manifest::{collation_key, CodeError};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Ok,
    Replace,
    Keep,
    Conflict,
}
use Verdict::*;

pub(crate) struct Check {
    parent: Option<Rc<Check>>,
    target: NodeId,
    edge: EdgeId,
    /// Verdict for the dependency together with its peers.
    verdict: Verdict,
    /// Verdict for the dependency alone.
    self_verdict: Verdict,
}

pub(crate) struct Placed {
    pub placed: NodeId,
    pub edge: EdgeId,
    pub verdict: Verdict,
    pub need_evaluation: Vec<NodeId>,
}

/// The chain of placements a peer dependency is being placed under.
struct Frame {
    parent: Option<Rc<Frame>>,
    edge: EdgeId,
    dep: NodeId,
    check: Option<Rc<Check>>,
}

impl Tree {
    /// Deepest location at which `name` is not a peer dependency of its parent.
    fn deepest_nesting(&self, start: NodeId, key: u32) -> NodeId {
        let mut t = start;
        loop {
            let Some(up) = self.resolve_parent(t) else { return t };
            if self.is_project_root(t) || self.is_global_top(t) {
                return t;
            }
            match self.edge_named(t, key).map(|e| self.edge(e)) {
                Some(e) if e.ty.is_peer() => t = up,
                _ => return t,
            }
        }
    }

    fn check_deepest(&self, parent: &Option<Rc<Check>>, edge: EdgeId) -> NodeId {
        let start = match parent {
            Some(p) => self.check_deepest(&p.parent, p.edge),
            None => self.edge(edge).from,
        };
        self.deepest_nesting(start, self.edge(edge).key)
    }

    #[allow(clippy::too_many_arguments)]
    fn check(&self, dep: NodeId, target: NodeId, edge: EdgeId, parent: Option<Rc<Check>>, peer_path: &[NodeId], prefer_dedupe: bool, explicit: bool) -> Rc<Check> {
        let e = self.edge(edge);
        let key = e.key;
        let current = self.node(target).children.get(&key).copied();
        let target_edge = self.edge_named(target, key);
        let prefer_dedupe = prefer_dedupe || e.ty.is_peer();
        let sat = |n: NodeId, e: EdgeId| self.satisfied_by(self.edge(e), n);
        // Placing peers is attempted only when the dependency itself can go here.
        let with_peers = |v: Verdict| {
            let me = Rc::new(Check { parent: parent.clone(), target, edge, verdict: v, self_verdict: v });
            let mut path = peer_path.to_vec();
            path.push(dep);
            let mut conflict = false;
            for p in self.edges_out(dep).filter(|p| p.ty.is_peer()) {
                let Some(to) = p.to.filter(|t| !path.contains(t)) else { continue };
                let t = self.deepest_nesting(target, self.node(to).key);
                let id = self.edge_named(dep, p.key).unwrap();
                conflict |= self.check(to, t, id, Some(me.clone()), &path, true, false).verdict == Conflict;
            }
            (if conflict { Conflict } else { v }, v)
        };
        let done = |(verdict, self_verdict)| Rc::new(Check { parent: parent.clone(), target, edge, verdict, self_verdict });
        let plain = |v| done((v, v));

        if self.node(dep).error.is_some() {
            return plain(if current.is_some() { Replace } else { Ok });
        }
        if let Some(te) = target_edge {
            if self.edge(te).ty.is_peer() && !self.is_top(target) {
                return plain(Conflict);
            }
            if current.is_none() && te != edge && !sat(dep, te) {
                return plain(Conflict);
            }
        }

        let top_edge = {
            let (mut t, mut p) = (edge, &parent);
            while let Some(c) = p {
                (t, p) = (c.edge, &c.parent);
            }
            t
        };

        let Some(cur) = current else {
            // Would this shadow the copy that something below is using?
            if target != self.edge(top_edge).from {
                if let Some(c) = self.resolve(target, key) {
                    let shadowed = self.edges_in(c).any(|i| {
                        self.is_descendant(i.from, target) && self.valid(i) && !self.satisfied_by(i, dep)
                    });
                    if shadowed {
                        return plain(Conflict);
                    }
                }
            }
            return done(with_peers(Ok));
        };

        if self.matches(dep, cur) && (sat(cur, edge) || !sat(dep, edge)) {
            return plain(if explicit { Replace } else { Keep });
        }
        let newer = match (&self.node(dep).manifest.parsed, &self.node(cur).manifest.parsed) {
            (Some(n), Some(c)) => n >= c,
            _ => false,
        };
        // A failed attempt is remembered by npm: the peers of a dependency are
        // checked at most once per target.
        let mut attempt = None;
        if newer && self.can_replace(dep, cur, &[]) {
            let r = with_peers(Replace);
            if r.0 != Conflict {
                return done(r);
            }
            attempt = Some(r);
        }
        if sat(cur, edge) && (!explicit || prefer_dedupe) {
            return done((Keep, attempt.map_or(Keep, |a| a.1)));
        }
        if prefer_dedupe && !newer && self.can_replace(dep, cur, &[]) {
            let r = with_peers(Replace);
            if r.0 != Conflict {
                return done(r);
            }
            attempt = Some(r);
        }
        let conflict = |a: Option<(Verdict, Verdict)>| done((Conflict, a.map_or(Conflict, |a| a.1)));
        // If this is not the deepest option, leave the current one alone.
        if target != self.check_deepest(&parent, edge) {
            return conflict(attempt);
        }
        let replace = |a: Option<(Verdict, Verdict)>| done(a.unwrap_or_else(|| with_peers(Replace)));
        if !e.ty.is_peer() && target == e.from {
            return replace(attempt);
        }
        if parent.is_none() && !e.ty.is_peer() {
            return conflict(attempt);
        }
        // See whether each peer group using the current copy can be replaced by
        // the incoming group, or pushed deeper.
        let Some(vroot) = self.node(dep).parent else { return conflict(attempt) };
        let incoming: Vec<u32> = self.node(vroot).children.keys().copied().collect();
        for (entry, peers) in self.peer_entry_sets(cur) {
            if entry == edge || entry == top_edge {
                continue;
            }
            let entry_edge = self.edge(entry);
            let entry_node = entry_edge.to.unwrap();
            let rep = self.node(vroot).children.get(&self.node(entry_node).key).copied();
            let ok = match rep {
                Some(r) => self.can_replace(r, entry_node, &incoming),
                None => self.can_clobber(entry_node, vroot),
            };
            if ok {
                continue;
            }
            for p in peers {
                let deep = self.deepest_nesting(entry_edge.from, self.node(p).key);
                if deep == target || self.is_descendant(target, deep) {
                    return conflict(attempt);
                }
            }
        }
        replace(attempt)
    }

    fn can_clobber(&self, entry: NodeId, vroot: NodeId) -> bool {
        let mut walk = vec![entry];
        let mut i = 0;
        while i < walk.len() {
            for e in self.edges_out(walk[i]).filter(|e| e.ty.is_peer() && self.valid(e)) {
                match self.node(vroot).children.get(&e.key) {
                    None => {
                        if let Some(t) = e.to.filter(|t| !walk.contains(t)) {
                            walk.push(t);
                        }
                    }
                    Some(r) if !self.satisfied_by(e, *r) => return false,
                    _ => {}
                }
            }
            i += 1;
        }
        true
    }

    fn start_node(&self, f: &Frame) -> NodeId {
        let from = match &f.parent {
            Some(p) => self.start_node(p),
            None => self.edge(f.edge).from,
        };
        self.deepest_nesting(from, self.edge(f.edge).key)
    }

    pub(crate) fn place_dep(&mut self, edge: EdgeId, dep: NodeId, explicit: bool, o: &Options, out: &mut Vec<Placed>) -> Result<(), CodeError> {
        self.place(None, edge, dep, explicit, o, out)
    }

    fn place(&mut self, parent: Option<Rc<Frame>>, edge: EdgeId, dep: NodeId, explicit: bool, o: &Options, out: &mut Vec<Placed>) -> Result<(), CodeError> {
        let e = self.edge(edge).clone();
        if e.to.is_some_and(|t| self.valid(&e) && !explicit && !o.wants_update(self, t)) {
            return Result::Ok(());
        }
        let parent_check = parent.as_ref().and_then(|p| p.check.clone());
        let mut frame = Frame { parent: parent.clone(), edge, dep, check: None };
        let (mut can, mut can_self): (Option<Rc<Check>>, Option<Rc<Check>>) = (None, None);
        let mut next = Some(self.start_node(&frame));
        while let Some(target) = next {
            next = self.resolve_parent(target);
            if !self.is_top(target) && self.edge_named(target, e.key).is_some_and(|t| self.edge(t).ty.is_peer()) {
                continue;
            }
            let c = self.check(dep, target, edge, parent_check.clone(), &[], o.prefer_dedupe, explicit);
            if c.self_verdict != Conflict {
                can_self = Some(c.clone());
            }
            if c.verdict == Conflict {
                break;
            }
            can = Some(c);
            let shallow = self.global && next.is_some_and(|p| self.is_project_root(p));
            if self.node(dep).error.is_some() || o.nested || shallow {
                break;
            }
        }
        if can.is_none() {
            if !o.force && (o.strict_peer_deps || self.is_mine(&frame)) {
                return Err(self.conflict_error(&frame));
            }
            tracing::warn!("ERESOLVE overriding peer dependency {}@{} wanted by {}", e.name, e.spec.raw, self.describe(e.from));
            can = can_self;
        }
        let Some(can) = can else {
            self.edges[edge as usize].peer_conflicted = true;
            return Result::Ok(());
        };
        let target = can.target;
        let verdict = if can.verdict == Conflict { can.self_verdict } else { can.verdict };
        tracing::trace!("placeDep {} {} {:?} for {}", self.location(target), self.node(dep).manifest.id(), verdict, self.describe(e.from));
        frame.check = Some(can.clone());

        if verdict == Keep {
            if e.ty.is_peer() && !self.valid(self.edge(edge)) {
                self.edges[edge as usize].peer_conflicted = true;
            }
            self.prune_dedupable(target, o, explicit);
            return Result::Ok(());
        }

        // Nesting a package inside itself would never end; link back instead.
        let mut p = Some(target);
        while let Some(x) = p {
            if !self.is_top(x) && self.matches(x, dep) {
                let l = self.new_node(&e.name, self.node(x).manifest.clone());
                self.node_mut(l).link = Some((self.root_path.join(self.location(x)), Some(x)));
                self.attach(target, l);
                out.push(Placed { placed: l, edge, verdict: can.self_verdict, need_evaluation: vec![] });
                return Result::Ok(());
            }
            p = self.resolve_parent(x);
        }

        let vroot = self.node(dep).parent;
        let placed = self.new_node(&e.name, self.node(dep).manifest.clone());
        {
            let d = self.node(dep).clone();
            let n = self.node_mut(placed);
            (n.resolved, n.integrity, n.error, n.link, n.rule) = (d.resolved, d.integrity, d.error, d.link, d.rule);
        }
        if let Some((path, None)) = self.node(placed).link.clone() {
            let t = self.link_target(&path, o)?;
            self.node_mut(placed).link = Some((path, Some(t)));
            self.node_mut(placed).is_workspace = self.node(t).is_workspace;
        }
        let mut need = vec![];
        let old = self.node(target).children.get(&e.key).copied();
        match old {
            Some(old) => {
                // Placing first keeps `new` the owner of the location while the
                // consequences for the old node's dependents are worked out.
                self.replace_old(old, placed, target, &mut need);
            }
            None => {
                self.attach(target, placed);
                self.load_edges(placed, &[]);
            }
        }
        let e = self.edge(edge).clone();
        if e.ty.is_peer() && !self.satisfied_by(&e, placed) {
            self.edges[edge as usize].peer_conflicted = true;
        }
        // The previous target of this edge may have become redundant.
        if let Some(t) = e.to.filter(|t| *t != placed && self.valid(&e)) {
            self.prune_one(t, o, explicit);
        }
        for n in self.nodes_named(e.key) {
            if n != placed && !self.is_top(n) && self.node(n).root == self.root && self.is_descendant(n, target) {
                self.prune_one(n, o, explicit);
                if self.node(n).root == self.root {
                    for k in self.children(n).collect::<Vec<_>>() {
                        self.prune_one(k, o, explicit);
                    }
                }
            }
        }
        out.push(Placed { placed, edge, verdict: can.self_verdict, need_evaluation: need });

        // Now place the peers that travel with it.
        let Some(vroot) = vroot else { return Result::Ok(()) };
        let frame = Rc::new(frame);
        for id in self.node(placed).edges_out.values().copied().collect::<Vec<_>>() {
            let pe = self.edge(id);
            if !pe.ty.is_peer() || pe.peer_conflicted || self.valid(pe) {
                continue;
            }
            // A peer missing from the virtual root is optional and unwanted.
            let Some(peer) = self.node(vroot).children.get(&pe.key).copied() else { continue };
            if self.satisfied_by(pe, peer) {
                self.place(Some(frame.clone()), id, peer, explicit, o, out)?;
            }
        }
        Result::Ok(())
    }

    fn replace_old(&mut self, old: NodeId, placed: NodeId, target: NodeId, need: &mut Vec<NodeId>) {
        // Edges of the new node are created detached, only to compare names.
        self.load_edges(placed, &[]);
        let mut old_deps = vec![];
        for e in self.edges_out(old) {
            if let Some(t) = e.to.filter(|_| self.edge_named(placed, e.key).is_none()) {
                old_deps.extend(self.dep_set([t], |x| x.to != Some(t)));
            }
        }
        // Peers of the old node that cannot live with the new one move out.
        let mut prune_sets: Vec<NodeId> = vec![];
        let incoming: Vec<EdgeId> = self.node(old).edges_in.iter().copied().collect();
        for id in incoming {
            let e = self.edge(id);
            if self.satisfied_by(e, placed) || !e.ty.is_peer() || self.node(e.from).parent != Some(target) || e.peer_conflicted {
                continue;
            }
            let mut warn = false;
            for (entry, _) in self.peer_entry_sets(e.from) {
                let entry = self.edge(entry);
                let node = entry.to.unwrap();
                let from = entry.from;
                // npm calls deepestNestingTarget without a name here, which
                // yields the entry node itself.
                if node != target && !self.is_project_root(from) && !self.node(from).is_workspace {
                    prune_sets.extend(self.dep_set([node], |x| x.to != Some(node) && !x.peer_conflicted));
                } else {
                    warn = true;
                }
            }
            if warn {
                self.edges[id as usize].peer_conflicted = true;
            }
        }
        self.replace(old, placed);

        // Remove what only the old node needed.
        let mut invalid: Vec<NodeId> =
            self.edges_out(placed).filter(|e| e.to.is_some() && !self.valid(e)).filter_map(|e| e.to).collect();
        for d in old_deps {
            invalid.extend(self.dep_set([d], |e| e.to != Some(d) && self.valid(e)));
        }
        let gone = self.dep_set(invalid, |e| e.from != placed && e.to != Some(placed) && self.valid(e));
        for d in gone {
            if d != placed && !self.is_top(d) {
                self.detach(d);
            }
        }
        for d in prune_sets {
            if d == placed || self.is_top(d) {
                continue;
            }
            need.extend(self.edges_in(d).map(|e| e.from));
            self.detach(d);
        }
    }

    fn prune_one(&mut self, n: NodeId, o: &Options, explicit: bool) -> bool {
        if self.node(n).root != self.root || !self.can_dedupe(n, o.prefer_dedupe, explicit) {
            return false;
        }
        for d in self.dep_set([n], |e| e.to != Some(n) && self.valid(e)) {
            if !self.is_top(d) {
                self.detach(d);
            }
        }
        true
    }

    /// npm re-examines the whole subtree here. Only nodes whose name, position
    /// or dependents changed since the last pass can give a new answer.
    fn prune_dedupable(&mut self, target: NodeId, o: &Options, explicit: bool) {
        if self.dirty.is_empty() || self.prune_one(target, o, explicit) {
            return;
        }
        let root = self.root;
        let nodes = &self.nodes;
        self.dirty.retain(|n| nodes[*n as usize].root == root && nodes[*n as usize].parent.is_some_and(|p| {
            let p = &nodes[p as usize];
            p.parent.is_some() || p.fs_parent.is_some()
        }));
        let mut cand: Vec<(Vec<u8>, NodeId)> =
            self.dirty.iter().filter(|n| self.is_descendant(**n, target)).map(|n| (collation_key(&self.location(*n)), *n)).collect();
        cand.sort();
        for (_, n) in cand {
            self.dirty.remove(&n);
            self.prune_one(n, o, explicit);
        }
    }

    /// Whether a conflict is the project's own doing, and so must be reported.
    fn is_mine(&self, f: &Frame) -> bool {
        let mut top = f;
        while let Some(p) = &top.parent {
            top = p;
        }
        let e = self.edge(top.edge);
        let mine = |n: NodeId| n == self.root || self.node(n).is_workspace;
        if mine(e.from) {
            return true;
        }
        if !e.ty.is_peer() {
            return false;
        }
        let mut peers = false;
        for i in self.edges_in(e.from) {
            if i.ty.is_peer() {
                peers = true;
            } else if mine(i.from) {
                return true;
            }
        }
        peers && self.peer_entry_sets(e.from).iter().any(|(e, _)| mine(self.edge(*e).from))
    }

    fn conflict_error(&self, f: &Frame) -> CodeError {
        let mut top = f;
        while let Some(p) = &top.parent {
            top = p;
        }
        let e = self.edge(top.edge);
        let cur = self.resolve(e.from, e.key).or_else(|| self.resolve(self.root, e.key));
        let mut peer = None;
        for p in self.edges_out(top.dep).filter(|p| p.ty.is_peer()) {
            if let Some(c) = self.resolve(self.root, p.key).filter(|c| !self.satisfied_by(p, *c)) {
                peer = Some((p, c));
            }
        }
        let (edge, found) = match peer {
            Some((p, c)) => (p, Some(c)),
            None => (e, cur),
        };
        self.eresolve(self.edge(top.edge).from, edge, found)
    }

    pub(crate) fn eresolve(&self, resolving: NodeId, edge: &Edge, found: Option<NodeId>) -> CodeError {
        let mut m = format!("unable to resolve dependency tree\n\nWhile resolving: {}\n", match self.node(resolving).source_ref.unwrap_or(resolving) {
            r if r == self.root => self.node(self.root).manifest.id(),
            r => self.describe(r),
        });
        if let Some(f) = found {
            m += &format!("Found: {}\n", self.node(f).manifest.id());
            for e in self.edges_in(f).take(3) {
                m += &format!("  {} {}@\"{}\" from {}\n", e.ty.as_str(), e.name, e.spec.raw, self.describe(e.from));
            }
        }
        m += &format!(
            "\nCould not resolve dependency:\n  {} {}@\"{}\" from {}\n\nFix the upstream dependency conflict, or retry\nthis command with --force or --legacy-peer-deps\nto accept an incorrect (and potentially broken) dependency resolution.",
            edge.ty.as_str(), edge.name, edge.spec.raw, self.describe(edge.from)
        );
        CodeError::new("ERESOLVE", m)
    }
}
