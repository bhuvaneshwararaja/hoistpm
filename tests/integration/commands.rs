use crate::sandbox::Sandbox;
use serde_json::json;

fn graph() -> Sandbox {
    let s = Sandbox::new();
    s.registry
        .add("a@1.0.0", json!({"dependencies": {"b": "^1"}, "license": "MIT"}))
        .add("b@1.0.0", json!({"license": "GPL-3.0"}))
        .add("b@1.0.5", json!({"license": "GPL-3.0"}))
        .add("b@2.0.0", json!({"license": "MIT"}));
    s.package(json!({"name": "proj", "version": "1.0.0", "dependencies": {"a": "1.0.0"}}));
    s
}

#[test]
fn queries() {
    let s = graph();
    s.run("install").ok();
    assert_eq!(s.run("ls --all --json").ok().json()["dependencies"]["a"]["dependencies"]["b"]["version"], "1.0.5");
    assert_eq!(s.run("why b --json").ok().json()[0]["path"], json!(["proj@1.0.0", "a@1.0.0", "b@1.0.5"]));
    assert!(s.run("graph").ok().out.contains("-->"));
    assert!(s.run("graph --format=dot").ok().out.starts_with("digraph"));
    let i = s.run("impact b@2.0.0 --json").ok().json();
    assert_eq!((&i["entryPoints"], &i["directDependents"][0]["accepts"]), (&json!(["a"]), &json!(false)));
    assert_eq!(s.run("licenses --json").ok().json()["licenses"], json!({"GPL-3.0": ["b@1.0.5"], "MIT": ["a@1.0.0"]}));
    let b = s.run("sbom").ok().json();
    assert_eq!((b["bomFormat"].as_str(), b["components"].as_array().unwrap().len()), (Some("CycloneDX"), 2));
    assert_eq!(s.run("sbom --sbom-format=spdx --json").ok().json()["spdxVersion"], "SPDX-2.3");
    assert_eq!(s.run("view b version").ok().out.trim(), "2.0.0");
    assert_eq!(s.run("view a@1.0.0 dependencies --json").ok().json(), json!({"b": "^1"}));
    std::fs::remove_dir_all(s.path("node_modules/b")).unwrap();
}

#[test]
fn outdated_lists_and_signals() {
    let s = graph();
    s.package(json!({"name": "proj", "dependencies": {"b": "^1.0.0"}}));
    s.run("install").ok();
    let r = s.run("outdated --json");
    assert_eq!(r.code, 1);
    assert_eq!(r.json()["b"], json!({"current": "1.0.5", "wanted": "1.0.5", "latest": "2.0.0", "dependent": "proj", "location": "node_modules/b", "type": "dependencies"}));
}

#[test]
fn audit_and_fix() {
    let s = graph();
    s.run("install a").ok();
    s.run("install b@1.0.0 --no-save").ok();
    s.registry.advisories(json!({"b": [{"id": 7, "title": "bad", "url": "https://x", "severity": "high", "vulnerable_versions": "<1.0.5"}]}));
    s.package(json!({"name": "proj", "version": "1.0.0", "dependencies": {"a": "1.0.0"}}));
    std::fs::remove_dir_all(s.path("node_modules")).unwrap();
    s.write("package-lock.json", &s.read("package-lock.json").replace("1.0.5", "1.0.0"));
    let l = s.json("package-lock.json");
    let fixed = s.registry.manifest("b", "1.0.0").unwrap()["dist"].clone();
    let mut l2 = l;
    l2["packages"]["node_modules/b"]["integrity"] = fixed["integrity"].clone();
    s.write("package-lock.json", &l2.to_string());
    let r = s.run("audit --json");
    assert_eq!((r.code, r.json()["metadata"]["vulnerabilities"]["high"].clone()), (1, json!(1)));
    assert_eq!(s.run("audit --audit-level=critical").code, 0);
    s.run("audit fix").ok();
    assert_eq!(s.version("b"), "1.0.5");
}

#[test]
fn scripts() {
    let s = Sandbox::new();
    // Scripts run in the shell of the system, as with npm.
    let var = |n: &str| if cfg!(windows) { format!("%{n}%") } else { format!("${n}") };
    let build = format!("echo two {} {}", var("npm_package_version"), var("npm_package_config_port"));
    s.package(json!({"name": "proj", "version": "3.2.1", "config": {"port": "80"}, "scripts": {
        "prebuild": "echo one", "build": build, "postbuild": "echo three",
        "bad": "exit 7", "test": "echo tested"}}));
    let o = s.run("run build -- a 'b").ok().out;
    let at = |t: &str| o.find(t).unwrap_or_else(|| panic!("{t} in {o}"));
    assert!(at("\none") < at("\ntwo 3.2.1 80 a") && at("\ntwo") < at("\nthree"));
    assert_eq!(s.run("run bad").code, 7);
    assert!(s.run("test").ok().out.contains("tested"));
    assert!(s.run("run biuld").fails("ENOSCRIPT").err.contains("hoistpm run build"));
    s.run("run nope --if-present").ok();
}

