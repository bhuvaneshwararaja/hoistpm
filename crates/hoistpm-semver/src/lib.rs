//! Semantic versioning with the exact semantics of npm's `semver` module.
//!
//! This is written from scratch rather than on top of an existing crate because
//! dependency resolution must agree with npm on every corner case (loose
//! parsing, prerelease gating, `x`-ranges with operators, ...). The behaviour is
//! differentially tested against npm's own module by `scripts/semver-diff.sh`.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;

/// JavaScript's `Number.MAX_SAFE_INTEGER`, the largest component npm accepts.
const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ident {
    Num(u64),
    Str(Box<str>),
}

impl Ord for Ident {
    fn cmp(&self, o: &Self) -> Ordering {
        match (self, o) {
            (Ident::Num(a), Ident::Num(b)) => a.cmp(b),
            (Ident::Num(_), Ident::Str(_)) => Ordering::Less,
            (Ident::Str(_), Ident::Num(_)) => Ordering::Greater,
            (Ident::Str(a), Ident::Str(b)) => a.cmp(b),
        }
    }
}
impl PartialOrd for Ident {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<Ident>,
    pub build: Option<Box<str>>,
}

impl fmt::Display for Version {
    /// Like npm's `version` property, build metadata is not included.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        for (i, p) in self.pre.iter().enumerate() {
            f.write_str(if i == 0 { "-" } else { "." })?;
            match p {
                Ident::Num(n) => write!(f, "{n}")?,
                Ident::Str(s) => f.write_str(s)?,
            }
        }
        Ok(())
    }
}

impl Ord for Version {
    /// Precedence ordering; build metadata is ignored.
    fn cmp(&self, o: &Self) -> Ordering {
        self.tuple().cmp(&o.tuple()).then_with(|| match (self.pre.is_empty(), o.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => self.pre.cmp(&o.pre),
        })
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// A possibly incomplete version such as `1.x` or `2`.
struct Partial {
    major: Option<u64>,
    minor: Option<u64>,
    patch: Option<u64>,
    pre: Vec<Ident>,
    /// Whether strict mode accepts the prefix once an operator is prepended.
    strict_prefix: bool,
    /// A number after an `x`, as in `1.x.2`. Only `^`, `~` and `a - b` accept it.
    after_x: bool,
    /// Written with a `v` or `=`, which stops npm from erasing `>=v0.0.0`.
    prefixed: bool,
}

struct Scan<'a> {
    s: &'a [u8],
    i: usize,
    loose: bool,
}

impl<'a> Scan<'a> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn num(&mut self) -> Option<u64> {
        let st = self.i;
        let mut n: u64 = 0;
        while let Some(c @ b'0'..=b'9') = self.peek() {
            n = n.checked_mul(10)?.checked_add((c - b'0') as u64)?;
            self.i += 1;
        }
        let len = self.i - st;
        if len == 0 || n > MAX_SAFE || (!self.loose && len > 1 && self.s[st] == b'0') {
            return None;
        }
        Some(n)
    }
    fn xnum(&mut self) -> Option<Option<u64>> {
        match self.peek()? {
            b'x' | b'X' | b'*' => {
                self.i += 1;
                Some(None)
            }
            _ => self.num().map(Some),
        }
    }
    fn dotted(&mut self) -> Option<&'a str> {
        let st = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'.')) {
            self.i += 1;
        }
        let t = std::str::from_utf8(&self.s[st..self.i]).ok()?;
        (!t.is_empty() && t.split('.').all(|p| !p.is_empty())).then_some(t)
    }
    /// `-pre.release` and `+build`, then end of input.
    fn tail(&mut self) -> Option<(Vec<Ident>, Option<Box<str>>)> {
        let mut pre = vec![];
        match self.peek() {
            Some(b'-') => {
                self.i += 1;
                pre = self.idents()?;
            }
            Some(b'+') | None => {}
            Some(_) if self.loose => pre = self.idents()?,
            Some(_) => return None,
        }
        let mut build = None;
        if self.eat(b'+') {
            build = Some(self.dotted()?.into());
        }
        (self.i == self.s.len()).then_some((pre, build))
    }
    fn idents(&mut self) -> Option<Vec<Ident>> {
        let loose = self.loose;
        self.dotted()?
            .split('.')
            .map(|p| {
                if p.bytes().all(|b| b.is_ascii_digit()) {
                    if !loose && p.len() > 1 && p.starts_with('0') {
                        return None;
                    }
                    Some(match p.parse::<u64>() {
                        Ok(n) if n < MAX_SAFE => Ident::Num(n),
                        _ => Ident::Str(p.into()),
                    })
                } else {
                    Some(Ident::Str(p.into()))
                }
            })
            .collect()
    }
    fn lead(&mut self) {
        while matches!(self.peek(), Some(b'v' | b'=' | b' ' | b'\t')) {
            self.i += 1;
        }
    }
}

