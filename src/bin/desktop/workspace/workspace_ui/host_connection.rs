use super::{
    ActivityChanged, Picker, Sheet, WorkspaceUi, activity, browser,
    connection_session::{ConnectionSession, SnapshotChange},
    floating, script_prompt,
    terminal_registry::{TerminalRegistry, WarmBudget},
};
use crate::{
    config::preferences::Preferences,
    workspace::hosts::{RemoteHost, RemoteHosts},
    workspace::workspace_worker::{
        WorkspaceCommands, WorkspaceStartup, WorkspaceUpdate, WorkspaceWorker,
    },
};
use gpui::{AppContext, BorrowAppContext, Context, Entity, Window};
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

mod attached;
pub(super) use attached::AttachedHosts;
use attached::{Disconnect, Selection};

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

#[derive(Default)]
pub(super) struct PaneRegistry {
    pub(super) detached: HashMap<String, gpui::WindowHandle<WorkspaceUi>>,
    pub(super) terminals: TerminalRegistry,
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
            self.pane_registry.terminals.session_changed();
        }
        change
    }

    pub(super) fn disconnected(&mut self, message: String) {
        self.session.disconnected(message);
        self.pane_registry.terminals.disconnected();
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

impl WorkspaceUi {
    pub(super) fn host_connections(&self) -> impl Iterator<Item = &HostConnection> {
        std::iter::once(&self.connection).chain(self.attached.iter())
    }

    pub(super) fn host_connection_mut(&mut self, id: HostId) -> Option<&mut HostConnection> {
        std::iter::once(&mut self.connection)
            .chain(self.attached.iter_mut())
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
        if new_window || !self.role.is_workspace() {
            return crate::open_workspace_window(socket, session, read_only, cx);
        }
        let lease = cx.global::<RemoteHosts>().lease(&socket);
        let canonical = lease
            .as_ref()
            .and_then(|remote| desktop_address(remote.endpoint()).ok());
        let existing = self.attached.matching(
            &self.connection.identity,
            &socket,
            canonical.as_deref(),
            read_only,
        );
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
        let id = self.attached.allocate_id();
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
        self.attached.attach(host);
        self.select_attached_host(id, window, cx);
        Ok(())
    }

    pub(super) fn select_attached_host(
        &mut self,
        id: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(selection) = self.attached.selection(id) {
            self.navigation_history.cancel_step();
            self.switch_attached_host(&selection, window, cx);
        }
    }

    pub(super) fn switch_attached_host(
        &mut self,
        selection: &Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        self.clear_browsers(window, cx);
        for (_, pane) in self.connection.pane_registry.terminals.iter() {
            pane.update(cx, |pane, cx| {
                pane.set_workspace_focus(false, window, cx);
                pane.set_tab_visible(false, cx);
            });
        }
        self.connection.activity.pause_clock();
        self.attached.activate(&mut self.connection, selection);
        self.prune_warm_hosts(cx);
        self.connection.session.keys.reset();
        self.connection.session.focused = None;
        self.appearance.tab_strip = Default::default();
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
        match self
            .attached
            .disconnect(&self.connection.identity, id, self.role.is_workspace())
        {
            Disconnect::Keep => return Ok(()),
            Disconnect::Remove => (),
            Disconnect::Activate(next) => self.select_attached_host(next, window, cx),
            Disconnect::OpenLocal => {
                let local = rex_api::endpoint::local_socket(None)
                    .ok()
                    .filter(|socket| *socket != self.connection.identity.socket);
                let Some(local) = local else {
                    window.remove_window();
                    return Ok(());
                };
                self.open_host_here(local, None, false, false, window, cx)?;
            }
            Disconnect::CloseWindow => {
                window.remove_window();
                return Ok(());
            }
        }
        if self.attached.remove(id) {
            self.update_activity(window, cx);
            cx.update_global::<ActivityChanged, _>(|_, _| ());
            cx.notify();
        }
        Ok(())
    }

    pub(super) fn refresh_all_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for host in self.attached.iter_mut() {
            activity::update_host_activity(host, None, window, cx);
        }
        self.update_activity(window, cx);
    }

    pub(super) fn prune_warm_hosts(&mut self, cx: &mut Context<Self>) {
        let mut budget = WarmBudget::new(
            cx.global::<Preferences>()
                .flag(rex_config::options::hosts::WARM_BACKGROUND_PANES),
        );
        for host in self.attached.iter_mut() {
            let view = host
                .session
                .state
                .as_ref()
                .and_then(|state| state.view.as_ref());
            let active = host
                .session
                .focus
                .warm_tab(view)
                .and_then(|id| view?.windows.iter().find(|tab| tab.window_id == id));
            host.pane_registry.terminals.keep_warm(
                host.session.focused.as_deref(),
                active,
                &mut budget,
                cx,
            );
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
            && self.role.is_workspace()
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
        let Some(host) = self.attached.iter_mut().find(|host| host.identity.id == id) else {
            return;
        };
        if matches!(
            &update,
            WorkspaceUpdate::Error(_) | WorkspaceUpdate::Disconnected(_)
        ) {
            self.navigation_history.cancel_host(id);
        }
        match update {
            WorkspaceUpdate::Connected { state, commands } => {
                host.session
                    .complete_connection(commands, state, cx.global::<Preferences>());
                host.activity.last_event = 0;
            }
            WorkspaceUpdate::Snapshot(state) => {
                host.pane_registry.terminals.background_snapshot(&state);
                host.port_forwards
                    .update(cx, |forwards, cx| forwards.reconcile_sources(&state, cx));
                host.apply_snapshot(state);
            }
            WorkspaceUpdate::FocusSettled { request } => {
                host.session.focus.settle(request);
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
                activity::notify_terminal_events(host, events, window, cx);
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
        activity::update_host_activity(host, None, window, cx);
        self.sync_activity_badge(window, cx);
        cx.notify();
    }
}
