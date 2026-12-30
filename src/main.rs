//! The command line: arguments in, output and exit code out.

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use crate::config::Config;
use crate::commands::{self as core, Ctx, InstallArgs};
use crate::manifest::CodeError;
use serde_json::{json, Value};
use std::sync::Arc;

mod cache;
mod commands;
mod config;
mod exports;
mod extractor;
mod fetcher;
mod flags;
mod imports;
mod installer;
mod integrity;
mod lifecycle;
mod lockfile;
mod manifest;
mod registry;
mod resolver;
mod security;
mod semver;
mod telemetry;
mod tools;
mod workspace;

// On macOS the system allocator is as fast here and needs 40% less memory:
// buffers move between threads, which makes mimalloc hold on to freed pages.
#[cfg(not(target_os = "macos"))]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// A fast, npm-compatible package manager.
#[derive(Parser)]
#[command(name = "hoistpm", version, disable_help_subcommand = false, after_help = OPTIONS)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

const OPTIONS: &str = "npm's options work anywhere on the command line and in .npmrc. Common ones:
  -D, -O, -P, -E, --save-peer, --no-save   how to save new dependencies
  -g, --global                             operate on global packages
  -w <name>, --workspaces                  select workspaces
  --omit=dev|optional|peer                 leave out dependency types
  --offline, --prefer-offline              use the cache instead of the network
  --legacy-peer-deps, --force              relax peer dependency conflicts
  --ignore-scripts, --no-audit, --dry-run
  --json                                   machine-readable output
  --timing                                 profile the installation stages";

#[derive(Args)]
struct Rest {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Install dependencies, or add packages
    #[command(visible_aliases = ["i", "add"])]
    Install(Rest),
    /// Install exactly what the lockfile says, from scratch
    #[command(visible_alias = "clean-install")]
    Ci(Rest),
    /// Remove packages
    #[command(visible_aliases = ["rm", "remove", "un"])]
    Uninstall(Rest),
    /// Update packages within their declared ranges
    #[command(visible_aliases = ["up", "upgrade"])]
    Update(Rest),
    /// Reduce duplication in the tree
    #[command(alias = "ddp")]
    Dedupe(Rest),
    /// Remove packages that are not in the lockfile
    Prune(Rest),
    /// Run a script from package.json
    #[command(visible_alias = "run-script")]
    Run(Rest),
    /// Run the test script
    #[command(visible_alias = "t")]
    Test(Rest),
    /// Run the start script
    Start(Rest),
    /// Run the stop script
    Stop(Rest),
    /// Run the restart script
    Restart(Rest),
    /// Run the command of a package, downloading it if needed
    #[command(visible_alias = "x")]
    Exec(Rest),
    /// Create a package.json, or run an initializer
    #[command(visible_alias = "create")]
    Init(Rest),
    /// Report known vulnerabilities; `audit fix` repairs them
    Audit(Rest),
    /// List packages with newer versions
    Outdated(Rest),
    /// List installed packages
    #[command(visible_aliases = ["list", "ll"])]
    Ls(Rest),
    /// Explain why a package is installed
    #[command(visible_alias = "explain")]
    Why(Rest),
    /// Print the dependency graph (--format=mermaid|dot|json)
    Graph(Rest),
    /// Show what depends on a package and would be affected by changing it
    Impact(Rest),
    /// Find what can break although the install succeeded
    Check(Rest),
    /// Show what npm, pnpm or Bun would install differently for this project
    Compare(Rest),
    /// Find out whether the lockfile installs on other systems and Node.js versions
    Predict(Rest),
    /// Measure the installed package managers on this project
    Bench(Rest),
    /// Show how much space node_modules folders and caches take
    Disk(Rest),
    /// Summarize licenses and check them against the policy
    Licenses(Rest),
    /// Generate a software bill of materials (--sbom-format=cyclonedx|spdx)
    Sbom(Rest),
    /// Check the lockfile against the dependency policy
    Policy(Rest),
    /// Review or approve packages with install scripts
    ApproveScripts(Rest),
    /// Run install scripts again
    #[command(visible_alias = "rb")]
    Rebuild(Rest),
    /// List workspaces
    Workspaces(Rest),
    /// Show registry information about a package
    #[command(visible_aliases = ["info", "show"])]
    View(Rest),
    /// Create a tarball
    Pack(Rest),
    /// Publish a package
    Publish(Rest),
    /// Manage distribution tags
    DistTag(Rest),
    /// Bump the package version
    Version(Rest),
    /// Manage the package store (clean, verify, ls, dir)
    Cache(Rest),
    /// Read or change configuration
    #[command(alias = "c")]
    Config(Rest),
    /// List funding information
    Fund(Rest),
    /// Log in to the registry
    #[command(alias = "adduser")]
    Login(Rest),
    /// Log out of the registry
    Logout(Rest),
    /// Show the logged-in user
    Whoami(Rest),
    /// Check the registry connection
    Ping(Rest),
    /// Print the node_modules directory
    Root(Rest),
    /// Print the project directory, or the global prefix with -g
    Prefix(Rest),
}

