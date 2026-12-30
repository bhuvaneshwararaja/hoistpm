//! Layered configuration: CLI flags, environment, project, user and global
//! `.npmrc` files, in npm's order of precedence.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use hoistpm_manifest::fsutil;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub const DEFAULT_REGISTRY: &str = "https://registry.npmjs.org/";

#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Highest precedence first.
    layers: Vec<(String, BTreeMap<String, String>)>,
    pub cwd: PathBuf,
    /// Nearest directory with a `package.json` or `node_modules`.
    pub root: PathBuf,
}

/// Parse the ini dialect used by `.npmrc`, expanding `${VAR}`.
pub fn parse_npmrc(text: &str, env: &dyn Fn(&str) -> Option<String>) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with([';', '#', '[']) {
            continue;
        }
        let (k, v) = line.split_once('=').map(|(k, v)| (k.trim(), v.trim())).unwrap_or((line, "true"));
        let v = match v.as_bytes() {
            [b'"', .., b'"'] | [b'\'', .., b'\''] => &v[1..v.len() - 1],
            _ => v.split(" ;").next().unwrap().split(" #").next().unwrap().trim(),
        };
        let (k, v) = (expand(k, env), expand(v, env));
        match k.strip_suffix("[]") {
            Some(k) => out.entry(k.into()).and_modify(|o| *o += &format!("\n{v}")).or_insert(v),
            None => out.entry(k).and_modify(|o| o.clone_from(&v)).or_insert(v),
        };
    }
    out
}

fn expand(s: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out += &rest[..i];
        let Some(j) = rest[i..].find('}') else { break };
        let name = &rest[i + 2..i + j];
        let (var, optional) = name.strip_suffix('?').map_or((name, false), |n| (n, true));
        match env(var) {
            Some(v) => out += &v,
            None if optional => {}
            None => out += &rest[i..=i + j],
        }
        rest = &rest[i + j + 1..];
    }
    out + rest
}

fn find_root(cwd: &Path) -> PathBuf {
    for d in cwd.ancestors() {
        if d.file_name().is_some_and(|n| n == "node_modules") {
            continue;
        }
        if d.join("package.json").is_file() || d.join("node_modules").is_dir() {
            return d.to_path_buf();
        }
    }
    cwd.to_path_buf()
}

impl Config {
    pub fn load(cwd: &Path, cli: BTreeMap<String, String>) -> Config {
        let mut env = BTreeMap::new();
        for (k, v) in std::env::vars() {
            let l = k.to_ascii_lowercase();
            if let Some(n) = l.strip_prefix("npm_config_").filter(|_| !v.is_empty()) {
                // Scoped credentials keep their case and underscores.
                let key = if n.starts_with("//") { k[11..].to_string() } else { n.trim_start_matches('_').replace('_', "-") };
                env.insert(key, v);
            }
        }
        let root = cli.get("prefix").filter(|_| !cli.contains_key("global")).map(|p| cwd.join(p)).unwrap_or_else(|| {
            if cli.contains_key("global") { cwd.to_path_buf() } else { workspace_root(find_root(cwd)) }
        });
        let mut c = Config { layers: vec![("cli".into(), cli), ("env".into(), env)], cwd: cwd.into(), root };
        let read = |p: &Path| {
            std::fs::read_to_string(p).map(|t| parse_npmrc(&t, &|k| std::env::var(k).ok())).unwrap_or_default()
        };
        let user = c.user_config();
        let project = c.root.join(".npmrc");
        if project != user && !c.flag("global") {
            c.layers.push(("project".into(), read(&project)));
        }
        c.layers.push(("user".into(), read(&user)));
        let global = c.get("globalconfig").map(PathBuf::from).or_else(|| Some(c.global_prefix()?.join("etc/npmrc")));
        if let Some(g) = global {
            c.layers.push(("global".into(), read(&g)));
        }
        c
    }

    /// Build from explicit values, for tests and embedding.
    pub fn from_map(root: &Path, m: BTreeMap<String, String>) -> Config {
        Config { layers: vec![("cli".into(), m)], cwd: root.into(), root: root.into() }
    }

