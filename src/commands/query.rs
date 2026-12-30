//! Read-only commands over the lockfile and the installed tree.

use crate::commands::graph::Graph;
use crate::commands::project::Importer;
use crate::commands::{install, iso_now, Ctx, InstallArgs};
use anyhow::{Context, Result};
use crate::exports::Entry;
use crate::lockfile::{Lockfile, HIDDEN};
use crate::manifest::{fail, locale_cmp, DepType, Manifest, Spec, SpecKind};
use crate::registry::PickOptions;
use crate::security::{bulk_request, cyclonedx, spdx, AuditReport, Component};
use crate::semver::{Range, Version};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// The lockfile with the current manifests of the project's own packages.
pub fn project_lock(ctx: &Ctx) -> Result<Lockfile> {
    let p = Lockfile::path(&ctx.cfg.root);
    match Lockfile::load(&p)? {
        Some(l) if !l.needs_inflate => refresh(ctx, l),
        Some(_) => fail!("ELOCKVERSION", "This command needs a version 2 or 3 lockfile. Run `hoistpm install` to upgrade it."),
        None => installed(ctx),
    }
}

/// What is actually in `node_modules`.
pub fn installed(ctx: &Ctx) -> Result<Lockfile> {
    match Lockfile::load(&ctx.cfg.root.join(HIDDEN))? {
        Some(l) => refresh(ctx, l),
        None => refresh(ctx, Lockfile::default()),
    }
}

fn refresh(ctx: &Ctx, mut l: Lockfile) -> Result<Lockfile> {
    let root = &ctx.cfg.root;
    let m = Manifest::read(root)?;
    let ws = crate::workspace::discover(root, &m.workspaces)?;
    l.name = m.name.clone().or(l.name);
    l.project_version = m.version.clone();
    l.packages.entry(String::new()).or_default().manifest = Arc::new(m);
    for w in ws.values() {
        l.packages.entry(w.location.clone()).or_default().manifest = Arc::new(w.manifest.clone());
    }
    Ok(l)
}

pub fn list(ctx: &Ctx, filters: &[String]) -> Result<(Value, bool)> {
    let l = if ctx.cfg.flag("package-lock-only") { project_lock(ctx)? } else { installed(ctx)? };
    let g = Graph::new(&l);
    let root = g.root().context("no project here")?;
    let omit = ctx.cfg.omit();
    let depth = match ctx.cfg.get("depth") {
        Some(d) => d.parse().unwrap_or(usize::MAX),
        None if ctx.cfg.flag("all") || !filters.is_empty() => usize::MAX,
        None => 0,
    };
    let keep: Option<HashSet<usize>> = (!filters.is_empty()).then(|| {
        let hits: Vec<usize> = filters.iter().flat_map(|f| g.find(f)).collect();
        g.dependents(&hits).into_iter().chain(hits.iter().copied()).collect()
    });
    let title = format!("{} {}", g.id(root).trim_end_matches('@'), ctx.cfg.root.display());
    if ctx.cfg.flag("parseable") {
        ctx.say(ctx.cfg.root.display());
        for (i, loc) in g.locs.iter().enumerate().filter(|(i, l)| !l.is_empty() && keep.as_ref().is_none_or(|k| k.contains(i))) {
            let direct = g.inc[i].iter().any(|e| g.edges[*e].from == root);
            if depth > 0 || direct {
                ctx.say(ctx.cfg.root.join(loc).display());
            }
        }
    } else {
        ctx.say(title);
    }
    let mut seen = HashSet::new();
    let mut lines = vec![];
    let tree = walk(&g, root, 0, depth, &keep, &omit, "", &mut seen, &mut lines);
    let problems: Vec<String> = g
        .missing
        .iter()
        .filter(|(f, n, _)| !omitted_edge(&g, *f, n, &omit))
        .map(|(f, n, s)| format!("missing: {n}@{s}, required by {}", g.id(*f)))
        .collect();
    if !ctx.cfg.flag("parseable") {
        lines.iter().for_each(|x| ctx.say(x));
        if lines.is_empty() {
            ctx.say("└── (empty)");
        }
    }
    problems.iter().for_each(|p| eprintln!("hoistpm error {p}"));
    let mut v = json!({"name": l.name, "version": l.project_version});
    if !problems.is_empty() {
        v["problems"] = json!(problems);
    }
    v["dependencies"] = tree;
    let ok = problems.is_empty() && (filters.is_empty() || keep.is_some_and(|k| !k.is_empty()));
    Ok((v, ok))
}

fn omitted_edge(g: &Graph, from: usize, name: &str, omit: &[String]) -> bool {
    let m = &g.lock.packages[g.locs[from]].manifest;
    omit.iter().any(|o| o == "dev") && m.dev_dependencies.contains_key(name) && !m.dependencies.contains_key(name)
}

