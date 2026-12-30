//! Materializes a lockfile as a `node_modules` directory.

mod bins;
mod clone;
pub use bins::{link_bin, link_bins, unlink_bin};
pub use clone::{clone_dir, Method};

use anyhow::{Context, Result};
use rayon::prelude::*;
use hoistpm_lockfile::{Entry, Lockfile, HIDDEN};
use hoistpm_manifest::fsutil;
use hoistpm_telemetry::{add, counter};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// What has to change on disk.
#[derive(Debug, Default)]
pub struct Diff {
    pub add: Vec<String>,
    pub change: Vec<String>,
    pub remove: Vec<String>,
    pub keep: usize,
    /// Unmanaged entries of top-level `node_modules` directories.
    stray: Vec<PathBuf>,
}

impl Diff {
    /// Locations of unmanaged packages that will be removed.
    pub fn stray_names(&self, root: &Path) -> Vec<String> {
        self.stray.iter().map(|p| fsutil::relative(root, p)).collect()
    }
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.change.is_empty() && self.remove.is_empty() && self.stray.is_empty()
    }
}

fn same(a: &Entry, b: &Entry) -> bool {
    a.link == b.link
        && a.version() == b.version()
        && a.name == b.name
        && match (&a.integrity, &b.integrity) {
            (Some(x), Some(y)) => x == y,
            _ => a.resolved == b.resolved,
        }
}

fn containers(l: &Lockfile) -> BTreeSet<String> {
    let mut c: BTreeSet<String> =
        l.packages.keys().filter_map(|k| k.rsplit_once("node_modules/")).map(|(p, _)| format!("{p}node_modules")).collect();
    c.insert("node_modules".into());
    c
}

/// Compare the wanted packages with what the last install recorded.
/// `scoped` leaves unlisted packages alone (global installs).
pub fn diff(root: &Path, want: &Lockfile, scoped: bool) -> Diff {
    // Packages edited or removed by hand are noticed by their directory.
    let have = Lockfile::load(&root.join(HIDDEN)).ok().flatten().unwrap_or_default();
    let mut d = Diff::default();
    let managed = |k: &str| k.contains("node_modules/");
    let all: Vec<(&String, &Entry)> = want.packages.iter().collect();
    let present: HashSet<&String> = all
        .into_par_iter()
        .filter(|(k, w)| managed(k) && !w.in_bundle)
        .filter(|(k, w)| {
            have.packages.get(*k).is_some_and(|h| same(w, h)) && {
                let p = root.join(k);
                if w.link {
                    p.symlink_metadata().is_ok_and(|m| m.is_symlink() || cfg!(windows)) && p.exists()
                } else {
                    p.join("package.json").exists() && !p.is_symlink()
                }
            }
        })
        .map(|(k, _)| k)
        .collect();
    // Replacing a package replaces everything nested in its directory.
    let mut dirty: Vec<String> = vec![];
    let mut keys: Vec<&String> = want.packages.keys().filter(|k| managed(k)).collect();
    keys.sort_by_key(|k| k.matches("node_modules/").count());
    for k in keys {
        if want.packages[k].in_bundle {
            continue;
        }
        let under = dirty.iter().any(|d| k.strip_prefix(d.as_str()).is_some_and(|r| r.starts_with('/')));
        if present.contains(k) && !under {
            d.keep += 1;
            continue;
        }
        dirty.push(k.clone());
        match have.packages.contains_key(k) {
            true => d.change.push(k.clone()),
            false => d.add.push(k.clone()),
        }
    }
    if scoped {
        return d;
    }
    for k in have.packages.keys().filter(|k| managed(k) && !want.packages.contains_key(*k)) {
        d.remove.push(k.clone());
    }
    // Whatever else sits in the project's own node_modules is extraneous.
    let known = |loc: &str| want.packages.contains_key(loc) || have.packages.contains_key(loc);
    for c in containers(want).iter().chain(containers(&have).iter()).collect::<BTreeSet<_>>() {
        if c.matches("node_modules").count() > 1 {
            continue;
        }
        for e in std::fs::read_dir(root.join(c)).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with('.') {
                continue;
            }
            let loc = format!("{c}/{n}");
            if n.starts_with('@') {
                for s in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
                    if !known(&format!("{loc}/{}", s.file_name().to_string_lossy())) {
                        d.stray.push(s.path());
                    }
                }
            } else if !known(&loc) {
                d.stray.push(e.path());
            }
        }
    }
    d
}

