//! Registry HTTP client: packuments, tarballs, publishing and advisories.

mod packument;
pub use packument::{Packument, PickOptions};

use anyhow::{Context, Result};
use bytes::Bytes;
use dashmap::DashMap;
pub use reqwest::Method;
use reqwest::{header, StatusCode};
use crate::cache::{now, Cache, Validators};
use crate::config::{Config, DEFAULT_REGISTRY};
use crate::manifest::{fail, CodeError, Manifest};
use crate::telemetry::{add, counter};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::{OnceCell, OwnedSemaphorePermit, Semaphore};

const CORGI: &str = "application/vnd.npm.install-v1+json; q=1.0, application/json; q=0.8, */*";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheMode {
    /// Revalidate once the registry's max-age has passed.
    Default,
    /// Use whatever is cached, fetch only what is missing.
    PreferOffline,
    /// Never touch the network.
    Offline,
    /// Always revalidate.
    PreferOnline,
}

type Shared<T> = Arc<OnceCell<Result<T, CodeError>>>;

pub struct Client {
    pub cfg: Arc<Config>,
    pub cache: Cache,
    pub mode: CacheMode,
    /// Request full packuments, needed for publish times.
    pub full: bool,
    http: OnceLock<reqwest::Client>,
    tar: OnceLock<reqwest::Client>,
    packuments: DashMap<String, Shared<Arc<Packument>>>,
    /// Held until a document is in the cache, which bounds memory.
    meta_slots: Arc<Semaphore>,
    tar_slots: Semaphore,
}

fn coded(code: &'static str, e: impl std::fmt::Display) -> CodeError {
    CodeError::new(code, e.to_string())
}

/// Error chains from reqwest hide the useful part at the bottom.
fn root_cause(e: &reqwest::Error) -> String {
    let mut s = e.to_string();
    let mut c: Option<&dyn std::error::Error> = std::error::Error::source(e);
    while let Some(x) = c {
        s = format!("{s}: {x}");
        c = x.source();
    }
    s
}

pub fn escape(name: &str) -> String {
    name.replace('/', "%2f")
}

impl Client {
    pub fn new(cfg: Arc<Config>, cache: Cache) -> Client {
        let mode = if cfg.flag("offline") {
            CacheMode::Offline
        } else if cfg.flag("prefer-offline") {
            CacheMode::PreferOffline
        } else if cfg.flag("prefer-online") {
            CacheMode::PreferOnline
        } else {
            CacheMode::Default
        };
        let max = cfg.num("maxsockets", 96) as usize;
        Client {
            full: cfg.get("before").is_some(),
            cfg,
            cache,
            mode,
            http: OnceLock::new(),
            tar: OnceLock::new(),
            packuments: DashMap::new(),
            meta_slots: Arc::new(Semaphore::new(max.max(1))),
            tar_slots: Semaphore::new(max.clamp(1, 64)),
        }
    }