#[allow(clippy::too_many_arguments)]
fn walk(g: &Graph, n: usize, d: usize, max: usize, keep: &Option<HashSet<usize>>, omit: &[String], indent: &str, seen: &mut HashSet<usize>, out: &mut Vec<String>) -> Value {
    let mut es: Vec<_> = g.out[n].iter().map(|e| &g.edges[*e]).collect();
    es.retain(|e| keep.as_ref().is_none_or(|k| k.contains(&e.to)) && !(e.ty == DepType::Dev && omit.iter().any(|o| o == "dev")));
    es.sort_by(|a, b| locale_cmp(&a.name, &b.name));
    let mut m = Map::new();
    let count = es.len();
    for (i, e) in es.into_iter().enumerate() {
        let last = i + 1 == count;
        let fresh = seen.insert(e.to);
        let more = d < max && fresh && g.out[e.to].iter().any(|x| keep.as_ref().is_none_or(|k| k.contains(&g.edges[*x].to)));
        let loc = g.locs[e.to];
        let mut label = if e.name == g.name(e.to) { g.id(e.to) } else { format!("{}@npm:{}", e.name, g.id(e.to)) };
        let link = !loc.contains("node_modules/");
        if link {
            label += &format!(" -> ./{loc}");
        }
        if !fresh && !g.out[e.to].is_empty() && max > 0 {
            label += " deduped";
        }
        if let (Some(r), Some(v)) = (Range::parse_loose(&e.spec), Version::parse_loose(g.version(e.to))) {
            if !r.satisfies(&v) && !e.spec.is_empty() && e.spec != "*" && !link {
                label += &format!(" invalid: \"{}\" from {}", e.spec, if g.locs[n].is_empty() { "the root project" } else { g.locs[n] });
            }
        }
        out.push(format!("{indent}{}{}{label}", if last { "└─" } else { "├─" }, if more { "┬ " } else { "─ " }));
        let mut v = json!({"version": g.version(e.to)});
        if let Some(r) = &g.lock.packages[loc].resolved {
            v["resolved"] = json!(r);
        }
        if more {
            v["dependencies"] = walk(g, e.to, d + 1, max, keep, omit, &format!("{indent}{}", if last { "  " } else { "│ " }), seen, out);
        }
        m.insert(e.name.clone(), v);
    }
    Value::Object(m)
}

pub fn why(ctx: &Ctx, args: &[String]) -> Result<Value> {
    let l = project_lock(ctx)?;
    let g = Graph::new(&l);
    let mut out = vec![];
    for a in args {
        let hits = g.find(a);
        if hits.is_empty() {
            fail!("ENOTFOUND", "No dependencies found matching {a}");
        }
        for n in hits {
            ctx.say(format!("{}\n{}", g.id(n), g.locs[n]));
            explain(ctx, &g, n, 1, &mut vec![n]);
            ctx.say("");
            let deps: Vec<Value> = g.inc[n]
                .iter()
                .map(|e| &g.edges[*e])
                .map(|e| json!({"type": e.ty.as_str(), "name": e.name, "spec": e.spec, "from": g.id(e.from), "location": g.locs[e.from]}))
                .collect();
            let path: Vec<String> = g.path_to(n).iter().map(|i| g.id(*i)).collect();
            out.push(json!({"name": g.name(n), "version": g.version(n), "location": g.locs[n], "path": path, "dependents": deps}));
        }
    }
    Ok(json!(out))
}

fn explain(ctx: &Ctx, g: &Graph, n: usize, d: usize, seen: &mut Vec<usize>) {
    let pad = "  ".repeat(d);
    for e in g.inc[n].iter().map(|e| &g.edges[*e]) {
        let ty = match e.ty {
            DepType::Prod => String::new(),
            t => format!("{} ", t.as_str()),
        };
        let from = if g.locs[e.from].is_empty() { "the root project".to_string() } else { g.id(e.from) };
        ctx.say(format!("{pad}{ty}{}@\"{}\" from {from}", e.name, e.spec));
        if !g.locs[e.from].is_empty() {
            if seen.contains(&e.from) || d > 12 {
                continue;
            }
            seen.push(e.from);
            ctx.say(format!("{pad}{}", g.locs[e.from]));
            explain(ctx, g, e.from, d + 1, seen);
        }
    }
}

pub fn graph(ctx: &Ctx, args: &[String]) -> Result<Value> {
    let l = project_lock(ctx)?;
    let g = Graph::new(&l);
    let omit = ctx.cfg.omit();
    let focus: Option<HashSet<usize>> = (!args.is_empty()).then(|| {
        let h: Vec<usize> = args.iter().flat_map(|a| g.find(a)).collect();
        g.dependents(&h).into_iter().chain(h).collect()
    });
    let show = |i: usize| focus.as_ref().is_none_or(|f| f.contains(&i)) && !l.packages[g.locs[i]].omitted(&omit);
    let nodes: Vec<usize> = (0..g.locs.len()).filter(|i| show(*i)).collect();
    let edges: Vec<_> = g.edges.iter().filter(|e| show(e.from) && show(e.to)).collect();
    let esc = |s: &str| s.replace('"', "'");
    match ctx.cfg.get("format").unwrap_or("mermaid") {
        "dot" => {
            ctx.say("digraph dependencies {\n  rankdir=LR;\n  node [shape=box, fontname=\"sans-serif\"];");
            nodes.iter().for_each(|i| ctx.say(format!("  n{i} [label=\"{}\"];", esc(&g.id(*i)))));
            for e in &edges {
                let style = if e.ty == DepType::Prod { "" } else { " [style=dashed]" };
                ctx.say(format!("  n{} -> n{}{style};", e.from, e.to));
            }
            ctx.say("}");
        }
        "mermaid" => {
            ctx.say("graph LR");
            nodes.iter().for_each(|i| ctx.say(format!("  n{i}[\"{}\"]", esc(&g.id(*i)))));
            edges.iter().for_each(|e| ctx.say(format!("  n{} {} n{}", e.from, if e.ty == DepType::Prod { "-->" } else { "-.->" }, e.to)));
        }
        "json" => {}
        f => fail!("EUSAGE", "unknown graph format {f:?}: use mermaid, dot or json"),
    }
    let v = json!({
        "nodes": nodes.iter().map(|i| json!({"id": g.locs[*i], "name": g.name(*i), "version": g.version(*i)})).collect::<Vec<_>>(),
        "edges": edges.iter().map(|e| json!({"from": g.locs[e.from], "to": g.locs[e.to], "type": e.ty.as_str(), "spec": e.spec})).collect::<Vec<_>>()
    });
    if ctx.cfg.get("format") == Some("json") && !ctx.json {
        ctx.say(serde_json::to_string_pretty(&v)?);
    }
    Ok(v)
}

