//! Getting a directory from the store into `node_modules`, cheaply.

use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Copy-on-write clones where the filesystem supports them, else copies.
    Auto,
    Copy,
    /// Share inodes with the store: fastest without copy-on-write, but edits
    /// in `node_modules` would then corrupt the store.
    Hardlink,
}

impl Method {
    pub fn parse(s: &str) -> Option<Method> {
        Some(match s {
            "auto" | "clone" => Method::Auto,
            "copy" => Method::Copy,
            "hardlink" => Method::Hardlink,
            _ => return None,
        })
    }
}

#[cfg(target_os = "macos")]
fn clonefile(src: &Path, dst: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput));
    let (s, d) = (c(src)?, c(dst)?);
    // SAFETY: both pointers are valid NUL-terminated strings for the call.
    match unsafe { libc::clonefile(s.as_ptr(), d.as_ptr(), 0) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Recreate `src` at `dst`, which must not exist.
pub fn clone_dir(src: &Path, dst: &Path, m: Method) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    if m == Method::Auto {
        // One system call for the whole tree, and atomic.
        match clonefile(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(e),
            Err(_) => {
                let _ = hoistpm_manifest::fsutil::remove(dst);
            }
        }
    }
    copy_tree(src, dst, m)
}

fn copy_tree(src: &Path, dst: &Path, m: Method) -> io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_tree(&e.path(), &to, m)?;
        } else {
            copy_file(&e.path(), &to, m)?;
        }
    }
    Ok(())
}

fn copy_file(src: &Path, dst: &Path, m: Method) -> io::Result<()> {
    if m == Method::Hardlink && std::fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if m == Method::Auto && reflink(src, dst).is_ok() {
        return Ok(());
    }
    // Clones on APFS and ReFS, uses copy_file_range on Linux.
    std::fs::copy(src, dst).map(|_| ())
}

#[cfg(target_os = "linux")]
fn reflink(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    static UNSUPPORTED: AtomicBool = AtomicBool::new(false);
    if UNSUPPORTED.load(Relaxed) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let s = std::fs::File::open(src)?;
    let mode = s.metadata()?.permissions().mode();
    let d = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(dst)?;
    const FICLONE: u64 = 0x4004_9409;
    // SAFETY: both descriptors are open for the duration of the call.
    if unsafe { libc::ioctl(d.as_raw_fd(), FICLONE as _, s.as_raw_fd()) } == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    UNSUPPORTED.store(true, Relaxed);
    drop(d);
    std::fs::remove_file(dst)?;
    Err(e)
}

/// Symlink a directory (a junction on Windows, which needs no privileges).
pub fn link_dir(target: &Path, at: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let parent = at.parent().unwrap();
        // Relative links survive moving the project; resolve the parent first
        // so that `..` counts real directories.
        let real = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.into());
        let treal = std::fs::canonicalize(target).unwrap_or_else(|_| target.into());
        std::os::unix::fs::symlink(hoistpm_manifest::fsutil::relative(&real, &treal), at)
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, at).is_ok() {
            return Ok(());
        }
        let s = std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(at).arg(target).output()?;
        if s.status.success() { Ok(()) } else { Err(io::Error::other(String::from_utf8_lossy(&s.stderr).into_owned())) }
    }
}
