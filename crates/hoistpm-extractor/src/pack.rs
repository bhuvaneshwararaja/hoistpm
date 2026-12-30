//! Deterministic `npm pack`, following npm-packlist's inclusion rules.

use anyhow::Result;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use hoistpm_integrity::{sha1_hex, Integrity};
use hoistpm_manifest::{fail, locale_cmp, Manifest};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

pub struct Packed {
    pub manifest: Value,
    pub tarball: Vec<u8>,
    pub files: Vec<PackedFile>,
    pub integrity: Integrity,
    pub shasum: String,
    pub unpacked_size: u64,
    pub filename: String,
}
pub struct PackedFile {
    pub path: String,
    pub size: u64,
    pub mode: u32,
}

const NEVER: &[&str] = &[
    ".git", ".svn", ".hg", "CVS", ".DS_Store", ".npmrc", ".lock-wscript", "npm-debug.log", ".gitignore", ".npmignore",
    ".gitattributes", "node_modules", "config.gypi",
];

fn always(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    let stem = l.split('.').next().unwrap();
    l == "package.json" || (matches!(stem, "readme" | "license" | "licence" | "copying") && !l.ends_with('~'))
}

pub fn pack(dir: &Path) -> Result<Packed> {
    let raw = Manifest::read_value(dir)?;
    let m = Manifest::from_value(&raw);
    let (Some(name), Some(version)) = (&m.name, &m.version) else {
        fail!("EINVALIDPACKAGE", "Invalid package, must have name and version");
    };
    let mut files = BTreeSet::new();
    let allow = raw.get("files").and_then(Value::as_array).map(|a| {
        let mut b = GitignoreBuilder::new(dir);
        for p in a.iter().filter_map(Value::as_str) {
            let (neg, p) = p.strip_prefix('!').map_or(("", p), |p| ("!", p));
            let p = p.trim_start_matches("./").trim_start_matches('/').trim_end_matches('/');
            let p = if p.is_empty() || p == "." { "*" } else { p };
            let _ = b.add_line(None, &format!("{neg}/{p}"));
            let _ = b.add_line(None, &format!("{neg}/{p}/**"));
        }
        b.build()
    });
    let allow = allow.transpose()?;
    walk(dir, dir, &allow, &mut vec![], &mut files);
    // Entry points are shipped even when `files` forgets them.
    let main = raw.get("main").and_then(Value::as_str).map(|s| s.trim_start_matches("./").to_string());
    for f in main.into_iter().chain(m.bin.values().cloned()) {
        let p = hoistpm_manifest::fsutil::normalize(Path::new(&f));
        if !p.starts_with("..") && p.is_relative() && dir.join(&p).is_file() {
            files.insert(p.to_string_lossy().replace('\\', "/"));
        }
    }
    for b in &m.bundle {
        walk_all(&dir.join("node_modules").join(b), dir, &mut files);
    }

    let mut order: Vec<String> = files.into_iter().collect();
    order.sort_by(|a, b| (a != "package.json").cmp(&(b != "package.json")).then_with(|| locale_cmp(a, b)));
    let gz = flate2::GzBuilder::new().mtime(0).write(vec![], flate2::Compression::best());
    let mut tar = tar::Builder::new(gz);
    let mut out = vec![];
    let mut unpacked = 0;
    let bins: Vec<&String> = m.bin.values().collect();
    for f in order {
        let p = dir.join(&f);
        let data = std::fs::read(&p)?;
        #[cfg(unix)]
        let exec = {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(&p)?.permissions().mode() & 0o111 != 0
        };
        #[cfg(not(unix))]
        let exec = false;
        let mode = if exec || bins.contains(&&f) { 0o755 } else { 0o644 };
        let mut h = tar::Header::new_ustar();
        h.set_size(data.len() as u64);
        h.set_mode(mode);
        h.set_mtime(499_162_500); // 1985-10-26T08:15:00Z, npm's reproducible date
        h.set_entry_type(tar::EntryType::Regular);
        tar.append_data(&mut h, format!("package/{f}"), &data[..])?;
        unpacked += data.len() as u64;
        out.push(PackedFile { path: f, size: data.len() as u64, mode });
    }
    let tarball = tar.into_inner()?.finish()?;
    Ok(Packed {
        integrity: Integrity::compute(&tarball),
        shasum: sha1_hex(&tarball),
        filename: format!("{}-{version}.tgz", name.trim_start_matches('@').replace('/', "-")),
        manifest: raw,
        tarball,
        files: out,
        unpacked_size: unpacked,
    })
}

