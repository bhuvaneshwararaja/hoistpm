//! `package.json` editing and the commands around it.

use crate::commands::Ctx;
use anyhow::{Context, Result};
use crate::config::edit_npmrc;
use crate::lockfile::Lockfile;
use crate::manifest::json::{self as js, Style};
use crate::manifest::{fail, fsutil, Manifest, Spec};
use crate::semver::Version;
use crate::workspace::{discover, select, Workspaces};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const DEP_FIELDS: [&str; 4] = ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"];

/// A `package.json` that can be modified without disturbing its formatting.
#[derive(Clone)]
pub struct Importer {
    /// Relative to the project; empty for the root.
    pub location: String,
    pub path: PathBuf,
    pub value: Value,
    original: Value,
    style: Style,
}

impl Importer {
    pub fn read(path: &Path, location: &str) -> Result<Importer> {
        let value = Manifest::read_value(path)?;
        let style = Style::detect(&std::fs::read_to_string(path.join("package.json"))?);
        Ok(Importer { location: location.into(), path: path.into(), original: value.clone(), value, style })
    }
    pub fn manifest(&self) -> Manifest {
        Manifest::from_value(&self.value)
    }
    pub fn dep(&self, name: &str) -> Option<String> {
        ["optionalDependencies", "devDependencies", "dependencies", "peerDependencies"]
            .iter()
            .find_map(|f| self.value.get(f)?.get(name)?.as_str().map(String::from))
    }
    /// Add or update a dependency in the field it belongs to.
    pub fn set_dep(&mut self, name: &str, spec: &Spec, kind: Option<&str>, overwrite: bool) {
        let has = |v: &Value, f: &str| v.get(f).and_then(|d| d.get(name)).is_some();
        let field = kind
            .or_else(|| ["optionalDependencies", "devDependencies", "dependencies", "peerDependencies"].into_iter().find(|f| has(&self.value, f)))
            .unwrap_or("dependencies");
        let previous = self.dep(name);
        if kind.is_some() {
            for f in DEP_FIELDS.iter().filter(|f| **f != field && !(field == "devDependencies" && **f == "peerDependencies") && !(field == "peerDependencies" && **f == "devDependencies")) {
                self.remove_from(f, name);
            }
        }
        // A bare name keeps the range that is already declared.
        let raw = if spec.is_any() && !overwrite { previous.unwrap_or_else(|| "*".into()) } else { spec.raw.clone() };
        let raw = match &spec.kind {
            // Paths on the command line are relative to the working directory.
            crate::manifest::SpecKind::Directory(p) | crate::manifest::SpecKind::File(p) if !overwrite => {
                format!("file:{}", fsutil::relative(&self.path, p))
            }
            _ => raw,
        };
        let m = self.value.as_object_mut().expect("package.json is an object");
        let d = m.entry(field).or_insert_with(|| json!({}));
        if !d.is_object() {
            *d = json!({});
        }
        d[name] = json!(raw);
        self.sort_deps();
    }
    /// npm sorts every dependency field whenever it changes one.
    fn sort_deps(&mut self) {
        for f in DEP_FIELDS {
            if let Some(d) = self.value.get_mut(f).and_then(Value::as_object_mut) {
                js::sort_keys(d);
            }
        }
    }
    fn remove_from(&mut self, field: &str, name: &str) {
        let Some(m) = self.value.as_object_mut() else { return };
        let Some(d) = m.get_mut(field).and_then(Value::as_object_mut) else { return };
        if d.shift_remove(name).is_some() && d.is_empty() {
            m.shift_remove(field);
        }
    }
    pub fn remove_dep(&mut self, name: &str) {
        DEP_FIELDS.iter().for_each(|f| self.remove_from(f, name));
        self.remove_from("peerDependenciesMeta", name);
        self.sort_deps();
    }
    pub fn save(&mut self) -> Result<()> {
        if self.value != self.original || !self.path.join("package.json").exists() {
            let p = self.path.join("package.json");
            fsutil::write_atomic(&p, js::to_string(&self.value, &self.style).as_bytes()).with_context(|| format!("cannot write {}", p.display()))?;
            self.original = self.value.clone();
        }
        Ok(())
    }
}

