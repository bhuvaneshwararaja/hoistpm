//! Running `package.json` scripts with the environment npm provides.

use anyhow::{Context, Result};
use hoistpm_config::{find_in_path, Config};
use hoistpm_manifest::CodeError;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub struct Script<'a> {
    pub event: &'a str,
    pub command: &'a str,
    pub args: &'a [String],
    pub dir: &'a Path,
    pub package: &'a Value,
    /// Stream output to the terminal instead of capturing it.
    pub inherit: bool,
}

#[derive(Debug)]
pub struct Outcome {
    pub code: i32,
    pub output: String,
}

/// Process-wide facts shared by every script.
pub struct Runner {
    base: Vec<(String, String)>,
    shell: Option<String>,
    extra_path: Option<PathBuf>,
}

fn flatten(prefix: &str, v: &Value, out: &mut Vec<(String, String)>) {
    match v {
        Value::Object(m) => m.iter().for_each(|(k, v)| flatten(&format!("{prefix}_{k}"), v, out)),
        Value::Array(a) => a.iter().enumerate().for_each(|(i, v)| flatten(&format!("{prefix}_{i}"), v, out)),
        Value::String(s) => out.push((prefix.into(), s.clone())),
        Value::Null | Value::Bool(false) => out.push((prefix.into(), String::new())),
        v => out.push((prefix.into(), v.to_string())),
    }
}

/// The node-gyp that ships with npm, for packages with native addons.
fn node_gyp() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("npm_config_node_gyp") {
        return Some(p.into());
    }
    let node = hoistpm_manifest::fsutil::canonicalize(&find_in_path("node")?).ok()?;
    let near = |bin: &Path| {
        let m = if cfg!(windows) { bin.join("node_modules") } else { bin.parent()?.join("lib/node_modules") };
        Some(m.join("npm/node_modules/node-gyp/bin/node-gyp.js")).filter(|p| p.exists())
    };
    near(node.parent()?).or_else(|| near(hoistpm_manifest::fsutil::canonicalize(&find_in_path("npm")?).ok()?.ancestors().nth(4)?.join("bin").as_path()))
}

impl Runner {
    pub fn new(cfg: &Config, command: &str, node_version: Option<&str>) -> Runner {
        let mut base = vec![];
        let mut set = |k: &str, v: String| base.push((k.to_string(), v));
        if let Ok(exe) = std::env::current_exe() {
            set("npm_execpath", exe.display().to_string());
        }
        if let Some(n) = find_in_path("node") {
            let n = hoistpm_manifest::fsutil::canonicalize(&n).unwrap_or(n).display().to_string();
            set("npm_node_execpath", n.clone());
            set("NODE", n);
        }
        if std::env::var_os("INIT_CWD").is_none() {
            set("INIT_CWD", cfg.cwd.display().to_string());
        }
        let node = node_version.map(|v| format!(" node/{v}")).unwrap_or_default();
        set("npm_config_user_agent", format!("hoistpm/{} npm/?{node} {} {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH));
        set("npm_command", command.into());
        set("npm_config_local_prefix", cfg.root.display().to_string());
        set("npm_config_registry", cfg.registry());
        for k in ["production", "omit", "include", "build-from-source", "target", "runtime", "target-arch", "target-platform", "disturl", "python", "loglevel", "global"] {
            if let Some(v) = cfg.get(k) {
                set(&format!("npm_config_{}", k.replace('-', "_")), v.replace('\n', " "));
            }
        }
        let mut extra_path = None;
        if let Some(g) = node_gyp() {
            // Scripts call `node-gyp` by name; provide it without a global install.
            let bin = cfg.cache_dir().join("exec/node-gyp-bin");
            let shim = bin.join(if cfg!(windows) { "node-gyp.cmd" } else { "node-gyp" });
            let text = if cfg!(windows) {
                "@node \"%npm_config_node_gyp%\" %*\r\n"
            } else {
                "#!/usr/bin/env sh\nexec node \"$npm_config_node_gyp\" \"$@\"\n"
            };
            if shim.exists() || (std::fs::create_dir_all(&bin).is_ok() && std::fs::write(&shim, text).is_ok()) {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755));
                }
                extra_path = Some(bin);
            }
            set("npm_config_node_gyp", g.display().to_string());
        }
        Runner { base, shell: cfg.get("script-shell").map(String::from), extra_path }
    }

    pub fn command(&self, s: &Script) -> Command {
        let mut line = s.command.to_string();
        for a in s.args {
            line.push(' ');
            line += &quote(a);
        }
        let mut c = match &self.shell {
            Some(sh) if !sh.ends_with("cmd.exe") => {
                let mut c = Command::new(sh);
                c.arg("-c").arg(&line);
                c
            }
            _ => shell(&line),
        };
        // node_modules/.bin of the package and every directory above it.
        let mut path: Vec<PathBuf> = s.dir.ancestors().map(|d| d.join("node_modules/.bin")).collect();
        path.extend(self.extra_path.clone());
        if let Some(p) = std::env::var_os("PATH") {
            path.extend(std::env::split_paths(&p));
        }
        let mut env = self.base.clone();
        for k in ["name", "version", "config", "engines", "bin"] {
            if let Some(v) = s.package.get(k) {
                flatten(&format!("npm_package_{k}"), v, &mut env);
            }
        }
        // A NUL or `=` in a hostile package.json key would make spawn fail.
        env.retain(|(k, v)| !k.contains(['=', '\0']) && !v.contains('\0'));
        c.current_dir(s.dir)
            .envs(env)
            .env("npm_package_json", s.dir.join("package.json"))
            .env("npm_lifecycle_event", s.event)
            .env("npm_lifecycle_script", s.command);
        if let Ok(p) = std::env::join_paths(path.iter().filter(|p| !p.to_string_lossy().contains(if cfg!(windows) { ';' } else { ':' }))) {
            c.env("PATH", p);
        }
        c
    }

    pub fn run(&self, s: &Script) -> Result<Outcome> {
        tracing::debug!("run {} in {}: {}", s.event, s.dir.display(), s.command);
        let mut c = self.command(s);
        if s.inherit {
            #[cfg(unix)]
            let _quiet = signals::Ignore::new(&mut c);
            let st = c.status().with_context(|| format!("cannot run {} script", s.event))?;
            return Ok(Outcome { code: exit_code(st), output: String::new() });
        }
        let o = c.stdin(Stdio::null()).output().with_context(|| format!("cannot run {} script", s.event))?;
        let mut output = String::from_utf8_lossy(&o.stdout).into_owned();
        output += &String::from_utf8_lossy(&o.stderr);
        Ok(Outcome { code: exit_code(o.status), output })
    }

    /// Run a script and turn a non-zero exit into an error.
    pub fn check(&self, s: &Script, id: &str) -> Result<()> {
        let o = self.run(s)?;
        if o.code == 0 {
            return Ok(());
        }
        let mut m = format!("{id}: {} script failed with exit code {}\n  path {}\n  command {}", s.event, o.code, s.dir.display(), s.command);
        if !o.output.trim().is_empty() {
            m += &format!("\n{}", o.output.trim_end());
        }
        Err(CodeError::new("ELIFECYCLE", m).into())
    }
}

