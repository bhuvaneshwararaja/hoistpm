//! Tarball extraction that treats its input as hostile, and `npm pack`.

mod pack;
pub use pack::{pack, Packed, PackedFile};

use anyhow::{anyhow, Context, Result};
use flate2::bufread::MultiGzDecoder;
use hoistpm_cache::{Cache, Stored, StoredFile};
use hoistpm_integrity::{sha256_hex, Integrity};
use hoistpm_manifest::{fail, Manifest};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};

/// Upper bound on the unpacked size of a package, against decompression bombs.
pub const MAX_UNPACKED: u64 = 4 << 30;
const MAX_ENTRIES: usize = 1_000_000;

/// Files up to this size are written in one go, larger ones are streamed.
const CHUNK: usize = 256 << 10;

/// The unpacked archive as a stream, so that a package never has to fit in
/// memory, with an error once it grows past [`MAX_UNPACKED`].
struct Unpacked<R> {
    inner: R,
    left: u64,
}

impl<R: Read> Read for Unpacked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.left = self
            .left
            .checked_sub(n as u64)
            .ok_or_else(|| std::io::Error::other(format!("tarball unpacks to more than {MAX_UNPACKED} bytes")))?;
        Ok(n)
    }
}

fn gunzip<'a>(data: &'a [u8]) -> impl Read + 'a {
    let inner: Box<dyn Read + 'a> = match data.starts_with(&[0x1f, 0x8b]) {
        true => Box::new(MultiGzDecoder::new(data)),
        false => Box::new(data),
    };
    BufReader::with_capacity(64 << 10, Unpacked { inner, left: MAX_UNPACKED })
}

/// Read past the end of the archive, which checks the gzip trailer.
fn drain(ar: tar::Archive<impl Read>) -> Result<()> {
    std::io::copy(&mut ar.into_inner(), &mut std::io::sink()).context("corrupt gzip stream")?;
    Ok(())
}

/// Strip the leading directory and validate what is left.
fn entry_path(raw: &Path) -> Result<Option<PathBuf>> {
    let mut out = PathBuf::new();
    let mut first = true;
    for c in raw.components() {
        match c {
            Component::CurDir | Component::RootDir => {}
            Component::Normal(_) if first => first = false,
            Component::Normal(p) => {
                let s = p.to_str().ok_or_else(|| anyhow!("non UTF-8 path in tarball"))?;
                if s.contains('\0') || (cfg!(windows) && s.contains([':', '\\'])) {
                    fail!("EBADTAR", "refusing to extract suspicious path {}", raw.display());
                }
                out.push(p);
            }
            Component::ParentDir | Component::Prefix(_) => {
                fail!("EBADTAR", "refusing to extract path outside of package: {}", raw.display())
            }
        }
    }
    Ok((!out.as_os_str().is_empty()).then_some(out))
}

/// Read one file from a tarball without extracting it.
pub fn read_entries(tgz: &[u8], want: &dyn Fn(&Path) -> bool) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    let mut ar = tar::Archive::new(gunzip(tgz));
    let mut out = vec![];
    for e in ar.entries()? {
        let mut e = e?;
        if !e.header().entry_type().is_file() {
            continue;
        }
        if let Some(p) = entry_path(&e.path()?)?.filter(|p| want(p)) {
            let mut b = vec![];
            e.read_to_end(&mut b)?;
            out.push((p, b));
        }
    }
    drain(ar)?;
    Ok(out)
}

pub fn read_manifest(tgz: &[u8]) -> Result<serde_json::Value> {
    let f = read_entries(tgz, &|p| p == Path::new("package.json"))?;
    let (_, b) = f.last().ok_or_else(|| anyhow!("tarball has no package.json"))?;
    Ok(hoistpm_manifest::json::parse(std::str::from_utf8(b)?)?)
}