impl Version {
    pub fn new(major: u64, minor: u64, patch: u64) -> Self {
        Version { major, minor, patch, pre: vec![], build: None }
    }
    pub fn parse(s: &str) -> Option<Version> {
        Self::parse_with(s, false)
    }
    /// Loose parsing, which is what npm uses for everything from the registry.
    pub fn parse_loose(s: &str) -> Option<Version> {
        Self::parse_with(s, true)
    }
    fn parse_with(s: &str, loose: bool) -> Option<Version> {
        let s = s.trim();
        if s.len() > 256 {
            return None;
        }
        let mut c = Scan { s: s.as_bytes(), i: 0, loose };
        if loose {
            c.lead();
        } else {
            c.eat(b'v');
        }
        let major = c.num()?;
        if !c.eat(b'.') {
            return None;
        }
        let minor = c.num()?;
        if !c.eat(b'.') {
            return None;
        }
        let patch = c.num()?;
        let (pre, build) = c.tail()?;
        Some(Version { major, minor, patch, pre, build })
    }
    pub fn tuple(&self) -> (u64, u64, u64) {
        (self.major, self.minor, self.patch)
    }
    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
    fn with_pre0(major: u64, minor: u64, patch: u64) -> Self {
        Version { major, minor, patch, pre: vec![Ident::Num(0)], build: None }
    }

