//! `hoistpm predict`: would this lockfile install on other systems?

use crate::commands::query::project_lock;
use crate::commands::{check, Ctx};
use crate::lockfile::{name_of, Lockfile};
use crate::manifest::{fail, CodeError, Manifest, Platform};
use crate::integrity::Integrity;
use crate::semver::Version;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::task::JoinSet;

const TARGETS: [(&str, &str, Option<&str>); 5] = [
    ("linux", "x64", Some("glibc")),
    ("linux", "arm64", Some("glibc")),
    ("linux", "x64", Some("musl")),
    ("darwin", "arm64", None),
    ("win32", "x64", None),
];

fn title(p: &Platform) -> String {
    let libc = p.libc.as_ref().map(|l| format!("-{l}")).unwrap_or_default();
    format!("{}-{}{libc}", p.os, p.cpu)
}

/// `22` and `22.1` stand for the newest release of that line.
fn node_version(s: &str) -> Option<Version> {
    let s = s.trim().trim_start_matches('v');
    let fill = match s.split('.').count() {
        1 => ".999.999",
        2 => ".999",
        _ => "",
    };
    Version::parse(&format!("{s}{fill}"))
}

#[derive(Default)]
struct Findings {
    /// Message to the systems it applies to. `true`: the installation fails.
    by: BTreeMap<(bool, String), BTreeSet<usize>>,
}

impl Findings {
    fn add(&mut self, fails: bool, target: usize, text: String) {
        self.by.entry((fails, text)).or_default().insert(target);
    }
}

/// What a lockfile entry says about an absent optional dependency:
/// `(package, dependency, spec)`.
fn absent(l: &Lockfile) -> Vec<(String, String, String)> {
    let mut out = BTreeSet::new();
    for (loc, e) in l.packages.iter().filter(|(_, e)| !e.link) {
        for (name, spec) in &e.manifest.optional_dependencies {
            if l.resolve(loc, name).is_none() {
                let id = if loc.is_empty() { "the project".into() } else { format!("{}@{}", e.package_name(loc), e.version()) };
                out.insert((id, name.clone(), spec.clone()));
            }
        }
    }
    out.into_iter().collect()
}

