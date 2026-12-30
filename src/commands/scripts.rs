//! Lifecycle scripts of dependencies and the project, and `run`.

use crate::commands::project::{target_locations, Importers};
use crate::commands::Ctx;
use anyhow::Result;
use crate::lifecycle::{Runner, Script};
use crate::lockfile::Lockfile;
use crate::manifest::{collation_key, fail, fsutil, Manifest};
use crate::workspace::discover;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct ScriptResult {
    /// Optional packages that could not be built and were removed.
    pub failed: Vec<String>,
    /// Packages whose scripts are not approved.
    pub blocked: Vec<String>,
}

struct Job {
    loc: String,
    id: String,
    dir: PathBuf,
    pkg: Value,
}

pub async fn run_dependency_scripts(ctx: &Arc<Ctx>, root: &Path, l: &Lockfile, locs: &[String], groups: &HashMap<String, Vec<String>>) -> Result<ScriptResult> {
    let mut out = ScriptResult::default();
    let mut jobs = vec![];
    for loc in locs {
        let e = &l.packages[loc];
        let registry = e.resolved.as_deref().is_some_and(|r| r.starts_with("http"));
        if e.link || (registry && !e.manifest.has_install_script) {
            continue;
        }
        let dir = root.join(loc);
        let Ok(mut pkg) = Manifest::read_value(&dir) else { continue };
        let script = |p: &Value, k: &str| p.pointer(&format!("/scripts/{k}")).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
        // npm builds native addons that do not say how.
        if !script(&pkg, "install") && !script(&pkg, "preinstall") && dir.join("binding.gyp").exists() && pkg.get("gypfile") != Some(&json!(false)) {
            if !pkg.get("scripts").is_some_and(Value::is_object) {
                pkg["scripts"] = json!({});
            }
            pkg["scripts"]["install"] = json!("node-gyp rebuild");
        }
        if !["preinstall", "install", "postinstall"].iter().any(|k| script(&pkg, k)) {
            continue;
        }
        let id = format!("{}@{}", e.package_name(loc), e.version());
        if !ctx.policy.scripts_allowed(e.package_name(loc), e.version()) {
            if !out.blocked.contains(&id) {
                out.blocked.push(id);
            }
            continue;
        }
        jobs.push(Job { loc: loc.clone(), id, dir, pkg });
    }
    if jobs.is_empty() {
        return Ok(out);
    }
    jobs.sort_by_key(|j| (j.loc.matches("node_modules/").count(), collation_key(&j.loc)));
    let runner = ctx.runner().await;
    let foreground = ctx.cfg.flag("foreground-scripts");
    let groups = groups.clone();
    let root = root.to_path_buf();
    let failed = tokio::task::spawn_blocking(move || run_jobs(&runner, &jobs, &groups, &root, foreground)).await??;
    out.failed = failed;
    Ok(out)
}

/// Each phase finishes everywhere before the next begins, so that an install
/// script can rely on what its dependencies' earlier phases produced.
fn run_jobs(runner: &Runner, jobs: &[Job], groups: &HashMap<String, Vec<String>>, root: &Path, foreground: bool) -> Result<Vec<String>> {
    let gone: Mutex<HashSet<String>> = Default::default();
    let fatal: Mutex<Option<anyhow::Error>> = Default::default();
    let threads = if foreground { 1 } else { std::thread::available_parallelism().map_or(4, |n| n.get()).min(8) };
    for event in ["preinstall", "install", "postinstall"] {
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads.min(jobs.len()) {
                s.spawn(|| {
                    while let Some(j) = jobs.get(next.fetch_add(1, Relaxed)) {
                        if fatal.lock().unwrap().is_some() {
                            return;
                        }
                        let Some(cmd) = j.pkg.pointer(&format!("/scripts/{event}")).and_then(Value::as_str).filter(|c| !c.is_empty()) else { continue };
                        if gone.lock().unwrap().contains(&j.loc) {
                            continue;
                        }
                        let script = Script { event, command: cmd, args: &[], dir: &j.dir, package: &j.pkg, inherit: foreground };
                        if let Err(e) = runner.check(&script, &j.id) {
                            match groups.get(&j.loc) {
                                Some(g) => {
                                    tracing::warn!("optional dependency failed: {e:#}");
                                    gone.lock().unwrap().extend(g.iter().cloned());
                                }
                                None => {
                                    fatal.lock().unwrap().get_or_insert(e);
                                }
                            }
                        }
                    }
                });
            }
        });
        if let Some(e) = fatal.lock().unwrap().take() {
            return Err(e);
        }
    }
    let mut v: Vec<String> = gone.into_inner().unwrap().into_iter().collect();
    v.sort();
    for l in &v {
        fsutil::remove(&root.join(l))?;
    }
    Ok(v)
}

/// The project's own install scripts, workspaces first.
pub async fn run_project_scripts(ctx: &Arc<Ctx>, imp: &Importers) -> Result<()> {
    let ws = ["preinstall", "install", "postinstall", "prepare"];
    let root = ["preinstall", "install", "postinstall", "prepublish", "preprepare", "prepare", "postprepare"];
    let mut runner = None;
    for i in imp.list[1..].iter().chain(&imp.list[..1]) {
        for ev in if i.location.is_empty() { &root[..] } else { &ws[..] } {
            let Some(c) = i.value.pointer(&format!("/scripts/{ev}")).and_then(Value::as_str).filter(|c| !c.is_empty()) else { continue };
            if runner.is_none() {
                runner = Some(ctx.runner().await);
            }
            let id = i.manifest().id();
            ctx.say(format!("\n> {id} {ev}\n> {c}\n"));
            let s = Script { event: ev, command: c, args: &[], dir: &i.path, package: &i.value, inherit: !ctx.json };
            runner.as_ref().unwrap().check(&s, &id)?;
        }
    }
    Ok(())
}

