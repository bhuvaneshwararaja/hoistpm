//! From manifests plus an existing lockfile to a complete lockfile.

use crate::commands::source::{Blocking, Depth, Source};
use crate::commands::Ctx;
use anyhow::Result;
use crate::lockfile::Lockfile;
use crate::manifest::{fail, DepType, Manifest, Platform};
use crate::resolver::{load_lock, resolve, Options, Tree};
use crate::telemetry::stage;
use crate::workspace::Workspaces;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::runtime::Handle;

pub struct Input {
    pub root: PathBuf,
    pub manifest: Manifest,
    pub workspaces: Workspaces,
    pub lock: Option<Lockfile>,
    pub options: Options,
    pub omit: Vec<String>,
    pub global: bool,
    /// Fail instead of changing anything (`ci`).
    pub frozen: bool,
    /// Download tarballs while still resolving.
    pub speculate: bool,
    pub lockfile_version: Option<u8>,
}

/// Result of resolving one dependency named on the command line.
#[derive(Clone, Debug)]
pub struct Chosen {
    pub version: Option<String>,
    pub package: Option<String>,
}

pub struct Plan {
    pub lock: Lockfile,
    /// Locations that do not apply here: omitted types and other platforms.
    pub skip: HashSet<String>,
    /// What to remove when an optional package fails to build.
    pub optional_groups: HashMap<String, Vec<String>>,
    pub warnings: Vec<String>,
    pub chosen: HashMap<(String, String), Chosen>,
}

/// Runs on a blocking thread: tree construction is CPU-bound and sequential.
pub async fn plan(ctx: &Arc<Ctx>, source: Arc<Source>, i: Input) -> Result<Plan> {
    let ctx = ctx.clone();
    let platform = ctx.platform().await.clone();
    let handle = Handle::current();
    tokio::task::spawn_blocking(move || run(&ctx, source, i, platform, handle)).await?
}

fn run(ctx: &Ctx, source: Arc<Source>, i: Input, platform: Platform, handle: Handle) -> Result<Plan> {
    let p = Blocking { source: source.clone(), handle: handle.clone() };
    let load = stage("load lockfile");
    let mut t = Tree::new(&i.root, i.manifest, ctx.cfg.flag("legacy-peer-deps"), i.global)?;
    let base = i.lock.unwrap_or_default();
    load_lock(&mut t, &base, &p)?;
    t.add_workspaces(&i.workspaces);
    drop(load);

    if i.frozen {
        let bad = t.problems();
        if !bad.is_empty() {
            fail!("EUSAGE", "`hoistpm ci` can only install packages when your package.json and package-lock.json are in sync. Please update your lock file with `hoistpm install` before continuing.\n\n{}", bad.join("\n"));
        }
    }

    // Everything the resolver is about to ask for.
    let mut roots = vec![];
    for n in t.inventory() {
        let explicit = |name: &str| i.options.explicit.iter().any(|(d, x)| x == name && t.top_at(d) == Some(n));
        let external = t.location(n).starts_with("..");
        for e in t.edges_out(n).filter(|e| !external && e.ty != DepType::Workspace) {
            let wanted = !t.valid(e) || (e.to.is_none() && e.ty != DepType::PeerOptional);
            let update = e.to.is_some_and(|x| {
                let m = &t.node(x).manifest;
                i.options.update.iter().any(|u| **u == *e.name)
                    || i.options.avoid.iter().any(|(a, r)| m.name.as_deref() == Some(a) && m.parsed.as_ref().is_some_and(|v| r.satisfies(v)))
            });
            if !(wanted || update || explicit(&e.name)) || e.peer_conflicted {
                continue;
            }
            let off = i.omit.iter().any(|o| o == "dev") && e.ty == DepType::Dev
                || i.omit.iter().any(|o| o == "optional") && e.ty == DepType::Optional
                || i.omit.iter().any(|o| o == "peer") && e.ty.is_peer();
            let d = if e.ty == DepType::PeerOptional { Depth::Peers } else if off { Depth::Metadata } else { Depth::Install };
            roots.push((e.name.to_string(), (*e.spec).clone(), d));
        }
    }
    if !roots.is_empty() {
        let _s = stage("fetch metadata");
        let mut known: HashMap<String, Vec<_>> = HashMap::new();
        for n in t.inventory() {
            let m = &t.node(n).manifest;
            // Versions about to be replaced are no guide.
            if let (Some(name), Some(v)) = (&m.name, &m.parsed) {
                if !i.options.update.contains(name) && !i.options.avoid.iter().any(|a| a.0 == *name) {
                    known.entry(name.clone()).or_default().push(v.clone());
                }
            }
        }
        handle.block_on(source.prefetch(roots, known, i.speculate));
    }

    let s = stage("resolve tree");
    let r = resolve(t, &p, &platform, &i.options)?;
    drop(s);
    let t = r.tree;
    let version = i.lockfile_version.unwrap_or(if base.version == 2 { 2 } else { 3 });
    let lock = t.to_lock(&base, version);

    let mut skip = HashSet::new();
    let mut optional_groups = HashMap::new();
    for n in t.inventory() {
        let (node, loc) = (t.node(n), t.location(n));
        if node.parent.is_none() || node.link.is_some() {
            continue;
        }
        let group = || t.optional_set(n).into_iter().filter(|x| t.node(*x).parent.is_some()).map(|x| t.location(x)).collect::<Vec<_>>();
        if node.optional && !platform.supports(&node.manifest) {
            skip.extend(group());
        } else if (node.optional || node.dev_optional) && node.manifest.has_install_script {
            optional_groups.insert(loc.clone(), group());
        }
        if lock.packages[&loc].omitted(&i.omit) {
            skip.insert(loc);
        }
    }
    let mut chosen = HashMap::new();
    for (dir, name) in &i.options.explicit {
        if let Some(e) = t.top_at(dir).and_then(|n| t.edges_out(n).find(|e| *e.name == **name)) {
            let m = e.to.map(|x| t.node(x).manifest.clone()).unwrap_or_default();
            chosen.insert((dir.clone(), name.clone()), Chosen { version: m.version.clone(), package: m.name.clone() });
        }
    }
    Ok(Plan { lock, skip, optional_groups, warnings: r.warnings, chosen })
}
