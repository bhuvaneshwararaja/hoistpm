//! Running other package managers on a throwaway copy of the project.

mod layout;

pub use layout::Layout;

use crate::config::find_in_path;
use crate::manifest::{fail, fsutil};
use crate::workspace::Workspaces;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Hoistpm,
    Npm,
    Pnpm,
    Bun,
}

pub const TOOLS: [Tool; 4] = [Tool::Hoistpm, Tool::Npm, Tool::Pnpm, Tool::Bun];
const LOCKS: [&str; 6] = ["package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "bun.lock", "bun.lockb", "yarn.lock"];

/// What one run of a tool cost.
#[derive(Clone, Copy, Debug)]
pub struct Cost {
    pub wall: Duration,
    /// Processor time, and peak memory in bytes. Unix only.
    pub cpu: Option<Duration>,
    pub memory: Option<u64>,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Hoistpm => "hoistpm",
            Tool::Npm => "npm",
            Tool::Pnpm => "pnpm",
            Tool::Bun => "bun",
        }
    }
    /// The tools named on the command line, which must be installed.
    pub fn parse(names: &[String]) -> Result<Vec<Tool>> {
        let mut out = vec![];
        for n in names {
            let Some(t) = TOOLS.into_iter().find(|t| t.name() == n) else {
                fail!("EUSAGE", "unknown package manager {n:?}: use hoistpm, npm, pnpm or bun");
            };
            if t.program().is_none() {
                fail!("ENOENT", "{n} is not installed, or not in PATH");
            }
            if !out.contains(&t) {
                out.push(t);
            }
        }
        Ok(out)
    }
    pub fn program(self) -> Option<PathBuf> {
        match self {
            Tool::Hoistpm => std::env::current_exe().ok(),
            t => find_in_path(t.name()),
        }
    }
    pub fn version(self) -> String {
        let o = self.program().and_then(|p| Command::new(p).arg("--version").current_dir(std::env::temp_dir()).output().ok());
        let text = o.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        text.rsplit(' ').next().unwrap_or("").to_string()
    }
    /// Install without running any code of the project or its dependencies.
    /// With `caches`, the tool keeps its cache there instead of in its usual place.
    pub fn install(self, dir: &Path, caches: Option<&Path>) -> Result<Cost> {
        let mut c = Command::new(self.program().with_context(|| format!("{} is not installed", self.name()))?);
        c.arg("install").arg("--ignore-scripts").current_dir(dir).env_remove("CI");
        match self {
            Tool::Hoistpm | Tool::Npm => c.args(["--no-audit", "--no-fund"]),
            Tool::Pnpm => c.args(["--no-frozen-lockfile", "--config.strict-peer-dependencies=false", "--config.confirm-modules-purge=false"]),
            Tool::Bun => &mut c,
        };
        if let Some(d) = caches {
            let d = d.join(self.name());
            match self {
                Tool::Hoistpm => c.env("HOISTPM_CACHE", d),
                Tool::Npm => c.env("npm_config_cache", d),
                Tool::Pnpm => c.arg(format!("--store-dir={}", d.join("store").display())).env("XDG_CACHE_HOME", d.join("cache")),
                Tool::Bun => c.env("BUN_INSTALL_CACHE_DIR", d),
            };
        }
        // Files instead of pipes: a full pipe would block the tool.
        let mut log = tempfile::tempfile()?;
        c.stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log.try_clone()?);
        let start = Instant::now();
        let child = c.spawn().with_context(|| format!("cannot start {}", self.name()))?;
        let (ok, cpu, memory) = wait(child)?;
        let cost = Cost { wall: start.elapsed(), cpu, memory };
        if !ok {
            use std::io::{Read, Seek};
            let mut text = vec![];
            log.rewind()?;
            log.read_to_end(&mut text)?;
            let text = String::from_utf8_lossy(&text);
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            fail!("ETOOL", "{} could not install a copy of this project:\n{}", self.name(), lines[lines.len().saturating_sub(12)..].join("\n"));
        }
        Ok(cost)
    }
}

#[cfg(unix)]
fn wait(child: std::process::Child) -> Result<(bool, Option<Duration>, Option<u64>)> {
    let (mut status, mut u) = (0, unsafe { std::mem::zeroed::<libc::rusage>() });
    // SAFETY: the process is our child, and nothing else waits for it.
    while unsafe { libc::wait4(child.id() as i32, &mut status, 0, &mut u) } < 0 {
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e.into());
        }
    }
    let time = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
    // macOS counts bytes, the others kilobytes.
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    Ok((libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0, Some(time(u.ru_utime) + time(u.ru_stime)), Some(u.ru_maxrss as u64 * unit)))
}
#[cfg(not(unix))]
fn wait(mut child: std::process::Child) -> Result<(bool, Option<Duration>, Option<u64>)> {
    Ok((child.wait()?.success(), None, None))
}

/// Copy what an installation needs: manifests, lockfiles and `.npmrc`.
pub fn copy_project(root: &Path, ws: &Workspaces, to: &Path, tool: Tool) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for f in LOCKS.iter().chain(&[".npmrc", "pnpm-workspace.yaml", "bunfig.toml"]) {
        if root.join(f).is_file() {
            std::fs::copy(root.join(f), to.join(f))?;
        }
    }
    let mut m: Value = crate::manifest::Manifest::read_value(root)?;
    if let Some(o) = m.as_object_mut() {
        // These make a tool refuse projects of another one.
        o.shift_remove("packageManager");
        o.shift_remove("devEngines");
    }
    let locations: Vec<&str> = ws.values().map(|w| w.location.as_str()).collect();
    if let Some(l) = locations.iter().find(|l| l.starts_with("..")) {
        fail!("EWORKSPACE", "the workspace {l} is outside the project, so the project cannot be copied");
    }
    std::fs::write(to.join("package.json"), m.to_string())?;
    for l in &locations {
        std::fs::create_dir_all(to.join(l))?;
        std::fs::copy(root.join(l).join("package.json"), to.join(l).join("package.json"))?;
    }
    if tool == Tool::Pnpm && !locations.is_empty() && !to.join("pnpm-workspace.yaml").exists() {
        // JSON is valid YAML.
        std::fs::write(to.join("pnpm-workspace.yaml"), json!({"packages": locations, "linkWorkspacePackages": true}).to_string())?;
    }
    if tool == Tool::Pnpm && !to.join("pnpm-lock.yaml").exists() && to.join("package-lock.json").exists() {
        // Start from the same versions. If that fails, pnpm chooses its own.
        if let Some(p) = tool.program() {
            let _ = Command::new(p).arg("import").current_dir(to).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
    Ok(())
}

/// Delete `node_modules`, and with `locks` the lockfiles, of a copy.
pub fn reset(copy: &Path, ws: &Workspaces, locks: bool) -> Result<()> {
    for d in std::iter::once(copy.to_path_buf()).chain(ws.values().map(|w| copy.join(&w.location))) {
        fsutil::remove(&d.join("node_modules"))?;
    }
    for l in LOCKS.iter().filter(|_| locks) {
        fsutil::remove(&copy.join(l))?;
    }
    Ok(())
}
