use super::*;
use gpui::{App, Global};

pub(crate) struct Updater;
impl Global for Updater {}

pub(crate) struct CheckStatus {
    pub busy: bool,
    pub text: String,
    pub error: Option<String>,
}

impl CheckStatus {
    pub fn button_label(&self) -> &'static str {
        "Open Releases"
    }
}

pub(crate) fn start(cx: &mut App) {
    cx.set_global(Updater);
}
pub(crate) fn keep_alive(_: &App) -> bool {
    false
}
pub(super) fn accept_title(_: &App) -> Option<String> {
    None
}
pub(crate) const AUTOMATION_SCHEMA: Option<fn() -> Value> = None;
pub(crate) const CHANNEL_SCHEMA: Option<fn() -> Value> = None;

pub(crate) fn check_status(_: &App) -> CheckStatus {
    CheckStatus {
        busy: false,
        text: "Install updates from Releases".into(),
        error: None,
    }
}

pub(crate) fn check_now(cx: &mut App) {
    cx.open_url("https://github.com/Gubarz/rexorz/releases");
}

impl WorkspaceUi {
    pub(super) fn perform_update(
        &mut self,
        action: &str,
        _: &Value,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !action.starts_with("client.update.") {
            return false;
        }
        if let Some(request) = self.external_call.take()
            && let Some(commands) = &self.commands
        {
            let _ = commands.reply_perform(
                request.call_id,
                Err(("unsupported_platform", "Use Releases to update this client")),
            );
        } else if action == "client.update.check" {
            check_now(cx);
        }
        true
    }
}
