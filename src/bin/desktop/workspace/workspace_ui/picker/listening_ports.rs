//! Live per-pane inventory. A selection follows the listener through report updates.
use super::{
    Chrome, HostConnection, HostId, Picker, PortDialog, Sheet, WorkspaceUi, cycle, label,
    ports::Row,
};
use crate::workspace::{forward_link::ForwardLink, forwards::ForwardEndpoint};
use gpui::{
    App, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder, px, rgb,
};
use rex_api::{
    ports::listening::{self, ListeningPort, Reports, Status},
    workspace::{SessionView, WorkspaceBlock, WorkspaceWindow},
};
use tokio::{sync::watch, task::AbortHandle};
use uuid::Uuid;

const TERMINAL: &str = "com.superlogical.terminal";

pub(in crate::workspace::workspace_ui) struct PortsPicker {
    id: Uuid,
    host: HostId,
    session: String,
    preferred: Option<String>,
    targets: watch::Sender<Vec<String>>,
    reports: Reports,
    selected: Selection,
    error: Option<String>,
    _watch: Task<()>,
}

impl PartialEq for PortsPicker {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

struct Cancel(AbortHandle);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenOn {
    Local,
    Ssh,
}

impl OpenOn {
    fn label(self) -> &'static str {
        match self {
            Self::Local => "Open",
            Self::Ssh => "Forward & Open",
        }
    }
}

fn terminal_panes(view: &SessionView) -> impl Iterator<Item = (&WorkspaceWindow, &WorkspaceBlock)> {
    view.windows.iter().flat_map(|tab| {
        tab.layers
            .iter()
            .flat_map(|layer| &layer.blocks)
            .filter(|pane| pane.creator_name == TERMINAL)
            .map(move |pane| (tab, pane))
    })
}

fn targets(view: &SessionView, preferred: Option<&str>) -> Vec<String> {
    let mut ids: Vec<_> = terminal_panes(view)
        .map(|(_, pane)| &pane.block_id)
        .collect();
    if let Some(index) = ids.iter().position(|id| Some(id.as_str()) == preferred) {
        ids[..=index].rotate_right(1);
    }
    ids.into_iter()
        .take(listening::MAX_PANES)
        .cloned()
        .collect()
}

#[derive(Clone, PartialEq)]
pub(super) struct Listener {
    block: String,
    address: String,
}

enum Selection {
    First,
    Key(Listener),
    Empty,
}

impl Selection {
    fn index(&self, rows: &[(String, Row)]) -> Option<usize> {
        match self {
            Self::First => (!rows.is_empty()).then_some(0),
            Self::Key(key) => rows
                .iter()
                .position(|(_, row)| matches!(row, Row::Listener(current) if current == key)),
            Self::Empty => None,
        }
    }

    fn reconcile(&mut self, rows: &[(String, Row)]) {
        match self {
            Self::First => {
                if let Some((_, Row::Listener(key))) = rows.first() {
                    *self = Self::Key(key.clone());
                }
            }
            Self::Key(_) if self.index(rows).is_none() => *self = Self::Empty,
            _ => {}
        }
    }
}

impl HostConnection {
    pub(in super::super) fn listening_ports_available(&self, pane: Option<&str>) -> bool {
        self.session.commands.is_some()
            && self.session.state.as_ref().is_some_and(|state| {
                state.server.supports_listening_ports()
                    && state.view.as_ref().is_some_and(|view| {
                        terminal_panes(view)
                            .any(|(_, block)| pane.is_none_or(|id| block.block_id == id))
                    })
            })
    }

    fn listen_open_on(&self, cx: &App) -> Option<OpenOn> {
        let state = self.session.state.as_ref()?;
        match &self.port_forwards.read(cx).endpoint {
            ForwardEndpoint::Local(_) if state.server.same_account_server_peer => {
                Some(OpenOn::Local)
            }
            ForwardEndpoint::Ssh(tunnel)
                if !self.identity.read_only && tunnel.endpoint().starts_with("ssh://") =>
            {
                Some(OpenOn::Ssh)
            }
            _ => None,
        }
    }
}

