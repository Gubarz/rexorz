//! Availability and dispatch for Rex client and server actions.
use super::layout_actions::Close;
use super::*;
use anyhow::{Context as _, Result};
use rex_api::workspace::{ScratchpadKind, action::ActionOrigin, keymap::ActionDecl};
use rex_commands::{
    Builtin, Command,
    navigation::{SessionCommand, TabCommand},
    pane::{PaneCommand, PaneDirection},
    terminal::TerminalCommand,
};
use rex_config::options;

pub(super) fn workspace_direction(direction: rex_commands::direction::Direction) -> Direction {
    use rex_commands::direction::Direction as D;
    match direction {
        D::Left => Direction::Left,
        D::Right => Direction::Right,
        D::Up => Direction::Up,
        D::Down => Direction::Down,
    }
}

pub(super) fn browser_split(block_id: String, address: &str) -> anyhow::Result<WorkspaceAction> {
    let address = address.trim();
    anyhow::ensure!(
        !address.starts_with('-') && !address.chars().any(char::is_control),
        "Enter a web address or search text"
    );
    let mut command = vec![
        "terminal-browser".into(),
        "open".into(),
        "--no-merge".into(),
    ];
    if !address.is_empty() {
        command.push(address.to_owned());
    }
    Ok(WorkspaceAction::WithStartupCommand(
        Box::new(WorkspaceAction::Split {
            block_id,
            direction: Direction::Right,
        }),
        command,
    ))
}

fn applies_to_creator(action: &ActionDecl, creator: Option<&str>) -> bool {
    match action.kind.as_deref() {
        Some("lua") => true,
        // client.action resolves the creator at the final dot, even for a
        // registered raw method whose local name contains another dot.
        Some("block" | "method") => action
            .name
            .rsplit_once('.')
            .is_some_and(|(owner, _)| Some(owner) == creator),
        _ => false,
    }
}

pub(super) fn palette_action(action: &ActionDecl, creator: Option<&str>) -> bool {
    !action.no_palette && applies_to_creator(action, creator)
}

impl WorkspaceUi {
    pub(super) fn block_creator(&self, id: &str) -> Option<&str> {
        self.tab()?
            .layers
            .iter()
            .flat_map(|layer| &layer.blocks)
            .find(|block| block.block_id == id)
            .map(|block| block.creator_name.as_str())
    }

    pub(super) fn extra_actions(&self) -> impl Iterator<Item = &ActionDecl> {
        self.connection
            .session
            .state
            .as_ref()
            .and_then(|state| state.keymap.as_ref())
            .into_iter()
            .flat_map(|keymap| &keymap.actions)
            .filter(|a| matches!(a.kind.as_deref(), Some("lua" | "block" | "method")))
    }

    fn client_config_path(&self) -> Option<&str> {
        let keymap = self.connection.session.state.as_ref()?.keymap.as_ref()?;
        keymap.config.as_ref()?.path.as_deref()
    }

    fn terminal_for(&self, command: &TerminalCommand) -> Option<&Entity<TerminalPane>> {
        let editable =
            self.connection.session.commands.is_some() && !self.connection.identity.read_only;
        let allowed = match command {
            TerminalCommand::ScrollLines(_)
            | TerminalCommand::ScrollPages(_)
            | TerminalCommand::ScrollEdge { .. }
            | TerminalCommand::JumpPrompt { .. } => self.copy_input.is_none(),
            TerminalCommand::PromptForKey
            | TerminalCommand::MissingKey
            | TerminalCommand::SendKey(_) => editable && self.copy_input.is_none(),
            TerminalCommand::Paste => editable,
            TerminalCommand::CopyMode(action) => self.can_copy(action),
            TerminalCommand::FindOpen
            | TerminalCommand::FindNext { .. }
            | TerminalCommand::Font(_)
            | TerminalCommand::SelectAll
            | TerminalCommand::Copy => true,
        };
        if !allowed {
            return None;
        }
        let id = match (command, &self.copy_input) {
            (TerminalCommand::CopyMode(_), Some(input)) => &input.pane_id,
            _ => self.active_id()?,
        };
        self.connection.pane_registry.terminals.get(id)
    }

    fn pane_for(&self, command: PaneCommand) -> Option<&WorkspaceBlock> {
        if command.requires_writer()
            && (self.connection.identity.read_only || self.connection.session.commands.is_none())
        {
            return None;
        }
        let panes = self.connection.session.focus.panes(self.tab());
        let active = panes.active?;
        let index = panes
            .visible
            .iter()
            .position(|(b, _)| b.block_id == active)?;
        let target = match command {
            PaneCommand::Cycle { previous } => cycle(index, panes.visible.len(), previous)?,
            _ => index,
        };
        Some(panes.visible[target].0)
    }

    pub(super) fn can_session_navigation(&self) -> bool {
        self.connection.session.commands.is_some()
    }

