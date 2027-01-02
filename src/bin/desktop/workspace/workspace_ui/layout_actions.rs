use super::{Caller, HostId, PerformReceipt, Sheet, WorkspaceCommands, WorkspaceUi, cycle, label};
use crate::config::preferences::{Change, Preferences};
use gpui::{Context, IntoElement, ParentElement, Window, div};
use rex_api::workspace::{
    LayoutAction, SessionInfo, TabOperation, TabPosition, WorkspaceAction, WorkspaceBlock,
    WorkspaceState, WorkspaceWindow,
};
use rex_commands::layout::{LayoutCommand, MoveDirection, TabSource, TransferTarget};
use rex_config::options::appearance::{CONFIRM_PANES, CONFIRM_SESSION};
use serde_json::json;
use std::collections::HashSet;

pub(super) struct CloseConfirmation {
    pub(super) question: &'static str,
    pub(super) button: &'static str,
    pub(super) detail: String,
    commands: WorkspaceCommands,
    request: Option<PerformReceipt>,
    action: WorkspaceAction,
    pub(super) opt_out: bool,
}

impl CloseConfirmation {
    fn setting(&self) -> &'static str {
        match self.action {
            WorkspaceAction::Layout(LayoutAction::CloseSession { .. }) => CONFIRM_SESSION,
            _ => CONFIRM_PANES,
        }
    }

    pub(super) fn buttons(&self) -> [&'static str; 2] {
        ["Cancel", self.button]
    }
}

impl Drop for CloseConfirmation {
    fn drop(&mut self) {
        if let Some(request) = self.request.take() {
            let _ = self
                .commands
                .reply_perform(request.call_id, Err(("refused", "Close cancelled")));
        }
    }
}

fn busy_detail(state: &WorkspaceState, block: &WorkspaceBlock) -> Option<String> {
    match state.pane_status(block) {
        Some("working") => Some(format!("{} is still working.", state.pane_title(block))),
        Some("blocked") => Some(format!(
            "{} is waiting on a response.",
            state.pane_title(block)
        )),
        _ => {
            let pid = state.foreground_job(block)?;
            let name = state.pane_program(block).unwrap_or("A process");
            Some(format!("{name} (PID {pid}) is still running."))
        }
    }
}

fn tab_position(direction: MoveDirection) -> TabPosition {
    match direction {
        MoveDirection::Backward => TabPosition::Backward,
        MoveDirection::Forward => TabPosition::Forward,
    }
}

impl WorkspaceUi {
    pub(super) fn can_transfer_tab(&self, session: &str, tab: &str) -> bool {
        self.role.shows_tab(session, tab)
            && !self.connection.identity.read_only
            && self.connection.session.commands.is_some()
            && !self.connection.pane_registry.detached.contains_key(tab)
            && self.connection.session.state.as_ref().is_some_and(|state| {
                state.server.supports_window_transfer()
                    && state
                        .sessions
                        .iter()
                        .any(|other| other.session_id != session)
                    && state.session_view(session).is_some_and(|view| {
                        view.windows.iter().any(|window| window.window_id == tab)
                    })
            })
    }

    pub(super) fn can_transfer_tabs(&self, session: &str, tabs: &[String]) -> bool {
        !tabs.is_empty() && tabs.iter().all(|tab| self.can_transfer_tab(session, tab))
    }

