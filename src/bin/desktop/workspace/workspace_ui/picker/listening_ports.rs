use super::*;
use crate::{workspace::forward_link::ForwardLink, workspace::forwards::ForwardEndpoint};
use rex_api::{
    ports::listening::{self, ListeningPort, Reports, Status},
    workspace::SessionView,
};
use tokio::{sync::watch, task::AbortHandle};

const TERMINAL: &str = "com.superlogical.terminal";

pub(super) struct PortsPicker {
    host: HostId,
    session: String,
    preferred: Option<String>,
    targets: watch::Sender<Vec<String>>,
    reports: Reports,
    selected: Selection,
    error: Option<String>,
    _watch: gpui::Task<()>,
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

enum Selection {
    First,
    Key(Value),
    Empty,
}

impl Selection {
    fn index(&self, rows: &[Choice]) -> Option<usize> {
        match self {
            Self::First => (!rows.is_empty()).then_some(0),
            Self::Key(key) => rows.iter().position(|row| row.args == *key),
            Self::Empty => None,
        }
    }

    fn reconcile(&mut self, rows: &[Choice]) {
        match self.index(rows) {
            Some(index) => *self = Self::Key(rows[index].args.clone()),
            None if !matches!(self, Self::First) => *self = Self::Empty,
            None => (),
        }
    }
}

impl PortsPicker {
    pub(super) fn selected_index(&self, rows: &[Choice]) -> Option<usize> {
        self.selected.index(rows)
    }
}

impl WorkspaceUi {
    pub(in super::super) fn listening_ports_available(&self, pane: Option<&str>) -> bool {
        self.connection.session.commands.is_some()
            && self.connection.session.state.as_ref().is_some_and(|state| {
                state.server.supports_listening_ports()
                    && state.view.as_ref().is_some_and(|view| {
                        terminal_panes(view)
                            .any(|(_, block)| pane.is_none_or(|id| block.block_id == id))
                    })
            })
    }

    pub(in super::super) fn show_listening_ports(
        &mut self,
        preferred: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompt.is_some() || !self.listening_ports_available(preferred.as_deref()) {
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
        self.open_sheet(Sheet::ListeningPorts, String::new(), window, cx);
        let Some(picker) = &mut self.picker else {
            return;
        };
        let id = picker.id;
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
        picker.ports = Some(PortsPicker {
            host,
            session,
            preferred,
            targets,
            reports: Reports::new(),
            selected: Selection::First,
            error: None,
            _watch: task,
        });
    }

    fn listening_ports_scope(&self, ports: &PortsPicker) -> Option<&SessionView> {
        let state = self.connection.session.state.as_ref()?;
        if self.connection.session.commands.is_none()
            || self.connection.identity.id != ports.host
            || !state.server.supports_listening_ports()
        {
            return None;
        }
        state
            .view
            .as_ref()
            .filter(|view| view.session_id == ports.session)
    }

    pub(super) fn sync_listening_ports(&self, ports: &PortsPicker) -> bool {
        let Some(view) = self.listening_ports_scope(ports) else {
            return false;
        };
        let next = targets(view, ports.preferred.as_deref());
        ports.targets.send_if_modified(|current| {
            if current == &next {
                return false;
            }
            *current = next;
            true
        });
        true
    }

    fn replace_port_reports(
        &mut self,
        id: uuid::Uuid,
        reports: Reports,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(ports) = self
            .picker
            .as_ref()
            .filter(|picker| picker.id == id)
            .and_then(|picker| picker.ports.as_ref())
        else {
            return;
        };
        if self.listening_ports_scope(ports).is_none() {
            return;
        }
        if let Some(ports) = self
            .picker
            .as_mut()
            .and_then(|picker| picker.ports.as_mut())
        {
            ports.reports = reports;
            ports.error = error;
        }
        let next = self.choices(cx);
        if let Some(picker) = &mut self.picker
            && let Some(ports) = &mut picker.ports
        {
            ports.selected.reconcile(&next);
        }
        cx.notify();
    }

    pub(super) fn listening_port_choices(&self, ports: &PortsPicker) -> Vec<Choice> {
        let Some(view) = self.listening_ports_scope(ports) else {
            return Vec::new();
        };
        let Some(state) = &self.connection.session.state else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        let ids = ports.targets.borrow();
        for id in ids.iter() {
            let Some((tab, pane)) = terminal_panes(view).find(|(_, pane)| pane.block_id == *id)
            else {
                continue;
            };
            let Some(report) = ports.reports.get(id) else {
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
                rows.push(Choice {
                    title,
                    action: String::new(),
                    args: json!({"block":id,"address":address}),
                });
            }
        }
        rows
    }

    fn listen_open_on(&self, cx: &gpui::App) -> Option<OpenOn> {
        let state = self.connection.session.state.as_ref()?;
        match &self.connection.port_forwards.read(cx).endpoint {
            ForwardEndpoint::Local(_) if state.server.same_account_server_peer => {
                Some(OpenOn::Local)
            }
            ForwardEndpoint::Ssh(tunnel)
                if !self.connection.identity.read_only
                    && tunnel.endpoint().starts_with("ssh://") =>
            {
                Some(OpenOn::Ssh)
            }
            _ => None,
        }
    }

    fn listening_port<'a>(
        ports: &'a PortsPicker,
        row: &Choice,
    ) -> Option<(&'a ListeningPort, String)> {
        let block = row.args["block"].as_str()?;
        let address = row.args["address"].as_str()?;
        let port = ports
            .reports
            .get(block)?
            .ports
            .iter()
            .find(|port| port.bind_address() == address)?;
        Some((port, block.to_owned()))
    }