/// Extract into `dest`. Links and special files are skipped, as in npm.
pub fn extract(tgz: &[u8], dest: &Path) -> Result<Stored> {
    let mut info = Stored::default();
    let mut dirs: HashSet<PathBuf> = HashSet::new();
    let mut seen_ignores: HashSet<PathBuf> = HashSet::new();
    let mut ar = tar::Archive::new(gunzip(tgz));
    let mut buf = Vec::with_capacity(CHUNK);
    for (n, e) in ar.entries()?.enumerate() {
        let mut e = e.context("corrupt tarball")?;
        if n > MAX_ENTRIES {
            fail!("ETARSIZE", "tarball has too many entries");
        }
        let ty = e.header().entry_type();
        if !(ty.is_file() || ty.is_contiguous()) {
            if ty.is_symlink() || ty.is_hard_link() {
                tracing::warn!("skipping link in tarball: {}", String::from_utf8_lossy(&e.path_bytes()));
            }
            continue;
        }
        let Some(mut rel) = entry_path(&e.path()?)? else { continue };
        match rel.file_name().and_then(|f| f.to_str()) {
            Some(".npmignore") => {
                seen_ignores.insert(rel.clone());
            }
            Some(".gitignore") => {
                rel.set_file_name(".npmignore");
                if seen_ignores.contains(&rel) {
                    continue;
                }
            }
            _ => {}
        }
        let full = dest.join(&rel);
        let parent = full.parent().unwrap().to_path_buf();
        if !dirs.contains(&parent) {
            std::fs::create_dir_all(&parent)?;
            dirs.insert(parent);
        }
        let exec = e.header().mode().unwrap_or(0) & 0o111 != 0;
        let mut f = create(&full, exec)?;
        let (mut hash, mut size) = (Sha256::new(), 0);
        loop {
            buf.clear();
            let n = e.by_ref().take(CHUNK as u64).read_to_end(&mut buf).context("corrupt tarball")?;
            hash.update(&buf);
            f.write_all(&buf).with_context(|| format!("cannot write {}", full.display()))?;
            size += n as u64;
            if n < CHUNK {
                break;
            }
        }
        if size != e.size() {
            fail!("EBADTAR", "tarball ends in the middle of {}", rel.display());
        }
        info.size += size;
        let path = rel.to_str().unwrap().replace('\\', "/");
        info.files.push(StoredFile { path, size, exec, sha256: hex::encode(hash.finalize()) });
    }
    drain(ar)?;
    // A later duplicate entry replaces an earlier one.
    let mut last = HashSet::new();
    info.files.reverse();
    info.files.retain(|f| last.insert(f.path.to_lowercase()));
    info.files.reverse();
    Ok(info)
}

fn create(p: &Path, exec: bool) -> Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(if exec { 0o755 } else { 0o644 });
    }
    let _ = exec;
    o.open(p).with_context(|| format!("cannot write {}", p.display()))
}

/// Verify, extract and publish a tarball to the store.
pub fn store(cache: &Cache, tgz: &[u8], expected: Option<&Integrity>, what: &str) -> Result<(Integrity, PathBuf)> {
    if let Some(i) = expected {
        i.verify(tgz, what)?;
    }
    let integrity = expected.cloned().unwrap_or_else(|| Integrity::compute(tgz));
    if let Some(d) = cache.lookup(&integrity) {
        return Ok((integrity, d));
    }
    let staged = cache.staging()?;
    let mut info = extract(tgz, staged.path()).with_context(|| format!("extracting {what}"))?;
    finish(staged.path(), &mut info, what)?;
    info.integrity = integrity.to_string();
    let dir = cache.commit(staged, &integrity, &info)?;
    Ok((integrity, dir))
}

