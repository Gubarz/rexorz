use super::{
    Chrome, HostId, Sheet, WorkspaceUi, activity_hosts::SidebarHostAction, hint, line_icon,
};
use futures_util::future::{Either, select};
use gpui::{
    Bounds, Context, Div, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, ScrollHandle,
    SharedString, Stateful, Window, div, prelude::*, px, rgb,
};
use rex_api::workspace::{Direction, WorkspaceAction, action::ActionOrigin, queries::MenuItem};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};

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
    block_items: Vec<BlockMenuItem>,
    levels: Vec<MenuLevel>,
    // Dropping the menu cancels delivery of a late reply, even for the same pane.
    load: Option<gpui::Task<()>>,
    hover: Option<(Command, gpui::Task<()>)>,
}

#[derive(Default)]
struct MenuLevel {
    parent: Option<usize>,
    scroll: ScrollHandle,
}

struct BlockMenuItem {
    label: SharedString,
    parent: Option<usize>,
    action: Option<String>,
    args: Value,
    disabled_reason: Option<SharedString>,
    destructive: bool,
    divider: bool,
}

fn block_items(
    creator: &str,
    items: Vec<MenuItem>,
    allowed: &HashSet<&str>,
    parent: Option<usize>,
    out: &mut Vec<BlockMenuItem>,
) {
    let start = out.len();
    let mut divider = parent.is_none();
    for item in items {
        if item.separator {
            divider = parent.is_none() || out.len() > start;
            continue;
        }
        if item.title.is_empty() {
            continue;
        }
        let action = if item.items.is_some() {
            None
        } else {
            let Some(name) = item.name() else {
                continue;
            };
            let action = format!("{creator}.{name}");
            if !allowed.contains(action.as_str()) {
                continue;
            }
            Some(action)
        };
        let label = if item.state.checked {
            format!("✓ {}", item.title)
        } else {
            item.title
        };
        let index = out.len();
        out.push(BlockMenuItem {
            label: label.into(),
            parent,
            action,
            args: item.state.args,
            disabled_reason: item.state.disabled_reason.map(Into::into),
            destructive: item.destructive,
            divider,
        });
        if let Some(children) = item.items {
            block_items(creator, children, allowed, Some(index), out);
            if out.len() == index + 1 {
                out.pop();
                continue;
            }
        }
        divider = false;
    }
}

impl ContextMenu {
    fn items(&self, ui: &WorkspaceUi, depth: usize) -> Option<Vec<Item>> {
        let parent = self.levels.get(depth)?.parent;
        let mut items = ui.menu_items(&self.target)?;
        if parent.is_some() {
            items.clear();
        }
        for (index, item) in self.block_items.iter().enumerate() {
            if item.parent == parent {
                items.push(Item {
                    label: item.label.clone(),
                    command: Command::Block(index),
                    enabled: item.disabled_reason.is_none(),
                });
            }
        }
        (!items.is_empty()).then_some(items)
    }

    fn submenu(&self, command: Command) -> Option<usize> {
        if let Command::Block(i) = command
            && self.block_items.get(i)?.action.is_none()
        {
            Some(i)
        } else {
            None
        }
    }

    fn open_branch(&mut self, depth: usize, command: Command) {
        self.levels.truncate(depth + 1);
        if let Some(index) = self.submenu(command) {
            self.levels.push(MenuLevel {
                parent: Some(index),
                ..Default::default()
            });
        }
        self.selected = None;
    }

