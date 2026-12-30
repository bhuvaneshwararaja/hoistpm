//! npm sorts with `localeCompare(b, 'en')`. Package names and paths are ASCII,
//! for which the CLDR root collation reduces to the table below.

use std::cmp::Ordering;

const PUNCT: &[u8] = b" _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

fn primary(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => 60 + (b - b'0'),
        b'a'..=b'z' => 80 + (b - b'a'),
        b'A'..=b'Z' => 80 + (b - b'A'),
        _ => match PUNCT.iter().position(|p| *p == b) {
            Some(i) => 2 + i as u8,
            None if b < 0x80 => 1,
            None => b,
        },
    }
}

/// Byte key whose `memcmp` order equals `localeCompare`.
pub fn collation_key(s: &str) -> Vec<u8> {
    let mut k = Vec::with_capacity(s.len() * 2 + 1);
    k.extend(s.bytes().map(primary));
    k.push(0);
    k.extend(s.bytes().map(|b| 1 + b.is_ascii_uppercase() as u8));
    k
}

pub fn locale_cmp(a: &str, b: &str) -> Ordering {
    a.bytes().map(primary).cmp(b.bytes().map(primary)).then_with(|| {
        a.bytes().map(|b| b.is_ascii_uppercase()).cmp(b.bytes().map(|b| b.is_ascii_uppercase()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn order_matches_icu() {
        // Expected order produced by `Array.sort((a, b) => a.localeCompare(b, 'en'))`.
        let want = [
            "_a", "-a", ".bin", "@babel/core", "@types/node", "a", "A", "a-b", "a.b", "a/b", "a1", "ab", "ajv", "ajv-keywords",
            "ansi_x", "ansi-regex", "is-number", "isarray", "JSONStream", "jsonwebtoken",
        ];
        let mut got = want;
        got.reverse();
        got.sort_by(|a, b| locale_cmp(a, b));
        assert_eq!(got, want);
        got.sort_by_key(|a| collation_key(a));
        assert_eq!(got, want);
    }
}
