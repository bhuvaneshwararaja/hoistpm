//! `package.json` model, dependency specifiers, npm's JSON formatting and the
//! small helpers every other crate needs.

mod collate;
mod error;
pub mod fsutil;
pub mod json;
mod manifest;
mod platform;
mod spec;

pub use collate::{collation_key, locale_cmp};
pub use error::{bail_code, CodeError};
pub use manifest::{DepType, Dist, Manifest};
pub use platform::Platform;
pub use spec::{Git, Hosted, Spec, SpecKind};
