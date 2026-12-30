//! `package.json` model, dependency specifiers, npm's JSON formatting and the
//! small helpers every other module needs.

mod collate;
mod error;
pub mod fsutil;
pub mod json;
mod package;
mod platform;
mod spec;

pub use collate::{collation_key, locale_cmp};
pub use error::{bail_code, CodeError};
pub(crate) use error::fail;
pub use package::{DepType, Manifest};
pub use platform::Platform;
pub use spec::{Git, Spec, SpecKind};
