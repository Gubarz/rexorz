use super::picker::{Picker, Placement, pane_move_targets};
use super::{Caller, HostId, PerformReceipt, Sheet, WorkspaceCommands, WorkspaceUi, cycle};
use crate::config::preferences::{Change, Preferences};
use gpui::{Context, IntoElement, ParentElement, Window};
use rex_api::workspace::{LayoutAction, TabOperation, TabPosition, WorkspaceAction};
use rex_commands::layout::{LayoutCommand, MoveDirection, TabSource, TransferTarget};
use serde_json::json;

mod close;
pub(super) use close::Close;
use close::{Decision, Prompt};

pub(super) struct CloseConfirmation {
    prompt: Prompt,
    action: WorkspaceAction,
    origin: CloseOrigin,
}

impl CloseConfirmation {
    pub(super) fn view(
        &self,
        chosen: usize,
        window: &Window,
        cx: &mut Context<WorkspaceUi>,
    ) -> gpui::AnyElement {
        use crate::settings::{confirmation::Confirmation, modal_backdrop};

        let panel = Confirmation {
            question: self.prompt.question,
            detail: self.prompt.detail.clone().into(),
            preview: None,
            buttons: self.prompt.buttons(),
            chosen,
            opt_out: self.prompt.opt_out,
        };
        modal_backdrop("close-confirmation-backdrop", WorkspaceUi::close_sheet, cx)
            .child(panel.panel(
                window,
                cx,
                WorkspaceUi::toggle_close_opt_out,
                WorkspaceUi::answer_bulk_close,
            ))
            .into_any_element()
    }
}

// Keep the receipt with the original worker even if the user switches hosts.
struct CloseOrigin {
    commands: WorkspaceCommands,
    request: Option<PerformReceipt>,
}

