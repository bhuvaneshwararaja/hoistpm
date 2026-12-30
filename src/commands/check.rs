//! `hoistpm check`: what can break at run time although the install succeeded.

use crate::commands::query::{installed, project_lock};
use crate::commands::Ctx;
use crate::imports::{scan, Source};
use crate::lockfile::{Lockfile, HIDDEN};
use crate::manifest::{fail, fsutil, locale_cmp, CodeError, DepType, Manifest, Spec};
use crate::resolver::{load_lock, NodeId, Provider, Resolved, Tree};
use crate::workspace::Workspaces;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Offline;

impl Provider for Offline {
    fn fetch(&self, name: &str, _: &Spec) -> Result<Resolved, CodeError> {
        Err(CodeError::new("ELOCKVERSION", format!("the lockfile does not describe {name}")))
    }
    fn bundled(&self, _: &Resolved) -> Result<Vec<(String, Arc<Manifest>)>, CodeError> {
        Ok(vec![])
    }
}

/// The dependency tree of a lockfile, for the current `package.json` files.
pub fn tree(root: &Path, lock: &Lockfile, legacy_peer_deps: bool) -> Result<Tree> {
    let manifest = Manifest::read(root)?;
    let ws = crate::workspace::discover(root, &manifest.workspaces)?;
    let mut t = Tree::new(root, manifest, legacy_peer_deps, false)?;
    load_lock(&mut t, lock, &Offline)?;
    t.add_workspaces(&ws);
    Ok(t)
}

pub fn check(ctx: &Ctx) -> Result<(Value, bool)> {
    let root = &ctx.cfg.root;
    let on_disk = root.join(HIDDEN).exists();
    if !on_disk && !Lockfile::path(root).exists() {
        fail!("ENOLOCK", "Nothing to check: there is no lockfile and nothing installed by npm or hoistpm. Run `hoistpm install` first.");
    }
    let lock = if on_disk { installed(ctx)? } else { project_lock(ctx)? };
    let ws = crate::workspace::discover(root, &Manifest::read(root)?.workspaces)?;
    // Peers matter here even if the installation ignored them.
    let t = tree(root, &lock, false)?;

    let sources = read_sources(root, &ws);
    let unreadable: Vec<String> = sources.iter().flat_map(|(_, f)| f).filter(|f| f.imports.is_none()).map(|f| shown(root, &f.path)).collect();
    let files: usize = sources.iter().map(|(_, f)| f.len()).sum();
    let packages = t.inventory().into_iter().filter(|n| !t.is_link(*n) && !t.is_top(*n)).count();
    let (unmet, mixed, undeclared) = (unmet(&t, &ctx.cfg.omit()), mixed(&t), undeclared(&t, root, &sources));

    let plural = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    ctx.say(format!("Checked {} and {}{}.", plural(packages, "package"), plural(files, "source file"), if on_disk { "" } else { " (from the lockfile; nothing is installed)" }));
    let title = |s: &str, n: usize| ctx.say(format!("\n{s} ({n})"));
    if !unmet.is_empty() {
        title("Missing or unsuitable dependencies", unmet.len());
        for u in &unmet {
            let found = u.found.as_ref().map_or("nothing is installed".into(), |f| format!("gets {f}"));
            ctx.say(format!("  {} needs {}@\"{}\"{}, but {found}", u.from, u.name, u.spec, if u.peer { " (peer)" } else { "" }));
        }
    }
    if !undeclared.is_empty() {
        title("Imported, but not in package.json", undeclared.len());
        for u in &undeclared {
            let more = if u.uses.len() > 1 { format!(" and {}", plural(u.uses.len() - 1, "other place")) } else { String::new() };
            ctx.say(format!("  {}  in {}{more}", u.package, u.uses[0]));
            ctx.say(format!("    works only because of {}. To fix: hoistpm install {}", u.because, u.fix));
        }
    }
    if !mixed.is_empty() {
        title("Worth a look: packages that see a different version than the code using them", mixed.len());
        for m in &mixed {
            ctx.say(format!("  {} uses {}", m.library, m.library_gets));
            for (user, gets) in m.users.iter().take(3) {
                ctx.say(format!("    but {user} uses {gets}"));
            }
            if m.users.len() > 3 {
                ctx.say(format!("    and {} more", m.users.len() - 3));
            }
        }
    }
    if !unreadable.is_empty() {
        let list = unreadable.iter().take(5).map(String::as_str).collect::<Vec<_>>().join(", ");
        ctx.warn(format!("could not read {}: {list}{}", plural(unreadable.len(), "source file"), if unreadable.len() > 5 { ", ..." } else { "" }));
    }
    // Mixed copies are often harmless, and rarely in the power of the project.
    let ok = unmet.is_empty() && undeclared.is_empty();
    if ok && mixed.is_empty() {
        ctx.say("\nNo problems found.");
    }
    let v = json!({
        "ok": ok, "installed": on_disk, "packages": packages, "files": files, "unreadable": unreadable,
        "unmet": unmet.iter().map(|u| json!({"from": u.from, "name": u.name, "spec": u.spec, "peer": u.peer, "found": u.found})).collect::<Vec<_>>(),
        "mixed": mixed.iter().map(|m| json!({"package": m.library, "peer": m.peer, "uses": m.library_gets, "conflictsWith": m.users.iter().map(|(u, g)| json!({"package": u, "uses": g})).collect::<Vec<_>>()})).collect::<Vec<_>>(),
        "undeclared": undeclared.iter().map(|u| json!({"package": u.package, "project": u.importer, "installedFor": u.because, "uses": u.uses})).collect::<Vec<_>>(),
    });
    Ok((v, ok))
}