/// Who is affected by changing a package, optionally to a given version.
pub async fn impact(ctx: &Arc<Ctx>, arg: &str) -> Result<Value> {
    let platform = ctx.platform().await;
    let l = project_lock(ctx)?;
    let g = Graph::new(&l);
    let s = Spec::parse(arg, &ctx.cfg.cwd)?;
    let name = s.name.clone().context("expected a package name")?;
    let hits = g.find(&name);
    if hits.is_empty() {
        fail!("ENOTFOUND", "{name} is not a dependency of this project");
    }
    let target = if s.is_any() { None } else {
        let p = ctx.client.packument(&name).await?;
        Some(p.pick(&s.kind, &PickOptions { platform: Some(ctx.platform().await), ..Default::default() })?)
    };
    let all = g.dependents(&hits);
    let root = g.root();
    let entry: Vec<String> = root
        .map(|r| g.out[r].iter().map(|e| &g.edges[*e]).filter(|e| hits.contains(&e.to) || all.contains(&e.to)).map(|e| e.name.clone()).collect())
        .unwrap_or_default();
    let mut direct = vec![];
    for n in &hits {
        for e in g.inc[*n].iter().map(|e| &g.edges[*e]) {
            let accepts = target.as_ref().map(|t| match (Range::parse_loose(&e.spec), &t.parsed) {
                (Some(r), Some(v)) => e.spec.is_empty() || e.spec == "*" || r.satisfies(v),
                _ => false,
            });
            direct.push((e.from, e.spec.clone(), e.ty, *n, accepts));
        }
    }
    let cur: Vec<String> = hits.iter().map(|n| g.version(*n).to_string()).collect();
    ctx.say(format!("{name}: {} installed ({})", if hits.len() == 1 { "1 copy".into() } else { format!("{} copies", hits.len()) }, cur.join(", ")));
    ctx.say(format!("  {} direct and {} transitive dependents", direct.len(), all.len().saturating_sub(direct.len())));
    ctx.say(format!("  reached through: {}", if entry.is_empty() { "(nothing)".into() } else { entry.join(", ") }));
    let mut breaking = json!(null);
    if let Some(t) = &target {
        let v = t.version.clone().unwrap_or_default();
        let major = hits.iter().any(|n| {
            matches!((&t.parsed, Version::parse_loose(g.version(*n))), (Some(a), Some(b)) if (a.major, if a.major == 0 { a.minor } else { 0 }) != (b.major, if b.major == 0 { b.minor } else { 0 }))
        });
        ctx.say(format!("\nChanging to {v} ({}):", if major { "breaking by semver" } else { "compatible by semver" }));
        // Compare what the new version itself needs with the installed one.
        let old = &l.packages[g.locs[hits[0]]].manifest;
        for (k, r) in &t.dependencies {
            match old.dependencies.get(k) {
                None => ctx.say(format!("  + needs {k}@{r}")),
                Some(o) if o != r => ctx.say(format!("  ~ needs {k}@{r} (was {o})")),
                _ => {}
            }
        }
        old.dependencies.keys().filter(|k| !t.dependencies.contains_key(*k)).for_each(|k| ctx.say(format!("  - no longer needs {k}")));
        if let Some(e) = t.engines_node().filter(|_| !platform.engine_ok(t)) {
            ctx.say(format!("  ! requires node {e}"));
        }
        breaking = json!({"version": v, "semverMajor": major});
    }
    let uses = uses(ctx, &l, &name, target.as_deref()).await?;
    ctx.say("");
    for (f, spec, ty, _, ok) in &direct {
        let mark = match ok {
            Some(true) => "ok      ",
            Some(false) => "rejects ",
            None => "",
        };
        ctx.say(format!("  {mark}{} ({} {name}@\"{spec}\")", if g.locs[*f].is_empty() { "the root project".into() } else { g.id(*f) }, ty.as_str()));
    }
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let max = if ctx.cfg.flag("all") { usize::MAX } else { 10 };
    if uses.places.is_empty() {
        ctx.say("\nYour own files do not import it.");
    } else {
        let files: BTreeSet<&str> = uses.places.iter().map(|p| p.file.as_str()).collect();
        ctx.say(format!("\nImported in {} of your files:", files.len()));
        for p in uses.places.iter().take(max) {
            let names = p.names.iter().map(|n| n.strip_prefix("default.").unwrap_or(n)).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", ");
            let from = if p.entry == "." { String::new() } else { format!("  from {name}{}", &p.entry[1..]) };
            ctx.say(format!("  {}:{}  {names}{from}", p.file, p.line));
        }
        if uses.places.len() > max {
            ctx.say(format!("  and {} more; --all shows them", uses.places.len() - max));
        }
    }
    if let (Some(t), false) = (&target, uses.places.is_empty()) {
        let v = t.version.as_deref().unwrap_or("");
        if !uses.removed.is_empty() {
            ctx.say(format!("\nYou use {} export{} that {v} no longer has:", uses.removed.len(), plural(uses.removed.len())));
            for (what, places) in &uses.removed {
                let more = if places.len() > 1 { format!(" and {} more", places.len() - 1) } else { String::new() };
                ctx.say(format!("  {what}  in {}{more}", places[0]));
            }
        }
        if !uses.unknown.is_empty() {
            ctx.say(format!("\nCould not tell whether {v} still has: {}", uses.unknown.iter().cloned().collect::<Vec<_>>().join(", ")));
        } else if uses.removed.is_empty() {
            ctx.say(format!("\n{v} still has every export that you use. What they do may have changed."));
        }
    }
    Ok(json!({
        "name": name, "installed": cur, "entryPoints": entry, "target": breaking,
        "uses": uses.places.iter().map(|p| json!({"file": p.file, "line": p.line, "entry": p.entry, "names": p.names})).collect::<Vec<_>>(),
        "removed": uses.removed.iter().map(|(n, p)| json!({"name": n, "uses": p})).collect::<Vec<_>>(),
        "unknown": uses.unknown,
        "directDependents": direct.iter().map(|d| json!({"from": g.id(d.0), "location": g.locs[d.0], "spec": d.1, "type": d.2.as_str(), "accepts": d.4})).collect::<Vec<_>>(),
        "transitiveDependents": all.iter().map(|i| g.id(*i)).collect::<Vec<_>>()
    }))
}