    /// `npm version <release>` increments.
    pub fn inc(&self, release: &str, preid: Option<&str>) -> Option<Version> {
        let mut v = self.clone();
        v.build = None;
        let start = |v: &mut Version| {
            v.pre = match preid {
                Some(p) => vec![Ident::Str(p.into()), Ident::Num(0)],
                None => vec![Ident::Num(0)],
            }
        };
        match release {
            "major" => {
                if v.minor != 0 || v.patch != 0 || v.pre.is_empty() {
                    v.major += 1;
                }
                (v.minor, v.patch) = (0, 0);
                v.pre.clear();
            }
            "minor" => {
                if v.patch != 0 || v.pre.is_empty() {
                    v.minor += 1;
                }
                v.patch = 0;
                v.pre.clear();
            }
            "patch" => {
                if v.pre.is_empty() {
                    v.patch += 1;
                }
                v.pre.clear();
            }
            "premajor" => {
                v = Version::new(v.major + 1, 0, 0);
                start(&mut v);
            }
            "preminor" => {
                v = Version::new(v.major, v.minor + 1, 0);
                start(&mut v);
            }
            "prepatch" => {
                v = Version::new(v.major, v.minor, v.patch + 1);
                start(&mut v);
            }
            "prerelease" => {
                if v.pre.is_empty() {
                    v.patch += 1;
                    start(&mut v);
                } else {
                    // `beta` continues beta.1, but not beta.x.1.
                    let same_id = preid.is_none_or(|p| {
                        let id: Vec<Ident> = p.split('.').map(|i| i.parse().map_or_else(|_| Ident::Str(i.into()), Ident::Num)).collect();
                        v.pre.starts_with(&id) && matches!(v.pre.get(id.len()), Some(Ident::Num(_)))
                    });
                    if !same_id {
                        start(&mut v);
                    } else if let Some(n) = v.pre.iter_mut().rev().find_map(|i| match i {
                        Ident::Num(n) => Some(n),
                        _ => None,
                    }) {
                        *n += 1;
                    } else {
                        v.pre.push(Ident::Num(0));
                    }
                }
            }
            _ => return None,
        }
        Some(v)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Comparator {
    pub op: Op,
    pub v: Version,
}

impl Comparator {
    fn test(&self, v: &Version) -> bool {
        let c = v.cmp(&self.v);
        match self.op {
            Op::Lt => c.is_lt(),
            Op::Le => c.is_le(),
            Op::Gt => c.is_gt(),
            Op::Ge => c.is_ge(),
            Op::Eq => c.is_eq(),
        }
    }
    fn intersects(&self, o: &Comparator) -> bool {
        use Op::*;
        if self.op == Eq {
            return Range::single(o.clone()).satisfies(&self.v);
        }
        if o.op == Eq {
            return Range::single(self.clone()).satisfies(&o.v);
        }
        let null = |c: &Comparator| c.op == Lt && c.v.tuple() == (0, 0, 0);
        if null(self) || null(o) {
            return false;
        }
        let up = |op| matches!(op, Gt | Ge);
        if up(self.op) == up(o.op) {
            return true;
        }
        match self.v.cmp(&o.v) {
            Ordering::Equal => matches!(self.op, Le | Ge) && matches!(o.op, Le | Ge),
            Ordering::Less => up(self.op),
            Ordering::Greater => up(o.op),
        }
    }
}

/// A union (`||`) of comparator sets. An empty comparator set matches any
/// release version.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Range {
    sets: Vec<Vec<Comparator>>,
    include_prerelease: bool,
}

impl Range {
    pub fn any() -> Range {
        Range { sets: vec![vec![]], include_prerelease: false }
    }
    fn single(c: Comparator) -> Range {
        Range { sets: vec![vec![c]], include_prerelease: false }
    }
    pub fn parse(s: &str) -> Option<Range> {
        Self::parse_with(s, false, false)
    }
    pub fn parse_loose(s: &str) -> Option<Range> {
        Self::parse_with(s, true, false)
    }
    pub fn parse_with(s: &str, loose: bool, include_prerelease: bool) -> Option<Range> {
        let mut sets = vec![];
        for part in s.split("||") {
            match parse_set(strip_build(part).trim(), loose, include_prerelease) {
                Some(Some(set)) => sets.push(set),
                Some(None) => {}
                None => return None,
            }
        }
        // Like npm: drop impossible sets, and let "any" absorb the whole union.
        if sets.len() > 1 {
            let first = sets[0].clone();
            sets.retain(|s| !s.first().is_some_and(is_null));
            if sets.is_empty() {
                sets.push(first);
            } else if sets.iter().any(|s| s.is_empty()) {
                sets = vec![vec![]];
            }
        }
        (!sets.is_empty()).then_some(Range { sets, include_prerelease })
    }
    pub fn is_any(&self) -> bool {
        self.sets.iter().any(|s| s.is_empty())
    }
    pub fn satisfies(&self, v: &Version) -> bool {
        self.sets.iter().any(|set| {
            set.iter().all(|c| c.test(v))
                && (v.pre.is_empty()
                    || self.include_prerelease
                    || set.iter().any(|c| !c.v.pre.is_empty() && c.v.tuple() == v.tuple()))
        })
    }
    pub fn intersects(&self, o: &Range) -> bool {
        // npm represents an empty set as one "any" comparator, which intersects
        // everything except an exact prerelease on its left-hand side.
        let pre = |c: &Comparator| c.op == Op::Eq && !c.v.pre.is_empty();
        let sat = |s: &[Comparator]| s.iter().enumerate().all(|(i, a)| s[i + 1..].iter().all(|b| a.intersects(b)));
        self.sets.iter().any(|a| {
            sat(a)
                && o.sets.iter().any(|b| {
                    sat(b)
                        && match (a.is_empty(), b.is_empty()) {
                            (true, _) => true,
                            (false, true) => !a.iter().any(pre),
                            _ => a.iter().all(|x| b.iter().all(|y| x.intersects(y))),
                        }
                })
        })
    }
    /// Whether every version allowed by `self` is allowed by a single
    /// comparator set of `sup` (sufficient for npm's save-prefix decision).
    pub fn subset_of(&self, sup: &Range) -> bool {
        self.sets.iter().all(|sub| {
            sup.sets.iter().any(|dom| {
                dom.iter().all(|d| {
                    sub.iter().any(|c| match (d.op, c.op) {
                        (_, Op::Eq) => d.test(&c.v),
                        (Op::Ge, Op::Ge | Op::Gt) => c.v >= d.v,
                        (Op::Gt, Op::Ge) => c.v > d.v,
                        (Op::Gt, Op::Gt) => c.v >= d.v,
                        (Op::Le, Op::Le | Op::Lt) => c.v <= d.v,
                        (Op::Lt, Op::Le) => c.v < d.v,
                        (Op::Lt, Op::Lt) => c.v <= d.v,
                        _ => false,
                    })
                })
            })
        })
    }
    /// Highest version satisfying the range.
    pub fn max_satisfying<'a, I: IntoIterator<Item = &'a Version>>(&self, it: I) -> Option<&'a Version> {
        it.into_iter().filter(|v| self.satisfies(v)).max()
    }
}

