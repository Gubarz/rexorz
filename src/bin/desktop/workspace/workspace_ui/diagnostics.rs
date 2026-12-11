//! Diagnostics follow the workspace that opened the window, including its SSH connection.
use super::*;
use crate::workspace::hosts::RemoteHosts;
use gpui::{App, EntityId, TitlebarOptions, WindowBounds, WindowDecorations, WindowOptions, size};

#[derive(Clone, Debug, PartialEq)]
struct Report {
    server_version: String,
    details: Vec<(&'static str, String)>,
}

impl Report {
    fn new(
        host: &str,
        ssh: bool,
        read_only: bool,
        display: &str,
        state: Option<&WorkspaceState>,
    ) -> Self {
        let host = if ssh {
            // Rex SSH endpoints may include an account and an absolute socket path.
            let authority = host
                .strip_prefix("ssh://")
                .unwrap_or(host)
                .split('/')
                .next()
                .unwrap_or_default();
            authority.rsplit('@').next().unwrap_or_default()
        } else {
            host
        };
        let mut details = vec![
            (
                "Client system",
                format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            ),
            ("Display", display.to_owned()),
            ("Host", host.to_owned()),
            ("Transport", if ssh { "SSH" } else { "Unix socket" }.into()),
            (
                "Connection",
                if state.is_some() {
                    "Connected"
                } else {
                    "Disconnected"
                }
                .into(),
            ),
            (
                "Access",
                if read_only {
                    "Read-only"
                } else {
                    "Interactive"
                }
                .into(),
            ),
        ];
        let mut server_version = "Unavailable".to_owned();
        if let Some(state) = state {
            let server = &state.server;
            if let Some(build) = &server.build {
                server_version.clone_from(&build.rex_version);
                details.push(("Server platform", build.platform.clone()));
                if let Some(commit) = &build.commit {
                    details.push(("Server commit", commit.clone()));
                }
                if let Some(time) = &build.built_at {
                    details.push(("Server build time", time.clone()));
                }
                if build.dirty {
                    details.push(("Server build", "Includes uncommitted changes".into()));
                }
            }
            if let Some(pid) = server.pid {
                details.push(("Server process ID", pid.to_string()));
            }
            if let Some(time) = &server.started_at {
                details.push(("Server started", time.clone()));
            }
            details.push(("Sessions", state.sessions.len().to_string()));
            if let Some(view) = &state.view {
                details.push((
                    "Windows in selected session",
                    view.windows.len().to_string(),
                ));
                let panes: usize = view
                    .windows
                    .iter()
                    .flat_map(|window| &window.layers)
                    .map(|layer| layer.blocks.len())
                    .sum();
                details.push(("Panes in selected session", panes.to_string()));
            }
        }
        Self {
            server_version,
            details,
        }
    }

    fn versions(&self) -> String {
        format!(
            "Rexorz {}\nRex Server {}",
            rex_client::BUILD_VERSION,
            self.server_version
        )
    }

    fn debug_info(&self) -> String {
        let mut text = self.versions();
        for (label, value) in &self.details {
            text.push('\n');
            text.push_str(label);
            text.push_str(": ");
            text.push_str(value);
        }
        text
    }
}

impl WorkspaceUi {
    fn report(&self, cx: &App) -> Report {
        let remote = cx
            .global::<RemoteHosts>()
            .lease(&self.connection.identity.socket);
        let endpoint = remote.as_ref().map(|host| host.endpoint());
        Report::new(
            endpoint.unwrap_or(&self.connection.identity.name),
            endpoint.is_some(),
            self.connection.identity.read_only,
            cx.compositor_name(),
            self.connection.session.state.as_ref(),
        )
    }

    pub(super) fn diagnostic_action(
        &mut self,
        action: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            "client.notice.dismiss" => self.connection_notice(None, cx),
            "client.version.copy" => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.report(cx).versions()));
            }
            "client.debug.copy" => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.report(cx).debug_info()));
            }
            "client.diagnostics" => {
                if let Err(error) = Diagnostics::open(&cx.entity(), self.report(cx), cx) {
                    let message = format!("Could not open Rexorz Diagnostics: {error}");
                    if let (Some(request), Some(commands)) =
                        (self.external_call.take(), &self.connection.session.commands)
                    {
                        let _ = commands
                            .reply_perform(request.call_id, Err(("action_failed", &message)));
                    }
                    self.connection_notice(Some(message), cx);
                }
            }
            _ => return false,
        }
        true
    }
}

struct Diagnostics {
    source: EntityId,
    report: Report,
    focus: FocusHandle,
}

