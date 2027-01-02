//! Rex host management and workflows.

pub const BUILD_VERSION: &str = env!("REXORZ_BUILD_VERSION");

pub mod folder_open;
pub mod remote;
pub mod server_install;
pub mod workflow;