fn main() {
    crate::telemetry::start();
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    // Invoked as `hoistx`.
    let me = std::env::args().next().unwrap_or_default();
    if std::path::Path::new(&me).file_stem().is_some_and(|s| s == "hoistx") {
        argv.insert(0, "exec".into());
    }
    let p = flags::parse(argv);
    let mut args = vec!["hoistpm".to_string()];

    // A lone `-v` prints the version, like npm.
    args.extend(p.args.iter().map(|a| if a == "-v" { "--version".into() } else { a.clone() }));
    if args.len() == 1 {
        args.push("--help".into());
    }

    let cli = Cli::parse_from(args);
    crate::telemetry::init_logging(p.config.get("loglevel").map(String::as_str));
    let cwd = std::env::current_dir().unwrap_or_else(|e| {
        eprintln!("hoistpm error cannot determine the current directory: {e}");
        std::process::exit(1)
    });
    let cfg = Config::load(&cwd, p.config);
    let quiet = cfg.get("loglevel") == Some("silent");
    if !quiet {
        p.unknown.iter().for_each(|u| eprintln!("hoistpm warn Unknown option {u:?}. It is passed on as configuration."));
    }
    let (json, timing) = (cfg.flag("json"), cfg.flag("timing"));
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("cannot start runtime");
    let code = rt.block_on(async {
        let name = command_name(&cli.command);
        let ctx = match Ctx::new(cfg, name).await {
            Ok(c) => c,
            Err(e) => return report(&e, json, quiet),
        };
        let r = dispatch(&ctx, cli.command).await;
        let code = match r {
            Ok((v, code)) => {
                if json && !v.is_null() {
                    let v = if timing { with_timing(v) } else { v };
                    println!("{}", serde_json::to_string_pretty(&v).unwrap());
                }
                code
            }
            Err(e) => report(&e, json, quiet),
        };
        if timing && !json {
            eprint!("{}", crate::telemetry::report_text());
        }
        if let Some(url) = crate::telemetry::otlp_endpoint() {
            let h = std::env::var("OTEL_EXPORTER_OTLP_HEADERS").unwrap_or_default();
            let h: Vec<_> = h.split(',').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.trim().into(), v.trim().into())).collect();
            // Observability must not fail a build.
            if let Err(e) = ctx.client.post_external(&url, &h, &crate::telemetry::otlp(name, code == 0)).await {
                ctx.warn(format!("cannot export telemetry: {e}"));
            }
        }
        code
    });

    // Abandon speculative work instead of waiting for it.
    rt.shutdown_background();
    std::process::exit(code);
}

fn with_timing(v: Value) -> Value {
    match v {
        Value::Object(mut m) => {
            m.insert("timing".into(), crate::telemetry::report_json());
            Value::Object(m)
        }
        v => v,
    }
}

fn report(e: &anyhow::Error, json: bool, quiet: bool) -> i32 {
    let code = e.chain().find_map(|c| c.downcast_ref::<CodeError>()).map(|c| c.code);
    let text = format!("{e:#}");
    if json {
        println!("{}", serde_json::to_string_pretty(&json!({"error": {"code": code, "summary": text}})).unwrap());
    }
    if !quiet {
        if let Some(c) = code {
            eprintln!("hoistpm error code {c}");
        }
        text.lines().for_each(|l| eprintln!("hoistpm error {l}"));
    }
    1
}

fn command_name(c: &Cmd) -> &'static str {
    match c {
        Cmd::Install(_) => "install",
        Cmd::Ci(_) => "ci",
        Cmd::Uninstall(_) => "uninstall",
        Cmd::Update(_) => "update",
        Cmd::Dedupe(_) => "dedupe",
        Cmd::Prune(_) => "prune",
        Cmd::Run(_) => "run-script",
        Cmd::Test(_) => "test",
        Cmd::Start(_) => "start",
        Cmd::Stop(_) => "stop",
        Cmd::Restart(_) => "restart",
        Cmd::Exec(_) => "exec",
        Cmd::Init(_) => "init",
        Cmd::Audit(_) => "audit",
        Cmd::Pack(_) => "pack",
        Cmd::Publish(_) => "publish",
        Cmd::Version(_) => "version",
        Cmd::Rebuild(_) => "rebuild",
        _ => "query",
    }
}

fn need(a: &[String], usage: &str) -> Result<()> {
    if a.is_empty() {
        return Err(CodeError::new("EUSAGE", format!("Usage: hoistpm {usage}")).into());
    }
    Ok(())
}

