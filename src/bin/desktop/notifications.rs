use gpui::Global;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
mod dbus;
#[cfg(target_os = "linux")]
pub(crate) use dbus::{check, seen, send, test};

#[cfg(not(target_os = "linux"))]
mod portable;
#[cfg(not(target_os = "linux"))]
pub(crate) use portable::{check, seen, send, test};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Tab {
    pub(crate) socket: PathBuf,
    pub(crate) session: String,
    pub(crate) window: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Activity {
        urgent: bool,
    },
    Terminal,
    #[cfg(target_os = "linux")]
    Test,
}

#[derive(Default)]
pub(crate) struct Health {
    pub(crate) service: Option<Result<String, String>>,
    pub(crate) checking: bool,
    pub(crate) test: Option<Result<(), String>>,
    pub(crate) testing: bool,
}
impl Global for Health {}
