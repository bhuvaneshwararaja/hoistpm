//! Dependency specifiers, following `npm-package-arg`.

use crate::manifest::{fsutil, CodeError};
use crate::semver::{Range, Version};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub name: Option<String>,
    /// The specifier without the name, e.g. `^1.0.0`.
    pub raw: String,
    pub kind: SpecKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SpecKind {
    Version(Version),
    Range(Range),
    Tag(String),
    Alias(Box<Spec>),
    Directory(PathBuf),
    File(PathBuf),
    Remote(String),
    Git(Git),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Git {
    /// URL to hand to `git`.
    pub url: String,
    pub hosted: Option<Hosted>,
    pub committish: Option<String>,
    pub range: Option<String>,
    pub subdir: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hosted {
    pub host: &'static str,
    pub path: String,
    /// Clone over HTTPS because the user asked for it explicitly.
    pub https: bool,
}

const HOSTS: [(&str, &str); 4] =
    [("github", "github.com"), ("gitlab", "gitlab.com"), ("bitbucket", "bitbucket.org"), ("gist", "gist.github.com")];

impl Hosted {
    fn domain(&self) -> &'static str {
        HOSTS.iter().find(|h| h.0 == self.host).unwrap().1
    }
    pub fn ssh_url(&self) -> String {
        format!("git+ssh://git@{}/{}.git", self.domain(), self.path)
    }
    pub fn https_url(&self) -> String {
        format!("https://{}/{}.git", self.domain(), self.path)
    }
    pub fn shortcut(&self) -> String {
        format!("{}:{}", self.host, self.path)
    }
    /// Direct download of a commit, much faster than cloning.
    pub fn tarball(&self, sha: &str) -> Option<String> {
        match self.host {
            "github" => Some(format!("https://codeload.github.com/{}/tar.gz/{sha}", self.path)),
            _ => None,
        }
    }
}

fn parse_hosted(s: &str) -> Option<(Hosted, Option<&str>)> {
    let (main, hash) = match s.split_once('#') {
        Some((m, h)) => (m, Some(h)),
        None => (s, None),
    };
    let ok = |p: &str| {
        let p = p.trim_matches('/').strip_suffix(".git").unwrap_or(p.trim_matches('/')).to_string();
        let mut it = p.split('/');
        let good = |s: Option<&str>| s.is_some_and(|s| !s.is_empty() && !s.starts_with('.') && !s.contains([' ', '@', ':']));
        (good(it.next()) && good(it.next()) && it.next().is_none()).then_some(p)
    };
    let mk = |host, path, https| Some((Hosted { host, path, https }, hash));
    for (host, domain) in HOSTS {
        if let Some(p) = main.strip_prefix(host).and_then(|r| r.strip_prefix(':')) {
            if host == "gist" {
                return mk(host, p.rsplit('/').next()?.to_string(), false);
            }
            return mk(host, ok(p)?, false);
        }
        let m = main.strip_prefix("git+").unwrap_or(main);
        for (pre, https) in [("https://", true), ("http://", true), ("ssh://", false), ("git://", false), ("", false)] {
            let Some(r) = m.strip_prefix(pre) else { continue };
            let r = r.strip_prefix("git@").or_else(|| r.strip_prefix("www.")).unwrap_or(r);
            if let Some(r) = r.strip_prefix(domain) {
                if let Some(p) = r.strip_prefix('/').or_else(|| r.strip_prefix(':')) {
                    return mk(host, ok(p)?, https);
                }
            }
        }
    }
    if !main.contains(':') && !main.starts_with(['.', '/', '~', '@']) && main.matches('/').count() == 1 {
        return mk("github", ok(main)?, false);
    }
    None
}

fn is_file_type(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.ends_with(".tgz") || l.ends_with(".tar.gz") || l.ends_with(".tar")
}

fn url_scheme(s: &str) -> Option<&str> {
    let (sch, _) = s.split_once(':')?;
    (!sch.is_empty() && sch.bytes().all(|b| b.is_ascii_alphabetic() || b == b'+')).then_some(sch)
}

impl Git {
    fn new(url: String, hosted: Option<Hosted>, committish: Option<&str>) -> Git {
        let mut g = Git { url, hosted, committish: None, range: None, subdir: None };
        for part in committish.unwrap_or("").split("::").filter(|p| !p.is_empty()) {
            match part.split_once(':') {
                Some(("semver", r)) => {
                    g.range = Some(percent_encoding::percent_decode_str(r).decode_utf8_lossy().into_owned())
                }
                Some(("path", p)) => g.subdir = Some(p.trim_matches('/').to_string()),
                Some(_) => {}
                None => g.committish = Some(part.to_string()),
            }
        }
        g
    }
    /// Lockfile form for a resolved commit.
    pub fn resolved(&self, sha: &str) -> String {
        match &self.hosted {
            Some(h) => format!("{}#{sha}", h.ssh_url()),
            None if self.url.contains("://") => format!("git+{}#{sha}", self.url),
            None => format!("git+ssh://{}#{sha}", self.url),
        }
    }
    pub fn same_repo(&self, o: &Git) -> bool {
        match (&self.hosted, &o.hosted) {
            (Some(a), Some(b)) => a.host == b.host && a.path == b.path,
            (None, None) => self.url == o.url,
            _ => false,
        }
    }
}

impl Spec {
    /// Parse a command-line argument such as `react@^18` or `./pkg.tgz`.
    pub fn parse(arg: &str, cwd: &Path) -> Result<Spec, CodeError> {
        let at = arg.get(1..).and_then(|s| s.find('@')).map(|i| i + 1);
        let name_part = at.map_or(arg, |i| &arg[..i]);
        let scp = !arg.starts_with('@') && !arg.contains("://") && arg.contains('@') && {
            let after = arg.split_once('@').unwrap().1;
            after.contains(':') && after.split(':').next().unwrap().contains('.') && !after.starts_with("npm:")
        };
        if url_scheme(arg).is_some() {
            return Spec::resolve(None, arg, cwd);
        }
        if scp {
            return Spec::resolve(None, &format!("git+ssh://{arg}"), cwd);
        }
        if !name_part.starts_with('@') && (name_part.contains('/') || is_file_type(name_part)) {
            return Spec::resolve(None, arg, cwd);
        }
        if let Some(i) = at {
            let s = &arg[i + 1..];
            return Spec::resolve(Some(name_part), if s.is_empty() { "*" } else { s }, cwd);
        }
        if valid_name(arg) {
            return Spec::resolve(Some(arg), "*", cwd);
        }
        Spec::resolve(None, arg, cwd)
    }

    /// Parse the value of a dependency entry declared by a package in `dir`.
    pub fn resolve(name: Option<&str>, raw: &str, dir: &Path) -> Result<Spec, CodeError> {
        if let Some(n) = name {
            if !valid_name(n) {
                return Err(CodeError::new("EINVALIDPACKAGENAME", format!("Invalid package name \"{n}\"")));
            }
        }
        let kind = Self::kind(name, raw, dir)?;
        Ok(Spec { name: name.map(String::from), raw: raw.to_string(), kind })
    }

    fn kind(name: Option<&str>, raw: &str, dir: &Path) -> Result<SpecKind, CodeError> {
        let t = raw.trim();
        let lower = t.get(..5).map(|s| s.to_ascii_lowercase());
        let windows_abs = t.len() > 2 && t.as_bytes()[0].is_ascii_alphabetic() && &t[1..2] == ":" && matches!(&t[2..3], "\\" | "/");
        let is_path = t.starts_with(['.', '/']) || t.starts_with("~/") || windows_abs || (cfg!(windows) && t.starts_with('\\'));
        if lower.as_deref() == Some("file:") || is_path {
            return Ok(Self::file(t, dir));
        }
        if t.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("npm:")) {
            let sub = Spec::parse(&t[4..], dir)?;
            if sub.name.is_none() || !sub.is_registry() || matches!(sub.kind, SpecKind::Alias(_)) {
                return Err(CodeError::new("EINVALIDALIAS", format!("aliases only work for registry deps: {raw}")));
            }
            return Ok(SpecKind::Alias(Box::new(sub)));
        }
        if let Some((h, c)) = parse_hosted(t) {
            let url = if h.https { h.https_url() } else { h.ssh_url().trim_start_matches("git+").to_string() };
            return Ok(SpecKind::Git(Git::new(url, Some(h), c)));
        }
        if let Some(sch) = url_scheme(t) {
            let (main, hash) = t.split_once('#').map_or((t, None), |(a, b)| (a, Some(b)));
            return match sch.to_ascii_lowercase().as_str() {
                "http" | "https" => Ok(SpecKind::Remote(t.to_string())),
                "git" | "git+http" | "git+https" | "git+ssh" | "git+file" | "git+rsync" | "git+ftp" => {
                    let mut url = main.strip_prefix("git+").unwrap_or(main).to_string();
                    // scp-style: ssh://git@host:owner/repo
                    if let Some(r) = url.strip_prefix("ssh://") {
                        if let Some((h, p)) = r.split_once(':') {
                            if !h.contains('/') && !p.starts_with(|c: char| c.is_ascii_digit()) {
                                url = format!("{h}:{p}");
                            }
                        }
                    }
                    Ok(SpecKind::Git(Git::new(url, None, hash)))
                }
                s => Err(CodeError::new(
                    "EUNSUPPORTEDPROTOCOL",
                    format!("Unsupported URL Type \"{s}:\": {}{raw}", name.map(|n| format!("{n}@")).unwrap_or_default()),
                )),
            };
        }
        if t.contains('/') || is_file_type(t) {
            return Ok(Self::file(t, dir));
        }
        if let Some(v) = Version::parse_loose(t) {
            return Ok(SpecKind::Version(v));
        }
        if let Some(r) = Range::parse_loose(t) {
            return Ok(SpecKind::Range(r));
        }
        if t.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b)) {
            return Ok(SpecKind::Tag(t.to_string()));
        }
        Err(CodeError::new("EINVALIDTAGNAME", format!("Invalid tag name \"{t}\"")))
    }

    fn file(t: &str, dir: &Path) -> SpecKind {
        let mut p = if t.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:")) { &t[5..] } else { t };
        // file:///abs, file://./rel
        while p.starts_with("//") {
            p = &p[1..];
        }
        if p.starts_with("/./") || p.starts_with("/../") {
            p = &p[1..];
        }
        let decoded = percent_encoding::percent_decode_str(p).decode_utf8_lossy();
        let path = match decoded.strip_prefix("~/").or_else(|| decoded.strip_prefix("/~/")) {
            Some(r) => fsutil::home().join(r),
            None => dir.join(&*decoded),
        };
        let path = fsutil::normalize(&path);
        if is_file_type(&decoded) {
            SpecKind::File(path)
        } else {
            SpecKind::Directory(path)
        }
    }

    pub fn is_registry(&self) -> bool {
        matches!(self.kind, SpecKind::Version(_) | SpecKind::Range(_) | SpecKind::Tag(_) | SpecKind::Alias(_))
    }
    pub fn is_any(&self) -> bool {
        self.raw.is_empty() || self.raw == "*"
    }
    /// The registry package this specifier refers to, looking through aliases.
    pub fn target<'a>(&'a self, fallback: &'a str) -> (&'a str, &'a SpecKind) {
        match &self.kind {
            SpecKind::Alias(s) => (s.name.as_deref().unwrap_or(fallback), &s.kind),
            k => (self.name.as_deref().unwrap_or(fallback), k),
        }
    }
}

