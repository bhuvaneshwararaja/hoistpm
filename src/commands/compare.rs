//! `hoistpm compare` and `hoistpm bench`: this project with other package managers.

use crate::commands::check::read_sources;
use crate::commands::Ctx;
use crate::manifest::{fail, Manifest};
use crate::tools::{copy_project, reset, Cost, Layout, Tool, TOOLS};
use crate::workspace::Workspaces;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn project(ctx: &Ctx) -> Result<(Workspaces, Vec<String>)> {
    let ws = crate::workspace::discover(&ctx.cfg.root, &Manifest::read(&ctx.cfg.root)?.workspaces)?;
    let importers = std::iter::once(String::new()).chain(ws.values().map(|w| w.location.clone())).collect();
    Ok((ws, importers))
}

fn list(ctx: &Ctx, title: &str, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let max = if ctx.cfg.flag("all") { usize::MAX } else { 10 };
    ctx.say(format!("  {title} ({})", lines.len()));
    lines.iter().take(max).for_each(|l| ctx.say(format!("    {l}")));
    if lines.len() > max {
        ctx.say(format!("    and {} more; --all shows them", lines.len() - max));
    }
}

/// What would change if another package manager installed this project.
pub fn compare(ctx: &Ctx, args: &[String]) -> Result<(Value, bool)> {
    if args.is_empty() {
        fail!("EUSAGE", "Usage: hoistpm compare <npm|pnpm|bun|hoistpm>...");
    }
    let tools = Tool::parse(args)?;
    let root = &ctx.cfg.root;
    if !root.join("node_modules").is_dir() {
        fail!("ENOENT", "Nothing to compare with: this project is not installed. Run `hoistpm install` first.");
    }
    let (ws, importers) = project(ctx)?;
    let now = Layout::read(root, &importers)?;
    let sources = read_sources(root, &ws);
    let mut imports: BTreeMap<(&str, &str), String> = BTreeMap::new();
    for (home, files) in &sources {
        for f in files {
            for i in f.imports.iter().flatten().filter(|i| now.provides(home, &i.package)) {
                let file = f.path.strip_prefix(root).unwrap_or(&f.path).display().to_string().replace('\\', "/");
                imports.entry((home, &i.package)).or_insert(format!("{file}:{}", i.line));
            }
        }
    }
    ctx.say(format!("Installed now: {}.", plural(now.packages.len() - now.importers, "package")));
    let (mut out, mut good) = (json!({}), true);
    let trial = |t: Tool| -> Result<(String, tempfile::TempDir, Layout)> {
        let tmp = tempfile::tempdir()?;
        let copy = tmp.path().join("project");
        copy_project(root, &ws, &copy, t)?;
        t.install(&copy, None)?;
        let l = Layout::read(&copy, &importers)?;
        Ok((t.version(), tmp, l))
    };
    if ctx.progress() {
        eprintln!("installing copies with {}", tools.iter().map(|t| t.name()).collect::<Vec<_>>().join(", "));
    }
    let trials: Vec<_> = std::thread::scope(|s| {
        let running: Vec<_> = tools.iter().map(|t| s.spawn(|| trial(*t))).collect();
        running.into_iter().map(|h| h.join().expect("a trial does not panic")).collect()
    });
    for (t, r) in tools.iter().zip(trials) {
        // `_tmp` keeps the copy until its layout has been examined.
        let (version, _tmp, new) = r?;
        let broken: Vec<String> = imports
            .iter()
            .filter(|((home, p), _)| !new.provides(home, p))
            .map(|((_, p), at)| format!("{p}  imported in {at}"))
            .collect();
        let missing: Vec<String> = new.missing().difference(&now.missing()).map(|(p, d)| format!("{d}  needed by {p}")).collect();
        let mut direct = vec![];
        for (i, importer) in importers.iter().enumerate() {
            for (name, a) in &now.packages[i].deps {
                let (a, b) = (a.map(|x| &now.packages[x].version), new.packages[i].deps.get(name).copied().flatten().map(|x| &new.packages[x].version));
                if let (Some(a), Some(b)) = (a, b) {
                    if a != b {
                        direct.push(format!("{name}  {a} -> {b}{}", if i == 0 { String::new() } else { format!("  in {importer}") }));
                    }
                }
            }
        }
        let mixed: Vec<String> = new.mixed().difference(&now.mixed()).map(|(lib, peer, user)| format!("{lib} and {user} get different copies of {peer}")).collect();
        let (a, b) = (now.versions(), new.versions());
        let show = |v: Option<&BTreeSet<&str>>| v.map_or("(none)".into(), |v| v.iter().copied().collect::<Vec<_>>().join(", "));
        let names: BTreeSet<&str> = a.keys().chain(b.keys()).copied().collect();
        let versions: Vec<String> =
            names.into_iter().filter(|n| a.get(n) != b.get(n)).map(|n| format!("{n}  {} -> {}", show(a.get(n)), show(b.get(n)))).collect();

        ctx.say(format!("\n{} {version}: {}", t.name(), plural(new.packages.len() - new.importers, "package")));
        list(ctx, "Imports that would stop working", &broken);
        list(ctx, "Dependencies that would be missing", &missing);
        list(ctx, "Your dependencies with another version", &direct);
        list(ctx, "Packages that would no longer share a peer dependency", &mixed);
        list(ctx, "All packages with other versions", &versions);
        if [&broken, &missing, &direct, &mixed, &versions].iter().all(|l| l.is_empty()) {
            ctx.say("  Your code would get the same packages.");
        }
        good &= broken.is_empty() && missing.is_empty();
        out[t.name()] = json!({
            "version": version, "packages": new.packages.len() - new.importers, "brokenImports": broken, "missing": missing,
            "directVersions": direct, "mixed": mixed, "versions": versions,
        });
    }
    Ok((json!({"packages": now.packages.len() - now.importers, "tools": out}), good))
}

