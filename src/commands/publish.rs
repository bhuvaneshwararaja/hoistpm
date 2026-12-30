//! Packing and publishing, and registry account commands.

use crate::commands::Ctx;
use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use crate::config::edit_npmrc;
use crate::extractor::Packed;
use crate::manifest::{fail, fsutil, Manifest, Spec};
use crate::registry::{escape, Method};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

async fn scripts(ctx: &Ctx, dir: &Path, events: &[&str]) -> Result<()> {
    if ctx.cfg.flag("ignore-scripts") {
        return Ok(());
    }
    let pkg = Manifest::read_value(dir)?;
    let r = ctx.runner().await;
    for ev in events {
        if let Some(c) = pkg.pointer(&format!("/scripts/{ev}")).and_then(Value::as_str) {
            // stdout carries the command's own result, so report on stderr.
            eprintln!("\n> {} {ev}\n> {c}\n", Manifest::from_value(&pkg).id());
            r.check(&crate::lifecycle::Script { event: ev, command: c, args: &[], dir, package: &pkg, inherit: !ctx.json }, &Manifest::from_value(&pkg).id())?;
        }
    }
    Ok(())
}

fn describe(p: &Packed, name: &str, version: &str) -> Value {
    json!({
        "id": format!("{name}@{version}"), "name": name, "version": version, "filename": p.filename,
        "size": p.tarball.len(), "unpackedSize": p.unpacked_size, "shasum": p.shasum, "integrity": p.integrity.to_string(),
        "entryCount": p.files.len(), "files": p.files.iter().map(|f| json!({"path": f.path, "size": f.size, "mode": f.mode})).collect::<Vec<_>>()
    })
}

fn show(ctx: &Ctx, p: &Packed, name: &str, version: &str) {
    if ctx.json {
        return;
    }
    eprintln!("\n{name}@{version}\n=== Tarball Contents ===");
    p.files.iter().for_each(|f| eprintln!("{:>9}B {}", f.size, f.path));
    eprintln!("=== Tarball Details ===\nfilename:      {}\npackage size:  {} B\nunpacked size: {} B\nshasum:        {}\nintegrity:     {}\ntotal files:   {}\n", p.filename, p.tarball.len(), p.unpacked_size, p.shasum, p.integrity, p.files.len());
}

/// Directories selected by the arguments or workspace flags.
fn folders(ctx: &Ctx, args: &[String]) -> Result<Vec<PathBuf>> {
    if !args.is_empty() {
        return Ok(args.iter().map(|a| fsutil::normalize(&ctx.cfg.cwd.join(a))).collect());
    }
    let root = &ctx.cfg.root;
    let ws = crate::workspace::discover(root, &Manifest::read(root)?.workspaces)?;
    Ok(crate::commands::project::target_locations(ctx, root, &ws)?.iter().map(|l| root.join(l)).collect())
}

pub async fn pack(ctx: &Arc<Ctx>, args: &[String]) -> Result<Value> {
    let mut out = vec![];
    for dir in folders(ctx, args)? {
        scripts(ctx, &dir, &["prepack", "prepare"]).await?;
        let p = crate::extractor::pack(&dir)?;
        let m = Manifest::from_value(&p.manifest);
        let (n, v) = (m.name.clone().unwrap(), m.version.clone().unwrap());
        show(ctx, &p, &n, &v);
        if !ctx.cfg.flag("dry-run") {
            let dest = ctx.cfg.cwd.join(ctx.cfg.get("pack-destination").unwrap_or("."));
            fsutil::write_atomic(&dest.join(&p.filename), &p.tarball)?;
        }
        scripts(ctx, &dir, &["postpack"]).await?;
        ctx.say(&p.filename);
        out.push(describe(&p, &n, &v));
    }
    Ok(json!(out))
}

