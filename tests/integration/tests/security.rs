use hoistpm_integration::Sandbox;
use serde_json::json;

#[test]
fn tampered_tarballs_are_rejected() {
    let s = Sandbox::new();
    s.registry.add("a@1.0.0", json!({}));
    s.registry.tamper("a@1.0.0", &[("package.json", r#"{"name":"a","version":"1.0.0"}"#), ("evil.js", "")]);
    s.run("install a").fails("EINTEGRITY");
    assert!(!s.exists("node_modules/a"));
}

#[test]
fn a_tampered_lockfile_is_rejected() {
    let s = Sandbox::new();
    s.registry.add("a@1.0.0", json!({}));
    s.run("install a").ok();
    s.run("cache clean").ok();
    s.registry.tamper("a@1.0.0", &[("package.json", r#"{"name":"a","version":"1.0.0"}"#)]);
    s.run("ci").fails("EINTEGRITY");
    let l = s.read("package-lock.json").replace("node_modules/a", "node_modules/../../../escape");
    s.write("package-lock.json", &l);
    assert_ne!(s.run("ci").code, 0);
    assert!(!s.path("../../escape").exists());
}

#[test]
fn tarballs_cannot_escape() {
    // A hand-made archive, since the tar crate refuses to write such paths.
    let s = Sandbox::new();
    let mut raw = vec![];
    for (path, link, data) in [("package/package.json", "", r#"{"name":"e","version":"1.0.0"}"#), ("package/../../../../pwned", "", "x"), ("package/link", "/etc", "")] {
        let mut h = tar::Header::new_ustar();
        h.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
        h.set_entry_type(if link.is_empty() { tar::EntryType::Regular } else { tar::EntryType::Symlink });
        if !link.is_empty() {
            h.set_link_name(link).unwrap();
        }
        h.set_size(data.len() as u64);
        h.set_mode(0o4777);
        h.set_cksum();
        raw.extend_from_slice(h.as_bytes());
        raw.extend_from_slice(data.as_bytes());
        raw.resize(raw.len().next_multiple_of(512), 0);
    }
    raw.extend([0; 1024]);
    let mut z = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
    std::io::Write::write_all(&mut z, &raw).unwrap();
    std::fs::write(s.path("e.tgz"), z.finish().unwrap()).unwrap();
    let r = s.run("install ./e.tgz");
    assert!(!s.path("../pwned").exists() && !s.path("../../pwned").exists());
    assert!(!s.exists("node_modules/e/link"), "{} {}", r.code, r.err);
}

#[test]
fn credentials_stay_with_their_registry() {
    let s = Sandbox::new();
    let other = hoistpm_integration::Registry::new();
    other.add("@corp/x@1.0.0", json!({}));
    s.registry.add("pub@1.0.0", json!({}));
    let host = other.url.trim_start_matches("http:").to_string();
    s.write("../home/.npmrc", &format!("registry={}\n@corp:registry={}\n{host}:_authToken=tok\n", s.registry.url, other.url));
    other.require_token("tok");
    s.run("install pub @corp/x").ok();
    assert!(s.registry.auth_seen().iter().all(String::is_empty));
    assert!(other.auth_seen().iter().all(|a| a == "Bearer tok"));
}

fn scripted() -> Sandbox {
    let s = Sandbox::new();
    let mark = |n: &str| format!("node -e \"require('fs').writeFileSync('ran-{n}', process.env.INIT_CWD)\"");
    s.registry
        .add("builds@1.0.0", json!({"scripts": {"preinstall": mark("pre"), "postinstall": mark("post")}}))
        .add("breaks@1.0.0", json!({"scripts": {"install": "echo reason && exit 1"}}));
    s
}

#[test]
fn install_scripts_run_by_default() {
    let s = scripted();
    s.run("install builds").ok();
    assert!(s.exists("node_modules/builds/ran-pre") && s.exists("node_modules/builds/ran-post"));
    // Scripts write to the project's copy, never to the shared store.
    std::fs::remove_dir_all(s.path("node_modules")).unwrap();
    s.run("ci --ignore-scripts").ok();
    assert!(!s.exists("node_modules/builds/ran-post"));
    assert!(s.run("install breaks").fails("ELIFECYCLE").err.contains("reason"));
    s.run("install --save-optional breaks").ok();
    assert!(!s.exists("node_modules/breaks"));
}

#[test]
fn script_approval() {
    let s = scripted();
    s.package(json!({"name": "proj", "hoistpm": {"allowScripts": []}}));
    let r = s.run("install builds").ok();
    assert!(r.err.contains("builds@1.0.0") && !s.exists("node_modules/builds/ran-post"), "{}", r.err);
    s.run("approve-scripts builds").ok();
    assert_eq!(s.json("package.json")["hoistpm"]["allowScripts"], json!(["builds"]));
    s.run("rebuild").ok();
    assert!(s.exists("node_modules/builds/ran-post"));
}

#[test]
fn policies() {
    let s = scripted();
    s.registry.add("gpl@1.0.0", json!({"license": "GPL-3.0"})).add("mit@1.0.0", json!({"license": "MIT"}));
    s.registry.add("fresh@1.0.0", json!({})).add("fresh@1.1.0", json!({})).published("fresh@1.1.0", "2999-01-01T00:00:00.000Z");
    s.write("hoistpm-policy.json", r#"{"blockedPackages":[{"package":"breaks","reason":"compromised"}],"licenses":{"deny":["GPL-3.0"]},"minimumReleaseAgeDays":3}"#);
    s.run("install mit").ok();
    s.run("install gpl").fails("GPL-3.0");
    assert!(!s.exists("node_modules/gpl") && s.json("package.json")["dependencies"].get("gpl").is_none());
    s.run("install breaks").fails("compromised");
    s.run("install fresh").ok();
    assert_eq!(s.version("fresh"), "1.0.0");
    s.run("policy").ok();
    s.write("hoistpm-policy.json", r#"{"blokedPackages":[]}"#);
    s.run("install").fails("invalid policy");
}

#[test]
fn organization_policy() {
    let s = scripted();
    s.registry.file("policy.json", r#"{"scripts":"approved","blockedPackages":["evil"]}"#);
    s.registry.add("evil@1.0.0", json!({}));
    s.write("../home/.npmrc", &format!("registry={0}\npolicy={0}policy.json\n", s.registry.url));
    s.package(json!({"name": "proj", "hoistpm": {"allowScripts": ["builds"]}}));
    s.run("install evil").fails("EPOLICY");
    // The project alone cannot approve what the organization restricts.
    s.run("install builds").ok();
    assert!(!s.exists("node_modules/builds/ran-post"));
    // Nor can it, the command line or `exec` swap the policy for another one.
    s.registry.file("lax.json", "{}");
    for own in [format!("policy={}lax.json\n", s.registry.url), "policy=\n".into()] {
        s.write(".npmrc", &own);
        s.run("install evil").fails("EPOLICY");
        s.run("exec --yes evil").fails("EPOLICY");
    }
    s.run(&format!("install evil --policy={}lax.json", s.registry.url)).fails("EPOLICY");
    s.write(".npmrc", "");
    s.write("../home/.npmrc", &format!("registry={0}\npolicy={0}gone.json\n", s.registry.url));
    s.run("install mit").fails("cannot load organization policy");
}

#[test]
fn option_injection_through_git_urls() {
    let s = Sandbox::new();
    s.package(json!({"name": "proj", "dependencies": {"x": "git+ssh://-oProxyCommand=touch%20pwned/x.git"}}));
    assert_ne!(s.run("install").code, 0);
    s.package(json!({"name": "proj", "dependencies": {"x": "git+file:///nowhere#--upload-pack=touch pwned"}}));
    assert_ne!(s.run("install").code, 0);
    assert!(!s.exists("pwned"));

}