const SCENARIOS: [(&str, &str); 3] =
    [("first", "First install (no cache, no lockfile)"), ("again", "Install again (cache and lockfile)"), ("nothing", "Nothing to do")];

/// Time the package managers on this project.
pub fn bench(ctx: &Ctx, args: &[String]) -> Result<Value> {
    let tools = if args.is_empty() { TOOLS.into_iter().filter(|t| t.program().is_some()).collect() } else { Tool::parse(args)? };
    let runs = ctx.cfg.num("runs", 3).clamp(1, 50) as usize;
    let root = &ctx.cfg.root;
    let (ws, _) = project(ctx)?;
    let tmp = tempfile::tempdir()?;
    let caches = tmp.path().join("caches");
    let dir = |t: Tool| tmp.path().join(t.name());
    for t in &tools {
        copy_project(root, &ws, &dir(*t), *t)?;
        reset(&dir(*t), &ws, true)?;
    }
    ctx.say(format!("Measuring {} on copies of this project, without install scripts.", plural(runs, "run")));
    let mut results: Vec<Vec<Vec<Cost>>> = vec![vec![vec![]; tools.len()]; SCENARIOS.len()];
    // One complete round after the other, so that a slow moment of the network
    // or the machine does not hit only one of the tools.
    for round in 0..runs {
        for (i, t) in tools.iter().enumerate() {
            if ctx.progress() {
                eprintln!("run {} of {runs}: {}", round + 1, t.name());
            }
            let d = dir(*t);
            crate::manifest::fsutil::remove(&caches.join(t.name()))?;
            reset(&d, &ws, true)?;
            results[0][i].push(t.install(&d, Some(&caches))?);
            reset(&d, &ws, false)?;
            results[1][i].push(t.install(&d, Some(&caches))?);
            results[2][i].push(t.install(&d, Some(&caches))?);
        }
    }
    let mut out = json!({"runs": runs, "tools": {}});
    let versions: Vec<String> = tools.iter().map(|t| t.version()).collect();
    for (t, v) in tools.iter().zip(&versions) {
        out["tools"][t.name()] = json!({"version": v});
    }
    for (s, (key, title)) in SCENARIOS.iter().enumerate() {
        ctx.say(format!("\n{title}\n  {:<16}{:>9}{:>17}{:>9}{:>10}", "", "seconds", "fastest-slowest", "CPU s", "memory"));
        for (i, t) in tools.iter().enumerate() {
            let c = &results[s][i];
            let mut wall: Vec<f64> = c.iter().map(|c| c.wall.as_secs_f64()).collect();
            wall.sort_by(f64::total_cmp);
            let median = |mut v: Vec<f64>| {
                v.sort_by(f64::total_cmp);
                (!v.is_empty()).then(|| if v.len() % 2 == 1 { v[v.len() / 2] } else { (v[v.len() / 2 - 1] + v[v.len() / 2]) / 2.0 })
            };
            let mid = median(wall.clone()).unwrap_or(0.0);
            let cpu = median(c.iter().filter_map(|c| c.cpu).map(|d| d.as_secs_f64()).collect());
            let mem = median(c.iter().filter_map(|c| c.memory).map(|m| m as f64 / 1e6).collect());
            let range = format!("{:.2}-{:.2}", wall[0], wall[wall.len() - 1]);
            let or = |v: Option<String>| v.unwrap_or("-".into());
            let name = format!("{} {}", t.name(), versions[i]);
            ctx.say(format!("  {name:<16}{mid:>9.2}{range:>17}{:>9}{:>10}", or(cpu.map(|c| format!("{c:.2}"))), or(mem.map(|m| format!("{m:.0} MB")))));
            out["tools"][t.name()][*key] = json!({"seconds": mid, "min": wall[0], "max": wall[wall.len() - 1], "cpuSeconds": cpu, "memoryMB": mem});
        }
    }
    let sizes: Vec<String> = tools.iter().map(|t| Ok((t, size(&dir(*t), &ws)))).map(|r: Result<_>| r.map(|(t, (files, bytes))| {
        out["tools"][t.name()]["files"] = json!(files);
        out["tools"][t.name()]["bytes"] = json!(bytes);
        format!("  {:<16}{:>9} files{:>10}", t.name(), files, crate::commands::disk::human(bytes))
    })).collect::<Result<_>>()?;
    ctx.say("\nSize of node_modules");
    sizes.iter().for_each(|l| ctx.say(l));
    ctx.say("\nThe first install depends on your connection. Memory is the largest process of each tool.\nWhere hoistpm spends its time: hoistpm install --timing");
    Ok(out)
}

fn size(copy: &Path, ws: &Workspaces) -> (u64, u64) {
    let dirs = std::iter::once(copy.to_path_buf()).chain(ws.values().map(|w| copy.join(&w.location)));
    dirs.map(|d| crate::commands::disk::measure(&d.join("node_modules"))).fold((0, 0), |a, b| (a.0 + b.files, a.1 + b.bytes))
}
