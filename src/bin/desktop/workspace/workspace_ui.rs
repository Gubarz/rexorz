//! Local workspace chrome, session navigation and pane placement.
use super::workspace_keys::{Shortcut, ShortcutCandidate};
use super::workspace_worker::{WorkspaceCommands, WorkspaceUpdate};
use crate::config::preferences::{Change, Preferences};
use crate::terminal::terminal_pane::{
    FilesDropped, PaneEndpoint, TerminalPane, input::utf16_range,
};
use gpui::{
    Bounds, ClipboardItem, Context, Decorations, ElementInputHandler, Entity, EntityInputHandler,
    FocusHandle, FontWeight, KeyDownEvent, MouseButton, Pixels, Point, Render, ScrollHandle,
    UTF16Selection, Window, WindowControlArea, canvas, div, prelude::*, px, relative, rgb,
};
use rex_api::workspace::{
    Direction, FocusTarget, LayoutNode, SessionView, WorkspaceAction, WorkspaceBlock,
    WorkspaceState, WorkspaceWindow, action::ActionOrigin,
};
use rex_commands::{Command, terminal::TerminalCommand};
use rex_config::{
    preferences::{KeybindPreset, ToolbarLayout},
    theme::Appearance,
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    ops::Range,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

mod accessibility;
mod actions;
mod activity;
mod activity_hosts;
pub(crate) mod config_actions;
pub(crate) mod preference_documents;
pub(crate) mod settings_actions;
#[cfg(target_os = "linux")]
pub(crate) use activity::open_notification;
pub(crate) use activity::{ActivityChanged, NotificationTarget};
mod appearance;
mod appearance_motion;
mod browser;
mod chrome;
pub(crate) use chrome::{blend as blend_surface, hint};
pub(crate) mod connection_notice;
mod context_menu;
mod copy_keys;
mod custom_actions;
mod diagnostics;
mod divider;
mod file_actions;
mod floating;
mod geometry;
mod host_actions;
mod host_connection;
mod navigation_history;
mod open_url;
pub(crate) mod restore;
use host_connection::{HostConnection, HostId};
pub(crate) mod system_appearance;
pub(crate) use file_actions::run_file_task;
mod layout_actions;
mod pane_drag;
mod picker;
mod plugin_slots;
mod presentation;
mod preview;
mod reconciliation;
mod scratchpads;
mod script_prompt;
mod server_actions;
mod session_layouts;
mod setup;
mod tab_groups;
mod tabs;
mod tunnel;
#[cfg_attr(not(target_os = "linux"), path = "workspace_ui/updates_portable.rs")]
pub(crate) mod updates;
pub(crate) use chrome::Chrome;
pub(crate) use chrome::{
    SEARCH, blend, line_icon, menu_icon, paint_window_surface, sidebar_icon, window_controls,
    window_corner_radius, window_resize_handles,
};
use picker::{Picker, Sheet};

pub(crate) struct WorkspaceUi {
    pending_targets: Vec<crate::launch_target::Target>,
    connection: HostConnection,
    hosts: Vec<HostConnection>,
    next_host: u64,
    last_badge: usize,
    accessibility: crate::platform::accessibility::Bridge,
    pub(crate) pinned_tab: Option<String>,
    developer_mode: bool,
    keybind_preset: KeybindPreset,
    focus: FocusHandle,
    tab_hint_timer: Option<gpui::Task<()>>,
    tab_hints: std::collections::HashMap<i64, String>,
    last_tab_present: Option<Instant>,
    tab_presentation: presentation::TabPresentation,
    last_drag_present: Option<Instant>,
    // Read-only viewers navigate locally, keeping the owner's active window and focus intact.
    external_call: Option<rex_api::prompt::PerformRequest>,
    picker: Option<Picker>,
    downloads: file_actions::PendingDownloads,
    pub(crate) first_launch: bool,
    context_menu: Option<context_menu::ContextMenu>,
    navigation_history: navigation_history::History,
    copy_input: Option<copy_keys::CopyInput>,
    prompt: Option<script_prompt::ScriptPrompt>,
    sidebar: bool,
    sidebar_visible: bool,
    appearance: appearance::AppearanceState,
    divider_drag: Option<divider::Drag>,
    pending_dividers: Vec<(u64, divider::Drag)>,
    floating_drag: Option<floating::Drag>,
    floating_pending: Vec<floating::Pending>,
    plugins: plugin_slots::PluginUiState,
}

pub(crate) struct ProgramResumeUpdated;
impl gpui::EventEmitter<ProgramResumeUpdated> for WorkspaceUi {}

impl WorkspaceUi {
    pub(crate) fn matches_host(&self, socket: &std::path::Path, read_only: bool) -> bool {
        self.connection.identity.socket == socket
            && self.connection.session.commands.is_some()
            && self.pinned_tab.is_none()
            && self.connection.identity.read_only == read_only
    }

    pub(crate) fn new(
        socket: PathBuf,
        work: anyhow::Result<crate::workspace::workspace_worker::WorkspaceStartup>,
        read_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        // Prompts outside the workspace can take focus before the triggering key is released.
        cx.on_focus_out(&focus, window, |ui, _, _, _| {
            ui.connection.session.keys.reset()
        })
        .detach();
        cx.observe_global_in::<crate::config::shortcuts::Changed>(window, |ui, _, cx| {
            let overrides = cx.global::<crate::config::shortcuts::Changed>().0.clone();
            for host in std::iter::once(&mut ui.connection).chain(&mut ui.hosts) {
                host.session.apply_shortcuts(overrides.clone());
            }
        })
        .detach();
        let owner = cx.entity_id();
        cx.on_release(move |_, cx| crate::config::shortcuts::KeymapSnapshot::remove(owner, cx))
            .detach();
        focus.focus(window);
        use rex_config::options::general::CLIENT_LABEL;
        let mut label = cx.global::<Preferences>().text(CLIENT_LABEL).to_owned();
        let mut undo_seconds = cx.global::<Preferences>().undo_close_seconds();
        cx.observe_global_in::<Preferences>(window, move |ui, window, cx| {
            ui.refresh_all_activity(window, cx);
            ui.prune_warm_hosts(cx);
            let prefs = cx.global::<Preferences>();
            ui.developer_mode = prefs.flag("client.setting.developer.mode.enabled");
            if label != prefs.text(CLIENT_LABEL) {
                for commands in ui
                    .host_connections()
                    .filter_map(|host| host.session.commands.as_ref())
                {
                    commands.set_client_label(prefs.text(CLIENT_LABEL));
                }
                label = prefs.text(CLIENT_LABEL).to_owned();
            }
            if undo_seconds != prefs.undo_close_seconds() {
                undo_seconds = prefs.undo_close_seconds();
                for host in ui.host_connections() {
                    if let Some(commands) = &host.session.commands {
                        commands.set_undo_close_seconds(undo_seconds);
                    }
                }
            }
            let preset = prefs.client.keybind_preset;
            if ui.keybind_preset != preset {
                ui.keybind_preset = preset;
                for host in std::iter::once(&mut ui.connection).chain(&mut ui.hosts) {
                    host.session.apply_defaults(preset);
                }
            }
            cx.notify()
        })
        .detach();
        let mut system_dark = crate::config::theme::system_dark(window.appearance());
        cx.observe_window_appearance(window, move |_, window, cx| {
            let dark = crate::config::theme::system_dark(window.appearance());
            let prefs = cx.global::<Preferences>();
            if std::mem::replace(&mut system_dark, dark) != dark
                && prefs.themes.appearance == Appearance::System
                && let Err(error) = prefs.set(Change::SystemAppearance(dark))
            {
                eprintln!("Could not apply theme appearance: {error:#}");
            }
            cx.notify()
        })
        .detach();
        cx.observe_global::<crate::workspace::hosts::RemoteHosts>(|ui, cx| {
            if ui.sidebar {
                cx.notify();
            }
        })
        .detach();
        cx.observe_global::<ActivityChanged>(|ui, cx| {
            if ui.connection.activity.open || ui.sidebar {
                cx.notify();
            }
        })
        .detach();
        cx.observe_global_in::<crate::plugins::PluginsChanged>(window, |ui, window, cx| {
            ui.refresh_plugin_ui(window, cx);
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(window, |ui, window, cx| {
            ui.update_activity(window, cx);
            cx.notify();
            if !window.is_window_active() {
                ui.context_menu = None;
                ui.tab_hint_timer = None;
                ui.tab_hints.clear();
                ui.connection.session.keys.reset();
                ui.finish_divider(cx);
                ui.finish_floating(cx);
                ui.cancel_sidebar_drag(false);
            }
        })
        .detach();
        let mut ui = Self {
            pending_targets: Vec::new(),
            connection: HostConnection::new(HostId(0), socket, read_only, cx),
            hosts: Vec::new(),
            next_host: 1,
            last_badge: 0,
            accessibility: crate::platform::accessibility::Bridge::new(
                window,
                cx,
                Self::accessibility_event,
            ),
            developer_mode: cx
                .global::<Preferences>()
                .flag("client.setting.developer.mode.enabled"),
            keybind_preset: cx.global::<Preferences>().client.keybind_preset,
            pinned_tab: None,
            focus,
            tab_hint_timer: None,
            tab_hints: Default::default(),
            last_tab_present: None,
            tab_presentation: Default::default(),
            last_drag_present: None,
            external_call: None,
            picker: None,
            downloads: Default::default(),
            first_launch: false,
            context_menu: None,
            navigation_history: Default::default(),
            copy_input: None,
            prompt: None,
            sidebar: false,
            sidebar_visible: true,
            appearance: Default::default(),
            divider_drag: None,
            pending_dividers: Vec::new(),
            floating_drag: None,
            floating_pending: Vec::new(),
            plugins: plugin_slots::PluginUiState::new(cx),
        };
        cx.observe_in(&cx.entity(), window, |ui, _, window, cx| {
            ui.publish_plugin_events(window, cx)
        })
        .detach();
        ui.connection.bind_worker(work, window, cx);
        ui
    }

    fn apply_host_update(
        &mut self,
        update: WorkspaceUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let can_configure_server = self.can_configure_server();
        let connection_changed = matches!(
            update,
            WorkspaceUpdate::Connected { .. } | WorkspaceUpdate::Disconnected(_)
        );
        let resume_snapshot = matches!(update, WorkspaceUpdate::Snapshot(_));
        let had_records = resume_snapshot
            && self
                .connection
                .session
                .state
                .as_ref()
                .is_some_and(|state| state.resume_counts() != (0, 0));
        match update {
            WorkspaceUpdate::Connected { state, commands } => {
                self.connection.session.complete_connection(commands, cx);
                self.connection.activity.last_event = 0;
                self.connection.session.notice = None;
                self.update_keymap(&state.keymap, cx);
                self.connection.session.state = Some(state);
                cx.update_global::<ActivityChanged, _>(|_, _| ());
                self.update_activity(window, cx);
                self.finish_activity_selection(window, cx);
                self.reconcile(window, cx);
                self.record_navigation();
                let targets = std::mem::take(&mut self.pending_targets);
                self.open_targets(targets, window, cx);
                if std::mem::take(&mut self.first_launch) {
                    self.first_run_tour(cx);
                }
            }
            WorkspaceUpdate::Snapshot(state) => {
                self.prune_manual_splits(&state);
                self.autobalance_changed_layout(&state, cx);
                self.update_keymap(&state.keymap, cx);
                if self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|s| s.view.as_ref())
                    .map(|v| &v.session_id)
                    != state.view.as_ref().map(|v| &v.session_id)
                {
                    self.connection.session.observer_tab = None;
                    self.connection.session.observer_pane = None;
                    self.connection.session.pending_focus.tab = None;
                    self.connection.session.pending_focus.pane = None;
                    self.connection.session.tab_selection.clear();
                    self.clear_drag_geometry();
                    self.connection.pane_registry.recent_panes.clear();
                    self.connection.pane_registry.saved_screens.clear();
                    self.connection.pane_registry.terminals.clear();
                    self.clear_browsers(window, cx);
                    self.connection.pane_registry.pane_errors.clear();
                } else if !self.connection.identity.read_only {
                    // Focusing a pane in another window can update Rex's shared
                    // active tab. Keep our current tab until focus returns here.
                    self.connection.session.observer_tab = state.view.as_ref()
                        .and_then(|v| v.active_window_id.as_ref())
                        .filter(|id| self.connection.pane_registry.detached.contains_key(*id))
                        .and_then(|_| self.tab().map(|t| t.window_id.clone()));
                }
                self.connection.session.tab_selection.prune(&state);
                self.connection.session.state = Some(state);
                self.update_activity(window, cx);
                self.finish_activity_selection(window, cx);
                self.reconcile(window, cx);
                self.record_navigation();
            }
            WorkspaceUpdate::Notifications(notifications) => {
                self.notify_terminal_events(notifications, window, cx);
            }
            WorkspaceUpdate::BlockEvents(events) => {
                self.update_browser_events(&events, window, cx);
                cx.global::<crate::plugins::Plugins>()
                    .dispatch_block_events(self.connection.identity.socket.clone(), events);
                return;
            }
            WorkspaceUpdate::PaneTornOut(id) => self.detach_tab_by_id(&id, window, cx),
            WorkspaceUpdate::LocalTabCreated(id) => self.local_tab_created(id, window, cx),
            WorkspaceUpdate::CustomActionDelivered(target) => {
                if self
                    .copy_input
                    .as_ref()
                    .is_some_and(|mode| mode.pane_id == target)
                {
                    self.leave_previous_copy(None, cx);
                    self.focus_terminal(window, cx);
                }
            }
            WorkspaceUpdate::FocusSettled { request } => {
                if request == self.connection.session.pending_focus.request {
                    self.connection.session.pending_focus.tab = None;
                    self.connection.session.pending_focus.pane = None;
                    self.reconcile(window, cx);
                }
            }
            WorkspaceUpdate::NavigationSettled { token, restored } => {
                self.settle_navigation(token, restored);
            }
            WorkspaceUpdate::GeometrySettled { request } => {
                self.settle_floating(request);
                self.settle_divider(request);
            }
            WorkspaceUpdate::ConfigReloadFinished { call_id, outcome } => {
                if let Some(commands) = &self.connection.session.commands {
                    let reply = outcome
                        .as_ref()
                        .map(|()| Value::Null)
                        .map_err(|error| ("bad_config", error.as_str()));
                    let _ = commands.reply_perform(call_id, reply);
                }
                self.connection.session.notice = outcome.err();
            }
            WorkspaceUpdate::ClientActions(actions) => {
                for invocation in actions {
                    self.perform(&invocation.action, &invocation.args, ActionOrigin::Api, window, cx);
                }
            }
            WorkspaceUpdate::Perform(req) => self.perform_external(req, window, cx),
            WorkspaceUpdate::Prompt(event) => self.handle_script_prompt(event, window, cx),
            WorkspaceUpdate::SplitRatioOverridden => self.connection.session.notice = Some("Autobalance changed the requested split ratio. Turn off Autobalance Splits in Interface settings to keep it.".into()),
            WorkspaceUpdate::Connecting(message) => self.connection.session.notice = Some(message),
            WorkspaceUpdate::Error(message) => {
                self.navigation_history.cancel_step();
                self.connection.session.notice = Some(message);
            }
            WorkspaceUpdate::Disconnected(message) => {
                self.navigation_history.cancel_step();
                crate::config::shortcuts::KeymapSnapshot::remove(cx.entity_id(), cx);
                self.connection.session.commands = None;
                self.connection.activity.disconnected(cx);
                self.clear_drag_geometry();
                self.connection.session.state = None;
                self.connection.session.focused = None;
                self.picker = None;
                self.copy_input = None;
                self.connection.session.keys.set_copy_mode(false);
                self.prompt = None;
                self.connection.pane_registry.terminals.clear();
                self.connection.pane_registry.output_watches.clear();
                self.connection.session.tab_selection.clear();
                self.clear_browsers(window, cx);
                self.connection.pane_registry.browser_titles.clear();
                self.connection.pane_registry.recent_panes.clear();
                self.connection.pane_registry.saved_screens.clear();
                self.connection.pane_registry.pane_errors.clear();
                self.connection.session.pending_focus.tab = None;
                self.connection.session.pending_focus.pane = None;
                self.connection.session.keys.reset();
                self.focus.focus(window);
                self.connection.session.notice = Some(message);
            }
        }
        let writable = self.can_configure_server();
        if can_configure_server != writable {
            crate::settings::refresh_server_access(cx.entity_id(), writable, cx);
        }
        if connection_changed
            || resume_snapshot
                && (had_records
                    || self
                        .connection
                        .session
                        .state
                        .as_ref()
                        .is_some_and(|state| state.resume_counts() != (0, 0)))
        {
            cx.emit(ProgramResumeUpdated);
        }
        cx.notify();
    }

    fn clear_drag_geometry(&mut self) {
        self.divider_drag = None;
        self.pending_dividers.clear();
        self.floating_drag = None;
        self.floating_pending.clear();
    }

    fn present_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // X11 can display this update before its next scheduled frame. On Wayland
        // the compositor already paces continuous drags, including at high refresh.
        if cx.compositor_name() != "X11" {
            return;
        }
        let now = Instant::now();
        if window.is_window_active()
            && self
                .last_drag_present
                .is_none_or(|at| now.duration_since(at) >= Duration::from_millis(4))
        {
            self.last_drag_present = Some(now);
            // A draw reads the workspace after the pointer handler releases it.
            window.defer(cx, |window, cx| window.present_if_dirty(cx));
        }
    }

    fn send_drag_geometry(
        &mut self,
        action: WorkspaceAction,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        if self.connection.identity.read_only {
            return None;
        }
        match self
            .connection
            .session
            .commands
            .as_ref()?
            .send_drag_geometry(action)
        {
            Ok(request) => Some(request),
            Err(error) => {
                self.connection.session.notice = Some(error.to_string());
                cx.notify();
                None
            }
        }
    }

    fn tab(&self) -> Option<&WorkspaceWindow> {
        Self::tab_in(&self.connection, self.pinned_tab.as_deref())
    }

    fn shows_tab(&self, session: &str, id: &str) -> bool {
        if let Some(group) = &self.connection.pane_registry.detached_from {
            return group.session != session || group.tabs.contains(id);
        }
        self.pinned_tab.as_deref().is_none_or(|pinned| pinned == id)
    }

    fn local_tabs<'a>(&self, view: &'a SessionView) -> impl Iterator<Item = &'a WorkspaceWindow> {
        view.windows
            .iter()
            .filter(|tab| self.shows_tab(&view.session_id, &tab.window_id))
            .filter(|tab| {
                !self
                    .connection
                    .pane_registry
                    .detached
                    .contains_key(&tab.window_id)
            })
    }

    fn tab_in<'a>(
        connection: &'a HostConnection,
        pinned_tab: Option<&str>,
    ) -> Option<&'a WorkspaceWindow> {
        let view = connection.session.state.as_ref()?.view.as_ref()?;
        if let Some(id) = pinned_tab {
            return view.windows.iter().find(|w| w.window_id == id);
        }
        connection
            .session
            .pending_focus
            .tab
            .as_ref()
            .or(connection.session.observer_tab.as_ref())
            .and_then(|id| {
                view.windows.iter().find(|w| {
                    &w.window_id == id && !connection.pane_registry.detached.contains_key(id)
                })
            })
            .or_else(|| {
                view.windows.iter().find(|w| {
                    Some(&w.window_id) == view.active_window_id.as_ref()
                        && !connection.pane_registry.detached.contains_key(&w.window_id)
                })
            })
            .or_else(|| {
                view.windows
                    .iter()
                    .find(|w| !connection.pane_registry.detached.contains_key(&w.window_id))
            })
    }

    fn blocks(tab: &WorkspaceWindow) -> Vec<(&WorkspaceBlock, [f32; 4])> {
        let mut ordered = Self::unzoomed_blocks(tab);
        if let Some(id) = &tab.zoomed_block_id
            && ordered.iter().any(|(block, _)| block.block_id == *id)
        {
            let overlay = tab.layers.iter().find(|layer| {
                layer.is_quick_terminal() && !layer.blocks.iter().any(|block| block.block_id == *id)
            });
            ordered.retain_mut(|(block, rect)| {
                if block.block_id == *id {
                    *rect = [0., 0., 1., 1.];
                    true
                } else {
                    overlay.is_some_and(|layer| {
                        layer
                            .blocks
                            .iter()
                            .any(|item| item.block_id == block.block_id)
                    })
                }
            });
            return ordered;
        }
        if let Some(zoomed) = &tab.tiled_zoomed_block_id
            && let Some(tiled) = tab.layers.iter().find(|layer| layer.kind == "tiled")
            && tiled.blocks.iter().any(|block| block.block_id == *zoomed)
        {
            ordered.retain_mut(|(block, rect)| {
                if block.block_id == *zoomed {
                    *rect = [0., 0., 1., 1.];
                    true
                } else {
                    !tiled
                        .blocks
                        .iter()
                        .any(|other| other.block_id == block.block_id)
                }
            });
        }
        ordered
    }

    fn unzoomed_blocks(tab: &WorkspaceWindow) -> Vec<(&WorkspaceBlock, [f32; 4])> {
        fn leaves<'a>(
            node: &'a LayoutNode,
            blocks: &'a [WorkspaceBlock],
            out: &mut Vec<(&'a WorkspaceBlock, [f32; 4])>,
        ) {
            if let Some(id) = &node.block_id {
                if let Some(block) = blocks.iter().find(|b| b.block_id == *id) {
                    out.push((block, node.rect));
                }
            } else if let Some(split) = &node.split {
                leaves(&split.before, blocks, out);
                leaves(&split.after, blocks, out);
            }
        }
        let mut ordered = Vec::new();
        for layer in &tab.layers {
            if layer.state.as_deref() != Some("minimized")
                && let Some(root) = &layer.layout
            {
                leaves(root, &layer.blocks, &mut ordered);
            }
        }
        ordered
    }

    fn active_id(&self) -> Option<&str> {
        let tab = self.tab()?;
        let blocks = Self::blocks(tab);
        Self::active_id_in(&self.connection, tab, &blocks)
    }

    fn active_id_in<'a>(
        connection: &'a HostConnection,
        tab: &'a WorkspaceWindow,
        blocks: &[(&'a WorkspaceBlock, [f32; 4])],
    ) -> Option<&'a str> {
        connection
            .session
            .pending_focus
            .pane
            .as_deref()
            .or(connection.session.observer_pane.as_deref())
            .filter(|id| blocks.iter().any(|(b, _)| b.block_id == *id))
            .or_else(|| {
                tab.focused_block_id
                    .as_deref()
                    .filter(|id| blocks.iter().any(|(b, _)| b.block_id == *id))
            })
            .or_else(|| blocks.first().map(|(b, _)| b.block_id.as_str()))
    }

    fn update_keymap(
        &mut self,
        keymap: &Option<std::sync::Arc<rex_api::workspace::keymap::ClientKeymap>>,
        cx: &mut Context<Self>,
    ) {
        if self.connection.session.keys.update(keymap)
            && let Some(snapshot) = self.connection.session.keys.snapshot()
        {
            crate::config::shortcuts::KeymapSnapshot::publish(cx.entity_id(), snapshot.clone(), cx);
        }
    }

    fn reconcile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.reconcile_tab_selection() {
            window.remove_window();
            return;
        }
        self.update_tab_presentation(window, cx);
        if let Some(state) = &self.connection.session.state {
            self.connection
                .port_forwards
                .update(cx, |forwards, cx| forwards.reconcile_sources(state, cx));
        }
        let session = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
            .map(|v| v.session_id.clone());
        let visible_blocks = self.tab().map(Self::blocks).unwrap_or_default();
        let browsers = visible_blocks
            .iter()
            .filter(|(block, _)| block.creator_name == browser::CREATOR)
            .map(|(block, _)| block.block_id.clone())
            .collect();
        let remote_blocks: HashSet<String> = visible_blocks
            .iter()
            .filter(|(b, _)| b.host.is_some())
            .map(|(b, _)| b.block_id.clone())
            .collect();
        let visible = visible_blocks
            .into_iter()
            .filter(|(b, _)| b.is_terminal())
            .map(|(b, _)| b.block_id.clone())
            .collect::<HashSet<_>>();
        self.sync_browsers(session.as_deref(), browsers, window, cx);
        let live: HashSet<&str> = self
            .connection
            .session
            .state
            .iter()
            .filter_map(|state| state.view.as_ref())
            .flat_map(|view| self.local_tabs(view))
            .flat_map(|w| &w.layers)
            .flat_map(|l| &l.blocks)
            .filter(|b| b.is_terminal())
            .map(|b| b.block_id.as_str())
            .collect();
        if let Some(state) = &self.connection.session.state {
            self.connection
                .pane_registry
                .prune_output_watches(state, |block| live.contains(block));
        }
        use reconciliation::PaneAction;
        let plan = reconciliation::plan_panes(
            &visible,
            &live,
            self.connection
                .pane_registry
                .terminals
                .iter()
                .map(|(id, pane)| (id.as_str(), pane.read(cx).visible)),
            &self.connection.pane_registry.recent_panes,
        );
        self.connection
            .pane_registry
            .saved_screens
            .retain(|(id, _)| live.contains(id.as_str()));
        self.connection
            .pane_registry
            .terminals
            .retain(|id, pane| match plan.action(id) {
                action @ (PaneAction::KeepVisible | PaneAction::KeepWarm) => {
                    let visible = action == PaneAction::KeepVisible;
                    if pane.read(cx).visible != visible {
                        pane.update(cx, |pane, cx| pane.set_tab_visible(visible, cx));
                    }
                    true
                }
                PaneAction::Retire => {
                    if let Some(frame) = pane.read(cx).displayed_frame() {
                        self.connection
                            .pane_registry
                            .saved_screens
                            .push_front((id.clone(), frame.for_saved_screen()));
                    }
                    false
                }
                PaneAction::RemoveClosed => false,
            });
        let remount_focused = plan.remounts_focus(self.connection.session.focused.as_deref());
        self.connection.pane_registry.recent_panes = plan.recent;
        // Keep only a screenful per evicted terminal, without retaining its VT history or socket.
        // The cell budget also bounds the cost of unusually large desktop windows.
        self.connection.pane_registry.saved_screens.truncate(32);
        let mut cells = 0_u64;
        self.connection
            .pane_registry
            .saved_screens
            .retain(|(_, frame)| {
                let count = u64::from(frame.rows) * u64::from(frame.cols);
                if cells + count > 262_144 {
                    return false;
                }
                cells += count;
                true
            });
        self.connection
            .pane_registry
            .pane_errors
            .retain(|id, _| visible.contains(id));
        if let (Some(session), Some(commands)) = (session, &self.connection.session.commands) {
            for id in plan.mount {
                if self.connection.pane_registry.pane_errors.contains_key(&id) {
                    continue;
                }
                let endpoint = PaneEndpoint {
                    socket: self.connection.identity.socket.clone(),
                    block: id.clone(),
                    remote_forwards: (!self.connection.identity.is_local()
                        || remote_blocks.contains(&id))
                    .then(|| self.connection.port_forwards.clone()),
                };
                match TerminalPane::attach(
                    commands,
                    &session,
                    endpoint,
                    self.connection.identity.read_only,
                    window,
                    cx,
                ) {
                    Ok(pane) => {
                        if let Some(index) = self
                            .connection
                            .pane_registry
                            .saved_screens
                            .iter()
                            .position(|(block, _)| block == &id)
                            && let Some((_, frame)) =
                                self.connection.pane_registry.saved_screens.remove(index)
                        {
                            pane.update(cx, |pane, _| pane.restore_screen(frame));
                        }
                        let drop_target = id.clone();
                        let origin = self.connection.identity.id;
                        cx.subscribe_in(
                            &pane,
                            window,
                            move |ui, _, _: &FilesDropped, window, cx| {
                                if ui.connection.identity.id == origin {
                                    ui.choose_pane(drop_target.clone(), window, cx);
                                }
                            },
                        )
                        .detach();
                        let upload_target = id.clone();
                        cx.subscribe_in(
                            &pane,
                            window,
                            move |ui,
                                  _,
                                  _: &crate::terminal::terminal_pane::ChooseUploadedPath,
                                  window,
                                  cx| {
                                if ui.connection.identity.id == origin
                                    && !ui.connection.identity.read_only
                                {
                                    ui.choose_pane(upload_target.clone(), window, cx);
                                    if ui.active_id() == Some(&upload_target) {
                                        ui.act("pane.insert_path", &Value::Null, window, cx);
                                    }
                                }
                            },
                        )
                        .detach();
                        let observed_id = id.clone();
                        let mut progress = pane.read(cx).progress();
                        let mut presentable = pane.read(cx).displayed_frame().is_some();
                        // The cached terminal view owns row backgrounds, including the padding.
                        let mut header_color = pane.read(cx).displayed_frame().and_then(|frame| {
                            frame.program_header_color(cx.global::<Preferences>())
                        });
                        cx.observe_in(&pane, window, move |ui, pane, window, cx| {
                            if ui.connection.identity.id != origin {
                                return;
                            }
                            if ui
                                .copy_input
                                .as_ref()
                                .is_some_and(|m| m.pane_id == observed_id)
                                && !pane.read(cx).copy_input
                            {
                                ui.leave_previous_copy(None, cx);
                                ui.focus_terminal(window, cx);
                                cx.notify();
                            }
                            let next = pane.read(cx).displayed_frame().and_then(|frame| {
                                frame.program_header_color(cx.global::<Preferences>())
                            });
                            let next_progress = pane.read(cx).progress();
                            let next_presentable = pane.read(cx).displayed_frame().is_some();
                            let cold_tab_ready = ui.tab_presentation.holding()
                                && next_presentable
                                && !presentable
                                && pane.read(cx).visible;
                            presentable = next_presentable;
                            if ui.accessibility.active()
                                || cold_tab_ready
                                || next != header_color
                                || next_progress != progress
                                || (ui.connection.session.focused.as_ref() == Some(&observed_id)
                                    && ui.picker.as_ref().is_some_and(|p| p.kind == Sheet::Find))
                            {
                                header_color = next;
                                progress = next_progress;
                                cx.notify();
                            }
                        })
                        .detach();
                        self.connection
                            .pane_registry
                            .output_watches
                            .entry(session.clone())
                            .or_default()
                            .insert(id.clone(), pane.read(cx).output_watch.clone());
                        self.connection.pane_registry.terminals.insert(id, pane);
                    }
                    Err(error) => {
                        self.connection
                            .pane_registry
                            .pane_errors
                            .insert(id, format!("{error:#}"));
                    }
                }
            }
        }
        let id = self.active_id().map(str::to_owned);
        self.leave_previous_copy(id.as_deref(), cx);
        if self.connection.session.focused != id || remount_focused {
            self.connection.session.keys.reset();
            self.connection.session.focused = id;
            self.focus_terminal(window, cx);
        }
        self.sync_sheet_target(window, cx);
    }

    fn focus_terminal(&self, window: &mut Window, cx: &mut Context<Self>) {
        let mut has_focus = false;
        for (id, pane) in &self.connection.pane_registry.terminals {
            let active = self.copy_input.is_none()
                && self.picker.is_none()
                && self.connection.session.focused.as_deref() == Some(id);
            pane.update(cx, |pane, cx| pane.set_workspace_focus(active, window, cx));
            has_focus |= active;
        }
        if !has_focus {
            self.focus.focus(window);
        }
    }

    pub(crate) fn connection_notice(&mut self, message: Option<String>, cx: &mut Context<Self>) {
        self.connection.session.notice = message;
        cx.notify();
    }

    fn send(&mut self, action: WorkspaceAction, cx: &mut Context<Self>) {
        self.send_with_hosts(action, Vec::new(), cx);
    }

    fn send_with_hosts(
        &mut self,
        action: WorkspaceAction,
        hosts: Vec<rex_api::connection::ScriptHost>,
        cx: &mut Context<Self>,
    ) {
        if self.connection.identity.read_only
            && !matches!(
                &action,
                WorkspaceAction::SelectSession(_) | WorkspaceAction::Refresh
            )
        {
            return;
        }
        if matches!(
            &action,
            WorkspaceAction::SelectSession(_)
                | WorkspaceAction::FocusWindow(_)
                | WorkspaceAction::FocusBlock(_)
                | WorkspaceAction::History(_)
                | WorkspaceAction::FocusDirection(_)
                | WorkspaceAction::ZoomBlock(_)
                | WorkspaceAction::Layout(rex_api::workspace::LayoutAction::Navigate { .. })
        ) {
            self.navigation_history.cancel_step();
        }
        let directory_source = match &action {
            WorkspaceAction::NewSession | WorkspaceAction::NewWindow => true,
            WorkspaceAction::NewFloating { window_id, .. } => {
                self.tab().is_some_and(|tab| tab.window_id == *window_id)
            }
            _ => false,
        }
        .then(|| {
            let view = self.connection.session.state.as_ref()?.view.as_ref()?;
            let block_id = self.active_id()?;
            Some(rex_api::workspace::TerminalDirectorySource {
                session_id: view.session_id.clone(),
                block_id: block_id.to_owned(),
            })
        });
        let action = if matches!(
            action,
            WorkspaceAction::NewSession
                | WorkspaceAction::NewSessionWithLayout(_)
                | WorkspaceAction::NewWindow
                | WorkspaceAction::NewWindowIn(_)
                | WorkspaceAction::NewFloating { .. }
                | WorkspaceAction::Split { .. }
                | WorkspaceAction::ToggleScratchpad(_)
        ) {
            let startup = cx.global::<Preferences>().startup_command().or_else(|| {
                if self.connection.identity.is_local()
                    && self
                        .connection
                        .session
                        .state
                        .as_ref()
                        .is_some_and(|s| s.server.same_account_server_peer)
                {
                    crate::platform::shell_integration::command()
                } else {
                    None
                }
            });
            match startup {
                Some(args) => WorkspaceAction::WithStartupCommand(Box::new(action), args),
                None => action,
            }
        } else {
            action
        };
        let action = match directory_source {
            Some(source) => WorkspaceAction::WithDirectorySource(Box::new(action), source),
            None => action,
        };
        let clear_tab_selection = matches!(&action,
            WorkspaceAction::Layout(rex_api::workspace::LayoutAction::Tabs { session, operation, .. })
                if self.connection.session.tab_selection.is_session(session)
                    && !matches!(operation, rex_api::workspace::TabOperation::Reorder(_))
        );
        if self.connection.session.commands.as_ref().is_none_or(|tx| {
            match self.external_call.take() {
                Some(request) => tx.perform_action(request, action).is_err(),
                None => tx.send_with_hosts(action, hosts).is_err(),
            }
        }) {
            self.connection.session.notice = Some("Rex disconnected".into());
        } else {
            if clear_tab_selection {
                self.connection.session.tab_selection.clear();
            }
            self.connection.session.notice = None;
        }
        cx.notify();
    }

    fn choose_tab_from_input(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let changed = self.tab().is_some_and(|tab| tab.window_id != id);
        self.choose_tab(id.clone(), window, cx);
        if !changed || !window.is_window_active() {
            return;
        }
        let workspace = cx.entity();
        window.defer(cx, move |window, cx| {
            if !window.is_window_active() {
                return;
            }
            let ready = workspace.update(cx, |ui, cx| {
                let now = Instant::now();
                if ui
                    .last_tab_present
                    .is_some_and(|at| now.duration_since(at) < Duration::from_millis(4))
                    || ui.tab().is_none_or(|tab| tab.window_id != id)
                    || ui.picker.is_some()
                    || ui.prompt.is_some()
                    || !ui.connection.pane_registry.pane_errors.is_empty()
                {
                    return false;
                }
                let Some(focused) = ui
                    .connection
                    .session
                    .focused
                    .as_ref()
                    .and_then(|id| ui.connection.pane_registry.terminals.get(id))
                else {
                    return false;
                };
                let pane = focused.read(cx);
                if !pane.can_present_focused_input(window)
                    || ui
                        .connection
                        .pane_registry
                        .terminals
                        .values()
                        .any(|entity| {
                            let pane = entity.read(cx);
                            pane.visible && pane.frame.is_none()
                        })
                {
                    return false;
                }
                ui.last_tab_present = Some(now);
                true
            });
            // Drawing reads the workspace entity, so release its update lease first.
            if ready {
                window.present_if_dirty(cx);
            }
        });
    }

    fn choose_tab(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.navigation_history.cancel_step();
        if let Some(other) = self.connection.pane_registry.detached.get(&id) {
            let session = self
                .connection
                .session
                .state
                .as_ref()
                .and_then(|s| s.view.as_ref());
            let _ = other.update(cx, |ui, window, cx| {
                if let Some(view) = session {
                    ui.open_activity_target(
                        activity::Target::tab(view.session_id.clone(), id),
                        window,
                        cx,
                    );
                }
                window.activate_window();
            });
            return;
        }
        if self.connection.pane_registry.detached_from.is_some() {
            self.pinned_tab = Some(id);
            self.reconcile(window, cx);
            self.focus_terminal(window, cx);
            cx.notify();
            return;
        }
        if self.connection.identity.read_only {
            self.connection.session.observer_tab = Some(id);
            self.connection.session.observer_pane = None;
            self.reconcile(window, cx);
            cx.notify();
        } else if self.external_call.is_some() {
            self.send(WorkspaceAction::FocusWindow(id), cx);
        } else {
            self.queue_focus(FocusTarget::Tab(id), window, cx);
        }
    }

    fn choose_pane(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.navigation_history.cancel_step();
        if !self.connection.identity.read_only
            && let Some(layer) = self.layer_to_raise(&id)
        {
            self.send(WorkspaceAction::RaiseLayer(layer), cx);
        }
        if self.active_id() == Some(&id) {
            return;
        }
        if self.connection.identity.read_only {
            self.connection.session.observer_pane = Some(id);
            self.reconcile(window, cx);
            cx.notify();
        } else if self.external_call.is_some() {
            self.send(WorkspaceAction::FocusBlock(id), cx);
        } else {
            self.queue_focus(FocusTarget::Pane(id), window, cx);
        }
    }

    fn queue_focus(&mut self, target: FocusTarget, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
        else {
            return;
        };
        let Some(commands) = &self.connection.session.commands else {
            return;
        };
        let request = self
            .connection
            .session
            .pending_focus
            .request
            .wrapping_add(1);
        match commands.select_focus(view.session_id.clone(), target.clone(), request) {
            Ok(()) => {
                self.connection.session.pending_focus.request = request;
                match target {
                    FocusTarget::Tab(id) => {
                        self.connection.session.pending_focus.tab = Some(id);
                        self.connection.session.pending_focus.pane = None;
                    }
                    FocusTarget::Pane(id) => self.connection.session.pending_focus.pane = Some(id),
                }
                self.connection.session.notice = None;
                self.reconcile(window, cx);
            }
            Err(error) => self.connection.session.notice = Some(error.to_string()),
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_hint_timer = None;
        if !self.tab_hints.is_empty() {
            self.tab_hints.clear();
            cx.notify();
        }
        if event.keystroke.key == "escape" && cx.has_active_drag() {
            cx.stop_active_drag(window);
            cx.stop_propagation();
            return;
        }
        if self.picker.is_some() {
            self.picker_key(event, window, cx);
            return;
        }
        if self.context_menu_key(event, window, cx) || self.onboarding_key(event, cx) {
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "escape" && self.selected_tab_group().is_some() {
            self.connection.session.tab_selection.clear();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if window.focused(cx).is_some_and(|focus| {
            focus != self.focus
                && self
                    .connection
                    .session
                    .focused
                    .as_ref()
                    .and_then(|id| self.connection.pane_registry.terminals.get(id))
                    .is_none_or(|pane| pane.read(cx).focus != focus)
        }) {
            return;
        }
        if event.keystroke.key == "escape" && self.dismiss_plugin_overlay(window, cx) {
            cx.stop_propagation();
            return;
        }
        if self
            .connection
            .session
            .focused
            .as_ref()
            .and_then(|id| self.connection.pane_registry.terminals.get(id))
            .is_some_and(|p| !p.read(cx).preedit.is_empty())
        {
            return;
        }
        self.connection
            .session
            .keys
            .set_copy_mode(self.copy_input.is_some());
        let us = cx.keyboard_layout().name() == "English (US)";
        let mut keys = std::mem::take(&mut self.connection.session.keys);
        let forward_copy = || {
            !self.connection.identity.read_only
                && self.copy_input.is_none()
                && self
                    .connection
                    .session
                    .focused
                    .as_ref()
                    .filter(|id| Some(id.as_str()) == self.active_id())
                    .and_then(|id| self.connection.pane_registry.terminals.get(id))
                    .is_some_and(|pane| {
                        let pane = pane.read(cx);
                        pane.focus.is_focused(window) && !pane.has_selection()
                    })
        };
        let shortcut = keys.resolve_with_copy(
            event,
            window.modifiers().shift,
            us,
            self.connection
                .session
                .focused
                .as_deref()
                .filter(|_| !self.connection.identity.read_only)
                .and_then(|id| self.block_creator(id)),
            forward_copy,
            |candidate| match candidate {
                ShortcutCandidate::Command(command) => self.can_command(command),
                ShortcutCandidate::Binding(binding) => {
                    matches!(
                        binding.action.as_str(),
                        "client.mode.enter"
                            | "client.mode.exit"
                            | "client.mode.exit_all"
                            | "client.key_hints.show"
                    ) || self.can(&binding.action, &binding.args)
                }
            },
        );
        if let Some(delay) = keys.hint_delay() {
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(delay).await;
                let _ = view.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        self.connection.session.keys = keys;
        // Plain terminal typing changes the pane when its PTY echoes.
        if shortcut.is_some() {
            cx.notify();
        }
        match shortcut {
            Some(Shortcut::Command(command)) => {
                self.perform_command(command, ActionOrigin::Key, window, cx)
            }
            Some(Shortcut::Perform { action, args }) => {
                self.perform(&action, &args, ActionOrigin::Key, window, cx)
            }
            Some(Shortcut::Forward { prefix }) => {
                if let Some(pane) = self
                    .connection
                    .session
                    .focused
                    .as_ref()
                    .and_then(|id| self.connection.pane_registry.terminals.get(id))
                {
                    pane.update(cx, |pane, cx| {
                        pane.forward_sequence(event, prefix, window, cx)
                    });
                }
            }
            Some(Shortcut::ForwardCopy) => {
                if let Some(pane) = self
                    .connection
                    .session
                    .focused
                    .as_ref()
                    .and_then(|id| self.connection.pane_registry.terminals.get(id))
                {
                    pane.update(cx, |pane, cx| pane.forward_copy(event, window, cx));
                }
            }
            Some(Shortcut::Consumed) => (),
            _ if self.copy_input.is_some() => (),
            None if event.keystroke.key == "f"
                && event.keystroke.modifiers == gpui::Modifiers::control()
                && !self.connection.identity.read_only
                && self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .is_some_and(|s| !s.server.supports_block_actions())
                && self
                    .connection
                    .session
                    .focused
                    .as_deref()
                    .is_some_and(|id| {
                        self.active_id() == Some(id)
                            && self.tab().is_some_and(|tab| {
                                tab.layers
                                    .iter()
                                    .flat_map(|layer| &layer.blocks)
                                    .any(|block| {
                                        block.block_id == id
                                            && block.flavor == "com.superlogical.fs.browser"
                                    })
                            })
                    }) =>
            {
                if !event.is_held {
                    self.perform_command(
                        Command::Terminal(TerminalCommand::SendKey("/".into())),
                        ActionOrigin::Key,
                        window,
                        cx,
                    );
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for WorkspaceUi {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_tab_presentation(window, cx);
        for region in &self.appearance.floating_tab_bounds {
            region.set(None);
        }
        self.apply_window_appearance(window, cx);
        self.publish_accessibility(window, cx);
        self.retain_floating();
        self.retain_divider();
        let preview = self.tab().and_then(|tab| {
            (self.floating_preview_active(tab) || self.divider_preview_active(tab)).then(|| {
                let mut tab = tab.clone();
                self.preview_floating(&mut tab);
                self.preview_divider(&mut tab);
                tab
            })
        });
        let now = std::time::Instant::now();
        let tab = preview
            .as_ref()
            .or_else(|| Self::tab_in(&self.connection, self.pinned_tab.as_deref()));
        let visible_blocks = tab.map(Self::blocks).unwrap_or_default();
        let dragging = preview.is_some()
            || self.divider_drag.is_some()
            || self.floating_drag.is_some()
            || self.appearance.sidebar_drag_active()
            || pane_drag::PaneDrag::active(cx).is_some();
        let prefs = cx.global::<Preferences>();
        self.appearance.panes.animate(
            self.connection.session.state.as_deref(),
            tab,
            &visible_blocks,
            dragging,
            now,
            window,
            prefs,
        );
        let active = tab.and_then(|tab| Self::active_id_in(&self.connection, tab, &visible_blocks));
        self.appearance
            .track_rects(tab, &visible_blocks, preview.is_some(), active, prefs);
        let c = Chrome::appearance(window, cx);
        let layout = prefs.window.toolbar_layout;
        let corner_radius = window_corner_radius(window);
        let panel_bounds = Rc::new(Cell::new(None));
        let measure_panels = panel_bounds.clone();
        let mut panels = div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .child(
                canvas(
                    move |bounds, _, _| measure_panels.set(Some(bounds)),
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        let zooming = tab
            .and_then(|tab| tab.zoomed_block_id.as_deref())
            .filter(|id| self.appearance.panes.moving(id));
        let blocks = if zooming.is_some() {
            tab.map(Self::unzoomed_blocks).unwrap_or_default()
        } else {
            visible_blocks
        };
        let covers: Vec<_> = blocks
            .iter()
            .map(|(block, rect)| self.appearance.panes.visual(&block.block_id, *rect).rect)
            .collect();
        let compact = cx
            .global::<Preferences>()
            .text(rex_config::options::appearance::DENSITY)
            == "compact";
        let inset = px(if compact { 1. } else { 4. });
        let pane_radius = appearance::pane_radius(compact);
        if blocks.is_empty() {
            let connected = self.connection.session.commands.is_some();
            let (text, action) = if self
                .connection
                .session
                .state
                .as_ref()
                .and_then(|s| s.view.as_ref())
                .is_some()
            {
                ("New Tab", "client.tab.new")
            } else {
                ("New Session", "session.new")
            };
            panels = panels.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(
                        !connected
                            && self.connection.session.notice.is_some()
                            && self.can_setup_personal_server(),
                        |s| {
                            s.child(
                                div()
                                    .id("setup-rex-server")
                                    .px_3()
                                    .py_2()
                                    .rounded(px(6.))
                                    .bg(rgb(c.selected))
                                    .child("Local Server Setup")
                                    .cursor_pointer()
                                    .on_click(cx.listener(|ui, _, _, cx| {
                                        ui.open_settings(Some("rexorz.settings.server"), cx)
                                    })),
                            )
                        },
                    )
                    .when(
                        !connected && self.connection.session.notice.is_none(),
                        |s| s.child("Connecting to Rex…"),
                    )
                    .when(connected && !self.connection.identity.read_only, |s| {
                        s.child(
                            div()
                                .id("new-terminal")
                                .px_3()
                                .py_2()
                                .rounded(px(6.))
                                .bg(rgb(c.selected))
                                .child(text)
                                .cursor_pointer()
                                .on_click(cx.listener(move |ui, _, w, cx| {
                                    ui.act(action, &Value::Null, w, cx)
                                })),
                        )
                    })
                    .when(connected && self.connection.identity.read_only, |s| {
                        s.child("No terminal to display")
                    }),
            );
        }
        if let Some(tab) = tab {
            let mut raised = None;
            let mut quick_terminal = Vec::new();
            for layer in tab
                .layers
                .iter()
                .filter(|layer| layer.state.as_deref() != Some("minimized"))
            {
                let quick = layer.is_quick_terminal();
                if quick {
                    quick_terminal.extend(self.dividers(layer, cx));
                } else {
                    panels = panels.children(self.dividers(layer, cx));
                }
                for (block, rect) in blocks.iter().filter(|(block, _)| {
                    layer
                        .blocks
                        .iter()
                        .any(|item| item.block_id == block.block_id)
                }) {
                    let visual = self.appearance.panes.visual(&block.block_id, *rect);
                    let selected = active == Some(block.block_id.as_str());
                    let card = self.pane_card(block, visual, selected, c, window, cx);
                    if quick {
                        quick_terminal.push(card);
                    } else if zooming == Some(block.block_id.as_str())
                        || self.appearance.panes.above.as_ref() == Some(&block.block_id)
                    {
                        raised = Some(card);
                    } else {
                        panels = panels.child(card);
                    }
                }
                if layer.kind != "tiled"
                    && !self.connection.identity.read_only
                    && tab.zoomed_block_id.is_none()
                    && !layer
                        .blocks
                        .iter()
                        .any(|block| self.appearance.panes.moving(&block.block_id))
                {
                    let edges = self.floating_edges(layer, cx);
                    if quick {
                        quick_terminal.push(edges);
                    } else {
                        panels = panels.child(edges);
                    }
                }
            }
            panels = panels
                .children(raised)
                .children(self.appearance.panes.ghost_cards(
                    c,
                    now,
                    appearance::duration(cx.global::<Preferences>()),
                ));
            panels = self
                .minimized_windows(panels, tab, c, cx)
                .children(quick_terminal);
        }
        panels = panels
            .child(self.pane_border(tab, window, cx))
            .children(self.floating_snap_guide(c))
            .child(self.divider_snap_guide(c))
            .child(self.appearance_input(cx))
            .child(self.track_divider(cx))
            .child(self.track_floating(cx))
            .child(self.track_tab_detach(cx));
        let snapshot = cx.global::<crate::plugins::Plugins>().snapshot();
        let quick_panel = crate::quick_terminal::is_window(window.window_handle(), cx);
        let hide_toolbar = snapshot.bars.hide_default_toolbar || quick_panel;
        let toolbar_behavior = cx
            .global::<Preferences>()
            .text(rex_config::options::appearance::TOOLBAR);
        let hover_toolbar = !hide_toolbar && toolbar_behavior == "onHover";
        let dock_toolbar = !hide_toolbar && toolbar_behavior == "always";
        let navigation_bar = if layout != ToolbarLayout::Top && (dock_toolbar || hover_toolbar) {
            self.navigation_buttons(c, cx).map(|buttons| {
                div()
                    .h(px(chrome::TOOLBAR_SIZE))
                    .bg(gpui::rgba(
                        (c.background << 8) | u32::from(c.background_alpha),
                    ))
                    .map(|strip| match (dock_toolbar, layout) {
                        (true, ToolbarLayout::Left) => strip.rounded_tr(corner_radius),
                        (true, ToolbarLayout::Right) => strip.rounded_tl(corner_radius),
                        _ => strip.rounded_t(corner_radius),
                    })
                    .px(px(6.))
                    .pt(px(3.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .child(buttons)
            })
        } else {
            None
        };
        let toolbar = if hide_toolbar {
            None
        } else {
            let mut surface = c;
            if hover_toolbar {
                surface.background = c.panel;
                surface.background_alpha = 255;
            }
            self.appearance_toolbar(window, surface, cx)
        };
        let (docked_toolbar, floating_toolbar) = if dock_toolbar {
            (toolbar, None)
        } else {
            (None, toolbar)
        };
        let sidebar_width = self.sidebar_width(self.sidebar_visible && !quick_panel, window, cx);
        let sidebar_on_right = layout == ToolbarLayout::Right;
        let top_plugin_bars =
            self.render_plugin_bars(crate::plugins::manifest::Slot::TopBar, c, window, cx);
        let bottom_plugin_bars =
            self.render_plugin_bars(crate::plugins::manifest::Slot::BottomBar, c, window, cx);
        let toolbar_width =
            if dock_toolbar && matches!(layout, ToolbarLayout::Left | ToolbarLayout::Right) {
                chrome::TOOLBAR_SIZE
            } else {
                0.
            };
        let right_limit =
            (f32::from(window.viewport_size().width) - sidebar_width - toolbar_width - 244.)
                .max(0.);
        let right_width = if quick_panel
            || self.plugins.right_hidden
            || right_limit < 110.
            || !snapshot.has_slot(crate::plugins::manifest::Slot::RightSidebar)
        {
            0.
        } else {
            self.plugin_sidebar_width(right_limit, cx)
        };
        if right_width == 0. {
            self.hide_plugin_dock(window, cx);
        }
        let right_plugin_sidebar = self.render_right_sidebar_dock(right_width, c, cx);
        let plugin_sidebar_handle =
            self.plugin_sidebar_resize_handle(right_width, right_limit, c, cx);
        let plugin_overlays = self.render_plugin_overlays(c, window, cx);
        let mut workspace = div()
            .id("workspace")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .map(|s| match layout {
                ToolbarLayout::Top => s.flex_col(),
                ToolbarLayout::Bottom => s.flex_col_reverse(),
                ToolbarLayout::Left => s.flex_row(),
                ToolbarLayout::Right => s.flex_row_reverse(),
            })
            .overflow_hidden()
            .rounded(corner_radius)
            .text_color(rgb(c.text))
            .text_size(px(12.))
            .on_drag_move::<pane_drag::PaneDrag>(pane_drag::PaneDrag::track_window)
            .on_modifiers_changed(
                cx.listener(|ui, event: &gpui::ModifiersChangedEvent, _, cx| {
                    ui.tab_hint_timer = None;
                    if !ui.tab_hints.is_empty() {
                        ui.tab_hints.clear();
                        cx.notify();
                    }
                    let prefs = cx.global::<Preferences>();
                    let held = event.modifiers;
                    if held == gpui::Modifiers::default()
                        || !prefs.flag(rex_config::options::appearance::TAB_HINTS)
                    {
                        return;
                    }
                    let labels = ui.connection.session.keys.tab_shortcuts(held);
                    if !labels.is_empty() {
                        let delay = Duration::from_millis(
                            prefs.integer(rex_config::options::appearance::TAB_HINT_DELAY) as u64,
                        );
                        ui.tab_hint_timer = Some(cx.spawn(async move |view, cx| {
                            cx.background_executor().timer(delay).await;
                            let _ = view.update(cx, |ui, cx| {
                                ui.tab_hints = labels;
                                cx.notify();
                            });
                        }));
                    }
                }),
            )
            .capture_key_down(cx.listener(Self::key_down))
            .on_key_down(cx.listener(|ui, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && ui.dismiss_plugin_overlay(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_key_up(cx.listener(|ui, event: &gpui::KeyUpEvent, _, _| {
                ui.connection.session.keys.release(&event.keystroke)
            }))
            .when(c.specular, |root| root.child(chrome::specular_edge()))
            .children(docked_toolbar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .children(navigation_bar)
                    .children(top_plugin_bars)
                    .child(
                        div()
                            .flex()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .relative()
                                    .when(sidebar_on_right, |s| s.flex_row_reverse())
                                    .flex_1()
                                    .min_h_0()
                                    .min_w_0()
                                    .px(px(4.))
                                    .pb(px(4.))
                                    .child(
                                        canvas(
                                            |_, _, _| (),
                                            move |bounds, (), window, _| {
                                                let Some(panels) = panel_bounds.get() else {
                                                    return;
                                                };
                                                let scale = window.scale_factor();
                                                let covers = covers.iter().flat_map(|&rect| {
                                                    appearance::rounded_pane_cover(
                                                        appearance::pane_bounds(panels, rect)
                                                            .inset(inset),
                                                        pane_radius,
                                                        scale,
                                                    )
                                                });
                                                let sidebar = (sidebar_width > 0.).then(|| {
                                                    let left = if sidebar_on_right {
                                                        panels.right()
                                                    } else {
                                                        panels.left() - px(sidebar_width)
                                                    };
                                                    Bounds::new(
                                                        gpui::point(left, panels.top()),
                                                        gpui::size(
                                                            px(sidebar_width),
                                                            panels.size.height,
                                                        ),
                                                    )
                                                });
                                                for background in appearance::uncovered_bounds(
                                                    bounds,
                                                    covers.chain(sidebar),
                                                ) {
                                                    chrome::paint_window_surface(
                                                        background,
                                                        gpui::rgba(
                                                            (c.background << 8)
                                                                | u32::from(c.background_alpha),
                                                        ),
                                                        window,
                                                    );
                                                }
                                            },
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .when(sidebar_width > 0., |s| {
                                        s.child(
                                            div()
                                                .w(px(sidebar_width))
                                                .bg(gpui::rgba(
                                                    (c.panel << 8) | u32::from(c.background_alpha),
                                                ))
                                                .flex_shrink_0()
                                                .overflow_hidden()
                                                .flex()
                                                .flex_col()
                                                .child(self.render_left_sidebar_dock(
                                                    c,
                                                    window.window_handle(),
                                                    cx,
                                                )),
                                        )
                                    })
                                    .child(panels)
                                    .children(self.sidebar_resize_handle(
                                        sidebar_width,
                                        sidebar_on_right,
                                        c,
                                        cx,
                                    )),
                            )
                            .children(right_plugin_sidebar)
                            .children(plugin_sidebar_handle),
                    )
                    .children(bottom_plugin_bars),
            )
            .when(hover_toolbar, |s| s.child(self.toolbar_hover_listener(cx)))
            .when_some(floating_toolbar, |s, toolbar| {
                let overlay = div()
                    .absolute()
                    .occlude()
                    .when(corner_radius == px(0.), |overlay| overlay.shadow_md());
                s.child(
                    match layout {
                        ToolbarLayout::Top => overlay.top_0().left_0().right_0(),
                        ToolbarLayout::Bottom => overlay.bottom_0().left_0().right_0(),
                        ToolbarLayout::Left => overlay.left_0().top_0().bottom_0(),
                        ToolbarLayout::Right => overlay.right_0().top_0().bottom_0(),
                    }
                    .child(toolbar),
                )
            });
        if let Some(notice) = self.connection.session.notice.clone() {
            let position = cx
                .global::<Preferences>()
                .text(rex_config::options::activity::POSITION);
            workspace = workspace.child(
                div()
                    .absolute()
                    .left(px(12.))
                    .right(px(12.))
                    .flex()
                    .when(position.starts_with("top"), |s| s.top(px(12.)))
                    .when(!position.starts_with("top"), |s| s.bottom(px(12.)))
                    .when(position.ends_with("center"), |s| s.justify_center())
                    .when(position.ends_with("right"), |s| s.justify_end())
                    .child(
                        div()
                            .max_w_full()
                            .rounded(px(5.))
                            .bg(rgb(c.panel))
                            .px_2()
                            .py_1()
                            .child(connection_notice::render("workspace-notice", &notice, c)),
                    ),
            );
        }
        if let Some(mode) = &self.copy_input
            && self.picker.is_none()
        {
            let text = if mode.count == 0 {
                "Copy Mode".into()
            } else {
                format!("Copy Mode   {}", mode.count)
            };
            workspace = workspace.child(
                div()
                    .absolute()
                    .bottom(px(12.))
                    .right(px(14.))
                    .rounded(px(5.))
                    .bg(rgb(c.panel))
                    .px_2()
                    .py_1()
                    .child(text),
            );
        }
        if self.picker.is_none() {
            let show_hints = cx
                .global::<Preferences>()
                .flag(rex_config::options::terminal::SEQUENCE_HINTS);
            let keys = &self.connection.session.keys;
            let sequence_hints =
                if (show_hints || keys.hints_forced()) && keys.hint_delay().is_none() {
                    self.connection
                        .session
                        .keys
                        .sequence_hints(|action, args| self.can(action, args))
                } else {
                    Vec::new()
                };
            if !sequence_hints.is_empty() {
                workspace = workspace.child(
                    div()
                        .absolute()
                        .bottom(px(12.))
                        .left(px(14.))
                        .right(px(14.))
                        .flex()
                        .justify_end()
                        .child(
                            div()
                                .max_w_full()
                                .flex()
                                .flex_wrap()
                                .gap_x(px(12.))
                                .gap_y(px(2.))
                                .rounded(px(5.))
                                .bg(rgb(c.panel))
                                .border_1()
                                .border_color(rgb(c.line))
                                .px_2()
                                .py_1()
                                .children(sequence_hints),
                        ),
                );
            } else if self.copy_input.is_none()
                && let Some((badge, hints)) = self
                    .connection
                    .session
                    .keys
                    .mode_hint(|action, args| self.can(action, args))
            {
                let mut bar = div()
                    .max_w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(10.))
                    .gap_y(px(2.))
                    .rounded(px(5.))
                    .bg(rgb(c.panel))
                    .border_1()
                    .border_color(rgb(c.line))
                    .px_2()
                    .py_1()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(c.text))
                            .child(badge),
                    );
                if show_hints && !hints.is_empty() {
                    bar = bar.children(
                        hints
                            .into_iter()
                            .map(|item| div().text_color(rgb(c.muted)).child(item)),
                    );
                }
                workspace = workspace.child(
                    div()
                        .absolute()
                        .bottom(px(12.))
                        .left(px(14.))
                        .right(px(14.))
                        .flex()
                        .justify_end()
                        .child(bar),
                );
            }
        }
        workspace = workspace.children(plugin_overlays);
        if self.picker.is_some() {
            self.context_menu = None;
            workspace = workspace.child(self.picker_view(c, window, cx));
        } else if let Some(menu) = self.context_menu_view(c, window, cx) {
            workspace = workspace.child(menu);
        }
        workspace.children(window_resize_handles(window))
    }
}

fn label(text: &str, fallback: &str) -> String {
    if text.trim().is_empty() {
        fallback.to_owned()
    } else {
        text.to_owned()
    }
}
fn cycle(index: usize, len: usize, back: bool) -> Option<usize> {
    if len == 0 {
        None
    } else if back {
        Some((index + len - 1) % len)
    } else {
        Some((index + 1) % len)
    }
}
