//! Git operations through the user's `git`, so that SSH agents, credential
//! helpers and proxies work as configured.

use anyhow::{Context, Result};
use hoistpm_manifest::{fail, Git};
use hoistpm_semver::{Range, Version};
use std::path::Path;
use tokio::process::Command;

async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", std::env::var("GIT_SSH_COMMAND").unwrap_or("ssh -oBatchMode=yes".into()))
        // `ext::` and friends would execute arbitrary commands.
        .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file")
        .kill_on_drop(true)
        .output()
        .await
        .context("cannot run git; is it installed?")?;
    if !out.status.success() {
        fail!("EGIT", "git {} failed: {}", args[0], String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Hosted repositories default to SSH in npm; fall back to anonymous HTTPS.
fn urls(g: &Git) -> Vec<String> {
    match &g.hosted {
        Some(h) if h.https => vec![h.https_url()],
        Some(h) => vec![h.https_url(), h.ssh_url().trim_start_matches("git+").to_string()],
        None => vec![g.url.clone()],
    }
}

fn check(s: &str) -> Result<()> {
    if s.starts_with('-') || s.contains(['\0', '\n']) {
        fail!("EGIT", "refusing suspicious git argument {s:?}");
    }
    Ok(())
}

pub async fn resolve_ref(g: &Git, want: &str) -> Result<String> {
    check(want)?;
    let mut last = None;
    for u in urls(g) {
        check(&u)?;
        match git(Path::new("."), &["ls-remote", "--", &u]).await {
            Ok(o) => return pick_ref(&o, g, want).with_context(|| format!("in {u}")),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap())
}

fn pick_ref(ls: &str, g: &Git, want: &str) -> Result<String> {
    let refs: Vec<(&str, &str)> = ls.lines().filter_map(|l| l.split_once('\t')).collect();
    let find = |n: &str| refs.iter().find(|r| r.1 == n).map(|r| r.0.to_string());
    // Annotated tags list their commit under the peeled `^{}` name.
    let tag = |t: &str| find(&format!("refs/tags/{t}^{{}}")).or_else(|| find(&format!("refs/tags/{t}")));
    if let Some(r) = &g.range {
        let Some(range) = Range::parse_loose(r) else { fail!("EINVALIDTAGNAME", "invalid semver range {r}") };
        let tags = refs.iter().filter_map(|r| {
            let t = r.1.strip_prefix("refs/tags/")?.trim_end_matches("^{}");
            Some((Version::parse_loose(t)?, t))
        });
        let best = tags.filter(|t| range.satisfies(&t.0)).max_by(|a, b| a.0.cmp(&b.0));
        return match best.and_then(|b| tag(b.1)) {
            Some(s) => Ok(s),
            None => fail!("ETARGET", "no tag satisfies {r}"),
        };
    }
    let hit = if want == "HEAD" { find("HEAD") } else { None }
        .or_else(|| tag(want))
        .or_else(|| find(&format!("refs/heads/{want}")))
        .or_else(|| find(want))
        .or_else(|| refs.iter().find(|r| want.len() >= 7 && r.0.starts_with(want)).map(|r| r.0.to_string()));
    match hit {
        Some(s) => Ok(s),
        None => fail!("ETARGET", "no branch, tag or commit matches {want}"),
    }
}

pub async fn checkout(g: &Git, sha: &str, dir: &Path) -> Result<()> {
    check(sha)?;
    git(dir, &["init", "-q"]).await?;
    let mut last = None;
    for u in urls(g) {
        check(&u)?;
        // Not every server allows fetching a bare commit; then take it all.
        let shallow = git(dir, &["fetch", "-q", "--depth=1", "--", &u, sha]).await;
        let r = match shallow {
            Ok(_) => Ok(String::new()),
            Err(_) => git(dir, &["fetch", "-q", "--tags", "--", &u, "+refs/*:refs/remotes/o/*"]).await,
        };
        match r {
            Ok(_) => {
                git(dir, &["-c", "advice.detachedHead=false", "checkout", "-q", sha]).await?;
                let _ = std::fs::remove_dir_all(dir.join(".git"));
                return Ok(());
            }
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap())
}

/// Install dev dependencies and run `prepare`, like npm does before packing.
pub async fn prepare(dir: &Path) -> Result<()> {
    let out = Command::new(std::env::current_exe()?)
        .args(["install", "--include=dev", "--no-audit", "--no-save", "--no-progress"])
        .current_dir(dir)
        .env("HOISTPM_GIT_PREPARE", "1")
        .output()
        .await?;
    if !out.status.success() {
        fail!("EGITPREPARE", "git dependency preparation failed:\n{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoistpm_manifest::{Spec, SpecKind};
    #[test]
    fn refs() {
        let ls = "aaa\tHEAD\naaa\trefs/heads/main\nbbb\trefs/tags/v1.0.0\nccc\trefs/tags/v1.0.0^{}\nddd\trefs/tags/v1.2.0\neee\trefs/tags/v2.0.0\n";
        let g = |s: &str| match Spec::resolve(None, s, Path::new("/")).unwrap().kind {
            SpecKind::Git(g) => g,
            _ => panic!(),
        };
        assert_eq!(pick_ref(ls, &g("u/r"), "HEAD").unwrap(), "aaa");
        assert_eq!(pick_ref(ls, &g("u/r"), "v1.0.0").unwrap(), "ccc");
        assert_eq!(pick_ref(ls, &g("u/r"), "main").unwrap(), "aaa");
        assert_eq!(pick_ref(ls, &g("u/r#semver:^1"), "HEAD").unwrap(), "ddd");
        assert!(pick_ref(ls, &g("u/r"), "nope").is_err());
        assert!(check("--upload-pack=evil").is_err());
    }
}
