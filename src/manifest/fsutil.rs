use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

/// Write a file so that readers never observe a partial one.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    write_with(path, data, None)
}
/// Like [`write_atomic`], readable by the owner only from the first moment.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    write_with(path, data, Some(0o600))
}
fn write_with(path: &Path, data: &[u8], mode: Option<u32>) -> io::Result<()> {
    // Follow symlinks so that a linked package.json stays a link.
    let real = canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = real.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut t = tempfile::Builder::new().prefix(".hoistpm-tmp-").tempfile_in(dir)?;
    t.write_all(data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = mode.unwrap_or_else(|| std::fs::metadata(&real).map_or(0o644, |m| m.permissions().mode()));
        t.as_file().set_permissions(std::fs::Permissions::from_mode(mode))?;
    }
    let _ = mode;
    t.persist(&real).map_err(|e| e.error)?;
    Ok(())
}

/// The real path of an existing file. Windows returns the `\\?\C:\` form, which
/// Node.js, git and cmd.exe do not handle well, so that prefix is removed.
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    let real = std::fs::canonicalize(path)?;
    if cfg!(windows) {
        if let Some(p) = real.to_str().and_then(|s| s.strip_prefix(r"\\?\")).filter(|p| p.as_bytes().get(1) == Some(&b':')) {
            return Ok(p.into());
        }
    }
    Ok(real)
}

/// Resolve `.` and `..` lexically.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    if !out.has_root() {
                        out.push("..");
                    }
                } else {
                    out.pop();
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// `path.relative(from, to)` with forward slashes.
pub fn relative(from: &Path, to: &Path) -> String {
    let (from, to) = (normalize(from), normalize(to));
    let a: Vec<_> = from.components().collect();
    let b: Vec<_> = to.components().collect();
    let n = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut parts: Vec<String> = vec!["..".into(); a.len() - n];
    parts.extend(b[n..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned()));
    parts.join("/")
}

/// Remove whatever is at `p`, if anything. Never follows symlinks.
pub fn remove(p: &Path) -> io::Result<()> {
    let r = match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p).or_else(|_| std::fs::remove_dir(p)),
        Err(e) => Err(e),
    };
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

pub fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_else(|| ".".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths() {
        assert_eq!(relative(Path::new("/a/b"), Path::new("/a/c/d")), "../c/d");
        assert_eq!(relative(Path::new("/a"), Path::new("/a")), "");
        assert_eq!(normalize(Path::new("/a/./b/../c")), Path::new("/a/c"));
        assert_eq!(normalize(Path::new("../x")), Path::new("../x"));
    }
}
