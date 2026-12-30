//! `hoistpm exec` (and `hoistx`).

use crate::commands::{install, Ctx, InstallArgs};
use anyhow::{Context, Result};
use crate::config::Config;
use crate::lifecycle::Script;
use crate::manifest::{fail, fsutil, Manifest, Spec, SpecKind};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub async fn exec(ctx: &Arc<Ctx>, args: &[String]) -> Result<i32> {
    let cfg = &ctx.cfg;
    let call = cfg.get("call").map(String::from);
    let mut packages = cfg.list("package");
    if args.is_empty() && call.is_none() {
        fail!("EUSAGE", "Usage: hoistpm exec [--package=<pkg>] [--] <command> [args...]");
    }
    let first = args.first().cloned().unwrap_or_default();
    let local = |cmd: &str| cfg.cwd.ancestors().map(|d| d.join("node_modules/.bin").join(cmd)).find(|p| p.exists());
    let mut bins: Option<PathBuf> = None;
    let mut cmd = first.clone();
    if packages.is_empty() && call.is_none() {
        // A command that is installed in the project needs nothing else.
        if !first.contains(['@', '/']) && local(&first).is_some() {
            return run(ctx, None, &cmd, &args[1..]).await;
        }
        packages.push(first.clone());
        cmd.clear();
    }
    if !packages.is_empty() {
        let mut specs = vec![];
        for p in &packages {
            specs.push(Spec::parse(p, &cfg.cwd)?);
        }
        // The project may already provide what is asked for.
        if let [s] = &specs[..] {
            if let Some(name) = s.name.as_deref().filter(|_| s.is_registry()) {
                let dir = cfg.root.join("node_modules").join(name);
                if let Ok(m) = Manifest::read(&dir) {
                    let ok = match &s.kind {
                        SpecKind::Range(r) => s.is_any() || m.parsed.as_ref().is_some_and(|v| r.satisfies(v)),
                        SpecKind::Version(v) => m.parsed.as_ref() == Some(v),
                        _ => false,
                    };
                    if ok {
                        if cmd.is_empty() && call.is_none() {
                            cmd = pick_bin(&m, name)?;
                        }
                        return finish(ctx, None, call, &cmd, args, packages == [first]).await;
                    }
                }
            }
        }
        let (dir, main) = provide(ctx, &specs).await?;
        if cmd.is_empty() && call.is_none() {
            let m = Manifest::read(&dir.join("node_modules").join(&main))?;
            cmd = pick_bin(&m, &main)?;
        }
        bins = Some(dir.join("node_modules/.bin"));
    }
    finish(ctx, bins, call, &cmd, args, true).await
}

async fn finish(ctx: &Arc<Ctx>, bins: Option<PathBuf>, call: Option<String>, cmd: &str, args: &[String], consumed: bool) -> Result<i32> {
    match call {
        Some(c) => shell(ctx, bins, &c).await,
        None => run(ctx, bins, cmd, if consumed || !args.is_empty() { &args[1..] } else { args }).await,
    }
}

/// The command to run when only a package was named.
fn pick_bin(m: &Manifest, name: &str) -> Result<String> {
    let base = name.rsplit('/').next().unwrap();
    let mut targets: Vec<&String> = m.bin.values().collect();
    targets.dedup();
    if m.bin.contains_key(base) {
        return Ok(base.into());
    }
    match (m.bin.keys().next(), targets.len()) {
        (Some(k), 1) => Ok(k.clone()),
        _ => fail!("ENOEXEC", "could not determine executable to run for {name}"),
    }
}

