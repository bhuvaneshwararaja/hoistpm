//! Subresource integrity (`sha512-...`), as used by lockfiles and registries.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use hoistpm_manifest::CodeError;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Algo {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Algo {
    pub fn name(self) -> &'static str {
        ["sha1", "sha256", "sha384", "sha512"][self as usize]
    }
    fn len(self) -> usize {
        [20, 32, 48, 64][self as usize]
    }
    fn digest(self, d: &[u8]) -> Vec<u8> {
        match self {
            Algo::Sha1 => Sha1::digest(d).to_vec(),
            Algo::Sha256 => Sha256::digest(d).to_vec(),
            Algo::Sha384 => Sha384::digest(d).to_vec(),
            Algo::Sha512 => Sha512::digest(d).to_vec(),
        }
    }
}

/// One or more digests of the strongest algorithm present in the source text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Integrity {
    pub algo: Algo,
    digests: Vec<Vec<u8>>,
}

impl fmt::Display for Integrity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.algo.name(), B64.encode(&self.digests[0]))
    }
}

impl Integrity {
    /// Unknown algorithms are ignored; `None` means nothing usable was found.
    pub fn parse(s: &str) -> Option<Integrity> {
        let mut best: Option<Integrity> = None;
        for part in s.split_whitespace() {
            let Some((a, d)) = part.split_once('-') else { continue };
            let Some(algo) = [Algo::Sha1, Algo::Sha256, Algo::Sha384, Algo::Sha512].into_iter().find(|x| x.name() == a)
            else {
                continue;
            };
            let Ok(d) = B64.decode(d.split('?').next().unwrap()) else { continue };
            if d.len() != algo.len() {
                continue;
            }
            match &mut best {
                Some(b) if b.algo == algo => b.digests.push(d),
                Some(b) if b.algo > algo => {}
                _ => best = Some(Integrity { algo, digests: vec![d] }),
            }
        }
        best
    }
    pub fn from_shasum(hex_sum: &str) -> Option<Integrity> {
        let d = hex::decode(hex_sum).ok().filter(|d| d.len() == 20)?;
        Some(Integrity { algo: Algo::Sha1, digests: vec![d] })
    }
    pub fn compute(data: &[u8]) -> Integrity {
        Integrity { algo: Algo::Sha512, digests: vec![Algo::Sha512.digest(data)] }
    }
    pub fn matches(&self, data: &[u8]) -> bool {
        let got = self.algo.digest(data);
        self.digests.contains(&got)
    }
    pub fn verify(&self, data: &[u8], what: &str) -> Result<(), CodeError> {
        if self.matches(data) {
            return Ok(());
        }
        let got = Integrity { algo: self.algo, digests: vec![self.algo.digest(data)] };
        Err(CodeError::new(
            "EINTEGRITY",
            format!("{what} integrity checksum failed when using {}: wanted {self} but got {got}. ({} bytes)", self.algo.name(), data.len()),
        ))
    }
    /// Stable key for the content-addressable store.
    pub fn key(&self) -> String {
        format!("{}-{}", self.algo.name(), hex::encode(&self.digests[0]))
    }
}

pub fn sha1_hex(d: &[u8]) -> String {
    hex::encode(Sha1::digest(d))
}
pub fn sha256_hex(d: &[u8]) -> String {
    hex::encode(Sha256::digest(d))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_strength() {
        let i = Integrity::compute(b"hello");
        assert_eq!(Integrity::parse(&i.to_string()).unwrap(), i);
        assert!(i.verify(b"hello", "x").is_ok());
        assert_eq!(i.verify(b"hellO", "x").unwrap_err().code, "EINTEGRITY");
        // A weak digest must not be able to vouch for tampered content.
        let sha1 = format!("sha1-{}", B64.encode(Sha1::digest(b"evil")));
        let both = Integrity::parse(&format!("{sha1} {i}")).unwrap();
        assert!(!both.matches(b"evil"));
        assert!(Integrity::parse("md5-abc").is_none());
        assert!(Integrity::parse("sha512-AAAA").is_none());
    }
}