/// The root package followed by its workspaces.
pub struct Importers {
    pub list: Vec<Importer>,
    /// Those a command applies to.
    pub targets: Vec<usize>,
}

impl Importers {
    pub fn load(ctx: &Ctx, root: &Path, global: bool, create: bool) -> Result<Importers> {
        let empty = || Importer { location: String::new(), path: root.into(), value: json!({}), original: json!({}), style: Style::default() };
        if global {
            return Ok(Importers { list: vec![empty()], targets: vec![0] });
        }
        let first = if create && !root.join("package.json").exists() { empty() } else { Importer::read(root, "")? };
        let ws = discover(root, &first.value.get("workspaces").cloned().unwrap_or(Value::Null))?;
        let mut list = vec![first];
        for w in ws.values() {
            list.push(Importer::read(&w.path, &w.location)?);
        }
        let targets = target_locations(ctx, root, &ws)?;
        let targets = list.iter().enumerate().filter(|(_, i)| targets.contains(&i.location)).map(|(n, _)| n).collect();
        Ok(Importers { list, targets })
    }
    pub fn workspaces(&self) -> Workspaces {
        self.list[1..]
            .iter()
            .map(|i| {
                let manifest = i.manifest();
                let name = manifest.name.clone().unwrap_or_else(|| crate::workspace::folder_name(&i.path));
                (name.clone(), crate::workspace::Workspace { name, location: i.location.clone(), path: i.path.clone(), manifest })
            })
            .collect()
    }
    /// Carry the saved ranges over to the lockfile's copy of the manifests.
    pub fn sync_lock(&self, l: &mut Lockfile) {
        for i in &self.list {
            if let Some(e) = l.packages.get_mut(&i.location) {
                e.manifest = Arc::new(i.manifest());
            }
        }
    }
}

/// Workspaces selected by `-w`, `--workspaces` or the working directory.
pub fn target_locations(ctx: &Ctx, root: &Path, ws: &Workspaces) -> Result<Vec<String>> {
    let cfg = &ctx.cfg;
    let named = cfg.list("workspace");
    let mut out: Vec<String> = if cfg.flag("workspaces") {
        if ws.is_empty() {
            fail!("ENOWORKSPACE", "No workspaces found!");
        }
        ws.values().map(|w| w.location.clone()).collect()
    } else if !named.is_empty() {
        select(ws, root, &cfg.cwd, &named)?.iter().map(|w| w.location.clone()).collect()
    } else if let Some(w) = ws.values().filter(|w| cfg.cwd.starts_with(&w.path)).max_by_key(|w| w.location.len()) {
        vec![w.location.clone()]
    } else {
        return Ok(vec![String::new()]);
    };
    if cfg.flag("include-workspace-root") {
        out.insert(0, String::new());
    }
    Ok(out)
}

fn ask(q: &str, default: &str) -> Result<String> {
    if default.is_empty() { eprint!("{q}: ") } else { eprint!("{q}: ({default}) ") }
    std::io::stderr().flush()?;
    let mut s = String::new();
    if std::io::stdin().read_line(&mut s)? == 0 {
        fail!("ECANCELED", "canceled");
    }
    let s = s.trim();
    Ok(if s.is_empty() { default.into() } else { s.into() })
}

