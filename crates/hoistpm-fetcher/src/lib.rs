//! Turns resolved locations into extracted packages in the store.

mod git;

use anyhow::{anyhow, Result};
use bytes::Bytes;
use dashmap::DashMap;
use hoistpm_cache::{Cache, Validators};
use hoistpm_integrity::Integrity;
use hoistpm_manifest::{fsutil, CodeError, Git, Manifest, Spec, SpecKind};
use hoistpm_registry::{CacheMode, Client};
use hoistpm_telemetry::{add, counter};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{OnceCell, Semaphore};

/// A package present in the store.
#[derive(Clone, Debug)]
pub struct Fetched {
    pub integrity: Integrity,
    pub dir: PathBuf,
}

type Slot = Arc<OnceCell<Result<Fetched, CodeError>>>;
type Guard = Box<dyn Fn(&str) -> bool + Send + Sync>;

pub struct Fetcher {
    pub client: Arc<Client>,
    pub cache: Cache,
    inflight: DashMap<String, Slot>,
    cpu: Arc<Semaphore>,
    /// Tarballs held in memory. Without a limit that lasts until extraction, a
    /// fast network and a slow disk would pile up the whole tree in memory.
    held: Semaphore,
    /// Whether a git dependency may run its `prepare` script.
    prepare_allowed: Guard,
}

fn to_code(e: anyhow::Error) -> CodeError {
    match e.downcast_ref::<CodeError>() {
        Some(c) => c.clone(),
        None => CodeError::new("EEXTRACT", format!("{e:#}")),
    }
}

impl Fetcher {
    pub fn new(client: Arc<Client>, prepare_allowed: Guard) -> Fetcher {
        let n = std::thread::available_parallelism().map_or(4, |n| n.get());
        Fetcher { cache: client.cache.clone(), client, inflight: DashMap::new(), cpu: Arc::new(Semaphore::new(n)), held: Semaphore::new(64.max(n * 2)), prepare_allowed }
    }

    /// Make sure a package is in the store. `resolved` is a URL, an absolute
    /// `file:` tarball or a `git+...#sha` reference.
    pub async fn ensure(&self, name: &str, id: &str, resolved: &str, integrity: Option<&str>) -> Result<Fetched, CodeError> {
        let want = integrity.and_then(Integrity::parse);
        let key = want.as_ref().map(|i| i.key()).unwrap_or_else(|| resolved.to_string());
        let slot = self.inflight.entry(key).or_default().clone();
        slot.get_or_init(|| async { self.load(name, id, resolved, want).await.map_err(to_code) }).await.clone()
    }

    async fn load(&self, name: &str, id: &str, resolved: &str, want: Option<Integrity>) -> Result<Fetched> {
        if let Some(i) = &want {
            if let Some(dir) = self.cache.lookup(i) {
                add(&counter::REUSED, 1);
                return Ok(Fetched { integrity: i.clone(), dir });
            }
        }
        if resolved.starts_with("git") {
            let Ok(Spec { kind: SpecKind::Git(g), .. }) = Spec::resolve(None, resolved, Path::new("/")) else {
                return Err(anyhow!("invalid git reference {resolved}"));
            };
            let sha = g.committish.clone().ok_or_else(|| anyhow!("{resolved} is not pinned to a commit"))?;
            return self.git(&g, &sha).await;
        }
        let _held = self.held.acquire().await?;
        let data = match resolved.strip_prefix("file:") {
            Some(p) => Bytes::from(tokio::fs::read(p).await.map_err(|e| CodeError::new("ENOENT", format!("cannot read {p}: {e}")))?),
            None if resolved.starts_with("http") => {
                add(&counter::DOWNLOADED, 1);
                self.client.tarball(&self.client.tarball_url(resolved, name), id).await?
            }
            None => return Err(anyhow!("{id}: cannot install from {resolved:?}")),
        };
        self.store(data, want, id).await
    }

    async fn store(&self, data: Bytes, want: Option<Integrity>, id: &str) -> Result<Fetched> {
        let _cpu = self.cpu.clone().acquire_owned().await?;
        let (cache, id) = (self.cache.clone(), id.to_string());
        let (integrity, dir) =
            tokio::task::spawn_blocking(move || hoistpm_extractor::store(&cache, &data, want.as_ref(), &id)).await??;
        Ok(Fetched { integrity, dir })
    }

