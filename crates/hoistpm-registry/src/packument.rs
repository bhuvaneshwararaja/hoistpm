//! Packuments are large (thousands of versions) but only one or two versions
//! are ever used. Version bodies stay unparsed until they are picked, and
//! compressed in small blocks: a large project reads about 200 MB of them.

use bytes::Bytes;
use flate2::{read::DeflateDecoder, write::DeflateEncoder, Compression};
use indexmap::IndexMap;
use hoistpm_manifest::{CodeError, Manifest, Platform, SpecKind};
use hoistpm_semver::{Range, Version};
use serde::Deserialize;
use serde_json::{value::RawValue, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::ops::Range as Span;
use std::sync::{Arc, Mutex};

pub struct Packument {
    pub name: String,
    blocks: Vec<Vec<u8>>,
    pub dist_tags: HashMap<String, String>,
    /// Newest first.
    versions: Vec<(Version, String, Place)>,
    time: HashMap<String, String>,
    parsed: Mutex<HashMap<usize, Arc<Manifest>>>,
}

/// Where the body of a version is: a block, and a range once unpacked.
type Place = (usize, Span<usize>);
/// The block unpacked last, as neighbouring versions are often read in turn.
type Recent = Option<(usize, Vec<u8>)>;
const BLOCK: usize = 64 << 10;

fn squeeze(d: &[u8]) -> Vec<u8> {
    let mut e = DeflateEncoder::new(Vec::with_capacity(d.len() / 4), Compression::fast());
    e.write_all(d).expect("writing to memory");
    let mut v = e.finish().expect("writing to memory");
    v.shrink_to_fit();
    v
}

#[derive(Deserialize)]
struct Raw<'a> {
    #[serde(default, rename = "dist-tags")]
    dist_tags: Value,
    #[serde(borrow, default)]
    versions: Option<IndexMap<String, &'a RawValue>>,
    #[serde(default)]
    time: Value,
}

#[derive(Default)]
pub struct PickOptions<'a> {
    pub platform: Option<&'a Platform>,
    pub default_tag: Option<&'a str>,
    /// Ignore versions published after this ISO-8601 instant.
    pub before: Option<&'a str>,
    /// Steer away from these versions when there is a choice.
    pub avoid: Vec<&'a Range>,
}

impl Packument {
    pub fn parse(name: &str, body: Bytes) -> Result<Packument, CodeError> {
        let bad = |e: &dyn std::fmt::Display| CodeError::new("EBADMETADATA", format!("Invalid registry metadata for {name}: {e}"));
        let raw: Raw = serde_json::from_slice(&body).map_err(|e| bad(&e))?;
        let strs = |v: Value| match v {
            Value::Object(m) => m.into_iter().filter_map(|(k, v)| Some((k, v.as_str()?.to_string()))).collect(),
            _ => HashMap::new(),
        };
        let mut found: Vec<_> =
            raw.versions.unwrap_or_default().into_iter().filter_map(|(k, v)| Some((Version::parse_loose(&k)?, k, v.get()))).collect();
        found.sort_by(|a, b| b.0.cmp(&a.0));
        let (mut blocks, mut open) = (vec![], Vec::with_capacity(BLOCK.min(body.len())));
        let mut versions = Vec::with_capacity(found.len());
        for (v, k, text) in found {
            if !open.is_empty() && open.len() + text.len() > BLOCK {
                blocks.push(squeeze(&open));
                open.clear();
            }
            versions.push((v, k, (blocks.len(), open.len()..open.len() + text.len())));
            open.extend_from_slice(text.as_bytes());
        }
        blocks.push(squeeze(&open));
        Ok(Packument { name: name.into(), blocks, dist_tags: strs(raw.dist_tags), versions, time: strs(raw.time), parsed: Default::default() })
    }

    pub fn versions(&self) -> impl Iterator<Item = &Version> {
        self.versions.iter().map(|v| &v.0)
    }
    pub fn latest(&self) -> Option<&str> {
        self.dist_tags.get("latest").map(String::as_str)
    }
    fn index(&self, v: &str) -> Option<usize> {
        self.versions.iter().position(|x| x.1 == v).or_else(|| {
            let v = Version::parse_loose(v)?;
            self.versions.iter().position(|x| x.0 == v)
        })
    }
    pub fn get(&self, version: &str) -> Option<Arc<Manifest>> {
        self.index(version).map(|i| self.at(i, &mut None))
    }
    pub fn value(&self, version: &str) -> Option<Value> {
        self.index(version).map(|i| self.body(i, &mut None))
    }
    fn body(&self, i: usize, recent: &mut Recent) -> Value {
        let (block, span) = self.versions[i].2.clone();
        if recent.as_ref().is_none_or(|r| r.0 != block) {
            let mut out = Vec::with_capacity(BLOCK);
            DeflateDecoder::new(&self.blocks[block][..]).read_to_end(&mut out).expect("compressed by parse()");
            *recent = Some((block, out));
        }
        recent.as_ref().and_then(|r| serde_json::from_slice(&r.1[span]).ok()).unwrap_or(Value::Null)
    }
    fn at(&self, i: usize, recent: &mut Recent) -> Arc<Manifest> {
        if let Some(m) = self.parsed.lock().unwrap().get(&i) {
            return m.clone();
        }
        let mut m = Manifest::from_value(&self.body(i, recent));
        m.name.get_or_insert_with(|| self.name.clone());
        let m = Arc::new(m);
        self.parsed.lock().unwrap().insert(i, m.clone());
        m
    }