    pub(super) fn use_selected_port(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ports) = self
            .picker
            .as_ref()
            .and_then(|picker| picker.ports.as_ref())
        else {
            return;
        };
        let rows = self.choices(cx);
        if let Some(row) = ports
            .selected_index(&rows)
            .and_then(|index| rows.get(index))
        {
            self.use_listening_port(row, open, window, cx);
        }
    }

    pub(super) fn move_listening_port_selection(&mut self, up: bool, cx: &mut Context<Self>) {
        let rows = self.choices(cx);
        if rows.is_empty() {
            return;
        }
        if let Some(picker) = &mut self.picker
            && let Some(ports) = &mut picker.ports
        {
            let index = ports
                .selected_index(&rows)
                .and_then(|index| cycle(index, rows.len(), up))
                .unwrap_or(if up { rows.len() - 1 } else { 0 });
            ports.selected = Selection::Key(rows[index].args.clone());
            picker.scroll.scroll_to_item(index);
            cx.notify();
        }
    }

    pub(super) fn reset_listening_port_selection(&mut self, cx: &gpui::App) {
        let rows = self.choices(cx);
        if let Some(ports) = self
            .picker
            .as_mut()
            .and_then(|picker| picker.ports.as_mut())
        {
            ports.selected = Selection::First;
            ports.selected.reconcile(&rows);
        }
    }

    pub(super) fn use_listening_port(
        &mut self,
        row: &Choice,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ports) = self
            .picker
            .as_ref()
            .and_then(|picker| picker.ports.as_ref())
        else {
            return;
        };
        if !self
            .choices(cx)
            .iter()
            .any(|current| current.args == row.args)
        {
            return;
        }
        let Some((port, block)) = Self::listening_port(ports, row) else {
            return;
        };
        if !open {
            cx.write_to_clipboard(ClipboardItem::new_string(port.bind_address()));
            self.close_sheet(window, cx);
            return;
        }
        let Some((host, url)) = self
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
                        forwards.open_link(session, block, link, window, cx)
                    });
                }
            }
        }
    }

    pub(super) fn listening_ports_empty(ports: &PortsPicker) -> &str {
        if let Some(error) = &ports.error {
            error
        } else if ports.targets.borrow().is_empty() {
            "No terminal panes in this session"
        } else if ports.reports.len() < ports.targets.borrow().len() {
            "Reading listening ports…"
        } else if ports
            .reports
            .values()
            .all(|report| report.status == Status::Unavailable)
        {
            "This server couldn’t report listening ports"
        } else if ports
            .reports
            .values()
            .any(|report| !report.ports.is_empty())
        {
            "No matching listeners"
        } else {
            "No listening ports found"
        }
    }

    pub(super) fn listening_ports_footer(
        &self,
        ports: &PortsPicker,
        selected: Option<&Choice>,
        color: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let open = selected
            .and_then(|row| Self::listening_port(ports, row))
            .filter(|(port, _)| port.loopback_url(false).is_some())
            .and(self.listen_open_on(cx));
        let partial = ports
            .reports
            .values()
            .any(|report| report.status != Status::Complete)
            || self
                .listening_ports_scope(ports)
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
                        format!("{} · Partial results", self.connection.identity.name)
                    } else {
                        self.connection.identity.name.clone()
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
                        .on_click(
                            cx.listener(|ui, _, window, cx| {
                                ui.use_selected_port(false, window, cx)
                            }),
                        ),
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
                        .on_click(
                            cx.listener(|ui, _, window, cx| ui.use_selected_port(true, window, cx)),
                        ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_inventory_preserves_listener_identity_across_reordering() {
        let row = |block, address| Choice {
            title: String::new(),
            action: String::new(),
            args: json!({"block":block,"address":address}),
        };
        let first = row("a", "127.0.0.1:3000");
        let second = row("b", "127.0.0.1:5173");
        let replacement = row("a", "127.0.0.1:5173");
        let mut selected = Selection::Key(second.args.clone());
        assert_eq!(selected.index(&[second.clone(), first.clone()]), Some(0));
        assert_eq!(selected.index(&[replacement.clone(), first]), None);
        selected.reconcile(&[replacement]);
        assert_eq!(selected.index(&[second]), None);
    }
}
