use hoistpm_integration::Sandbox;
use serde_json::json;

fn basic() -> Sandbox {
    let s = Sandbox::new();
    s.registry
        .add_files("tool@1.2.0", json!({"dependencies": {"dep": "^1.0.0"}, "bin": "cli.js", "license": "MIT"}), &[("cli.js", "#!/usr/bin/env node\nconsole.log('tool', require('dep'), process.argv.slice(2).join())")])
        .add("dep@1.0.0", json!({}))
        .add("dep@1.1.0", json!({"license": "ISC"}))
        .add("@scope/pkg@2.0.0", json!({}));
    s
}

#[test]
fn add_update_and_remove() {
    let s = basic();
    s.run("install tool @scope/pkg@2").ok();
    assert_eq!(s.json("package.json")["dependencies"], json!({"@scope/pkg": "^2.0.0", "tool": "^1.2.0"}));
    assert_eq!((s.version("dep"), s.version("@scope/pkg")), ("1.1.0".into(), "2.0.0".into()));
    let l = s.json("package-lock.json");
    assert_eq!(l["lockfileVersion"], 3);
    assert_eq!(l["packages"]["node_modules/tool"]["license"], "MIT");
    assert_eq!(l["packages"][""]["dependencies"]["tool"], "^1.2.0");
    assert!(s.run("install").ok().out.contains("up to date"));

    s.registry.add("dep@1.2.0", json!({}));
    s.run("install --prefer-online").ok();
    assert_eq!(s.version("dep"), "1.1.0", "install keeps locked versions");
    s.run("update --prefer-online").ok();
    assert_eq!(s.version("dep"), "1.2.0");

    s.run("uninstall tool").ok();
    assert!(!s.exists("node_modules/tool") && !s.exists("node_modules/dep") && !s.exists("node_modules/.bin"));
    assert_eq!(s.json("package.json")["dependencies"], json!({"@scope/pkg": "^2.0.0"}));
}

#[test]
fn save_flags_and_ranges() {
    let s = basic();
    s.run("i -D dep@1.0.0").ok();
    assert_eq!(s.json("package.json")["devDependencies"]["dep"], "^1.0.0");
    s.run("i -E tool").ok();
    assert_eq!(s.json("package.json")["dependencies"]["tool"], "1.2.0");
    s.run("i --save-dev alias@npm:@scope/pkg").ok();
    assert_eq!(s.json("package.json")["devDependencies"]["alias"], "npm:@scope/pkg@^2.0.0");
    s.run("i --no-save @scope/pkg").ok();
    assert!(s.exists("node_modules/@scope/pkg") && s.json("package.json")["dependencies"].get("@scope/pkg").is_none());
}

#[test]
fn ci_is_strict_and_clean() {
    let s = basic();
    s.run("ci").fails("EUSAGE");
    s.run("install tool").ok();
    s.write("node_modules/tool/junk", "x");
    s.write("node_modules/stray/index.js", "");
    let lock = s.read("package-lock.json");
    s.run("ci").ok();
    assert!(!s.exists("node_modules/tool/junk") && !s.exists("node_modules/stray"));
    assert_eq!(s.read("package-lock.json"), lock);
    s.package(json!({"name": "proj", "version": "1.0.0", "dependencies": {"tool": "^2"}}));
    s.run("ci").fails("in sync");
}

#[test]
fn repairs_a_damaged_tree() {
    let s = basic();
    s.run("install tool").ok();
    std::fs::remove_dir_all(s.path("node_modules/dep")).unwrap();
    s.write("node_modules/stray/index.js", "");
    s.run("install").ok();
    assert!(s.exists("node_modules/dep/index.js") && !s.exists("node_modules/stray"));
}