fn shell(line: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(std::env::var_os("ComSpec").unwrap_or("cmd.exe".into()));
        c.raw_arg(format!("/d /s /c \"{line}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.arg("-c").arg(line);
        c
    }
}

/// Quote one argument for the platform shell.
pub fn quote(a: &str) -> String {
    let plain = !a.is_empty() && a.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./=:@,+%".contains(&b));
    if cfg!(windows) {
        if plain && !a.contains('%') {
            return a.into();
        }
        let q = format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\""));
        return q.chars().flat_map(|c| if "()%!^\"<>&|".contains(c) { vec!['^', c] } else { vec![c] }).collect();
    }
    if plain {
        a.into()
    } else {
        format!("'{}'", a.replace('\'', r"'\''"))
    }
}

pub fn exit_code(s: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = s.signal() {
            return 128 + sig;
        }
    }
    s.code().unwrap_or(1)
}

#[cfg(unix)]
mod signals {
    //! Ctrl-C reaches the whole process group. The script decides what to do
    //! with it, and hoistpm must survive to report the script's exit code.
    use std::os::unix::process::CommandExt;
    pub struct Ignore([libc::sighandler_t; 2]);
    const SIGS: [i32; 2] = [libc::SIGINT, libc::SIGQUIT];
    impl Ignore {
        pub fn new(c: &mut std::process::Command) -> Ignore {
            // SAFETY: signal() is async-signal-safe and only changes dispositions.
            unsafe {
                c.pre_exec(|| {
                    for s in SIGS {
                        libc::signal(s, libc::SIG_DFL);
                    }
                    Ok(())
                });
                Ignore(SIGS.map(|s| libc::signal(s, libc::SIG_IGN)))
            }
        }
    }
    impl Drop for Ignore {
        fn drop(&mut self) {
            for (s, h) in SIGS.iter().zip(self.0) {
                // SAFETY: restores the handlers saved above.
                unsafe { libc::signal(*s, h) };
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn environment_and_quoting() {
        let t = tempfile::tempdir().unwrap();
        let cache = ("hoistpm-cache".to_string(), t.path().display().to_string());
        let cfg = Config::from_map(Path::new("/tmp"), [cache].into());
        let r = Runner::new(&cfg, "run-script", Some("v20.0.0"));
        let pkg = json!({"name": "x", "version": "1.0.0", "config": {"port": 80}, "bin": {"a=b": "c"}});
        let args = ["it's $HOME".to_string(), "b c".into()];
        let s = Script {
            event: "test",
            command: r#"printf '%s|' "$npm_package_name" "$npm_package_config_port" "$npm_lifecycle_event""#,
            args: &args,
            dir: Path::new("/tmp"),
            package: &pkg,
            inherit: false,
        };
        assert_eq!(r.run(&s).unwrap().output, "x|80|test|it's $HOME|b c|");
        let e = r.check(&Script { command: "echo boom; exit 3", args: &[], ..s }, "x@1").unwrap_err().to_string();
        assert!(e.contains("exit code 3") && e.contains("boom"), "{e}");
    }
}
