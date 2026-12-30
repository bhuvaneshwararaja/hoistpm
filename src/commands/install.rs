//! `install`, `ci`, `uninstall`, `update`, `dedupe`, `prune`, `audit fix`.

use crate::commands::plan::{plan, Input, Plan};
use crate::commands::project::Importers;
use crate::commands::source::Source;
use crate::commands::{scripts, Ctx};
use anyhow::{Context, Result};
use indicatif::{ProgressBar, ProgressStyle};
use crate::fetcher::Fetched;
use crate::installer as inst;
use crate::lockfile::{Lockfile, HIDDEN};
use crate::manifest::{fail, fsutil, Manifest, Spec, SpecKind};
use crate::resolver::Options;
use crate::security::{violations_error, AuditReport, Violation};
use crate::semver::Range;
use crate::telemetry::stage;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct InstallArgs {
    pub add: Vec<String>,
    pub rm: Vec<String>,
    /// `Some([])` updates everything.
    pub update: Option<Vec<String>>,
    pub dedupe: bool,
    pub frozen: bool,
    pub avoid: Vec<(String, Range)>,
    pub quiet: bool,
}

/// A package requested on the command line.
struct Request {
    importer: usize,
    name: String,
    spec: Spec,
}

pub async fn install(ctx: &Arc<Ctx>, mut args: InstallArgs) -> Result<Value> {
    let cfg = &ctx.cfg;
    let global = cfg.flag("global");
    let root = if global {
        cfg.global_modules().context("cannot determine the global prefix; is node installed?")?
    } else {
        cfg.root.clone()
    };
    if global && args.frozen {
        fail!("EUSAGE", "`hoistpm ci` does not work for global packages");
    }
    if global && !args.rm.is_empty() {
        return uninstall_global(ctx, &root, &args.rm);
    }
    let dry = cfg.flag("dry-run");
    let lock_only = cfg.flag("package-lock-only");
    let use_lock = cfg.flag_or("package-lock", true) && !global;
    if args.frozen && !use_lock {
        fail!("EUSAGE", "`hoistpm ci` needs a lockfile, but package-lock=false is set");
    }
    // One installer per project at a time.
    let _guard = (!dry && !lock_only).then(|| project_lock(&root)).transpose()?;

    let start = stage("read project");
    let mut importers = Importers::load(ctx, &root, global, !args.add.is_empty())?;
    let targets: Vec<usize> = importers.targets.clone();
    let source = Source::new(ctx.clone(), args.avoid.clone());
    if global && args.add.is_empty() {
        // `hoistpm i -g` in a package directory installs that package.
        args.add.push(cfg.cwd.display().to_string());
    }
    let mut requests = vec![];
    for a in &args.add {
        let (name, spec) = request(ctx, &source, a).await?;
        for t in &targets {
            requests.push(Request { importer: *t, name: name.clone(), spec: spec.clone() });
        }
    }
    let kind = save_type(ctx);
    for r in &requests {
        importers.list[r.importer].set_dep(&r.name, &r.spec, kind, false);
    }
    for t in &targets {
        for n in &args.rm {
            importers.list[*t].remove_dep(n);
        }
    }

    let lock_path = Lockfile::path(&root);
    let on_disk = if use_lock { Lockfile::load(&lock_path)? } else { None };
    if args.frozen && on_disk.is_none() {
        fail!("EUSAGE", "The `hoistpm ci` command can only install with an existing package-lock.json or npm-shrinkwrap.json with lockfileVersion >= 1. Run an install with hoistpm to generate one.");
    }
    let fresh = matches!(&args.update, Some(n) if n.is_empty());
    let base = match &on_disk {
        Some(l) if fresh => Some(Lockfile { packages: Default::default(), legacy: None, needs_inflate: false, ..l.clone() }),
        Some(l) => Some(l.clone()),
        // Without a lockfile, keep the versions that are already installed.
        None if !fresh && !global => Lockfile::load(&root.join(HIDDEN)).ok().flatten(),
        None => None,
    };
    let mut update = args.update.clone().unwrap_or_default();
    if args.dedupe {
        update = duplicates(base.as_ref());
    }
    let omit = cfg.omit();
    let version = match cfg.get("lockfile-version") {
        None => None,
        Some("2") => Some(2),
        Some("3") => Some(3),
        Some(v) => fail!("EUSAGE", "unsupported lockfile-version {v}: hoistpm writes versions 2 and 3"),
    };
    drop(start);

    let bar = ProgressBar::hidden();
    if ctx.progress() && !args.quiet {
        bar.set_draw_target(indicatif::ProgressDrawTarget::stderr());
        bar.set_style(ProgressStyle::with_template("{spinner} {msg}").unwrap());
        bar.enable_steady_tick(Duration::from_millis(80));
        bar.set_message("resolving dependencies");
    }
    let input = Input {
        manifest: importers.list[0].manifest(),
        workspaces: importers.workspaces(),
        lock: base,
        options: Options {
            force: cfg.flag("force"),
            strict_peer_deps: cfg.flag("strict-peer-deps"),
            prefer_dedupe: args.dedupe || cfg.flag("prefer-dedupe"),
            nested: cfg.get("install-strategy") == Some("nested") || cfg.flag("legacy-bundling"),
            update,
            avoid: args.avoid.clone(),
            explicit: requests.iter().map(|r| (importers.list[r.importer].location.clone(), r.name.clone())).collect(),
            engine_strict: cfg.flag("engine-strict"),
        },
        omit: omit.clone(),
        global,
        frozen: args.frozen,
        speculate: !dry && !lock_only,
        lockfile_version: version,
        root: root.clone(),
    };
    let plan = plan(ctx, source, input).await?;
    for w in &plan.warnings {
        ctx.warn(w);
    }

    // Policies come before any package content is used.
    let mut wanted = plan.lock.clone();
    wanted.packages.retain(|k, _| !plan.skip.contains(k));
    let bad = ctx.policy.check(&wanted);
    if !bad.is_empty() {
        return Err(violations_error(&bad).into());
    }

    let clean = args.frozen && !dry && !lock_only;
    if clean {
        let _s = stage("remove node_modules");
        wipe(&root, &wanted)?;
    }
    let diff = if lock_only { inst::Diff::default() } else { inst::diff(&root, &wanted, global) };
    let audit = cfg.flag_or("audit", true) && !global && !args.quiet && !dry && !diff.is_empty();
    let audit_task = audit.then(|| {
        let (ctx, l, omit) = (ctx.clone(), plan.lock.clone(), omit.clone());
        tokio::spawn(async move { crate::commands::query::fetch_audit(&ctx, &l, &omit).await })
    });

    let mut done = Done { added: diff.add.clone(), changed: diff.change.clone(), removed: diff.remove.clone() };
    done.removed.extend(diff.stray_names(&root));
    let (mut failed, mut blocked) = (vec![], vec![]);
    if !dry && !lock_only {
        warn_deprecated(ctx, &wanted, &diff, on_disk.as_ref());
        if !diff.is_empty() {
            bar.set_style(ProgressStyle::with_template("{spinner} {msg} [{bar:30}] {pos}/{len}").unwrap().progress_chars("=> "));
            bar.set_length((diff.add.len() + diff.change.len()) as u64);
            bar.set_message("installing");
            let stored = fetch_all(ctx, &wanted, &diff).await?;
            check_licenses(ctx, &wanted, &stored)?;
            let method = match cfg.get("link-method") {
                None => inst::Method::Auto,
                Some(m) => inst::Method::parse(m).with_context(|| format!("invalid link-method {m:?}: use auto, copy or hardlink"))?,
            };
            let _s = stage("link packages");
            let (root, wanted, bar) = (root.clone(), wanted.clone(), bar.clone());
            tokio::task::spawn_blocking(move || {
                let src = |loc: &str| {
                    let f = stored.get(loc).with_context(|| format!("{loc} was not fetched"))?;
                    Ok(inst::Source { dir: f.dir.clone(), private: wanted.packages[loc].manifest.has_install_script })
                };
                inst::apply(&root, &wanted, &diff, method, &src, &|| bar.inc(1))
            })
            .await??;
        }
        let _s = stage("link bins");
        if global {
            link_global_bins(ctx, &root, &wanted, &requests)?;
        } else {
            let direct = importers.list[0].manifest();
            let direct = |loc: &str| {
                let n = crate::lockfile::name_of(loc);
                [&direct.dependencies, &direct.dev_dependencies, &direct.optional_dependencies].iter().any(|d| d.contains_key(n))
            };
            inst::link_bins(&root, &wanted, &direct)?;
        }
    }
    bar.finish_and_clear();

    if !dry && !lock_only && !cfg.flag("ignore-scripts") {
        let _s = stage("dependency scripts");
        let locs: Vec<String> = done.added.iter().chain(&done.changed).cloned().collect();
        let r = scripts::run_dependency_scripts(ctx, &root, &wanted, &locs, &plan.optional_groups).await?;
        (failed, blocked) = (r.failed, r.blocked);
    }
    let mut lock = plan.lock.clone();
    if !dry && !args.frozen {
        let _s = stage("complete lockfile");
        complete(ctx, &mut lock, on_disk.as_ref()).await;
    }
    let mut installed = lock.clone();
    installed.packages.retain(|k, _| !failed.contains(k) && !plan.skip.contains(k));

    if !dry {
        if !lock_only && !global {
            inst::commit(&root, &installed)?;
        }
        if !args.frozen {
            save(ctx, &mut importers, &requests, &args, &plan, kind)?;
        }
        if use_lock && !args.frozen && cfg.flag_or("save", true) {
            importers.sync_lock(&mut lock);
            lock.save(&lock_path)?;
        }
    }

    if !dry && !lock_only && !global && args.add.is_empty() && args.rm.is_empty() && !cfg.flag("ignore-scripts") && !args.quiet {
        scripts::run_project_scripts(ctx, &importers).await?;
    }
    let audit = match audit_task {
        // Never hold up a finished install for a slow advisory service.
        Some(t) => tokio::time::timeout(Duration::from_secs(5), t).await.ok().and_then(|r| r.ok()).and_then(|r| r.ok()),
        None => None,
    };
    Ok(report(ctx, &args, &wanted, &done, &failed, &blocked, audit.as_ref(), dry, lock_only))
}