impl WorkspaceUi {
    pub(in super::super) fn show_listening_ports(
        &mut self,
        preferred: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompt.is_some()
            || !self
                .connection
                .listening_ports_available(preferred.as_deref())
        {
            return;
        }
        let Some(view) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|state| state.view.as_ref())
        else {
            return;
        };
        let runtime = match crate::platform::runtime::shared() {
            Ok(runtime) => runtime,
            Err(error) => {
                self.connection_notice(Some(error.to_string()), cx);
                return;
            }
        };
        let host = self.connection.identity.id;
        let session = view.session_id.clone();
        let (targets, sources) = watch::channel(targets(view, preferred.as_deref()));
        let (updates, mut snapshots) = watch::channel(Reports::new());
        let socket = self.connection.identity.socket.clone();
        let watched_session = session.clone();
        let id = Uuid::new_v4();
        let worker = runtime.spawn(async move {
            listening::watch(&socket, &watched_session, sources, updates).await
        });
        let cancel = Cancel(worker.abort_handle());
        let task = cx.spawn_in(window, async move |view, cx| {
            let _cancel = cancel;
            while snapshots.changed().await.is_ok() {
                let snapshot = snapshots.borrow_and_update().clone();
                if view
                    .update_in(cx, |ui, _, cx| {
                        ui.replace_port_reports(id, snapshot, None, cx)
                    })
                    .is_err()
                {
                    return;
                }
            }
            let error = match worker.await {
                Ok(Ok(())) => return,
                Ok(Err(error)) => error.to_string(),
                Err(error) => error.to_string(),
            };
            let _ = view.update_in(cx, |ui, _, cx| {
                ui.replace_port_reports(id, Reports::new(), Some(error), cx);
            });
        });
        let ports = PortsPicker {
            id,
            host,
            session,
            preferred,
            targets,
            reports: Reports::new(),
            selected: Selection::First,
            error: None,
            _watch: task,
        };
        self.open_sheet(
            Sheet::Ports(PortDialog::Listening(Box::new(ports))),
            String::new(),
            window,
            cx,
        );
    }

    fn replace_port_reports(
        &mut self,
        id: Uuid,
        reports: Reports,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(Picker {
            kind: Sheet::Ports(PortDialog::Listening(ports)),
            field,
            ..
        }) = &mut self.picker
        else {
            return;
        };
        if ports.id != id || ports.listening_ports_scope(&self.connection).is_none() {
            return;
        }
        ports.reports = reports;
        ports.error = error;
        let rows = ports.listening_port_choices(field.text(), &self.connection);
        ports.selected.reconcile(&rows);
        cx.notify();
    }

    pub(super) fn use_selected_port(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(picker) = &self.picker
            && let Sheet::Ports(dialog @ PortDialog::Listening(_)) = &picker.kind
            && let Some(Row::Listener(key)) = dialog.submit(picker, &self.connection, cx)
        {
            self.use_listening_port(key, open, window, cx);
        }
    }

    pub(super) fn use_listening_port(
        &mut self,
        key: Listener,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Picker {
            kind: Sheet::Ports(PortDialog::Listening(ports)),
            field,
            ..
        }) = &self.picker
        else {
            return;
        };
        if !ports
            .listening_port_choices(field.text(), &self.connection)
            .iter()
            .any(|(_, row)| matches!(row, Row::Listener(current) if current == &key))
        {
            return;
        }
        let Some(port) = ports.listening_port(&key) else {
            return;
        };
        if !open {
            cx.write_to_clipboard(ClipboardItem::new_string(key.address));
            self.close_sheet(window, cx);
            return;
        }
        let Some((host, url)) = self
            .connection
            .listen_open_on(cx)
            .zip(port.loopback_url(port.suggests_https()))
        else {
            return;
        };
        let session = ports.session.clone();
        self.close_sheet(window, cx);
        match host {
            OpenOn::Local => cx.open_url(&url),
            OpenOn::Ssh => {
                if let Some(link) = ForwardLink::parse(&url) {
                    self.connection.port_forwards.update(cx, |forwards, cx| {
                        forwards.open_link(session, key.block, link, window, cx)
                    });
                }
            }
        }
    }
}

impl PortsPicker {
    pub(super) fn selected_index(&self, rows: &[(String, Row)]) -> Option<usize> {
        self.selected.index(rows)
    }

