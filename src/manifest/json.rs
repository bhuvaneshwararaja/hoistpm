//! JSON output that is byte-for-byte what npm writes.

use crate::manifest::collate::locale_cmp;
use serde_json::{Map, Value};
use std::cmp::Ordering;

/// Indentation and newline style of an existing file, preserved on rewrite.
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub indent: String,
    pub newline: &'static str,
    pub trailing_newline: bool,
}

impl Default for Style {
    fn default() -> Self {
        Style { indent: "  ".into(), newline: "\n", trailing_newline: true }
    }
}

impl Style {
    pub fn detect(s: &str) -> Style {
        let newline = if s.contains("\r\n") { "\r\n" } else { "\n" };
        let indent = s
            .lines()
            .skip(1)
            .find(|l| !l.trim().is_empty())
            .map(|l| l[..l.len() - l.trim_start().len()].to_string())
            .filter(|i| !i.is_empty())
            .unwrap_or_else(|| "  ".into());
        Style { indent, newline, trailing_newline: s.ends_with('\n') }
    }
}

/// Equivalent of `JSON.stringify(v, null, indent)`.
pub fn to_string(v: &Value, style: &Style) -> String {
    let mut o = String::new();
    write(v, 0, style, &mut o);
    if style.trailing_newline {
        o.push_str(style.newline);
    }
    o
}

fn write(v: &Value, depth: usize, st: &Style, o: &mut String) {
    let nl = |o: &mut String, d: usize| {
        o.push_str(st.newline);
        (0..d).for_each(|_| o.push_str(&st.indent));
    };
    match v {
        Value::Object(m) if !m.is_empty() => {
            o.push('{');
            for (i, (k, v)) in m.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                nl(o, depth + 1);
                o.push_str(&Value::String(k.clone()).to_string());
                o.push_str(": ");
                write(v, depth + 1, st, o);
            }
            nl(o, depth);
            o.push('}');
        }
        Value::Array(a) if !a.is_empty() => {
            o.push('[');
            for (i, v) in a.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                nl(o, depth + 1);
                write(v, depth + 1, st, o);
            }
            nl(o, depth);
            o.push(']');
        }
        v => o.push_str(&v.to_string()),
    }
}

const PREFERRED: [&str; 8] =
    ["name", "version", "lockfileVersion", "resolved", "integrity", "requires", "packages", "dependencies"];

fn key_cmp(a: (&String, &Value), b: (&String, &Value)) -> Ordering {
    let pref = |k: &str| PREFERRED.iter().position(|p| *p == k).unwrap_or(usize::MAX);
    a.1.is_object()
        .cmp(&b.1.is_object())
        .then_with(|| pref(a.0).cmp(&pref(b.0)))
        .then_with(|| locale_cmp(a.0, b.0))
}

/// Recursively order keys the way npm orders lockfiles: scalars before
/// objects, preferred keys first, then alphabetically.
pub fn sort_nice(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut e: Vec<(String, Value)> = m.into_iter().map(|(k, v)| (k, sort_nice(v))).collect();
            e.sort_by(|a, b| key_cmp((&a.0, &a.1), (&b.0, &b.1)));
            Value::Object(e.into_iter().collect())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(sort_nice).collect()),
        v => v,
    }
}

/// Sort an object's keys alphabetically, as npm does for dependency maps.
pub fn sort_keys(m: &mut Map<String, Value>) {
    let mut e: Vec<_> = std::mem::take(m).into_iter().collect();
    e.sort_by(|a, b| locale_cmp(&a.0, &b.0));
    m.extend(e);
}

/// Parse JSON, tolerating a byte-order mark like npm does.
pub fn parse(s: &str) -> serde_json::Result<Value> {
    serde_json::from_str(s.trim_start_matches('\u{feff}'))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn style_and_order() {
        let s = "{\n\t\"b\": 1,\n\t\"a\": []\n}";
        let st = Style::detect(s);
        assert_eq!(to_string(&parse(s).unwrap(), &st), s);
        let v = sort_nice(serde_json::json!({"z":{"b":1},"dependencies":{},"license":"MIT","integrity":"x","version":"1"}));
        let k: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(k, ["version", "integrity", "license", "dependencies", "z"]);
    }
}