/// What an install did, by location.
#[derive(Default)]
struct Done {
    added: Vec<String>,
    changed: Vec<String>,
    removed: Vec<String>,
}

/// Held for the duration of an install; released by the OS even on a crash.
fn project_lock(root: &Path) -> Result<std::fs::File> {
    // Kept outside the project, where `ci` or a cleanup cannot delete it.
    let real = std::fs::canonicalize(root).unwrap_or_else(|_| root.into());
    let id = &crate::integrity::sha256_hex(real.as_os_str().as_encoded_bytes())[..16];
    let f = std::fs::File::create(std::env::temp_dir().join(format!("hoistpm-{id}.lock")))?;
    if f.try_lock().is_err() {
        eprintln!("hoistpm warn waiting for another hoistpm process working on {}", root.display());
        f.lock()?;
    }
    Ok(f)
}

/// Interpret a command-line package argument; every request gets a name.
async fn request(ctx: &Arc<Ctx>, source: &Arc<Source>, arg: &str) -> Result<(String, Spec)> {
    let mut spec = Spec::parse(arg, &ctx.cfg.cwd)?;
    if spec.name.is_none() {
        // `hoistpm i some-dir` means the directory if there is one.
        let name = match &spec.kind {
            SpecKind::Directory(d) => {
                let m = Manifest::read(d)?;
                m.name.unwrap_or_else(|| crate::workspace::folder_name(d))
            }
            _ => {
                let r = source.lookup("", &spec).await?;
                r.manifest.name.clone().with_context(|| format!("{arg} has no package name"))?
            }
        };
        spec.name = Some(name);
    }
    let name = spec.name.clone().unwrap();
    // Tags move, so resolve them to a version now.
    if let SpecKind::Tag(_) = &spec.kind {
        let r = source.lookup(&name, &spec).await?;
        let v = r.manifest.version.clone().context("tag points to a package without version")?;
        spec = Spec::resolve(Some(&name), &v, &ctx.cfg.cwd)?;
    }
    Ok((name, spec))
}

