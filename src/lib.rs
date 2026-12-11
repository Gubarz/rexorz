//! Local Rex connections, terminal input and Ghostty screen replicas.

pub const BUILD_VERSION: &str = env!("REXORZ_BUILD_VERSION");

pub use rex_api::{connection, files, history, ports, prompt, workspace};
pub mod endpoint {
    pub use crate::server_install::start_personal_server;
    pub use rex_api::endpoint::{is_personal_server_socket, local_socket};
}
pub mod folder_open;
pub mod remote;
pub mod server_install;
mod stream;
pub mod terminal;
pub mod workflow;
