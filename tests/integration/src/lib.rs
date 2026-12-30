//! A throwaway npm registry and a sandbox to run the real binary in.

use base64::Engine;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Default)]
struct State {
    packages: HashMap<String, Map<String, Value>>,
    tags: HashMap<String, Map<String, Value>>,
    times: HashMap<String, Map<String, Value>>,
    tarballs: HashMap<String, Vec<u8>>,
    advisories: Value,
    /// Required bearer token, if the registry is private.
    token: Option<String>,
    log: Vec<(String, String)>,
    /// Answer this many requests with 503 first.
    failures: usize,
    files: HashMap<String, Vec<u8>>,
}

#[derive(Clone)]
pub struct Registry {
    pub url: String,
    state: Arc<Mutex<State>>,
}

/// A gzipped tarball with everything below `package/`.
pub fn tarball(files: &[(&str, &str)]) -> Vec<u8> {
    let mut t = tar::Builder::new(flate2::write::GzEncoder::new(vec![], flate2::Compression::fast()));
    for (p, c) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(c.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        t.append_data(&mut h, format!("package/{p}"), c.as_bytes()).unwrap();
    }
    t.into_inner().unwrap().finish().unwrap()
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    pub fn new() -> Registry {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let r = Registry { url: format!("http://{}/", l.local_addr().unwrap()), state: Default::default() };
        let me = r.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let me = me.clone();
                std::thread::spawn(move || me.serve(c));
            }
        });
        r
    }

    /// Publish `name@version` with extra manifest fields and an `index.js`.
    pub fn add(&self, id: &str, fields: Value) -> &Self {
        self.add_files(id, fields, &[])
    }
    pub fn add_files(&self, id: &str, fields: Value, files: &[(&str, &str)]) -> &Self {
        let (name, version) = id.rsplit_once('@').unwrap();
        let mut m = json!({"name": name, "version": version});
        m.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        let text = m.to_string();
        let index = format!("module.exports = {id:?}");
        let mut all = vec![("package.json", text.as_str()), ("index.js", index.as_str())];
        all.extend(files);
        self.insert(name, version, m, tarball(&all));
        self
    }
    fn insert(&self, name: &str, version: &str, mut m: Value, tgz: Vec<u8>) {
        let base = name.rsplit('/').next().unwrap();
        let path = format!("{name}/-/{base}-{version}.tgz");
        m["dist"] = json!({"tarball": format!("{}{path}", self.url), "integrity": hoistpm_integrity::Integrity::compute(&tgz).to_string(), "shasum": hoistpm_integrity::sha1_hex(&tgz)});
        let s = m.get("scripts").cloned().unwrap_or_default();
        if ["preinstall", "install", "postinstall"].iter().any(|k| s.get(k).is_some()) {
            m["hasInstallScript"] = json!(true);
        }
        let mut st = self.state.lock().unwrap();
        st.tarballs.insert(path, tgz);
        st.packages.entry(name.into()).or_default().insert(version.into(), m);
        st.tags.entry(name.into()).or_default().insert("latest".into(), json!(version));
        st.times.entry(name.into()).or_default().entry(version).or_insert(json!("2020-01-01T00:00:00.000Z"));
    }
    pub fn tag(&self, name: &str, tag: &str, version: &str) -> &Self {
        self.state.lock().unwrap().tags.get_mut(name).unwrap().insert(tag.into(), json!(version));
        self
    }
    pub fn published(&self, id: &str, time: &str) -> &Self {
        let (n, v) = id.rsplit_once('@').unwrap();
        self.state.lock().unwrap().times.get_mut(n).unwrap().insert(v.into(), json!(time));
        self
    }
    /// Swap the tarball without changing the advertised hash.
    pub fn tamper(&self, id: &str, files: &[(&str, &str)]) {
        let (n, v) = id.rsplit_once('@').unwrap();
        let p = format!("{n}/-/{}-{v}.tgz", n.rsplit('/').next().unwrap());
        self.state.lock().unwrap().tarballs.insert(p, tarball(files));
    }
    pub fn require_token(&self, t: &str) {
        self.state.lock().unwrap().token = Some(t.into());
    }
    pub fn fail_next(&self, n: usize) {
        self.state.lock().unwrap().failures = n;
    }
    pub fn advisories(&self, v: Value) {
        self.state.lock().unwrap().advisories = v;
    }
    pub fn file(&self, path: &str, body: &str) {
        self.state.lock().unwrap().files.insert(path.into(), body.into());
    }
    /// `METHOD path` of every request so far; clears the log.
    pub fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut self.state.lock().unwrap().log).into_iter().map(|l| l.0).collect()
    }
    pub fn auth_seen(&self) -> Vec<String> {
        self.state.lock().unwrap().log.iter().map(|l| l.1.clone()).collect()
    }
    pub fn manifest(&self, name: &str, version: &str) -> Option<Value> {
        self.state.lock().unwrap().packages.get(name)?.get(version).cloned()
    }

    fn serve(&self, c: TcpStream) {
        let mut w = c.try_clone().unwrap();
        let mut r = BufReader::new(c);
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let mut p = line.split(' ');
            let (method, path) = (p.next().unwrap().to_string(), p.next().unwrap_or("/").trim_start_matches('/').to_string());
            let (mut len, mut auth, mut etag) = (0, String::new(), String::new());
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                let (k, v) = h.split_once(':').unwrap();
                match k.to_lowercase().as_str() {
                    "content-length" => len = v.trim().parse().unwrap(),
                    "authorization" => auth = v.trim().into(),
                    "if-none-match" => etag = v.trim().into(),
                    _ => {}
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let (status, out) = self.answer(&method, &path.replace("%2f", "/").replace("%2F", "/"), &auth, &body);
            let tag = format!("\"{}\"", hoistpm_integrity::sha1_hex(&out));
            let (status, out) = if status == 200 && etag == tag { (304, vec![]) } else { (status, out) };
            let _ = write!(w, "HTTP/1.1 {status} X\r\ncontent-length: {}\r\netag: {tag}\r\n\r\n", out.len());
            if w.write_all(&out).is_err() {
                return;
            }
        }
    }

    fn answer(&self, method: &str, path: &str, auth: &str, body: &[u8]) -> (u16, Vec<u8>) {
        let mut st = self.state.lock().unwrap();
        st.log.push((format!("{method} {path}"), auth.into()));
        let js = |v: Value| (200, v.to_string().into_bytes());
        if st.failures > 0 {
            st.failures -= 1;
            return (503, vec![]);
        }
        if let Some(f) = st.files.get(path) {
            return (200, f.clone());
        }
        if (method, path) == ("POST", "-/v1/login") {
            return js(json!({"loginUrl": format!("{}login", self.url), "doneUrl": format!("{}-/v1/done", self.url)}));
        }
        if (method, path) == ("GET", "-/v1/done") {
            // Not confirmed in the browser yet when first asked.
            let polls = st.log.iter().filter(|l| l.0 == "GET -/v1/done").count();
            return if polls < 2 { (202, b"{}".to_vec()) } else { js(json!({"token": st.token.clone().unwrap_or("t0ken".into())})) };
        }
        if st.token.as_ref().is_some_and(|t| auth != format!("Bearer {t}")) {
            return (401, br#"{"error":"token required"}"#.to_vec());
        }
        match (method, path) {
            ("GET", "-/ping") => return js(json!({})),
            ("GET", "-/whoami") => return js(json!({"username": "tester"})),
            ("POST", "-/npm/v1/security/advisories/bulk") => return js(st.advisories.clone()),
            ("DELETE", p) if p.starts_with("-/user/token/") => return js(json!({"ok": true})),
            (_, p) if p.starts_with("-/package/") => {
                let (name, tag) = p["-/package/".len()..].split_once("/dist-tags").unwrap();
                let Some(tags) = st.tags.get_mut(name) else { return (404, vec![]) };
                match (method, tag.trim_start_matches('/')) {
                    ("PUT", t) => drop(tags.insert(t.into(), serde_json::from_slice(body).unwrap())),
                    ("DELETE", t) => drop(tags.remove(t)),
                    _ => return js(json!(tags)),
                }
                return js(json!({"ok": true}));
            }
            ("PUT", name) => {
                let v: Value = serde_json::from_slice(body).unwrap();
                let (version, m) = v["versions"].as_object().unwrap().iter().next().unwrap();
                if st.packages.get(name).is_some_and(|p| p.contains_key(version)) {
                    return (403, br#"{"error":"You cannot publish over the previously published versions"}"#.to_vec());
                }
                let data = v["_attachments"].as_object().unwrap().values().next().unwrap()["data"].as_str().unwrap();
                let tgz = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
                drop(st);
                self.insert(name, version, m.clone(), tgz);
                return js(json!({"ok": true}));
            }
            _ => {}
        }
        if let Some(t) = st.tarballs.get(path) {
            return (200, t.clone());
        }
        if let Some(v) = st.packages.get(path) {
            return js(json!({"name": path, "dist-tags": st.tags[path], "versions": v, "time": st.times[path]}));
        }
        if let Some(v) = path.rsplit_once('/').and_then(|(n, v)| st.packages.get(n)?.get(v)) {
            return js(v.clone());
        }
        (404, br#"{"error":"Not found"}"#.to_vec())
    }
}

/// The binary under test, built once per test process.
fn binary() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Some(p) = std::env::var_os("HOISTPM_BIN") {
            return p.into();
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let cargo = std::env::var("CARGO").unwrap_or("cargo".into());
        assert!(Command::new(cargo).args(["build", "-q", "-p", "hoistpm"]).current_dir(&root).status().unwrap().success());
        let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), |t| root.join(t));
        target.join("debug").join(if cfg!(windows) { "hoistpm.exe" } else { "hoistpm" }).canonicalize().unwrap()
    })
}

