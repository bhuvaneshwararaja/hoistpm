//! Workspace discovery.

use anyhow::Result;
use globset::{GlobBuilder, GlobMatcher};
use indexmap::IndexMap;
use hoistpm_manifest::{fail, Manifest};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Workspace {
    pub name: String,
    /// Relative to the project root, with forward slashes.
    pub location: String,
    pub path: PathBuf,
    pub manifest: Manifest,
}

pub type Workspaces = IndexMap<String, Workspace>;

fn patterns(v: &Value) -> Vec<String> {
    let a = v.as_array().or_else(|| v.get("packages").and_then(Value::as_array));
    a.into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

fn glob(p: &str) -> Result<GlobMatcher> {
    Ok(GlobBuilder::new(p).literal_separator(true).build()?.compile_matcher())
}

/// Workspaces declared by the `workspaces` field, in discovery order.
pub fn discover(root: &Path, field: &Value) -> Result<Workspaces> {
    let mut found: Vec<String> = vec![];
    for p in patterns(field) {
        let (neg, p) = p.strip_prefix('!').map_or((false, p.as_str()), |p| (true, p));
        let p = p.trim_start_matches("./").trim_start_matches('/').trim_end_matches('/');
        if neg {
            let g = glob(p)?;
            found.retain(|f| !g.is_match(f));
            continue;
        }
        let segs: Vec<&str> = p.split('/').collect();
        let mut hits = vec![];
        expand(root, "", &segs, &mut hits)?;
        hits.sort_by(|a, b| hoistpm_manifest::locale_cmp(a, b));
        for h in hits {
            if !found.contains(&h) {
                found.push(h);
            }
        }
    }
    let mut out = Workspaces::new();
    for location in found {
        let path = root.join(&location);
        let manifest = Manifest::read(&path)?;
        let name = manifest.name.clone().unwrap_or_else(|| folder_name(&path));
        if let Some(o) = out.get(&name) {
            fail!("EDUPLICATEWORKSPACE", "must not have multiple workspaces with the same name\npackage '{name}' has conflicts in: {}, {location}", o.location);
        }
        out.insert(name.clone(), Workspace { name, location, path, manifest });
    }
    Ok(out)
}

fn expand(dir: &Path, rel: &str, segs: &[&str], out: &mut Vec<String>) -> Result<()> {
    let Some((seg, rest)) = segs.split_first() else {
        if !rel.is_empty() && dir.join("package.json").is_file() {
            out.push(rel.to_string());
        }
        return Ok(());
    };
    let join = |n: &str| if rel.is_empty() { n.to_string() } else { format!("{rel}/{n}") };
    if !seg.contains(['*', '?', '[', '{']) {
        return expand(&dir.join(seg), &join(seg), rest, out);
    }
    if *seg == "**" {
        expand(dir, rel, rest, out)?;
    }
    let g = glob(seg)?;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n == "node_modules" || n.starts_with('.') || !e.path().is_dir() {
            continue;
        }
        if *seg == "**" {
            expand(&e.path(), &join(&n), segs, out)?;
        } else if g.is_match(&n) {
            expand(&e.path(), &join(&n), rest, out)?;
        }
    }
    Ok(())
}

/// Package name implied by a directory, including its scope folder.
pub fn folder_name(p: &Path) -> String {
    let base = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    match p.parent().and_then(|p| p.file_name()).map(|s| s.to_string_lossy()) {
        Some(s) if s.starts_with('@') => format!("{s}/{base}"),
        _ => base,
    }
}

/// Resolve `--workspace` arguments, each a name or a path.
pub fn select<'a>(all: &'a Workspaces, root: &Path, cwd: &Path, args: &[String]) -> Result<Vec<&'a Workspace>> {
    let mut out: Vec<&Workspace> = vec![];
    for a in args {
        let abs = [cwd, root].map(|b| hoistpm_manifest::fsutil::normalize(&b.join(a)));
        let hits: Vec<_> = all.values().filter(|w| w.name == *a || abs.iter().any(|p| w.path.starts_with(p))).collect();
        if hits.is_empty() {
            fail!("ENOWORKSPACE", "No workspaces found:\n  --workspace={a}");
        }
        for h in hits {
            if !out.iter().any(|w| w.name == h.name) {
                out.push(h);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn globs() {
        let t = tempfile::tempdir().unwrap();
        for d in ["packages/a", "packages/b", "packages/skip", "apps/x/web", "packages/a/node_modules/n", "tools"] {
            let p = t.path().join(d);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("package.json"), format!(r#"{{"name":"{}"}}"#, d.rsplit('/').next().unwrap())).unwrap();
        }
        let ws = discover(t.path(), &json!(["./packages/*", "!packages/skip", "apps/**", "tools"])).unwrap();
        let l: Vec<_> = ws.values().map(|w| w.location.as_str()).collect();
        assert_eq!(l, ["packages/a", "packages/b", "apps/x/web", "tools"]);
        let s = select(&ws, t.path(), t.path(), &["packages".into()]).unwrap();
        assert_eq!(s.len(), 2);
        assert!(select(&ws, t.path(), t.path(), &["nope".into()]).is_err());
    }
}