#[derive(Default)]
struct Uses {
    places: Vec<Place>,
    /// Exports the target version no longer has, and where they are used.
    removed: BTreeMap<String, Vec<String>>,
    unknown: BTreeSet<String>,
}

struct Place {
    file: String,
    line: usize,
    entry: String,
    names: BTreeSet<String>,
}

/// Where the project's own files use a package, and which of the exports they
/// use are gone in `target`.
async fn uses(ctx: &Ctx, l: &Lockfile, name: &str, target: Option<&Manifest>) -> Result<Uses> {
    let root = &ctx.cfg.root;
    let ws = crate::workspace::discover(root, &Manifest::read(root)?.workspaces)?;
    let mut out = Uses::default();
    let new = match target {
        Some(t) => {
            let tarball = t.dist.tarball.as_deref().context("the registry gives no tarball for this version")?;
            Some(ctx.fetcher.ensure(name, &t.id(), tarball, t.dist.integrity.as_deref()).await?.dir)
        }
        None => None,
    };
    let mut entries: HashMap<(PathBuf, String), Option<Entry>> = HashMap::new();
    for (home, files) in crate::commands::check::read_sources(root, &ws) {
        // Workspaces can have different versions.
        let old = l.resolve(&home, name).map(|loc| root.join(l.follow(&loc)));
        for f in &files {
            let file = crate::commands::check::shown(root, &f.path);
            for i in f.imports.iter().flatten().filter(|i| i.package == name) {
                out.places.push(Place { file: file.clone(), line: i.line, entry: i.entry.clone(), names: i.names.clone() });
                let (Some(old), Some(new)) = (&old, &new) else { continue };
                let mut read = |d: &PathBuf| entries.entry((d.clone(), i.entry.clone())).or_insert_with(|| Entry::read(d, &i.entry)).clone();
                let at = format!("{file}:{}", i.line);
                let label = format!("{name}{}", &i.entry[1..]);
                match (read(old), read(new)) {
                    (Some(_), None) => out.removed.entry(format!("{label} (the whole entry point)")).or_default().push(at),
                    (Some(a), Some(b)) => {
                        for n in &i.names {
                            let shown = n.strip_prefix("default.").unwrap_or(n);
                            let shown = if i.entry == "." { shown.to_string() } else { format!("{shown} from {label}") };
                            match b.removed(&a, n) {
                                Some(true) => out.removed.entry(shown).or_default().push(at.clone()),
                                None => _ = out.unknown.insert(shown),
                                Some(false) => {}
                            }
                        }
                    }
                    (None, _) => _ = out.unknown.insert(label),
                }
            }
        }
    }
    Ok(out)
}