    /// Manifest of a non-registry dependency, and what to record for it.
    pub async fn resolve(&self, name: &str, spec: &Spec) -> Result<(Manifest, String, Option<String>), CodeError> {
        self.resolve_inner(name, spec).await.map_err(to_code)
    }
    async fn resolve_inner(&self, name: &str, spec: &Spec) -> Result<(Manifest, String, Option<String>)> {
        let (resolved, f) = match &spec.kind {
            SpecKind::Remote(u) => (u.clone(), self.ensure(name, u, u, None).await?),
            SpecKind::File(p) => {
                let r = format!("file:{}", p.display());
                let f = self.ensure(name, &r, &r, None).await?;
                (r, f)
            }
            SpecKind::Git(g) => {
                let sha = self.git_resolve(g).await?;
                let r = g.resolved(&sha) + &g.subdir.as_ref().map(|d| format!("::path:{d}")).unwrap_or_default();
                let f = self.ensure(name, &r, &r, None).await?;
                (r, f)
            }
            _ => return Err(anyhow!("{} is not a remote specifier", spec.raw)),
        };
        let m = Manifest::read(&f.dir)?;
        Ok((m, resolved, Some(f.integrity.to_string())))
    }

    /// Remember which stored package an immutable reference produced.
    fn recall(&self, key: &str) -> Option<Fetched> {
        let (_, b) = self.cache.read_metadata("hoistpm://resolved", &hoistpm_integrity::sha256_hex(key.as_bytes()))?;
        let integrity = Integrity::parse(std::str::from_utf8(&b).ok()?)?;
        self.cache.lookup(&integrity).map(|dir| Fetched { integrity, dir })
    }
    fn remember(&self, key: &str, f: &Fetched) {
        let k = hoistpm_integrity::sha256_hex(key.as_bytes());
        let _ = self.cache.write_metadata("hoistpm://resolved", &k, &Validators::default(), f.integrity.to_string().as_bytes());
    }

    async fn git(&self, g: &Git, sha: &str) -> Result<Fetched> {
        let key = g.resolved(sha) + g.subdir.as_deref().unwrap_or("");
        if let Some(f) = self.recall(&key) {
            add(&counter::REUSED, 1);
            return Ok(f);
        }
        if self.client.mode == CacheMode::Offline {
            return Err(CodeError::new("ENOTCACHED", format!("{key} is not cached and cache mode is 'offline'")).into());
        }
        add(&counter::DOWNLOADED, 1);
        // GitHub serves commits as tarballs, unless a build step needs a clone.
        let mut tree: Option<tempfile::TempDir> = None;
        let mut sub = PathBuf::new();
        if let Some(u) = g.hosted.as_ref().and_then(|h| h.tarball(sha)) {
            if let Ok(b) = self.client.tarball(&u, &key).await {
                let t = self.cache.staging()?;
                let p = t.path().to_path_buf();
                tokio::task::spawn_blocking(move || hoistpm_extractor::extract(&b, &p)).await??;
                tree = Some(t);
            }
        }
        let tree = match tree {
            Some(t) => t,
            None => {
                let t = self.cache.staging()?;
                git::checkout(g, sha, t.path()).await?;
                t
            }
        };
        if let Some(d) = &g.subdir {
            sub = fsutil::normalize(Path::new(d));
            if sub.starts_with("..") || sub.is_absolute() {
                return Err(anyhow!("git path {d} is outside of the repository"));
            }
        }
        let dir = tree.path().join(sub);
        let m = Manifest::read(&dir)?;
        if m.scripts.contains_key("prepare") {
            let name = m.name.clone().unwrap_or_default();
            if (self.prepare_allowed)(&name) {
                git::prepare(&dir).await?;
            } else {
                tracing::warn!("{name}: not running the prepare script of a git dependency");
            }
        }
        let packed = tokio::task::spawn_blocking(move || hoistpm_extractor::pack(&dir)).await??;
        let f = self.store(Bytes::from(packed.tarball), None, &key).await?;
        self.remember(&key, &f);
        Ok(f)
    }

    async fn git_resolve(&self, g: &Git) -> Result<String> {
        let want = g.committish.as_deref().unwrap_or("HEAD");
        if want.len() == 40 && want.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(want.to_ascii_lowercase());
        }
        if self.client.mode == CacheMode::Offline {
            return Err(CodeError::new("ENOTCACHED", format!("cannot resolve {} while offline", g.url)).into());
        }
        git::resolve_ref(g, want).await
    }
}