fn save_type(ctx: &Ctx) -> Option<&'static str> {
    [
        ("save-dev", "devDependencies"),
        ("save-optional", "optionalDependencies"),
        ("save-peer", "peerDependencies"),
        ("save-prod", "dependencies"),
    ]
    .into_iter()
    .find(|(f, _)| ctx.cfg.flag(f))
    .map(|(_, d)| d)
}

fn duplicates(l: Option<&Lockfile>) -> Vec<String> {
    let mut n: HashMap<&str, usize> = HashMap::new();
    for k in l.iter().flat_map(|l| l.packages.keys()).filter(|k| k.contains("node_modules/")) {
        *n.entry(crate::lockfile::name_of(k)).or_default() += 1;
    }
    let mut v: Vec<String> = n.into_iter().filter(|(_, c)| *c > 1).map(|(k, _)| k.to_string()).collect();
    v.sort();
    v
}

/// `ci` starts from nothing.
fn wipe(root: &Path, l: &Lockfile) -> Result<()> {
    let tops = l.packages.keys().filter(|k| !k.contains("node_modules/") && !k.starts_with(".."));
    for t in tops {
        let nm = root.join(t).join("node_modules");
        if nm.symlink_metadata().is_err() {
            continue;
        }
        let trash = root.join(t).join(format!(".hoistpm-trash-{}", std::process::id()));
        if std::fs::rename(&nm, &trash).is_ok() {
            use std::fs::read_dir;
            let items: Vec<_> = read_dir(&trash)?.flatten().map(|e| e.path()).collect();
            par_remove(&items);
            fsutil::remove(&trash)?;
        } else {
            // Probably a mount point: empty it instead.
            let items: Vec<_> = std::fs::read_dir(&nm)?.flatten().map(|e| e.path()).collect();
            par_remove(&items);
        }
    }
    Ok(())
}
fn par_remove(items: &[std::path::PathBuf]) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..8.min(items.len()) {
            s.spawn(|| {
                while let Some(p) = items.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let _ = fsutil::remove(p);
                }
            });
        }
    });
}

