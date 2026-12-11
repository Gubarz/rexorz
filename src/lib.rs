//! Local Rex connections, terminal input and Ghostty screen replicas.

pub const BUILD_VERSION: &str = env!("REXORZ_BUILD_VERSION");

pub mod connection;
pub mod endpoint;
pub mod files;
pub mod folder_open;
pub mod history;
pub mod prompt;
pub mod remote;
pub mod server_install;
mod stream;
pub mod terminal;
#[cfg(windows)]
mod windows_account;
pub mod workflow;
pub mod workspace;
