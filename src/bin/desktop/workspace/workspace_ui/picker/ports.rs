//! Explicit local forwarding choices and their input stages.
use super::{
    Caller, Chrome, HostConnection, Picker, Sheet, WorkspaceUi, choice_list, choice_row,
    listening_ports::{Listener, PortsPicker},
};
use crate::workspace::forwards::ForwardWindows;
use gpui::{
    AnyElement, App, Context, EntityId, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, rgb,
};
use rex_api::workspace::action::ActionOrigin;
use rex_client::remote::operations::SessionForward;
use rex_commands::{
    Command,
    host::{ForwardCommand, HostCommand},
};
use std::cell::Cell;
use uuid::Uuid;

#[derive(PartialEq)]
pub(in crate::workspace::workspace_ui) enum PortDialog {
    Forward,
    Close,
    Listening(Box<PortsPicker>),
    Target,
    Socket { remote: bool },
}

pub(super) enum Row {
    Command(HostCommand),
    Listener(Listener),
    Socket { remote: bool },
    Session(SessionForward),
    Close(Close),
}

pub(super) enum Close {
    Url(EntityId, String),
    Session(EntityId, Uuid),
    All,
}

impl Close {
    fn apply(&self, cx: &mut App) {
        for (_, owner) in ForwardWindows::all(cx) {
            match self {
                Self::All => owner.update(cx, |registry, cx| {
                    registry.close_selected(true, None, None, cx)
                }),
                Self::Url(id, url) if *id == owner.entity_id() => owner
                    .update(cx, |registry, cx| {
                        registry.close_selected(false, Some(url), None, cx)
                    }),
                Self::Session(id, key) if *id == owner.entity_id() => owner
                    .update(cx, |registry, cx| {
                        registry.close_selected(false, None, Some(*key), cx)
                    }),
                _ => {}
            }
        }
    }
}