/// Add what the abbreviated metadata did not tell about new entries. It comes
/// from the downloaded package, or the registry for other platforms' packages.
async fn complete(ctx: &Arc<Ctx>, l: &mut Lockfile, old: Option<&Lockfile>) {
    let mut set = tokio::task::JoinSet::new();
    for (loc, e) in &mut l.packages {
        let same = old.and_then(|o| o.packages.get(loc)).filter(|o| o.version() == e.version() && o.integrity == e.integrity);
        let known = same.is_some();
        if let Some(o) = same.filter(|o| !e.link && (o.manifest.license != e.manifest.license || o.manifest.workspaces != e.manifest.workspaces)) {
            let mut m = (*e.manifest).clone();
            (m.license, m.workspaces) = (m.license.or(o.manifest.license.clone()), o.manifest.workspaces.clone());
            e.manifest = Arc::new(m);
        }
        let registry = e.resolved.as_deref().is_some_and(|r| r.starts_with("http"));
        if !loc.contains("node_modules/") || e.link || e.in_bundle || known || !registry || e.manifest.license.is_some() {
            continue;
        }
        let (ctx, loc, name, version) = (ctx.clone(), loc.clone(), e.package_name(loc).to_string(), e.version().to_string());
        let stored = e.integrity.as_deref().and_then(crate::integrity::Integrity::parse).and_then(|i| ctx.cache.lookup(&i));
        set.spawn(async move {
            let local = stored.and_then(|d| Manifest::read_value(&d).ok()).map(|mut v| {
                // npm records only the modern field.
                v.as_object_mut().map(|o| o.shift_remove("licenses"));
                Manifest::from_value(&v)
            });
            let m = match local {
                Some(m) => Some(m),
                None => ctx.client.version(&name, &version).await.ok(),
            };
            (loc, m)
        });
    }
    while let Some(r) = set.join_next().await {
        let Ok((loc, Some(full))) = r else { continue };
        let Some(e) = l.packages.get_mut(&loc) else { continue };
        let mut m = (*e.manifest).clone();
        (m.license, m.workspaces) = (full.license, full.workspaces);
        e.manifest = Arc::new(m);
    }
}

