//! `hoistpm disk`: what dependencies take up. It only reports.

use crate::commands::Ctx;
use crate::manifest::{fail, fsutil, Manifest};
use anyhow::Result;
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

#[derive(Debug, Default)]
pub struct Size {
    pub files: u64,
    pub bytes: u64,
    /// `name@version` and size of every package.
    packages: Vec<(String, u64)>,
}

impl Size {
    fn join(mut self, o: Size) -> Size {
        self.files += o.files;
        self.bytes += o.bytes;
        self.packages.extend(o.packages);
        self
    }
}

type Seen = Mutex<HashSet<(u64, u64)>>;

/// Add up a directory. Hard links to one file count once; symlinks are not followed.
pub fn measure(dir: &Path) -> Size {
    walk(dir, &Seen::default()).0
}

/// The size of a directory, and the part that is not in a nested `node_modules`.
fn walk(dir: &Path, seen: &Seen) -> (Size, u64) {
    let (mut s, mut own, mut folders) = (Size::default(), 0, vec![]);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        // Unlike `metadata`, this needs no further system call.
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            folders.push(e.path());
        } else if let Some(m) = e.metadata().ok().filter(|m| m.is_file() && first(m, seen)) {
            s.files += 1;
            s.bytes += m.len();
            own += m.len();
        }
    }
    let inner = folders.into_par_iter().map(|p| {
        let (mut s, n) = walk(&p, seen);
        if is_package(&p) {
            if let Ok(Manifest { name: Some(name), version: Some(v), .. }) = Manifest::read(&p) {
                s.packages.push((format!("{name}@{v}"), n));
            }
        }
        (s, if p.ends_with("node_modules") { 0 } else { n })
    });
    let (inner, n) = inner.reduce(Default::default, |a, b| (a.0.join(b.0), a.1 + b.1));
    (s.join(inner), own + n)
}

/// `node_modules/x` and `node_modules/@s/x`
fn is_package(p: &Path) -> bool {
    let Some(up) = p.parent() else { return false };
    let scoped = up.file_name().is_some_and(|n| n.to_string_lossy().starts_with('@'));
    if scoped { up.parent().is_some_and(|u| u.ends_with("node_modules")) } else { up.ends_with("node_modules") }
}

#[cfg(unix)]
fn first(m: &std::fs::Metadata, seen: &Seen) -> bool {
    use std::os::unix::fs::MetadataExt;
    m.nlink() < 2 || seen.lock().unwrap().insert((m.dev(), m.ino()))
}
#[cfg(not(unix))]
fn first(_: &std::fs::Metadata, _: &Seen) -> bool {
    true
}

pub fn human(bytes: u64) -> String {
    match bytes as f64 {
        b if b >= 1e9 => format!("{:.1} GB", b / 1e9),
        b if b >= 1e6 => format!("{:.0} MB", b / 1e6),
        b => format!("{:.0} kB", b / 1e3),
    }
}

struct Project {
    dir: PathBuf,
    size: Size,
    /// Days since any file of the project itself changed.
    idle: u64,
}

/// Directories with a `node_modules`, not looking inside one or in hidden ones.
fn projects(dir: &Path, out: &mut Vec<PathBuf>) {
    let list: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).collect();
    if list.iter().any(|e| e.file_name() == "node_modules") {
        out.push(dir.to_path_buf());
    }
    for e in list {
        let n = e.file_name();
        let library = cfg!(target_os = "macos") && n == "Library" && dir == fsutil::home();
        if n != "node_modules" && !n.to_string_lossy().starts_with('.') && !library {
            projects(&e.path(), out);
        }
    }
}

fn last_change(dir: &Path, depth: usize) -> Option<SystemTime> {
    let mut newest = None;
    for e in std::fs::read_dir(dir).ok()?.flatten().filter(|e| e.file_name() != "node_modules") {
        let Ok(m) = e.metadata() else { continue };
        let t = if m.is_file() { m.modified().ok() } else if m.is_dir() && depth > 0 { last_change(&e.path(), depth - 1) } else { None };
        newest = newest.max(t);
    }
    newest
}

