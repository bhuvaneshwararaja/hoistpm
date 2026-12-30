//! Package metadata for the resolver, with aggressive prefetching.

use crate::commands::Ctx;
use dashmap::DashMap;
use crate::manifest::{CodeError, Manifest, Spec, SpecKind};
use crate::registry::PickOptions;
use crate::resolver::{Provider, Resolved};
use crate::semver::{Range, Version};
use rustc_hash::FxHashSet;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use tokio::runtime::Handle;
use tokio::task::JoinSet;

pub struct Source {
    ctx: Arc<Ctx>,
    picks: DashMap<String, Result<Resolved, CodeError>>,
    avoid: Vec<(String, Range)>,
    before: Option<String>,
}

/// How much of a dependency's own dependencies is worth fetching early.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Depth {
    /// Will be installed: follow everything and download the tarball.
    Install,
    /// Needed for the lockfile only.
    Metadata,
    /// An optional peer, consulted only to avoid conflicts.
    Peers,
}

fn learn(known: &mut HashMap<String, Vec<Version>>, m: &Manifest) {
    if let (Some(n), Some(v)) = (&m.name, &m.parsed) {
        known.entry(n.clone()).or_default().push(v.clone());
    }
}

fn key(name: &str, s: &Spec) -> String {
    match &s.kind {
        SpecKind::File(p) | SpecKind::Directory(p) => format!("{name}\0{}", p.display()),
        _ => format!("{name}\0{}", s.raw),
    }
}

impl Source {
    pub fn new(ctx: Arc<Ctx>, avoid: Vec<(String, Range)>) -> Arc<Source> {
        let before = ctx.before();
        Arc::new(Source { ctx, picks: DashMap::new(), avoid, before })
    }

    pub async fn lookup(&self, name: &str, spec: &Spec) -> Result<Resolved, CodeError> {
        let k = key(name, spec);
        if let Some(r) = self.picks.get(&k) {
            return r.clone();
        }
        let r = self.pick(name, spec).await;
        self.picks.insert(k, r.clone());
        r
    }

    async fn pick(&self, name: &str, spec: &Spec) -> Result<Resolved, CodeError> {
        if !spec.is_registry() {
            let (m, resolved, integrity) = self.ctx.fetcher.resolve(name, spec).await?;
            return Ok(Resolved { manifest: Arc::new(m), resolved: Some(resolved), integrity });
        }
        let (real, kind) = spec.target(name);
        let (platform, p) = tokio::join!(self.ctx.platform(), self.ctx.client.packument(real));
        let p = p?;
        let o = PickOptions {
            platform: Some(platform),
            default_tag: self.ctx.cfg.get("tag"),
            before: self.before.as_deref(),
            avoid: self.avoid.iter().filter(|a| a.0 == real).map(|a| &a.1).collect(),
        };
        let m = p.pick(kind, &o).map_err(|mut e| {
            if matches!(kind, SpecKind::Range(_)) {
                e.message = e.message.replace("the requested range", &spec.raw);
            }
            e
        })?;
        let mut m = m;
        // npm's abbreviated metadata omits `libc`, without which both the
        // glibc and the musl build of a native package would be installed.
        if m.os.iter().any(|o| o == "linux") && m.libc.is_empty() && !self.ctx.client.full {
            if let Ok(full) = self.ctx.client.version(real, m.version.as_deref().unwrap_or("")).await {
                let mut x = (*m).clone();
                (x.libc, x.license) = (full.libc, full.license);
                m = Arc::new(x);
            }
        }
        let integrity = m.dist.integrity.clone().or_else(|| {
            m.dist.shasum.as_deref().and_then(crate::integrity::Integrity::from_shasum).map(|i| i.to_string())
        });
        Ok(Resolved { resolved: m.dist.tarball.clone(), integrity, manifest: m })
    }