async fn fetch_all(ctx: &Arc<Ctx>, l: &Lockfile, d: &inst::Diff) -> Result<HashMap<String, Fetched>> {
    let _s = stage("fetch packages");
    let mut set = tokio::task::JoinSet::new();
    for loc in d.add.iter().chain(&d.change) {
        let e = &l.packages[loc];
        if e.link {
            continue;
        }
        let (name, id) = (e.package_name(loc).to_string(), format!("{}@{}", e.package_name(loc), e.version()));
        let mut resolved = e.resolved.clone().unwrap_or_default();
        if let Some(p) = resolved.strip_prefix("file:") {
            resolved = format!("file:{}", fsutil::normalize(&ctx_root(ctx).join(p)).display());
        }
        if resolved.is_empty() {
            // Lockfiles may omit URLs (omit-lockfile-registry-resolved).
            let base = name.rsplit('/').next().unwrap();
            resolved = format!("{}{name}/-/{base}-{}.tgz", ctx.cfg.registry_for(&name), e.version());
        }
        let (ctx, loc, integrity) = (ctx.clone(), loc.clone(), e.integrity.clone());
        set.spawn(async move {
            let r = ctx.fetcher.ensure(&name, &id, &resolved, integrity.as_deref()).await;
            (loc, r)
        });
    }
    let mut out = HashMap::new();
    while let Some(r) = set.join_next().await {
        let (loc, f) = r?;
        out.insert(loc, f?);
    }
    Ok(out)
}
fn ctx_root(ctx: &Ctx) -> std::path::PathBuf {
    if ctx.cfg.flag("global") { ctx.cfg.global_modules().unwrap_or_default() } else { ctx.cfg.root.clone() }
}

fn check_licenses(ctx: &Ctx, l: &Lockfile, stored: &HashMap<String, Fetched>) -> Result<()> {
    if !ctx.policy.needs_licenses() {
        return Ok(());
    }
    let mut bad = vec![];
    for (loc, f) in stored {
        let e = &l.packages[loc];
        // The package's own declaration, not what the lockfile claims.
        let license = ctx.cache.info(&f.integrity).and_then(|i| i.license);
        if let Some(message) = ctx.policy.check_license(e.package_name(loc), license.as_deref()) {
            bad.push(Violation { rule: "license", package: format!("{}@{}", e.package_name(loc), e.version()), location: loc.clone(), message });
        }
    }
    bad.sort_by(|a, b| a.location.cmp(&b.location));
    if bad.is_empty() { Ok(()) } else { Err(violations_error(&bad).into()) }
}

fn warn_deprecated(ctx: &Ctx, l: &Lockfile, d: &inst::Diff, old: Option<&Lockfile>) {
    let mut seen = BTreeSet::new();
    for loc in d.add.iter().chain(&d.change) {
        let e = &l.packages[loc];
        let known = old.and_then(|o| o.packages.get(loc)).is_some_and(|o| o.version() == e.version());
        if let Some(m) = e.manifest.deprecated.as_ref().filter(|_| !known) {
            seen.insert(format!("deprecated {}@{}: {m}", e.package_name(loc), e.version()));
        }
    }
    seen.iter().for_each(|m| ctx.warn(m));
}