#[test]
fn omitting_dev_dependencies() {
    let s = basic();
    s.package(json!({"name": "proj", "dependencies": {"dep": "1.0.0"}, "devDependencies": {"tool": "1"}}));
    s.run("install --omit=dev").ok();
    assert!(!s.exists("node_modules/tool") && s.version("dep") == "1.0.0");
    assert_eq!(s.json("package-lock.json")["packages"]["node_modules/tool"]["dev"], true);
    s.run("install").ok();
    assert!(s.exists("node_modules/tool"));
    let mut c = s.command("ci");
    s.finish(c.env("NODE_ENV", "production").output().unwrap()).ok();
    assert!(!s.exists("node_modules/tool"));
}

#[test]
fn offline_and_caching() {
    let s = basic();
    s.run("install tool --offline").fails("ENOTCACHED");
    s.run("install tool").ok();
    s.registry.take_log();
    std::fs::remove_dir_all(s.path("node_modules")).unwrap();
    s.run("ci --offline").ok();
    assert_eq!(s.version("dep"), "1.1.0");
    // A complete lockfile and warm store need no request at all.
    s.run("install --no-audit").ok();
    assert_eq!(s.registry.take_log(), Vec::<String>::new());
    std::fs::remove_file(s.path("package-lock.json")).unwrap();
    std::fs::remove_dir_all(s.path("node_modules")).unwrap();
    s.run("install --offline").ok();
}

#[test]
fn transient_errors_are_retried() {
    let s = basic();
    s.registry.fail_next(2);
    s.run("install dep").ok();
    s.run("install nothing-here").fails("E404");
    s.run("install dep@9").fails("ETARGET");
}

#[test]
fn platform_specific_packages() {
    let s = Sandbox::new();
    let other = if cfg!(windows) { "linux" } else { "win32" };
    s.registry
        .add("native-a@1.0.0", json!({"os": [other]}))
        .add("native-b@1.0.0", json!({"os": [format!("!{other}")]}))
        .add("lib@1.0.0", json!({"optionalDependencies": {"native-a": "1", "native-b": "1", "gone": "1"}}));
    s.run("install lib").ok();
    assert!(!s.exists("node_modules/native-a") && s.exists("node_modules/native-b"));
    assert_eq!(s.json("package-lock.json")["packages"]["node_modules/native-a"]["optional"], true);
    s.run("install native-a").fails("EBADPLATFORM");
}

