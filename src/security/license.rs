//! SPDX license expression evaluation.

/// Whether `expr` can be satisfied: a denied license never helps, and with a
/// non-empty allow list only listed ones do. `OR` offers a choice, `AND`
/// requires all parts.
pub fn license_ok(expr: Option<&str>, allow: &[String], deny: &[String]) -> bool {
    let one = |id: &str| {
        let has = |l: &[String]| l.iter().any(|x| x.eq_ignore_ascii_case(id) || x.eq_ignore_ascii_case(id.trim_end_matches('+')));
        !has(deny) && (allow.is_empty() || has(allow))
    };
    let Some(expr) = expr.filter(|e| !e.trim().is_empty()) else { return allow.is_empty() };
    let spaced = expr.replace('(', " ( ").replace(')', " ) ");
    let t: Vec<&str> = spaced.split_whitespace().collect();
    let mut i = 0;
    match or(&t, &mut i, &one) {
        Some(r) if i == t.len() => r,
        // Not SPDX ("SEE LICENSE IN ..."): treat the whole text as one id.
        _ => one(expr.trim()),
    }
}

fn or(t: &[&str], i: &mut usize, one: &dyn Fn(&str) -> bool) -> Option<bool> {
    let mut r = and(t, i, one)?;
    while t.get(*i).is_some_and(|x| x.eq_ignore_ascii_case("or")) {
        *i += 1;
        r |= and(t, i, one)?;
    }
    Some(r)
}
fn and(t: &[&str], i: &mut usize, one: &dyn Fn(&str) -> bool) -> Option<bool> {
    let mut r = atom(t, i, one)?;
    while t.get(*i).is_some_and(|x| x.eq_ignore_ascii_case("and")) {
        *i += 1;
        r &= atom(t, i, one)?;
    }
    Some(r)
}
fn atom(t: &[&str], i: &mut usize, one: &dyn Fn(&str) -> bool) -> Option<bool> {
    let x = *t.get(*i)?;
    *i += 1;
    if x == "(" {
        let r = or(t, i, one)?;
        (*t.get(*i)? == ")").then(|| *i += 1)?;
        return Some(r);
    }
    if x == ")" || x.eq_ignore_ascii_case("or") || x.eq_ignore_ascii_case("and") {
        return None;
    }
    if t.get(*i).is_some_and(|w| w.eq_ignore_ascii_case("with")) {
        *i += 2;
    }
    Some(one(x))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expressions() {
        let l = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (allow, deny) = (l(&["MIT", "Apache-2.0", "ISC"]), l(&["GPL-3.0"]));
        for (e, ok) in [
            ("MIT", true),
            ("(MIT OR GPL-3.0)", true),
            ("MIT AND GPL-3.0", false),
            ("(MIT AND (ISC OR BSD-3-Clause))", true),
            ("Apache-2.0 WITH LLVM-exception", true),
            ("SEE LICENSE IN LICENSE.md", false),
            ("UNLICENSED", false),
        ] {
            assert_eq!(license_ok(Some(e), &allow, &[]), ok, "{e}");
        }
        assert!(!license_ok(Some("GPL-3.0"), &[], &deny));
        assert!(license_ok(Some("WTFPL"), &[], &deny));
        assert!(!license_ok(None, &allow, &[]) && license_ok(None, &[], &deny));
    }
}