    fn build(&self, tarballs: bool) -> Result<reqwest::Client> {
        let c = &self.cfg;
        let mut b = reqwest::Client::builder()
            .user_agent(user_agent())
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_millis(c.num("fetch-timeout", 60_000)))
            .pool_idle_timeout(Duration::from_secs(30))
            .tcp_nodelay(true);
        if tarballs {
            // A tarball must arrive exactly as published for its hash to
            // match, so transparent decompression is off. Separate HTTP/1.1
            // connections also avoid one TCP window limiting everything.
            b = b.no_gzip().no_brotli().http1_only().pool_max_idle_per_host(64);
        } else {
            // Fixed windows: adaptive ones have been seen to stall under many
            // concurrent streams. Pings expose connections that died silently.
            b = b
                .http2_initial_stream_window_size(4 << 20)
                .http2_initial_connection_window_size(64 << 20)
                .http2_keep_alive_interval(Duration::from_secs(10))
                .http2_keep_alive_timeout(Duration::from_secs(15));
        }
        for (k, scheme) in [("https-proxy", "https"), ("proxy", "http")] {
            if let Some(p) = c.get(k).filter(|p| !p.is_empty() && *p != "null" && *p != "false") {
                let no = c.get("noproxy").and_then(reqwest::NoProxy::from_string);
                let p = if scheme == "https" { reqwest::Proxy::https(p)? } else { reqwest::Proxy::http(p)? };
                b = b.proxy(p.no_proxy(no));
            }
        }
        if !c.flag_or("strict-ssl", true) {
            b = b.danger_accept_invalid_certs(true);
        }
        let files = c.get("cafile").map(String::from).into_iter().chain(std::env::var("NODE_EXTRA_CA_CERTS").ok());
        for f in files.filter(|f| !f.is_empty()) {
            let pem = std::fs::read(&f).with_context(|| format!("cannot read CA file {f}"))?;
            for cert in reqwest::Certificate::from_pem_bundle(&pem)? {
                b = b.add_root_certificate(cert);
            }
        }
        if let Some(ca) = c.get("ca").filter(|c| c.contains("BEGIN CERTIFICATE")) {
            for cert in reqwest::Certificate::from_pem_bundle(ca.replace("\\n", "\n").as_bytes())? {
                b = b.add_root_certificate(cert);
            }
        }
        Ok(b.build()?)
    }
    fn client(&self, tarballs: bool) -> Result<&reqwest::Client, CodeError> {
        let slot = if tarballs { &self.tar } else { &self.http };
        if let Some(c) = slot.get() {
            return Ok(c);
        }
        let c = self.build(tarballs).map_err(|e| coded("ECONFIG", format!("{e:#}")))?;
        Ok(slot.get_or_init(|| c))
    }

    /// GET with retries on transient failures.
    async fn get(&self, url: &str, tarballs: bool, headers: &[(header::HeaderName, String)]) -> Result<(StatusCode, header::HeaderMap, Bytes), CodeError> {
        let client = self.client(tarballs)?;
        let retries = self.cfg.num("fetch-retries", 2);
        let mut attempt = 0;
        loop {
            add(&counter::REQUESTS, 1);
            let mut r = client.get(url);
            for (k, v) in headers {
                r = r.header(k, v);
            }
            if let Some(a) = self.cfg.auth_for(url) {
                r = r.header(header::AUTHORIZATION, a);
            }
            let res = async {
                let r = r.send().await?;
                let (s, h) = (r.status(), r.headers().clone());
                Ok::<_, reqwest::Error>((s, h, r.bytes().await?))
            }
            .await;
            let (why, wait) = match res {
                Ok((s, h, b)) => {
                    let transient = s.is_server_error() || matches!(s.as_u16(), 408 | 420 | 429);
                    if !transient || attempt >= retries {
                        add(&counter::BYTES, b.len() as u64);
                        return Ok((s, h, b));
                    }
                    let after = h.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
                    (s.to_string(), after.map(|s| s.min(60) * 1000))
                }
                Err(e) if attempt >= retries || e.is_builder() => {
                    let code = if e.is_timeout() { "ETIMEDOUT" } else { "ENETWORK" };
                    return Err(coded(code, format!("request to {url} failed: {}", root_cause(&e))));
                }
                Err(e) => (root_cause(&e), None),
            };
            attempt += 1;
            let base = self.cfg.num("fetch-retry-mintimeout", 1000) * 4u64.pow(attempt as u32 - 1);
            let wait = wait.unwrap_or(base).min(self.cfg.num("fetch-retry-maxtimeout", 60_000));
            tracing::warn!("retry {attempt}/{retries} for {url} in {wait}ms: {why}");
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
    }

    /// Package metadata; concurrent callers share a single request.
    pub async fn packument(&self, name: &str) -> Result<Arc<Packument>, CodeError> {
        let cell = self.packuments.entry(name.to_string()).or_default().clone();
        cell.get_or_init(|| self.load_packument(name)).await.clone()
    }

    async fn load_packument(&self, name: &str) -> Result<Arc<Packument>, CodeError> {
        let slot = self.meta_slots.clone().acquire_owned().await.unwrap();
        let registry = self.cfg.registry_for(name);
        let key = if self.full { format!("{name}~full") } else { name.to_string() };
        let (cache, reg, k) = (self.cache.clone(), registry.clone(), key.clone());
        let cached = tokio::task::spawn_blocking(move || cache.read_metadata(&reg, &k)).await.unwrap();
        let parse = |body: Bytes, name: &str| {
            let name = name.to_string();
            async move {
                tokio::task::spawn_blocking(move || Packument::parse(&name, body)).await.unwrap().map(Arc::new)
            }
        };
        let mut headers = vec![(header::ACCEPT, if self.full { "application/json" } else { CORGI }.to_string())];
        let mut stale = None;
        if let Some((v, body)) = cached {
            let body = Bytes::from(body);
            let usable = match self.mode {
                CacheMode::Offline | CacheMode::PreferOffline => true,
                CacheMode::Default => v.fresh_until > now(),
                CacheMode::PreferOnline => false,
            };
            if usable {
                if let Ok(p) = parse(body, name).await {
                    return Ok(p);
                }
            } else {
                if let Some(e) = &v.etag {
                    headers.push((header::IF_NONE_MATCH, e.clone()));
                } else if let Some(l) = &v.last_modified {
                    headers.push((header::IF_MODIFIED_SINCE, l.clone()));
                }
                stale = Some((v, body));
            }
        }
        if self.mode == CacheMode::Offline {
            return Err(coded("ENOTCACHED", format!("request to {registry}{name} failed: cache mode is 'offline' but no cached response is available.")));
        }
        let url = format!("{registry}{}", escape(name));
        let (mut status, mut h, mut body) = self.get(&url, false, &headers).await?;
        if status == StatusCode::NOT_MODIFIED {
            add(&counter::NOT_MODIFIED, 1);
            if let Some((mut v, old)) = stale {
                v.fresh_until = now() + max_age(&h);
                if let Ok(p) = parse(old.clone(), name).await {
                    self.store(registry, key, v, old, slot);
                    return Ok(p);
                }
            }
            // The cached copy is corrupt: ask again without validators.
            headers.truncate(1);
            (status, h, body) = self.get(&url, false, &headers).await?;
        }
        check_status(status, &url, &format!("'{name}'"), &body)?;
        let p = parse(body.clone(), name).await?;
        let get = |k| h.get(k).and_then(|v: &header::HeaderValue| v.to_str().ok()).map(String::from);
        let v = Validators { etag: get(header::ETAG), last_modified: get(header::LAST_MODIFIED), fresh_until: now() + max_age(&h) };
        self.store(registry, key, v, body, slot);
        Ok(p)
    }

    /// The full document of one version, which has fields that abbreviated
    /// metadata lacks (`libc`, `license`). Versions are immutable, so it is
    /// cached without expiry.
    pub async fn version(&self, name: &str, version: &str) -> Result<Manifest, CodeError> {
        let registry = self.cfg.registry_for(name);
        let key = format!("{name}@{version}");
        if let Some((_, b)) = self.cache.read_metadata(&registry, &key) {
            if let Ok(v) = serde_json::from_slice::<Value>(&b) {
                return Ok(Manifest::from_value(&v));
            }
        }
        if self.mode == CacheMode::Offline {
            return Err(coded("ENOTCACHED", format!("{key} is not cached")));
        }
        let slot = self.meta_slots.clone().acquire_owned().await.unwrap();
        let url = format!("{registry}{}/{version}", escape(name));
        let (s, _, b) = self.get(&url, false, &[(header::ACCEPT, "application/json".into())]).await?;
        check_status(s, &url, &format!("'{key}'"), &b)?;
        let mut v: Value = serde_json::from_slice(&b).map_err(|e| coded("EBADMETADATA", format!("{url}: {e}")))?;
        // Keep only what is used; readmes can be large.
        if let Some(m) = v.as_object_mut() {
            m.retain(|k, _| matches!(k.as_str(), "name" | "version" | "libc" | "license" | "workspaces"));
        }
        self.store(registry, key, Validators::default(), v.to_string().into(), slot);
        Ok(Manifest::from_value(&v))
    }

    fn store(&self, registry: String, key: String, v: Validators, body: Bytes, slot: OwnedSemaphorePermit) {
        let cache = self.cache.clone();
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            if let Err(e) = cache.write_metadata(&registry, &key, &v, &body) {
                tracing::warn!("cannot cache metadata for {key}: {e}");
            }
        });
    }

    /// Point default-registry tarballs at the configured registry, so that a
    /// lockfile is portable between a mirror and npmjs.org.
    pub fn tarball_url(&self, url: &str, name: &str) -> String {
        let reg = self.cfg.registry_for(name);
        let from = match self.cfg.get("replace-registry-host").unwrap_or("npmjs") {
            "never" => return url.into(),
            "always" => url::Url::parse(url).ok().map(|u| format!("{}/", &u[..url::Position::BeforePath])).unwrap_or_default(),
            _ => DEFAULT_REGISTRY.to_string(),
        };
        match url.strip_prefix(&from) {
            Some(path) if reg != DEFAULT_REGISTRY => format!("{reg}{path}"),
            _ => url.into(),
        }
    }

    pub async fn tarball(&self, url: &str, what: &str) -> Result<Bytes, CodeError> {
        if self.mode == CacheMode::Offline {
            return Err(coded("ENOTCACHED", format!("{what} is not in the cache and cache mode is 'offline'")));
        }
        let _slot = self.tar_slots.acquire().await.unwrap();
        let (s, _, b) = self.get(url, true, &[]).await?;
        check_status(s, url, what, &b)?;
        Ok(b)
    }

    /// Any other registry endpoint, relative to `registry`.
    pub async fn api(&self, method: Method, registry: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        if self.mode == CacheMode::Offline {
            fail!("ENOTCACHED", "{path} needs the network, but cache mode is 'offline'");
        }
        let url = format!("{registry}{}", path.trim_start_matches('/'));
        let mut r = self.client(false)?.request(method, &url).header(header::ACCEPT, "application/json");
        if let Some(a) = self.cfg.auth_for(&url) {
            r = r.header(header::AUTHORIZATION, a);
        }
        if let Some(otp) = self.cfg.get("otp") {
            r = r.header("npm-otp", otp);
        }
        if let Some(b) = body {
            r = r.header(header::CONTENT_TYPE, "application/json").body(serde_json::to_vec(b)?);
        }
        let res = r.send().await.map_err(|e| coded("ENETWORK", format!("request to {url} failed: {}", root_cause(&e))))?;
        let otp = res.headers().get("www-authenticate").is_some_and(|v| v.to_str().is_ok_and(|v| v.to_lowercase().contains("otp")));
        let (s, b) = (res.status(), res.bytes().await?);
        if s == StatusCode::UNAUTHORIZED && otp {
            fail!("EOTP", "The registry asks for a one-time password. Repeat the command with --otp=<code>.");
        }
        check_status(s, &url, path, &b)?;
        if b.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&b).with_context(|| format!("invalid JSON from {url}"))
    }

    /// POST to an arbitrary endpoint without registry credentials.
    pub async fn post_external(&self, url: &str, headers: &[(String, String)], body: &Value) -> Result<()> {
        let mut r = self.client(false)?.post(url).timeout(Duration::from_secs(5)).header(header::CONTENT_TYPE, "application/json");
        for (k, v) in headers {
            r = r.header(k, v);
        }
        r.body(serde_json::to_vec(body)?).send().await?.error_for_status()?;
        Ok(())
    }
    pub async fn get_external(&self, url: &str) -> Result<Bytes> {
        let (s, _, b) = self.get(url, false, &[]).await?;
        check_status(s, url, url, &b)?;
        Ok(b)
    }
}