/// Remove build metadata (`+build.5`), which never affects a range.
fn strip_build(s: &str) -> Cow<'_, str> {
    if !s.contains('+') {
        return s.into();
    }
    let ident = |s: &str| s.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'-').count();
    let (mut out, mut rest) = (String::new(), s);
    while let Some(i) = rest.find('+') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let mut n = ident(rest);
        if n == 0 {
            out.push('+');
            continue;
        }
        while rest[n..].starts_with('.') && ident(&rest[n + 1..]) > 0 {
            n += 1 + ident(&rest[n + 1..]);
        }
        rest = &rest[n..];
    }
    (out + rest).into()
}

fn partial(s: &str, loose: bool) -> Option<Partial> {
    let mut c = Scan { s: s.as_bytes(), i: 0, loose };
    c.lead();
    let strict_prefix = matches!(&s[..c.i], "" | "v");
    let major = c.xnum()?;
    let mut p = Partial { major, minor: None, patch: None, pre: vec![], after_x: false, strict_prefix, prefixed: c.i > 0 };
    if c.i == c.s.len() {
        return Some(p);
    }
    if !c.eat(b'.') {
        return None;
    }
    p.minor = c.xnum()?;
    p.after_x = p.major.is_none() && p.minor.is_some();
    if c.i == c.s.len() {
        return Some(p);
    }
    if !c.eat(b'.') {
        return None;
    }
    p.patch = c.xnum()?;
    p.after_x |= p.minor.is_none() && p.patch.is_some();
    p.pre = c.tail()?.0;
    // An `x` makes every following component an `x` as well.
    if p.major.is_none() {
        p.minor = None;
    }
    if p.minor.is_none() {
        p.patch = None;
    }
    Some(p)
}

