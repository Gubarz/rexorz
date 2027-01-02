//! Host requests from plugin processes and standalone plugin windows.
use super::workspace_ui::WorkspaceUi;
use crate::plugins::{Plugins, protocol::SurfaceControlAction, supervisor::HostEffect};
use gpui::{AnyWindowHandle, App, WindowHandle};

fn destination(
    active: Option<AnyWindowHandle>,
    owner: impl FnOnce() -> Option<AnyWindowHandle>,
) -> Option<WindowHandle<WorkspaceUi>> {
    active
        .and_then(|window| window.downcast())
        .or_else(|| owner()?.downcast())
}

pub(crate) fn apply_plugin_effect(effect: &HostEffect, cx: &mut App) {
    let target = |cx: &App| {
        destination(cx.active_window(), || {
            cx.global::<Plugins>().owner_window(cx)
        })
    };
    match effect {
        HostEffect::RexAction {
            plugin_id,
            action,
            args,
        } => {
            if !cx.global::<Plugins>().allows_action(plugin_id, action) {
                return;
            }
            if let Some(workspace) = target(cx) {
                let _ = workspace.update(cx, |ui, window, cx| ui.act(action, args, window, cx));
            } else if matches!(
                action.as_str(),
                "rexorz.terminal.paste" | "rexorz.source.open_split"
            ) && let Some(active) = cx.active_window()
            {
                cx.defer(move |cx| {
                    let _ = active.update(cx, |_, window, cx| {
                        drop(window.prompt(
                            gpui::PromptLevel::Info,
                            "Focus a terminal pane first",
                            None,
                            &["OK"],
                            cx,
                        ));
                    });
                });
            }
        }
        HostEffect::SurfaceControl {
            plugin_id,
            surface_id,
            action,
        } => match action {
            SurfaceControlAction::Open | SurfaceControlAction::Focus => {
                Plugins::open_window(plugin_id, surface_id, cx);
            }
            SurfaceControlAction::Close => {
                Plugins::close_window(plugin_id, surface_id, cx);
            }
            SurfaceControlAction::SetTitle => {}
        },
        HostEffect::Notify { title, body } => {
            if let Some(workspace) = target(cx) {
                let notice = if body.is_empty() {
                    title.clone()
                } else {
                    format!("{title}: {body}")
                };
                let _ = workspace.update(cx, |ui, _, cx| ui.connection_notice(Some(notice), cx));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{WorkspaceUi, destination};
    use crate::plugins::render::PluginWindow;
    use gpui::WindowHandle;

    #[test]
    fn active_workspace_wins_and_standalone_windows_fall_back_to_the_owner() {
        let owner = WindowHandle::<WorkspaceUi>::new(1u64.into());
        let active = WindowHandle::<WorkspaceUi>::new(2u64.into());
        let standalone = WindowHandle::<PluginWindow>::new(3u64.into());
        let fallback = || Some(owner.into());
        assert_eq!(destination(Some(active.into()), fallback), Some(active));
        assert_eq!(destination(Some(standalone.into()), fallback), Some(owner));
        assert_eq!(destination(None, fallback), Some(owner));
        assert_eq!(destination(Some(standalone.into()), || None), None);
    }
}
