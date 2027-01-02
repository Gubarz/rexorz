use super::{
    ActivityChanged, Picker, Sheet, WorkspaceUi, activity, browser,
    connection_session::{ConnectionSession, SnapshotChange},
    floating, script_prompt,
};
use crate::{
    config::preferences::Preferences,
    terminal::terminal_pane::TerminalPane,
    workspace::hosts::{RemoteHost, RemoteHosts},
    workspace::workspace_worker::{
        WorkspaceCommands, WorkspaceStartup, WorkspaceUpdate, WorkspaceWorker,
    },
};
use gpui::{App, AppContext, BorrowAppContext, Context, Entity, Window};
use rex_api::{
    prompt::{PromptAnswer, PromptEvent},
    workspace::{WorkspaceAction, WorkspaceState},
};
use rex_client::remote::hosts::desktop_address;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct HostId(pub u64);

pub(crate) struct HostConnection {
    pub(super) port_forwards: Entity<crate::workspace::forwards::Forwards>,
    pub(super) activity: activity::Activity,
    pub(super) pane_registry: PaneRegistry,
    pub(super) session: ConnectionSession,
    prompts: PromptQueue,
    pub(super) collapsed: bool,
    // The remote lease must outlive the worker and pane connections.
    pub(super) identity: HostIdentity,
}

pub(super) struct HostIdentity {
    pub(super) id: HostId,
    pub(super) canonical_key: String,
    pub(super) name: String,
    pub(super) socket: PathBuf,
    pub(super) read_only: bool,
    lease: Option<Rc<RemoteHost>>,
}

impl HostIdentity {
    pub(super) fn is_local(&self) -> bool {
        self.lease.is_none()
    }
}

pub(super) struct DetachedTabs {
    pub(super) parent: gpui::WindowHandle<WorkspaceUi>,
    pub(super) origin: HostId,
    pub(super) session: String,
    pub(super) tabs: HashSet<String>,
}

impl DetachedTabs {
    pub(super) fn register(&self, id: &str, child: gpui::WindowHandle<WorkspaceUi>, cx: &mut App) {
        let _ = self.parent.update(cx, |ui, window, cx| {
            if let Some(host) = ui.host_connection_mut(self.origin) {
                host.pane_registry.detached.insert(id.to_owned(), child);
            }
            if ui.connection.identity.id == self.origin {
                ui.reconcile(window, cx);
            }
            cx.notify();
        });
    }
}

#[derive(Default)]
pub(super) struct PaneRegistry {
    pub(super) detached_from: Option<DetachedTabs>,
    pub(super) detached: HashMap<String, gpui::WindowHandle<WorkspaceUi>>,
    pub(super) terminals: HashMap<String, Entity<TerminalPane>>,
    pub(super) output_watches:
        HashMap<String, HashMap<String, Arc<crate::terminal::worker::OutputWatch>>>,
    pub(super) recent_panes: VecDeque<String>,
    pub(super) saved_screens: VecDeque<(String, crate::terminal::grid::GridFrame)>,
    pub(super) pane_errors: HashMap<String, String>,
    pub(super) floating_restore: HashMap<String, floating::SnapRestore>,
    pub(super) manual_splits: HashSet<String>,
    pub(super) browsers: HashMap<String, Entity<browser::BrowserPane>>,
    pub(super) browser_titles: HashMap<String, String>,
}

#[derive(Default)]
struct PromptQueue {
    deferred: VecDeque<PromptEvent>,
    suspended: Option<(script_prompt::ScriptPrompt, Picker)>,
}

impl PromptQueue {
    fn defer(&mut self, event: PromptEvent, commands: Option<&WorkspaceCommands>) {
        if self.deferred.len() < 64 {
            self.deferred.push_back(event);
        } else if let PromptEvent::Requested(request) = event
            && let Some(commands) = commands
        {
            let _ = commands.reply_prompt(request.call_id, PromptAnswer::Cancel);
        }
    }

    fn clear(&mut self) {
        self.deferred.clear();
        self.suspended = None;
    }
}