    pub(super) fn pane_move_targets<'a>(
        &'a self,
        window: &'a str,
    ) -> impl Iterator<Item = (&'a SessionInfo, &'a WorkspaceWindow)> + 'a {
        self.connection.session.state.iter().flat_map(move |state| {
            let active = state.view.as_ref().map(|view| view.session_id.as_str());
            state
                .sessions
                .iter()
                .filter(move |session| {
                    Some(session.session_id.as_str()) == active
                        || state.server.supports_window_transfer()
                })
                .flat_map(move |session| {
                    state
                        .session_view(&session.session_id)
                        .into_iter()
                        .flat_map(|view| &view.windows)
                        .filter(move |tab| {
                            tab.window_id != window
                                && tab.layers.iter().any(|l| !l.blocks.is_empty())
                        })
                        .map(move |tab| (session, tab))
                })
        })
    }

    pub(super) fn close_session(
        &mut self,
        session: String,
        always_confirm: bool,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let empty = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|state| state.session_view(&session))
            .is_some_and(|view| view.windows.is_empty());
        let close = WorkspaceAction::Layout(LayoutAction::CloseSession {
            session,
            confirmed: empty.then(HashSet::new),
        });
        if !self.confirm_bulk_close(&close, always_confirm && !empty, caller, window, cx) {
            self.send_with_hosts(close, Vec::new(), caller.take_receipt(), cx);
        }
    }

    pub(super) fn confirm_bulk_close(
        &mut self,
        action: &WorkspaceAction,
        always_confirm: bool,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.confirm_close_on(
            self.connection.identity.id,
            action,
            always_confirm,
            caller,
            window,
            cx,
        )
    }

    fn confirm_close_on(
        &mut self,
        host_id: HostId,
        action: &WorkspaceAction,
        always_confirm: bool,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use WorkspaceAction::{CloseBlock, CloseLayer, CloseWindow, Layout};
        let (question, button) = match action {
            CloseBlock(_) => ("Close this pane?", "Close Pane"),
            CloseLayer(_) => ("Close this floating layer?", "Close Layer"),
            CloseWindow(_) => ("Close this tab?", "Close Tab"),
            Layout(LayoutAction::Tabs {
                windows,
                operation: TabOperation::Close(_),
                ..
            }) if windows.len() == 1 => ("Close this tab?", "Close Tab"),
            Layout(LayoutAction::Tabs {
                operation: TabOperation::Close(_),
                ..
            }) => ("Close these tabs?", "Close Tabs"),
            Layout(LayoutAction::CloseSession { .. }) => ("Close this session?", "Close Session"),
            Layout(LayoutAction::CloseOtherTabs { .. }) => {
                ("Close the other tabs?", "Close Other Tabs")
            }
            Layout(LayoutAction::CloseOtherPanes { .. }) => {
                ("Close the other panes?", "Close Other Panes")
            }
            _ => return false,
        };
        let Some(host) = self
            .host_connections()
            .find(|host| host.identity.id == host_id)
        else {
            return false;
        };
        let Some(state) = host.session.state.as_ref() else {
            return false;
        };
        let view = match action {
            Layout(
                LayoutAction::CloseSession { session, .. } | LayoutAction::Tabs { session, .. },
            ) => state.session_view(session),
            _ => state.view.as_ref(),
        };
        let Some(view) = view else { return false };
        let targets = match action {
            Layout(layout) => {
                let Ok(targets) = layout.close_candidates(view) else {
                    return false;
                };
                targets
            }
            CloseBlock(_) | CloseWindow(_) | CloseLayer(_) => view
                .windows
                .iter()
                .flat_map(|tab| {
                    tab.layers
                        .iter()
                        .filter(|layer| match action {
                            CloseLayer(id) => layer.kind != "tiled" && layer.layer_id == *id,
                            _ => true,
                        })
                        .flat_map(|l| &l.blocks)
                        .map(|block| (tab.window_id.as_str(), block))
                })
                .filter(|(tab, block)| match action {
                    CloseBlock(id) => block.block_id == *id,
                    CloseWindow(id) => *tab == id,
                    CloseLayer(_) => true,
                    _ => false,
                })
                .collect(),
            _ => return false,
        };
        let current_host = self.connection.identity.id == host_id;
        let active = current_host
            .then(|| self.tab())
            .flatten()
            .map(|tab| tab.window_id.as_str());
        let output = host.pane_registry.output_watches.get(&view.session_id);
        let activity = targets.iter().find_map(|(tab, block)| {
            let background = active != Some(*tab);
            if let Some(detail) = busy_detail(state, block) {
                return Some(detail);
            }
            if !background
                && matches!(
                    action,
                    CloseWindow(_)
                        | CloseBlock(_)
                        | CloseLayer(_)
                        | Layout(LayoutAction::Tabs { .. })
                )
            {
                return None;
            }
            let message = if host.activity.tab_has_unseen_activity(tab) {
                "has unread activity in this tab"
            } else if background
                && output
                    .and_then(|watches| watches.get(&block.block_id))
                    .is_some_and(|watch| watch.is_unseen())
            {
                "has unseen terminal output"
            } else {
                return None;
            };
            Some(format!("{} {message}", state.pane_title(block)))
        });
        if activity.is_none() && !always_confirm {
            return false;
        }
        let detail = if matches!(action, CloseLayer(_)) {
            let count = targets.len();
            let mut message = match count {
                0 => return false,
                1 => "This closes one pane and stops its running programs.".to_owned(),
                _ => format!(
                    "This closes all {count} panes in the layer and stops their running programs."
                ),
            };
            if let Some(activity) = activity {
                message.push(' ');
                message.push_str(&activity);
            }
            message
        } else if always_confirm {
            let session = label(&view.label, "Session");
            activity.map_or_else(
                || format!("This closes every tab and pane in {session}."),
                |activity| format!("{session} · {activity}"),
            )
        } else {
            activity.unwrap_or_default()
        };
        let mut action = action.clone();
        if let Layout(
            LayoutAction::Tabs {
                operation: TabOperation::Close(confirmed),
                ..
            }
            | LayoutAction::CloseOtherTabs { confirmed, .. }
            | LayoutAction::CloseSession { confirmed, .. }
            | LayoutAction::CloseOtherPanes { confirmed, .. },
        ) = &mut action
        {
            *confirmed = Some(
                targets
                    .into_iter()
                    .map(|(_, b)| b.block_id.clone())
                    .collect(),
            );
        }
        let Some(commands) = host.session.commands.clone() else {
            return false;
        };
        let confirmation = CloseConfirmation {
            question,
            button,
            detail,
            commands,
            request: current_host.then(|| caller.take_receipt()).flatten(),
            action,
            opt_out: false,
        };
        self.request_close(confirmation, window, cx);
        true
    }

    pub(super) fn close_tabs(
        &mut self,
        session: String,
        windows: Vec<String>,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tabs_on(
            self.connection.identity.id,
            session,
            windows,
            caller,
            window,
            cx,
        );
    }

    pub(super) fn close_tabs_on(
        &mut self,
        host_id: HostId,
        session: String,
        windows: Vec<String>,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.host_connections().any(|host| {
            host.identity.id == host_id
                && host.session.commands.is_some()
                && !host.identity.read_only
        }) {
            return;
        }
        let action = WorkspaceAction::Layout(LayoutAction::Tabs {
            session,
            windows,
            operation: TabOperation::Close(None),
        });
        if self.confirm_close_on(host_id, &action, false, caller, window, cx) {
            return;
        }
        if host_id == self.connection.identity.id {
            return self.send_with_hosts(action, Vec::new(), caller.take_receipt(), cx);
        }
        if let Some(host) = self.host_connection_mut(host_id) {
            let clear_selection = matches!(&action,
                WorkspaceAction::Layout(LayoutAction::Tabs { session, .. }) if host.session.tab_selection.is_session(session)
            );
            if host
                .session
                .commands
                .as_ref()
                .is_none_or(|commands| commands.send(action).is_err())
            {
                self.connection.session.notice = Some("Rex disconnected".into());
            } else if clear_selection {
                host.session.tab_selection.clear();
            }
            cx.notify();
        }
    }

    fn request_close(
        &mut self,
        confirmation: CloseConfirmation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !cx.global::<Preferences>().flag(confirmation.setting()) {
            self.execute_close(confirmation, cx);
            return;
        }
        self.open_sheet(Sheet::ConfirmClose, String::new(), window, cx);
        if let Some(picker) = self
            .picker
            .as_mut()
            .filter(|p| p.kind == Sheet::ConfirmClose)
        {
            picker.confirmation = Some(confirmation);
        }
    }

    pub(super) fn toggle_close_opt_out(&mut self, cx: &mut Context<Self>) {
        if let Some(confirm) = self.picker.as_mut().and_then(|p| p.confirmation.as_mut()) {
            confirm.opt_out = !confirm.opt_out;
            cx.notify();
        }
    }

    pub(super) fn close_confirmation(&self) -> Option<(&CloseConfirmation, usize)> {
        let picker = self.picker.as_ref()?;
        Some((picker.confirmation.as_ref()?, picker.chosen))
    }

    pub(super) fn close_confirmation_view(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use crate::settings::{confirmation::Confirmation, modal_backdrop};

        let Some((confirm, chosen)) = self.close_confirmation() else {
            return div().into_any_element();
        };
        let panel = Confirmation {
            question: confirm.question,
            detail: confirm.detail.clone().into(),
            preview: None,
            buttons: confirm.buttons(),
            chosen,
            opt_out: confirm.opt_out,
        };
        modal_backdrop("close-confirmation-backdrop", Self::close_sheet, cx)
            .child(panel.panel(
                window,
                cx,
                Self::toggle_close_opt_out,
                Self::answer_bulk_close,
            ))
            .into_any_element()
    }

    pub(super) fn answer_bulk_close(
        &mut self,
        approved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let confirmation = self.picker.as_mut().and_then(|p| p.confirmation.take());
        self.close_sheet(window, cx);
        if let Some(confirmation) = confirmation
            && approved
        {
            if confirmation.opt_out {
                self.save_preference(
                    Change::Option(confirmation.setting(), json!(false)),
                    None,
                    cx,
                );
            }
            self.execute_close(confirmation, cx);
        }
    }

    fn execute_close(&mut self, mut confirmation: CloseConfirmation, cx: &mut Context<Self>) {
        let action = confirmation.action.clone();
        let result = match confirmation.request.take() {
            Some(receipt) => confirmation.commands.perform_action(receipt, action),
            None => confirmation.commands.send(action),
        };
        if result.is_err() {
            self.connection.session.notice = Some("Rex disconnected".into());
            cx.notify();
        }
    }

    pub(super) fn can_layout_action(&self, command: &LayoutCommand, external: bool) -> bool {
        let state = self.connection.session.state.as_ref();
        let view = state.and_then(|state| state.view.as_ref());
        match command {
            LayoutCommand::InvalidArguments => false,
            LayoutCommand::AgentsSetup => !self.connection.identity.read_only,
            _ if self.connection.identity.read_only
                || self.connection.session.commands.is_none() =>
            {
                false
            }
            LayoutCommand::Onboarding | LayoutCommand::ShortcutsEdit => true,
            LayoutCommand::SessionUndoClose => {
                self.role.is_workspace()
                    && state.is_some_and(|state| state.server.supports_undo_close())
            }
            LayoutCommand::SessionClose | LayoutCommand::PaneGoTo => view.is_some(),
            LayoutCommand::TabTransfer { source, .. } => {
                self.transfer_source(source).is_some_and(|(session, tab)| {
                    self.can_transfer_tabs(
                        session,
                        &self.transfer_tabs_for_action(session, tab, external),
                    )
                })
            }
            LayoutCommand::TabMoveToNewWindow => self.role.is_workspace() && self.tab().is_some(),
            LayoutCommand::TabClose => self.tab().is_some(),
            LayoutCommand::TabMove(direction) => {
                if !external && let Some((session, windows)) = self.selected_tab_group() {
                    return self
                        .tab_group_position(session, &windows, *direction == MoveDirection::Forward)
                        .is_some();
                }
                let (Some(tab), Some(view)) = (self.tab(), view) else {
                    return false;
                };
                view.windows
                    .iter()
                    .position(|w| w.window_id == tab.window_id)
                    .and_then(|from| tab_position(*direction).resolve(from, view.windows.len()))
                    .is_some()
            }
            LayoutCommand::TabCloseOthers => {
                self.tab().is_some()
                    && view.is_some_and(|view| self.local_tabs(view).nth(1).is_some())
            }
            LayoutCommand::PaneMoveToTab => {
                self.active_id().is_some()
                    && self
                        .tab()
                        .is_some_and(|tab| self.pane_move_targets(&tab.window_id).next().is_some())
            }
            LayoutCommand::PaneMoveToNewTab => self.active_id().is_some(),
            LayoutCommand::PaneCloseOthers => {
                self.active_id().is_some()
                    && self.tab().is_some_and(|tab| {
                        tab.layers.iter().map(|l| l.blocks.len()).sum::<usize>() > 1
                    })
            }
            LayoutCommand::PaneBalance => self.tab().is_some_and(|tab| {
                tab.layers
                    .iter()
                    .any(|l| l.layout.as_ref().is_some_and(|r| r.split.is_some()))
            }),
        }
    }

    pub(super) fn perform_layout_action(
        &mut self,
        command: LayoutCommand,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action = match command {
            LayoutCommand::InvalidArguments => return,
            LayoutCommand::Onboarding => WorkspaceAction::Layout(LayoutAction::Onboarding),
            LayoutCommand::AgentsSetup => {
                return self.install_agent_skill(caller.take_reply(), window, cx);
            }
            LayoutCommand::ShortcutsEdit => {
                if !self.can_open_action_sheet(caller) {
                    return;
                }
                return self.open_sheet(
                    Sheet::Shortcuts(Default::default()),
                    String::new(),
                    window,
                    cx,
                );
            }
            LayoutCommand::PaneGoTo => {
                if self.can_open_action_sheet(caller) {
                    self.open_navigator(window, cx);
                }
                return;
            }
            LayoutCommand::TabMoveToNewWindow => return self.detach_tab(window, cx),
            LayoutCommand::SessionUndoClose => WorkspaceAction::UndoClose,
            LayoutCommand::TabTransfer { source, target } => {
                let Some((session, tab)) = self.transfer_source(&source) else {
                    return;
                };
                let to = match target {
                    TransferTarget::Picker => {
                        if !self.can_open_action_sheet(caller) {
                            return;
                        }
                        return self.open_tab_transfer(
                            session.to_owned(),
                            tab.to_owned(),
                            window,
                            cx,
                        );
                    }
                    TransferTarget::Session(id) => id,
                    TransferTarget::Adjacent(direction) => {
                        let Some(state) = &self.connection.session.state else {
                            return;
                        };
                        let sessions = &state.sessions;
                        let Some(current) =
                            sessions.iter().position(|item| item.session_id == session)
                        else {
                            return;
                        };
                        let Some(next) = cycle(
                            current,
                            sessions.len(),
                            direction == MoveDirection::Backward,
                        ) else {
                            return;
                        };
                        sessions[next].session_id.clone()
                    }
                };
                let windows = self.transfer_tabs_for_action(session, tab, caller.is_external());
                return self.send_tabs(
                    session.to_owned(),
                    windows,
                    TabOperation::Transfer { to },
                    caller.take_receipt(),
                    cx,
                );
            }
            LayoutCommand::SessionClose => {
                if let Some(view) = self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|s| s.view.as_ref())
                {
                    self.close_session(view.session_id.clone(), false, caller, window, cx);
                }
                return;
            }
            LayoutCommand::TabClose => {
                if !caller.is_external()
                    && let Some((session, windows)) = self.selected_tab_group()
                {
                    return self.close_tabs(session.to_owned(), windows, caller, window, cx);
                }
                let Some(tab) = self.tab() else { return };
                WorkspaceAction::CloseWindow(tab.window_id.clone())
            }
            LayoutCommand::TabMove(direction) => {
                if !caller.is_external()
                    && let Some((session, windows)) = self.selected_tab_group()
                {
                    if let Some(before) = self.tab_group_position(
                        session,
                        &windows,
                        direction == MoveDirection::Forward,
                    ) {
                        self.send_tabs(
                            session.to_owned(),
                            windows,
                            TabOperation::Reorder(before),
                            caller.take_receipt(),
                            cx,
                        );
                    }
                    return;
                }
                let Some(tab) = self.tab() else { return };
                WorkspaceAction::Layout(LayoutAction::MoveTab {
                    window_id: tab.window_id.clone(),
                    position: tab_position(direction),
                })
            }
            LayoutCommand::TabCloseOthers => {
                let Some(tab) = self.tab() else { return };
                if !self.role.is_workspace() || !self.connection.pane_registry.detached.is_empty() {
                    let Some(view) = self
                        .connection
                        .session
                        .state
                        .as_ref()
                        .and_then(|s| s.view.as_ref())
                    else {
                        return;
                    };
                    let windows = self
                        .local_tabs(view)
                        .filter(|t| t.window_id != tab.window_id)
                        .map(|t| t.window_id.clone())
                        .collect();
                    return self.close_tabs(view.session_id.clone(), windows, caller, window, cx);
                }
                WorkspaceAction::Layout(LayoutAction::CloseOtherTabs {
                    window_id: tab.window_id.clone(),
                    confirmed: None,
                })
            }
            LayoutCommand::PaneBalance => {
                let Some(tab) = self.tab() else { return };
                WorkspaceAction::Layout(LayoutAction::Balance {
                    window_id: tab.window_id.clone(),
                })
            }
            LayoutCommand::PaneMoveToTab => {
                if let Some(id) = self.active_id()
                    && self.can_open_action_sheet(caller)
                {
                    self.open_pane_transfer(id.to_owned(), window, cx);
                }
                return;
            }
            LayoutCommand::PaneMoveToNewTab | LayoutCommand::PaneCloseOthers => {
                let (Some(tab), Some(block)) = (self.tab(), self.active_id()) else {
                    return;
                };
                let window_id = tab.window_id.clone();
                let block_id = block.to_owned();
                WorkspaceAction::Layout(if command == LayoutCommand::PaneCloseOthers {
                    LayoutAction::CloseOtherPanes {
                        window_id,
                        block_id,
                        confirmed: None,
                    }
                } else {
                    LayoutAction::MovePane {
                        window_id,
                        block_id,
                        destination: None,
                    }
                })
            }
        };
        if !self.confirm_bulk_close(&action, false, caller, window, cx) {
            self.send_with_hosts(action, Vec::new(), caller.take_receipt(), cx);
        }
    }

    fn transfer_tabs_for_action(&self, session: &str, window: &str, external: bool) -> Vec<String> {
        if external {
            vec![window.to_owned()]
        } else {
            self.tab_group(session, window)
        }
    }

    fn transfer_source<'a>(&'a self, source: &'a TabSource) -> Option<(&'a str, &'a str)> {
        if let TabSource::Window {
            session: Some(session),
            window,
        } = source
        {
            return Some((session, window));
        }
        let view = self.connection.session.state.as_ref()?.view.as_ref()?;
        let tab = match source {
            TabSource::Current => &self.tab()?.window_id,
            TabSource::Window { window, .. } => window,
        };
        Some((&view.session_id, tab))
    }
}