/// `rebuild`: run install scripts again for installed packages.
pub async fn rebuild(ctx: &Arc<Ctx>, names: &[String]) -> Result<Value> {
    let root = &ctx.cfg.root;
    let l = crate::commands::query::installed(ctx)?;
    let locs: Vec<String> = l
        .packages
        .iter()
        .filter(|(k, e)| k.contains("node_modules/") && (names.is_empty() || names.iter().any(|n| n == e.package_name(k))))
        .map(|(k, _)| k.clone())
        .collect();
    crate::installer::link_bins(root, &l, &|_| false)?;
    let r = if ctx.cfg.flag("ignore-scripts") { Default::default() } else { run_dependency_scripts(ctx, root, &l, &locs, &Default::default()).await? };
    for b in &r.blocked {
        ctx.warn(format!("{b}: install scripts are not approved"));
    }
    ctx.say("rebuilt dependencies successfully");
    Ok(json!({"rebuilt": locs, "scriptsBlocked": r.blocked}))
}

/// `run <script> [args]`, returning the exit code.
pub fn run_script(ctx: &Ctx, runner: &dyn Fn() -> Runner, name: Option<&str>, args: &[String]) -> Result<(i32, Value)> {
    let root = &ctx.cfg.root;
    let value = Manifest::read_value(root)?;
    let m = Manifest::from_value(&value);
    let many = ctx.cfg.flag("workspaces") || !ctx.cfg.list("workspace").is_empty() || ctx.cfg.cwd != *root;
    let ws = if many { discover(root, &m.workspaces)? } else { Default::default() };
    let mut dirs: Vec<PathBuf> = target_locations(ctx, root, &ws)?.iter().map(|l| if l.is_empty() { root.clone() } else { root.join(l) }).collect();
    if dirs.is_empty() {
        dirs.push(root.clone());
    }
    let several = dirs.len() > 1;
    let mut code = 0;
    let mut found = false;
    let mut listing = serde_json::Map::new();
    let runner = name.map(|_| runner());
    for dir in &dirs {
        let pkg = Manifest::read_value(dir)?;
        let id = Manifest::from_value(&pkg).id();
        let get = |k: &str| pkg.pointer("/scripts").and_then(|s| s.get(k)).and_then(Value::as_str).map(String::from);
        let Some(name) = name else {
            let s = pkg.get("scripts").and_then(Value::as_object).cloned().unwrap_or_default();
            if !s.is_empty() {
                ctx.say(format!("Scripts available in {id} via `hoistpm run`:"));
                s.iter().for_each(|(k, v)| ctx.say(format!("  {k}\n    {}", v.as_str().unwrap_or(""))));
            }
            listing.insert(id, Value::Object(s));
            continue;
        };
        let main = get(name).or_else(|| match name {
            "start" if dir.join("server.js").exists() => Some("node server.js".into()),
            "restart" => Some("hoistpm stop --if-present && hoistpm start".into()),
            "env" => Some(if cfg!(windows) { "SET".into() } else { "env".into() }),
            _ => None,
        });
        let Some(main) = main else {
            if ctx.cfg.flag("if-present") || several {
                continue;
            }
            let near = suggest(name, pkg.get("scripts"));
            fail!("ENOSCRIPT", "Missing script: \"{name}\"{near}\n\nTo see a list of scripts, run:\n  hoistpm run");
        };
        found = true;
        let hooks = !ctx.cfg.flag("ignore-scripts");
        let (pre, post) = (get(&format!("pre{name}")).filter(|_| hooks), get(&format!("post{name}")).filter(|_| hooks));
        let steps = [(format!("pre{name}"), pre, &[][..]), (name.to_string(), Some(main), args), (format!("post{name}"), post, &[][..])];
        for (event, cmd, args) in steps {
            let Some(cmd) = cmd else { continue };
            if !ctx.cfg.flag("silent") {
                let shown: String = args.iter().map(|a| format!(" {}", crate::lifecycle::quote(a))).collect();
                ctx.say(format!("\n> {id} {event}\n> {cmd}{shown}\n"));
            }
            let o = runner.as_ref().unwrap().run(&Script { event: &event, command: &cmd, args, dir, package: &pkg, inherit: true })?;
            if o.code != 0 {
                if !several {
                    return Ok((o.code, Value::Null));
                }
                eprintln!("hoistpm error {id}: {event} failed with exit code {}", o.code);
                code = o.code;
                break;
            }
        }
    }
    if let Some(name) = name.filter(|_| !found && !ctx.cfg.flag("if-present")) {
        fail!("ENOSCRIPT", "Missing script: \"{name}\" in every selected workspace");
    }
    Ok((code, Value::Object(listing)))
}

fn suggest(name: &str, scripts: Option<&Value>) -> String {
    let dist = |a: &str, b: &str| {
        let b: Vec<char> = b.chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, c) in a.chars().enumerate() {
            let mut prev = row[0];
            row[0] = i + 1;
            for j in 0..b.len() {
                let cur = row[j + 1];
                row[j + 1] = (prev + (c != b[j]) as usize).min(cur + 1).min(row[j] + 1);
                prev = cur;
            }
        }
        row[b.len()]
    };
    let keys = scripts.and_then(Value::as_object).into_iter().flat_map(|m| m.keys());
    let best = keys.map(|k| (dist(name, k), k)).filter(|(d, k)| *d <= k.len().div_ceil(3).max(1)).min();
    best.map(|(_, k)| format!("\n\nDid you mean this?\n  hoistpm run {k}")).unwrap_or_default()
}