pub async fn outdated(ctx: &Arc<Ctx>, args: &[String]) -> Result<Value> {
    let l = installed(ctx)?;
    let g = Graph::new(&l);
    let mut set = tokio::task::JoinSet::new();
    let mut rows = vec![];
    let deep = ctx.cfg.flag("all");
    for (i, loc) in g.locs.iter().enumerate() {
        if loc.contains("node_modules/") && !deep {
            continue;
        }
        let missing = g.missing.iter().filter(|m| m.0 == i).map(|m| (m.1.clone(), m.2.clone(), None));
        for (name, spec, to) in g.out[i].iter().map(|e| &g.edges[*e]).filter(|e| e.ty != DepType::Workspace).map(|e| (e.name.clone(), e.spec.clone(), Some(e.to))).chain(missing) {
            if !args.is_empty() && !args.contains(&name) {
                continue;
            }
            let Ok(s) = Spec::resolve(Some(&name), &spec, &ctx.cfg.root) else { continue };
            if !s.is_registry() || to.is_some_and(|t| !g.locs[t].contains("node_modules/")) {
                continue;
            }
            let ctx = ctx.clone();
            let cur = to.map(|t| (g.version(t).to_string(), g.locs[t].to_string()));
            let by = g.name(i).to_string();
            let dev = l.packages[*loc].manifest.dev_dependencies.contains_key(&name);
            set.spawn(async move {
                let real = s.target(&name).0.to_string();
                let p = ctx.client.packument(&real).await?;
                let o = PickOptions { platform: Some(ctx.platform().await), ..Default::default() };
                let wanted = p.pick(s.target(&name).1, &o).ok().and_then(|m| m.version.clone());
                let latest = p.latest().map(String::from);
                anyhow::Ok((name, cur, wanted, latest, by, dev))
            });
        }
    }
    while let Some(r) = set.join_next().await {
        rows.push(r??);
    }
    rows.retain(|r| {
        let c = r.1.as_ref().map(|c| &c.0);
        c != r.2.as_ref() || c != r.3.as_ref()
    });
    rows.sort_by(|a, b| locale_cmp(&a.0, &b.0).then_with(|| a.4.cmp(&b.4)));
    rows.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1 && a.4 == b.4);
    let dash = |s: &Option<String>| s.clone().unwrap_or_else(|| "-".into());
    let mut table = vec![["Package", "Current", "Wanted", "Latest", "Location", "Depended by"].map(String::from)];
    let mut out: BTreeMap<String, Value> = BTreeMap::new();
    for (n, cur, w, la, by, dev) in &rows {
        let (c, loc) = cur.clone().unwrap_or(("MISSING".into(), "-".into()));
        table.push([n.clone(), c.clone(), dash(w), dash(la), loc.clone(), by.clone()]);
        out.insert(n.clone(), json!({"current": cur.as_ref().map(|c| &c.0), "wanted": w, "latest": la, "dependent": by, "location": loc, "type": if *dev { "devDependencies" } else { "dependencies" }}));
    }
    if table.len() > 1 {
        print_table(ctx, &table);
    }
    Ok(json!(out))
}

fn print_table<const N: usize>(ctx: &Ctx, t: &[[String; N]]) {
    let w: Vec<usize> = (0..N).map(|c| t.iter().map(|r| r[c].chars().count()).max().unwrap_or(0)).collect();
    for r in t {
        let l: Vec<String> = r.iter().enumerate().map(|(c, s)| format!("{s:<width$}", width = w[c])).collect();
        ctx.say(l.join("  ").trim_end());
    }
}

pub(crate) async fn fetch_audit(ctx: &Ctx, l: &Lockfile, omit: &[String]) -> Result<AuditReport> {
    let body = bulk_request(l, omit);
    if body.as_object().is_some_and(|o| o.is_empty()) {
        return Ok(AuditReport::new(l, omit, &json!({})));
    }
    let r = ctx.client.api(crate::registry::Method::POST, &ctx.cfg.registry(), "-/npm/v1/security/advisories/bulk", Some(&body)).await?;
    Ok(AuditReport::new(l, omit, &r))
}

