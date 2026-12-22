use super::activity_hosts::SidebarHostAction;
use super::*;
use gpui::{Div, MouseDownEvent, Stateful};

#[derive(Clone)]
pub(super) enum MenuTarget {
    Host(HostId),
    Session(String),
    Tab { session: String, id: String },
    Pane { session: String, id: String },
}

impl MenuTarget {
    fn session(&self) -> Option<&str> {
        match self {
            Self::Host(_) => None,
            Self::Session(session) | Self::Tab { session, .. } | Self::Pane { session, .. } => {
                Some(session)
            }
        }
    }
}

pub(super) struct ContextMenu {
    target: MenuTarget,
    position: Point<Pixels>,
    selected: Option<Command>,
}

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Host(SidebarHostAction),
    TransferTab,
    RestoreTab,
    MovePaneToTab,
    MergeTabs,
    MuteTabs,
    MoveTabs(bool),
    CopyLink,
    Rename,
    Close,
    ToggleFloating,
    MinimizeFloating,
    Move(bool),
    Split(Direction),
    ListeningPorts,
}

struct Item {
    label: &'static str,
    command: Command,
    enabled: bool,
}

fn menu_command(items: &[Item], selected: Option<Command>) -> Option<Command> {
    items
        .iter()
        .find(|item| item.enabled && selected.is_none_or(|command| item.command == command))
        .map(|item| item.command)
}

