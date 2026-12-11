//! Local Rex connections, terminal input and Ghostty screen replicas.

pub const BUILD_VERSION: &str = env!("REXORZ_BUILD_VERSION");

pub mod folder_open;
pub mod remote;
pub mod server_install;
mod stream;
pub mod terminal;
pub mod workflow;
