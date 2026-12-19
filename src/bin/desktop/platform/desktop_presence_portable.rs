use gpui::{App, Context, RenderImage, Window};
use std::{path::PathBuf, sync::Arc};

pub(crate) struct Launch;

impl Launch {
    pub(crate) fn connect(_: bool, _: bool, _: bool) -> Option<Self> {
        Some(Self)
    }
    pub(crate) fn prepare(_: PathBuf, _: bool, _: bool, _: &mut App) {}
    pub(crate) fn start(self, _: &mut App) -> bool {
        false
    }
    pub(crate) fn take_over(_: &mut App) {}
}

pub(crate) fn window_opened(_: &mut Window, _: &mut App) {}
pub(crate) fn icon_preview(_: &str) -> Option<Arc<RenderImage>> {
    None
}
pub(crate) fn keep_alive(cx: &App) -> bool {
    crate::quick_terminal::is_opening(cx)
}

impl crate::workspace::workspace_ui::WorkspaceUi {
    pub(crate) fn perform_presence_action(
        &mut self,
        action: &str,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> bool {
        if action == "client.visibility.toggle" {
            window.activate_window();
            true
        } else {
            false
        }
    }
}