#[test]
fn local_packages() {
    let s = basic();
    s.write("lib/package.json", r#"{"name":"lib","version":"0.1.0","dependencies":{"dep":"1"}}"#);
    s.run("install ./lib").ok();
    assert_eq!(s.json("package.json")["dependencies"]["lib"], "file:lib");
    assert!(s.path("node_modules/lib").is_symlink() || cfg!(windows));
    assert!(s.exists("node_modules/dep"));
    s.run_in("lib", "pack").ok();
    s.run("uninstall lib").ok();
    s.run("install ./lib/lib-0.1.0.tgz").ok();
    assert_eq!(s.json("package.json")["dependencies"]["lib"], "file:lib/lib-0.1.0.tgz");
    assert!(!s.path("node_modules/lib").is_symlink() && s.version("lib") == "0.1.0");
    assert_eq!(s.json("package-lock.json")["packages"]["node_modules/lib"]["resolved"], "file:lib/lib-0.1.0.tgz");
}

#[test]
fn git_dependencies() {
    let s = basic();
    s.write("../repo/package.json", r#"{"name":"from-git","version":"3.0.0","files":["index.js"]}"#);
    s.write("../repo/index.js", "");
    s.write("../repo/secret.txt", "not packed");
    let git = |a: &str| {
        let mut c = std::process::Command::new("git");
        c.args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"]).args(a.split(' ')).current_dir(s.path("../repo"));
        let o = c.output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().to_string()
    };
    git("init -q");
    git("add .");
    git("commit -qm one");
    git("tag v3.0.0");
    let sha = git("rev-parse HEAD");
    // file:///private/tmp/... or file:///C:/Users/...
    let repo = s.path("../repo").canonicalize().unwrap().display().to_string().replace(r"\\?\", "").replace('\\', "/");
    s.run(&format!("install git+file:///{}#semver:^3", repo.trim_start_matches('/'))).ok();
    assert!(s.version("from-git") == "3.0.0" && !s.exists("node_modules/from-git/secret.txt"));
    let r = s.json("package-lock.json")["packages"]["node_modules/from-git"]["resolved"].as_str().unwrap().to_string();
    assert!(r.starts_with("git+file://") && r.ends_with(&sha), "{r}");
    s.run("ci --offline").ok();
}

#[test]
fn global_packages() {
    let s = basic();
    s.run("install -g tool").ok();
    let bin = s.path(if cfg!(windows) { "../prefix/tool.cmd" } else { "../prefix/bin/tool" });
    let o = std::process::Command::new(&bin).arg("x").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "tool dep@1.1.0 x");
    assert!(!s.exists("node_modules") && s.json("package.json").get("dependencies").is_none());
    s.run("install -g @scope/pkg").ok();
    assert!(bin.exists(), "other global packages stay");
    s.run("uninstall -g tool").ok();
    assert!(bin.symlink_metadata().is_err());
}

#[test]
fn dry_run_and_lock_only() {
    let s = basic();
    s.run("install tool --dry-run").ok();
    assert!(!s.exists("package-lock.json") && !s.exists("node_modules"));
    s.run("install tool --package-lock-only").ok();
    assert!(s.exists("package-lock.json") && !s.exists("node_modules"));
}

#[test]
fn peer_conflicts() {
    let s = Sandbox::new();
    s.registry.add("plugin@1.0.0", json!({"peerDependencies": {"host": "^1"}})).add("host@1.0.0", json!({})).add("host@2.0.0", json!({}));
    s.package(json!({"name": "proj", "dependencies": {"host": "^2"}}));
    let e = s.run("install plugin").fails("ERESOLVE").err;
    assert!(e.contains("plugin@1.0.0") && e.contains("host@"), "{e}");
    s.run("install plugin --legacy-peer-deps").ok();
    assert_eq!(s.version("host"), "2.0.0");
}

#[test]
fn workspaces() {
    let s = basic();
    s.package(json!({"name": "root", "private": true, "workspaces": ["packages/*"]}));
    s.write("packages/a/package.json", r#"{"name":"a","version":"1.0.0","dependencies":{"b":"^1.0.0"},"scripts":{"hi":"echo hi-a"}}"#);
    s.write("packages/b/package.json", r#"{"name":"b","version":"1.0.0","scripts":{"hi":"echo hi-b"}}"#);
    s.run("install").ok();
    assert_eq!(s.path("node_modules/a").canonicalize().unwrap(), s.path("packages/a").canonicalize().unwrap());
    s.run("install dep@1.0.0 -w b").ok();
    assert_eq!(s.json("packages/b/package.json")["dependencies"]["dep"], "^1.0.0");
    s.run_in("packages/a", "install tool").ok();
    assert_eq!(s.json("packages/a/package.json")["dependencies"]["tool"], "^1.2.0");
    assert!(s.exists("node_modules/tool") && !s.exists("packages/a/package-lock.json"));
    let o = s.run("run hi --workspaces").ok().out;
    assert!(o.find("hi-a").unwrap() < o.find("hi-b").unwrap());
    assert!(!s.run_in("packages/b", "run hi").ok().out.contains("hi-a"));
    s.run("ci").ok();
    let w = s.run("workspaces --json").ok().json();
    assert_eq!(w[0]["workspaceDependencies"], json!(["b"]));
}

#[test]
fn concurrent_installs() {
    let s = basic();
    let kids: Vec<_> = ["tool", "dep", "@scope/pkg"].iter().map(|p| s.command(&format!("install {p}")).stdout(std::process::Stdio::null()).spawn().unwrap()).collect();
    for mut k in kids {
        assert!(k.wait().unwrap().success());
    }
    assert_eq!(s.json("package.json")["dependencies"].as_object().unwrap().len(), 3);
    s.run("ls").ok();
}