    /// Walk the dependency closure concurrently, ahead of the resolver, which
    /// is sequential and would otherwise wait for one request after another.
    /// The walk may guess wrong around conflicts; the resolver then asks again.
    ///
    /// `known` are the versions already in the tree. A dependency they satisfy
    /// is most likely shared, so it is neither expanded nor downloaded again.
    pub async fn prefetch(self: &Arc<Self>, roots: Vec<(String, Spec, Depth)>, mut known: HashMap<String, Vec<Version>>, tarballs: bool) {
        let mut seen: FxHashSet<(String, Depth)> = Default::default();
        let mut set: JoinSet<(Depth, Option<Resolved>)> = JoinSet::new();
        let visit = |set: &mut JoinSet<_>, seen: &mut FxHashSet<_>, name: String, spec: Spec, d: Depth| {
            let k = key(&name, &spec);
            let covered = match d {
                Depth::Install => false,
                Depth::Metadata => seen.contains(&(k.clone(), Depth::Install)),
                Depth::Peers => [Depth::Install, Depth::Metadata].iter().any(|d| seen.contains(&(k.clone(), *d))),
            };
            if covered || matches!(spec.kind, SpecKind::Directory(_)) || !seen.insert((k, d)) {
                return;
            }
            let me = self.clone();
            set.spawn(async move { (d, me.lookup(&name, &spec).await.ok()) });
        };
        for (n, s, d) in roots {
            visit(&mut set, &mut seen, n, s, d);
        }
        let platform = self.ctx.platform().await.clone();
        // Direct dependencies decide many shared versions: know them all first.
        let mut ready = VecDeque::new();
        while let Some(r) = set.join_next().await {
            if let Ok((d, Some(r))) = r {
                learn(&mut known, &r.manifest);
                ready.push_back((d, r));
            }
        }
        loop {
            let (d, r) = match ready.pop_front() {
                Some(x) => x,
                None => match set.join_next().await {
                    Some(Ok((d, Some(r)))) => {
                        learn(&mut known, &r.manifest);
                        (d, r)
                    }
                    Some(_) => continue,
                    None => break,
                },
            };
            let m: &Manifest = &r.manifest;
            let supported = platform.supports(m);
            if d == Depth::Install && tarballs && supported {
                self.speculate(&r);
            }
            // Dependencies of packages for other platforms are not installed.
            let below = if d == Depth::Install && !supported { Depth::Metadata } else { d };
            let mut go = |deps: &indexmap::IndexMap<String, String>, pick: &dyn Fn(&str) -> Option<Depth>| {
                for (n, raw) in deps {
                    if m.bundle.contains(n) {
                        continue;
                    }
                    if let (Some(d), Ok(s)) = (pick(n), Spec::resolve(Some(n), raw, Path::new("/"))) {
                        let shared = match &s.kind {
                            SpecKind::Range(r) => known.get(n).is_some_and(|v| v.iter().any(|v| r.satisfies(v))),
                            _ => false,
                        };
                        if s.is_registry() && !shared {
                            visit(&mut set, &mut seen, n.clone(), s, d);
                        }
                    }
                }
            };
            if d != Depth::Peers {
                go(&m.dependencies, &|_| Some(below));
                go(&m.optional_dependencies, &|_| Some(below));
            }
            if !self.ctx.cfg.flag("legacy-peer-deps") {
                go(&m.peer_dependencies, &|n| {
                    let optional = m.peer_optional.iter().any(|p| p == n);
                    Some(if optional || d == Depth::Peers { Depth::Peers } else { below })
                });
            }
        }
    }

    /// Start downloading before the tree is final. Nearly every early pick
    /// ends up installed, and a wrong guess only warms the cache.
    fn speculate(&self, r: &Resolved) {
        let (Some(url), Some(i)) = (r.resolved.clone(), r.integrity.clone()) else { return };
        let (ctx, m) = (self.ctx.clone(), r.manifest.clone());
        tokio::spawn(async move {
            let _ = ctx.fetcher.ensure(m.name.as_deref().unwrap_or(""), &m.id(), &url, Some(&i)).await;
        });
    }
}

/// Blocking view of a [`Source`] for the resolver thread.
pub struct Blocking {
    pub source: Arc<Source>,
    pub handle: Handle,
}

impl Provider for Blocking {
    fn fetch(&self, name: &str, spec: &Spec) -> Result<Resolved, CodeError> {
        if let Some(r) = self.source.picks.get(&key(name, spec)) {
            return r.clone();
        }
        tracing::debug!("resolver waits for {name}@{}", spec.raw);
        self.handle.block_on(self.source.lookup(name, spec))
    }

    fn bundled(&self, r: &Resolved) -> Result<Vec<(String, Arc<Manifest>)>, CodeError> {
        let Some(url) = &r.resolved else { return Ok(vec![]) };
        let name = r.manifest.name.as_deref().unwrap_or("");
        let id = r.manifest.id();
        let f = self.source.ctx.fetcher.ensure(name, &id, url, r.integrity.as_deref());
        let dir = self.handle.block_on(f)?.dir;
        let mut out = vec![];
        scan(&dir, "", &mut out);
        Ok(out)
    }
}

fn scan(dir: &Path, prefix: &str, out: &mut Vec<(String, Arc<Manifest>)>) {
    let nm = dir.join("node_modules");
    let names = |d: &Path| {
        let mut v: Vec<String> = std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.'))
            .collect();
        v.sort();
        v
    };
    let mut pkgs = vec![];
    for n in names(&nm) {
        match n.starts_with('@') {
            true => pkgs.extend(names(&nm.join(&n)).into_iter().map(|s| format!("{n}/{s}"))),
            false => pkgs.push(n),
        }
    }
    for n in pkgs {
        if let Ok(m) = Manifest::read(&nm.join(&n)) {
            let loc = format!("{prefix}node_modules/{n}");
            out.push((loc.clone(), Arc::new(m)));
            scan(&nm.join(&n), &format!("{loc}/"), out);
        }
    }
}
