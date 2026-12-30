//! npm accepts its configuration options anywhere on the command line. They
//! are taken out here, before the command itself is parsed.

use std::collections::BTreeMap;

const BOOLS: &[&str] = &[
    "all", "allow-same-version", "audit", "dry-run", "engine-strict", "force", "foreground-scripts", "fund", "git-tag-version",
    "global", "if-present", "ignore-scripts", "include-workspace-root", "json", "legacy-bundling", "legacy-peer-deps", "long",
    "offline", "optional", "package-lock", "package-lock-only", "parseable", "prefer-dedupe", "prefer-offline", "prefer-online",
    "production", "progress", "published", "save", "save-dev", "save-exact", "save-optional", "save-peer", "save-prod", "silent",
    "strict-peer-deps", "strict-ssl", "timing", "workspaces", "yes",
];
const VALUES: &[&str] = &[
    "access", "audit-level", "before", "ca", "cafile", "call", "cpu", "depth", "fetch-retries", "fetch-timeout", "format",
    "globalconfig", "https-proxy", "include", "install-strategy", "libc", "link-method", "location", "lockfile-version", "loglevel",
    "maxsockets", "message", "min-release-age", "node-version", "noproxy", "omit", "only", "os", "otp", "pack-destination",
    "package", "policy", "prefix", "preid", "proxy", "registry", "replace-registry-host", "runs", "hoistpm-cache", "save-prefix", "sbom-format",
    "scope", "script-shell", "tag", "tag-version-prefix", "userconfig", "workspace",
];
const SHORT: &[(char, &str, &str)] = &[
    ('D', "save-dev", "true"), ('O', "save-optional", "true"), ('P', "save-prod", "true"), ('E', "save-exact", "true"),
    ('g', "global", "true"), ('f', "force", "true"), ('y', "yes", "true"), ('s', "loglevel", "silent"),
    ('a', "all", "true"), ('l', "long", "true"), ('p', "parseable", "true"), ('S', "save", "true"),
];

pub struct Parsed {
    pub config: BTreeMap<String, String>,
    pub args: Vec<String>,
    pub unknown: Vec<String>,
}

pub fn parse(argv: Vec<String>) -> Parsed {
    let mut p = Parsed { config: BTreeMap::new(), args: vec![], unknown: vec![] };
    let mut it = argv.into_iter().peekable();
    let set = |c: &mut BTreeMap<String, String>, k: &str, v: String| {
        // Repeatable options accumulate.
        if matches!(k, "workspace" | "omit" | "include" | "package") {
            c.entry(k.into()).and_modify(|o| *o += &format!("\n{v}")).or_insert(v);
        } else {
            c.insert(k.into(), v);
        }
    };
    while let Some(a) = it.next() {
        // Everything after the command of `exec` belongs to that command.
        let is_exec = matches!(p.args.first().map(String::as_str), Some("exec" | "x")) && p.args.len() >= 2;
        if a == "--" {
            p.args.extend(it);
            break;
        }
        if is_exec {
            p.args.push(a);
            p.args.extend(it);
            break;
        }
        if let Some(body) = a.strip_prefix("--").filter(|b| !b.is_empty()) {
            let (k, v) = body.split_once('=').map_or((body, None), |(k, v)| (k, Some(v.to_string())));
            let k = match k {
                "ws" => "workspaces",
                "iwr" => "include-workspace-root",
                "local" => "no-global",
                "verbose" | "quiet" => {
                    set(&mut p.config, "loglevel", if k == "quiet" { "warn" } else { "verbose" }.into());
                    continue;
                }
                "silent" => {
                    set(&mut p.config, "loglevel", "silent".into());
                    continue;
                }
                "help" | "version" => {
                    p.args.push(a);
                    continue;
                }
                "profile" => "timing",
                k => k,
            };
            if let Some(n) = k.strip_prefix("no-").filter(|n| BOOLS.contains(n)) {
                set(&mut p.config, n, "false".into());
            } else if BOOLS.contains(&k) {
                let next = it.next_if(|n| v.is_none() && (n == "true" || n == "false"));
                set(&mut p.config, k, v.or(next).unwrap_or_else(|| "true".into()));
            } else if VALUES.contains(&k) || k.ends_with(":registry") {
                match v.or_else(|| it.next()) {
                    Some(v) => set(&mut p.config, k, v),
                    None => p.unknown.push(a),
                }
            } else {
                p.unknown.push(a.clone());
                set(&mut p.config, k, v.unwrap_or_else(|| "true".into()));
            }
            continue;
        }
        match a.strip_prefix('-').filter(|b| !b.is_empty()) {
            Some("h" | "v") => p.args.push(a),
            Some("ws") => set(&mut p.config, "workspaces", "true".into()),
            Some("w" | "c" | "C" | "m") => {
                let k = [("w", "workspace"), ("c", "call"), ("C", "prefix"), ("m", "message")].iter().find(|x| x.0 == &a[1..]).unwrap().1;
                match it.next() {
                    Some(v) => set(&mut p.config, k, v),
                    None => p.unknown.push(a),
                }
            }
            Some(b) if b.starts_with("w=") => set(&mut p.config, "workspace", b[2..].into()),
            Some(b) if b.chars().all(|c| SHORT.iter().any(|s| s.0 == c) || c == 'd') => {
                for c in b.chars() {
                    match SHORT.iter().find(|s| s.0 == c) {
                        Some((_, k, v)) => set(&mut p.config, k, (*v).into()),
                        None => set(&mut p.config, "loglevel", "verbose".into()),
                    }
                }
            }
            Some(_) => p.unknown.push(a),
            None => p.args.push(a),
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    fn go(s: &str) -> Parsed {
        parse(s.split(' ').map(String::from).collect())
    }
    #[test]
    fn options_anywhere() {
        let p = go("install -DE react --no-audit --omit=dev --omit peer -w a -w b --registry http://x/ --legacy-peer-deps");
        assert_eq!(p.args, ["install", "react"]);
        let g = |k: &str| p.config[k].as_str();
        assert_eq!((g("save-dev"), g("save-exact"), g("audit"), g("omit"), g("workspace")), ("true", "true", "false", "dev\npeer", "a\nb"));
        assert_eq!((g("registry"), g("legacy-peer-deps")), ("http://x/", "true"));
    }
    #[test]
    fn passthrough() {
        assert_eq!(go("run build -- --watch -D").args, ["run", "build", "--watch", "-D"]);
        let p = go("exec --yes cowsay --json hi");
        assert_eq!(p.args, ["exec", "cowsay", "--json", "hi"]);
        assert_eq!(p.config["yes"], "true");
        assert_eq!(go("i --nope").unknown, ["--nope"]);
    }
}