pub async fn publish(ctx: &Arc<Ctx>, args: &[String]) -> Result<Value> {
    let mut out = vec![];
    let many = ctx.cfg.flag("workspaces");
    for dir in folders(ctx, args)? {
        // A tarball can be published as is.
        let is_tar = dir.is_file();
        let m = if is_tar { Manifest::from_value(&crate::extractor::read_manifest(&std::fs::read(&dir)?)?) } else { Manifest::read(&dir)? };
        let raw = if is_tar { crate::extractor::read_manifest(&std::fs::read(&dir)?)? } else { Manifest::read_value(&dir)? };
        if raw.get("private") == Some(&json!(true)) {
            if many {
                continue;
            }
            fail!("EPRIVATE", "This package has been marked as private\nRemove the 'private' field from the package.json to publish it.");
        }
        let name = m.name.clone().context("package.json has no name")?;
        if !is_tar {
            scripts(ctx, &dir, &["prepublishOnly", "prepack", "prepare"]).await?;
        }
        let p = if is_tar { from_tarball(std::fs::read(&dir)?)? } else { crate::extractor::pack(&dir)? };
        let version = Manifest::from_value(&p.manifest).version.context("package.json has no version")?;
        if !is_tar {
            scripts(ctx, &dir, &["postpack"]).await?;
        }
        show(ctx, &p, &name, &version);
        let pc = |k: &str| raw.pointer(&format!("/publishConfig/{k}")).and_then(Value::as_str).map(String::from);
        let registry = pc("registry").map(|r| format!("{}/", r.trim_end_matches('/'))).unwrap_or_else(|| ctx.cfg.registry_for(&name));
        let tag = ctx.cfg.get("tag").map(String::from).or_else(|| pc("tag"));
        let pre = crate::semver::Version::parse(&version).is_some_and(|v| v.is_prerelease());
        if pre && tag.is_none() {
            fail!("EUSAGE", "You must specify a tag using --tag when publishing a prerelease version.");
        }
        let tag = tag.unwrap_or_else(|| "latest".into());
        if crate::semver::Range::parse_loose(&tag).is_some() {
            fail!("EUSAGE", "Tag name must not be a valid SemVer range: {tag}");
        }
        let access = ctx.cfg.get("access").map(String::from).or_else(|| pc("access"));
        if !ctx.cfg.flag("dry-run") {
            if ctx.cfg.auth_for(&registry).is_none() {
                fail!("ENEEDAUTH", "This command requires you to be logged in to {registry}\nYou need to authorize this machine using `hoistpm login`");
            }
            let base = name.rsplit('/').next().unwrap();
            let file = format!("{name}-{version}.tgz");
            let mut doc = p.manifest.clone();
            doc["_id"] = json!(format!("{name}@{version}"));
            doc["version"] = json!(version);
            doc["bin"] = json!(m.bin);
            if m.bin.is_empty() {
                doc.as_object_mut().unwrap().shift_remove("bin");
            }
            // The registry derives hasInstallScript from this.
            if !is_tar && dir.join("binding.gyp").exists() && !m.scripts.contains_key("install") && !m.scripts.contains_key("preinstall") {
                doc["gypfile"] = json!(true);
                if !doc.get("scripts").is_some_and(Value::is_object) {
                    doc["scripts"] = json!({});
                }
                doc["scripts"]["install"] = json!("node-gyp rebuild");
            }
            doc["dist"] = json!({"integrity": p.integrity.to_string(), "shasum": p.shasum, "tarball": format!("{registry}{name}/-/{base}-{version}.tgz")});
            let readme = p.files.iter().find(|f| f.path.to_lowercase().starts_with("readme")).filter(|_| !is_tar).and_then(|f| std::fs::read_to_string(dir.join(&f.path)).ok());
            let body = json!({
                "_id": name, "name": name, "description": raw.get("description"), "readme": readme, "dist-tags": {tag.clone(): version},
                "versions": {version.clone(): doc}, "access": access,
                "_attachments": {file: {"content_type": "application/octet-stream", "data": B64.encode(&p.tarball), "length": p.tarball.len()}}
            });
            ctx.client.api(Method::PUT, &registry, &escape(&name), Some(&body)).await?;
            if !is_tar {
                scripts(ctx, &dir, &["publish", "postpublish"]).await?;
            }
        }
        ctx.say(format!("+ {name}@{version}{}", if ctx.cfg.flag("dry-run") { " (dry run)" } else { "" }));
        out.push(describe(&p, &name, &version));
    }
    Ok(if out.len() == 1 { out.pop().unwrap() } else { json!(out) })
}

fn from_tarball(tarball: Vec<u8>) -> Result<Packed> {
    let files = crate::extractor::read_entries(&tarball, &|_| true)?;
    let manifest = crate::extractor::read_manifest(&tarball)?;
    Ok(Packed {
        manifest,
        integrity: crate::integrity::Integrity::compute(&tarball),
        shasum: crate::integrity::sha1_hex(&tarball),
        unpacked_size: files.iter().map(|f| f.1.len() as u64).sum(),
        files: files.iter().map(|f| crate::extractor::PackedFile { path: f.0.display().to_string(), size: f.1.len() as u64, mode: 0o644 }).collect(),
        filename: String::new(),
        tarball,
    })
}

