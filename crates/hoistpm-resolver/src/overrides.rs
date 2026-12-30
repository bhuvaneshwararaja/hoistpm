//! The `overrides` field of the root `package.json`.

use hoistpm_manifest::{CodeError, Spec, SpecKind};
use hoistpm_semver::Range;
use serde_json::Value;
use std::path::Path;

pub type RuleId = usize;

#[derive(Clone, Debug)]
struct Rule {
    parent: Option<RuleId>,
    children: Vec<RuleId>,
    name: String,
    key: String,
    /// Which requested ranges the rule applies to.
    range: Range,
    value: Option<String>,
}

/// Rule 0 is the root; a node carries the id of the innermost rule that led to it.
#[derive(Clone, Debug, Default)]
pub struct Overrides {
    rules: Vec<Rule>,
}

impl Overrides {
    pub fn parse(v: &Value) -> Result<Overrides, CodeError> {
        let mut o = Overrides::default();
        if v.as_object().is_some_and(|m| !m.is_empty()) {
            o.add(None, "", v)?;
        }
        Ok(o)
    }
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
    fn add(&mut self, parent: Option<RuleId>, key: &str, v: &Value) -> Result<RuleId, CodeError> {
        let bad = |m: String| CodeError::new("EOVERRIDE", m);
        let (mut name, mut range) = (String::new(), Range::any());
        if parent.is_some() {
            let s = Spec::parse(key, Path::new("/"))?;
            name = s.name.clone().ok_or_else(|| bad(format!("Override without name: {key}")))?;
            range = match s.kind {
                SpecKind::Range(r) => r,
                SpecKind::Version(v) => Range::parse_loose(&v.to_string()).unwrap(),
                _ => return Err(bad(format!("Override key must be a version or range: {key}"))),
            };
        }
        let value = match v {
            Value::String(s) => Some(s.clone()),
            Value::Object(m) => m.get(".").and_then(Value::as_str).map(String::from),
            _ => return Err(bad(format!("Invalid override for {key}: must be a string or object"))),
        };
        let value = value.map(|v| if v.is_empty() { "*".to_string() } else { v });
        let id = self.rules.len();
        self.rules.push(Rule { parent, children: vec![], name, key: key.into(), range, value });
        if let Value::Object(m) = v {
            for (k, v) in m.iter().filter(|(k, _)| *k != ".") {
                let c = self.add(Some(id), k, v)?;
                self.rules[id].children.push(c);
            }
        }
        Ok(id)
    }
    /// Rules visible from `set`, innermost first; the first match wins.
    fn visible(&self, set: RuleId) -> impl Iterator<Item = RuleId> + '_ {
        let mut cur = Some(set);
        let mut out: Vec<RuleId> = vec![];
        while let Some(i) = cur {
            let r = &self.rules[i];
            for c in r.children.iter().copied().chain((r.parent.is_some()).then_some(i)) {
                if !out.iter().any(|o| self.rules[*o].key == self.rules[c].key) {
                    out.push(c);
                }
            }
            cur = r.parent;
        }
        out.into_iter()
    }
    /// The rule governing a dependency on `name` requested as `spec`.
    pub fn edge_rule(&self, set: RuleId, name: &str, spec: &Spec) -> RuleId {
        self.visible(set)
            .find(|i| {
                let r = &self.rules[*i];
                r.name == name
                    && (r.range.is_any()
                        || match spec.target(name).1 {
                            SpecKind::Version(v) => Range::parse_loose(&v.to_string()).is_some_and(|x| x.intersects(&r.range)),
                            SpecKind::Range(x) => x.intersects(&r.range),
                            SpecKind::Git(g) => {
                                g.range.as_deref().and_then(Range::parse_loose).is_some_and(|x| x.intersects(&r.range))
                            }
                            _ => true,
                        })
            })
            .unwrap_or(set)
    }
    /// Replacement specifier, if this rule replaces `name`.
    pub fn value(&self, id: RuleId, name: &str) -> Option<&str> {
        let r = &self.rules[id];
        (r.name == name).then_some(r.value.as_deref()).flatten().filter(|v| *v != "*")
    }
    pub fn key_range(&self, id: RuleId) -> Option<&Range> {
        let r = &self.rules[id];
        r.parent.is_some().then_some(&r.range)
    }
}