impl Diagnostics {
    fn open(source: &Entity<WorkspaceUi>, report: Report, cx: &mut App) -> anyhow::Result<()> {
        let id = source.entity_id();
        if let Some(handle) = cx
            .windows()
            .into_iter()
            .filter_map(|w| w.downcast::<Self>())
            .find(|w| w.read(cx).is_ok_and(|view| view.source == id))
        {
            handle.update(cx, |view, window, cx| {
                view.report = report;
                window.activate_window();
                cx.notify();
            })?;
            return Ok(());
        }
        let options = WindowOptions {
            app_id: Some("rexorz".into()),
            titlebar: Some(TitlebarOptions {
                title: Some("Rexorz Diagnostics".into()),
                ..Default::default()
            }),
            window_decorations: Some(WindowDecorations::Client),
            window_bounds: Some(WindowBounds::centered(size(px(560.), px(540.)), cx)),
            window_min_size: Some(size(px(400.), px(280.))),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            window.set_window_title("Rexorz Diagnostics");
            cx.new(|cx: &mut Context<Self>| {
                let focus = cx.focus_handle();
                focus.focus(window);
                cx.observe(source, |view, workspace, cx| {
                    let report = workspace.read(cx).report(cx);
                    if report != view.report {
                        view.report = report;
                        cx.notify();
                    }
                })
                .detach();
                cx.observe_release_in(source, window, |_, _, window, _| window.remove_window())
                    .detach();
                cx.observe_global_in::<Preferences>(window, |_, _, cx| cx.notify())
                    .detach();
                cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                    .detach();
                Self {
                    source: id,
                    report,
                    focus,
                }
            })
        })?;
        Ok(())
    }
}

impl Render for Diagnostics {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Chrome::appearance(window, cx);
        let mut rows = div()
            .id("diagnostics-details")
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .px(px(20.))
            .py(px(12.));
        let version_rows = [
            ("Rexorz", rex_client::BUILD_VERSION),
            ("Rex Server", self.report.server_version.as_str()),
        ];
        for (label, value) in version_rows
            .into_iter()
            .chain(self.report.details.iter().map(|(k, v)| (*k, v.as_str())))
        {
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .py(px(5.))
                    .border_b_1()
                    .border_color(rgb(colors.line))
                    .child(div().text_color(rgb(colors.muted)).child(label))
                    .child(div().child(value.to_owned())),
            );
        }
        let mut buttons = div()
            .flex()
            .gap(px(8.))
            .justify_end()
            .px(px(16.))
            .py(px(10.))
            .border_t_1()
            .border_color(rgb(colors.line));
        for (label, debug) in [("Copy Version", false), ("Copy Debug Info", true)] {
            buttons = buttons.child(
                div()
                    .id(label)
                    .cursor_pointer()
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(rgb(colors.line))
                    .bg(rgb(colors.panel))
                    .hover(move |s| s.bg(rgb(colors.hover)))
                    .child(label)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let text = if debug {
                            view.report.debug_info()
                        } else {
                            view.report.versions()
                        };
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    })),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .bg(rgb(colors.background))
            .text_color(rgb(colors.text))
            .text_size(px(13.))
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                let stroke = &event.keystroke;
                if stroke.modifiers.platform && stroke.key == "w" {
                    window.remove_window();
                    cx.stop_propagation();
                }
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(38.))
                    .flex_shrink_0()
                    .px(px(6.))
                    .border_b_1()
                    .border_color(rgb(colors.line))
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .px(px(8.))
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Diagnostics"),
                    )
                    .when(
                        matches!(window.window_decorations(), Decorations::Client { .. })
                            && !window.is_fullscreen(),
                        |s| s.child(window_controls(window, colors.text, colors.hover)),
                    ),
            )
            .child(rows)
            .child(buttons)
            .children(window_resize_handles(window))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rex_api::workspace::ServerBuild;

    #[test]
    fn report_uses_selected_server_and_limits_shared_data() {
        let mut state = WorkspaceState::default();
        state.keymap = json!({"bindings":["private keyboard configuration"]});
        state.server.build = Some(
            serde_json::from_value::<ServerBuild>(json!({
                "rex_version":"remote-test-version", "platform":"linux_arm64", "commit":"acbd123",
                "another_field":"private bearer token"
            }))
            .unwrap(),
        );
        state.server.pid = Some(981);
        let report = Report::new(
            "ssh://private-account@[::1]:2222/private/socket",
            true,
            true,
            "X11",
            Some(&state),
        );
        assert_eq!(
            report.versions(),
            format!(
                "Rexorz {}\nRex Server remote-test-version",
                rex_client::BUILD_VERSION
            )
        );
        let text = report.debug_info();
        for expected in [
            "Host: [::1]:2222",
            "Transport: SSH",
            "Access: Read-only",
            "Server platform: linux_arm64",
            "Server process ID: 981",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        assert!(!text.contains("private"));
    }

    #[test]
    fn disconnected_report_has_no_previous_servers_metadata() {
        let report = Report::new("current-host", false, false, "Wayland", None);
        assert!(report.versions().ends_with("Rex Server Unavailable"));
        let text = report.debug_info();
        assert!(text.contains("Connection: Disconnected"));
        assert!(text.contains("Transport: Unix socket"));
        assert!(!text.contains("Server process ID"));
    }
}