    pub(super) fn can_command(&self, command: &Command, external: bool) -> bool {
        match command {
            Command::Terminal(command) => self.terminal_for(command).is_some(),
            Command::Pane(command) => self.pane_for(*command).is_some(),
            Command::Session(_) => self.can_session_navigation(),
            Command::Tab(_) => self.tab().is_some(),
            Command::File(command) => self.can_file_action(command),
            Command::Float(command) => self.can_float_action(command),
            Command::Layout(command) => self.can_layout_action(command, external),
            Command::Host(command) => self.can_host_action(command),
        }
    }

    pub(super) fn can_split_plugin(&self, flavor: &str) -> bool {
        self.connection.session.commands.is_some()
            && !self.connection.identity.read_only
            && self.active_id().is_some()
            && self
                .connection
                .session
                .state
                .as_ref()
                .is_some_and(|state| state.terminal_plugins.contains_key(flavor))
    }

    pub(super) fn split_plugin(
        &mut self,
        flavor: String,
        options: serde_json::Map<String, Value>,
        mut caller: Caller<'_>,
        cx: &mut Context<Self>,
    ) {
        if self.can_split_plugin(&flavor)
            && let Some(id) = self.active_id()
        {
            self.send_with_hosts(
                WorkspaceAction::SplitBlock {
                    block_id: id.to_owned(),
                    direction: Direction::Right,
                    flavor,
                    options,
                },
                Vec::new(),
                caller.take_receipt(),
                cx,
            );
        } else {
            caller.unavailable();
        }
    }

    pub(super) fn can_set_option(&self, spec: &options::Spec) -> bool {
        !spec
            .id
            .starts_with("client.setting.developer.experimental.")
            || self.developer_mode
    }

    pub(super) fn can(&self, action: &str, args: &Value) -> bool {
        if let Some(builtin) = Builtin::from_id(action) {
            // Mode and sequence hints only need permission, not an owned session ID.
            if builtin == Builtin::SessionSelect {
                return self.can_session_navigation();
            }
            match Command::decode(builtin, args) {
                Ok(Some(command)) => return self.can_command(&command, false),
                Err(_) => return false,
                Ok(None) => {}
            }
        } else if action.starts_with("pane.copy_mode.") {
            // Unknown copy-mode names are reserved, even if a plugin declares one.
            return false;
        }
        if super::settings_actions::automation_action(action) {
            return true;
        }
        if action == crate::config::custom_actions::ACTION {
            return self.custom_action_available();
        }
        if action == "rexorz.settings.custom_actions" {
            return true;
        }
        if let Some(available) = Self::can_plugin_action(action) {
            return available;
        }
        if let Some(available) = self.can_activity_action(action, args) {
            return available;
        }
        if let Some(spec) = options::find(action) {
            return self.can_set_option(spec);
        }
        if let Some(forward) = super::navigation_history::direction(action) {
            return self.navigation_destination(forward).is_some();
        }
        let connected = self.connection.session.commands.is_some();
        let editable = connected && !self.connection.identity.read_only;
        let tab = self.tab().is_some();
        let active = self.active_id();
        let pane = active.is_some();
        if rex_api::history::HistoryAction::from_id(action).is_some() {
            return editable && tab;
        }
        match action {
            "client.key_hints.show" => self.connection.session.keys.has_pending_sequence(),
            "client.list.next" | "client.list.previous" => self
                .picker
                .as_ref()
                .is_some_and(|p| p.kind.list_mode().is_some()),
            "client.quick_terminal.toggle"
            | "client.permissions"
            | "client.visibility.toggle"
            | "client.toolbar.reveal"
            | "client.pane_header.reveal"
            | "client.theme.import"
            | crate::config::theme::SET_COLOR => true,
            id if id.starts_with("client.update.") => {
                crate::workspace::workspace_keys::declares_client_action(id)
            }
            "client.url.open" => editable,
            "client.browser.open" | "rexorz.block.detach" | "rexorz.block.reattach" => {
                editable && pane
            }
            "rexorz.block.split" => args["flavor"]
                .as_str()
                .is_some_and(|flavor| self.can_split_plugin(flavor)),
            "rexorz.browser.split" => {
                editable
                    && pane
                    && self
                        .connection
                        .session
                        .state
                        .as_ref()
                        .is_some_and(|state| state.block_flavors.contains(super::browser::FLAVOR))
            }
            "client.shortcuts.copy_as_lua" => true,
            "client.config.copy_path" => self.client_config_path().is_some(),
            "client.config.reload" => editable,
            "client.diagnostics" | "client.version.copy" | "client.debug.copy" => true,
            "client.notice.dismiss" => self.connection.session.notice.is_some(),
            action if action.starts_with("client.setting.") => picker::setting(action).is_some(),
            "client.window.close"
            | "client.window.new"
            | "client.settings"
            | "client.theme.change"
            | "client.appearance.switch_mode"
            | "client.window.fullscreen.toggle"
            | "client.palette.toggle"
            | "client.tab_style.toggle"
            | "client.sidebar.toggle" => true,
            "rexorz.target.goto" | "session.switch" => connected,
            "session.new" | "session.new.with_layout" => editable,
            "session.layout.save_current" => self
                .connection
                .session
                .state
                .as_ref()
                .is_some_and(|state| state.view.is_some()),
            "client.shells.list" => true,
            "session.rename" | "client.tab.new" | "client.tab.new.shell" => {
                editable
                    && self
                        .connection
                        .session
                        .state
                        .as_ref()
                        .is_some_and(|s| s.view.is_some())
            }
            "client.tab.rename" => editable && tab,
            "client.scratchpad.toggle" => editable && tab && self.role.is_workspace(),
            "rexorz.quick_scratchpad.toggle" => editable && tab,
            "client.zoom.in" | "client.zoom.out" | "client.zoom.reset" => true,
            "client.close" => self.connection.identity.read_only || editable || !tab,
            _ => {
                let creator = active.and_then(|id| self.block_creator(id));
                editable
                    && self
                        .extra_actions()
                        .any(|a| a.name == action && applies_to_creator(a, creator))
            }
        }
    }