/// An isolated project with its own cache, home and registry.
pub struct Sandbox {
    pub registry: Registry,
    tmp: tempfile::TempDir,
}

pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Run {
    #[track_caller]
    pub fn ok(self) -> Run {
        assert_eq!(self.code, 0, "stdout:\n{}\nstderr:\n{}", self.out, self.err);
        self
    }
    #[track_caller]
    pub fn fails(self, with: &str) -> Run {
        assert_ne!(self.code, 0, "expected a failure\n{}", self.out);
        assert!(self.err.contains(with), "expected {with:?} in:\n{}", self.err);
        self
    }
    #[track_caller]
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.out).unwrap_or_else(|e| panic!("{e} in {}", self.out))
    }
}

impl Default for Sandbox {
    fn default() -> Self {
        Self::new()
    }
}

impl Sandbox {
    pub fn new() -> Sandbox {
        let s = Sandbox { registry: Registry::new(), tmp: tempfile::tempdir().unwrap() };
        for d in ["home", "proj", "prefix"] {
            std::fs::create_dir(s.tmp.path().join(d)).unwrap();
        }
        s.write("../home/.npmrc", &format!("registry={}\n", s.registry.url));
        s.package(json!({"name": "proj", "version": "1.0.0"}));
        s
    }
    pub fn dir(&self) -> PathBuf {
        self.tmp.path().join("proj")
    }
    pub fn path(&self, p: &str) -> PathBuf {
        self.dir().join(p)
    }
    pub fn write(&self, p: &str, text: &str) {
        let f = self.path(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }
    pub fn package(&self, v: Value) {
        self.write("package.json", &format!("{}\n", serde_json::to_string_pretty(&v).unwrap()));
    }
    pub fn read(&self, p: &str) -> String {
        std::fs::read_to_string(self.path(p)).unwrap_or_else(|e| panic!("{p}: {e}"))
    }
    pub fn json(&self, p: &str) -> Value {
        serde_json::from_str(&self.read(p)).unwrap()
    }
    pub fn exists(&self, p: &str) -> bool {
        self.path(p).symlink_metadata().is_ok()
    }
    pub fn version(&self, pkg: &str) -> String {
        self.json(&format!("node_modules/{pkg}/package.json"))["version"].as_str().unwrap().into()
    }
    pub fn command(&self, args: &str) -> Command {
        let mut c = Command::new(binary());
        c.args(args.split_whitespace()).current_dir(self.dir());
        for (k, _) in std::env::vars().filter(|(k, _)| k.to_lowercase().starts_with("npm_") || k == "INIT_CWD") {
            c.env_remove(k);
        }
        let t = self.tmp.path();
        c.env("HOME", t.join("home")).env("USERPROFILE", t.join("home")).env("HOISTPM_CACHE", t.join("cache"));
        c.env("npm_config_prefix", t.join("prefix")).env("npm_config_fetch_retry_mintimeout", "10").env("CI", "1");
        c
    }
    pub fn run(&self, args: &str) -> Run {
        self.finish(self.command(args).output().unwrap())
    }
    pub fn run_in(&self, dir: &str, args: &str) -> Run {
        self.finish(self.command(args).current_dir(self.path(dir)).output().unwrap())
    }
    pub fn finish(&self, o: Output) -> Run {
        Run {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into(),
            err: String::from_utf8_lossy(&o.stderr).into(),
        }
    }
}
