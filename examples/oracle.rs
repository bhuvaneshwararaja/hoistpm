//! Reads `op\ta\tb` lines and prints results, for differential testing.
#[allow(dead_code)]
#[path = "../src/semver.rs"]
mod semver;
use semver::*;
use std::io::{BufRead, Write};
fn main() {
    let out = std::io::stdout();
    let mut out = std::io::BufWriter::new(out.lock());
    for l in std::io::stdin().lock().lines() {
        let l = l.unwrap();
        let p: Vec<&str> = l.split('\t').collect();
        let r = match p[0] {
            "sat" => satisfies(p[1], p[2]).to_string(),
            "satpre" => match (Version::parse_loose(p[1]), Range::parse_with(p[2], false, true)) {
                (Some(v), Some(r)) => r.satisfies(&v).to_string(),
                _ => "false".into(),
            },
            "valid" => Range::parse_loose(p[1]).is_some().to_string(),
            "int" => match (Range::parse_loose(p[1]), Range::parse_loose(p[2])) {
                (Some(a), Some(b)) => a.intersects(&b).to_string(),
                _ => "err".into(),
            },
            "cmp" => match (Version::parse_loose(p[1]), Version::parse_loose(p[2])) {
                (Some(a), Some(b)) => (a.cmp(&b) as i8).to_string(),
                _ => "err".into(),
            },
            _ => "?".into(),
        };
        writeln!(out, "{r}").unwrap();
    }
}