struct Unmet {
    from: String,
    name: String,
    spec: String,
    peer: bool,
    found: Option<String>,
}

fn unmet(t: &Tree, omit: &[String]) -> Vec<Unmet> {
    let mut out = vec![];
    for n in t.inventory() {
        if t.is_link(n) || t.location(n).starts_with("..") {
            continue;
        }
        for e in t.edges_out(n).filter(|e| e.ty != DepType::Workspace && !t.valid(e)) {
            let omitted = |ty: &String| (ty == "dev" && e.ty == DepType::Dev) || (ty == "peer" && e.ty.is_peer());
            if e.to.is_none() && omit.iter().any(omitted) {
                continue;
            }
            // An optional dependency that is absent is valid; one that is wrong is not.
            out.push(Unmet {
                from: t.describe(n),
                name: e.name.to_string(),
                spec: e.spec.raw.clone(),
                peer: e.ty.is_peer(),
                found: e.to.map(|x| t.node(x).manifest.id()),
            });
        }
    }
    out.sort_by(|a, b| locale_cmp(&a.from, &b.from).then_with(|| locale_cmp(&a.name, &b.name)));
    out.dedup_by(|a, b| (&a.from, &a.name, &a.spec, &a.found) == (&b.from, &b.name, &b.spec, &b.found));
    out
}

struct Mixed {
    library: String,
    peer: String,
    library_gets: String,
    users: Vec<(String, String)>,
}

/// A peer dependency means "the same copy as the package that uses me". The
/// ranges can all be satisfied and the copies still differ, for example when
/// two workspaces with different versions of React share a component library.
fn mixed(t: &Tree) -> Vec<Mixed> {
    let real = |n: NodeId| t.node(n).link.as_ref().and_then(|l| l.1).unwrap_or(n);
    let label = |n: NodeId| format!("{} in {}", t.node(n).manifest.id(), t.location(n));
    let mut by: BTreeMap<(String, String), Mixed> = BTreeMap::new();
    for lib in t.inventory().into_iter().filter(|n| !t.is_link(*n) && !t.is_top(*n)) {
        for p in t.edges_out(lib).filter(|e| e.ty.is_peer()) {
            let Some(copy) = p.to.map(real) else { continue };
            let mut users: Vec<(String, String)> = t
                .edges_in(lib)
                .filter(|u| u.ty != DepType::Workspace)
                .filter_map(|u| {
                    let own = t.edges_out(u.from).find(|e| e.name == p.name)?.to.map(real)?;
                    (own != copy).then(|| (t.describe(u.from), label(own)))
                })
                .collect();
            if users.is_empty() {
                continue;
            }
            users.sort();
            // The same package can be installed in several places.
            users.dedup_by(|a, b| a.0 == b.0);
            by.entry((t.location(lib), p.name.to_string())).or_insert(Mixed {
                library: t.node(lib).manifest.id(),
                peer: p.name.to_string(),
                library_gets: label(copy),
                users,
            });
        }
    }
    by.into_values().collect()
}