pub async fn audit(ctx: &Arc<Ctx>, fix: bool) -> Result<(Value, bool)> {
    let omit = ctx.cfg.omit();
    if !Lockfile::path(&ctx.cfg.root).exists() {
        fail!("ENOLOCK", "This command requires an existing lockfile. Try creating one first with: hoistpm install --package-lock-only");
    }
    let l = project_lock(ctx)?;
    let mut r = fetch_audit(ctx, &l, &omit).await?;
    if fix && !r.vulnerabilities.is_empty() {
        let before = r.vulnerabilities.len();
        install(ctx, InstallArgs { avoid: r.avoid(), quiet: true, ..Default::default() }).await?;
        let l = project_lock(ctx)?;
        r = fetch_audit(ctx, &l, &omit).await?;
        if ctx.cfg.flag("force") && !r.vulnerabilities.is_empty() {
            // Leave the declared ranges, but only for direct dependencies.
            let m = Manifest::read(&ctx.cfg.root)?;
            let avoid = r.avoid();
            let mut add = vec![];
            for n in r.vulnerabilities.keys().filter(|n| m.dependencies.contains_key(*n) || m.dev_dependencies.contains_key(*n)) {
                let p = ctx.client.packument(n).await?;
                let o = PickOptions { platform: Some(ctx.platform().await), avoid: avoid.iter().filter(|a| a.0 == *n).map(|a| &a.1).collect(), ..Default::default() };
                let v = p.pick(&SpecKind::Range(Range::any()), &o)?.version.clone().unwrap_or_default();
                ctx.warn(format!("audit: updating {n} to {v}, which is outside your stated dependency range"));
                add.push(format!("{n}@{v}"));
            }
            if !add.is_empty() {
                install(ctx, InstallArgs { add, quiet: true, ..Default::default() }).await?;
                r = fetch_audit(ctx, &project_lock(ctx)?, &omit).await?;
            }
        }
        ctx.say(format!("fixed {} of {before} vulnerable packages\n", before.saturating_sub(r.vulnerabilities.len())));
    }
    let l = project_lock(ctx)?;
    let g = Graph::new(&l);
    if !r.vulnerabilities.is_empty() {
        ctx.say("# hoistpm audit report\n");
    }
    for v in r.vulnerabilities.values() {
        ctx.say(format!("{}  {}\nSeverity: {}", v.name, v.versions.join(", "), v.severity.as_str()));
        v.advisories.iter().for_each(|a| ctx.say(format!("  {} - {} ({})", a.title, a.url, a.vulnerable_versions)));
        for loc in &v.locations {
            if let Some(i) = g.locs.iter().position(|x| x == loc) {
                let p: Vec<String> = g.path_to(i).iter().skip(1).map(|i| g.id(*i)).collect();
                ctx.say(format!("  {loc}\n    via {}", p.join(" > ")));
            }
        }
        ctx.say("");
    }
    ctx.say(r.summary());
    if !fix && !r.vulnerabilities.is_empty() {
        ctx.say("\nTo address issues that do not require breaking changes, run:\n  hoistpm audit fix");
    }
    let ok = !r.fails(ctx.cfg.get("audit-level"));
    Ok((r.to_json(), ok))
}

/// License of a package: from the lockfile, the installed copy or the store.
fn license_of(ctx: &Ctx, l: &Lockfile, loc: &str) -> Option<String> {
    let e = &l.packages[loc];
    e.manifest
        .license
        .clone()
        .or_else(|| Manifest::read(&ctx.cfg.root.join(loc)).ok().filter(|m| m.version.as_deref() == Some(e.version())).and_then(|m| m.license))
        .or_else(|| ctx.cache.info(&crate::integrity::Integrity::parse(e.integrity.as_deref()?)?).and_then(|i| i.license))
}

pub fn licenses(ctx: &Ctx) -> Result<(Value, bool)> {
    let l = project_lock(ctx)?;
    let omit = ctx.cfg.omit();
    let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut bad = vec![];
    for (loc, e) in l.packages.iter().filter(|(k, e)| k.contains("node_modules/") && !e.link && !e.omitted(&omit)) {
        let li = license_of(ctx, &l, loc);
        let id = format!("{}@{}", e.package_name(loc), e.version());
        if let Some(why) = ctx.policy.check_license(e.package_name(loc), li.as_deref()) {
            bad.push(format!("{id}: {why}"));
        }
        let v = by.entry(li.unwrap_or_else(|| "UNKNOWN".into())).or_default();
        if !v.contains(&id) {
            v.push(id);
        }
    }
    let mut o: Vec<_> = by.iter().collect();
    o.sort_by_key(|(k, v)| (std::cmp::Reverse(v.len()), (*k).clone()));
    for (k, v) in &o {
        ctx.say(format!("{k} ({})", v.len()));
        if ctx.cfg.flag("long") || ctx.cfg.flag("all") {
            v.iter().for_each(|p| ctx.say(format!("  {p}")));
        }
    }
    bad.iter().for_each(|b| eprintln!("hoistpm error {b}"));
    let ok = bad.is_empty();
    Ok((json!({"licenses": by, "violations": bad}), ok))
}

pub fn sbom(ctx: &Ctx) -> Result<Value> {
    let l = project_lock(ctx)?;
    let g = Graph::new(&l);
    let omit = ctx.cfg.omit();
    let mut comps: BTreeMap<String, Component> = BTreeMap::new();
    let make = |i: usize| {
        let e = &l.packages[g.locs[i]];
        let mut d: Vec<String> = g.out[i].iter().map(|x| &g.edges[*x]).filter(|x| !l.packages[g.locs[x.to]].omitted(&omit)).map(|x| g.id(x.to)).collect();
        d.sort();
        d.dedup();
        Component {
            name: g.name(i).into(),
            version: if g.version(i).is_empty() { "0.0.0".into() } else { g.version(i).into() },
            license: license_of(ctx, &l, g.locs[i]),
            resolved: e.resolved.clone().filter(|r| r.starts_with("http") || r.starts_with("git")),
            integrity: e.integrity.clone(),
            dev: e.dev,
            optional: e.optional,
            depends_on: d,
        }
    };
    let root = make(g.root().context("no project here")?);
    for i in (0..g.locs.len()).filter(|i| !g.locs[*i].is_empty() && !l.packages[g.locs[*i]].omitted(&omit)) {
        // The same version nested twice is one component.
        let c = make(i);
        comps.entry(c.id()).and_modify(|o| {
            o.depends_on.extend(c.depends_on.iter().cloned());
            o.depends_on.sort();
            o.depends_on.dedup();
        }).or_insert(c);
    }
    let all: Vec<Component> = comps.into_values().collect();
    let v = match ctx.cfg.get("sbom-format").or(ctx.cfg.get("format")).unwrap_or("cyclonedx") {
        "cyclonedx" => cyclonedx(&l, &root, &all, &iso_now()),
        "spdx" => spdx(&l, &root, &all, &iso_now()),
        f => fail!("EUSAGE", "unknown SBOM format {f:?}: use cyclonedx or spdx"),
    };
    ctx.say(serde_json::to_string_pretty(&v)?);
    Ok(v)
}

