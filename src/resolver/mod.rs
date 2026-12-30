//! Dependency tree construction.
//!
//! This follows the algorithm of npm's Arborist closely, because "where does a
//! package end up in `node_modules`" is observable behaviour that applications
//! depend on. Arborist is copyright npm, Inc. and available under the ISC
//! license; see THIRD-PARTY-NOTICES.md. In short:
//!
//! 1. Load the lockfile into a tree, or start from just the root package.
//! 2. Visit nodes breadth-first. For each missing or invalid edge, load the
//!    dependency plus its whole peer set into a *virtual root*, so conflicts
//!    are found before touching the real tree ([`build`]).
//! 3. Place the dependency as shallow as possible, deciding at every level
//!    between KEEP, REPLACE, OK and CONFLICT ([`place`]).
//! 4. Compute dev/optional/peer flags and prune what is unreachable.

mod build;
mod lock;
mod overrides;
mod place;
mod tree;

pub use build::{resolve, Options};
pub use lock::load_lock;
pub use tree::{NodeId, Tree};

use crate::manifest::{CodeError, Manifest, Spec};
use std::path::Path;
use std::sync::Arc;

/// A concrete package chosen for a specifier.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub manifest: Arc<Manifest>,
    pub resolved: Option<String>,
    pub integrity: Option<String>,
}

/// Source of package metadata. Calls may block on the network; callers are
/// expected to have prefetched most of what is needed.
pub trait Provider {
    fn fetch(&self, name: &str, spec: &Spec) -> Result<Resolved, CodeError>;
    /// Packages shipped inside a tarball: `(location below the package, manifest)`.
    fn bundled(&self, pkg: &Resolved) -> Result<Vec<(String, Arc<Manifest>)>, CodeError>;
    fn read_dir(&self, dir: &Path) -> Result<Manifest, CodeError> {
        Manifest::read(dir)
    }
}

#[cfg(test)]
mod tests;