/// Write the requested dependencies back with the ranges npm would save.
fn save(ctx: &Ctx, imp: &mut Importers, reqs: &[Request], args: &InstallArgs, plan: &Plan, kind: Option<&str>) -> Result<()> {
    if !ctx.cfg.flag_or("save", true) || ctx.cfg.flag("global") || (reqs.is_empty() && args.rm.is_empty()) {
        return Ok(());
    }
    let prefix = if ctx.cfg.flag("save-exact") { "" } else { ctx.cfg.get("save-prefix").unwrap_or("^") };
    for r in reqs {
        let i = &mut imp.list[r.importer];
        let current = i.dep(&r.name).unwrap_or_default();
        let asked = Spec::resolve(Some(&r.name), &current, &i.path)?;
        let raw = match &asked.kind {
            SpecKind::Version(_) | SpecKind::Range(_) | SpecKind::Tag(_) | SpecKind::Alias(_) => {
                let c = plan.chosen.get(&(i.location.clone(), r.name.clone()));
                let Some(version) = c.and_then(|c| c.version.clone()) else { continue };
                let (_, inner) = asked.target(&r.name);
                let inner_raw = if let SpecKind::Alias(s) = &asked.kind { s.raw.clone() } else { current.clone() };
                let mut range = format!("{prefix}{version}");
                if let SpecKind::Range(want) = inner {
                    let any = inner_raw.is_empty() || inner_raw == "*";
                    // `1.x <1.5` must not turn into `^1.4.0`.
                    if !any && !Range::parse_loose(&range).is_some_and(|x| x.subset_of(want)) {
                        range = inner_raw;
                    }
                }
                match (&asked.kind, c.and_then(|c| c.package.clone())) {
                    (SpecKind::Alias(_), Some(p)) => format!("npm:{p}@{range}"),
                    _ => range,
                }
            }
            SpecKind::Directory(p) | SpecKind::File(p) => format!("file:{}", fsutil::relative(&i.path, p)),
            SpecKind::Git(g) => match &g.hosted {
                Some(h) if !h.https => format!("{}{}", h.shortcut(), current.find('#').map_or("", |x| &current[x..])),
                _ => current.clone(),
            },
            SpecKind::Remote(_) => current.clone(),
        };
        let spec = Spec { name: Some(r.name.clone()), raw, kind: asked.kind.clone() };
        i.set_dep(&r.name, &spec, kind, true);
    }
    imp.list.iter_mut().try_for_each(|i| i.save())
}

/// Commands of packages installed with `-g` go to `<prefix>/bin`.
fn link_global_bins(ctx: &Ctx, root: &Path, l: &Lockfile, reqs: &[Request]) -> Result<()> {
    let prefix = ctx.cfg.global_prefix().context("no global prefix")?;
    let bin = if cfg!(windows) { prefix } else { prefix.join("bin") };
    std::fs::create_dir_all(&bin)?;
    for r in reqs {
        let loc = format!("node_modules/{}", r.name);
        let Some(e) = l.packages.get(&loc) else { continue };
        for (cmd, target) in &e.manifest.bin {
            let rel = format!("{}/{target}", fsutil::relative(&bin, &root.join(&loc)));
            let at = bin.join(cmd);
            if let Ok(m) = at.symlink_metadata() {
                let ours = m.is_symlink() && std::fs::read_link(&at).is_ok_and(|t| fsutil::normalize(&bin.join(t)).starts_with(root.join("node_modules")));
                if !ours && !ctx.cfg.flag("force") && !cfg!(windows) {
                    fail!("EEXIST", "{} already exists and does not belong to a global package. Remove it, or run hoistpm with --force to overwrite it.", at.display());
                }
            }
            inst::link_bin(&bin, cmd, &rel)?;
        }
    }
    Ok(())
}