pub async fn predict(ctx: &Arc<Ctx>) -> Result<(Value, bool)> {
    let root = &ctx.cfg.root;
    let Some(raw) = Lockfile::load(&Lockfile::path(root))? else {
        fail!("ENOLOCK", "Nothing to predict from: this project has no package-lock.json. Run `hoistpm install` first.");
    };
    let l = project_lock(ctx)?;
    let chosen = ["os", "cpu", "libc"].iter().any(|k| ctx.cfg.get(k).is_some());
    let targets: Vec<Platform> = if chosen {
        let mut p = ctx.platform().await.clone();
        if p.os != "linux" && ctx.cfg.get("libc").is_none() {
            p.libc = None;
        } else if p.libc.is_none() {
            p.libc = Some("glibc".into());
        }
        vec![p]
    } else {
        TARGETS.iter().map(|(o, c, l)| Platform { os: (*o).into(), cpu: (*c).into(), libc: l.map(String::from), node: None }).collect()
    };
    let nodes: Vec<(String, Version)> = match ctx.cfg.get("node-version") {
        Some(list) => {
            let mut v = vec![];
            for s in list.split(',').filter(|s| !s.trim().is_empty()) {
                let Some(n) = node_version(s) else { fail!("EUSAGE", "{s:?} is not a Node.js version") };
                v.push((s.trim().to_string(), n));
            }
            v
        }
        None => ctx.platform().await.node.iter().map(|v| (v.to_string(), v.clone())).collect(),
    };
    let all: BTreeSet<usize> = (0..targets.len()).collect();
    let mut f = Findings::default();

    for p in check::tree(root, &raw, ctx.cfg.flag("legacy-peer-deps"))?.problems() {
        f.by.insert((true, format!("package.json and the lockfile do not match: {p}")), all.clone());
    }
    for (loc, e) in l.packages.iter().filter(|(_, e)| !e.link) {
        let m = &e.manifest;
        let id = if loc.is_empty() { "this project".into() } else { format!("{}@{}", e.package_name(loc), e.version()) };
        if !e.optional {
            for (i, _) in targets.iter().enumerate().filter(|(_, t)| !t.supports(m)) {
                f.add(true, i, format!("{id} does not support this system, and is not optional ({})", limits(m)));
            }
            for (shown, v) in &nodes {
                let p = Platform { node: Some(v.clone()), ..targets[0].clone() };
                if !p.engine_ok(m) {
                    let text = format!("{id} wants Node.js {}, not {shown}", m.engines_node().unwrap_or(""));
                    f.by.insert((ctx.cfg.flag("engine-strict"), text), all.clone());
                }
            }
        }
        // A family of builds, one of which is meant to match every system.
        let builds: Vec<_> = m
            .optional_dependencies
            .keys()
            .filter_map(|d| l.packages.get(l.follow(&l.resolve(loc, d)?)))
            .filter(|d| !d.manifest.os.is_empty() && !d.manifest.cpu.is_empty())
            .collect();
        let systems: BTreeSet<&String> = builds.iter().flat_map(|b| &b.manifest.os).collect();
        let complete = m.optional_dependencies.keys().all(|d| l.resolve(loc, d).is_some());
        if systems.len() > 1 && complete {
            for (i, _) in targets.iter().enumerate().filter(|(_, t)| !builds.iter().any(|b| t.supports(&b.manifest))) {
                f.add(false, i, format!("{id} has no build for this system, and may fail when it is used"));
            }
        }
    }

    // npm sometimes writes lockfiles that only know the system they were made on.
    let mut set = JoinSet::new();
    for (from, name, spec) in absent(&l) {
        let ctx = ctx.clone();
        set.spawn(async move {
            let r = async {
                let s = crate::manifest::Spec::resolve(Some(&name), &spec, &ctx.cfg.root)?;
                let p = ctx.client.packument(s.target(&name).0).await?;
                let m = p.pick(s.target(&name).1, &Default::default())?;
                // The short metadata does not contain `libc`.
                match &m.version {
                    Some(v) if m.libc.is_empty() && m.os.iter().any(|o| o == "linux") => {
                        let libc = ctx.client.version(&p.name, v).await?.libc;
                        Ok(Arc::new(Manifest { libc, ..(*m).clone() }))
                    }
                    _ => Ok(m),
                }
            };
            let m: Result<Arc<Manifest>, CodeError> = r.await;
            (from, name, m)
        });
    }
    let mut unknown = vec![];
    while let Some(r) = set.join_next().await {
        let (from, name, m) = r?;
        match m {
            Ok(m) => {
                for (i, _) in targets.iter().enumerate().filter(|(_, t)| t.supports(&m)) {
                    f.add(true, i, format!("{from} needs {name} here, but the lockfile does not contain it"));
                }
            }
            Err(_) => unknown.push(format!("{name} (optional, for {from})")),
        }
    }
    if ctx.cfg.flag("published") {
        for text in published(ctx, &l).await? {
            f.by.insert((true, text), all.clone());
        }
    }
    unknown.sort();

    let ok = !f.by.keys().any(|k| k.0);
    let count = l.packages.keys().filter(|k| k.contains("node_modules/")).count();
    let node = nodes.iter().map(|n| n.0.as_str()).collect::<Vec<_>>().join(", ");
    ctx.say(format!(
        "Checked {count} locked packages for {}{}.",
        targets.iter().map(title).collect::<Vec<_>>().join(", "),
        if node.is_empty() { String::new() } else { format!(" and Node.js {node}") }
    ));
    // Findings for every system first, then by the systems they apply to.
    let mut groups: Vec<&BTreeSet<usize>> = f.by.values().collect();
    groups.sort_by_key(|on| (on.len() < all.len(), *on));
    groups.dedup();
    for on in groups {
        let name = if on.len() == all.len() && all.len() > 1 { "Every system".into() } else { on.iter().map(|i| title(&targets[*i])).collect::<Vec<_>>().join(", ") };
        ctx.say(format!("\n{name}"));
        for (fails, word) in [(true, "fails"), (false, "warns")] {
            f.by.iter().filter(|(k, o)| k.0 == fails && *o == on).for_each(|(k, _)| ctx.say(format!("  {word}  {}", k.1)));
        }
    }
    if f.by.keys().any(|(_, t)| t.ends_with("the lockfile does not contain it")) {
        ctx.say("\nTo complete the lockfile, delete node_modules and package-lock.json and run `hoistpm install`.");
    }
    if !unknown.is_empty() {
        ctx.warn(format!("could not look up {}", unknown.join(", ")));
    }
    if f.by.is_empty() {
        ctx.say("\nNo problems found.");
    }
    let list = |want: bool, i: usize| f.by.iter().filter(|(k, on)| k.0 == want && on.contains(&i)).map(|(k, _)| k.1.clone()).collect::<Vec<_>>();
    let v = json!({
        "ok": ok, "packages": count, "nodeVersions": nodes.iter().map(|n| &n.0).collect::<Vec<_>>(), "unknown": unknown,
        "targets": targets.iter().enumerate().map(|(i, t)| json!({
            "name": title(t), "os": t.os, "cpu": t.cpu, "libc": t.libc, "failures": list(true, i), "warnings": list(false, i),
        })).collect::<Vec<_>>(),
    });
    Ok((v, ok))
}