pub struct Source {
    /// Extracted package in the store.
    pub dir: PathBuf,
    /// The package will be modified by its own install scripts, so it must
    /// not share inodes with the store.
    pub private: bool,
}

/// Apply a diff. `source` yields the store location of a package.
pub fn apply(root: &Path, want: &Lockfile, d: &Diff, method: Method, source: &(dyn Fn(&str) -> Result<Source> + Sync), step: &(dyn Fn() + Sync)) -> Result<()> {
    // From here until the record is rewritten, the tree is in flux.
    fsutil::remove(&root.join(HIDDEN))?;
    std::fs::create_dir_all(root.join("node_modules"))?;
    // Move old packages aside first: renames are quick, deletes are not.
    for e in std::fs::read_dir(root.join("node_modules"))?.flatten() {
        // Left behind by an interrupted install.
        if e.file_name().to_string_lossy().starts_with(".hoistpm-trash-") {
            let _ = fsutil::remove(&e.path());
        }
    }
    let trash = root.join(format!("node_modules/.hoistpm-trash-{}", std::process::id()));
    let mut doomed: Vec<PathBuf> = d.remove.iter().chain(&d.change).map(|l| root.join(l)).collect();
    doomed.extend(d.add.iter().map(|l| root.join(l)));
    doomed.extend(d.stray.iter().cloned());
    let mut moved = vec![];
    for (i, p) in doomed.iter().enumerate() {
        if p.symlink_metadata().is_err() {
            continue;
        }
        if moved.is_empty() {
            std::fs::create_dir_all(&trash)?;
        }
        let t = trash.join(i.to_string());
        if std::fs::rename(p, &t).is_err() {
            fsutil::remove(p).with_context(|| format!("cannot remove {}", p.display()))?;
        }
        moved.push(t);
    }
    let result = rayon::join(
        || {
            moved.par_iter().for_each(|p| {
                let _ = fsutil::remove(p);
            });
            let _ = fsutil::remove(&trash);
        },
        || materialize(root, want, d, method, source, step),
    )
    .1;
    result?;
    for l in &d.remove {
        // Drop scope folders and nested node_modules that became empty.
        for p in root.join(l).ancestors().skip(1).take_while(|p| *p != root) {
            let n = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if !(n.starts_with('@') || n == "node_modules") {
                break;
            }
            if std::fs::remove_dir(p).is_err() {
                break;
            }
        }
    }
    Ok(())
}

fn materialize(root: &Path, want: &Lockfile, d: &Diff, method: Method, source: &(dyn Fn(&str) -> Result<Source> + Sync), step: &(dyn Fn() + Sync)) -> Result<()> {
    // Outer packages first, because cloning creates the whole directory.
    let mut levels: BTreeMap<usize, Vec<&String>> = BTreeMap::new();
    for l in d.add.iter().chain(&d.change) {
        levels.entry(l.matches("node_modules/").count()).or_default().push(l);
    }
    for locs in levels.values() {
        let parents: BTreeSet<PathBuf> = locs.iter().map(|l| root.join(l).parent().unwrap().to_path_buf()).collect();
        for p in parents {
            std::fs::create_dir_all(&p).with_context(|| format!("cannot create {}", p.display()))?;
        }
        locs.par_iter().try_for_each(|loc| -> Result<()> {
            let e = &want.packages[*loc];
            let dest = root.join(loc);
            if e.link {
                let t = root.join(e.resolved.as_deref().unwrap_or_default());
                clone::link_dir(&fsutil::normalize(&t), &dest).with_context(|| format!("cannot link {}", dest.display()))?;
            } else {
                let s = source(loc)?;
                let m = if s.private && method == Method::Hardlink { Method::Copy } else { method };
                clone_dir(&s.dir, &dest, m).with_context(|| format!("cannot install {loc}"))?;
            }
            add(&counter::LINKED, 1);
            step();
            Ok(())
        })?;
    }
    Ok(())
}

/// Record what was installed; must be the last write of an install.
pub fn commit(root: &Path, installed: &Lockfile) -> Result<()> {
    let p = root.join(HIDDEN);
    if installed.packages.keys().any(|k| k.contains("node_modules/")) {
        installed.hidden().save(&p)?;
    } else {
        fsutil::remove(&p)?;
    }
    Ok(())
}
