use super::picker::{Placement, pane_move_targets};
use super::{
    Caller, HostId, Sheet, WorkspaceUi, activity_hosts::SidebarHostAction, layout_actions::Close,
};
use crate::workspace::selection;
use futures_util::future::{Either, select};
use gpui::{
    AppContext, Bounds, Context, Div, Entity, EntityId, InteractiveElement, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, Stateful, Subscription, Window,
    prelude::FluentBuilder,
};
use rex_api::workspace::{
    Direction, WorkspaceAction,
    action::ActionOrigin,
    queries::{BlockMenu, MenuItem},
};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};

mod panel;
use panel::{Event, Panel};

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
    pub(super) panel: Entity<Panel>,
    target: MenuTarget,
    actions: Vec<(String, Value)>,
    _refresh: Subscription,
    _load: Option<gpui::Task<()>>,
}

#[derive(Default)]
struct BlockItems {
    actions: Vec<(String, Value)>,
    submenus: Vec<Vec<Item>>,
}

impl BlockItems {
    fn rows(
        &mut self,
        creator: &str,
        items: Vec<MenuItem>,
        allowed: &HashSet<&str>,
        root: bool,
    ) -> Vec<Item> {
        let mut rows = Vec::new();
        let mut divider = root;
        for item in items {
            if item.separator {
                divider = root || !rows.is_empty();
                continue;
            }
            if item.title.is_empty() {
                continue;
            }
            let command = if let Some(children) = item.items {
                let children = self.rows(creator, children, allowed, false);
                if children.is_empty() {
                    continue;
                }
                self.submenus.push(children);
                Command::Submenu(self.submenus.len() - 1)
            } else {
                let Some(name) = item.name() else { continue };
                let action = format!("{creator}.{name}");
                if !allowed.contains(action.as_str()) {
                    continue;
                }
                self.actions.push((action, item.state.args));
                Command::Block(self.actions.len() - 1)
            };
            let label = if item.state.checked {
                format!("✓ {}", item.title)
            } else {
                item.title
            };
            rows.push(Item {
                label: label.into(),
                command,
                enabled: item.state.disabled_reason.is_none(),
                disabled_reason: item.state.disabled_reason.map(Into::into),
                destructive: item.destructive,
                divider,
            });
            divider = false;
        }
        rows
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Host(SidebarHostAction),
    Block(usize),
    Submenu(usize),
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

impl Command {
    fn is_block(self) -> bool {
        matches!(self, Self::Block(_) | Self::Submenu(_))
    }

    fn available(self, root: Option<&[Item]>) -> bool {
        root.is_some_and(|rows| {
            matches!(self, Self::Block(_))
                || rows.iter().any(|item| item.command == self && item.enabled)
        })
    }
}

struct Item {
    label: SharedString,
    command: Command,
    enabled: bool,
    disabled_reason: Option<SharedString>,
    destructive: bool,
    divider: bool,
}

impl Item {
    fn new(label: &'static str, command: Command) -> Self {
        Self {
            label: label.into(),
            command,
            enabled: true,
            disabled_reason: None,
            destructive: false,
            divider: false,
        }
    }
}

// A timed-out request still presents the pane menu. A replaced menu gets no update at all.
fn block_reply(
    request: EntityId,
    visible: EntityId,
    creator: &str,
    current: Option<&str>,
    response: Option<BlockMenu>,
) -> Option<Vec<MenuItem>> {
    if request != visible {
        return None;
    }
    Some(
        response
            .filter(|_| current == Some(creator))
            .map(|reply| reply.items)
            .unwrap_or_default(),
    )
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
        panel: EntityId,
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
            let query = commands.block_menu(session, block.clone(), cell.col, cell.row);
            let reply = match select(Box::pin(query), timeout).await {
                Either::Left((response, _)) => response.ok(),
                Either::Right(_) => None,
            };
            let _ = ui.update(cx, |ui, cx| {
                let Some(menu) = &ui.context_menu else { return };
                let Some(items) = block_reply(
                    panel,
                    menu.panel.entity_id(),
                    &creator,
                    ui.block_menu_creator(&block),
                    reply,
                ) else {
                    return;
                };
                let mut blocks = BlockItems::default();
                let allowed = ui
                    .extra_actions()
                    .filter(|a| super::actions::palette_action(a, Some(&creator)))
                    .map(|a| a.name.as_str())
                    .collect();
                let rows = blocks.rows(&creator, items, &allowed, true);
                if let Some(menu) = &mut ui.context_menu {
                    menu.actions = blocks.actions;
                    menu.panel.update(cx, |panel, cx| {
                        panel.loaded(rows, blocks.submenus);
                        cx.notify();
                    });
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
                    cx.listener(move |ui, event, window, cx| {
                        ui.open_context_menu(target.clone(), true, event, window, cx);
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
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.picker.is_some() || self.prompt.is_some() {
            return false;
        }
        let Some(root) = self.menu_items(&target) else {
            return false;
        };
        let panel = cx.new(|_| Panel::new(event.position, root));
        let load =
            self.load_block_menu(&target, panel.entity_id(), over_header, event.position, cx);
        panel.update(cx, |panel, _| panel.loading = load.is_some());
        cx.subscribe_in(&panel, window, |ui, panel, event: &Event, window, cx| {
            let Some(menu) = ui.context_menu.take_if(|menu| menu.panel == *panel) else {
                return;
            };
            cx.notify();
            if let Event::Activate(command) = *event {
                ui.run_menu_item(menu, command, window, cx);
            }
        })
        .detach();
        let refresh = cx.observe_self(|ui, cx| {
            let Some(menu) = &ui.context_menu else { return };
            if let Some(root) = ui.menu_items(&menu.target) {
                menu.panel.update(cx, |panel, _| panel.refresh(root));
            } else {
                ui.context_menu = None;
            }
        });
        self.context_menu = Some(ContextMenu {
            target,
            panel,
            actions: Vec::new(),
            _refresh: refresh,
            _load: load,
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
                selection::blocks(self.tab()?)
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
                    .map(|action| Item::new(action.label(), Command::Host(action)))
                    .collect(),
            );
        }
        if self.connection.identity.read_only || self.connection.session.commands.is_none() {
            return None;
        }
        self.rename_target(target)?;
        let state = self.connection.session.state.as_ref()?;
        let item = Item::new;
        Some(match target {
            MenuTarget::Host(_) => return None,
            MenuTarget::Session(id) => {
                let index = state.sessions.iter().position(|s| &s.session_id == id)?;
                vec![
                    item("Rename Session", Command::Rename),
                    item("Copy Session Link", Command::CopyLink),
                    Item {
                        enabled: index > 0,
                        ..item("Move Up", Command::Move(false))
                    },
                    Item {
                        enabled: index + 1 < state.sessions.len(),
                        ..item("Move Down", Command::Move(true))
                    },
                    Item {
                        enabled: state.session_view(id).is_some(),
                        ..item("Close Session", Command::Close)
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
                            enabled: self
                                .tab_group_position(session, &windows, forward)
                                .is_some(),
                            ..item(label, Command::MoveTabs(forward))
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
                    && pane_move_targets(state, &tab.window_id).next().is_some()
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

    fn run_menu_item(
        &mut self,
        menu: ContextMenu,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = menu.target;
        if !command.available(self.menu_items(&target).as_deref()) {
            return;
        }
        match command {
            Command::Submenu(_) => {}
            Command::Block(index) => {
                if let MenuTarget::Pane { id, .. } = target
                    && let Some((action, args)) = menu.actions.into_iter().nth(index)
                    && let Some(creator) = self.block_menu_creator(&id)
                    && action
                        .rsplit_once('.')
                        .is_some_and(|(owner, _)| owner == creator)
                    && self.extra_actions().any(|a| {
                        a.name == action && super::actions::palette_action(a, Some(creator))
                    })
                {
                    self.send(
                        WorkspaceAction::PerformServer {
                            action,
                            args,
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
                    self.open_sheet(
                        Sheet::Placement(Placement::Transfer {
                            session,
                            window: id,
                        }),
                        String::new(),
                        window,
                        cx,
                    );
                }
            }
            Command::RestoreTab => {
                if let MenuTarget::Tab { id, .. } = target
                    && let Some(child) = self.connection.pane_registry.detached.remove(&id)
                {
                    let _ = child.update(cx, |ui, window, cx| {
                        if let super::WindowRole::Detached(group) = &mut ui.role {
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
                if let MenuTarget::Pane { session, id } = target {
                    self.open_sheet(
                        Sheet::Placement(Placement::Move { session, block: id }),
                        String::new(),
                        window,
                        cx,
                    );
                }
            }
            Command::MergeTabs | Command::MuteTabs | Command::MoveTabs(_) => {
                let MenuTarget::Tab { session, id } = target else {
                    return;
                };
                let windows = self.tab_group(&session, &id);
                match command {
                    Command::MuteTabs => self.mute_tabs(windows, None, cx),
                    Command::MergeTabs => {
                        if let Some((destination, anchor)) =
                            self.tab_merge_target(&session, &windows)
                        {
                            let op = rex_api::workspace::TabOperation::Merge {
                                destination: destination.to_owned(),
                                anchor: anchor.to_owned(),
                                direction: Direction::Right,
                            };
                            self.send_tabs(session, windows, op, None, cx);
                        }
                    }
                    Command::MoveTabs(forward) => {
                        if let Some(before) = self.tab_group_position(&session, &windows, forward) {
                            self.send_tabs(
                                session,
                                windows,
                                rex_api::workspace::TabOperation::Reorder(before),
                                None,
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
            Command::Close => {
                let target = match target {
                    MenuTarget::Host(_) => return,
                    MenuTarget::Session(session) => Close::Session {
                        session,
                        from_menu: true,
                    },
                    MenuTarget::Tab { session, id } => {
                        let windows = self.tab_group(&session, &id);
                        Close::Tabs { session, windows }
                    }
                    MenuTarget::Pane { id, .. } => Close::Pane(id),
                };
                self.request_close(
                    self.connection.identity.id,
                    target,
                    &mut Caller::Local,
                    window,
                    cx,
                );
            }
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
}

#[cfg(test)]
mod tests {
    use super::{BlockItems, BlockMenu, Command, Item, block_reply, content_hit};
    use gpui::{Bounds, EntityId, px};
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn block_menu_keeps_target_arguments_and_nested_actions() -> serde_json::Result<()> {
        let mut blocks = BlockItems::default();
        let entries = blocks.rows(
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
            true,
        );
        assert_eq!(entries.len(), 3);
        assert!(entries[0].command == Command::Block(0));
        assert_eq!(blocks.actions[0].0, "demo.rename");
        assert_eq!(blocks.actions[0].1, json!({"path":"here"}));
        assert!(entries[1].destructive && !entries[1].divider);
        assert_eq!(entries[1].label.as_ref(), "Delete");
        assert_eq!(entries[1].disabled_reason, Some("Read only".into()));
        assert!(entries[2].divider);
        assert_eq!(entries[2].label.as_ref(), "View");
        let Command::Submenu(view) = entries[2].command else {
            panic!("expected View")
        };
        let Command::Submenu(text) = blocks.submenus[view][0].command else {
            panic!("expected Text")
        };
        let wrap = &blocks.submenus[text][0];
        assert_eq!(wrap.label.as_ref(), "✓ Wrap");
        assert!(wrap.command == Command::Block(2));
        assert_eq!(blocks.actions[2].0, "demo.wrap");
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
        let mut blocks = BlockItems::default();
        let entries = blocks.rows(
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
            true,
        );
        assert_eq!(entries.len(), 2);
        assert!(entries[0].divider && entries[1].divider);
        assert!(!blocks.submenus[0][0].divider);
        Ok(())
    }

    #[test]
    fn stale_reply_cannot_populate_a_reopened_pane_menu() {
        let old = EntityId::from(1);
        let current = EntityId::from(2);
        let response = || {
            serde_json::from_value::<BlockMenu>(json!({
                "items": [{"title":"Rename","action":"rename"}]
            }))
            .unwrap()
        };
        assert!(block_reply(old, current, "demo", Some("demo"), Some(response())).is_none());
        assert!(
            block_reply(current, current, "demo", Some("other"), Some(response()))
                .unwrap()
                .is_empty()
        );
        assert!(
            block_reply(current, current, "demo", Some("demo"), None)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            block_reply(current, current, "demo", Some("demo"), Some(response()))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn vanished_target_or_disabled_command_cannot_activate() {
        assert!(!Command::Block(0).available(None));
        assert!(!Command::Close.available(None));
        let mut items = [Item::new("Close", Command::Close)];
        assert!(Command::Close.available(Some(&items)));
        items[0].enabled = false;
        assert!(!Command::Close.available(Some(&items)));
    }
}