pub fn user_agent() -> String {
    format!("hoistpm/{} {} {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH)
}

fn max_age(h: &header::HeaderMap) -> u64 {
    let cc = h.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()).unwrap_or("");
    if cc.contains("no-store") || cc.contains("no-cache") {
        return 0;
    }
    cc.split(',').find_map(|p| p.trim().strip_prefix("max-age=")?.parse().ok()).unwrap_or(0)
}

fn check_status(s: StatusCode, url: &str, what: &str, body: &[u8]) -> Result<(), CodeError> {
    if s.is_success() {
        return Ok(());
    }
    let detail = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| ["error", "message", "reason"].iter().find_map(|k| v.get(k)?.as_str().map(String::from)))
        .map(|d| format!(" - {d}"))
        .unwrap_or_default();
    let head = format!("{} {} - {url}{detail}", s.as_u16(), s.canonical_reason().unwrap_or(""));
    Err(match s.as_u16() {
        404 => CodeError::new("E404", format!("{head}\n\n{what} is not in this registry.")),
        401 => CodeError::new("E401", format!("{head}\n\nYou may need to log in or provide a token for this registry.")),
        403 => CodeError::new("E403", head),
        409 => CodeError::new("E409", head),
        _ => CodeError::new("EHTTP", head),
    })
}