#[test]
fn exec() {
    let s = Sandbox::new();
    s.registry.add_files("say@1.0.0", json!({"bin": {"say": "cli.js"}}), &[("cli.js", "#!/usr/bin/env node\nconsole.log('say', process.argv.slice(2).join(' ')); process.exit(process.argv[3] === 'die' ? 3 : 0)")]);
    assert_eq!(s.run("exec say hello --json").ok().out.trim(), "say hello --json");
    s.registry.take_log();
    assert_eq!(s.run("exec --package=say -- say again").ok().out.trim(), "say again");
    assert_eq!(s.run("exec say please die").code, 3);
    assert!(!s.exists("node_modules"));
    s.run("install say").ok();
    s.registry.take_log();
    assert_eq!(s.run("x say local").ok().out.trim(), "say local");
    assert!(s.registry.take_log().is_empty());
}

#[test]
fn init_and_version() {
    let s = Sandbox::new();
    std::fs::remove_file(s.path("package.json")).unwrap();
    s.run("init -y").ok();
    assert_eq!((s.json("package.json")["name"].as_str(), s.json("package.json")["version"].as_str()), (Some("proj"), Some("1.0.0")));
    assert!(s.run("version minor").ok().out.contains("v1.1.0"));
    assert_eq!(s.json("package.json")["version"], "1.1.0");
}