fn uninstall_global(ctx: &Ctx, root: &Path, names: &[String]) -> Result<Value> {
    let prefix = ctx.cfg.global_prefix().context("no global prefix")?;
    let bin = if cfg!(windows) { prefix } else { prefix.join("bin") };
    let mut removed = vec![];
    for n in names {
        Spec::resolve(Some(n), "*", root)?; // validates the name
        let dir = root.join("node_modules").join(n);
        let Ok(m) = Manifest::read(&dir) else { continue };
        for cmd in m.bin.keys() {
            let at = bin.join(cmd);
            let ours = if cfg!(windows) {
                let t = std::fs::read_to_string(bin.join(format!("{cmd}.cmd"))).unwrap_or_default();
                t.contains(&format!("node_modules\\{}\\", n.replace('/', "\\")))
            } else {
                std::fs::read_link(&at).is_ok_and(|t| fsutil::normalize(&bin.join(t)).starts_with(&dir))
            };
            if ours {
                inst::unlink_bin(&bin, cmd)?;
            }
        }
        fsutil::remove(&dir)?;
        removed.push(n.clone());
    }
    ctx.say(format!("\nremoved {} package{}", removed.len(), if removed.len() == 1 { "" } else { "s" }));
    Ok(json!({ "removed": removed }))
}

#[allow(clippy::too_many_arguments)]
fn report(ctx: &Ctx, args: &InstallArgs, l: &Lockfile, d: &Done, failed: &[String], blocked: &[String], audit: Option<&AuditReport>, dry: bool, lock_only: bool) -> Value {
    let audited = l.packages.keys().filter(|k| !k.is_empty()).count();
    let funding = l.packages.values().filter(|e| !e.manifest.funding.is_null()).count();
    let added = d.added.iter().filter(|a| !failed.contains(a)).count();
    if !args.quiet {
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let mut parts = vec![];
        for (verb, n) in [("added", added), ("removed", d.removed.len()), ("changed", d.changed.len())] {
            if n > 0 {
                parts.push(format!("{verb} {n} package{}", plural(n)));
            }
        }
        if parts.is_empty() {
            parts.push("up to date".into());
        }
        if audit.is_some() {
            parts.push(format!("and audited {} package{}", audited + 1, plural(audited + 1)));
        }
        let t = crate::telemetry::elapsed();
        let t = if t.as_secs() >= 1 { format!("{:.1}s", t.as_secs_f64()) } else { format!("{}ms", t.as_millis()) };
        ctx.say(format!("\n{}{} in {t}", if dry { "(dry run) " } else { "" }, parts.join(", ")));
        if ctx.cfg.flag_or("fund", true) && funding > 0 && !lock_only && !d.added.is_empty() {
            ctx.say(format!("\n{funding} package{} looking for funding\n  run `hoistpm fund` for details", if funding == 1 { " is" } else { "s are" }));
        }
        if let Some(a) = audit {
            ctx.say(format!("\n{}", a.summary()));
            if !a.vulnerabilities.is_empty() {
                ctx.say("\nTo address issues that do not require breaking changes, run:\n  hoistpm audit fix\n\nRun `hoistpm audit` for details.");
            }
        }
        if !blocked.is_empty() {
            ctx.warn(format!(
                "{} package{} did not run install scripts because {} not approved:\n  {}\nReview them, then run `hoistpm approve-scripts <name>` to allow.",
                blocked.len(), plural(blocked.len()), if blocked.len() == 1 { "it is" } else { "they are" }, blocked.join("\n  ")
            ));
        }
    }
    json!({
        "added": d.added, "changed": d.changed, "removed": d.removed, "failedOptional": failed, "scriptsBlocked": blocked,
        "audited": audited, "funding": funding, "dryRun": dry,
        "audit": audit.map(|a| a.to_json()["metadata"].clone())
    })
}