pub async fn view(ctx: &Arc<Ctx>, args: &[String]) -> Result<Value> {
    let (first, fields) = args.split_first().context("Usage: hoistpm view <package>[@version] [field...]")?;
    let s = Spec::parse(first, &ctx.cfg.cwd)?;
    let name = s.name.clone().context("expected a package name")?;
    let reg = ctx.cfg.registry_for(&name);
    let full = ctx.client.api(crate::registry::Method::GET, &reg, &crate::registry::escape(&name), None).await?;
    let p = crate::registry::Packument::parse(&name, serde_json::to_vec(&full)?.into())?;
    let want = if s.is_any() { SpecKind::Tag(ctx.cfg.get("tag").unwrap_or("latest").into()) } else { s.kind.clone() };
    let m = p.pick(&want, &PickOptions { platform: Some(ctx.platform().await), ..Default::default() })?;
    let v = m.version.clone().unwrap_or_default();
    let mut doc = p.value(&v).unwrap_or(Value::Null);
    for k in ["dist-tags", "time", "maintainers"] {
        if let Some(x) = full.get(k) {
            doc[k] = x.clone();
        }
    }
    doc["versions"] = json!(full.get("versions").and_then(Value::as_object).map(|o| o.keys().collect::<Vec<_>>()));
    if fields.is_empty() {
        let g = |k: &str| doc.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        ctx.say(format!("\n{name}@{v} | {} | deps: {} | versions: {}", m.license.as_deref().unwrap_or("Proprietary"), m.dependencies.len(), p.versions().count()));
        ctx.say(g("description"));
        if !g("homepage").is_empty() {
            ctx.say(g("homepage"));
        }
        if let Some(d) = &m.deprecated {
            ctx.say(format!("\nDEPRECATED - {d}"));
        }
        ctx.say(format!("\ndist\n.tarball: {}\n.shasum: {}\n.integrity: {}", m.dist.tarball.as_deref().unwrap_or(""), m.dist.shasum.as_deref().unwrap_or(""), m.dist.integrity.as_deref().unwrap_or("")));
        if !m.dependencies.is_empty() {
            ctx.say(format!("\ndependencies:\n{}", m.dependencies.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join(", ")));
        }
        let mut tags: Vec<_> = p.dist_tags.iter().collect();
        tags.sort();
        ctx.say("\ndist-tags:");
        tags.iter().take(12).for_each(|(k, v)| ctx.say(format!("{k}: {v}")));
        return Ok(doc);
    }
    let mut out = Map::new();
    for f in fields {
        let mut cur = Some(&doc);
        for part in f.split('.') {
            cur = cur.and_then(|c| c.get(part).or_else(|| part.parse::<usize>().ok().and_then(|i| c.get(i))));
        }
        let x = cur.cloned().unwrap_or(Value::Null);
        let t = match &x {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            x => serde_json::to_string_pretty(x)?,
        };
        ctx.say(if fields.len() == 1 { t } else { format!("{f} = {t}") });
        out.insert(f.clone(), x);
    }
    Ok(if out.len() == 1 { out.into_iter().next().unwrap().1 } else { Value::Object(out) })
}

/// Review or record which packages may run install scripts.
pub fn approve_scripts(ctx: &Ctx, args: &[String]) -> Result<Value> {
    let l = project_lock(ctx)?;
    let mut have: BTreeMap<String, String> = BTreeMap::new();
    for (loc, e) in l.packages.iter().filter(|(_, e)| e.manifest.has_install_script && !e.link) {
        if loc.contains("node_modules/") {
            have.insert(e.package_name(loc).into(), e.version().into());
        }
    }
    let mut imp = Importer::read(&ctx.cfg.root, "")?;
    let listed: Vec<String> = imp.value.pointer("/hoistpm/allowScripts").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
    let all = ctx.cfg.flag("all");
    if args.is_empty() && !all {
        for (n, v) in &have {
            let ok = ctx.policy.scripts_allowed(n, v);
            ctx.say(format!("{} {n}@{v}", if ok { "allowed" } else { "blocked" }));
            for k in ["preinstall", "install", "postinstall"] {
                let m = Manifest::read(&ctx.cfg.root.join("node_modules").join(n)).unwrap_or_default();
                if let Some(s) = m.scripts.get(k) {
                    ctx.say(format!("    {k}: {s}"));
                }
            }
        }
        if have.is_empty() {
            ctx.say("No installed package has install scripts.");
        }
        return Ok(json!({"packages": have, "allowScripts": listed}));
    }
    let mut new: Vec<String> = listed;
    let add: Vec<String> = if all { have.keys().cloned().collect() } else { args.to_vec() };
    for a in add {
        let s = Spec::parse(&a, &ctx.cfg.cwd)?;
        if !s.name.as_ref().is_some_and(|n| have.contains_key(n)) {
            ctx.warn(format!("{a} is not installed, or has no install scripts"));
        }
        if !new.contains(&a) {
            new.push(a);
        }
    }
    new.sort();
    if !imp.value.get("hoistpm").is_some_and(Value::is_object) {
        imp.value["hoistpm"] = json!({});
    }
    imp.value["hoistpm"]["allowScripts"] = json!(new);
    imp.save()?;
    ctx.say(format!("Approved install scripts: {}\nRun `hoistpm rebuild` to run them now.", new.join(", ")));
    Ok(json!({ "allowScripts": new }))
}

