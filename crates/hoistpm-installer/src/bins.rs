//! Executables in `node_modules/.bin`.

use anyhow::Result;
use hoistpm_lockfile::Lockfile;
use hoistpm_manifest::{fsutil, locale_cmp};
use std::collections::BTreeMap;
use std::path::Path;

/// Create, update and prune the `.bin` directory next to every installed
/// package. `prefer` lists direct dependencies, which win name clashes.
pub fn link_bins(root: &Path, l: &Lockfile, prefer: &dyn Fn(&str) -> bool) -> Result<()> {
    let mut dirs: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut locs: Vec<&String> = l.packages.keys().filter(|k| k.contains("node_modules/")).collect();
    locs.sort_by(|a, b| (!prefer(a)).cmp(&!prefer(b)).then_with(|| locale_cmp(a, b)));
    dirs.insert("node_modules".into(), Default::default());
    for loc in locs {
        let e = &l.packages[loc];
        let (up, name) = loc.rsplit_once("node_modules/").unwrap();
        let d = dirs.entry(format!("{up}node_modules")).or_default();
        for (cmd, target) in &e.manifest.bin {
            d.entry(cmd.clone()).or_insert_with(|| format!("../{name}/{target}"));
        }
    }
    for (dir, bins) in dirs {
        let bin = root.join(&dir).join(".bin");
        for e in std::fs::read_dir(&bin).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            let cmd = if cfg!(windows) { n.trim_end_matches(".cmd").trim_end_matches(".ps1") } else { &n };
            if !bins.contains_key(cmd) {
                let _ = fsutil::remove(&e.path());
            }
        }
        if bins.is_empty() {
            let _ = std::fs::remove_dir(&bin);
            continue;
        }
        std::fs::create_dir_all(&bin)?;
        for (cmd, target) in bins {
            link_bin(&bin, &cmd, &target)?;
        }
    }
    Ok(())
}

/// Remove a command, on Windows with its `.cmd` and `.ps1` launchers.
pub fn unlink_bin(bin: &Path, cmd: &str) -> std::io::Result<()> {
    for ext in if cfg!(windows) { &["", ".cmd", ".ps1"][..] } else { &[""] } {
        fsutil::remove(&bin.join(format!("{cmd}{ext}")))?;
    }
    Ok(())
}

/// Link one command. `target` is relative to `bin`.
pub fn link_bin(bin: &Path, cmd: &str, target: &str) -> Result<()> {
    let at = bin.join(cmd);
    let abs = bin.join(target);
    if !abs.exists() {
        // Built later by an install script, or simply a broken package.
        tracing::debug!("bin target missing: {}", abs.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::read_link(&at).is_ok_and(|l| l == Path::new(target)) {
            return Ok(());
        }
        fsutil::remove(&at)?;
        std::os::unix::fs::symlink(target, &at)?;
        // Store packages are executable already; linked directories may not be.
        if let Ok(m) = std::fs::metadata(&abs) {
            if m.permissions().mode() & 0o111 == 0 {
                let _ = std::fs::set_permissions(&abs, std::fs::Permissions::from_mode(m.permissions().mode() | 0o111));
            }
        }
    }
    #[cfg(windows)]
    {
        let head = std::fs::read(&abs).unwrap_or_default();
        let line = String::from_utf8_lossy(head.split(|b| *b == b'\n').next().unwrap_or(&[])).trim().to_string();
        let prog = line.strip_prefix("#!").map(|s| s.trim().trim_start_matches("/usr/bin/env ").trim_start_matches("-S ").rsplit('/').next().unwrap_or("node").to_string());
        let t = target.replace('/', "\\");
        let (p, sh) = match &prog {
            Some(p) => (format!("{p} "), format!("exec {p} ")),
            None => (String::new(), "exec ".into()),
        };
        std::fs::write(at.with_file_name(format!("{cmd}.cmd")), format!("@ECHO off\r\n{p}\"%~dp0\\{t}\" %*\r\n"))?;
        std::fs::write(at.with_file_name(format!("{cmd}.ps1")), format!("& {p}\"$PSScriptRoot/{target}\" $args\nexit $LASTEXITCODE\n"))?;
        std::fs::write(&at, format!("#!/bin/sh\nbasedir=$(dirname \"$(echo \"$0\" | sed -e 's,\\\\,/,g')\")\n{sh}\"$basedir/{target}\" \"$@\"\n"))?;
    }
    Ok(())
}
