use anyhow::{Context, Result};
use hoistpm_cache::Cache;
use hoistpm_config::{find_in_path, Config};
use hoistpm_fetcher::Fetcher;
use hoistpm_manifest::{fsutil, Manifest, Platform};
use hoistpm_registry::Client;
use hoistpm_security::Policy;
use hoistpm_semver::Version;
use serde_json::{json, Value};
use std::io::IsTerminal;
use std::sync::Arc;
use tokio::sync::OnceCell;

/// Shared state of one invocation.
pub struct Ctx {
    pub cfg: Arc<Config>,
    pub cache: Cache,
    pub client: Arc<Client>,
    pub fetcher: Fetcher,
    pub policy: Arc<Policy>,
    pub json: bool,
    /// Name of the command, exposed to scripts as `npm_command`.
    pub command: String,
    platform: OnceCell<Platform>,
}

impl Ctx {
    pub async fn new(cfg: Config, command: &str) -> Result<Arc<Ctx>> {
        let cfg = Arc::new(cfg);
        let cache = Cache::new(cfg.cache_dir());
        let mut client = Client::new(cfg.clone(), cache.clone());
        let policy = load_policy(&cfg, &client, &cache).await?;
        // Release ages are only part of the full metadata.
        client.full |= policy.minimum_release_age_days > 0.0;
        let policy = Arc::new(policy);
        let client = Arc::new(client);
        let (p, scripts) = (policy.clone(), !cfg.flag("ignore-scripts"));
        let guard = Box::new(move |n: &str| scripts && p.scripts_allowed(n, "0.0.0"));
        Ok(Arc::new(Ctx {
            fetcher: Fetcher::new(client.clone(), guard),
            json: cfg.flag("json"),
            command: command.into(),
            platform: OnceCell::new(),
            cfg,
            cache,
            client,
            policy,
        }))
    }

    /// The system packages are installed for, including the Node version.
    pub async fn platform(&self) -> &Platform {
        self.platform
            .get_or_init(|| async {
                let mut p = Platform::current();
                for (k, slot) in [("os", &mut p.os), ("cpu", &mut p.cpu)] {
                    if let Some(v) = self.cfg.get(k) {
                        *slot = v.into();
                    }
                }
                if let Some(v) = self.cfg.get("libc") {
                    p.libc = Some(v.into());
                }
                p.node = match self.cfg.get("node-version") {
                    Some(v) => Version::parse_loose(v),
                    None => self.detect_node().await,
                };
                p
            })
            .await
    }

    /// Starting Node takes longer than most of our work, so remember its
    /// version for as long as the binary does not change.
    async fn detect_node(&self) -> Option<Version> {
        let bin = hoistpm_manifest::fsutil::canonicalize(&find_in_path("node")?).ok()?;
        let m = std::fs::metadata(&bin).ok()?;
        let mtime = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
        let key = format!("{}:{}:{mtime}", bin.display(), m.len());
        let file = self.cache.root().join("node-version.json");
        let mut known: Value = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({}));
        if let Some(v) = known.get(&key).and_then(Value::as_str) {
            return Version::parse_loose(v);
        }
        let o = tokio::process::Command::new(&bin).args(["-p", "process.version"]).output().await.ok()?;
        let v = Version::parse_loose(String::from_utf8_lossy(&o.stdout).trim())?;
        // Version-manager shims print whatever is active; only trust binaries.
        if m.len() > 1 << 20 {
            if !known.is_object() {
                known = json!({});
            }
            known[key] = json!(v.to_string());
            let _ = fsutil::write_atomic(&file, known.to_string().as_bytes());
        }
        Some(v)
    }

    pub async fn runner(&self) -> hoistpm_lifecycle::Runner {
        let v = self.platform().await.node.as_ref().map(|v| format!("v{v}"));
        hoistpm_lifecycle::Runner::new(&self.cfg, &self.command, v.as_deref())
    }

    /// Cutoff for new versions, from `--before` or the release-age policy.
    pub fn before(&self) -> Option<String> {
        let age = self.policy.minimum_release_age_days.max(self.cfg.get("min-release-age").and_then(|v| v.parse().ok()).unwrap_or(0.0));
        let policy = (age > 0.0).then(|| iso(hoistpm_cache::now().saturating_sub((age * 86400.0) as u64)));
        match (self.cfg.get("before").map(String::from), policy) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub fn warn(&self, m: impl std::fmt::Display) {
        if !matches!(self.cfg.get("loglevel"), Some("silent" | "error")) {
            eprintln!("hoistpm warn {m}");
        }
    }
    pub fn say(&self, m: impl std::fmt::Display) {
        if !self.json && !matches!(self.cfg.get("loglevel"), Some("silent")) {
            println!("{m}");
        }
    }
    pub fn interactive(&self) -> bool {
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal() && std::env::var_os("CI").is_none()
    }
    pub fn progress(&self) -> bool {
        self.cfg.flag_or("progress", true) && self.interactive() && !self.json
    }
}

/// Organization policies (`policy=` in any `.npmrc`, a path or URL) combined
/// with the project's own. A policy that cannot be loaded is an error.
async fn load_policy(cfg: &Config, client: &Client, cache: &Cache) -> Result<Policy> {
    let mut p = Policy::default();
    for src in cfg.policies() {
        let text = if src.starts_with("https://") || src.starts_with("http://localhost") || src.starts_with("http://127.0.0.1") {
            match client.get_external(&src).await {
                Ok(b) => {
                    let _ = cache.write_metadata("hoistpm://policy", &hoistpm_integrity::sha256_hex(src.as_bytes()), &Default::default(), &b);
                    String::from_utf8(b.to_vec())?
                }
                // Stay enforceable offline with the last known copy.
                Err(e) => match cache.read_metadata("hoistpm://policy", &hoistpm_integrity::sha256_hex(src.as_bytes())) {
                    Some((_, b)) => String::from_utf8(b)?,
                    None => return Err(e).with_context(|| format!("cannot load organization policy {src}")),
                },
            }
        } else if src.contains("://") {
            anyhow::bail!("organization policy must be a file or an https URL: {src}");
        } else {
            let f = cfg.root.join(&src);
            std::fs::read_to_string(&f).with_context(|| format!("cannot load organization policy {}", f.display()))?
        };
        p = p.merge(Policy::parse(&text, &src)?);
    }
    if let Some(own) = Policy::load(&cfg.root.join("hoistpm-policy.json"))? {
        p = p.merge(own);
    }
    if !cfg.flag("global") {
        if let Ok(v) = Manifest::read_value(&cfg.root) {
            p = p.with_project(&v);
        }
    }
    Ok(p)
}

pub fn iso(secs: u64) -> String {
    let (days, s) = ((secs / 86400) as i64, secs % 86400);
    // Civil-from-days, Howard Hinnant.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// Current time, or `SOURCE_DATE_EPOCH` for reproducible documents.
pub fn iso_now() -> String {
    iso(std::env::var("SOURCE_DATE_EPOCH").ok().and_then(|v| v.parse().ok()).unwrap_or_else(hoistpm_cache::now))
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(super::iso(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(super::iso(1_798_502_399), "2026-12-28T23:59:59Z");
    }
}