/// Make bins executable and record the metadata the installer needs, so that
/// linking a package later does not have to touch its files.
fn finish(dir: &Path, info: &mut Stored, what: &str) -> Result<()> {
    let m = Manifest::read(dir).with_context(|| format!("{what} has no usable package.json"))?;
    for target in m.bin.values() {
        let p = dir.join(target);
        let Ok(crlf) = crlf_shebang(&p) else { continue };
        let file = info.files.iter_mut().find(|f| f.path == *target);
        if let Some(nl) = crlf {
            let mut data = std::fs::read(&p)?;
            data.remove(nl - 1);
            create(&p, true)?.write_all(&data)?;
            if let Some(f) = file {
                (f.exec, f.size, f.sha256) = (true, data.len() as u64, sha256_hex(&data));
            }
        } else if let Some(f) = file {
            f.exec = true;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    (info.name, info.version, info.license) = (m.name, m.version, m.license);
    Ok(())
}

/// Position of the newline that ends a `#!` line with a carriage return, which
/// makes the kernel look for "node\r".
fn crlf_shebang(p: &Path) -> std::io::Result<Option<usize>> {
    let mut line = vec![];
    BufReader::new(std::fs::File::open(p)?).take(4096).read_until(b'\n', &mut line)?;
    Ok((line.starts_with(b"#!") && line.ends_with(b"\r\n")).then(|| line.len() - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tgz(entries: &[(&str, tar::EntryType, &str, u32)]) -> Vec<u8> {
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(vec![], flate2::Compression::fast()));
        for (path, ty, body, mode) in entries {
            let mut h = tar::Header::new_gnu();
            // Bypass the builder's own validation of hostile paths.
            h.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            h.set_entry_type(*ty);
            h.set_mode(*mode);
            if ty.is_symlink() {
                h.set_link_name(body).unwrap();
                h.set_size(0);
                h.set_cksum();
                b.append(&h, &[][..]).unwrap();
            } else {
                h.set_size(body.len() as u64);
                h.set_cksum();
                b.append(&h, body.as_bytes()).unwrap();
            }
        }
        b.into_inner().unwrap().finish().unwrap()
    }
    const F: tar::EntryType = tar::EntryType::Regular;

    #[test]
    fn stores_and_fixes_bins() {
        let t = tempfile::tempdir().unwrap();
        let c = Cache::new(t.path());
        let z = tgz(&[
            ("package/package.json", F, r#"{"name":"a","version":"1.0.0","bin":"cli.js","license":"MIT"}"#, 0o644),
            ("package/cli.js", F, "#!/usr/bin/env node\r\nx\r\n", 0o600),
            ("package/.gitignore", F, "x", 0o644),
        ]);
        let (i, d) = store(&c, &z, None, "a").unwrap();
        assert_eq!(std::fs::read_to_string(d.join("cli.js")).unwrap(), "#!/usr/bin/env node\nx\r\n");
        assert!(d.join(".npmignore").exists());
        assert_eq!(c.info(&i).unwrap().license.as_deref(), Some("MIT"));
        assert!(c.verify().removed.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(d.join("cli.js")).unwrap().permissions().mode() & 0o777, 0o755);
        }
    }

    #[test]
    fn traversal_is_rejected_and_links_skipped() {
        let t = tempfile::tempdir().unwrap();
        for p in ["package/../../evil", "../evil", "package/a/../../../evil"] {
            let d = t.path().join("d");
            assert!(extract(&tgz(&[(p, F, "x", 0o644)]), &d).is_err(), "{p}");
        }
        let d = t.path().join("e");
        let z = tgz(&[("package/l", tar::EntryType::Symlink, "/tmp", 0o777), ("package/l/x", F, "x", 0o644), ("/abs/y", F, "y", 0o644)]);
        extract(&z, &d).unwrap();
        assert!(std::fs::symlink_metadata(d.join("l")).unwrap().is_dir());
        assert!(d.join("y").exists());
        assert!(!t.path().join("evil").exists());
    }

    #[test]
    fn large_files_are_streamed_and_damage_is_noticed() {
        let t = tempfile::tempdir().unwrap();
        for len in [CHUNK - 1, CHUNK, CHUNK * 2, CHUNK * 3 + 7] {
            let body: String = (0..len).map(|i| char::from(b'a' + (i % 23) as u8)).collect();
            let z = tgz(&[("package/big", F, &body, 0o644), ("package/after", F, "x", 0o644)]);
            let info = extract(&z, t.path()).unwrap();
            assert_eq!(std::fs::read_to_string(t.path().join("big")).unwrap(), body);
            assert_eq!((info.files[0].size, &info.files[0].sha256), (len as u64, &sha256_hex(body.as_bytes())));
            assert_eq!(info.files.len(), 2);
            // Every truncation must fail, compressed or not.
            assert!(extract(&z[..z.len() / 2], t.path()).is_err());
            assert!(extract(&z[..z.len() - 4], t.path()).is_err());
            let mut raw = vec![];
            gunzip(&z).read_to_end(&mut raw).unwrap();
            assert!(extract(&raw[..512 + len / 2], t.path()).is_err());
        }
    }

    #[test]
    fn unpacked_size_is_limited() {
        let mut r = Unpacked { inner: &[0u8; 100][..], left: 99 };
        assert!(r.read_to_end(&mut vec![]).is_err());
        let mut r = Unpacked { inner: &[0u8; 99][..], left: 99 };
        assert!(r.read_to_end(&mut vec![]).is_ok());
    }

    #[test]
    fn tampered_tarball_is_not_stored() {
        let t = tempfile::tempdir().unwrap();
        let c = Cache::new(t.path());
        let z = tgz(&[("package/package.json", F, "{}", 0o644)]);
        assert!(store(&c, &z, Some(&Integrity::compute(b"other")), "a").is_err());
        assert!(c.list().is_empty());
    }
}