/// `None`: invalid range. `Some(None)`: the set vanished (loose mode).
fn parse_set(s: &str, loose: bool, inc: bool) -> Option<Option<Vec<Comparator>>> {
    let ge = |a, b, c| Comparator {
        op: Op::Ge,
        v: if inc { Version::with_pre0(a, b, c) } else { Version::new(a, b, c) },
    };
    let lt = |a, b, c| Comparator { op: Op::Lt, v: Version::with_pre0(a, b, c) };
    let words: Vec<&str> = s.split_whitespace().collect();
    if words.is_empty() {
        return Some(Some(vec![]));
    }
    let mut out = vec![];
    let mut any = false;
    // Index of comparators that must survive the `>=0.0.0` erasure below.
    let mut pinned: Vec<usize> = vec![];

    // Hyphen range: `a - b`.
    if words.len() == 3 && words[1] == "-" {
        if let (Some(a), Some(b)) = (partial(words[0], loose), partial(words[2], loose)) {
            let bad = |p: &Partial| !loose && !p.strict_prefix && p.patch.is_some();
            if bad(&a) || (bad(&b) && b.pre.is_empty() && !inc) {
                return None;
            }
            if a.prefixed && a.patch.is_some() {
                pinned.push(0);
            }
            match (a.major, a.minor, a.patch) {
                (None, ..) => {}
                (Some(x), None, _) => out.push(ge(x, 0, 0)),
                (Some(x), Some(y), None) => out.push(ge(x, y, 0)),
                (Some(x), Some(y), Some(z)) if a.pre.is_empty() => out.push(ge(x, y, z)),
                (Some(x), Some(y), Some(z)) => out.push(Comparator {
                    op: Op::Ge,
                    v: Version { major: x, minor: y, patch: z, pre: a.pre, build: None },
                }),
            }
            match (b.major, b.minor, b.patch) {
                (None, ..) => {}
                (Some(x), None, _) => out.push(lt(x + 1, 0, 0)),
                (Some(x), Some(y), None) => out.push(lt(x, y + 1, 0)),
                (Some(x), Some(y), Some(z)) if inc && b.pre.is_empty() => out.push(lt(x, y, z + 1)),
                (Some(x), Some(y), Some(z)) => out.push(Comparator {
                    op: Op::Le,
                    v: Version { major: x, minor: y, patch: z, pre: b.pre, build: None },
                }),
            }
            return Some(Some(erase_gte0(out, inc, &pinned)));
        }
    }

    // Join operators separated from their version by whitespace.
    let mut tokens: Vec<String> = vec![];
    for w in words {
        match tokens.last_mut() {
            Some(l) if l.bytes().all(|b| b"<>=~^".contains(&b)) => l.push_str(w),
            _ => tokens.push(w.to_string()),
        }
    }

    for t in &tokens {
        let op_len = match t.as_bytes() {
            [b'~', b'>', ..] | [b'<' | b'>', b'=', ..] => 2,
            [b'~' | b'^' | b'<' | b'>' | b'=', ..] => 1,
            _ => 0,
        };
        let (op, rest) = t.split_at(op_len);
        let p = partial(rest, loose)
            .filter(|p| matches!(op, "^" | "~" | "~>") || (!p.after_x && (loose || p.strict_prefix || p.patch.is_none())));
        let Some(p) = p else {
            if loose {
                continue;
            }
            return None;
        };
        any = true;
        let Some(ma) = p.major else {
            if matches!(op, "<" | ">") {
                out.push(lt(0, 0, 0));
            }
            continue;
        };
        let full = |op| Comparator {
            op,
            v: Version { major: ma, minor: p.minor.unwrap_or(0), patch: p.patch.unwrap_or(0), pre: p.pre.clone(), build: None },
        };
        match op {
            "^" => match (p.minor, p.patch) {
                (None, _) => out.extend([ge(ma, 0, 0), lt(ma + 1, 0, 0)]),
                (Some(mi), None) => {
                    out.extend([ge(ma, mi, 0), if ma == 0 { lt(0, mi + 1, 0) } else { lt(ma + 1, 0, 0) }])
                }
                (Some(mi), Some(pa)) => {
                    out.push(full(Op::Ge));
                    out.push(match (ma, mi) {
                        (0, 0) => lt(0, 0, pa + 1),
                        (0, _) => lt(0, mi + 1, 0),
                        _ => lt(ma + 1, 0, 0),
                    });
                }
            },
            "~" | "~>" => {
                let lo = match (p.minor, p.patch) {
                    (Some(_), Some(_)) => full(Op::Ge),
                    (mi, _) => ge(ma, mi.unwrap_or(0), 0),
                };
                out.push(lo);
                out.push(match p.minor {
                    None => lt(ma + 1, 0, 0),
                    Some(mi) => lt(ma, mi + 1, 0),
                });
            }
            "" | "=" => match (p.minor, p.patch) {
                (None, _) => out.extend([ge(ma, 0, 0), lt(ma + 1, 0, 0)]),
                (Some(mi), None) => out.extend([ge(ma, mi, 0), lt(ma, mi + 1, 0)]),
                _ => out.push(full(Op::Eq)),
            },
            ">" => match (p.minor, p.patch) {
                (None, _) => out.push(ge(ma + 1, 0, 0)),
                (Some(mi), None) => out.push(ge(ma, mi + 1, 0)),
                _ => out.push(full(Op::Gt)),
            },
            ">=" => match (p.minor, p.patch) {
                (Some(_), Some(_)) => {
                    if p.prefixed {
                        pinned.push(out.len());
                    }
                    out.push(full(Op::Ge))
                }
                (mi, _) => out.push(ge(ma, mi.unwrap_or(0), 0)),
            },
            "<=" => match (p.minor, p.patch) {
                (None, _) => out.push(lt(ma + 1, 0, 0)),
                (Some(mi), None) => out.push(lt(ma, mi + 1, 0)),
                _ => out.push(full(Op::Le)),
            },
            "<" => match (p.minor, p.patch) {
                (Some(_), Some(_)) => out.push(full(Op::Lt)),
                (mi, _) => out.push(lt(ma, mi.unwrap_or(0), 0)),
            },
            _ => unreachable!("operators are enumerated above"),
        }
    }
    if !any {
        return Some(None);
    }
    let mut out = erase_gte0(out, inc, &pinned);
    if let Some(null) = out.iter().find(|c| is_null(c)) {
        out = vec![null.clone()];
    }
    Some(Some(out))
}