impl HostConnection {
    pub(super) fn new(
        id: HostId,
        socket: PathBuf,
        read_only: bool,
        cx: &mut Context<WorkspaceUi>,
    ) -> Self {
        let lease = cx.global::<RemoteHosts>().lease(&socket);
        let canonical_key = lease
            .as_ref()
            .and_then(|remote| desktop_address(remote.endpoint()).ok())
            .unwrap_or_else(|| socket.to_string_lossy().into_owned());
        let name = crate::workspace::hosts::workspace_host(&socket, cx);
        let port_forwards =
            cx.new(|cx| crate::workspace::forwards::Forwards::new(socket.clone(), cx));
        cx.observe(&port_forwards, |_, _, cx| cx.notify()).detach();
        Self {
            port_forwards,
            activity: Default::default(),
            pane_registry: PaneRegistry::default(),
            session: ConnectionSession::default(),
            prompts: PromptQueue::default(),
            collapsed: false,
            identity: HostIdentity {
                id,
                socket,
                canonical_key,
                name,
                read_only,
                lease,
            },
        }
    }

    pub(super) fn apply_snapshot(&mut self, state: Arc<WorkspaceState>) -> SnapshotChange {
        let change = self.session.apply_snapshot(state);
        if change.session_changed {
            self.pane_registry.clear_history();
        }
        change
    }

    pub(super) fn disconnected(&mut self, message: String) {
        self.session.disconnected(message);
        self.pane_registry.clear_history();
        self.pane_registry.terminals.clear();
        self.pane_registry.output_watches.clear();
        self.pane_registry.browser_titles.clear();
    }