impl WorkspaceUi {
    pub(super) fn with_context_menu(
        &self,
        row: Stateful<Div>,
        target: MenuTarget,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        row.when(
            matches!(target, MenuTarget::Host(_))
                || self.connection.session.commands.is_some()
                    && !self.connection.identity.read_only,
            |row| {
                row.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |ui, event, _, cx| {
                        ui.open_context_menu(target.clone(), event, cx);
                    }),
                )
            },
        )
    }

    pub(super) fn open_context_menu(
        &mut self,
        target: MenuTarget,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.picker.is_some() || self.prompt.is_some() || self.menu_items(&target).is_none() {
            return false;
        }
        self.context_menu = Some(ContextMenu {
            target,
            position: event.position,
            selected: None,
        });
        self.connection.session.keys.reset();
        cx.stop_propagation();
        cx.notify();
        true
    }

    fn rename_target(&self, target: &MenuTarget) -> Option<(Sheet, String)> {
        let state = self.connection.session.state.as_ref()?;
        match target {
            MenuTarget::Host(_) => None,
            MenuTarget::Session(id) => state
                .sessions
                .iter()
                .find(|session| &session.session_id == id)
                .map(|session| (Sheet::RenameSession, session.label.clone())),
            MenuTarget::Tab { session, id } => state
                .session_view(session)?
                .windows
                .iter()
                .find(|tab| &tab.window_id == id)
                .map(|tab| (Sheet::RenameTab, tab.label.clone())),
            MenuTarget::Pane { session, id } => {
                if state.view.as_ref()?.session_id != *session {
                    return None;
                }
                Self::blocks(self.tab()?)
                    .into_iter()
                    .find(|(block, _)| &block.block_id == id)
                    .map(|(block, _)| (Sheet::RenamePane, block.label.clone()))
            }
        }
    }

    fn menu_items(&self, target: &MenuTarget) -> Option<Vec<Item>> {
        if let MenuTarget::Host(id) = target {
            let host = self
                .host_connections()
                .find(|host| host.identity.id == *id)?;
            return Some(
                SidebarHostAction::ALL
                    .into_iter()
                    .filter(|action| self.can_use_sidebar_host_action(host, *action))
                    .map(|action| Item {
                        label: action.label(),
                        command: Command::Host(action),
                        enabled: true,
                    })
                    .collect(),
            );
        }
        if self.connection.identity.read_only || self.connection.session.commands.is_none() {
            return None;
        }
        self.rename_target(target)?;
        let state = self.connection.session.state.as_ref()?;
        let item = |label, command| Item {
            label,
            command,
            enabled: true,
        };
        Some(match target {
            MenuTarget::Host(_) => return None,
            MenuTarget::Session(id) => {
                let index = state.sessions.iter().position(|s| &s.session_id == id)?;
                vec![
                    item("Rename Session", Command::Rename),
                    item("Copy Session Link", Command::CopyLink),
                    Item {
                        label: "Move Up",
                        command: Command::Move(false),
                        enabled: index > 0,
                    },
                    Item {
                        label: "Move Down",
                        command: Command::Move(true),
                        enabled: index + 1 < state.sessions.len(),
                    },
                    Item {
                        label: "Close Session",
                        command: Command::Close,
                        enabled: state.session_view(id).is_some(),
                    },
                ]
            }
            MenuTarget::Tab { session, id } => {
                let windows = self.tab_group(session, id);
                let grouped = windows.len() > 1;
                let mut items = Vec::new();
                if !grouped {
                    items.push(item("Rename Tab", Command::Rename));
                    items.push(item("Copy Tab Link", Command::CopyLink));
                }
                items.push(item("Toggle Mute", Command::MuteTabs));
                if self.connection.pane_registry.detached.contains_key(id) {
                    items.push(item("Restore to This Window", Command::RestoreTab));
                }
                if grouped {
                    for (label, forward) in
                        [("Move Tabs Backward", false), ("Move Tabs Forward", true)]
                    {
                        items.push(Item {
                            label,
                            command: Command::MoveTabs(forward),
                            enabled: self
                                .tab_group_position(session, &windows, forward)
                                .is_some(),
                        });
                    }
                }
                if self.can_transfer_tabs(session, &windows) {
                    items.push(item(
                        if grouped {
                            "Move Tabs to Session…"
                        } else {
                            "Move Tab to Session…"
                        },
                        Command::TransferTab,
                    ));
                }
                if self.tab_merge_target(session, &windows).is_some() {
                    items.push(item("Move into Current Tab", Command::MergeTabs));
                }
                items.push(item(
                    if grouped { "Close Tabs" } else { "Close Tab" },
                    Command::Close,
                ));
                items
            }
            MenuTarget::Pane { id, .. } => {
                let mut items = vec![item("Rename Pane", Command::Rename)];
                if self.listening_ports_available(Some(id)) {
                    items.push(item("Listening Ports…", Command::ListeningPorts));
                }
                if let Some(tab) = self.tab()
                    && self.pane_move_targets(&tab.window_id).next().is_some()
                {
                    items.push(item("Move Pane to Tab…", Command::MovePaneToTab));
                }
                if self.tab()?.layers.iter().any(|layer| {
                    layer.kind == "tiled" && layer.blocks.iter().any(|block| block.block_id == *id)
                }) {
                    items.push(item("Split Right", Command::Split(Direction::Right)));
                    items.push(item("Split Down", Command::Split(Direction::Down)));
                }
                if self.minimize_floating_pane(id).is_some() {
                    items.push(item("Minimize Floating Pane", Command::MinimizeFloating));
                }
                if let Some((title, _)) = self.floating_toggle(id) {
                    items.push(item(title, Command::ToggleFloating));
                }
                items.push(item("Close Pane", Command::Close));
                items
            }
        })
    }

    fn dismiss_context_menu(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        cx.notify();
    }

    fn run_menu_item(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ContextMenu { target, .. }) = self.context_menu.take() else {
            return;
        };
        cx.notify();
        let Some(items) = self.menu_items(&target) else {
            return;
        };
        if !items
            .iter()
            .any(|item| item.command == command && item.enabled)
        {
            return;
        }
        match command {
            Command::Host(action) => {
                if let MenuTarget::Host(id) = target {
                    self.use_sidebar_host_action(id, action, window, cx);
                }
            }
            Command::TransferTab => {
                if let MenuTarget::Tab { session, id } = target {
                    self.open_tab_transfer(session, id, window, cx);
                }
            }
            Command::RestoreTab => {
                if let MenuTarget::Tab { id, .. } = target
                    && let Some(child) = self.connection.pane_registry.detached.get(&id)
                {
                    let _ = child.update(cx, |_, window, _| window.remove_window());
                }
            }
            Command::ListeningPorts => {
                if let MenuTarget::Pane { id, .. } = target {
                    self.show_listening_ports(Some(id), window, cx);
                }
            }
            Command::MovePaneToTab => {
                if let MenuTarget::Pane { id, .. } = target {
                    self.open_pane_transfer(id, window, cx);
                }
            }
            Command::MergeTabs | Command::MuteTabs | Command::MoveTabs(_) => {
                let MenuTarget::Tab { session, id } = target else {
                    return;
                };
                let windows = self.tab_group(&session, &id);
                match command {
                    Command::MuteTabs => self.mute_tabs(windows, cx),
                    Command::MergeTabs => {
                        if let Some((destination, anchor)) =
                            self.tab_merge_target(&session, &windows)
                        {
                            let op = rex_api::workspace::TabOperation::Merge {
                                destination: destination.to_owned(),
                                anchor: anchor.to_owned(),
                                direction: Direction::Right,
                            };
                            self.send_tabs(session, windows, op, cx);
                        }
                    }
                    Command::MoveTabs(forward) => {
                        if let Some(before) = self.tab_group_position(&session, &windows, forward) {
                            self.send_tabs(
                                session,
                                windows,
                                rex_api::workspace::TabOperation::Reorder(before),
                                cx,
                            );
                        }
                    }
                    _ => unreachable!(),
                }
            }
            Command::CopyLink => {
                let (session, window) = match target {
                    MenuTarget::Session(id) => (id, None),
                    MenuTarget::Tab { session, id } => (session, Some(id)),
                    _ => return,
                };
                let instance = self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|s| s.server.instance_id.clone());
                let hosts = cx.global::<crate::workspace::hosts::RemoteHosts>();
                let saved_host = instance
                    .as_ref()
                    .and_then(|_| hosts.lease(&self.connection.identity.socket))
                    .and_then(|remote| hosts.saved_host(remote.endpoint()))
                    .map(|host| host.id.clone());
                let link = crate::launch_target::SessionLink {
                    saved_host,
                    session,
                    instance,
                    window,
                    block: None,
                };
                match link.url() {
                    Ok(url) => cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.into())),
                    Err(error) => self.connection_notice(Some(error.to_string()), cx),
                }
            }
            Command::Rename => {
                let Some((sheet, initial)) = self.rename_target(&target) else {
                    return;
                };
                let Some(session) = target.session().map(str::to_owned) else {
                    return;
                };
                let id = match target {
                    MenuTarget::Host(_) => return,
                    MenuTarget::Session(_) => None,
                    MenuTarget::Tab { id, .. } | MenuTarget::Pane { id, .. } => Some(id),
                };
                self.open_context_rename(sheet, initial, session, id, window, cx);
            }
            Command::Close => match target {
                MenuTarget::Host(_) => (),
                MenuTarget::Session(session) => {
                    self.close_session(session, true, window, cx);
                }
                MenuTarget::Tab { session, id } => {
                    let windows = self.tab_group(&session, &id);
                    self.close_tabs(session, windows, window, cx);
                }
                MenuTarget::Pane { id, .. } => {
                    let close = WorkspaceAction::CloseBlock(id);
                    if !self.confirm_bulk_close(&close, false, window, cx) {
                        self.send(close, cx);
                    }
                }
            },
            Command::Move(down) => {
                let (Some(state), Some(session)) =
                    (&self.connection.session.state, target.session())
                else {
                    return;
                };
                let Some(index) = state.sessions.iter().position(|s| s.session_id == session)
                else {
                    return;
                };
                let before_session_id = state
                    .sessions
                    .get(if down {
                        index + 2
                    } else {
                        index.saturating_sub(1)
                    })
                    .map(|session| session.session_id.clone());
                self.send(
                    WorkspaceAction::MoveSession {
                        session_id: session.to_owned(),
                        before_session_id,
                    },
                    cx,
                );
            }
            Command::Split(direction) => {
                if let MenuTarget::Pane { id, .. } = target {
                    self.send(
                        WorkspaceAction::Split {
                            block_id: id,
                            direction,
                        },
                        cx,
                    );
                }
            }
            Command::ToggleFloating | Command::MinimizeFloating => {
                if let MenuTarget::Pane { id, .. } = target {
                    let action = if command == Command::ToggleFloating {
                        self.floating_toggle(&id).map(|(_, action)| action)
                    } else {
                        self.minimize_floating_pane(&id)
                    };
                    if let Some(action) = action {
                        self.send(action, cx);
                    }
                }
            }
        }
    }

    pub(super) fn context_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(menu) = &self.context_menu else {
            return false;
        };
        let Some(items) = self.menu_items(&menu.target) else {
            self.dismiss_context_menu(cx);
            return false;
        };
        match event.keystroke.key.as_str() {
            "escape" => self.dismiss_context_menu(cx),
            "enter" => {
                if let Some(command) = menu_command(&items, menu.selected) {
                    self.run_menu_item(command, window, cx);
                }
            }
            "up" | "down" => {
                let up = event.keystroke.key == "up";
                let len = items.len();
                let start = items
                    .iter()
                    .position(|item| item.enabled && Some(item.command) == menu.selected)
                    .unwrap_or(if up { 0 } else { len.saturating_sub(1) });
                if let Some(menu) = &mut self.context_menu {
                    menu.selected = (1..=len)
                        .map(|step| (start + if up { len - step } else { step }) % len)
                        .find(|&index| items[index].enabled)
                        .map(|index| items[index].command);
                }
                cx.notify();
            }
            _ => {}
        }
        true
    }

    pub(super) fn context_menu_view(
        &self,
        chrome: Chrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.context_menu.as_ref()?;
        let items = self.menu_items(&menu.target)?;
        let viewport = window.viewport_size();
        let width = px(172.).min((viewport.width - px(8.)).max(px(1.)));
        let row_height = px(29.);
        let height = row_height * items.len() + px(10.);
        let x = menu
            .position
            .x
            .min(viewport.width - width - px(4.))
            .max(px(4.));
        let y = menu
            .position
            .y
            .min(viewport.height - height - px(4.))
            .max(px(4.));
        Some(
            div()
                .absolute()
                .inset_0()
                .id("context-menu-dismiss")
                .occlude()
                .on_any_mouse_down(cx.listener(|ui, _, _, cx| {
                    ui.dismiss_context_menu(cx);
                    cx.stop_propagation();
                }))
                .child(
                    div()
                        .absolute()
                        .left(x)
                        .top(y)
                        .w(width)
                        .id("context-menu")
                        .occlude()
                        .bg(rgb(chrome.panel))
                        .border_1()
                        .border_color(rgb(chrome.line))
                        .rounded(px(7.))
                        .shadow_md()
                        .p(px(4.))
                        .text_size(px(13.))
                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                        .children(items.into_iter().enumerate().map(|(index, item)| {
                            div()
                                .id(("context-menu-item", index))
                                .h(row_height)
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded(px(4.))
                                .text_color(rgb(if item.enabled {
                                    chrome.text
                                } else {
                                    chrome.muted
                                }))
                                .when(item.enabled && menu.selected == Some(item.command), |row| {
                                    row.bg(rgb(chrome.selected))
                                })
                                .when(item.enabled, |row| {
                                    row.cursor_pointer()
                                        .hover(move |row| row.bg(rgb(chrome.hover)))
                                        .on_click(cx.listener(move |ui, _, window, cx| {
                                            cx.stop_propagation();
                                            ui.run_menu_item(item.command, window, cx);
                                        }))
                                })
                                .child(div().truncate().child(item.label))
                        })),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_selection_survives_reordering_and_ignores_removed_commands() {
        let rename = Item {
            label: "Rename",
            command: Command::Rename,
            enabled: true,
        };
        let mut transfer = Item {
            label: "Move Tab",
            command: Command::TransferTab,
            enabled: true,
        };
        let selected = Some(transfer.command);
        let mut items = vec![rename, transfer];
        assert!(menu_command(&items, None) == Some(Command::Rename));
        items.swap(0, 1);
        assert!(menu_command(&items, selected) == selected);
        transfer = items.remove(0);
        assert!(menu_command(&items, selected).is_none());
        transfer.enabled = false;
        items.push(transfer);
        assert!(menu_command(&items, selected).is_none());
        assert!(menu_command(&[], selected).is_none());
    }
}
