//! Availability and dispatch for Rex client and server actions.
use super::*;
use crate::workspace::hosts::open_ssh_workspace;
use anyhow::{Context as _, Result};
use rex_api::workspace::{action::ActionOrigin, keymap::ActionDecl};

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

    pub(super) fn can(&self, action: &str, args: &Value) -> bool {
        if crate::config::preferences::controls::find(action).is_some()
            || super::settings_actions::automation_action(action)
        {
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
        if let Some(available) = self.can_file_action(action) {
            return available;
        }
        if let Some(available) = self
            .can_activity_action(action, args)
            .or_else(|| self.can_host_action(action, args))
        {
            return available;
        }
        if crate::settings::options::find(action).is_some() {
            return !action.starts_with("client.setting.developer.experimental.")
                || self.developer_mode;
        }
        if let Some(available) = self.can_layout_action(action, args) {
            return available;
        }
        if let Some(forward) = super::navigation_history::direction(action) {
            return self.navigation_destination(forward).is_some();
        }
        if let Some(available) = self.can_float_action(action, args) {
            return available;
        }
        let connected = self.connection.session.commands.is_some();
        let editable = connected && !self.connection.identity.read_only;
        let tab = self.tab().is_some();
        let active = self.active_id();
        let pane = active.is_some();
        let terminal =
            active.is_some_and(|id| self.connection.pane_registry.terminals.contains_key(id));
        if let Some(id) = action.strip_prefix("pane.copy_mode.") {
            return self.can_copy(id, args);
        }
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
            "pane.select_all"
            | "pane.copy"
            | "client.find.open"
            | "client.find.next"
            | "client.find.previous" => terminal,
            "client.scroll.page_up"
            | "client.scroll.page_down"
            | "client.scroll.top"
            | "client.scroll.bottom" => terminal && self.copy_input.is_none(),
            "client.scroll.lines" => {
                terminal && self.copy_input.is_none() && args["count"].as_i64().is_some()
            }
            "client.scroll.pages" => {
                terminal && self.copy_input.is_none() && args["count"].as_f64().is_some()
            }
            "pane.paste" => editable && terminal,
            "client.prompt.previous" | "client.prompt.next" => {
                terminal && self.copy_input.is_none()
            }
            "pane.send_key" => editable && terminal && self.copy_input.is_none(),
            "client.url.open" => editable,
            "client.browser.open" | "rexorz.block.detach" | "rexorz.block.reattach" => {
                editable && pane
            }
            "rexorz.block.split" => {
                editable
                    && pane
                    && args["flavor"].as_str().is_some_and(|flavor| {
                        self.connection
                            .session
                            .state
                            .as_ref()
                            .is_some_and(|state| state.terminal_plugins.contains_key(flavor))
                    })
            }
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
            | "client.host.add"
            | "client.host.discover"
            | "client.host.switch"
            | "client.host.connect"
            | "client.host.open_in_new_window"
            | "client.host.edit"
            | "client.host.move_up"
            | "client.host.move_down"
            | "client.host.remove"
            | "client.theme.change"
            | "client.appearance.switch_mode"
            | "client.window.fullscreen.toggle"
            | "client.palette.toggle"
            | "client.tab_style.toggle"
            | "client.sidebar.toggle" => true,
            "rexorz.target.goto" | "session.switch" | "session.select" | "session.next"
            | "session.previous" => connected,
            "session.refresh" => connected,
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
            "client.tab.goto" | "client.tab.previous" | "client.tab.next" => tab,
            "client.tab.rename" | "client.tab.close" => editable && tab,
            "client.scratchpad.toggle" => editable && tab && self.pinned_tab.is_none(),
            "rexorz.quick_scratchpad.toggle" => editable && tab,
            "client.zoom.in" | "client.zoom.out" | "client.zoom.reset" => true,
            "client.font.increase" | "client.font.decrease" | "client.font.reset" => terminal,
            "pane.copy_id" | "pane.focus_next" | "pane.focus_previous" => pane,
            "pane.focus" | "pane.focus.left" | "pane.focus.right" | "pane.focus.up"
            | "pane.focus.down" | "pane.split" | "pane.split.left" | "pane.split.right"
            | "pane.split.up" | "pane.split.down" | "pane.split.auto" | "pane.zoom"
            | "pane.close" | "pane.rename" => editable && pane,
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
        self.perform(action, args, ActionOrigin::Palette, window, cx);
    }

    pub(super) fn perform(
        &mut self,
        action: &str,
        args: &Value,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can(action, args) {
            return;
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
        if self.perform_settings_action(action, args, window, cx)
            || self.perform_config_action(action, args, window, cx)
            || self.perform_document_action(action, args, window, cx)
        {
            return;
        }
        if matches!(action, "client.shells.list" | "client.tab.new.shell") {
            self.choose_shell(action, args, window, cx);
            return;
        }
        if action == "client.url.open" {
            self.open_requested_url(args, origin, window, cx);
            return;
        }
        if let Some(forward) = super::navigation_history::direction(action) {
            self.navigate_history(forward, window, cx);
            return;
        }
        match action {
            crate::config::custom_actions::ACTION => {
                return self.run_custom_action(args, window, cx);
            }
            "rexorz.settings.custom_actions" => {
                self.open_settings(Some(action), cx);
                return;
            }
            _ => (),
        }
        if let Some(spec) = crate::settings::options::find(action) {
            self.open_option(spec, window, cx);
            return;
        }
        if self.layout_action(action, args, window, cx)
            || self.perform_plugin_action(action, args, window, cx)
            || self.perform_presence_action(action, window, cx)
            || self.perform_file_action(action, args, window, cx)
            || self.perform_host_action(action, args, window, cx)
            || self.perform_activity_action(action, args, window, cx)
            || self.perform_appearance(action, args, window, cx)
            || self.perform_update(action, args, window, cx)
            || self.perform_layout_action(action, args, window, cx)
            || self.diagnostic_action(action, window, cx)
            || self.perform_interface_setting(action, window, cx)
        {
            return;
        }
        if let Some(step) = rex_api::history::HistoryAction::from_id(action) {
            self.send(WorkspaceAction::History(step), cx);
            return;
        }
        if self.perform_float_action(action, args, window, cx) {
            return;
        }
        let tab_id = self.tab().map(|t| t.window_id.clone()).unwrap_or_default();
        let pane_id = self.active_id().unwrap_or_default().to_owned();
        if let Some(action) = action.strip_prefix("pane.copy_mode.") {
            self.copy_command(action, args, window, cx);
            return;
        }
        if action == "pane.select_all" {
            if let Some(pane) = self.connection.pane_registry.terminals.get(&pane_id) {
                pane.update(cx, |pane, cx| pane.select_all(cx));
            }
            return;
        }
        let wire = match action {
            "rexorz.block.detach" => WorkspaceAction::DetachBlock(pane_id),
            "rexorz.block.reattach" => {
                self.open_sheet(Sheet::ReattachPane, String::new(), window, cx);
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
                WorkspaceAction::SplitBlock {
                    block_id: pane_id,
                    direction: Direction::Right,
                    flavor: flavor.to_owned(),
                    options,
                }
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
                        if let (Some(request), Some(commands)) =
                            (self.external_call.take(), &self.connection.session.commands)
                        {
                            let _ = commands
                                .reply_perform(request.call_id, Err(("invalid_args", &message)));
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
                self.toggle_quick_terminal(cx);
                return;
            }
            "client.scratchpad.toggle" => {
                self.scratchpad_action(args, window, cx);
                return;
            }
            "client.prompt.previous" | "client.prompt.next" => {
                if let Some(pane) = self.connection.pane_registry.terminals.get(&pane_id) {
                    pane.update(cx, |pane, cx| {
                        pane.jump_prompt(action.ends_with(".previous"), cx)
                    });
                }
                return;
            }
            "pane.send_key" => {
                if origin == ActionOrigin::Palette && args.is_null() {
                    self.open_sheet(Sheet::SendKey, String::new(), window, cx);
                    return;
                }
                let caller = self
                    .external_call
                    .take()
                    .zip(self.connection.session.commands.clone());
                let result = args["key"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("Expected a key chord"))
                    .and_then(|key| {
                        self.connection
                            .pane_registry
                            .terminals
                            .get(&pane_id)
                            .ok_or_else(|| anyhow::anyhow!("No terminal selected"))?
                            .update(cx, |pane, cx| pane.send_chord(key, cx))
                    });
                match result {
                    Ok(accepted) => {
                        if let Some((request, commands)) = caller {
                            cx.background_spawn(async move {
                                match accepted.await {
                                    Ok(()) => {
                                        let _ = commands
                                            .reply_perform(request.call_id, Ok(Value::Null));
                                    }
                                    Err(error) => {
                                        let _ = commands.reply_perform(
                                            request.call_id,
                                            Err(("refused", &error.to_string())),
                                        );
                                    }
                                }
                            })
                            .detach();
                        }
                    }
                    Err(error) => {
                        let message = error.to_string();
                        if let Some((request, commands)) = caller {
                            let _ = commands
                                .reply_perform(request.call_id, Err(("bad_request", &message)));
                        }
                        self.connection_notice(Some(message), cx);
                    }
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
            "session.refresh" => WorkspaceAction::Refresh,
            "session.select" => {
                let Some(id) = args["session_id"].as_str() else {
                    return;
                };
                WorkspaceAction::SelectSession(id.to_owned())
            }
            "session.next" | "session.previous" => {
                let Some(state) = &self.connection.session.state else {
                    return;
                };
                let active = state.view.as_ref().map(|v| &v.session_id);
                let index = state
                    .sessions
                    .iter()
                    .position(|s| Some(&s.session_id) == active)
                    .unwrap_or_default();
                let Some(index) = cycle(index, state.sessions.len(), action.ends_with("previous"))
                else {
                    return;
                };
                WorkspaceAction::SelectSession(state.sessions[index].session_id.clone())
            }
            "client.tab.new" => WorkspaceAction::NewWindow,
            "client.tab.close" => WorkspaceAction::CloseWindow(tab_id),
            "client.close" if self.connection.identity.read_only || tab_id.is_empty() => {
                window.remove_window();
                return;
            }
            "client.close" if pane_id.is_empty() => WorkspaceAction::CloseWindow(tab_id),
            "client.close" | "pane.close" => WorkspaceAction::CloseBlock(pane_id),
            "pane.zoom" => WorkspaceAction::ZoomBlock(pane_id),
            "client.tab.next" | "client.tab.previous" | "client.tab.goto" => {
                let across = self.sidebar
                    && self.pinned_tab.is_none()
                    && !cx
                        .global::<Preferences>()
                        .flag(crate::settings::options::appearance::GO_TO_TAB_CURRENT_SESSION);
                let tabs = self.tab_destinations(across, cx);
                let previous = action == "client.tab.previous";
                let index = if action == "client.tab.goto" {
                    match args["index"].as_i64() {
                        Some(-1) => tabs.len().checked_sub(1),
                        Some(i) if i > 0 => usize::try_from(i - 1).ok(),
                        _ => None,
                    }
                } else if let Some(current) = tabs
                    .iter()
                    .position(|(host, _, id)| *host == self.connection.identity.id && *id == tab_id)
                {
                    cycle(current, tabs.len(), previous)
                } else if previous {
                    tabs.len().checked_sub(1)
                } else {
                    Some(0)
                };
                if let Some(&(host, session, id)) = index.and_then(|i| tabs.get(i)) {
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
                        self.open_activity_target(target, window, cx);
                    } else if matches!(origin, ActionOrigin::Key | ActionOrigin::Palette) {
                        self.choose_tab_from_input(id.to_owned(), window, cx);
                    } else {
                        self.choose_tab(id.to_owned(), window, cx);
                    }
                }
                return;
            }
            "pane.focus_next" | "pane.focus_previous" => {
                if let Some(tab) = self.tab() {
                    let panes = Self::blocks(tab);
                    let index = panes
                        .iter()
                        .position(|(b, _)| b.block_id == pane_id)
                        .unwrap_or_default();
                    if let Some(i) = cycle(index, panes.len(), action.ends_with("previous")) {
                        self.choose_pane(panes[i].0.block_id.clone(), window, cx);
                    }
                }
                return;
            }
            id if id.starts_with("pane.split") || id.starts_with("pane.focus") => {
                let direction = args
                    .get("direction")
                    .and_then(Value::as_str)
                    .or_else(|| id.rsplit('.').next());
                let direction = match direction {
                    Some("right" | "horizontal") => Direction::Right,
                    Some("left") => Direction::Left,
                    Some("down" | "vertical") => Direction::Down,
                    Some("up") => Direction::Up,
                    Some("auto" | "split") => {
                        if self
                            .connection
                            .pane_registry
                            .terminals
                            .get(&pane_id)
                            .is_some_and(|p| {
                                p.read(cx).bounds.size.width < p.read(cx).bounds.size.height * 1.4
                            })
                        {
                            Direction::Down
                        } else {
                            Direction::Right
                        }
                    }
                    _ => return,
                };
                if id.starts_with("pane.split") {
                    WorkspaceAction::Split {
                        block_id: pane_id,
                        direction,
                    }
                } else {
                    WorkspaceAction::FocusDirection(direction)
                }
            }
            "session.switch"
            | "rexorz.target.goto"
            | "client.palette.toggle"
            | "session.rename"
            | "client.tab.rename"
            | "pane.rename" => {
                let (sheet, text) = match action {
                    "session.switch" => (Sheet::Sessions, String::new()),
                    "rexorz.target.goto" => (Sheet::Targets, String::new()),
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
                        self.tab().map(|t| t.label.clone()).unwrap_or_default(),
                    ),
                    "pane.rename" => (
                        Sheet::RenamePane,
                        self.tab()
                            .and_then(|t| {
                                Self::blocks(t)
                                    .into_iter()
                                    .find(|(b, _)| b.block_id == pane_id)
                            })
                            .map(|(b, _)| b.label.clone())
                            .unwrap_or_default(),
                    ),
                    _ => (Sheet::Commands, String::new()),
                };
                if self.picker.as_ref().is_some_and(|p| p.kind == sheet) {
                    self.close_sheet(window, cx);
                } else {
                    self.open_sheet(sheet, text, window, cx);
                }
                return;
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
            "client.host.add" => {
                self.open_sheet(Sheet::SshHost, String::new(), window, cx);
                return;
            }
            "client.host.discover" => {
                self.open_sheet(Sheet::DiscoverHost, String::new(), window, cx);
                return;
            }
            "client.host.switch" | "client.host.connect" | "client.host.open_in_new_window" => {
                let new_window = action == "client.host.open_in_new_window";
                let read_only = args["read_only"]
                    .as_bool()
                    .unwrap_or(self.connection.identity.read_only);
                if args["local"] == true {
                    let pending = self
                        .connection
                        .session
                        .commands
                        .clone()
                        .zip(self.external_call.take());
                    let socket = self
                        .host_connections()
                        .find(|host| host.identity.is_local())
                        .map(|host| host.identity.socket.clone())
                        .map_or_else(|| Ok(rex_api::endpoint::local_socket(None)?), Ok);
                    let opened = socket.and_then(|socket| {
                        self.open_host_here(socket, None, read_only, new_window, window, cx)
                    });
                    super::host_actions::reply(pending, &opened, Value::Null);
                    if let Err(error) = opened {
                        self.connection_notice(Some(format!("{error:#}")), cx);
                    }
                } else if let Some(host) = args
                    .get("saved_host")
                    .and_then(|value| serde_json::from_value(value.clone()).ok())
                {
                    crate::workspace::hosts::open_saved_host(
                        host, read_only, new_window, window, cx,
                    );
                } else if let Some(address) = args["host"].as_str() {
                    if let Some(host) = cx
                        .global::<crate::workspace::hosts::RemoteHosts>()
                        .saved_host(address)
                        .cloned()
                    {
                        crate::workspace::hosts::open_saved_host(
                            host, read_only, new_window, window, cx,
                        );
                    } else {
                        open_ssh_workspace(address, read_only, new_window, window, cx);
                    }
                } else {
                    let sheet = match action {
                        "client.host.connect" => Sheet::ConnectHost,
                        "client.host.open_in_new_window" => Sheet::HostsNewWindow,
                        _ => Sheet::Hosts,
                    };
                    self.open_sheet(sheet, String::new(), window, cx);
                }
                return;
            }
            "client.host.edit" | "client.host.move_up" | "client.host.move_down" => {
                let kind = match action {
                    "client.host.edit" => Sheet::EditHost,
                    "client.host.move_down" => Sheet::MoveHost(true),
                    _ => Sheet::MoveHost(false),
                };
                self.open_sheet(kind, String::new(), window, cx);
                return;
            }
            "client.host.remove" => {
                if let Some(address) = args["host"].as_str() {
                    self.save_preference(Change::ForgetHost(address.into()), cx);
                } else {
                    self.open_sheet(Sheet::RemoveHost, String::new(), window, cx);
                }
                return;
            }
            "client.theme.change" => {
                if let Some(id) = args.get("theme").and_then(Value::as_str) {
                    if let Some(theme) = crate::config::theme::available()
                        .into_iter()
                        .find(|t| t.id == id || t.name == id)
                    {
                        self.save_preference(
                            Change::Theme {
                                dark: theme.dark,
                                name: theme.id.clone(),
                            },
                            cx,
                        );
                    }
                } else {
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
                self.save_preference(Change::Appearance(appearance, window.appearance()), cx);
                return;
            }
            "client.find.open" => {
                self.open_sheet(Sheet::Find, String::new(), window, cx);
                return;
            }
            "client.find.next" | "client.find.previous" => {
                if let Some(pane) = self.connection.pane_registry.terminals.get(&pane_id) {
                    pane.update(cx, |pane, cx| {
                        pane.find_next(action.ends_with("previous"), cx)
                    });
                }
                return;
            }
            "client.scroll.page_up"
            | "client.scroll.page_down"
            | "client.scroll.top"
            | "client.scroll.bottom"
            | "client.scroll.lines"
            | "client.scroll.pages" => {
                if let Some(pane) = self.connection.pane_registry.terminals.get(&pane_id) {
                    pane.update(cx, |pane, cx| match action {
                        "client.scroll.page_up" => pane.scroll_pages(-1.0, cx),
                        "client.scroll.page_down" => pane.scroll_pages(1.0, cx),
                        "client.scroll.top" | "client.scroll.bottom" => pane.enqueue(
                            crate::terminal::worker::Command::ScrollEdge {
                                bottom: action == "client.scroll.bottom",
                            },
                            cx,
                        ),
                        "client.scroll.lines" => {
                            if let Some(count) = args["count"].as_i64().filter(|count| *count != 0)
                            {
                                let rows =
                                    count.clamp(-(isize::MAX as i64), isize::MAX as i64) as isize;
                                pane.scroll_rows(rows, cx);
                            }
                        }
                        _ => {
                            if let Some(count) = args["count"].as_f64() {
                                pane.scroll_pages(count, cx);
                            }
                        }
                    });
                }
                return;
            }
            "pane.copy" | "pane.paste" => {
                if let Some(pane) = self.connection.pane_registry.terminals.get(&pane_id) {
                    pane.update(cx, |pane, cx| {
                        if action == "pane.copy" {
                            pane.copy_selection(cx)
                        } else {
                            pane.paste_clipboard(window, cx)
                        }
                    });
                }
                return;
            }
            "pane.copy_id" => {
                cx.write_to_clipboard(ClipboardItem::new_string(pane_id));
                return;
            }
            "client.font.increase" | "client.font.decrease" | "client.font.reset" => {
                let delta = match action {
                    "client.font.increase" => 1,
                    "client.font.decrease" => -1,
                    _ => 0,
                };
                if let Some(pane) = self.connection.pane_registry.terminals.get(&pane_id) {
                    pane.update(cx, |pane, cx| pane.adjust_font_size(delta, cx));
                }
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
                self.toggle_sidebar(cx);
                return;
            }
            "client.tab_style.toggle" => {
                let vertical = matches!(
                    cx.global::<Preferences>().toolbar_layout,
                    ToolbarLayout::Left | ToolbarLayout::Right
                );
                let layout = if vertical {
                    ToolbarLayout::Top
                } else {
                    ToolbarLayout::Left
                };
                self.save_preference(Change::ToolbarLayout(layout), cx);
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
        if matches!(
            wire,
            WorkspaceAction::CloseBlock(_) | WorkspaceAction::CloseWindow(_)
        ) && self.confirm_bulk_close(&wire, false, window, cx)
        {
            return;
        }
        if matches!(wire, WorkspaceAction::PerformServer { .. }) && !action.contains('.') {
            self.send_with_hosts(wire, self.lua_hosts(window, cx), cx);
        } else {
            self.send(wire, cx);
        }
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

    pub(super) fn save_preference(&mut self, change: Change, cx: &mut Context<Self>) {
        if let Err(error) = self.write_preference(change, cx) {
            let message = format!("{error:#}");
            if let (Some(request), Some(commands)) =
                (self.external_call.take(), &self.connection.session.commands)
            {
                let _ = commands.reply_perform(request.call_id, Err(("failed", &message)));
            }
            self.connection_notice(Some(message), cx);
        }
    }

    pub(super) fn write_preference(
        &mut self,
        change: Change,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some((request, commands)) = self
            .external_call
            .as_ref()
            .zip(self.connection.session.commands.clone())
        else {
            return cx.global::<Preferences>().set(change);
        };
        let call_id = request.call_id.clone();
        let receipt = cx.global::<Preferences>().set_persisted(change)?;
        self.external_call.take();
        cx.spawn(async move |view, cx| {
            let result = receipt
                .await
                .context("preference writer stopped")
                .and_then(|result| result);
            match result {
                Ok(()) => {
                    let _ = commands.reply_perform(call_id, Ok(Value::Null));
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    let _ = commands.reply_perform(call_id, Err(("failed", &message)));
                    let _ = view.update(cx, |ui, cx| ui.connection_notice(Some(message), cx));
                }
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
            .hosts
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