/// `validForOldPackages`, plus a guard against names that would escape
/// `node_modules`.
pub(crate) fn valid_name(n: &str) -> bool {
    let bare = match n.strip_prefix('@') {
        Some(r) => match r.split_once('/') {
            Some((s, p)) if part(s) && !p.contains('/') => p,
            _ => return false,
        },
        None => n,
    };
    fn part(s: &str) -> bool {
        !s.is_empty()
            && !s.starts_with('.')
            && s.trim() == s
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b))
    }
    part(bare) && !matches!(bare.to_ascii_lowercase().as_str(), "node_modules" | "favicon.ico")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(s: &str) -> Spec {
        Spec::parse(s, Path::new("/w")).unwrap()
    }
    #[test]
    fn arguments() {
        assert!(matches!(p("react").kind, SpecKind::Range(_)));
        assert!(matches!(p("@babel/core@7.0.0").kind, SpecKind::Version(_)));
        assert!(matches!(p("react@next").kind, SpecKind::Tag(_)));
        assert_eq!(p("./a/../b").kind, SpecKind::Directory("/w/b".into()));
        assert_eq!(p("x.tgz").kind, SpecKind::File("/w/x.tgz".into()));
        assert!(matches!(p("https://e.com/x.tgz").kind, SpecKind::Remote(_)));
        let a = p("foo@npm:bar@^2");
        assert_eq!(a.name.as_deref(), Some("foo"));
        assert_eq!(a.target("foo").0, "bar");
    }
    #[test]
    fn git() {
        for s in ["user/repo#v1", "github:user/repo#v1", "git@github.com:user/repo.git#v1", "https://github.com/user/repo.git#v1", "git+ssh://git@github.com/user/repo.git#v1", "git://github.com/user/repo#v1"] {
            let SpecKind::Git(g) = p(s).kind else { panic!("{s}: {:?}", p(s)) };
            assert_eq!(g.resolved("abc"), "git+ssh://git@github.com/user/repo.git#abc", "{s}");
            assert_eq!(g.committish.as_deref(), Some("v1"));
        }
        let SpecKind::Git(g) = p("git+https://git.corp.io/a/b.git#semver:^1").kind else { panic!() };
        assert_eq!((g.url.as_str(), g.range.as_deref()), ("https://git.corp.io/a/b.git", Some("^1")));
        assert!(matches!(p("https://github.com/u/r/archive/x.tar.gz").kind, SpecKind::Remote(_)));
    }
    #[test]
    fn hostile_names() {
        for n in ["../x", "@../x", "a/b/c", "@a/../../x", "node_modules", "", ".x", "@a/.."] {
            assert!(!valid_name(n), "{n}");
        }
        assert!(Spec::resolve(Some("a"), "workspace:*", Path::new("/")).is_err());
    }
}