pub async fn init(ctx: &Arc<Ctx>, args: &[String]) -> Result<Value> {
    if let Some(i) = args.first() {
        // `init foo` runs create-foo, `init @scope` runs @scope/create.
        let (name, ver) = match i.get(1..).and_then(|s| s.find('@')) {
            Some(p) => i.split_at(p + 1),
            None => (i.as_str(), ""),
        };
        let pkg = match name.strip_prefix('@') {
            Some(s) => match s.split_once('/') {
                Some((scope, n)) => format!("@{scope}/create-{n}{ver}"),
                None => format!("@{s}/create{ver}"),
            },
            None => format!("create-{name}{ver}"),
        };
        let mut a = vec![pkg];
        a.extend_from_slice(&args[1..]);
        let code = crate::commands::exec(ctx, &a).await?;
        std::process::exit(code);
    }
    let cfg = &ctx.cfg;
    let dir = &cfg.cwd;
    let file = dir.join("package.json");
    let old = if file.exists() { Manifest::read_value(dir)? } else { json!({}) };
    let folder: String = crate::workspace::folder_name(dir).to_lowercase().replace(' ', "-");
    let get = |k: &str, d: &str| old.get(k).and_then(Value::as_str).map(String::from).or_else(|| cfg.get(&format!("init-{k}")).map(String::from)).unwrap_or_else(|| d.into());
    let mut f: Vec<(&str, String)> = vec![
        ("name", get("name", folder.trim_start_matches(['.', '_']))),
        ("version", get("version", "1.0.0")),
        ("description", get("description", "")),
        ("main", get("main", "index.js")),
        ("author", get("author", "")),
        ("license", get("license", "ISC")),
    ];
    if !cfg.flag("yes") && ctx.interactive() {
        for (k, v) in f.iter_mut() {
            *v = ask(k, v)?;
        }
    }
    if Version::parse(&f[1].1).is_none() {
        fail!("EINVALIDVERSION", "Invalid version: \"{}\"", f[1].1);
    }
    Spec::resolve(Some(&f[0].1), "*", dir)?;
    let mut m = Map::new();
    for (k, v) in &f {
        m.insert((*k).into(), json!(v));
        if *k == "main" {
            m.insert("scripts".into(), old.get("scripts").cloned().unwrap_or(json!({"test": "echo \"Error: no test specified\" && exit 1"})));
            m.insert("keywords".into(), old.get("keywords").cloned().unwrap_or(json!([])));
        }
    }
    for (k, v) in old.as_object().into_iter().flatten() {
        m.entry(k.clone()).or_insert_with(|| v.clone());
    }
    let v = Value::Object(m);
    let text = js::to_string(&v, &Style::default());
    fsutil::write_atomic(&file, text.as_bytes())?;
    ctx.say(format!("Wrote to {}:\n\n{text}", file.display()));
    Ok(v)
}