    pub fn user_config(&self) -> PathBuf {
        self.get("userconfig").map(PathBuf::from).unwrap_or_else(|| fsutil::home().join(".npmrc"))
    }
    pub fn get(&self, k: &str) -> Option<&str> {
        self.layers.iter().find_map(|(_, l)| l.get(k)).map(String::as_str)
    }
    pub fn source(&self, k: &str) -> Option<&str> {
        self.layers.iter().find(|(_, l)| l.contains_key(k)).map(|(n, _)| n.as_str())
    }
    pub fn set(&mut self, k: &str, v: &str) {
        self.layers[0].1.insert(k.into(), v.into());
    }
    pub fn flag_or(&self, k: &str, default: bool) -> bool {
        match self.get(k) {
            Some(v) => !matches!(v, "false" | "0" | "null" | "no" | ""),
            None => default,
        }
    }
    pub fn flag(&self, k: &str) -> bool {
        self.flag_or(k, false)
    }
    pub fn num(&self, k: &str, default: u64) -> u64 {
        self.get(k).and_then(|v| v.parse().ok()).unwrap_or(default)
    }
    pub fn list(&self, k: &str) -> Vec<String> {
        self.get(k).map(|v| v.split(['\n', ',']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default()
    }
    /// Policies of every layer. A project's `.npmrc` adds to the user's and the
    /// machine's; if it replaced them, any repository could switch them off.
    pub fn policies(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for v in self.layers.iter().filter_map(|(_, l)| l.get("policy")) {
            for p in v.split(['\n', ',']).map(str::trim).filter(|p| !p.is_empty()) {
                if !out.iter().any(|o| o == p) {
                    out.push(p.into());
                }
            }
        }
        out
    }
    pub fn entries(&self) -> Vec<(&str, &str, &str)> {
        let mut seen = std::collections::HashSet::new();
        let it = self.layers.iter().flat_map(|(n, l)| l.iter().map(move |(k, v)| (n.as_str(), k.as_str(), v.as_str())));
        it.filter(|(_, k, _)| seen.insert(*k)).collect()
    }

    /// Dependency types to leave out of `node_modules`.
    pub fn omit(&self) -> Vec<String> {
        let mut o = self.list("omit");
        let prod = match self.get("omit") {
            Some(_) => false,
            None => {
                self.flag("production")
                    || matches!(self.get("only"), Some("prod" | "production"))
                    || std::env::var("NODE_ENV").is_ok_and(|v| v == "production")
            }
        };
        if prod {
            o.push("dev".into());
        }
        if self.get("optional") == Some("false") {
            o.push("optional".into());
        }
        let inc = self.list("include");
        o.retain(|x| !inc.contains(x));
        o
    }

    pub fn registry(&self) -> String {
        slash(self.get("registry").unwrap_or(DEFAULT_REGISTRY))
    }
    pub fn registry_for(&self, name: &str) -> String {
        name.starts_with('@')
            .then(|| self.get(&format!("{}:registry", name.split('/').next().unwrap())))
            .flatten()
            .map(slash)
            .unwrap_or_else(|| self.registry())
    }

    /// Credentials for a URL: looked up by host and path prefix only, so that
    /// tokens are never sent to a registry they were not configured for.
    pub fn auth_for(&self, url: &str) -> Option<String> {
        let u = url::Url::parse(url).ok()?;
        let host = match u.port() {
            Some(p) => format!("{}:{p}", u.host_str()?),
            None => u.host_str()?.to_string(),
        };
        let mut path = u.path().to_string();
        loop {
            path.truncate(path.rfind('/').map_or(0, |i| i + 1));
            for p in [path.as_str(), path.trim_end_matches('/')] {
                let key = |k: &str| self.get(&format!("//{host}{p}:{k}")).filter(|v| !v.is_empty() && !v.contains("${"));
                if let Some(t) = key("_authToken") {
                    return Some(format!("Bearer {t}"));
                }
                if let Some(a) = key("_auth") {
                    return Some(format!("Basic {a}"));
                }
                if let (Some(u), Some(p)) = (key("username"), key("_password")) {
                    let pw = B64.decode(p).ok().and_then(|b| String::from_utf8(b).ok())?;
                    return Some(format!("Basic {}", B64.encode(format!("{u}:{pw}"))));
                }
            }
            if path.len() <= 1 {
                return None;
            }
            path.pop();
        }
    }

    /// hoistpm's own cache; deliberately not npm's, whose layout is different.
    pub fn cache_dir(&self) -> PathBuf {
        std::env::var_os("HOISTPM_CACHE")
            .map(PathBuf::from)
            .or_else(|| self.get("hoistpm-cache").map(PathBuf::from))
            .unwrap_or_else(|| fsutil::home().join(".hoistpm"))
    }

    pub fn global_prefix(&self) -> Option<PathBuf> {
        if let Some(p) = self.get("prefix") {
            return Some(self.cwd.join(p));
        }
        let node = hoistpm_manifest::fsutil::canonicalize(&find_in_path("node")?).ok()?;
        let bin = node.parent()?;
        Some(if cfg!(windows) { bin.into() } else { bin.parent()?.into() })
    }
    pub fn global_modules(&self) -> Option<PathBuf> {
        self.global_prefix().map(|p| if cfg!(windows) { p } else { p.join("lib") })
    }
}

fn slash(s: &str) -> String {
    format!("{}/", s.trim_end_matches('/'))
}

/// Inside a workspace package, operate on the project that owns it.
fn workspace_root(dir: PathBuf) -> PathBuf {
    for up in dir.ancestors().skip(1) {
        if let Ok(m) = hoistpm_manifest::Manifest::read(up) {
            if !m.workspaces.is_null() && owns(up, &m.workspaces, &dir) {
                return up.to_path_buf();
            }
        }
    }
    dir
}
fn owns(root: &Path, ws: &serde_json::Value, dir: &Path) -> bool {
    let rel = fsutil::relative(root, dir);
    let pats = ws.as_array().or_else(|| ws.get("packages").and_then(|p| p.as_array()));
    pats.is_some_and(|a| {
        a.iter().filter_map(|p| p.as_str()).any(|p| {
            let p: Vec<&str> = p.trim_start_matches("./").trim_end_matches('/').split('/').collect();
            let r: Vec<&str> = rel.split('/').collect();
            if let Some(i) = p.iter().position(|s| *s == "**") {
                return r.len() >= i && p[..i].iter().zip(&r).all(|(p, r)| seg(p, r));
            }
            p.len() == r.len() && p.iter().zip(&r).all(|(p, r)| seg(p, r))
        })
    })
}
fn seg(p: &str, s: &str) -> bool {
    match p.split_once('*') {
        Some((a, b)) => s.len() >= a.len() + b.len() && s.starts_with(a) && s.ends_with(b.trim_start_matches('*')),
        None => p == s,
    }
}

pub fn find_in_path(cmd: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ""] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|d| exts.iter().map(move |e| d.join(format!("{cmd}{e}"))))
        .find(|p| p.is_file())
}