fn limits(m: &Manifest) -> String {
    [("os", &m.os), ("cpu", &m.cpu), ("libc", &m.libc)]
        .iter()
        .filter(|(_, l)| !l.is_empty())
        .map(|(k, l)| format!("{k}: {}", l.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Locked versions that the registry no longer has, or has with other contents.
async fn published(ctx: &Arc<Ctx>, l: &Lockfile) -> Result<BTreeSet<String>> {
    let mut by: BTreeMap<String, BTreeSet<(String, Option<String>)>> = BTreeMap::new();
    for (loc, e) in l.packages.iter().filter(|(k, e)| !e.link && !e.in_bundle && k.contains("node_modules/")) {
        let name = e.package_name(loc).to_string();
        // Only what comes from a registry; other tarballs and Git have no versions.
        if e.resolved.as_deref().is_none_or(|r| r.starts_with("http") && r.contains("/-/")) && !name_of(loc).is_empty() {
            by.entry(name).or_default().insert((e.version().to_string(), e.integrity.clone()));
        }
    }
    let mut set = JoinSet::new();
    for (name, versions) in by {
        let ctx = ctx.clone();
        set.spawn(async move {
            let mut out = vec![];
            match ctx.client.packument(&name).await {
                Err(e) => out.push(format!("{name} cannot be loaded from the registry: {e}")),
                Ok(p) => {
                    for (v, locked) in versions {
                        let Some(now) = p.value(&v) else {
                            out.push(format!("{name}@{v} is no longer in the registry"));
                            continue;
                        };
                        let now = now["dist"]["integrity"].as_str().and_then(Integrity::parse);
                        if let (Some(a), Some(b)) = (locked.as_deref().and_then(Integrity::parse), now) {
                            if a.key().split_once('-').map(|x| x.0) == b.key().split_once('-').map(|x| x.0) && a.key() != b.key() {
                                out.push(format!("{name}@{v} has other contents in the registry than in the lockfile"));
                            }
                        }
                    }
                }
            }
            out
        });
    }
    let mut out = BTreeSet::new();
    while let Some(r) = set.join_next().await {
        out.extend(r?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_node_versions_mean_the_newest_release() {
        let at = |s: &str| node_version(s).unwrap().tuple();
        assert_eq!((at("22"), at("v20.1"), at("18.0.0")), ((22, 999, 999), (20, 1, 999), (18, 0, 0)));
        assert!(node_version("lts").is_none());
    }
}