/// `<0.0.0-0`, which nothing satisfies.
fn is_null(c: &Comparator) -> bool {
    c.op == Op::Lt && c.v.tuple() == (0, 0, 0) && c.v.pre == [Ident::Num(0)]
}

fn erase_gte0(v: Vec<Comparator>, inc: bool, pinned: &[usize]) -> Vec<Comparator> {
    v.into_iter().enumerate().filter(|(i, c)| pinned.contains(i) || !is_gte0(c, inc)).map(|(_, c)| c).collect()
}

/// `>=0.0.0` is equivalent to "any" and npm erases it.
fn is_gte0(c: &Comparator, inc: bool) -> bool {
    c.op == Op::Ge && c.v.tuple() == (0, 0, 0) && if inc { c.v.pre == [Ident::Num(0)] } else { c.v.pre.is_empty() }
}

/// `semver.satisfies(version, range, { loose: true })`
pub fn satisfies(version: &str, range: &str) -> bool {
    match (Version::parse_loose(version), Range::parse_loose(range)) {
        (Some(v), Some(r)) => r.satisfies(&v),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        for (r, v, ok) in [
            ("^1.2.3", "1.9.0", true),
            ("^1.2.3", "2.0.0", false),
            ("^0.2.3", "0.3.0", false),
            ("^0.0.3", "0.0.4", false),
            ("~1.2", "1.2.9", true),
            ("~> 1.2.0", "1.3.0", false),
            (">1.x", "1.9.9", false),
            (">1.x", "2.0.0", true),
            ("<=1.2", "1.2.99", true),
            ("1.2.3 - 2.3", "2.3.9", true),
            ("1 || 3", "3.1.0", true),
            (">= 1.0.0 < 2", "1.5.0", true),
            ("*", "1.0.0-beta", false),
            ("^1.0.0-beta.1", "1.0.0-beta.2", true),
            ("^1.0.0-beta.1", "1.1.0-beta.2", false),
            ("", "4.0.0", true),
            ("<x", "1.0.0", false),
            ("1.x.2", "1.0.2", false),
            ("~1.x.2", "1.5.0", true),
            ("1.2.3+build.5 || 9", "1.2.3", true),
        ] {
            assert_eq!(satisfies(v, r), ok, "{v} in {r}");
        }
        assert!(Range::parse_loose("latest").is_none());
        assert!(Range::parse_loose("workspace:*").is_none());
    }

    #[test]
    fn ordering_and_inc() {
        let mut v: Vec<_> = ["1.0.0", "1.0.0-rc.1", "1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-rc.11", "1.0.0-rc.2", "0.9.9"]
            .iter()
            .map(|s| Version::parse(s).unwrap())
            .collect();
        v.sort();
        let s: Vec<_> = v.iter().map(|v| v.to_string()).collect();
        assert_eq!(s, ["0.9.9", "1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-rc.1", "1.0.0-rc.2", "1.0.0-rc.11", "1.0.0"]);
        let v = Version::parse("1.2.3").unwrap();
        assert_eq!(v.inc("minor", None).unwrap().to_string(), "1.3.0");
        assert_eq!(v.inc("prerelease", Some("beta")).unwrap().to_string(), "1.2.4-beta.0");
        let next = |v, id| Version::parse(v).unwrap().inc("prerelease", Some(id)).unwrap().to_string();
        assert_eq!(next("1.0.0-beta.1", "beta"), "1.0.0-beta.2");
        assert_eq!(next("1.0.0-a.b.1", "a.b"), "1.0.0-a.b.2");
        assert_eq!(next("1.0.0-beta.x.1", "beta"), "1.0.0-beta.0");
    }

    #[test]
    fn subset_and_intersects() {
        let r = |s| Range::parse_loose(s).unwrap();
        assert!(r("^1.2.0").subset_of(&r("1.x")));
        assert!(!r("^1.2.0").subset_of(&r("1.x <1.5.0")));
        assert!(r("^1.2.0").intersects(&r("~1.4")));
        assert!(!r("^1.2.0").intersects(&r("^2")));
    }
}
