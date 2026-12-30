//! Command orchestration: everything the CLI can do, as library functions.

mod check;
mod ctx;
mod exec;
mod graph;
mod install;
mod plan;
mod project;
mod publish;
mod query;
mod scripts;
mod source;

pub use check::check;
pub use ctx::{iso_now, Ctx};
pub use exec::exec;
pub use install::{install, InstallArgs};
pub use project::{config_cmd, init, version_cmd};
pub use publish::{dist_tag, login, logout, pack, ping, publish, whoami};
pub use query::*;
pub use scripts::{rebuild, run_script};
