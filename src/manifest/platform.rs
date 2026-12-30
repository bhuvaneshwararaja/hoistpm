use crate::manifest::Manifest;
use crate::semver::{Range, Version};

/// The target system, using Node's names for it.
#[derive(Clone, Debug)]
pub struct Platform {
    pub os: String,
    pub cpu: String,
    pub libc: Option<String>,
    pub node: Option<Version>,
}

impl Platform {
    pub fn current() -> Platform {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            o => o,
        };
        let cpu = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x64",
            "x86" => "ia32",
            "powerpc64" => "ppc64",
            "loongarch64" => "loong64",
            c => c,
        };
        let libc = (os == "linux").then(|| {
            let musl = std::fs::read_dir("/lib")
                .map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("ld-musl-")))
                .unwrap_or(false);
            if musl { "musl" } else { "glibc" }.to_string()
        });
        Platform { os: os.into(), cpu: cpu.into(), libc, node: None }
    }

    pub fn supports(&self, m: &Manifest) -> bool {
        check(&m.os, Some(&self.os)) && check(&m.cpu, Some(&self.cpu)) && check(&m.libc, self.libc.as_deref())
    }

    /// Whether `engines.node` accepts the active Node version.
    pub fn engine_ok(&self, m: &Manifest) -> bool {
        match (&self.node, m.engines_node()) {
            (Some(v), Some(e)) => Range::parse_with(e, false, true).is_some_and(|r| r.satisfies(v)),
            _ => true,
        }
    }
}

fn check(list: &[String], value: Option<&str>) -> bool {
    if list.is_empty() || (list.len() == 1 && list[0] == "any") {
        return true;
    }
    let Some(value) = value else { return false };
    let (mut negated, mut matched) = (0, false);
    for e in list {
        match e.strip_prefix('!') {
            Some(n) if n == value => return false,
            Some(_) => negated += 1,
            None => matched |= e == value,
        }
    }
    matched || negated == list.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lists() {
        let l = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(check(&l(&["darwin", "linux"]), Some("linux")));
        assert!(!check(&l(&["!linux"]), Some("linux")));
        assert!(check(&l(&["!win32"]), Some("linux")));
        assert!(!check(&l(&["musl"]), None));
    }
}