    fn back(&mut self) -> bool {
        if self.levels.len() <= 1 {
            return false;
        }
        self.selected = self
            .levels
            .pop()
            .and_then(|level| level.parent)
            .map(Command::Block);
        true
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Host(SidebarHostAction),
    Block(usize),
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
    label: SharedString,
    command: Command,
    enabled: bool,
}

fn menu_command(items: &[Item], selected: Option<Command>) -> Option<Command> {
    items
        .iter()
        .find(|item| item.enabled && selected.is_none_or(|command| item.command == command))
        .map(|item| item.command)
}

fn content_hit(over_header: bool, grid: Bounds<Pixels>, position: Point<Pixels>) -> bool {
    !over_header
        && grid.contains(&position)
        && position.x < grid.right()
        && position.y < grid.bottom()
}

impl WorkspaceUi {
    pub(super) fn block_menu_creator(&self, id: &str) -> Option<&str> {
        let state = self.connection.session.state.as_ref()?;
        if !state.server.supports_block_actions() {
            return None;
        }
        let creator = self.block_creator(id)?;
        let method = format!("{creator}.menu");
        self.extra_actions()
            .any(|a| a.name == method)
            .then_some(creator)
    }

    fn load_block_menu(
        &self,
        target: &MenuTarget,
        over_header: bool,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Task<()>> {
        let MenuTarget::Pane { session, id } = target else {
            return None;
        };
        let pane = self.connection.pane_registry.terminals.get(id)?.read(cx);
        let frame = pane.frame.as_ref()?;
        let mut grid = pane.grid_bounds();
        grid.size.width = grid
            .size
            .width
            .min(pane.metrics.width * f32::from(frame.cols));
        grid.size.height = grid
            .size
            .height
            .min(pane.metrics.height * f32::from(frame.rows));
        if !content_hit(over_header, grid, position) {
            return None;
        }
        let cell = pane.hit_cell(position)?;
        let creator = self.block_menu_creator(id)?.to_owned();
        let commands = self.connection.session.commands.clone()?;
        let session = session.clone();
        let block = id.clone();
        Some(cx.spawn(async move |ui, cx| {
            // Lay out the menu once. A slow block gets the standard pane menu.
            let timeout = cx.background_executor().timer(Duration::from_millis(200));
            let query = commands.block_menu(session, block, cell.col, cell.row);
            let reply = select(Box::pin(query), timeout).await;
            let _ = ui.update(cx, |ui, cx| {
                let mut items = Vec::new();
                if let Either::Left((Ok(response), _)) = reply {
                    let allowed = ui
                        .extra_actions()
                        .filter(|a| super::actions::palette_action(a, Some(&creator)))
                        .map(|a| a.name.as_str())
                        .collect();
                    block_items(&creator, response.items, &allowed, None, &mut items);
                }
                if let Some(menu) = &mut ui.context_menu {
                    menu.load = None;
                    menu.block_items = items;
                    cx.notify();
                }
            });
        }))
    }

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
                        ui.open_context_menu(target.clone(), true, event, cx);
                    }),
                )
            },
        )
    }

    pub(super) fn open_context_menu(
        &mut self,
        target: MenuTarget,
        over_header: bool,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.picker.is_some() || self.prompt.is_some() || self.menu_items(&target).is_none() {
            return false;
        }
        self.context_menu = Some(ContextMenu {
            load: self.load_block_menu(&target, over_header, event.position, cx),
            hover: None,
            block_items: Vec::new(),
            levels: vec![MenuLevel::default()],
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
                        label: action.label().into(),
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
        let item = |label: &'static str, command| Item {
            label: label.into(),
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
                        label: "Move Up".into(),
                        command: Command::Move(false),
                        enabled: index > 0,
                    },
                    Item {
                        label: "Move Down".into(),
                        command: Command::Move(true),
                        enabled: index + 1 < state.sessions.len(),
                    },
                    Item {
                        label: "Close Session".into(),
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
                            label: label.into(),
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
                if self.connection.listening_ports_available(Some(id)) {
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

    fn run_menu_item(
        &mut self,
        depth: usize,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut menu) = self.context_menu.take() else {
            return;
        };
        cx.notify();
        let Some(items) = menu.items(self, depth) else {
            return;
        };
        if !items
            .iter()
            .any(|item| item.command == command && item.enabled)
        {
            return;
        }
        menu.hover = None;
        if menu.submenu(command).is_some() {
            menu.open_branch(depth, command);
            menu.selected = menu
                .items(self, depth + 1)
                .and_then(|rows| menu_command(&rows, None));
            self.context_menu = Some(menu);
            return;
        }
        let target = menu.target;
        match command {
            Command::Block(index) => {
                if let MenuTarget::Pane { id, .. } = target
                    && let Some(item) = menu.block_items.get(index)
                    && let Some(action) = &item.action
                    && let Some(creator) = self.block_menu_creator(&id)
                    && self.extra_actions().any(|a| {
                        a.name == *action && super::actions::palette_action(a, Some(creator))
                    })
                {
                    self.send(
                        WorkspaceAction::PerformServer {
                            action: action.clone(),
                            args: item.args.clone(),
                            origin: ActionOrigin::Palette,
                            block_id: Some(id),
                        },
                        cx,
                    );
                }
            }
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
                    && let Some(child) = self.connection.pane_registry.detached.remove(&id)
                {
                    let _ = child.update(cx, |ui, window, cx| {
                        if let Some(group) = &mut ui.connection.pane_registry.detached_from {
                            group.tabs.remove(&id);
                            ui.reconcile(window, cx);
                            cx.notify();
                        }
                    });
                    self.reconcile(window, cx);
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
        if let Some(menu) = &mut self.context_menu {
            menu.hover = None;
        }
        let Some(menu) = &self.context_menu else {
            return false;
        };
        if menu.load.is_some() {
            if event.keystroke.key == "escape" {
                self.dismiss_context_menu(cx);
            }
            return true;
        }
        let depth = menu.levels.len() - 1;
        let Some(items) = menu.items(self, depth) else {
            self.dismiss_context_menu(cx);
            return false;
        };
        match event.keystroke.key.as_str() {
            "left" | "escape" if depth > 0 => {
                if let Some(menu) = &mut self.context_menu {
                    menu.back();
                    cx.notify();
                }
            }
            "escape" => self.dismiss_context_menu(cx),
            "enter" | "right" => {
                if let Some(command) = menu_command(&items, menu.selected)
                    && (event.keystroke.key == "enter" || menu.submenu(command).is_some())
                {
                    self.run_menu_item(depth, command, window, cx);
                }
            }
            "up" | "down" => {
                let up = event.keystroke.key == "up";
                let len = items.len();
                let start = items
                    .iter()
                    .position(|item| item.enabled && Some(item.command) == menu.selected)
                    .unwrap_or(if up { 0 } else { len.saturating_sub(1) });
                if let Some(menu) = &mut self.context_menu
                    && let Some(index) = (1..=len)
                        .map(|step| (start + if up { len - step } else { step }) % len)
                        .find(|&index| items[index].enabled)
                {
                    menu.selected = Some(items[index].command);
                    menu.levels[depth].scroll.scroll_to_item(index);
                }
                cx.notify();
            }
            _ => {}
        }
        true
    }

    fn hover_menu_item(
        &mut self,
        depth: usize,
        command: Command,
        enabled: bool,
        inside: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        if !inside {
            if menu
                .hover
                .as_ref()
                .is_some_and(|(pending, _)| *pending == command)
            {
                menu.hover = None;
            }
            if menu.selected == Some(command) {
                menu.selected = None;
                cx.notify();
            }
            return;
        }

        menu.hover = None;
        if menu.selected.take().is_some() {
            cx.notify();
        }
        let child = menu.levels.get(depth + 1).and_then(|l| l.parent);
        let next = if enabled { menu.submenu(command) } else { None };
        if child == next {
            return;
        }
        if child.is_none() {
            menu.open_branch(depth, command);
            cx.notify();
            return;
        }
        // Don't close an open child while the pointer crosses siblings diagonally.
        let delay = cx.spawn(async move |ui, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = ui.update(cx, |ui, cx| {
                if let Some(menu) = &mut ui.context_menu {
                    menu.hover = None;
                    if next.is_some() {
                        menu.open_branch(depth, command);
                    } else {
                        menu.levels.truncate(depth + 1);
                    }
                    cx.notify();
                }
            });
        });
        menu.hover = Some((command, delay));
    }

    pub(super) fn context_menu_view(
        &self,
        chrome: Chrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.context_menu.as_ref()?;
        let viewport = window.viewport_size();
        let width = px(if menu.block_items.is_empty() {
            172.
        } else {
            248.
        })
        .min((viewport.width - px(8.)).max(px(1.)));
        let row_height = px(29.);
        let mut x = menu
            .position
            .x
            .min(viewport.width - width - px(4.))
            .max(px(4.));
        let mut y = menu.position.y;
        // Continue in the same direction until the next panel would be clipped.
        let mut open_left = false;
        let mut overlay = div()
            .absolute()
            .inset_0()
            .id("context-menu-dismiss")
            .occlude()
            .on_any_mouse_down(cx.listener(|ui, _, _, cx| {
                ui.dismiss_context_menu(cx);
                cx.stop_propagation();
            }));
        if menu.load.is_some() {
            return Some(overlay.into_any_element());
        }
        for (depth, level) in menu.levels.iter().enumerate() {
            let Some(items) = menu.items(self, depth) else {
                break;
            };
            let height = row_height * items.len() + px(10.);
            y = y.min(viewport.height - height - px(4.)).max(px(4.));
            let child = menu
                .levels
                .get(depth + 1)
                .and_then(|l| l.parent)
                .map(Command::Block);
            let active = child.or(menu.selected);
            let anchor = child.and_then(|cmd| items.iter().position(|i| i.command == cmd));
            let right_edge = viewport.width - px(4.);
            open_left = (open_left && x - width >= px(4.)) || x + width * 2. > right_edge;
            overlay = overlay.child(
                div()
                    .absolute()
                    .left(x)
                    .top(y)
                    .w(width)
                    .id(("context-menu", depth))
                    .max_h((viewport.height - px(8.)).max(px(1.)))
                    .track_scroll(&level.scroll)
                    .overflow_y_scroll()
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
                        let block = match item.command {
                            Command::Block(i) => menu.block_items.get(i),
                            _ => None,
                        };
                        let submenu = menu.submenu(item.command).is_some();
                        div()
                            .id(("context-menu-item", index))
                            .h(row_height)
                            .px_2()
                            .flex()
                            .items_center()
                            .rounded(px(4.))
                            .when(block.is_some_and(|b| b.divider), |row| {
                                row.border_t_1().border_color(rgb(chrome.line))
                            })
                            .text_color(rgb(if !item.enabled {
                                chrome.muted
                            } else if block.is_some_and(|b| b.destructive) {
                                if chrome.dark { 0xff9189 } else { 0xb42318 }
                            } else {
                                chrome.text
                            }))
                            .when(item.enabled && active == Some(item.command), |row| {
                                row.bg(rgb(chrome.selected))
                            })
                            .when_some(
                                block.and_then(|b| b.disabled_reason.clone()),
                                |row, reason| {
                                    row.tooltip(move |window, cx| hint(reason.clone(), window, cx))
                                },
                            )
                            .on_hover(cx.listener(move |ui, inside, _, cx| {
                                ui.hover_menu_item(depth, item.command, item.enabled, *inside, cx);
                            }))
                            .when(item.enabled, |row| {
                                row.cursor_pointer()
                                    .hover(move |row| row.bg(rgb(chrome.hover)))
                                    .on_click(cx.listener(move |ui, _, window, cx| {
                                        cx.stop_propagation();
                                        ui.run_menu_item(depth, item.command, window, cx);
                                    }))
                            })
                            .child(div().flex_1().min_w_0().truncate().child(item.label))
                            .when(submenu, |row| {
                                row.child(if open_left {
                                    line_icon(&[&[(10, 3), (5, 8), (10, 13)]])
                                } else {
                                    line_icon(&[&[(6, 3), (11, 8), (6, 13)]])
                                })
                            })
                    })),
            );
            let Some(index) = anchor else { break };
            y += row_height * index + level.scroll.offset().y;
            x = if open_left {
                (x - width).max(px(4.))
            } else {
                x + width
            };
        }
        Some(overlay.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Command, ContextMenu, Item, MenuLevel, MenuTarget, block_items, content_hit, menu_command,
    };
    use gpui::{Bounds, Point, px};
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn block_menu_keeps_target_arguments_and_nested_actions() -> serde_json::Result<()> {
        let mut entries = Vec::new();
        block_items(
            "demo",
            serde_json::from_value(json!([
                {"title":"Rename","action":"rename","args":{"path":"here"}},
                {"title":"Delete","action":"delete","destructive":true,"disabled_reason":"Read only"},
                {"separator":true},
                {"title":"View","items":[{"title":"Text","items":[{"title":"Wrap","action":"wrap","checked":true}]}]},
                {"title":"Empty","items":[]},
                {"title":"Method only","method":"rename"},
                {"title":"Invalid","action":"another.action"}
            ]))?,
            &HashSet::from(["demo.rename", "demo.delete", "demo.wrap"]),
            None,
            &mut entries,
        );
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].action.as_deref(), Some("demo.rename"));
        assert_eq!(entries[0].args, json!({"path":"here"}));
        assert!(entries[1].destructive && !entries[1].divider);
        assert_eq!(entries[1].label.as_ref(), "Delete");
        assert_eq!(entries[1].disabled_reason, Some("Read only".into()));
        assert!(entries[2].divider);
        assert_eq!(entries[2].label.as_ref(), "View");
        assert_eq!(entries[4].label.as_ref(), "✓ Wrap");
        assert_eq!(entries[4].parent, Some(3));
        assert_eq!(entries[3].parent, Some(2));
        let mut menu = ContextMenu {
            target: MenuTarget::Pane {
                session: "s".into(),
                id: "b".into(),
            },
            position: Point::default(),
            block_items: entries,
            selected: None,
            levels: vec![MenuLevel::default()],
            load: None,
            hover: None,
        };
        menu.open_branch(0, Command::Block(2));
        menu.open_branch(1, Command::Block(3));
        assert_eq!(menu.levels.len(), 3);
        assert!(menu.back());
        assert!(menu.selected == Some(Command::Block(3)));
        assert!(menu.back());
        assert!(menu.selected == Some(Command::Block(2)));
        assert!(!menu.back());
        Ok(())
    }

    #[test]
    fn content_menu_requires_a_body_cell() {
        let body = gpui::point(px(14.), px(30.));
        let grid = Bounds::new(body, gpui::size(px(100.), px(90.)));
        assert!(content_hit(false, grid, body));
        assert!(!content_hit(true, grid, body));
        assert!(!content_hit(false, grid, gpui::point(px(13.), px(40.))));
        assert!(!content_hit(false, grid, gpui::point(px(114.), px(40.))));
        assert!(!content_hit(false, grid, gpui::point(px(15.), px(120.))));
    }

    #[test]
    fn filtered_actions_do_not_consume_dividers_or_leave_empty_groups() -> serde_json::Result<()> {
        let mut entries = Vec::new();
        block_items(
            "demo",
            serde_json::from_value(json!([
                {"title":"Hidden","action":"hidden"},
                {"title":"First","action":"first"},
                {"separator":true},
                {"title":"Empty","items":[{"title":"Hidden","action":"hidden"}]},
                {"title":"Hidden","action":"hidden"},
                {"title":"More","items":[{"separator":true},{"title":"First","action":"first"}]}
            ]))?,
            &HashSet::from(["demo.first"]),
            None,
            &mut entries,
        );
        assert_eq!(entries.len(), 3);
        assert!(entries[0].divider && entries[1].divider);
        assert!(!entries[2].divider);
        assert_eq!(entries[2].parent, Some(1));
        Ok(())
    }

    #[test]
    fn keyboard_selection_survives_reordering_and_ignores_removed_commands() {
        let rename = Item {
            label: "Rename".into(),
            command: Command::Rename,
            enabled: true,
        };
        let mut transfer = Item {
            label: "Move Tab".into(),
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