impl Drop for CloseOrigin {
    fn drop(&mut self) {
        if let Some(request) = self.request.take() {
            let _ = self
                .commands
                .reply_perform(request.call_id, Err(("refused", "Close cancelled")));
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

    pub(super) fn request_close(
        &mut self,
        host_id: HostId,
        target: Close,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self
            .host_connections()
            .find(|host| host.identity.id == host_id && !host.identity.read_only)
        else {
            return;
        };
        let current = self.connection.identity.id == host_id;
        let Some(commands) = host.session.commands.as_ref() else {
            // Tab groups and floating layers require a live worker even to start a close.
            if current && !matches!(target, Close::Tabs { .. } | Close::Layer(_)) {
                self.connection_notice(Some("Rex disconnected".into()), cx);
            }
            return;
        };
        let active = if current {
            self.tab().map(|tab| tab.window_id.as_str())
        } else {
            None
        };
        let decision = target.decide(
            host.session.state.as_deref(),
            active,
            |tab| host.activity.tab_has_unseen_activity(tab),
            |session, block| {
                host.pane_registry
                    .terminals
                    .has_unseen_output(session, block)
            },
        );
        match decision {
            Decision::Ignore => (),
            Decision::Send(action) if current => {
                self.send_with_hosts(action, Vec::new(), caller.take_receipt(), cx);
            }
            Decision::Send(action) => {
                let clear_selection = matches!(&action,
                    WorkspaceAction::Layout(LayoutAction::Tabs { session, .. }) if host.session.tab_selection.is_session(session)
                );
                if commands.send(action).is_err() {
                    self.connection.session.notice = Some("Rex disconnected".into());
                } else if clear_selection && let Some(host) = self.host_connection_mut(host_id) {
                    host.session.tab_selection.clear();
                }
                cx.notify();
            }
            Decision::Confirm { action, prompt } => {
                let confirmation = CloseConfirmation {
                    action,
                    prompt,
                    origin: CloseOrigin {
                        commands: commands.clone(),
                        request: if current { caller.take_receipt() } else { None },
                    },
                };
                if !cx.global::<Preferences>().flag(confirmation.prompt.setting) {
                    return self.execute_close(confirmation, cx);
                }
                self.open_sheet(
                    Sheet::ConfirmClose(Box::new(confirmation)),
                    String::new(),
                    window,
                    cx,
                );
            }
        }
    }

    pub(super) fn toggle_close_opt_out(&mut self, cx: &mut Context<Self>) {
        if let Some(Picker {
            kind: Sheet::ConfirmClose(confirm),
            ..
        }) = &mut self.picker
        {
            confirm.prompt.opt_out = !confirm.prompt.opt_out;
            cx.notify();
        }
    }

    pub(super) fn close_confirmation(&self) -> Option<(&Prompt, usize)> {
        let Picker {
            kind: Sheet::ConfirmClose(confirm),
            chosen,
            ..
        } = self.picker.as_ref()?
        else {
            return None;
        };
        Some((&confirm.prompt, *chosen))
    }

    pub(super) fn answer_bulk_close(
        &mut self,
        approved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Picker {
            kind: Sheet::ConfirmClose(confirmation),
            ..
        }) = self
            .picker
            .take_if(|p| matches!(p.kind, Sheet::ConfirmClose(_)))
        else {
            return;
        };
        self.close_sheet(window, cx);
        if approved {
            if let Some(setting) = confirmation.prompt.disable_on_accept() {
                self.save_preference(Change::Option(setting, json!(false)), None, cx);
            }
            self.execute_close(*confirmation, cx);
        }
    }

    fn execute_close(&mut self, confirmation: CloseConfirmation, cx: &mut Context<Self>) {
        let CloseConfirmation {
            action, mut origin, ..
        } = confirmation;
        let result = match origin.request.take() {
            Some(receipt) => origin.commands.perform_action(receipt, action),
            None => origin.commands.send(action),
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
                    && state.zip(self.tab()).is_some_and(|(state, tab)| {
                        pane_move_targets(state, &tab.window_id).next().is_some()
                    })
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
        let host = self.connection.identity.id;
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
                        return self.open_sheet(
                            Sheet::Placement(Placement::Transfer {
                                session: session.to_owned(),
                                window: tab.to_owned(),
                            }),
                            String::new(),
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
                let Some(view) = self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|s| s.view.as_ref())
                else {
                    return;
                };
                let target = Close::Session {
                    session: view.session_id.clone(),
                    from_menu: false,
                };
                return self.request_close(host, target, caller, window, cx);
            }
            LayoutCommand::TabClose => {
                let target = if !caller.is_external()
                    && let Some((session, windows)) = self.selected_tab_group()
                {
                    Close::Tabs {
                        session: session.to_owned(),
                        windows,
                    }
                } else {
                    let Some(tab) = self.tab() else { return };
                    Close::Tab(tab.window_id.clone())
                };
                return self.request_close(host, target, caller, window, cx);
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
                let Some(view) = self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|s| s.view.as_ref())
                else {
                    return;
                };
                let scoped =
                    !self.role.is_workspace() || !self.connection.pane_registry.detached.is_empty();
                let target = Close::other_tabs(
                    &view.session_id,
                    &tab.window_id,
                    scoped.then(|| self.local_tabs(view)),
                );
                return self.request_close(host, target, caller, window, cx);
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
                    && let Some(view) = self
                        .connection
                        .session
                        .state
                        .as_ref()
                        .and_then(|s| s.view.as_ref())
                {
                    self.open_sheet(
                        Sheet::Placement(Placement::Move {
                            session: view.session_id.clone(),
                            block: id.to_owned(),
                        }),
                        String::new(),
                        window,
                        cx,
                    );
                }
                return;
            }
            LayoutCommand::PaneMoveToNewTab | LayoutCommand::PaneCloseOthers => {
                let (Some(tab), Some(block)) = (self.tab(), self.active_id()) else {
                    return;
                };
                let window_id = tab.window_id.clone();
                let block_id = block.to_owned();
                if command == LayoutCommand::PaneCloseOthers {
                    let target = Close::OtherPanes {
                        window: window_id,
                        keep: block_id,
                    };
                    return self.request_close(host, target, caller, window, cx);
                }
                WorkspaceAction::Layout(LayoutAction::MovePane {
                    window_id,
                    block_id,
                    destination: None,
                })
            }
        };
        self.send_with_hosts(action, Vec::new(), caller.take_receipt(), cx);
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
