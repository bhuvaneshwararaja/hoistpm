//! Global content-addressable store.
//!
//! Layout under the cache root:
//! - `store/v1/<k0>/<key>/`: extracted package, keyed by tarball integrity
//! - `store/v1/<k0>/<key>.json`: per-file digests, written last
//! - `metadata/v1/<registry>/<name>`: packuments with their HTTP validators
//! - `tmp/`: staging area on the same filesystem, so publishing is a rename
//!
//! Plain files are used instead of an embedded database because any number of
//! hoistpm processes may share the cache, and renames are atomic without locks.

use anyhow::{Context, Result};
use hoistpm_integrity::{sha256_hex, Integrity};
use hoistpm_manifest::fsutil;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct Cache {
    root: PathBuf,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stored {
    pub integrity: String,
    pub name: Option<String>,
    pub version: Option<String>,
    pub license: Option<String>,
    pub size: u64,
    pub files: Vec<StoredFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredFile {
    pub path: String,
    pub size: u64,
    pub exec: bool,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Unix seconds until which the entry may be used without revalidation.
    pub fresh_until: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct VerifyReport {
    pub packages: usize,
    pub bytes: u64,
    pub removed: Vec<String>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Cache {
    pub fn new(root: impl Into<PathBuf>) -> Cache {
        Cache { root: root.into() }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    fn store(&self) -> PathBuf {
        self.root.join("store/v1")
    }
    pub fn package_dir(&self, i: &Integrity) -> PathBuf {
        let k = i.key();
        let shard = k.split('-').nth(1).map_or("00", |h| &h[..2]);
        self.store().join(shard).join(&k)
    }
    fn index_file(&self, i: &Integrity) -> PathBuf {
        let d = self.package_dir(i);
        d.with_file_name(format!("{}.json", d.file_name().unwrap().to_string_lossy()))
    }
    /// The extracted package, if it was stored completely.
    pub fn lookup(&self, i: &Integrity) -> Option<PathBuf> {
        self.index_file(i).exists().then(|| self.package_dir(i))
    }
    pub fn info(&self, i: &Integrity) -> Option<Stored> {
        serde_json::from_slice(&std::fs::read(self.index_file(i)).ok()?).ok()
    }
    pub fn staging(&self) -> Result<tempfile::TempDir> {
        let t = self.root.join("tmp");
        std::fs::create_dir_all(&t).with_context(|| format!("cannot create cache directory {}", t.display()))?;
        Ok(tempfile::Builder::new().prefix("s-").tempdir_in(t)?)
    }
    /// Publish a staged directory. Losing a race to another process is fine:
    /// both hold identical content.
    pub fn commit(&self, staged: tempfile::TempDir, i: &Integrity, info: &Stored) -> Result<PathBuf> {
        let dir = self.package_dir(i);
        std::fs::create_dir_all(dir.parent().unwrap())?;
        if self.lookup(i).is_none() {
            let src = staged.keep();
            if std::fs::rename(&src, &dir).is_err() {
                // Left over from an interrupted run, or a concurrent winner.
                if self.lookup(i).is_none() {
                    let old = self.root.join("tmp").join(format!("old-{}-{}", std::process::id(), i.key()));
                    let _ = std::fs::rename(&dir, &old);
                    let r = std::fs::rename(&src, &dir);
                    let _ = fsutil::remove(&old);
                    if r.is_err() && !dir.exists() {
                        r.with_context(|| format!("cannot publish {} to the store", dir.display()))?;
                    }
                }
                let _ = fsutil::remove(&src);
            }
            fsutil::write_atomic(&self.index_file(i), &serde_json::to_vec(info)?)?;
        }
        Ok(dir)
    }

    fn metadata_file(&self, registry: &str, name: &str) -> PathBuf {
        let host: String = registry
            .split("://")
            .nth(1)
            .unwrap_or(registry)
            .trim_end_matches('/')
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '+' })
            .collect();
        // Names differing only in case must not collide on macOS and Windows.
        let mut n = name.replace('/', "+");
        if n.bytes().any(|b| b.is_ascii_uppercase()) {
            n = format!("{n}~{}", &sha256_hex(name.as_bytes())[..8]);
        }
        self.root.join("metadata/v1").join(host).join(n)
    }
    pub fn read_metadata(&self, registry: &str, name: &str) -> Option<(Validators, Vec<u8>)> {
        let mut raw = std::fs::read(self.metadata_file(registry, name)).ok()?;
        let nl = raw.iter().position(|b| *b == b'\n')?;
        let v = serde_json::from_slice(&raw[..nl]).ok()?;
        raw.drain(..=nl);
        Some((v, raw))
    }
    pub fn write_metadata(&self, registry: &str, name: &str, v: &Validators, body: &[u8]) -> Result<()> {
        let mut out = serde_json::to_vec(v)?;
        out.push(b'\n');
        // Written without fsync: a torn file fails to parse and is refetched.
        let p = self.metadata_file(registry, name);
        std::fs::create_dir_all(p.parent().unwrap())?;
        let tmp = p.with_file_name(format!(".{}-{:?}", std::process::id(), std::thread::current().id()));
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&out)?;
        f.write_all(body)?;
        drop(f);
        std::fs::rename(tmp, p)?;
        Ok(())
    }

    pub fn list(&self) -> Vec<Stored> {
        let mut v: Vec<Stored> = self
            .index_files()
            .into_iter()
            .filter_map(|p| serde_json::from_slice(&std::fs::read(p).ok()?).ok())
            .collect();
        v.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
        v
    }
    fn index_files(&self) -> Vec<PathBuf> {
        let shards = std::fs::read_dir(self.store()).into_iter().flatten().flatten();
        shards
            .flat_map(|s| std::fs::read_dir(s.path()).into_iter().flatten().flatten())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect()
    }

    /// Re-hash every stored file and drop packages that were modified.
    pub fn verify(&self) -> VerifyReport {
        use rayon::prelude::*;
        let res: Vec<(u64, Option<String>)> = self
            .index_files()
            .into_par_iter()
            .map(|idx| {
                let dir = idx.with_extension("");
                let info: Option<Stored> = std::fs::read(&idx).ok().and_then(|b| serde_json::from_slice(&b).ok());
                let ok = info.as_ref().is_some_and(|i| {
                    i.files.iter().all(|f| std::fs::read(dir.join(&f.path)).is_ok_and(|b| sha256_hex(&b) == f.sha256))
                });
                if ok {
                    return (info.unwrap().size, None);
                }
                let _ = fsutil::remove(&idx);
                let _ = fsutil::remove(&dir);
                let id = info.map(|i| format!("{}@{}", i.name.unwrap_or_default(), i.version.unwrap_or_default()));
                (0, Some(id.unwrap_or_else(|| dir.display().to_string())))
            })
            .collect();
        let _ = fsutil::remove(&self.root.join("tmp"));
        let removed: Vec<String> = res.iter().filter_map(|r| r.1.clone()).collect();
        VerifyReport { packages: res.len() - removed.len(), bytes: res.iter().map(|r| r.0).sum(), removed }
    }
    pub fn clean(&self) -> Result<()> {
        // Only remove what hoistpm created, in case the root is a shared directory.
        for d in ["store", "metadata", "tmp", "exec", "node-version.json"] {
            fsutil::remove(&self.root.join(d))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn store_verify_and_tamper() {
        let t = tempfile::tempdir().unwrap();
        let c = Cache::new(t.path());
        let i = Integrity::compute(b"tarball");
        assert!(c.lookup(&i).is_none());
        let s = c.staging().unwrap();
        std::fs::write(s.path().join("a.js"), "1").unwrap();
        let f = StoredFile { path: "a.js".into(), size: 1, exec: false, sha256: sha256_hex(b"1") };
        let dir = c.commit(s, &i, &Stored { size: 1, files: vec![f], ..Default::default() }).unwrap();
        assert_eq!(c.lookup(&i).as_deref(), Some(dir.as_path()));
        assert!(c.verify().removed.is_empty());
        std::fs::write(dir.join("a.js"), "tampered").unwrap();
        assert_eq!(c.verify().removed.len(), 1);
        assert!(c.lookup(&i).is_none());
    }
    #[test]
    fn metadata_case_sensitivity() {
        let t = tempfile::tempdir().unwrap();
        let c = Cache::new(t.path());
        for n in ["JSONStream", "jsonstream", "@a/b"] {
            c.write_metadata("https://r/", n, &Validators::default(), n.as_bytes()).unwrap();
        }
        for n in ["JSONStream", "jsonstream", "@a/b"] {
            assert_eq!(c.read_metadata("https://r/", n).unwrap().1, n.as_bytes());
        }
    }
}
