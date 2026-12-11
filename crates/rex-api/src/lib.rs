//! Rex protocol client library.

pub mod audio;
pub mod connection;
pub mod endpoint;
mod error;
pub use error::{ApiError, Result};
pub mod files;
pub mod history;
pub mod ports;
pub mod prompt;
pub mod raw {
    //! Untyped RPCs for plugin dispatch and protocol tests.

    pub use crate::rpc::request_value as call_api;
}
mod rpc;
pub mod server;
pub mod server_executable;
#[cfg(windows)]
mod windows_account;
#[cfg(windows)]
pub use windows_account::private_pipe;
pub mod workspace;