fn rules(dir: &Path) -> Option<Gitignore> {
    let f = [".npmignore", ".gitignore"].into_iter().map(|f| dir.join(f)).find(|p| p.is_file())?;
    let mut b = GitignoreBuilder::new(dir);
    b.add(f);
    b.build().ok()
}

fn walk(dir: &Path, root: &Path, allow: &Option<Gitignore>, stack: &mut Vec<Gitignore>, out: &mut BTreeSet<String>) {
    let at_root = dir == root;
    // With `files`, the root ignore file is not consulted; nested ones are.
    let pushed = if at_root && allow.is_some() { None } else { rules(dir) };
    let had = pushed.is_some();
    stack.extend(pushed);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(ty) = e.file_type() else { continue };
        let never = NEVER.contains(&name.as_str())
            || name.starts_with("._")
            || name.ends_with(".orig")
            || (name.starts_with('.') && name.ends_with(".swp"))
            || name.starts_with(".wafpickle-")
            || (at_root && matches!(name.as_str(), "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" | "bun.lockb"));
        if never || ty.is_symlink() {
            continue;
        }
        let p = e.path();
        let is_dir = ty.is_dir();
        let ignored = stack.iter().rev().find_map(|g| match g.matched(&p, is_dir) {
            ignore::Match::Ignore(_) => Some(true),
            ignore::Match::Whitelist(_) => Some(false),
            ignore::Match::None => None,
        }) == Some(true);
        if is_dir {
            if !ignored {
                walk(&p, root, allow, stack, out);
            }
            continue;
        }
        let forced = at_root && always(&name);
        let allowed = allow.as_ref().is_none_or(|a| a.matched(&p, false).is_ignore());
        if forced || (allowed && !ignored) {
            out.insert(p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
        }
    }
    if had {
        stack.pop();
    }
}

fn walk_all(dir: &Path, root: &Path, out: &mut BTreeSet<String>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() && e.file_name() != ".git" => walk_all(&e.path(), root, out),
            Ok(t) if t.is_file() => {
                out.insert(e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_and_determinism() {
        let t = tempfile::tempdir().unwrap();
        let w = |p: &str, s: &str| {
            let p = t.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        };
        w("package.json", r#"{"name":"@s/p","version":"1.0.0","files":["dist","!dist/*.map"],"main":"./index.js"}"#);
        for f in ["dist/a.js", "dist/a.map", "dist/sub/b.js", "index.js", "README.md", "src/x.ts", ".npmrc", "node_modules/z/i.js", ".env"] {
            w(f, "x");
        }
        let names = |p: &Packed| p.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        let p = pack(t.path()).unwrap();
        assert_eq!(names(&p), ["package.json", "dist/a.js", "dist/sub/b.js", "index.js", "README.md"]);
        assert_eq!(p.filename, "s-p-1.0.0.tgz");
        assert_eq!(p.tarball, pack(t.path()).unwrap().tarball);
        w("package.json", r#"{"name":"p","version":"1.0.0"}"#);
        w(".gitignore", "src\n.env\n*.map\n");
        assert_eq!(names(&pack(t.path()).unwrap()), ["package.json", "dist/a.js", "dist/sub/b.js", "index.js", "README.md"]);
    }
}