struct Undeclared {
    package: String,
    /// Location of the project or workspace that imports it.
    importer: String,
    because: String,
    fix: String,
    uses: Vec<String>,
}

/// Only what Node.js would find in `node_modules` is reported. Anything else is
/// an alias of a bundler, or fails visibly anyway.
fn undeclared(t: &Tree, root: &Path, sources: &[(String, Vec<Source>)]) -> Vec<Undeclared> {
    let declares = |m: &Manifest, p: &str| {
        m.name.as_deref() == Some(p)
            || [&m.dependencies, &m.dev_dependencies, &m.optional_dependencies, &m.peer_dependencies].iter().any(|d| d.contains_key(p))
    };
    let mut out = vec![];
    for (location, files) in sources {
        let Some(importer) = t.top_at(location) else { continue };
        let mut uses: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for f in files {
            for i in f.imports.iter().flatten() {
                uses.entry(&i.package).or_default().push(format!("{}:{}", shown(root, &f.path), i.line));
            }
        }
        for (package, uses) in uses {
            // Every package manager lets workspaces use what the root declares.
            if declares(&t.node(importer).manifest, package) || declares(&t.node(t.root).manifest, package) {
                continue;
            }
            let mut at = Some(importer);
            let found = loop {
                let Some(n) = at else { break None };
                if let Some(c) = t.child(n, package) {
                    break Some(c);
                }
                at = t.resolve_parent(n);
            };
            let Some(found) = found else { continue };
            let because = if t.is_link(found) {
                "the other workspaces".into()
            } else {
                t.edges_in(found).map(|e| t.describe(e.from)).min_by(|a, b| locale_cmp(a, b)).unwrap_or("a leftover installation".into())
            };
            let version = t.node(found).manifest.version.clone().filter(|_| !t.is_link(found));
            let fix = package.to_string() + &version.map(|v| format!("@^{v}")).unwrap_or_default();
            let fix = if location.is_empty() { fix } else { format!("{fix} -w {location}") };
            out.push(Undeclared { package: package.into(), importer: location.clone(), because, fix, uses });
        }
    }
    out
}

/// Source files by the project or workspace they belong to.
pub fn read_sources(root: &Path, ws: &Workspaces) -> Vec<(String, Vec<Source>)> {
    let mut homes: HashMap<PathBuf, String> = ws.values().map(|w| (fsutil::normalize(&w.path), w.location.clone())).collect();
    homes.insert(root.to_path_buf(), String::new());
    let known: HashSet<PathBuf> = homes.keys().cloned().collect();
    // Examples and fixtures with dependencies of their own are other projects.
    let foreign = move |d: &Path| {
        !known.contains(d) && Manifest::read(d).is_ok_and(|m| !m.dependencies.is_empty() || !m.dev_dependencies.is_empty() || m.name.is_some())
    };
    let outside = homes.keys().filter(|h| !h.starts_with(root)).cloned();
    let mut by: BTreeMap<String, Vec<Source>> = BTreeMap::new();
    let foreign = Arc::new(foreign);
    for start in std::iter::once(root.to_path_buf()).chain(outside) {
        let foreign = foreign.clone();
        for f in scan(&start, move |d| foreign(d)) {
            let home = f.path.ancestors().find_map(|a| homes.get(a)).cloned().unwrap_or_default();
            by.entry(home).or_default().push(f);
        }
    }
    by.into_iter().collect()
}

pub fn shown(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string().replace('\\', "/")
}