pub fn fund(ctx: &Ctx) -> Result<Value> {
    let l = project_lock(ctx)?;
    let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (loc, e) in l.packages.iter().filter(|(k, _)| k.contains("node_modules/")) {
        let f = &e.manifest.funding;
        let list = f.as_array().cloned().unwrap_or_else(|| vec![f.clone()]);
        for u in list.iter().filter_map(|x| x.as_str().or_else(|| x.get("url")?.as_str())) {
            by.entry(u.into()).or_default().push(format!("{}@{}", e.package_name(loc), e.version()));
        }
    }
    by.iter().for_each(|(u, p)| ctx.say(format!("{u}\n  {}", p.join(", "))));
    Ok(json!(by))
}

pub fn workspaces(ctx: &Ctx) -> Result<Value> {
    let m = Manifest::read(&ctx.cfg.root)?;
    let ws = crate::workspace::discover(&ctx.cfg.root, &m.workspaces)?;
    let names: HashSet<&String> = ws.keys().collect();
    let mut out = vec![];
    for w in ws.values() {
        let m = &w.manifest;
        let deps: Vec<&String> = m.dependencies.keys().chain(m.dev_dependencies.keys()).chain(m.optional_dependencies.keys()).filter(|k| names.contains(k)).collect();
        let d = if deps.is_empty() { String::new() } else { format!("  (uses {})", deps.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")) };
        ctx.say(format!("{}@{}  {}{d}", w.name, m.version.as_deref().unwrap_or("0.0.0"), w.location));
        out.push(json!({"name": w.name, "version": m.version, "location": w.location, "workspaceDependencies": deps}));
    }
    if out.is_empty() {
        ctx.say("This project has no workspaces.");
    }
    Ok(json!(out))
}

pub fn cache(ctx: &Ctx, args: &[String]) -> Result<Value> {
    let c = &ctx.cache;
    let mb = |b: u64| format!("{:.1} MB", b as f64 / 1e6);
    match args.first().map(String::as_str) {
        Some("clean" | "clear" | "rm") => {
            c.clean()?;
            ctx.say(format!("cleaned {}", c.root().display()));
            Ok(json!({"cleaned": c.root()}))
        }
        Some("verify") => {
            let r = c.verify();
            ctx.say(format!("Cache verified ({})\nPackages: {} ({})", c.root().display(), r.packages, mb(r.bytes)));
            r.removed.iter().for_each(|x| ctx.say(format!("Removed corrupt: {x}")));
            Ok(json!(r))
        }
        Some("ls" | "list") => {
            let l = c.list();
            for s in &l {
                ctx.say(format!("{}@{}  {}", s.name.as_deref().unwrap_or("?"), s.version.as_deref().unwrap_or("?"), mb(s.size)));
            }
            Ok(json!(l.iter().map(|s| json!({"name": s.name, "version": s.version, "size": s.size, "integrity": s.integrity})).collect::<Vec<_>>()))
        }
        Some("dir") => {
            ctx.say(c.root().display());
            Ok(json!(c.root()))
        }
        _ => fail!("EUSAGE", "Usage: hoistpm cache <clean|verify|ls|dir>"),
    }
}

/// Evaluate the policies against the lockfile without installing.
pub fn policy(ctx: &Ctx) -> Result<(Value, bool)> {
    let l = project_lock(ctx)?;
    let mut v = ctx.policy.check(&l);
    if ctx.policy.needs_licenses() {
        for (loc, e) in l.packages.iter().filter(|(k, e)| k.contains("node_modules/") && !e.link) {
            // Packages for other platforms have no local copy to inspect.
            if !ctx.cfg.root.join(loc).exists() && e.optional {
                continue;
            }
            if let Some(message) = ctx.policy.check_license(e.package_name(loc), license_of(ctx, &l, loc).as_deref()) {
                v.push(crate::security::Violation { rule: "license", package: format!("{}@{}", e.package_name(loc), e.version()), location: loc.clone(), message });
            }
        }
    }
    v.iter().for_each(|x| ctx.say(format!("{}: {} ({}) {}", x.rule, x.package, x.location, x.message)));
    if v.is_empty() {
        ctx.say("All packages comply with the policy.");
    }
    let ok = v.is_empty();
    Ok((json!({"violations": v, "policy": *ctx.policy}), ok))
}