/// Edit one key of an `.npmrc`, leaving everything else untouched.
pub fn edit_npmrc(path: &Path, changes: &HashMap<String, Option<String>>) -> std::io::Result<()> {
    // An unreadable file must not be mistaken for an empty one and replaced.
    let text = match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        r => r.map_err(|e| std::io::Error::new(e.kind(), format!("cannot read {}: {e}", path.display())))?,
    };
    let mut left = changes.clone();
    let mut out: Vec<String> = vec![];
    for l in text.lines() {
        let k = l.split('=').next().unwrap().trim();
        match changes.get(k) {
            Some(Some(v)) if left.remove(k).is_some() => out.push(format!("{k}={v}")),
            Some(_) => {
                left.remove(k);
            }
            None => out.push(l.into()),
        }
    }
    out.extend(left.into_iter().filter_map(|(k, v)| v.map(|v| format!("{k}={v}"))));
    let text = out.join("\n") + "\n";
    // The file may have been world-readable until it received a secret.
    let secret = ["_auth", "_password"].iter().any(|k| text.contains(k));
    match secret || !path.exists() {
        true => fsutil::write_private(path, text.as_bytes()),
        false => fsutil::write_atomic(path, text.as_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cfg(rc: &str) -> Config {
        let m = parse_npmrc(rc, &|k| (k == "TOK").then(|| "s3cret".to_string()));
        Config::from_map(Path::new("/p"), m)
    }
    #[test]
    fn unreadable_npmrc_is_kept() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join(".npmrc");
        std::fs::write(&f, b"a=\xff\n").unwrap();
        assert!(edit_npmrc(&f, &HashMap::from([("b".into(), Some("1".into()))])).is_err());
        assert_eq!(std::fs::read(&f).unwrap(), b"a=\xff\n");
    }
    #[test]
    fn auth_is_scoped_to_host_and_path() {
        let c = cfg("//npm.corp.io/team/:_authToken=${TOK}\n@corp:registry=https://npm.corp.io/team\n; c\nomit[]=dev\nomit[]=peer");
        assert_eq!(c.registry_for("@corp/x"), "https://npm.corp.io/team/");
        assert_eq!(c.registry_for("x"), DEFAULT_REGISTRY);
        assert_eq!(c.auth_for("https://npm.corp.io/team/@corp%2fx").as_deref(), Some("Bearer s3cret"));
        assert_eq!(c.auth_for("https://npm.corp.io/team/x/-/x-1.tgz").as_deref(), Some("Bearer s3cret"));
        assert_eq!(c.auth_for("https://npm.corp.io/other/x"), None);
        assert_eq!(c.auth_for("https://npm.corp.io.evil.com/team/x"), None);
        assert_eq!(c.auth_for("https://npm.corp.io:8080/team/x"), None);
        assert_eq!(c.omit(), ["dev", "peer"]);
    }
    #[test]
    fn unresolved_variables_are_not_sent() {
        assert_eq!(cfg("//r.io/:_authToken=${NOPE}").auth_for("https://r.io/x"), None);
    }
}