    pub(crate) fn open_targets(
        &mut self,
        targets: Vec<crate::launch_target::Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::launch_target::Target;
        if self.connection.session.commands.is_none() {
            self.pending_targets.extend(targets);
            return;
        }
        for target in targets {
            match target {
                Target::Folder(path) => {
                    if !self.connection.identity.is_local() || self.connection.identity.read_only {
                        if let Err(error) = rex_api::endpoint::local_socket(None)
                            .map_err(anyhow::Error::from)
                            .and_then(|socket| {
                                self.open_host_here(socket, None, false, false, window, cx)
                            })
                        {
                            self.connection_notice(Some(error.to_string()), cx);
                            continue;
                        }
                        if self.connection.session.commands.is_none() {
                            self.pending_targets.push(Target::Folder(path));
                            continue;
                        }
                    }
                    if let Some(cwd) = path.to_str() {
                        self.send(WorkspaceAction::NewWindowIn(cwd.to_owned()), cx);
                    }
                }
                Target::Pair(link) => self.open_pair_link(link, window, cx),
                Target::Setup => self.act("client.onboarding", &Value::Null, window, cx),
                Target::Settings(section) => {
                    let action = match section.as_str() {
                        "" => "client.settings".to_owned(),
                        "terminal.cursor" => "client.setting.terminal.cursor.style".to_owned(),
                        value => format!("client.setting.{value}"),
                    };
                    self.open_settings(Some(&action), cx);
                }
                Target::Session(_) | Target::Tab(_) => {
                    let selection = {
                        let mut matches = self.host_connections().filter_map(|host| {
                            Some((
                                host.identity.id,
                                target.navigation(host.session.state.as_ref()?)?,
                            ))
                        });
                        match (matches.next(), matches.next()) {
                            (Some(found), None) => Ok(found),
                            (Some(_), Some(_)) => {
                                Err("This Rex link matches more than one connected host.")
                            }
                            _ => Err(
                                "The server, session, tab or pane in this Rex link is unavailable.",
                            ),
                        }
                    };
                    match selection {
                        Ok((host, action)) => {
                            self.select_attached_host(host, window, cx);
                            self.send(WorkspaceAction::Layout(action), cx);
                        }
                        Err(message) => {
                            if let Target::Session(mut link) = target
                                && let Some(id) = link.saved_host.take()
                                && !self.host_connections().any(|host| {
                                    host.session
                                        .state
                                        .as_ref()
                                        .is_some_and(|s| s.server.instance_id == link.instance)
                                })
                            {
                                crate::workspace::hosts::open_link_host(
                                    id,
                                    link,
                                    self.connection.identity.read_only,
                                    window,
                                    cx,
                                );
                            } else {
                                self.connection_notice(Some(message.into()), cx);
                            }
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn act(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.perform(
            Invocation::local(action, args, ActionOrigin::Palette),
            window,
            cx,
        );
    }

    fn reject_send_key(
        &mut self,
        message: String,
        reply: Option<PerformReply>,
        cx: &mut Context<Self>,
    ) {
        if let Some(reply) = reply {
            let _ = reply.finish(Err(("bad_request", &message)));
        }
        self.connection_notice(Some(message), cx);
    }

    pub(super) fn perform_command(
        &mut self,
        command: Command,
        origin: ActionOrigin,
        mut caller: Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            // Resolve the live target and check its availability together.
            Command::Terminal(command) => {
                self.perform_terminal(command, origin, &mut caller, window, cx)
            }
            Command::Pane(command) => self.perform_pane(command, &mut caller, window, cx),
            command if !self.can_command(&command, caller.is_external()) => caller.unavailable(),
            Command::Session(command) => self.perform_session(command, &mut caller, cx),
            Command::Tab(command) => self.perform_tab(command, origin, &mut caller, window, cx),
            Command::File(command) => self.perform_file_action(command, &mut caller, window, cx),
            Command::Float(command) => self.perform_float_action(command, &mut caller, window, cx),
            Command::Layout(command) => {
                self.perform_layout_action(command, &mut caller, window, cx)
            }
            Command::Host(command) => self.perform_host_action(command, &mut caller, window, cx),
        }
    }

    fn perform_session(
        &mut self,
        command: SessionCommand,
        caller: &mut Caller<'_>,
        cx: &mut Context<Self>,
    ) {
        let action = match command {
            SessionCommand::Refresh => WorkspaceAction::Refresh,
            SessionCommand::Select(id) => WorkspaceAction::SelectSession(id),
            SessionCommand::MissingId => return,
            SessionCommand::Cycle { previous } => {
                let Some(state) = &self.connection.session.state else {
                    return;
                };
                let active = state.view.as_ref().map(|v| &v.session_id);
                let index = state
                    .sessions
                    .iter()
                    .position(|s| Some(&s.session_id) == active)
                    .unwrap_or_default();
                let Some(index) = cycle(index, state.sessions.len(), previous) else {
                    return;
                };
                WorkspaceAction::SelectSession(state.sessions[index].session_id.clone())
            }
        };
        self.send_with_hosts(action, Vec::new(), caller.take_receipt(), cx);
    }

    fn perform_tab(
        &mut self,
        command: TabCommand,
        origin: ActionOrigin,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tabs = self.tab_destinations(caller.is_external(), cx);
        let target = match command {
            TabCommand::Indexed(index) => tabs.goto(index),
            TabCommand::Adjacent { previous } => self.tab().and_then(|tab| {
                tabs.adjacent(self.connection.identity.id, &tab.window_id, previous)
            }),
            TabCommand::MissingIndex => None,
        };
        let Some((host, session, id)) = target else {
            return;
        };
        let same_session = host == self.connection.identity.id
            && self
                .connection
                .session
                .state
                .as_ref()
                .and_then(|s| s.view.as_ref())
                .is_some_and(|view| view.session_id == session);
        if !same_session {
            let target = activity::Target::tab(session.to_owned(), id.to_owned());
            self.select_attached_host(host, window, cx);
            self.open_activity_target(target, caller, window, cx);
        } else if matches!(origin, ActionOrigin::Key | ActionOrigin::Palette) {
            self.choose_tab_from_input(id.to_owned(), window, cx);
        } else {
            self.choose_tab(id.to_owned(), caller, window, cx);
        }
    }

    fn perform_pane(
        &mut self,
        command: PaneCommand,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_for(command) else {
            return caller.unavailable();
        };
        let wire = match command {
            PaneCommand::Cycle { .. } => {
                return self.choose_pane(pane.block_id.clone(), caller, window, cx);
            }
            PaneCommand::CopyId => {
                cx.write_to_clipboard(ClipboardItem::new_string(pane.block_id.clone()));
                return;
            }
            PaneCommand::Rename => {
                return self.toggle_action_sheet(
                    Sheet::RenamePane,
                    pane.label.clone(),
                    caller,
                    window,
                    cx,
                );
            }
            PaneCommand::Close => {
                return self.request_close(
                    self.connection.identity.id,
                    Close::Pane(pane.block_id.clone()),
                    caller,
                    window,
                    cx,
                );
            }
            PaneCommand::Zoom => WorkspaceAction::ZoomBlock(pane.block_id.clone()),
            PaneCommand::Split(request) | PaneCommand::Focus(request) => {
                let direction = workspace_direction(match request {
                    PaneDirection::Fixed(direction) => direction,
                    PaneDirection::Auto => PaneDirection::best_fit(
                        self.connection
                            .pane_registry
                            .terminals
                            .get(&pane.block_id)
                            .map(|terminal| {
                                let size = terminal.read(cx).bounds.size;
                                (size.width.into(), size.height.into())
                            }),
                    ),
                    // A malformed direction still consumes the original binding.
                    PaneDirection::Invalid => return,
                });
                if matches!(command, PaneCommand::Split(_)) {
                    WorkspaceAction::Split {
                        block_id: pane.block_id.clone(),
                        direction,
                    }
                } else {
                    WorkspaceAction::FocusDirection(direction)
                }
            }
        };
        self.send_with_hosts(wire, Vec::new(), caller.take_receipt(), cx);
    }

    pub(super) fn toggle_action_sheet(
        &mut self,
        sheet: Sheet,
        text: String,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picker.as_ref().is_some_and(|p| p.kind.toggles(&sheet)) {
            self.close_sheet(window, cx);
        } else if self.can_open_action_sheet(caller) {
            self.open_sheet(sheet, text, window, cx);
        }
    }

    fn perform_terminal(
        &mut self,
        command: TerminalCommand,
        origin: ActionOrigin,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.terminal_for(&command) else {
            caller.unavailable();
            return;
        };
        match command {
            TerminalCommand::ScrollLines(0) => {}
            TerminalCommand::ScrollLines(rows) => {
                pane.update(cx, |pane, cx| pane.scroll_rows(rows, cx))
            }
            TerminalCommand::ScrollPages(pages) => {
                pane.update(cx, |pane, cx| pane.scroll_pages(pages, cx))
            }
            TerminalCommand::ScrollEdge { bottom } => pane.update(cx, |pane, cx| {
                pane.enqueue(crate::terminal::worker::Command::ScrollEdge { bottom }, cx)
            }),
            TerminalCommand::FindOpen => {
                if self.can_open_action_sheet(caller) {
                    self.open_sheet(Sheet::Find, String::new(), window, cx);
                }
            }
            TerminalCommand::FindNext { previous } => {
                pane.update(cx, |pane, cx| pane.find_next(previous, cx))
            }
            TerminalCommand::JumpPrompt { previous } => {
                pane.update(cx, |pane, cx| pane.jump_prompt(previous, cx))
            }
            TerminalCommand::Font(delta) => {
                pane.update(cx, |pane, cx| pane.adjust_font_size(delta, cx))
            }
            TerminalCommand::SelectAll => pane.update(cx, TerminalPane::select_all),
            TerminalCommand::Copy => pane.update(cx, TerminalPane::copy_selection),
            TerminalCommand::CopyMode(action) => self.copy_command(action, caller, window, cx),
            TerminalCommand::Paste => pane.update(cx, |pane, cx| pane.paste_clipboard(window, cx)),
            TerminalCommand::PromptForKey if origin == ActionOrigin::Palette => {
                self.open_sheet(
                    Sheet::SendKey(picker::SendKey::new(pane.entity_id())),
                    String::new(),
                    window,
                    cx,
                );
            }
            TerminalCommand::PromptForKey | TerminalCommand::MissingKey => {
                self.reject_send_key("Expected a key chord".into(), caller.take_reply(), cx)
            }
            TerminalCommand::SendKey(key) => {
                let accepted = match pane.update(cx, |pane, cx| pane.send_chord(&key, cx)) {
                    Ok(accepted) => accepted,
                    Err(error) => {
                        return self.reject_send_key(error.to_string(), caller.take_reply(), cx);
                    }
                };
                // The external caller needs Rex's input acknowledgement before success.
                if let Some(reply) = caller.take_reply() {
                    cx.background_spawn(async move {
                        let _ = match accepted.await {
                            Ok(()) => reply.finish(Ok(Value::Null)),
                            Err(error) => reply.finish(Err(("refused", &error.to_string()))),
                        };
                    })
                    .detach();
                }
            }
        }
    }

    pub(super) fn perform(
        &mut self,
        invocation: Invocation<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Invocation {
            action,
            args,
            origin,
            mut caller,
        } = invocation;
        if let Some(builtin) = Builtin::from_id(action) {
            match Command::decode(builtin, args) {
                Ok(Some(command)) => {
                    return self.perform_command(command, origin, caller, window, cx);
                }
                Err(_) => return caller.unavailable(),
                Ok(None) => {}
            }
        }
        if !self.can(action, args) {
            return caller.unavailable();
        }
        if action == "client.key_hints.show" {
            self.connection.session.keys.show_hints();
            cx.notify();
            return;
        }
        if matches!(action, "client.list.next" | "client.list.previous") {
            self.move_picker_row(action == "client.list.previous", cx);
            return;
        }
        if self.perform_settings_action(action, args, &mut caller, window, cx)
            || self.perform_config_action(action, args, &mut caller, cx)
        {
            return;
        }
        if matches!(action, "client.shells.list" | "client.tab.new.shell") {
            self.choose_shell(action, args, &mut caller, window, cx);
            return;
        }
        if action == "client.url.open" {
            self.open_requested_url(args, super::open_url::UrlSource::Local(origin), window, cx);
            return;
        }
        if let Some(forward) = super::navigation_history::direction(action) {
            self.navigate_history(forward, &mut caller, window, cx);
            return;
        }
        match action {
            crate::config::custom_actions::ACTION => {
                let spec = cx
                    .global::<crate::config::custom_actions::Catalog>()
                    .resolve(args);
                return self.run_custom_action(spec, caller.take_reply(), window, cx);
            }
            "rexorz.settings.custom_actions" => {
                self.open_settings(Some(action), cx);
                return;
            }
            _ => (),
        }
        if let Some(spec) = options::find(action)
            && self.open_option(spec, &mut caller, window, cx)
        {
            return;
        }
        if self.layout_action(action, args, &mut caller, window, cx)
            || self.perform_plugin_action(action, args, window, cx)
            || self.perform_presence_action(action, window, cx)
            || self.perform_activity_action(action, &mut caller, window, cx)
            || self.perform_appearance(action, args, &mut caller, window, cx)
            || self.perform_update(action, args, &mut caller, window, cx)
            || self.diagnostic_action(action, &mut caller, cx)
        {
            return;
        }
        if let Some(step) = rex_api::history::HistoryAction::from_id(action) {
            self.send_with_hosts(
                WorkspaceAction::History(step),
                Vec::new(),
                caller.take_receipt(),
                cx,
            );
            return;
        }
        let tab = self.tab();
        let tab_id = tab.map(|t| t.window_id.clone()).unwrap_or_default();
        let pane_id = self
            .connection
            .session
            .focus
            .panes(tab)
            .active
            .unwrap_or_default()
            .to_owned();
        let wire = match action {
            "rexorz.block.detach" => WorkspaceAction::DetachBlock(pane_id),
            "rexorz.block.reattach" => {
                if self.can_open_action_sheet(&mut caller)
                    && let Some(view) = self
                        .connection
                        .session
                        .state
                        .as_ref()
                        .and_then(|s| s.view.as_ref())
                {
                    self.open_sheet(
                        Sheet::Placement(picker::Placement::Reattach {
                            session: view.session_id.clone(),
                            anchor: pane_id,
                            panes: None,
                        }),
                        String::new(),
                        window,
                        cx,
                    );
                }
                return;
            }
            "rexorz.browser.split" => WorkspaceAction::SplitBlock {
                block_id: pane_id,
                direction: Direction::Right,
                flavor: super::browser::FLAVOR.into(),
                options: Default::default(),
            },
            "rexorz.block.split" => {
                let Some(flavor) = args["flavor"].as_str() else {
                    return;
                };
                let options = match args.get("options") {
                    Some(Value::Object(options)) => options.clone(),
                    Some(_) => return,
                    None => Default::default(),
                };
                return self.split_plugin(flavor.to_owned(), options, caller, cx);
            }
            "client.browser.open" => {
                let address = args["url"].as_str();
                if address.is_none() && origin != ActionOrigin::Api {
                    self.open_sheet(Sheet::BrowserAddress, String::new(), window, cx);
                    return;
                }
                match browser_split(pane_id, address.unwrap_or_default()) {
                    Ok(wire) => wire,
                    Err(error) => {
                        let message = error.to_string();
                        if let Some(reply) = caller.take_reply() {
                            let _ = reply.finish(Err(("invalid_args", &message)));
                        }
                        self.connection_notice(Some(message), cx);
                        return;
                    }
                }
            }
            "client.quick_terminal.toggle" => {
                cx.defer(crate::quick_terminal::toggle);
                return;
            }
            "rexorz.quick_scratchpad.toggle" => {
                self.scratchpad_action(ScratchpadKind::QuickTerminal, &mut caller, cx);
                return;
            }
            "client.scratchpad.toggle" => {
                if let Some(name) = args["name"].as_str() {
                    self.scratchpad_action(
                        ScratchpadKind::Named {
                            name: name.to_owned(),
                            create_only: args["create_only"] == true,
                        },
                        &mut caller,
                        cx,
                    );
                } else if self.can_open_action_sheet(&mut caller) {
                    self.open_sheet(Sheet::Scratchpads, String::new(), window, cx);
                }
                return;
            }
            "client.shortcuts.copy_as_lua" => {
                let error = crate::config::shortcuts::copy_as_lua(cx).err();
                self.connection_notice(error.map(|e| e.to_string()), cx);
                return;
            }
            "client.config.copy_path" => {
                if let Some(path) = self.client_config_path() {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.to_owned()));
                }
                return;
            }
            "client.config.reload" => WorkspaceAction::ReloadConfig,
            "client.tab.new" => WorkspaceAction::NewWindow,
            "client.close" if self.connection.identity.read_only || tab_id.is_empty() => {
                window.remove_window();
                return;
            }
            "client.close" => {
                let target = if pane_id.is_empty() {
                    Close::Tab(tab_id)
                } else {
                    Close::Pane(pane_id)
                };
                return self.request_close(
                    self.connection.identity.id,
                    target,
                    &mut caller,
                    window,
                    cx,
                );
            }
            "session.switch"
            | "rexorz.target.goto"
            | "client.palette.toggle"
            | "session.rename"
            | "client.tab.rename" => {
                let (sheet, text) = match action {
                    "session.switch" => (Sheet::Sessions(Default::default()), String::new()),
                    "rexorz.target.goto" => (
                        Sheet::Targets(picker::TargetDialog::new(&self.connection)),
                        String::new(),
                    ),
                    "session.rename" => (
                        Sheet::RenameSession,
                        self.connection
                            .session
                            .state
                            .as_ref()
                            .and_then(|s| s.view.as_ref())
                            .map(|v| v.label.clone())
                            .unwrap_or_default(),
                    ),
                    "client.tab.rename" => (
                        Sheet::RenameTab,
                        tab.map(|t| t.label.clone()).unwrap_or_default(),
                    ),
                    _ => (
                        Sheet::Commands(Box::new(picker::CommandPalette::new(
                            self.connection.identity.id,
                        ))),
                        String::new(),
                    ),
                };
                return self.toggle_action_sheet(sheet, text, &mut caller, window, cx);
            }
            action if action == "client.settings" || picker::setting(action).is_some() => {
                self.open_settings((action != "client.settings").then_some(action), cx);
                return;
            }
            "client.window.new" => {
                let session = self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|s| s.view.as_ref())
                    .map(|v| v.session_id.clone());
                if let Err(error) = crate::open_workspace_window(
                    self.connection.identity.socket.clone(),
                    session,
                    self.connection.identity.read_only,
                    cx,
                ) {
                    self.connection.session.notice = Some(format!("{error:#}"));
                    cx.notify();
                }
                return;
            }
            "client.theme.change" => {
                if let Some(id) = args.get("theme").and_then(Value::as_str) {
                    if let Some(theme) = crate::config::theme::import::available()
                        .into_iter()
                        .find(|t| t.id == id || t.name == id)
                    {
                        self.save_preference(
                            Change::Theme {
                                dark: theme.dark,
                                name: theme.id.clone(),
                            },
                            caller.take_reply(),
                            cx,
                        );
                    }
                } else if self.can_open_action_sheet(&mut caller) {
                    self.open_sheet(
                        Sheet::Themes(crate::config::theme::current(window, cx).dark),
                        String::new(),
                        window,
                        cx,
                    );
                }
                return;
            }
            "client.appearance.switch_mode" => {
                let appearance = if crate::config::theme::current(window, cx).dark {
                    Appearance::Light
                } else {
                    Appearance::Dark
                };
                self.save_preference(
                    Change::Appearance(appearance, window.appearance()),
                    caller.take_reply(),
                    cx,
                );
                return;
            }
            "client.zoom.in" | "client.zoom.out" | "client.zoom.reset" => {
                let delta = match action {
                    "client.zoom.in" => 1,
                    "client.zoom.out" => -1,
                    _ => 0,
                };
                TerminalPane::adjust_zoom(delta, cx);
                return;
            }
            "client.sidebar.toggle" => {
                self.toggle_sidebar(caller.take_reply(), cx);
                return;
            }
            "client.tab_style.toggle" => {
                let vertical = matches!(
                    cx.global::<Preferences>().window.toolbar_layout,
                    ToolbarLayout::Left | ToolbarLayout::Right
                );
                let layout = if vertical {
                    ToolbarLayout::Top
                } else {
                    ToolbarLayout::Left
                };
                self.save_preference(Change::ToolbarLayout(layout), caller.take_reply(), cx);
                return;
            }
            "client.window.close" => {
                window.remove_window();
                return;
            }
            "client.window.fullscreen.toggle" => {
                window.toggle_fullscreen();
                return;
            }
            _ if origin != ActionOrigin::Api => WorkspaceAction::PerformServer {
                action: action.to_owned(),
                args: args.clone(),
                origin,
                // Rex reserves dotted server action names for creator actions and methods.
                block_id: action.contains('.').then_some(pane_id),
            },
            _ => return,
        };
        let hosts =
            if matches!(wire, WorkspaceAction::PerformServer { .. }) && !action.contains('.') {
                self.lua_hosts(window, cx)
            } else {
                Vec::new()
            };
        self.send_with_hosts(wire, hosts, caller.take_receipt(), cx);
    }

    pub(super) fn open_settings(&mut self, page: Option<&str>, cx: &mut Context<Self>) {
        let page = page.map(str::to_owned);
        let target = self.settings_target(cx);
        let workspace = target.workspace.clone();
        // Settings draws its first frame immediately and can read the workspace.
        cx.defer(move |cx| {
            if let Err(error) = crate::settings::open(page.as_deref(), target, cx) {
                let _ = workspace.update(cx, |ui, cx| {
                    ui.connection_notice(Some(format!("{error:#}")), cx);
                });
            }
        });
    }

    pub(super) fn settings_target(&self, cx: &Context<Self>) -> crate::settings::ServerTarget {
        crate::settings::ServerTarget {
            source: cx.entity_id(),
            workspace: cx.weak_entity(),
            name: self.connection.identity.name.clone(),
            socket: self.connection.identity.socket.clone(),
            writable: self.can_configure_server(),
            read_only: self.connection.identity.read_only,
            personal: self.can_setup_personal_server(),
        }
    }

    pub(super) fn can_setup_personal_server(&self) -> bool {
        !self.connection.identity.read_only
            && self.connection.identity.is_local()
            && rex_api::endpoint::is_personal_server_socket(&self.connection.identity.socket)
    }

    pub(crate) fn client_script_connection(
        &self,
        socket: &std::path::Path,
    ) -> Option<WorkspaceCommands> {
        if self.connection.identity.read_only || self.connection.identity.socket != socket {
            return None;
        }
        self.connection.session.commands.clone()
    }

    pub(crate) fn server_resume_state(&self, socket: &std::path::Path) -> Option<&WorkspaceState> {
        (self.connection.identity.socket == socket)
            .then_some(self.connection.session.state.as_deref())
            .flatten()
    }

    pub(super) fn can_configure_server(&self) -> bool {
        !self.connection.identity.read_only
            && self.connection.identity.is_local()
            && self
                .connection
                .session
                .state
                .as_ref()
                .is_some_and(|state| state.server.same_account_server_peer)
    }

    pub(super) fn save_preference(
        &mut self,
        change: Change,
        reply: Option<PerformReply>,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.write_preference(change, reply, cx) {
            self.connection_notice(Some(format!("{error:#}")), cx);
        }
    }

    pub(super) fn write_preference(
        &mut self,
        change: Change,
        reply: Option<PerformReply>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(reply) = reply else {
            return cx.global::<Preferences>().set(change);
        };
        let receipt = match cx.global::<Preferences>().set_persisted(change) {
            Ok(receipt) => receipt,
            Err(error) => {
                let _ = reply.finish(Err(("failed", &format!("{error:#}"))));
                return Err(error);
            }
        };
        cx.spawn(async move |view, cx| {
            let result = receipt
                .await
                .context("preference writer stopped")
                .and_then(|result| result)
                .map(|()| Value::Null);
            if let Some(message) = PerformReply::complete(Some(reply), "failed", result) {
                let _ = view.update(cx, |ui, cx| ui.connection_notice(Some(message), cx));
            }
        })
        .detach();
        Ok(())
    }

    fn lua_hosts(&self, window: &Window, cx: &gpui::App) -> Vec<rex_api::connection::ScriptHost> {
        use rex_api::connection::ScriptHost;
        use std::collections::HashMap;
        if !self.connection.identity.is_local()
            || !self
                .connection
                .session
                .state
                .as_ref()
                .is_some_and(|state| state.server.same_account_server_peer)
        {
            return Vec::new();
        }
        let mut names = HashMap::new();
        let windows = self.connected_host_windows(window.window_handle().window_id(), cx);
        for other in self
            .attached
            .iter()
            .chain(windows.iter().map(|(_, window)| &window.connection))
        {
            if !other.identity.read_only
                && !other.identity.name.is_empty()
                && other.session.commands.is_some()
            {
                // A Lua label must identify exactly one server.
                names
                    .entry(other.identity.name.clone())
                    .and_modify(|value| *value = None)
                    .or_insert_with(|| Some(other.identity.socket.clone()));
            }
        }
        let mut hosts: Vec<_> = names
            .into_iter()
            .filter_map(|(label, socket)| {
                Some(ScriptHost {
                    label,
                    socket: socket?,
                })
            })
            .collect();
        hosts.sort_unstable_by(|a, b| a.label.cmp(&b.label));
        hosts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_respects_block_scope_and_leaves_key_only_actions_bindable() -> serde_json::Result<()>
    {
        let browser = Some("com.superlogical.fs");
        let [movement, filter, clear, ask]: [ActionDecl; 4] = serde_json::from_value(json!([
            {"kind":"block","name":"com.superlogical.fs.select_next","no_palette":true},
            {"kind":"block","name":"com.superlogical.fs.filter","args":{"required":["text"]}},
            {"kind":"block","name":"com.superlogical.terminal.clear"},
            {"kind":"lua","name":"ask"}
        ]))?;
        assert!(applies_to_creator(&movement, browser));
        assert!(!palette_action(&movement, browser));
        assert!(palette_action(&filter, browser));
        assert!(!palette_action(&filter, None));
        assert!(!palette_action(&clear, browser));
        assert!(palette_action(&ask, None));
        Ok(())
    }

    #[test]
    fn fixed_actions_and_raw_method_bindings_require_their_own_creator() -> serde_json::Result<()> {
        let creator = "org.example.proof";
        let [declared, raw, method, lua, nested]: [ActionDecl; 5] =
            serde_json::from_value(json!([
                {"name":"org.example.proof.reset","kind":"block","title":"Reset"},
                {"name":"org.example.proof.update","kind":"block","args":{
                    "type":"object","properties":{"text":{"type":"string"}},"required":["text"]
                }},
                {"name":"org.example.proof.read","kind":"method"},
                {"name":"project_info","title":"Project Info","kind":"lua"},
                {"name":"org.example.proof.nested.read","kind":"block"}
            ]))?;
        for action in [&declared, &raw, &method] {
            assert!(applies_to_creator(action, Some(creator)));
            for other in [None, Some("org.example"), Some("org.example.proof.note")] {
                assert!(!applies_to_creator(action, other));
            }
        }
        assert!(applies_to_creator(&lua, None));
        assert!(applies_to_creator(&lua, Some(creator)));

        assert!(!applies_to_creator(&nested, Some(creator)));
        assert!(applies_to_creator(
            &nested,
            Some("org.example.proof.nested")
        ));
        Ok(())
    }
}
