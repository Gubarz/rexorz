use super::*;
use crate::settings::options::appearance::{CONFIRM_PANES, CONFIRM_SESSION, CONFIRM_WINDOW};
use rex_api::prompt::PerformRequest;
use rex_api::workspace::{LayoutAction, SessionInfo, TabOperation, TabPosition};

pub(super) const OPT_OUT: &str = "Don’t ask again";
pub(super) const CHECKBOX: usize = 2;

pub(super) struct CloseConfirmation {
    pub(super) question: &'static str,
    pub(super) button: &'static str,
    pub(super) detail: String,
    commands: WorkspaceCommands,
    request: Option<PerformRequest>,
    action: Option<WorkspaceAction>,
    pub(super) opt_out: bool,
}

impl CloseConfirmation {
    fn setting(&self) -> &'static str {
        match self.action {
            None => CONFIRM_WINDOW,
            Some(WorkspaceAction::Layout(LayoutAction::CloseSession { .. })) => CONFIRM_SESSION,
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

fn tab_position(action: &str, args: &Value) -> Option<TabPosition> {
    match action {
        "client.tab.move.backward" => Some(TabPosition::Backward),
        "client.tab.move.forward" => Some(TabPosition::Forward),
        "client.tab.move" => match args["direction"].as_str() {
            Some("backward") => Some(TabPosition::Backward),
            Some("forward") => Some(TabPosition::Forward),
            _ => None,
        },
        _ => None,
    }
}

impl WorkspaceUi {
    pub(super) fn can_transfer_tab(&self, session: &str, tab: &str) -> bool {
        self.pinned_tab
            .as_deref()
            .is_none_or(|pinned| pinned == tab)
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

    pub(super) fn should_close_window(window: &mut Window, cx: &mut gpui::App) -> bool {
        window
            .root::<Self>()
            .flatten()
            .is_none_or(|ui| ui.update(cx, |ui, cx| !ui.confirm_window_close(window, cx)))
    }

    pub(super) fn confirm_window_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.connection.identity.read_only {
            return false;
        }
        let session = &self.connection.session;
        let (Some(state), Some(commands)) = (&session.state, session.commands.clone()) else {
            return false;
        };
        let activity = self
            .active_accessible_tabs()
            .flat_map(|tab| &tab.layers)
            .flat_map(|layer| &layer.blocks)
            .find_map(|block| busy_detail(state, block));
        let Some(detail) = activity else { return false };
        let confirmation = CloseConfirmation {
            question: "Close this window?",
            button: "Close Window",
            detail: format!("{detail} The session will stay open."),
            commands,
            request: self.external_call.take(),
            action: None,
            opt_out: false,
        };
        self.request_close(confirmation, window, cx);
        true
    }

    pub(super) fn close_session(
        &mut self,
        session: String,
        always_confirm: bool,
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
        if !self.confirm_bulk_close(&close, always_confirm && !empty, window, cx) {
            self.send(close, cx);
        }
    }

    pub(super) fn confirm_bulk_close(
        &mut self,
        action: &WorkspaceAction,
        always_confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.confirm_close_on(
            self.connection.identity.id,
            action,
            always_confirm,
            window,
            cx,
        )
    }

    fn confirm_close_on(
        &mut self,
        host_id: HostId,
        action: &WorkspaceAction,
        always_confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use WorkspaceAction::{CloseBlock, CloseWindow, Layout};
        let (question, button) = match action {
            CloseBlock(_) => ("Close this pane?", "Close Pane"),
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
            CloseBlock(_) | CloseWindow(_) => view
                .windows
                .iter()
                .flat_map(|tab| {
                    tab.layers
                        .iter()
                        .flat_map(|l| &l.blocks)
                        .map(|block| (tab.window_id.as_str(), block))
                })
                .filter(|(tab, block)| match action {
                    CloseBlock(id) => block.block_id == *id,
                    CloseWindow(id) => *tab == id,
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
                    CloseWindow(_) | CloseBlock(_) | Layout(LayoutAction::Tabs { .. })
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
        let detail = if always_confirm {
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
            request: current_host.then(|| self.external_call.take()).flatten(),
            action: Some(action),
            opt_out: false,
        };
        self.request_close(confirmation, window, cx);
        true
    }

    pub(super) fn close_tabs(
        &mut self,
        session: String,
        windows: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tabs_on(self.connection.identity.id, session, windows, window, cx);
    }

    pub(super) fn close_tabs_on(
        &mut self,
        host_id: HostId,
        session: String,
        windows: Vec<String>,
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
        if self.confirm_close_on(host_id, &action, false, window, cx) {
            return;
        }
        if host_id == self.connection.identity.id {
            return self.send(action, cx);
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
            self.execute_close(confirmation, window, cx);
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
        use crate::settings::{Colors, list_action_button, modal_backdrop, modal_panel};

        let Some((confirm, chosen)) = self.close_confirmation() else {
            return div().into_any_element();
        };
        let c = Colors::appearance(window, cx);
        let footer = div().flex().flex_wrap().justify_end().gap(px(8.)).children(
            confirm
                .buttons()
                .into_iter()
                .enumerate()
                .map(|(index, label)| {
                    list_action_button(format!("close-confirmation-{index}"), label, c)
                        .when(index == 1, |button| button.bg(rgb(c.selected)))
                        .when(chosen == index, |button| button.border_color(rgb(c.accent)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.answer_bulk_close(index == 1, window, cx)
                        }))
                }),
        );
        modal_backdrop("close-confirmation-backdrop", Self::close_sheet, cx)
            .child(
                modal_panel("close-confirmation", c)
                    .text_color(rgb(c.text))
                    .text_size(px(14.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::BOLD)
                            .child(confirm.question),
                    )
                    .child(div().text_color(rgb(c.muted)).child(confirm.detail.clone()))
                    .child(
                        div()
                            .id("close-opt-out")
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .cursor_pointer()
                            .child(
                                div()
                                    .size(px(17.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(rgb(if chosen == CHECKBOX {
                                        c.accent
                                    } else {
                                        c.muted
                                    }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(confirm.opt_out, |box_| {
                                        box_.bg(rgb(c.selected)).child("✓")
                                    }),
                            )
                            .child(OPT_OUT)
                            .on_click(cx.listener(|ui, _, _, cx| ui.toggle_close_opt_out(cx))),
                    )
                    .child(footer),
            )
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
                self.save_preference(Change::Option(confirmation.setting(), json!(false)), cx);
            }
            self.execute_close(confirmation, window, cx);
        }
    }

    fn execute_close(
        &mut self,
        mut confirmation: CloseConfirmation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = confirmation.request.take();
        let Some(action) = confirmation.action.take() else {
            if let Some(request) = request {
                let _ = confirmation
                    .commands
                    .reply_perform(request.call_id, Ok(Value::Null));
            }
            window.remove_window();
            return;
        };
        let result = match &request {
            Some(request) => confirmation
                .commands
                .perform_action(request.clone(), action),
            None => confirmation.commands.send(action),
        };
        if result.is_err() {
            if let Some(request) = request {
                let _ = confirmation
                    .commands
                    .reply_perform(request.call_id, Err(("refused", "Rex disconnected")));
            }
            self.connection.session.notice = Some("Rex disconnected".into());
            cx.notify();
        }
    }

    pub(super) fn can_layout_action(&self, action: &str, args: &Value) -> Option<bool> {
        let editable =
            self.connection.session.commands.is_some() && !self.connection.identity.read_only;
        if editable
            && self.external_call.is_none()
            && let Some(position) = tab_position(action, args)
            && let Some((session, windows)) = self.selected_tab_group()
        {
            return Some(
                self.tab_group_position(session, &windows, position == TabPosition::Forward)
                    .is_some(),
            );
        }
        match action {
            "client.onboarding" | "client.shortcuts.edit" => return Some(editable),
            "client.agents.setup" => return Some(!self.connection.identity.read_only),
            "session.undo_close" => {
                return Some(
                    editable
                        && self.pinned_tab.is_none()
                        && self
                            .connection
                            .session
                            .state
                            .as_ref()
                            .is_some_and(|state| state.server.supports_undo_close()),
                );
            }
            "client.tab.move_to_next_session"
            | "client.tab.move_to_previous_session"
            | "client.tab.move_to_session" => {
                return Some(self.transfer_source(args).is_some_and(|(session, tab)| {
                    self.can_transfer_tabs(session, &self.transfer_tabs_for_action(session, tab))
                }));
            }
            "session.close" | "pane.go_to" => {
                return Some(
                    editable
                        && self
                            .connection
                            .session
                            .state
                            .as_ref()
                            .is_some_and(|s| s.view.is_some()),
                );
            }
            "client.tab.move_to_new_window" => {
                return Some(editable && self.pinned_tab.is_none() && self.tab().is_some());
            }
            _ => {}
        }
        let available = || {
            if self.connection.identity.read_only || self.connection.session.commands.is_none() {
                return None;
            }
            let tab = self.tab()?;
            let view = self.connection.session.state.as_ref()?.view.as_ref()?;
            let active = self.active_id();
            let count = view.windows.len();
            Some(match action {
                "client.tab.move" | "client.tab.move.backward" | "client.tab.move.forward" => {
                    let from = view
                        .windows
                        .iter()
                        .position(|w| w.window_id == tab.window_id)?;
                    tab_position(action, args)?.resolve(from, count).is_some()
                }
                "client.tab.close_others" => count > 1,
                "pane.move_to_tab" => {
                    active.is_some() && self.pane_move_targets(&tab.window_id).next().is_some()
                }
                "pane.move_to_new_tab" => active.is_some(),
                "pane.close_others" => {
                    active.is_some() && tab.layers.iter().map(|l| l.blocks.len()).sum::<usize>() > 1
                }
                "pane.balance" => tab
                    .layers
                    .iter()
                    .any(|l| l.layout.as_ref().is_some_and(|r| r.split.is_some())),
                _ => false,
            })
        };
        match action {
            "client.tab.move"
            | "client.tab.move.backward"
            | "client.tab.move.forward"
            | "client.tab.close_others"
            | "pane.move_to_tab"
            | "pane.move_to_new_tab"
            | "pane.close_others"
            | "pane.balance" => Some(available().unwrap_or(false)),
            _ => None,
        }
    }

    pub(super) fn perform_layout_action(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.external_call.is_none()
            && let Some((session, windows)) = self.selected_tab_group()
        {
            if action == "client.tab.close" {
                self.close_tabs(session.to_owned(), windows, window, cx);
                return true;
            }
            let operation = tab_position(action, args)
                .and_then(|position| {
                    self.tab_group_position(session, &windows, position == TabPosition::Forward)
                })
                .map(TabOperation::Reorder);
            if let Some(operation) = operation {
                self.send_tabs(session.to_owned(), windows, operation, cx);
                return true;
            }
        }
        match action {
            "client.onboarding" => {
                self.send(WorkspaceAction::Layout(LayoutAction::Onboarding), cx);
                return true;
            }
            "client.agents.setup" => {
                self.install_agent_skill(window, cx);
                return true;
            }
            "client.shortcuts.edit" => {
                self.open_sheet(Sheet::ShortcutActions, String::new(), window, cx);
                return true;
            }
            "pane.go_to" => {
                self.open_sheet(Sheet::Navigate, String::new(), window, cx);
                return true;
            }
            "client.tab.move_to_new_window" => {
                self.detach_tab(window, cx);
                return true;
            }
            "session.undo_close" => {
                self.send(WorkspaceAction::UndoClose, cx);
                return true;
            }
            "client.tab.move_to_next_session"
            | "client.tab.move_to_previous_session"
            | "client.tab.move_to_session" => {
                if let Some((session, tab)) = self.transfer_source(args) {
                    let windows = self.transfer_tabs_for_action(session, tab);
                    if !self.can_transfer_tabs(session, &windows) {
                        return true;
                    }
                    let session_id = session.to_owned();
                    let window_id = tab.to_owned();
                    let to = match action {
                        "client.tab.move_to_next_session"
                        | "client.tab.move_to_previous_session" => {
                            self.connection.session.state.as_ref().and_then(|state| {
                                let sessions = &state.sessions;
                                let current = sessions
                                    .iter()
                                    .position(|item| item.session_id == session)?;
                                let next = cycle(
                                    current,
                                    sessions.len(),
                                    action == "client.tab.move_to_previous_session",
                                )?;
                                Some(sessions[next].session_id.as_str())
                            })
                        }
                        _ => args["to_session_id"].as_str(),
                    };
                    if let Some(to) = to {
                        self.send_tabs(
                            session_id,
                            windows,
                            TabOperation::Transfer { to: to.to_owned() },
                            cx,
                        );
                    } else {
                        self.open_tab_transfer(session_id, window_id, window, cx);
                    }
                }
                return true;
            }
            "session.close" => {
                if let Some(view) = self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|s| s.view.as_ref())
                {
                    self.close_session(view.session_id.clone(), false, window, cx);
                }
                return true;
            }
            _ => {}
        }
        let Some(tab) = self.tab() else {
            return false;
        };
        let window_id = tab.window_id.clone();
        let mutation = match action {
            "client.tab.move" | "client.tab.move.backward" | "client.tab.move.forward" => {
                let Some(position) = tab_position(action, args) else {
                    return true;
                };
                LayoutAction::MoveTab {
                    window_id,
                    position,
                }
            }
            "client.tab.close_others" => LayoutAction::CloseOtherTabs {
                window_id,
                confirmed: None,
            },
            "pane.balance" => LayoutAction::Balance { window_id },
            "pane.move_to_tab" => {
                if let Some(id) = self.active_id() {
                    self.open_pane_transfer(id.to_owned(), window, cx);
                }
                return true;
            }
            "pane.move_to_new_tab" | "pane.close_others" => {
                let Some(block_id) = self.active_id().map(str::to_owned) else {
                    return true;
                };
                if action == "pane.close_others" {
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
                }
            }
            _ => return false,
        };
        let mutation = WorkspaceAction::Layout(mutation);
        if !self.confirm_bulk_close(&mutation, false, window, cx) {
            self.send(mutation, cx);
        }
        true
    }

    fn transfer_tabs_for_action(&self, session: &str, window: &str) -> Vec<String> {
        if self.external_call.is_some() {
            vec![window.to_owned()]
        } else {
            self.tab_group(session, window)
        }
    }

    fn transfer_source<'a>(&'a self, args: &'a Value) -> Option<(&'a str, &'a str)> {
        if let Some(session) = args["session_id"].as_str() {
            return Some((session, args["window_id"].as_str()?));
        }
        let view = self.connection.session.state.as_ref()?.view.as_ref()?;
        let tab = args["window_id"]
            .as_str()
            .or_else(|| self.tab().map(|tab| tab.window_id.as_str()))?;
        Some((&view.session_id, tab))
    }
}