pub async fn version_cmd(ctx: &Arc<Ctx>, args: &[String]) -> Result<Value> {
    let root = &ctx.cfg.root;
    let mut imp = Importer::read(root, "")?;
    let m = imp.manifest();
    let Some(how) = args.first() else {
        let mut v = json!({"hoistpm": env!("CARGO_PKG_VERSION")});
        if let (Some(n), Some(x)) = (&m.name, &m.version) {
            v[n] = json!(x);
        }
        if let Some(n) = &ctx.platform().await.node {
            v["node"] = json!(n.to_string());
        }
        ctx.say(js::to_string(&v, &Style { trailing_newline: false, ..Default::default() }));
        return Ok(v);
    };
    let cur = m.parsed.clone().context("package.json has no valid version")?;
    let new = match cur.inc(how, ctx.cfg.get("preid")) {
        Some(v) => v,
        None => Version::parse(how).with_context(|| format!("Invalid version: {how}"))?,
    };
    if new == cur && !ctx.cfg.flag("allow-same-version") {
        fail!("EVERSION", "Version not changed");
    }
    let git = ctx.cfg.flag_or("git-tag-version", true) && root.join(".git").exists();
    let run = |a: &[&str]| -> Result<String> {
        let o = std::process::Command::new("git").args(a).current_dir(root).output()?;
        if !o.status.success() {
            fail!("EGIT", "git {}: {}", a[0], String::from_utf8_lossy(&o.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    };
    if git && !ctx.cfg.flag("force") && !run(&["status", "--porcelain", "-uno"])?.trim().is_empty() {
        fail!("EGIT", "Git working directory not clean.");
    }
    let runner = ctx.runner().await;
    let script = |ev: &str, v: &Value| -> Result<()> {
        let s = v.pointer(&format!("/scripts/{ev}")).and_then(Value::as_str);
        match s.filter(|_| !ctx.cfg.flag("ignore-scripts")) {
            Some(c) => runner.check(&crate::lifecycle::Script { event: ev, command: c, args: &[], dir: root, package: v, inherit: true }, &m.id()),
            None => Ok(()),
        }
    };
    script("preversion", &imp.value)?;
    let v = new.to_string();
    imp.value["version"] = json!(v);
    imp.save()?;
    let lp = Lockfile::path(root);
    if let Some(mut l) = Lockfile::load(&lp)?.filter(|l| !l.needs_inflate) {
        l.project_version = Some(v.clone());
        if let Some(e) = l.packages.get_mut("") {
            e.manifest = Arc::new(imp.manifest());
        }
        // A v2 file also carries the legacy tree, which must survive.
        if l.version == 2 {
            let raw = js::parse(&std::fs::read_to_string(&lp)?)?;
            l.legacy = raw.get("dependencies").cloned();
        }
        l.save(&lp)?;
    }
    script("version", &imp.value)?;
    let tag = format!("{}{v}", ctx.cfg.get("tag-version-prefix").unwrap_or("v"));
    if git {
        let msg = ctx.cfg.get("message").unwrap_or("%s").replace("%s", &v);
        run(&["add", "package.json"])?;
        if lp.exists() {
            // The lockfile may be ignored on purpose.
            let _ = run(&["add", &lp.display().to_string()]);
        }
        run(&["commit", "-m", &msg])?;
        run(&["tag", "-a", &tag, "-m", &msg])?;
    }
    script("postversion", &imp.value)?;
    ctx.say(&tag);
    Ok(json!({ "version": v }))
}

pub fn config_cmd(ctx: &Ctx, args: &[String]) -> Result<Value> {
    let cfg = &ctx.cfg;
    let secret = |k: &str| ["_authToken", "_auth", "_password"].iter().any(|s| k.ends_with(s));
    let file = match cfg.get("location") {
        Some("project") => cfg.root.join(".npmrc"),
        Some("global") => cfg.global_prefix().context("no global prefix")?.join("etc/npmrc"),
        _ => cfg.user_config(),
    };
    match args.first().map(String::as_str).unwrap_or("list") {
        "get" if args.len() > 1 => {
            let mut out = Map::new();
            for k in &args[1..] {
                if secret(k) {
                    fail!("EPROTECTED", "The {k} option is protected, and cannot be retrieved in this way");
                }
                let v = match k.as_str() {
                    "registry" => Some(cfg.registry()),
                    "cache" => Some(cfg.cache_dir().display().to_string()),
                    "prefix" => cfg.global_prefix().map(|p| p.display().to_string()),
                    k => cfg.get(k).map(String::from),
                };
                ctx.say(v.as_deref().unwrap_or("undefined"));
                out.insert(k.clone(), json!(v));
            }
            Ok(Value::Object(out))
        }
        "set" if args.len() > 1 => {
            let mut ch = HashMap::new();
            if args.len() == 3 && !args[1].contains('=') {
                ch.insert(args[1].clone(), Some(args[2].clone()));
            } else {
                for a in &args[1..] {
                    let (k, v) = a.split_once('=').unwrap_or((a, "true"));
                    ch.insert(k.into(), Some(v.into()));
                }
            }
            edit_npmrc(&file, &ch)?;
            Ok(json!({"file": file}))
        }
        "delete" | "rm" if args.len() > 1 => {
            edit_npmrc(&file, &args[1..].iter().map(|k| (k.clone(), None)).collect())?;
            Ok(json!({"file": file}))
        }
        "list" | "ls" | "get" => {
            let mut out = Map::new();
            for (src, k, v) in cfg.entries() {
                let v = if secret(k) { "(protected)" } else { v };
                ctx.say(format!("{k} = {v:?} ; {src}"));
                out.insert(k.into(), json!(v));
            }
            Ok(Value::Object(out))
        }
        _ => fail!("EUSAGE", "Usage: hoistpm config <get|set|delete|list> [key] [value]"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_dependencies() {
        let mut i = Importer { location: String::new(), path: "/p".into(), value: json!({"name": "x", "devDependencies": {"b": "^1"}}), original: json!({}), style: Style::default() };
        let s = |t: &str| Spec::parse(t, Path::new("/p")).unwrap();
        i.set_dep("b", &s("b"), None, false);
        assert_eq!(i.value["devDependencies"]["b"], "^1");
        i.set_dep("a", &s("a@2"), None, false);
        i.set_dep("b", &s("b@3"), Some("dependencies"), false);
        assert_eq!(i.value, json!({"name": "x", "dependencies": {"a": "2", "b": "3"}}));
        i.set_dep("l", &s("./l"), None, false);
        assert_eq!(i.dep("l").unwrap(), "file:l");
        ["a", "b", "l"].iter().for_each(|n| i.remove_dep(n));
        assert_eq!(i.value, json!({"name": "x"}));
    }
}
