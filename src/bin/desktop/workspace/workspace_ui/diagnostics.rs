//! Diagnostics follow the workspace that opened the window, including its SSH connection.
use super::{Chrome, WorkspaceUi, hint, window_resize_handles};
use crate::auxiliary;
use crate::workspace::{hosts::RemoteHosts, workspace_worker::WorkspaceCommands};
use gpui::{
    App, ClipboardItem, Entity, EntityId, FocusHandle, FontWeight, KeyDownEvent, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use rex_api::workspace::{ServerIdentity, WorkspaceState, queries::ServerDiagnostics};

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
        let transport = match state.and_then(|s| s.server.transport.as_deref()) {
            _ if ssh => "SSH",
            Some("named_pipe") => "Windows named pipe",
            Some("tcp") => "TCP",
            Some("tailscale") => "Tailscale",
            Some("unix") | None => "Unix socket",
            Some(other) => other,
        };
        let mut details = vec![
            (
                "Client system",
                format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            ),
            ("Display", display.to_owned()),
            ("Host", host.to_owned()),
            ("Transport", transport.to_owned()),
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
    fn metrics_target(&self) -> Option<MetricsTarget> {
        let server = &self.connection.session.state.as_ref()?.server;
        if !MetricsTarget::eligible(self.connection.identity.is_local(), server) {
            return None;
        }
        Some(MetricsTarget {
            commands: self.connection.session.commands.clone()?,
            instance: server.instance_id.clone(),
        })
    }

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
            self.connection.session.state.as_deref(),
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
                if let Err(error) =
                    Diagnostics::open(&cx.entity(), self.report(cx), self.metrics_target(), cx)
                {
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

#[derive(Clone)]
struct MetricsTarget {
    commands: WorkspaceCommands,
    instance: Option<String>,
}

impl MetricsTarget {
    fn eligible(local: bool, server: &ServerIdentity) -> bool {
        local && server.supports_server_diagnostics()
    }
}

impl PartialEq for MetricsTarget {
    fn eq(&self, other: &Self) -> bool {
        self.instance == other.instance && self.commands.same_connection(&other.commands)
    }
}

// Only the visible window gets the resource snapshot. Keep shared reports unchanged.
fn resource_rows(snapshot: &ServerDiagnostics) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let process = &snapshot.process;
    let queues = &snapshot.queues;
    let counts = &snapshot.counts;
    let mib = |bytes: u64| format!("{:.1} MiB", bytes as f64 / 1_048_576.);
    let kind = process.memory_kind.as_deref();
    if let Some(memory) = process.memory_bytes {
        let label = match kind {
            Some("phys_footprint") => "Physical footprint",
            Some("rss_anon") => "Anonymous, shared and swap",
            Some("private_commit") => "Private commit",
            Some("rss") => "Resident memory",
            _ => "Process memory",
        };
        rows.push((label, mib(memory)));
    }
    if let Some(rss) = process.rss_bytes
        && (kind != Some("rss") || process.memory_bytes.is_none())
    {
        rows.push(("Resident memory (RSS)", mib(rss)));
    }
    for (label, count) in [
        ("Threads", process.threads),
        ("Open files", process.open_files),
        ("Live sessions", counts.sessions),
        ("Server windows", counts.windows),
        ("Blocks", counts.blocks),
        ("Connected clients", counts.clients),
        ("Data streams", counts.data_streams),
        ("Queued events", queues.client_events),
    ] {
        if let Some(count) = count {
            rows.push((label, count.to_string()));
        }
    }
    if let Some(bytes) = queues.data_backlog_bytes {
        let size = match bytes {
            0..1024 => format!("{bytes} B"),
            1024..1_048_576 => format!("{:.1} KiB", bytes as f64 / 1024.),
            _ => mib(bytes),
        };
        rows.push(("Queued data", size));
    }
    rows
}

struct Diagnostics {
    source: EntityId,
    report: Report,
    focus: FocusHandle,
    target: Option<MetricsTarget>,
    resources: Vec<(&'static str, String)>,
    status: String,
    request: Option<gpui::Task<()>>,
}

impl Diagnostics {
    fn refresh(&mut self, target: Option<MetricsTarget>, cx: &mut Context<Self>) {
        self.request = None;
        self.resources.clear();
        self.status.clear();
        self.target.clone_from(&target);
        cx.notify();
        let Some(target) = target else { return };
        self.request = Some(cx.spawn(async move |view, cx| {
            let response = target.commands.server_diagnostics().await;
            let _ = view.update(cx, |view, cx| {
                view.request = None;
                match response {
                    Err(error) => view.status = format!("Could not load resources: {error}"),
                    Ok(snapshot)
                        if target.instance.is_some() && target.instance != snapshot.instance_id =>
                    {
                        view.status = "Server changed. Refresh to try again.".into();
                    }
                    Ok(snapshot) => {
                        view.resources = resource_rows(&snapshot);
                        if view.resources.is_empty() {
                            view.status = "Server returned no metrics".into();
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    fn open(
        source: &Entity<WorkspaceUi>,
        report: Report,
        target: Option<MetricsTarget>,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        let id = source.entity_id();
        if let Some(handle) = cx
            .windows()
            .into_iter()
            .filter_map(|w| w.downcast::<Self>())
            .find(|w| w.read(cx).is_ok_and(|view| view.source == id))
        {
            handle.update(cx, |view, window, cx| {
                view.report = report;
                view.refresh(target, cx);
                window.activate_window();
                cx.notify();
            })?;
            return Ok(());
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(560.), px(620.)), cx)),
            window_min_size: Some(size(px(400.), px(280.))),
            ..auxiliary::options()
        };
        cx.open_window(options, |window, cx| {
            window.set_window_title("Rexorz Diagnostics");
            cx.new(|cx: &mut Context<Self>| {
                let focus = cx.focus_handle();
                focus.focus(window);
                cx.observe(source, |view, workspace, cx| {
                    let report = workspace.read(cx).report(cx);
                    let target = workspace.read(cx).metrics_target();
                    if view.target != target {
                        view.refresh(target, cx);
                    }
                    if report != view.report {
                        view.report = report;
                        cx.notify();
                    }
                })
                .detach();
                cx.observe_release_in(source, window, |_, _, window, _| window.remove_window())
                    .detach();
                auxiliary::observe_theme(window, cx);
                let mut view = Self {
                    source: id,
                    report,
                    focus,
                    target: None,
                    resources: Vec::new(),
                    status: String::new(),
                    request: None,
                };
                view.refresh(target, cx);
                view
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
        let status = if self.request.is_some() {
            "Loading…"
        } else {
            &self.status
        };
        let metrics = self.target.as_ref().map(|_| ("Server resources", status));
        for (label, value) in version_rows
            .into_iter()
            .chain(metrics)
            .chain(self.resources.iter().map(|(k, v)| (*k, v.as_str())))
            .chain(self.target.as_ref().map(|_| ("Workspace", "")))
            .chain(self.report.details.iter().map(|(k, v)| (*k, v.as_str())))
        {
            let value = gpui::SharedString::from(value.to_owned());
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .py(px(5.))
                    .border_b_1()
                    .border_color(rgb(colors.line))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(colors.muted))
                            .when(matches!(label, "Server resources" | "Workspace"), |row| {
                                row.text_color(rgb(colors.text))
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .child(label),
                    )
                    .when(!value.is_empty(), |row| {
                        row.child(
                            div()
                                .id(label)
                                .min_w_0()
                                .truncate()
                                .child(value.clone())
                                .tooltip(move |window, cx| hint(value.clone(), window, cx)),
                        )
                    }),
            );
        }
        let mut buttons = div()
            .flex()
            .flex_shrink_0()
            .gap(px(8.))
            .justify_end()
            .px(px(16.))
            .py(px(10.))
            .border_t_1()
            .border_color(rgb(colors.line));
        if self.target.is_some() {
            buttons = buttons.child(
                div()
                    .id("refresh-server-resources")
                    .cursor_pointer()
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .text_color(rgb(colors.accent))
                    .hover(move |s| s.bg(rgb(colors.hover)))
                    .child("Refresh")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.refresh(view.target.clone(), cx);
                    })),
            );
        }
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
        auxiliary::frame(window, colors.background, colors.text)
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                let stroke = &event.keystroke;
                if stroke.modifiers.platform && stroke.key == "w" {
                    window.remove_window();
                    cx.stop_propagation();
                }
            })
            .child(auxiliary::titlebar(
                window,
                "Diagnostics",
                colors.text,
                colors.hover,
            ))
            .child(rows)
            .child(buttons)
            .children(window_resize_handles(window))
    }
}

#[cfg(test)]
mod tests {
    use super::{MetricsTarget, Report, ServerIdentity, WorkspaceState, resource_rows};
    use rex_api::workspace::ServerBuild;
    use serde_json::json;

    #[test]
    fn metrics_target_excludes_forwarded_nonlocal_and_unknown_transports() {
        let mut server = ServerIdentity {
            api_revision: 77,
            ..Default::default()
        };
        assert!(!MetricsTarget::eligible(true, &server));
        for transport in ["tcp", "tailscale", "pairing", "other"] {
            server.transport = Some(transport.into());
            assert!(!MetricsTarget::eligible(true, &server));
        }
        for transport in ["unix", "named_pipe"] {
            server.transport = Some(transport.into());
            assert!(MetricsTarget::eligible(true, &server));
            assert!(!MetricsTarget::eligible(false, &server));
        }
        server.api_revision -= 1;
        assert!(!MetricsTarget::eligible(true, &server));
    }

    #[test]
    fn resource_snapshot_uses_only_present_summary_fields() -> serde_json::Result<()> {
        let snapshot = serde_json::from_value(json!({
            "counts":{"blocks":3, "clients":2},
            "process":{"memory_bytes":1572864,"memory_kind":"rss_anon","rss_bytes":2097152,"threads":6},
            "queues":{"client_events":0, "data_backlog_bytes":1536},
            "clients":{"top":[{"name":"private client"}]}
        }))?;
        assert_eq!(
            resource_rows(&snapshot),
            [
                ("Anonymous, shared and swap", "1.5 MiB".into()),
                ("Resident memory (RSS)", "2.0 MiB".into()),
                ("Threads", "6".into()),
                ("Blocks", "3".into()),
                ("Connected clients", "2".into()),
                ("Queued events", "0".into()),
                ("Queued data", "1.5 KiB".into())
            ]
        );
        Ok(())
    }

    #[test]
    fn report_uses_selected_server_and_limits_shared_data() {
        let mut state = WorkspaceState::default();
        let keymap: rex_api::workspace::keymap::ClientKeymap = serde_json::from_value(json!({
            "bindings": [{"action": "private.keyboard.configuration", "keys": ["ctrl+g"]}]
        }))
        .unwrap();
        assert_eq!(keymap.bindings.len(), 1);
        state.keymap = Some(keymap.into());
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