fn caches(ctx: &Ctx) -> Vec<(&'static str, PathBuf)> {
    let home = fsutil::home();
    let library = |p: &str, other: &str| if cfg!(target_os = "macos") { home.join("Library").join(p) } else { home.join(other) };
    let mut v = vec![("hoistpm", ctx.cache.root().to_path_buf())];
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA").map_or(home.join("AppData/Local"), PathBuf::from);
        v.extend([("npm", local.join("npm-cache")), ("pnpm", local.join("pnpm/store")), ("Yarn", local.join("Yarn/Cache"))]);
    } else {
        v.extend([("npm", home.join(".npm")), ("pnpm", library("pnpm/store", ".local/share/pnpm/store")), ("Yarn", library("Caches/Yarn", ".cache/yarn"))]);
    }
    v.push(("Bun", home.join(".bun/install/cache")));
    v.retain(|(_, d)| d.is_dir());
    v
}

pub fn disk(ctx: &Ctx, args: &[String]) -> Result<Value> {
    let top = ctx.cfg.cwd.join(args.first().map_or(".", String::as_str));
    let Ok(top) = fsutil::canonicalize(&top) else { fail!("ENOENT", "{} does not exist", top.display()) };
    let mut found = vec![];
    projects(&top, &mut found);
    let now = SystemTime::now();
    let mut list: Vec<Project> = found
        .into_par_iter()
        .map(|dir| {
            let idle = last_change(&dir, 4).and_then(|t| now.duration_since(t).ok()).map_or(0, |d| d.as_secs() / 86400);
            Project { size: measure(&dir.join("node_modules")), idle, dir }
        })
        .collect();
    list.sort_by_key(|p| std::cmp::Reverse(p.size.bytes));

    let mut copies: BTreeMap<&str, (usize, u64, u64)> = BTreeMap::new();
    for (id, n) in list.iter().flat_map(|p| &p.size.packages) {
        let c = copies.entry(id).or_default();
        *c = (c.0 + 1, c.1 + n, c.2.max(*n));
    }
    let repeated: u64 = copies.values().map(|c| c.1 - c.2).sum();
    let total: u64 = list.iter().map(|p| p.size.bytes).sum();
    let old: u64 = list.iter().filter(|p| p.idle >= 90).map(|p| p.size.bytes).sum();
    let max = if ctx.cfg.flag("all") { usize::MAX } else { 20 };

    ctx.say(format!("node_modules below {}: {} in {} project{}", top.display(), human(total), list.len(), if list.len() == 1 { "" } else { "s" }));
    for p in list.iter().take(max) {
        let name = p.dir.strip_prefix(&top).ok().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let age = match p.idle {
            0 => "changed today".into(),
            1 => "changed yesterday".into(),
            d => format!("unchanged for {d} days"),
        };
        ctx.say(format!("  {:>8}  {}  ({age})", human(p.size.bytes), name.display()));
    }
    if list.len() > max {
        ctx.say(format!("  and {} more; --all shows them", list.len() - max));
    }
    if repeated > 0 {
        ctx.say(format!("\nRepeated copies of the same package version: {}", human(repeated)));
    }
    if old > 0 {
        ctx.say(format!("In projects unchanged for 90 days or more: {}", human(old)));
    }
    if ctx.progress() {
        eprintln!("measuring caches");
    }
    let stores: Vec<(&str, PathBuf, u64)> = caches(ctx).into_par_iter().map(|(n, d)| (n, d.clone(), measure(&d).bytes)).filter(|c| c.2 >= 1000).collect();
    if !stores.is_empty() {
        ctx.say("\nCaches");
        stores.iter().for_each(|(n, d, s)| ctx.say(format!("  {:>8}  {n}  {}", human(*s), d.display())));
    }
    ctx.say("\nNothing was deleted. You can delete any node_modules and install again when you need it.\nSizes are what the files contain. Files cloned from a cache, as hoistpm does where possible, take up less.");
    Ok(json!({
        "bytes": total, "repeatedBytes": repeated, "idleBytes": old,
        "projects": list.iter().map(|p| json!({"path": p.dir, "bytes": p.size.bytes, "files": p.size.files, "packages": p.size.packages.len(), "idleDays": p.idle})).collect::<Vec<_>>(),
        "caches": stores.iter().map(|(n, d, s)| json!({"tool": n, "path": d, "bytes": s})).collect::<Vec<_>>(),
    }))
}