async fn dispatch(ctx: &Arc<Ctx>, c: Cmd) -> Result<(Value, i32)> {
    let ok = |v: Value| Ok((v, 0));
    let graded = |(v, good): (Value, bool)| Ok((v, if good { 0 } else { 1 }));
    let run = |name: Option<String>, args: Vec<String>| async move {
        let r = ctx.runner().await;
        let r = std::cell::RefCell::new(Some(r));
        let (code, v) = core::run_script(ctx, &|| r.take().expect("runner is built once"), name.as_deref(), &args)?;
        Ok((v, code))
    };
    match c {
        Cmd::Install(r) => ok(core::install(ctx, InstallArgs { add: r.args, ..Default::default() }).await?),
        Cmd::Ci(_) => ok(core::install(ctx, InstallArgs { frozen: true, ..Default::default() }).await?),
        Cmd::Uninstall(r) => {
            need(&r.args, "uninstall <package...>")?;
            ok(core::install(ctx, InstallArgs { rm: r.args, ..Default::default() }).await?)
        }
        Cmd::Update(r) => {
            if let Some(a) = r.args.iter().find(|a| a.get(1..).is_some_and(|s| s.contains('@'))) {
                return Err(CodeError::new("EUPDATEARGS", format!("Update arguments must not contain package version specifiers: {a}\nUse `hoistpm install {a}` instead.")).into());
            }
            ok(core::install(ctx, InstallArgs { update: Some(r.args), ..Default::default() }).await?)
        }
        Cmd::Dedupe(_) => ok(core::install(ctx, InstallArgs { dedupe: true, ..Default::default() }).await?),
        Cmd::Prune(_) => ok(core::install(ctx, InstallArgs::default()).await?),
        Cmd::Run(mut r) => {
            let name = (!r.args.is_empty()).then(|| r.args.remove(0));
            run(name, r.args).await
        }
        Cmd::Test(r) => run(Some("test".into()), r.args).await,
        Cmd::Start(r) => run(Some("start".into()), r.args).await,
        Cmd::Stop(r) => run(Some("stop".into()), r.args).await,
        Cmd::Restart(r) => run(Some("restart".into()), r.args).await,
        Cmd::Exec(r) => Ok((Value::Null, core::exec(ctx, &r.args).await?)),
        Cmd::Init(r) => ok(core::init(ctx, &r.args).await?),
        Cmd::Audit(r) => graded(core::audit(ctx, r.args.first().is_some_and(|a| a == "fix")).await?),
        Cmd::Outdated(r) => {
            let v = core::outdated(ctx, &r.args).await?;
            let none = v.as_object().is_none_or(|o| o.is_empty());
            Ok((v, !none as i32))
        }
        Cmd::Ls(r) => graded(core::list(ctx, &r.args)?),
        Cmd::Why(r) => {
            need(&r.args, "why <package...>")?;
            ok(core::why(ctx, &r.args)?)
        }
        Cmd::Graph(r) => ok(core::graph(ctx, &r.args)?),
        Cmd::Impact(r) => {
            need(&r.args, "impact <package>[@version]")?;
            ok(core::impact(ctx, &r.args[0]).await?)
        }
        Cmd::Check(_) => graded(core::check(ctx)?),
        Cmd::Compare(r) => graded(core::compare(ctx, &r.args)?),
        Cmd::Predict(_) => graded(core::predict(ctx).await?),
        Cmd::Bench(r) => ok(core::bench(ctx, &r.args)?),
        Cmd::Disk(r) => ok(core::disk(ctx, &r.args)?),
        Cmd::Licenses(_) => graded(core::licenses(ctx)?),
        Cmd::Sbom(_) => ok(core::sbom(ctx)?),
        Cmd::Policy(_) => graded(core::policy(ctx)?),
        Cmd::ApproveScripts(r) => ok(core::approve_scripts(ctx, &r.args)?),
        Cmd::Rebuild(r) => ok(core::rebuild(ctx, &r.args).await?),
        Cmd::Workspaces(_) => ok(core::workspaces(ctx)?),
        Cmd::View(r) => ok(core::view(ctx, &r.args).await?),
        Cmd::Pack(r) => ok(core::pack(ctx, &r.args).await?),
        Cmd::Publish(r) => ok(core::publish(ctx, &r.args).await?),
        Cmd::DistTag(r) => ok(core::dist_tag(ctx, &r.args).await?),
        Cmd::Version(r) => ok(core::version_cmd(ctx, &r.args).await?),
        Cmd::Cache(r) => ok(core::cache(ctx, &r.args)?),
        Cmd::Config(r) => ok(core::config_cmd(ctx, &r.args)?),
        Cmd::Fund(_) => ok(core::fund(ctx)?),
        Cmd::Login(_) => ok(core::login(ctx).await?),
        Cmd::Logout(_) => ok(core::logout(ctx).await?),
        Cmd::Whoami(_) => ok(core::whoami(ctx).await?),
        Cmd::Ping(_) => ok(core::ping(ctx).await?),
        Cmd::Root(_) => {
            let d = if ctx.cfg.flag("global") { ctx.cfg.global_modules().unwrap_or_default() } else { ctx.cfg.root.clone() };
            ctx.say(d.join("node_modules").display());
            ok(json!(d.join("node_modules")))
        }
        Cmd::Prefix(_) => {
            let d = if ctx.cfg.flag("global") { ctx.cfg.global_prefix().unwrap_or_default() } else { ctx.cfg.root.clone() };
            ctx.say(d.display());
            ok(json!(d))
        }
    }
}
