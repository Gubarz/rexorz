//! Rex protocol client library.

pub mod connection;
pub mod endpoint;
pub mod files;
pub mod history;
pub mod ports;
pub mod prompt;
pub mod server;
pub mod server_executable;
#[cfg(windows)]
mod windows_account;
#[cfg(windows)]
pub use windows_account::private_pipe;
pub mod workspace;