pub async fn dist_tag(ctx: &Arc<Ctx>, args: &[String]) -> Result<Value> {
    let usage = "Usage: hoistpm dist-tag <add <pkg>@<version> [tag] | rm <pkg> <tag> | ls [pkg]>";
    let sub = args.first().map(String::as_str).unwrap_or("ls");
    let pkg = match args.get(1) {
        Some(p) => p.clone(),
        None => Manifest::read(&ctx.cfg.root)?.name.context(usage)?,
    };
    let s = Spec::parse(&pkg, &ctx.cfg.cwd)?;
    let name = s.name.clone().context(usage)?;
    let reg = ctx.cfg.registry_for(&name);
    let base = format!("-/package/{}/dist-tags", escape(&name));
    match sub {
        "add" | "a" | "set" => {
            let tag = args.get(2).map(String::as_str).or(ctx.cfg.get("tag")).unwrap_or("latest");
            if s.is_any() {
                fail!("EUSAGE", "{usage}");
            }
            ctx.client.api(Method::PUT, &reg, &format!("{base}/{tag}"), Some(&json!(s.raw))).await?;
            ctx.say(format!("+{tag}: {name}@{}", s.raw));
        }
        "rm" | "r" | "del" | "remove" => {
            let tag = args.get(2).context(usage)?;
            ctx.client.api(Method::DELETE, &reg, &format!("{base}/{tag}"), None).await?;
            ctx.say(format!("-{tag}: {name}"));
        }
        "ls" | "l" | "list" => {
            let v = ctx.client.api(Method::GET, &reg, &base, None).await?;
            v.as_object().into_iter().flatten().for_each(|(k, v)| ctx.say(format!("{k}: {}", v.as_str().unwrap_or(""))));
            return Ok(v);
        }
        _ => fail!("EUSAGE", "{usage}"),
    }
    Ok(json!({"name": name}))
}

pub async fn whoami(ctx: &Arc<Ctx>) -> Result<Value> {
    let reg = ctx.cfg.registry();
    if ctx.cfg.auth_for(&reg).is_none() {
        fail!("ENEEDAUTH", "This command requires you to be logged in to {reg}");
    }
    let v = ctx.client.api(Method::GET, &reg, "-/whoami", None).await?;
    let u = v.get("username").cloned().unwrap_or(Value::Null);
    ctx.say(u.as_str().unwrap_or(""));
    Ok(u)
}

pub async fn ping(ctx: &Arc<Ctx>) -> Result<Value> {
    let t = std::time::Instant::now();
    let reg = ctx.cfg.registry();
    ctx.client.api(Method::GET, &reg, "-/ping", None).await?;
    let ms = t.elapsed().as_millis() as u64;
    ctx.say(format!("PONG {reg} {ms}ms"));
    Ok(json!({"registry": reg, "time": ms}))
}

fn token_key(reg: &str) -> String {
    format!("//{}:_authToken", reg.split("://").nth(1).unwrap_or(reg))
}

/// Web login: open a page on the registry and wait for its token.
pub async fn login(ctx: &Arc<Ctx>) -> Result<Value> {
    let reg = match ctx.cfg.get("scope") {
        Some(s) => ctx.cfg.registry_for(&format!("@{}/x", s.trim_start_matches('@'))),
        None => ctx.cfg.registry(),
    };
    let r = ctx.client.api(Method::POST, &reg, "-/v1/login", Some(&json!({}))).await.context("this registry does not support web login; set a token with `hoistpm config set`")?;
    let get = |k: &str| r.get(k).and_then(Value::as_str).map(String::from).context("unexpected login response");
    let (url, done) = (get("loginUrl")?, get("doneUrl")?);
    let same = |u: &str| url::Url::parse(u).is_ok_and(|u| matches!(u.scheme(), "https" | "http"));
    if !same(&url) || !same(&done) {
        fail!("ELOGIN", "the registry returned an invalid login URL");
    }
    eprintln!("Log in on {reg}\n\nOpen this page in your browser:\n  {url}\n\nWaiting...");
    let origin = url::Url::parse(&done)?;
    let base = format!("{}/", &origin[..url::Position::BeforePath]);
    let path = done.strip_prefix(&base).context("invalid login URL")?.to_string();
    for _ in 0..150 {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let v = ctx.client.api(Method::GET, &base, &path, None).await.unwrap_or(Value::Null);
        if let Some(t) = v.get("token").and_then(Value::as_str) {
            edit_npmrc(&ctx.cfg.user_config(), &HashMap::from([(token_key(&reg), Some(t.to_string()))]))?;
            ctx.say(format!("Logged in on {reg}."));
            return Ok(json!({"registry": reg}));
        }
    }
    fail!("ELOGIN", "login timed out")
}

pub async fn logout(ctx: &Arc<Ctx>) -> Result<Value> {
    let reg = ctx.cfg.registry();
    if let Some(t) = ctx.cfg.get(&token_key(&reg)).map(String::from) {
        // Revoke it on the server too; a stale token is harmless locally.
        if let Err(e) = ctx.client.api(Method::DELETE, &reg, &format!("-/user/token/{t}"), None).await {
            ctx.warn(format!("could not revoke the token on the server: {}", e.to_string().replace(&t, "***")));
        }
    }
    edit_npmrc(&ctx.cfg.user_config(), &HashMap::from([(token_key(&reg), None)]))?;
    ctx.say(format!("Logged out of {reg}"));
    Ok(json!({"registry": reg}))
}