#[test]
fn publishing() {
    let s = Sandbox::new();
    s.registry.require_token("s3cret");
    s.package(json!({"name": "@me/lib", "version": "1.0.0", "files": ["index.js"], "scripts": {"prepack": "node -e \"fs.writeFileSync('index.js', 'built')\""}}));
    s.write("notes.txt", "private");
    s.run("publish").fails("ENEEDAUTH");
    let host = s.registry.url.trim_start_matches("http:").to_string();
    s.write("../home/.npmrc", &format!("registry={}\n{host}:_authToken=s3cret\n", s.registry.url));
    let r = s.run("publish --dry-run --json").ok().json();
    let mut f: Vec<_> = r["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    f.sort();
    assert_eq!(f, ["index.js", "package.json"]);
    assert!(s.registry.manifest("@me/lib", "1.0.0").is_none());
    assert_eq!(s.run("whoami").ok().out.trim(), "tester");
    s.run("publish --access public").ok();
    s.run("publish").fails("E403");
    s.package(json!({"name": "proj"}));
    s.run("install @me/lib").ok();
    assert_eq!(s.read("node_modules/@me/lib/index.js"), "built");
    s.package(json!({"name": "x", "version": "1.0.0", "private": true}));
    s.run("publish").fails("EPRIVATE");
}

#[test]
fn registry_account() {
    let s = Sandbox::new();
    s.registry.add("@me/lib@1.0.0", json!({})).add("@me/lib@2.0.0", json!({}));
    assert!(s.run("ping").ok().out.contains("PONG"));
    s.registry.require_token("s3cret");
    s.run("whoami").fails("ENEEDAUTH");
    let r = s.run("login").ok();
    assert!(!r.out.contains("s3cret") && !r.err.contains("s3cret"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(s.path("../home/.npmrc")).unwrap();
        assert_eq!(m.permissions().mode() & 0o077, 0, "the token must not be readable by others");
    }
    assert_eq!(s.run("whoami").ok().out.trim(), "tester");
    s.run("dist-tag add @me/lib@1.0.0 old").ok();
    let tags = s.run("dist-tag ls @me/lib --json").ok().json();
    assert_eq!(tags, json!({"latest": "2.0.0", "old": "1.0.0"}));
    s.package(json!({"name": "proj"}));
    s.run("install @me/lib@old").ok();
    assert_eq!(s.json("node_modules/@me/lib/package.json")["version"], "1.0.0");
    s.run("dist-tag rm @me/lib old").ok();
    assert_eq!(s.run("dist-tag ls @me/lib --json").ok().json(), json!({"latest": "2.0.0"}));
    s.run("dist-tag add @me/lib").fails("EUSAGE");
    s.registry.take_log();
    let r = s.run("logout").ok();
    assert!(!r.out.contains("s3cret") && !r.err.contains("s3cret"));
    assert_eq!(s.registry.take_log(), ["DELETE -/user/token/s3cret"]);
    assert!(!s.read("../home/.npmrc").contains("s3cret"));
    s.run("whoami").fails("ENEEDAUTH");
}

#[test]
fn config_and_cache() {
    let s = graph();
    s.run("config set save-exact true").ok();
    assert_eq!(s.run("config get save-exact").ok().out.trim(), "true");
    s.run("config set //r.example/:_authToken abc").ok();
    s.run("config get //r.example/:_authToken").fails("is not shown");
    assert!(!s.run("config list").ok().out.contains("abc"));
    s.run("install b").ok();
    assert_eq!(s.json("package.json")["dependencies"]["b"], "2.0.0");
    assert_eq!(s.run("cache verify --json").ok().json()["packages"], 3);
    s.run("cache clean").ok();
    s.run("ci --offline").fails("ENOTCACHED");
}

#[test]
fn structured_output() {
    let s = graph();
    let v = s.run("install --json --timing").ok().json();
    assert_eq!(v["added"].as_array().unwrap().len(), 2);
    assert!(v["timing"].is_object());
    assert_eq!(s.run("install missing --json").json()["error"]["code"], "E404");
}

#[test]
fn telemetry_is_exported_only_on_request() {
    let s = graph();
    s.registry.file("v1/traces", "{}");
    s.run("install").ok();
    assert!(!s.registry.take_log().iter().any(|l| l.contains("v1/traces")));
    let mut c = s.command("ls");
    s.finish(c.env("OTEL_EXPORTER_OTLP_ENDPOINT", s.registry.url.trim_end_matches('/')).output().unwrap()).ok();
    assert!(s.registry.take_log().contains(&"POST v1/traces".to_string()));
    // An unreachable collector does not fail the command.
    let mut c = s.command("ls");
    s.finish(c.env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:9").output().unwrap()).ok();
}

#[test]
fn failed_installs_leave_no_trace() {
    let s = graph();
    s.run("install missing").fails("E404");
    assert!(!s.exists("node_modules") && !s.exists("package-lock.json"));
    assert_eq!(s.json("package.json")["dependencies"], json!({"a": "1.0.0"}));
}

#[test]
fn check_finds_undeclared_imports() {
    let s = graph();
    s.package(json!({"name": "proj", "version": "1.0.0", "dependencies": {"a": "1.0.0"}}));
    s.run("install").ok();
    s.write("src/ok.js", "import a from 'a'\nimport fs from 'fs'\nimport x from '@/x'\nimport y from 'not-installed'\n");
    let r = s.run("check").ok();
    assert!(r.out.contains("Checked 2 packages and 1 source file.") && r.out.contains("No problems found."), "{}", r.out);

    // `b` is only there because `a` needs it.
    s.write("src/bad.ts", "// import 'a'\nconst b = require('b')\n");
    s.write(".gitignore", "/out\n");
    s.write("out/bundle.js", "require('b')");
    s.write("example/package.json", r#"{"name": "example"}"#);
    s.write("example/index.js", "require('b')");
    s.write("src/broken.js", "const = {{{");
    let r = s.run("check --json");
    let v = r.json();
    assert_eq!((r.code, &v["ok"], &v["unreadable"]), (1, &json!(false), &json!(["src/broken.js"])));
    assert_eq!(v["undeclared"], json!([{"package": "b", "project": "", "installedFor": "a@1.0.0", "uses": ["src/bad.ts:2"]}]));
    let r = s.run("check");
    assert!(r.out.contains("hoistpm install b@^1.0.5"), "{}", r.out);
    s.run("install b@^1.0.5").ok();
    s.run("check").ok();
}

#[test]
fn check_finds_unmet_and_mixed_peers() {
    let s = Sandbox::new();
    s.registry.add("react@17.0.0", json!({})).add("react@18.0.0", json!({}));
    s.registry.add("ui@1.0.0", json!({"peerDependencies": {"react": ">=17"}}));
    s.registry.add("old@1.0.0", json!({"peerDependencies": {"react": "^17"}}));
    s.package(json!({"name": "proj", "version": "1.0.0", "workspaces": ["apps/*"], "dependencies": {"react": "17.0.0"}}));
    s.write("apps/web/package.json", r#"{"name": "web", "version": "1.0.0", "dependencies": {"react": "18.0.0", "ui": "1.0.0"}}"#);
    s.write("apps/web/index.js", "import 'react'; import 'ui'");
    s.run("install").ok();
    // Every range is satisfied, so this is no error, but `ui` and `web` do not share React.
    let v = s.run("check --json").ok().json();
    assert_eq!(
        v["mixed"],
        json!([{"package": "ui@1.0.0", "peer": "react", "uses": "react@17.0.0 in node_modules/react",
            "conflictsWith": [{"package": "web@1.0.0", "uses": "react@18.0.0 in apps/web/node_modules/react"}]}])
    );

    std::fs::remove_dir_all(s.path("apps")).unwrap();
    s.package(json!({"name": "proj", "version": "1.0.0", "dependencies": {"react": "18.0.0", "old": "1.0.0"}}));
    s.run("install --legacy-peer-deps").ok();
    let r = s.run("check --json");
    assert_eq!((r.code, r.json()["unmet"].clone()), (1, json!([{"from": "old@1.0.0", "name": "react", "spec": "^17", "peer": true, "found": "react@18.0.0"}])));
    // The lockfile alone is enough.
    std::fs::remove_dir_all(s.path("node_modules")).unwrap();
    let r = s.run("check --json");
    assert_eq!((r.code, r.json()["installed"].clone()), (1, json!(false)));
    std::fs::remove_file(s.path("package-lock.json")).unwrap();
    s.run("check").fails("Nothing to check");
}