/// Install packages into a cached directory, reusing it when unchanged.
async fn provide(ctx: &Arc<Ctx>, specs: &[Spec]) -> Result<(PathBuf, String)> {
    let source = crate::commands::source::Source::new(ctx.clone(), vec![]);
    let (mut deps, mut ids, mut main) = (serde_json::Map::new(), vec![], String::new());
    for s in specs {
        let (name, raw, id) = match &s.kind {
            SpecKind::Directory(d) => {
                let m = Manifest::read(d)?;
                let n = m.name.clone().context("package has no name")?;
                (n, format!("file:{}", d.display()), d.display().to_string())
            }
            _ => {
                let r = source.lookup(s.name.as_deref().unwrap_or(""), s).await?;
                let n = s.name.clone().or(r.manifest.name.clone()).context("package has no name")?;
                let v = r.manifest.version.clone().unwrap_or_default();
                let raw = match &s.kind {
                    SpecKind::Alias(a) => format!("npm:{}@{v}", a.name.as_deref().unwrap_or(&n)),
                    k if s.is_registry() && !matches!(k, SpecKind::Alias(_)) => v.clone(),
                    SpecKind::File(p) => format!("file:{}", p.display()),
                    _ => r.resolved.clone().unwrap_or_default(),
                };
                (n.clone(), raw, format!("{n}@{v} {}", r.integrity.unwrap_or_default()))
            }
        };
        if main.is_empty() {
            main.clone_from(&name);
        }
        deps.insert(name, json!(raw));
        ids.push(id);
    }
    let dir = ctx.cache.root().join("exec").join(&crate::integrity::sha256_hex(ids.join("\n").as_bytes())[..16]);
    if dir.join(crate::lockfile::HIDDEN).exists() {
        return Ok((dir, main));
    }
    if ctx.cfg.get("yes") == Some("false") {
        fail!("ECANCELED", "missing packages and --no-yes is set: {:?}", deps.keys().collect::<Vec<_>>());
    }
    if ctx.interactive() && !ctx.cfg.flag("yes") {
        let list: Vec<String> = deps.iter().map(|(k, v)| format!("{k}@{}", v.as_str().unwrap_or(""))).collect();
        eprint!("Need to install the following packages:\n  {}\nOk to proceed? (y) ", list.join("\n  "));
        std::io::stderr().flush()?;
        let mut s = String::new();
        std::io::stdin().read_line(&mut s)?;
        if !matches!(s.trim().to_lowercase().as_str(), "" | "y" | "yes") {
            fail!("ECANCELED", "canceled");
        }
    }
    std::fs::create_dir_all(&dir)?;
    let pkg = json!({"private": true, "dependencies": deps});
    fsutil::write_atomic(&dir.join("package.json"), serde_json::to_vec_pretty(&pkg)?.as_slice())?;
    let ctx2 = Ctx::new(sub_config(&ctx.cfg, &dir), "exec").await?;
    Box::pin(install(&ctx2, InstallArgs { quiet: true, ..Default::default() })).await?;
    Ok((dir, main))
}

/// The user's registries and credentials, applied to another directory.
fn sub_config(cfg: &Config, dir: &Path) -> Config {
    let skip = ["workspace", "workspaces", "global", "json", "package", "call", "omit", "only", "dry-run", "package-lock-only", "prefix", "save-dev", "policy"];
    let mut m: BTreeMap<String, String> =
        cfg.entries().into_iter().filter(|(_, k, _)| !skip.contains(k)).map(|(_, k, v)| (k.into(), v.into())).collect();
    let policies: Vec<String> = cfg
        .policies()
        .into_iter()
        .map(|p| if p.contains("://") { p } else { cfg.root.join(p).display().to_string() })
        .chain(Some(cfg.root.join("hoistpm-policy.json")).filter(|p| p.exists()).map(|p| p.display().to_string()))
        .collect();
    if !policies.is_empty() {
        m.insert("policy".into(), policies.join("\n"));
    }
    m.insert("audit".into(), "false".into());
    m.insert("hoistpm-cache".into(), cfg.cache_dir().display().to_string());
    Config::from_map(dir, m)
}

async fn run(ctx: &Arc<Ctx>, bins: Option<PathBuf>, cmd: &str, args: &[String]) -> Result<i32> {
    let line: Vec<String> = std::iter::once(cmd).chain(args.iter().map(String::as_str)).map(crate::lifecycle::quote).collect();
    shell(ctx, bins, &line.join(" ")).await
}

async fn shell(ctx: &Arc<Ctx>, bins: Option<PathBuf>, line: &str) -> Result<i32> {
    let r = ctx.runner().await;
    let dir = &ctx.cfg.cwd;
    let pkg = Manifest::read_value(&ctx.cfg.root).unwrap_or(Value::Null);
    if let Some(b) = bins {
        let mut p = vec![b];
        p.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        // Single-threaded with respect to the environment at this point.
        std::env::set_var("PATH", std::env::join_paths(p)?);
    }
    let s = Script { event: "npx", command: line, args: &[], dir, package: &pkg, inherit: true };
    Ok(r.run(&s)?.code)
}