fn close_rows(cx: &App) -> Vec<(String, Row)> {
    let mut rows = Vec::new();
    for (label, owner) in ForwardWindows::all(cx) {
        let id = owner.entity_id();
        let registry = owner.read(cx);
        rows.extend(registry.iter().map(|forward| {
            (
                format!("{label} · {} → {}", forward.url, forward.target),
                Row::Close(Close::Url(id, forward.url.clone())),
            )
        }));
        rows.extend(registry.session_forwards.iter().map(|(key, (name, _))| {
            (
                format!("{label} · {name}"),
                Row::Close(Close::Session(id, *key)),
            )
        }));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    if rows.len() > 1 {
        rows.push(("Close All Port Forwards".into(), Row::Close(Close::All)));
    }
    rows
}

fn forward_rows(connection: &HostConnection, cx: &App) -> Vec<(String, Row)> {
    let mut rows = vec![(
        "Forward a port…".into(),
        Row::Command(HostCommand::Forward(ForwardCommand::New)),
    )];
    if let Some(state) = &connection.session.state {
        let windows_server = state
            .server
            .build
            .as_ref()
            .is_some_and(|build| build.platform.starts_with("windows"));
        if cfg!(unix) && !windows_server && state.server.supports_ssh_agent_forwarding() {
            rows.push((
                "Forward SSH agent to this session".into(),
                Row::Session(SessionForward::SshAgent(None)),
            ));
        }
        if (cfg!(unix) || !windows_server) && state.server.supports_socket_forwarding() {
            rows.push((
                "Listen on this machine (port or socket)…".into(),
                Row::Socket { remote: false },
            ));
            rows.push((
                "Listen on the server (port or socket)…".into(),
                Row::Socket { remote: true },
            ));
        }
    }
    let owner = connection.port_forwards.entity_id();
    let forwards = connection.port_forwards.read(cx);
    rows.extend(forwards.session_forwards.iter().map(|(id, (name, _))| {
        (
            format!("Stop forwarding {name}"),
            Row::Close(Close::Session(owner, *id)),
        )
    }));
    if connection.listening_ports_available(None) {
        rows.push((
            "Show Listening Ports…".into(),
            Row::Command(HostCommand::ListeningPorts),
        ));
    }
    rows.extend(forwards.iter().map(|forward| {
        (
            format!("Stop forwarding {} to {}", forward.url, forward.target),
            Row::Command(HostCommand::Forward(ForwardCommand::Close(Some(
                forward.url.clone(),
            )))),
        )
    }));
    rows
}

impl PortDialog {
    pub(super) fn hint(&self) -> &'static str {
        match self {
            Self::Forward => "Forward Port…",
            Self::Close => "Close Port Forward…",
            Self::Listening(_) => "Find a listening port…",
            Self::Target => "Port or host:port on the server",
            Self::Socket { remote: false } => {
                "Local listener:server target (e.g. 8080:/run/app.sock)"
            }
            Self::Socket { remote: true } => {
                "Server listener:local target (e.g. ~/app.sock:localhost:3000)"
            }
        }
    }

    pub(super) fn sync(&self, connection: &HostConnection, session: Option<&str>) -> bool {
        match self {
            Self::Listening(ports) => ports.sync_listening_ports(connection),
            Self::Socket { .. } | Self::Forward => {
                connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|state| state.view.as_ref())
                    .map(|view| view.session_id.as_str())
                    == session
            }
            Self::Close | Self::Target => true,
        }
    }

    pub(super) fn is_list(&self) -> bool {
        matches!(self, Self::Listening(_) | Self::Forward | Self::Close)
    }

    pub(super) fn rows(
        &self,
        query: &str,
        connection: &HostConnection,
        cx: &App,
    ) -> Vec<(String, Row)> {
        let mut rows = match self {
            Self::Close => close_rows(cx),
            Self::Forward => forward_rows(connection, cx),
            Self::Listening(ports) => return ports.listening_port_choices(query, connection),
            Self::Socket { .. } | Self::Target => return Vec::new(),
        };
        let query = query.to_lowercase();
        rows.retain(|(title, _)| title.to_lowercase().contains(&query));
        rows
    }

    fn input(&self, query: &str) -> Option<Row> {
        let text = query.trim();
        if text.is_empty() {
            return None;
        }
        Some(match self {
            Self::Target => Row::Command(HostCommand::Forward(ForwardCommand::Open {
                target: Some(text.into()),
                local_port: Ok(None),
            })),
            Self::Socket { remote: true } => Row::Session(SessionForward::Remote(text.into())),
            Self::Socket { remote: false } => Row::Session(SessionForward::Local(text.into())),
            _ => return None,
        })
    }

    pub(super) fn submit(
        &self,
        picker: &Picker,
        connection: &HostConnection,
        cx: &App,
    ) -> Option<Row> {
        if !self.is_list() {
            return self.input(picker.field.text());
        }
        let rows = self.rows(picker.field.text(), connection, cx);
        let index = match self {
            Self::Listening(ports) => ports.selected_index(&rows)?,
            _ => picker.chosen,
        };
        rows.into_iter().nth(index).map(|(_, row)| row)
    }

    pub(super) fn content(
        &self,
        picker: &Picker,
        connection: &HostConnection,
        c: Chrome,
        cx: &mut Context<WorkspaceUi>,
    ) -> AnyElement {
        let rows = self.rows(picker.field.text(), connection, cx);
        let mut list = choice_list(&picker.scroll);
        if rows.is_empty() {
            let message = match self {
                Self::Listening(ports) => ports.listening_ports_empty(),
                _ => "No matches",
            };
            list = list.child(
                div()
                    .p_2()
                    .text_color(rgb(c.muted))
                    .child(message.to_owned()),
            );
        }
        let (selected, footer) = match self {
            Self::Listening(ports) => {
                let selected = ports.selected_index(&rows);
                let row = selected.and_then(|i| rows.get(i)).map(|(_, row)| row);
                (
                    selected,
                    Some(ports.listening_ports_footer(connection, row, picker.id, c, cx)),
                )
            }
            _ => (Some(picker.chosen), None),
        };
        let id = picker.id;
        for (i, (title, row)) in rows.into_iter().enumerate() {
            let row = Cell::new(Some(row));
            list = list.child(
                choice_row(i, Some(i) == selected, c)
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .on_click(cx.listener(move |ui, _, window, cx| {
                        if ui.picker.as_ref().is_some_and(|p| p.id == id)
                            && let Some(row) = row.take()
                        {
                            ui.choose_port(row, window, cx);
                        }
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .child(list)
            .when_some(footer, |body, footer| body.child(footer))
            .into_any_element()
    }
}

impl WorkspaceUi {
    pub(super) fn choose_port(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        match row {
            Row::Listener(listener) => self.use_listening_port(listener, false, window, cx),
            Row::Socket { remote } => self.open_sheet(
                Sheet::Ports(PortDialog::Socket { remote }),
                String::new(),
                window,
                cx,
            ),
            Row::Session(forward) => {
                self.close_sheet(window, cx);
                self.start_session_forward(forward, cx);
            }
            Row::Close(target) => {
                self.close_sheet(window, cx);
                target.apply(cx);
            }
            Row::Command(command) => {
                self.close_sheet(window, cx);
                self.perform_command(
                    Command::Host(command),
                    ActionOrigin::Palette,
                    Caller::Local,
                    window,
                    cx,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ForwardCommand, HostCommand, PortDialog, Row, SessionForward};

    #[test]
    fn forward_target_uses_the_default_local_port_without_accepting_empty_input() {
        assert!(PortDialog::Target.input("   ").is_none());
        assert!(matches!(
            PortDialog::Target.input(" example.org:1234 "),
            Some(Row::Command(HostCommand::Forward(ForwardCommand::Open { target: Some(target), local_port: Ok(None) })))
                if target == "example.org:1234"
        ));
    }

    #[test]
    fn socket_directions_are_distinct_and_require_an_explicit_choice() {
        let local = PortDialog::Socket { remote: false };
        let remote = PortDialog::Socket { remote: true };
        let spec = "8080:/run/app.sock";
        assert!(
            matches!(local.input(spec), Some(Row::Session(SessionForward::Local(value))) if value == spec)
        );
        assert!(
            matches!(remote.input(spec), Some(Row::Session(SessionForward::Remote(value))) if value == spec)
        );
        assert!(PortDialog::Forward.input(spec).is_none());
        assert!(PortDialog::Close.input(spec).is_none());
        assert!(remote.input("  ").is_none());
    }
}