    pub(super) fn bind_worker(
        &mut self,
        result: anyhow::Result<WorkspaceStartup>,
        window: &mut Window,
        cx: &mut Context<WorkspaceUi>,
    ) {
        let (worker, updates) = match result {
            Ok(pair) => pair,
            Err(error) => {
                self.session.notice = Some(format!("{error:#}"));
                return;
            }
        };
        let id = self.identity.id;
        self.session.worker = Some(worker);
        self.session.update_task = Some(cx.spawn_in(window, async move |view, cx| {
            while let Ok(update) = updates.recv().await {
                if view
                    .update_in(cx, |ui, window, cx| {
                        ui.route_host_update(id, update, window, cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
}

impl PaneRegistry {
    fn clear_history(&mut self) {
        self.recent_panes.clear();
        self.saved_screens.clear();
        self.pane_errors.clear();
    }

    pub(super) fn prune_output_watches(
        &mut self,
        state: &WorkspaceState,
        live: impl Fn(&str) -> bool,
    ) {
        // Only the selected session has a complete live pane set.
        self.output_watches.retain(|session, watches| {
            if state
                .view
                .as_ref()
                .is_some_and(|v| &v.session_id == session)
            {
                watches.retain(|block, _| live(block));
            }
            !watches.is_empty() && state.sessions.iter().any(|s| &s.session_id == session)
        });
    }

    fn keep_panes(&mut self, session: &ConnectionSession, remaining: &mut usize, cx: &mut App) {
        let view = session.state.as_ref().and_then(|state| state.view.as_ref());
        let active = session
            .observer_tab
            .as_ref()
            .or_else(|| view.and_then(|view| view.active_window_id.as_ref()));
        let visible = view
            .into_iter()
            .flat_map(|view| &view.windows)
            .filter(|tab| Some(&tab.window_id) == active)
            .flat_map(|tab| &tab.layers)
            .flat_map(|layer| &layer.blocks)
            .map(|block| &block.block_id);
        let order = session
            .focused
            .iter()
            .chain(visible)
            .chain(self.recent_panes.iter())
            .chain(self.terminals.keys())
            .filter(|id| self.terminals.contains_key(*id))
            .cloned();
        let keep = warm_selection(order, remaining);
        self.terminals.retain(|id, pane| {
            if keep.contains(id) {
                return true;
            }
            if let Some(frame) = pane.read(cx).displayed_frame() {
                self.saved_screens.retain(|(saved, _)| saved != id);
                self.saved_screens
                    .push_front((id.clone(), frame.for_saved_screen()));
            }
            false
        });
        self.saved_screens.truncate(32);
        let mut cells = 0u64;
        self.saved_screens.retain(|(_, frame)| {
            let count = u64::from(frame.rows) * u64::from(frame.cols);
            if cells + count > 262_144 {
                return false;
            }
            cells += count;
            true
        });
    }
}

impl WorkspaceUi {
    pub(super) fn host_connections(&self) -> impl Iterator<Item = &HostConnection> {
        std::iter::once(&self.connection).chain(&self.hosts)
    }

    pub(super) fn host_connection_mut(&mut self, id: HostId) -> Option<&mut HostConnection> {
        std::iter::once(&mut self.connection)
            .chain(&mut self.hosts)
            .find(|host| host.identity.id == id)
    }

    pub(super) fn attached_host(&self, socket: &Path, read_only: bool) -> Option<HostId> {
        self.host_connections()
            .find(|host| host.identity.socket == socket && host.identity.read_only == read_only)
            .map(|host| host.identity.id)
    }

    pub(crate) fn open_host_here(
        &mut self,
        socket: PathBuf,
        session: Option<String>,
        read_only: bool,
        new_window: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        if new_window || self.pinned_tab.is_some() {
            return crate::open_workspace_window(socket, session, read_only, cx);
        }
        let lease = cx.global::<RemoteHosts>().lease(&socket);
        let canonical = lease
            .as_ref()
            .and_then(|remote| desktop_address(remote.endpoint()).ok());
        let existing = self
            .host_connections()
            .find(|host| {
                host.identity.read_only == read_only
                    && (host.identity.socket == socket
                        || canonical.as_ref() == Some(&host.identity.canonical_key))
            })
            .map(|host| host.identity.id);
        if let Some(id) = existing {
            self.select_attached_host(id, window, cx);
            if let Some(session) = session {
                if self.connection.session.commands.is_some() {
                    self.send(WorkspaceAction::SelectSession(session), cx);
                } else {
                    self.connection.session.select_on_connect = Some(session);
                }
            }
            return Ok(());
        }
        let id = HostId(self.next_host);
        self.next_host += 1;
        let launch = crate::workspace::workspace_worker::WorkspaceLaunch {
            preset: self.keybind_preset,
            autostart: false,
            remote: lease.is_some(),
            restore_session: super::restore::remote_session(window, canonical.as_deref(), cx),
            pinned_tab: None,
        };
        let work = WorkspaceWorker::start(socket.clone(), session, read_only, launch)?;
        let mut host = HostConnection::new(id, socket, read_only, cx);
        host.bind_worker(Ok(work), window, cx);
        self.hosts.push(host);
        self.select_attached_host(id, window, cx);
        Ok(())
    }

    pub(super) fn select_attached_host(
        &mut self,
        id: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_attached_host(id, false, window, cx);
    }

    pub(super) fn switch_attached_host(
        &mut self,
        id: HostId,
        restoring_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.hosts.iter().position(|host| host.identity.id == id) else {
            return;
        };
        if !restoring_history {
            self.navigation_history.cancel_step();
        }
        self.finish_divider(cx);
        self.finish_floating(cx);
        self.clear_drag_geometry();
        self.cancel_sidebar_drag(false);
        self.leave_previous_copy(None, cx);
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.kind == Sheet::Prompt)
        {
            self.connection.prompts.suspended = self.prompt.take().zip(self.picker.take());
        } else {
            self.close_sheet(window, cx);
        }
        self.picker = None;
        self.context_menu = None;
        self.prompt = None;
        if let Some(request) = self.external_call.take()
            && let Some(commands) = &self.connection.session.commands
        {
            let _ = commands.reply_perform(request.call_id, Err(("refused", "Switched hosts")));
        }
        self.clear_browsers(window, cx);
        for pane in self.connection.pane_registry.terminals.values() {
            pane.update(cx, |pane, cx| {
                pane.set_workspace_focus(false, window, cx);
                pane.set_tab_visible(false, cx);
            });
        }
        self.connection.activity.pause_clock();
        let mut next = self.hosts.remove(index);
        next.activity.follow_view(&self.connection.activity);
        let previous = std::mem::replace(&mut self.connection, next);
        self.hosts.insert(0, previous);
        self.prune_warm_hosts(cx);
        self.connection.session.keys.reset();
        self.connection.session.focused = None;
        self.appearance.last_tab_in_strip = None;
        self.appearance.tab_scroll.set_offset(Default::default());
        crate::config::shortcuts::KeymapSnapshot::remove(cx.entity_id(), cx);
        if let Some(snapshot) = self.connection.session.keys.snapshot() {
            crate::config::shortcuts::KeymapSnapshot::publish(cx.entity_id(), snapshot.clone(), cx);
        }
        crate::settings::update_workspace_target(self.settings_target(cx), cx);
        self.update_activity(window, cx);
        self.reconcile(window, cx);
        if let Some((prompt, picker)) = self.connection.prompts.suspended.take() {
            self.prompt = Some(prompt);
            self.picker = Some(picker);
        }
        for event in std::mem::take(&mut self.connection.prompts.deferred) {
            self.handle_script_prompt(event, window, cx);
        }
        self.focus_terminal(window, cx);
        self.record_navigation();
        cx.notify();
    }

    pub(super) fn disconnect_attached_host(
        &mut self,
        id: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.navigation_history.cancel_step();
        if self.hosts.is_empty() {
            if id != self.connection.identity.id || self.connection.identity.is_local() {
                return Ok(());
            }
            let local = rex_api::endpoint::local_socket(None)
                .ok()
                .filter(|socket| *socket != self.connection.identity.socket);
            let Some(local) = local.filter(|_| self.pinned_tab.is_none()) else {
                window.remove_window();
                return Ok(());
            };
            self.open_host_here(local, None, false, false, window, cx)?;
        }
        if id == self.connection.identity.id {
            self.select_attached_host(self.hosts[0].identity.id, window, cx);
        }
        if let Some(index) = self.hosts.iter().position(|host| host.identity.id == id) {
            drop(self.hosts.remove(index));
            self.update_activity(window, cx);
            cx.update_global::<ActivityChanged, _>(|_, _| ());
            cx.notify();
        }
        Ok(())
    }

    pub(super) fn prune_warm_hosts(&mut self, cx: &mut Context<Self>) {
        let mut remaining = if cx
            .global::<Preferences>()
            .flag(rex_config::options::hosts::WARM_BACKGROUND_PANES)
        {
            4
        } else {
            0
        };
        for host in &mut self.hosts {
            host.pane_registry
                .keep_panes(&host.session, &mut remaining, cx);
        }
    }

    fn route_host_update(
        &mut self,
        id: HostId,
        update: WorkspaceUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let duplicate = if let WorkspaceUpdate::Connected { state, .. } = &update
            && let Some(host) = self.host_connections().find(|host| host.identity.id == id)
            && let Some(lease) = &host.identity.lease
        {
            lease.host_id.replace(state.server.host_id.clone());
            state.server.instance_id.as_deref().and_then(|server| {
                self.host_connections()
                    .find(|other| {
                        other.identity.id != id
                            && other.identity.read_only == host.identity.read_only
                            && crate::workspace::hosts::same_endpoint_account(
                                &host.identity.canonical_key,
                                &other.identity.canonical_key,
                            )
                            && other
                                .session
                                .state
                                .as_ref()
                                .and_then(|s| s.server.instance_id.as_deref())
                                == Some(server)
                    })
                    .map(|other| (other.identity.id, other.identity.name.clone()))
            })
        } else {
            None
        };
        if let Some((existing, name)) = duplicate {
            if self.connection.identity.id == id {
                self.select_attached_host(existing, window, cx);
            }
            let _ = self.disconnect_attached_host(id, window, cx);
            self.connection_notice(Some(format!("Same server as {name}")), cx);
            return;
        }
        if let WorkspaceUpdate::Snapshot(next) = &update
            && self.pinned_tab.is_none()
            && cx
                .global::<Preferences>()
                .text(rex_config::options::appearance::LAST_TAB)
                == "close_session"
            && let Some(host) = self.host_connection_mut(id)
            && !host.identity.read_only
            && let (Some(previous), Some(commands)) = (&host.session.state, &host.session.commands)
        {
            for session in &next.sessions {
                let id = &session.session_id;
                if next
                    .session_view(id)
                    .is_some_and(|view| view.windows.is_empty())
                    && previous
                        .session_view(id)
                        .is_some_and(|view| !view.windows.is_empty())
                {
                    // Recheck the empty pane set on the worker in case a new tab arrived.
                    let close = rex_api::workspace::LayoutAction::CloseSession {
                        session: id.clone(),
                        confirmed: Some(HashSet::new()),
                    };
                    if let Err(error) = commands.send(WorkspaceAction::Layout(close)) {
                        host.session.notice = Some(error.to_string());
                    }
                }
            }
        }
        if self.connection.identity.id == id {
            self.apply_host_update(update, window, cx);
            return;
        }
        let Some(index) = self.hosts.iter().position(|host| host.identity.id == id) else {
            return;
        };
        if matches!(
            &update,
            WorkspaceUpdate::Error(_) | WorkspaceUpdate::Disconnected(_)
        ) {
            self.navigation_history.cancel_host(id);
        }
        let host = &mut self.hosts[index];
        match update {
            WorkspaceUpdate::Connected { state, commands } => {
                host.session
                    .complete_connection(commands, state, cx.global::<Preferences>());
                host.activity.last_event = 0;
            }
            WorkspaceUpdate::Snapshot(state) => {
                let active = state.view.as_ref();
                let live = |id: &str| {
                    active.is_some_and(|view| {
                        view.windows
                            .iter()
                            .flat_map(|tab| &tab.layers)
                            .flat_map(|layer| &layer.blocks)
                            .any(|pane| pane.block_id == id)
                    })
                };
                host.pane_registry.terminals.retain(|id, _| live(id));
                host.pane_registry.prune_output_watches(&state, live);
                host.port_forwards
                    .update(cx, |forwards, cx| forwards.reconcile_sources(&state, cx));
                host.apply_snapshot(state);
            }
            WorkspaceUpdate::FocusSettled { request } => {
                host.session.pending_focus.settle(request);
                return;
            }
            WorkspaceUpdate::Perform(request) => {
                if let Some(commands) = &host.session.commands {
                    let _ = commands.reply_perform(
                        request.call_id,
                        Err((
                            "refused",
                            "Activate the requesting host before running a desktop action",
                        )),
                    );
                }
                return;
            }
            WorkspaceUpdate::Prompt(event) => {
                host.prompts.defer(event, host.session.commands.as_ref());
                return;
            }
            WorkspaceUpdate::BlockEvents(events) => {
                cx.global::<crate::plugins::Plugins>()
                    .dispatch_block_events(host.identity.socket.clone(), events);
                return;
            }
            WorkspaceUpdate::Notifications(events) => {
                std::mem::swap(&mut self.connection, &mut self.hosts[index]);
                self.notify_terminal_events(events, window, cx);
                std::mem::swap(&mut self.connection, &mut self.hosts[index]);
                return;
            }
            WorkspaceUpdate::ConfigReloadFinished { call_id, outcome } => {
                host.session.config_reload_finished(call_id, outcome);
            }
            WorkspaceUpdate::Error(message) => host.session.notice = Some(message),
            WorkspaceUpdate::Disconnected(message) => {
                host.disconnected(message);
                host.prompts.clear();
                host.activity.disconnected(cx);
            }
            _ => return,
        }
        std::mem::swap(&mut self.connection, &mut self.hosts[index]);
        self.update_host_activity(false, window, cx);
        std::mem::swap(&mut self.connection, &mut self.hosts[index]);
        self.sync_activity_badge(window, cx);
        cx.notify();
    }
}

fn warm_selection<T: Eq + std::hash::Hash>(
    mut order: impl Iterator<Item = T>,
    remaining: &mut usize,
) -> HashSet<T> {
    let mut keep = HashSet::new();
    while *remaining > 0 {
        let Some(id) = order.next() else { break };
        if keep.insert(id) {
            *remaining -= 1;
        }
    }
    keep
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_prunes_blocks_only_in_the_selected_session() {
        let mut state = WorkspaceState::default();
        state.sessions = ["current", "other"]
            .map(|id| rex_api::workspace::SessionInfo {
                session_id: id.into(),
                label: String::new(),
            })
            .into();
        state.view = Some(
            serde_json::from_value(serde_json::json!({
                "session_id": "current", "revision": 1
            }))
            .unwrap(),
        );
        let mut panes = PaneRegistry::default();
        for session in ["current", "other", "removed"] {
            panes.output_watches.insert(
                session.into(),
                HashMap::from([
                    ("live".into(), Arc::default()),
                    ("unknown".into(), Arc::default()),
                ]),
            );
        }

        panes.prune_output_watches(&state, |id| id == "live");
        assert_eq!(panes.output_watches["current"].len(), 1);
        assert!(panes.output_watches["current"].contains_key("live"));
        assert_eq!(panes.output_watches["other"].len(), 2);
        assert!(!panes.output_watches.contains_key("removed"));
    }

    #[test]
    fn background_panes_use_one_budget_and_distinct_host_scopes() {
        let mut remaining = 4;
        let local = warm_selection(["same-id", "same-id", "second"].into_iter(), &mut remaining);
        let remote = warm_selection(["same-id", "third", "fourth"].into_iter(), &mut remaining);
        assert_eq!(local, HashSet::from(["same-id", "second"]));
        assert_eq!(remote, HashSet::from(["same-id", "third"]));
        assert_eq!(remaining, 0);
        assert!(warm_selection(["active"].into_iter(), &mut remaining).is_empty());
    }
}