    /// npm-pick-manifest: which published version satisfies a specifier.
    pub fn pick(&self, want: &SpecKind, o: &PickOptions) -> Result<Arc<Manifest>, CodeError> {
        let in_time = |i: usize| match (o.before, self.time.get(&self.versions[i].1)) {
            (Some(b), Some(t)) => iso_key(t) <= iso_key(b),
            _ => true,
        };
        let avoid = |v: &Version| o.avoid.iter().any(|r| r.satisfies(v));
        let tag = o.default_tag.unwrap_or("latest");
        let recent = &mut None;
        let found = match want {
            SpecKind::Version(v) => self.versions.iter().position(|x| x.0 == *v).filter(|i| in_time(*i)),
            SpecKind::Tag(t) => match self.dist_tags.get(t).and_then(|v| self.index(v)) {
                Some(i) if in_time(i) => Some(i),
                // The tag moved after the cutoff: newest release up to it.
                Some(i) => (i..self.versions.len()).find(|j| in_time(*j) && !self.versions[*j].0.is_prerelease()),
                None => None,
            },
            SpecKind::Range(r) => {
                // Prefer the default tag whenever it satisfies the range.
                let any = r.is_any();
                let default = self.dist_tags.get(tag).and_then(|v| self.index(v)).filter(|i| {
                    let v = &self.versions[*i].0;
                    (any || r.satisfies(v)) && !avoid(v) && in_time(*i) && {
                        let m = self.at(*i, recent);
                        m.deprecated.is_none() && o.platform.is_none_or(|p| p.engine_ok(&m))
                    }
                });
                default.or_else(|| {
                    let mut best: Option<((bool, bool, bool, bool), usize)> = None;
                    // Newest first, so the first perfect score wins outright.
                    for (i, (v, ..)) in self.versions.iter().enumerate() {
                        if !r.satisfies(v) || !in_time(i) {
                            continue;
                        }
                        let m = self.at(i, recent);
                        let (live, engine) = (m.deprecated.is_none(), o.platform.is_none_or(|p| p.engine_ok(&m)));
                        let score = (!avoid(v), live && engine, engine, live);
                        if best.as_ref().is_none_or(|b| score > b.0) {
                            best = Some((score, i));
                        }
                        if score == (true, true, true, true) {
                            break;
                        }
                    }
                    best.map(|b| b.1)
                })
            }
            _ => None,
        };
        found.map(|i| self.at(i, recent)).ok_or_else(|| {
            let w = match want {
                SpecKind::Version(v) => v.to_string(),
                SpecKind::Tag(t) => t.clone(),
                _ => "the requested range".into(),
            };
            let when = o.before.map(|b| format!(" with a date before {b}")).unwrap_or_default();
            CodeError::new("ETARGET", format!("No matching version found for {}@{w}{when}.", self.name))
        })
    }
}

/// Comparable prefix of an ISO timestamp (registries always use UTC).
fn iso_key(s: &str) -> &str {
    s.get(..19).unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoistpm_manifest::Spec;
    fn pk() -> Packument {
        let b = serde_json::json!({
            "dist-tags": {"latest": "1.1.0", "next": "2.0.0-rc.1"},
            "time": {"1.0.0": "2020-01-01T00:00:00.000Z", "1.1.0": "2021-01-01T00:00:00.000Z", "1.2.0": "2022-01-01T00:00:00.000Z"},
            "versions": {
                "1.0.0": {"version": "1.0.0"}, "1.1.0": {"version": "1.1.0"},
                "1.2.0": {"version": "1.2.0", "engines": {"node": ">=99"}},
                "0.9.0": {"version": "0.9.0", "deprecated": "old"}, "0.8.0": {"version": "0.8.0"},
                "2.0.0-rc.1": {"version": "2.0.0-rc.1"}, "junk": {}
            }
        });
        Packument::parse("p", b.to_string().into()).unwrap()
    }
    fn pick(s: &str, o: &PickOptions) -> String {
        let s = Spec::resolve(Some("p"), s, std::path::Path::new("/")).unwrap();
        pk().pick(&s.kind, o).map(|m| m.version.clone().unwrap()).unwrap_or_else(|e| e.code.into())
    }
    #[test]
    fn heuristics() {
        let d = PickOptions::default();
        assert_eq!(pick("*", &d), "1.1.0"); // latest beats newer
        assert_eq!(pick("^1.2.0", &d), "1.2.0");
        assert_eq!(pick("0.x", &d), "0.8.0"); // avoids deprecated
        assert_eq!(pick("0.9.0", &d), "0.9.0");
        assert_eq!(pick("next", &d), "2.0.0-rc.1");
        assert_eq!(pick("^3", &d), "ETARGET");
        let mut p = Platform::current();
        p.node = Version::parse("20.0.0");
        assert_eq!(pick(">=1.0.0", &PickOptions { platform: Some(&p), ..Default::default() }), "1.1.0");
        assert_eq!(pick("^1", &PickOptions { before: Some("2020-06-01"), ..Default::default() }), "1.0.0");
        let r = Range::parse("1.1.0").unwrap();
        assert_eq!(pick("^1", &PickOptions { avoid: vec![&r], ..Default::default() }), "1.2.0");
    }
}