    fn listening_ports_scope<'a>(&self, connection: &'a HostConnection) -> Option<&'a SessionView> {
        let state = connection.session.state.as_ref()?;
        if connection.session.commands.is_none()
            || connection.identity.id != self.host
            || !state.server.supports_listening_ports()
        {
            return None;
        }
        state
            .view
            .as_ref()
            .filter(|view| view.session_id == self.session)
    }

    pub(super) fn sync_listening_ports(&self, connection: &HostConnection) -> bool {
        let Some(view) = self.listening_ports_scope(connection) else {
            return false;
        };
        let next = targets(view, self.preferred.as_deref());
        self.targets.send_if_modified(|current| {
            if current == &next {
                return false;
            }
            *current = next;
            true
        });
        true
    }

    pub(super) fn listening_port_choices(
        &self,
        query: &str,
        connection: &HostConnection,
    ) -> Vec<(String, Row)> {
        let Some(view) = self.listening_ports_scope(connection) else {
            return Vec::new();
        };
        let Some(state) = &connection.session.state else {
            return Vec::new();
        };
        let query = query.to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        let mut rows = Vec::new();
        let ids = self.targets.borrow();
        for id in ids.iter() {
            let Some((tab, pane)) = terminal_panes(view).find(|(_, pane)| pane.block_id == *id)
            else {
                continue;
            };
            let Some(report) = self.reports.get(id) else {
                continue;
            };
            let tab_label = label(&tab.label, "Tab");
            let pane_label = label(&state.pane_title(pane), "Terminal");
            for port in &report.ports {
                let address = port.bind_address();
                let title = port.process.as_ref().map_or_else(
                    || format!("{address} · {tab_label} / {pane_label}"),
                    |process| format!("{address} · {process} · {tab_label} / {pane_label}"),
                );
                if !terms.is_empty() {
                    let search = title.to_lowercase();
                    if !terms.iter().all(|term| search.contains(term)) {
                        continue;
                    }
                }
                rows.push((
                    title,
                    Row::Listener(Listener {
                        block: id.clone(),
                        address,
                    }),
                ));
            }
        }
        rows
    }

    fn listening_port(&self, key: &Listener) -> Option<&ListeningPort> {
        self.reports
            .get(&key.block)?
            .ports
            .iter()
            .find(|port| port.bind_address() == key.address)
    }

    pub(super) fn move_listening_port_selection(
        &mut self,
        up: bool,
        query: &str,
        connection: &HostConnection,
    ) -> Option<usize> {
        let mut rows = self.listening_port_choices(query, connection);
        if rows.is_empty() {
            return None;
        }
        let index = self
            .selected_index(&rows)
            .and_then(|index| cycle(index, rows.len(), up))
            .unwrap_or(if up { rows.len() - 1 } else { 0 });
        let (_, Row::Listener(key)) = rows.swap_remove(index) else {
            return None;
        };
        self.selected = Selection::Key(key);
        Some(index)
    }

    pub(super) fn reset_listening_port_selection(
        &mut self,
        query: &str,
        connection: &HostConnection,
    ) {
        self.selected = Selection::First;
        self.selected
            .reconcile(&self.listening_port_choices(query, connection));
    }

    pub(super) fn listening_ports_empty(&self) -> &str {
        if let Some(error) = &self.error {
            error
        } else if self.targets.borrow().is_empty() {
            "No terminal panes in this session"
        } else if self.reports.len() < self.targets.borrow().len() {
            "Reading listening ports…"
        } else if self
            .reports
            .values()
            .all(|report| report.status == Status::Unavailable)
        {
            "This server couldn’t report listening ports"
        } else if self.reports.values().any(|report| !report.ports.is_empty()) {
            "No matching listeners"
        } else {
            "No listening ports found"
        }
    }

    pub(super) fn listening_ports_footer(
        &self,
        connection: &HostConnection,
        selected: Option<&Row>,
        id: Uuid,
        color: Chrome,
        cx: &mut Context<WorkspaceUi>,
    ) -> gpui::AnyElement {
        let open = selected
            .and_then(|row| match row {
                Row::Listener(key) => self.listening_port(key),
                _ => None,
            })
            .filter(|port| port.loopback_url(false).is_some())
            .and(connection.listen_open_on(cx));
        let partial = self
            .reports
            .values()
            .any(|report| report.status != Status::Complete)
            || self
                .listening_ports_scope(connection)
                .is_some_and(|view| terminal_panes(view).nth(listening::MAX_PANES).is_some());
        div()
            .flex()
            .gap(px(8.))
            .items_center()
            .px(px(8.))
            .py(px(5.))
            .border_t_1()
            .border_color(rgb(color.line))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(color.muted))
                    .child(if partial {
                        format!("{} · Partial results", connection.identity.name)
                    } else {
                        connection.identity.name.clone()
                    }),
            )
            .when(selected.is_some(), |footer| {
                footer.child(
                    div()
                        .id("copy-listening-port")
                        .cursor_pointer()
                        .rounded(px(4.))
                        .hover(move |d| d.bg(rgb(color.hover)))
                        .px_2()
                        .py_1()
                        .child("Copy address")
                        .on_click(cx.listener(move |ui, _, window, cx| {
                            if ui.picker.as_ref().is_some_and(|p| p.id == id) {
                                ui.use_selected_port(false, window, cx);
                            }
                        })),
                )
            })
            .when_some(open, |footer, host| {
                footer.child(
                    div()
                        .id("open-listening-port")
                        .cursor_pointer()
                        .rounded(px(4.))
                        .bg(rgb(color.selected))
                        .hover(move |d| d.bg(rgb(color.hover)))
                        .px_2()
                        .py_1()
                        .child(host.label())
                        .on_click(cx.listener(move |ui, _, window, cx| {
                            if ui.picker.as_ref().is_some_and(|p| p.id == id) {
                                ui.use_selected_port(true, window, cx);
                            }
                        })),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Listener, Row, Selection};

    fn row(block: &str, address: &str) -> (String, Row) {
        let key = Listener {
            block: block.into(),
            address: address.into(),
        };
        (String::new(), Row::Listener(key))
    }

    #[test]
    fn live_inventory_preserves_listener_identity_across_reordering() {
        let mut selected = Selection::First;
        selected.reconcile(&[]);
        let mut rows = [row("a", "127.0.0.1:3000"), row("b", "127.0.0.1:5173")];
        selected.reconcile(&rows);
        rows.swap(0, 1);
        assert_eq!(selected.index(&rows), Some(1));
        selected.reconcile(&[row("b", "127.0.0.1:3000")]);
        assert_eq!(selected.index(&rows), None);
    }
}
