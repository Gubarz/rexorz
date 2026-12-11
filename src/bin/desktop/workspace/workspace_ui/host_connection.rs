use super::*;
use crate::workspace::hosts::{RemoteHost, RemoteHosts, workspace_host};
use gpui::{App, Task};
use rex_api::prompt::{PromptAnswer, PromptEvent};
use rex_client::remote::hosts::desktop_address;
use std::{
    ops::{Deref, DerefMut},
    path::Path,
    rc::Rc,
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct HostId(pub u64);

pub(crate) struct HostConnection {
    pub(super) id: HostId,
    pub(super) canonical_key: String,
    pub(super) host: String,
    pub(super) socket: PathBuf,
    pub(super) read_only: bool,
    pub(super) local_connection: bool,
    pub(super) port_forwards: Entity<crate::workspace::forwards::Forwards>,
    pub(super) detached: HashMap<String, gpui::WindowHandle<WorkspaceUi>>,
    pub(super) activity: activity::Activity,
    pub(super) tab_selection: tab_groups::Selection,
    pub(super) state: Option<WorkspaceState>,
    pub(super) panes: HashMap<String, Entity<TerminalPane>>,
    pub(super) output_watches:
        HashMap<String, HashMap<String, Arc<crate::terminal::worker::OutputWatch>>>,
    pub(super) recent_panes: VecDeque<String>,
    pub(super) saved_screens: VecDeque<(String, crate::terminal::grid::GridFrame)>,
    pub(super) pane_errors: HashMap<String, String>,
    pub(super) pending_focus: PendingFocus,
    pub(super) observer_tab: Option<String>,
    pub(super) observer_pane: Option<String>,
    pub(super) focused: Option<String>,
    pub(super) worker: Option<WorkspaceWorker>,
    pub(super) commands: Option<WorkspaceCommands>,
    pub(super) notice: Option<String>,
    pub(super) keys: WorkspaceKeymap,
    pub(super) floating_restore: HashMap<String, floating::SnapRestore>,
    pub(super) manual_splits: HashSet<String>,
    pub(super) browsers: HashMap<String, Entity<browser::BrowserPane>>,
    pub(super) browser_titles: HashMap<String, String>,
    pub(super) collapsed: bool,
    select_on_connect: Option<String>,
    pending_defaults: Option<KeybindPreset>,
    pending_shortcuts: Option<Value>,
    deferred_prompts: VecDeque<PromptEvent>,
    suspended_prompt: Option<(script_prompt::ScriptPrompt, Picker)>,
    update_task: Option<Task<()>>,
    _lease: Option<Rc<RemoteHost>>,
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
        let host = workspace_host(&socket, cx);
        let port_forwards =
            cx.new(|cx| crate::workspace::forwards::Forwards::new(socket.clone(), cx));
        cx.observe(&port_forwards, |_, _, cx| cx.notify()).detach();
        Self {
            id,
            socket,
            canonical_key,
            host,
            read_only,
            port_forwards,
            local_connection: lease.is_none(),
            detached: HashMap::new(),
            activity: Default::default(),
            tab_selection: Default::default(),
            state: None,
            panes: HashMap::new(),
            output_watches: HashMap::new(),
            recent_panes: VecDeque::new(),
            saved_screens: VecDeque::new(),
            pane_errors: HashMap::new(),
            pending_focus: Default::default(),
            observer_tab: None,
            observer_pane: None,
            worker: None,
            commands: None,
            notice: None,
            focused: None,
            keys: Default::default(),
            floating_restore: HashMap::new(),
            manual_splits: HashSet::new(),
            browsers: HashMap::new(),
            browser_titles: HashMap::new(),
            collapsed: false,
            select_on_connect: None,
            pending_defaults: None,
            pending_shortcuts: None,
            deferred_prompts: VecDeque::new(),
            suspended_prompt: None,
            update_task: None,
            _lease: lease,
        }
    }

    pub(super) fn complete_connection(&mut self, commands: WorkspaceCommands, cx: &App) {
        commands.set_undo_close_seconds(cx.global::<Preferences>().undo_close_seconds());
        if let Some(session) = self.select_on_connect.take() {
            let _ = commands.send(WorkspaceAction::SelectSession(session));
        }
        self.commands = Some(commands);
        if let Some(preset) = self.pending_defaults.take() {
            self.apply_defaults(preset);
        }
        if let Some(overrides) = self.pending_shortcuts.take() {
            self.apply_shortcuts(overrides);
        }
    }

    pub(super) fn apply_defaults(&mut self, preset: KeybindPreset) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(WorkspaceAction::Layout(
                rex_api::workspace::LayoutAction::ApplyKeymapDefaults(
                    crate::workspace::workspace_keys::keymap_defaults(preset),
                ),
            ));
        } else {
            self.pending_defaults = Some(preset);
        }
    }

    pub(super) fn apply_shortcuts(&mut self, overrides: Value) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(WorkspaceAction::Layout(
                rex_api::workspace::LayoutAction::ApplyShortcuts(overrides),
            ));
        } else {
            self.pending_shortcuts = Some(overrides);
        }
    }

    pub(super) fn bind_worker(
        &mut self,
        result: anyhow::Result<crate::workspace::workspace_worker::WorkspaceStartup>,
        window: &mut Window,
        cx: &mut Context<WorkspaceUi>,
    ) {
        let (worker, updates) = match result {
            Ok(pair) => pair,
            Err(error) => {
                self.notice = Some(format!("{error:#}"));
                return;
            }
        };
        let id = self.id;
        self.worker = Some(worker);
        self.update_task = Some(cx.spawn_in(window, async move |view, cx| {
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

    fn keep_panes(&mut self, remaining: &mut usize, cx: &mut App) {
        let view = self.state.as_ref().and_then(|state| state.view.as_ref());
        let active = self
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
        let order = self
            .focused
            .iter()
            .chain(visible)
            .chain(self.recent_panes.iter())
            .chain(self.panes.keys())
            .filter(|id| self.panes.contains_key(*id))
            .cloned();
        let keep = warm_selection(order, remaining);
        self.panes.retain(|id, pane| {
            if keep.contains(id) {
                return true;
            }
            if let Some(frame) = pane.read(cx).displayed_frame() {
                self.saved_screens.retain(|(saved, _)| saved != id);
                self.saved_screens.push_front((id.clone(), frame.clone()));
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

impl Deref for WorkspaceUi {
    type Target = HostConnection;
    fn deref(&self) -> &Self::Target {
        &self.connection
    }
}

impl DerefMut for WorkspaceUi {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.connection
    }
}

impl WorkspaceUi {
    pub(super) fn host_connections(&self) -> impl Iterator<Item = &HostConnection> {
        std::iter::once(&self.connection).chain(&self.hosts)
    }

    pub(super) fn host_connection_mut(&mut self, id: HostId) -> Option<&mut HostConnection> {
        std::iter::once(&mut self.connection)
            .chain(&mut self.hosts)
            .find(|host| host.id == id)
    }

    pub(super) fn attached_host(&self, socket: &Path, read_only: bool) -> Option<HostId> {
        self.host_connections()
            .find(|host| host.socket == socket && host.read_only == read_only)
            .map(|host| host.id)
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
                host.read_only == read_only
                    && (host.socket == socket || canonical.as_ref() == Some(&host.canonical_key))
            })
            .map(|host| host.id);
        if let Some(id) = existing {
            self.select_attached_host(id, window, cx);
            if let Some(session) = session {
                if self.commands.is_some() {
                    self.send(WorkspaceAction::SelectSession(session), cx);
                } else {
                    self.connection.select_on_connect = Some(session);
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
        let Some(index) = self.hosts.iter().position(|host| host.id == id) else {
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
            self.connection.suspended_prompt = self.prompt.take().zip(self.picker.take());
        } else {
            self.close_sheet(window, cx);
        }
        self.picker = None;
        self.context_menu = None;
        self.prompt = None;
        if let Some(request) = self.external_call.take()
            && let Some(commands) = &self.connection.commands
        {
            let _ = commands.reply_perform(request.call_id, Err(("refused", "Switched hosts")));
        }
        self.clear_browsers(window, cx);
        for pane in self.connection.panes.values() {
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
        self.connection.keys.reset();
        self.connection.focused = None;
        self.appearance.last_tab_in_strip = None;
        self.appearance.tab_scroll.set_offset(Default::default());
        crate::config::shortcuts::KeymapSnapshot::remove(cx.entity_id(), cx);
        if let Some(snapshot) = self.keys.snapshot() {
            crate::config::shortcuts::KeymapSnapshot::publish(cx.entity_id(), snapshot.clone(), cx);
        }
        crate::settings::update_workspace_target(self.settings_target(cx), cx);
        self.update_activity(window, cx);
        self.reconcile(window, cx);
        if let Some((prompt, picker)) = self.connection.suspended_prompt.take() {
            self.prompt = Some(prompt);
            self.picker = Some(picker);
        }
        for event in std::mem::take(&mut self.connection.deferred_prompts) {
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
            if id != self.connection.id || self.local_connection {
                return Ok(());
            }
            let local = rex_api::endpoint::local_socket(None)
                .ok()
                .filter(|socket| *socket != self.socket);
            let Some(local) = local.filter(|_| self.pinned_tab.is_none()) else {
                window.remove_window();
                return Ok(());
            };
            self.open_host_here(local, None, false, false, window, cx)?;
        }
        if id == self.connection.id {
            self.select_attached_host(self.hosts[0].id, window, cx);
        }
        if let Some(index) = self.hosts.iter().position(|host| host.id == id) {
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
            .flag(crate::settings::options::hosts::WARM_BACKGROUND_PANES)
        {
            4
        } else {
            0
        };
        for host in &mut self.hosts {
            host.keep_panes(&mut remaining, cx);
        }
    }

    fn route_host_update(
        &mut self,
        id: HostId,
        update: WorkspaceUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.connection.id == id {
            self.apply_host_update(update, window, cx);
            return;
        }
        let Some(index) = self.hosts.iter().position(|host| host.id == id) else {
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
                host.complete_connection(commands, cx);
                host.activity.last_event = 0;
                host.keys.update(&state.keymap);
                host.state = Some(state);
                host.notice = None;
            }
            WorkspaceUpdate::Snapshot(state) => {
                host.keys.update(&state.keymap);
                let active = state.view.as_ref();
                if host
                    .state
                    .as_ref()
                    .and_then(|state| state.view.as_ref())
                    .map(|view| &view.session_id)
                    != active.map(|view| &view.session_id)
                {
                    host.observer_tab = None;
                    host.observer_pane = None;
                    host.pending_focus.tab = None;
                    host.pending_focus.pane = None;
                    host.tab_selection.clear();
                    host.recent_panes.clear();
                    host.saved_screens.clear();
                    host.pane_errors.clear();
                }
                let live = |id: &String| {
                    active.is_some_and(|view| {
                        view.windows
                            .iter()
                            .flat_map(|tab| &tab.layers)
                            .flat_map(|layer| &layer.blocks)
                            .any(|pane| pane.block_id == *id)
                    })
                };
                host.panes.retain(|id, _| live(id));
                host.output_watches.retain(|id, _| live(id));
                host.tab_selection.prune(&state);
                host.port_forwards
                    .update(cx, |forwards, cx| forwards.reconcile_sources(&state, cx));
                host.state = Some(state);
            }
            WorkspaceUpdate::FocusSettled { request } if host.pending_focus.request == request => {
                host.pending_focus.tab = None;
                host.pending_focus.pane = None;
                return;
            }
            WorkspaceUpdate::Perform(request) => {
                if let Some(commands) = &host.commands {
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
                if host.deferred_prompts.len() < 64 {
                    host.deferred_prompts.push_back(event);
                } else if let PromptEvent::Requested(request) = event
                    && let Some(commands) = &host.commands
                {
                    let _ = commands.reply_prompt(request.call_id, PromptAnswer::Cancel);
                }
                return;
            }
            WorkspaceUpdate::BlockEvents(events) => {
                cx.global::<crate::plugins::Plugins>()
                    .dispatch_block_events(host.socket.clone(), events);
                return;
            }
            WorkspaceUpdate::Notifications(events) => {
                std::mem::swap(&mut self.connection, &mut self.hosts[index]);
                self.notify_terminal_events(events, window, cx);
                std::mem::swap(&mut self.connection, &mut self.hosts[index]);
                return;
            }
            WorkspaceUpdate::ConfigReloadFinished { call_id, outcome } => {
                if let Some(commands) = &host.commands {
                    let reply = outcome
                        .as_ref()
                        .map(|()| Value::Null)
                        .map_err(|error| ("bad_config", error.as_str()));
                    let _ = commands.reply_perform(call_id, reply);
                }
                host.notice = outcome.err();
            }
            WorkspaceUpdate::Error(message) => host.notice = Some(message),
            WorkspaceUpdate::Disconnected(message) => {
                host.commands = None;
                host.state = None;
                host.panes.clear();
                host.output_watches.clear();
                host.tab_selection.clear();
                host.saved_screens.clear();
                host.pane_errors.clear();
                host.recent_panes.clear();
                host.browser_titles.clear();
                host.pending_focus.tab = None;
                host.pending_focus.pane = None;
                host.deferred_prompts.clear();
                host.suspended_prompt = None;
                host.activity.disconnected(cx);
                host.notice = Some(message);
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
