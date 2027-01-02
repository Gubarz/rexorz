//! Searchable session and command pickers and their native text input.
use super::*;
use rex_api::workspace::action::ActionOrigin;
use rex_commands::{Command, terminal::TerminalCommand};
use rex_config::options::{self, Field, Spec};
mod block_actions;
mod commands;
pub(super) use commands::CommandPalette;
mod detached;
mod field;
mod host;
mod host_edit;
pub(super) use host::{HostDialog, HostList};
mod layouts;
pub(super) use layouts::SessionLayouts;
mod listening_ports;
mod navigation;
mod palette;
mod placement;
mod preferences;
use navigation::{Filter, Navigator, Scope};
pub(super) use placement::{Placement, pane_move_targets};
use preferences::{
    activity_change, activity_rows, option_choices, option_has_choices, option_index, option_input,
    theme_rows,
};
mod ports;
mod project_actions;
mod projects;
use projects::{ProjectDialog, ProjectList};
mod send_key;
mod session_menu;
pub(super) use send_key::SendKey;
mod targets;
pub(super) use ports::PortDialog;
pub(super) use targets::TargetDialog;
mod setup;
mod shortcuts;
use shortcuts::ShortcutDialog;
pub(super) enum Sheet {
    Browser(Box<super::file_actions::Browser>),
    BrowserAddress,
    BlockOptions {
        flavor: String,
    },
    DownloadProgress(super::file_actions::Download),
    ActivityFilter,
    ActivityStatus(&'static str),
    Sessions(ProjectList),
    Targets(TargetDialog),
    SessionMenu {
        projects: ProjectList,
        anchor: session_menu::Anchor,
    },
    Projects(ProjectDialog),
    SessionLayouts(SessionLayouts),
    Scratchpads,
    Navigate(Navigator),
    NavigationHistory(bool),
    Shortcuts(ShortcutDialog),
    Host(HostDialog),
    Ports(PortDialog),
    Prompt,
    Commands(Box<CommandPalette>),
    Themes(bool),
    Option {
        spec: &'static Spec,
        title: &'static str,
    },
    RenameSession,
    RenameTab,
    Placement(Placement),
    ConfirmClose(Box<super::layout_actions::CloseConfirmation>),
    RenamePane,
    Find,
    CopyCharacter,
    CopySearch,
    SendKey(SendKey),
}

impl Sheet {
    pub(super) fn toggles(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::RenamePane, Self::RenamePane)
            | (Self::RenameTab, Self::RenameTab)
            | (Self::RenameSession, Self::RenameSession) => true,
            (Self::Sessions(a), Self::Sessions(b)) => a == b,
            (Self::Targets(a), Self::Targets(b)) => a == b,
            (Self::Commands(a), Self::Commands(b)) => a == b,
            _ => false,
        }
    }

    pub(super) fn list_mode(&self) -> Option<&'static str> {
        match self {
            Sheet::Commands(_) => Some("palette"),
            Sheet::Sessions(_) | Sheet::SessionMenu { .. } => Some("switcher"),
            Sheet::Navigate(nav) if nav.filter().is_some() => Some("switcher"),
            Sheet::ActivityFilter => Some("activity"),
            _ => None,
        }
    }
}

pub(super) struct Picker {
    pub(super) id: uuid::Uuid,
    origin: gpui::WindowId,
    pub(super) kind: Sheet,
    pub(super) field: field::Field,
    pub(super) chosen: usize,
    pub(super) scroll: ScrollHandle,
    target_session: Option<String>,
    target_id: Option<String>,
    pub(super) key_error: Option<String>,
}

fn filtered<T>(query: &str, mut rows: Vec<(String, T)>) -> Vec<(String, T)> {
    if !query.is_empty() {
        let query = query.to_lowercase();
        rows.retain(|(title, _)| title.to_lowercase().contains(&query));
    }
    rows
}

fn row_is_current<T: PartialEq>(
    query: &str,
    rows: Vec<(String, T)>,
    index: usize,
    rendered: &(String, T),
) -> bool {
    filtered(query, rows).get(index) == Some(rendered)
}

pub(super) fn setting(action: &str) -> Option<&'static str> {
    action.strip_prefix("client.setting.")?;
    crate::workspace::workspace_keys::action_title(action)
}

impl Picker {
    fn selected<T>(&self, rows: Vec<(String, T)>) -> Option<T> {
        filtered(self.field.text(), rows)
            .into_iter()
            .nth(self.chosen)
            .map(|(_, value)| value)
    }
}

impl WorkspaceUi {
    pub(super) fn open_context_rename(
        &mut self,
        sheet: Sheet,
        initial: String,
        session: String,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_sheet(sheet, initial, window, cx);
        if let Some(picker) = self.picker.as_mut().filter(|p| {
            matches!(
                p.kind,
                Sheet::RenameSession | Sheet::RenameTab | Sheet::RenamePane
            )
        }) {
            picker.target_session = Some(session);
            picker.target_id = id;
        }
    }

    pub(super) fn open_option(
        &mut self,
        spec: &'static Spec,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(sheet) = Sheet::option(spec) else {
            return false;
        };
        if !self.can_open_action_sheet(caller) || self.open_activity_status(spec.id, window, cx) {
            return true;
        }
        let value = cx.global::<Preferences>().setting(spec);
        if let Sheet::Option { title, .. } = sheet
            && option_has_choices(spec)
        {
            let rows = option_choices(spec, title, cx.global::<Preferences>());
            let chosen = option_index(&rows, &value);
            self.open_sheet(sheet, String::new(), window, cx);
            if let Some(picker) = &mut self.picker {
                picker.chosen = chosen;
            }
        } else {
            self.open_sheet(sheet, options::display_value(&value), window, cx);
        }
        true
    }

    pub(super) fn open_sheet(
        &mut self,
        kind: Sheet,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = match kind {
            Sheet::Sessions(projects) if Self::new_quick_switcher(cx) => {
                Sheet::Navigate(Navigator::new(
                    Scope::Browse {
                        projects,
                        filter: Filter::All,
                    },
                    cx,
                ))
            }
            kind => kind,
        };
        if self.prompt.is_some() && !matches!(kind, Sheet::Prompt) {
            return;
        }
        self.connection.session.keys.reset();
        let initial = match &kind {
            Sheet::Host(dialog) => dialog.initial(),
            _ => initial,
        };
        let target_session = if matches!(
            kind,
            Sheet::Placement(_) | Sheet::Targets(_) | Sheet::SendKey(_) | Sheet::ConfirmClose(_)
        ) {
            None
        } else {
            self.connection
                .session
                .state
                .as_ref()
                .and_then(|s| s.view.as_ref())
                .map(|view| view.session_id.clone())
        };
        let target_id = match kind {
            Sheet::BrowserAddress
            | Sheet::BlockOptions { .. }
            | Sheet::Find
            | Sheet::RenamePane => self.active_id().map(str::to_owned),
            Sheet::RenameTab => self.tab().map(|t| t.window_id.clone()),
            _ => None,
        };
        let picker = self.picker.insert(Picker {
            id: uuid::Uuid::new_v4(),
            origin: window.window_handle().window_id(),
            target_id,
            target_session,
            field: field::Field::new(initial),
            chosen: 0,
            scroll: ScrollHandle::new(),
            key_error: None,
            kind,
        });
        if picker.kind.projects().is_some() && !self.connection.identity.read_only {
            self.load_projects(window, cx);
        } else if matches!(picker.kind, Sheet::Commands(_)) {
            self.sync_block_actions(cx);
        } else if matches!(picker.kind, Sheet::Targets(_)) {
            self.lookup_target(None, window, cx);
        } else if matches!(picker.kind, Sheet::Placement(Placement::Reattach { .. })) {
            self.load_detached_panes(cx);
        } else if let Sheet::Host(dialog) = &mut picker.kind {
            dialog.load(&self.connection.identity.socket, window, cx);
        }
        self.focus_terminal(window, cx);
        cx.notify();
    }

    pub(super) fn close_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt.is_some()
            && self
                .picker
                .as_ref()
                .is_some_and(|p| matches!(p.kind, Sheet::Prompt))
        {
            self.script_prompt_action(script_prompt::Action::Cancel, cx);
            return;
        }
        if self
            .picker
            .as_ref()
            .is_some_and(|p| matches!(p.kind, Sheet::Find))
            && let Some(pane) = self
                .picker
                .as_ref()
                .and_then(|p| p.target_id.as_ref())
                .and_then(|id| self.connection.pane_registry.terminals.get(id))
        {
            pane.update(cx, |p, cx| p.find_text(None, cx));
        }
        self.picker = None;
        self.connection.session.keys.reset();
        self.focus_terminal(window, cx);
        cx.notify();
    }

    pub(super) fn sync_sheet_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.picker.as_ref() else {
            return;
        };
        if matches!(p.kind, Sheet::Commands(_)) {
            self.sync_block_actions(cx);
            return;
        }
        let session = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref());
        let gone = match p.kind {
            Sheet::Ports(ref dialog) => !dialog.sync(&self.connection, p.target_session.as_deref()),
            Sheet::Browser(ref b) => {
                Some(b.block()) != self.active_id()
                    || Some(b.session()) != session.map(|s| s.session_id.as_str())
            }
            Sheet::Targets(ref dialog) => !dialog.active(&self.connection),
            Sheet::BrowserAddress | Sheet::BlockOptions { .. } => {
                p.target_id.as_deref() != self.active_id()
                    || p.target_session.as_deref() != session.map(|s| s.session_id.as_str())
            }
            Sheet::Placement(Placement::Transfer {
                ref session,
                ref window,
            }) => !self.can_transfer_tabs(session, &self.tab_group(session, window)),
            Sheet::Placement(ref dialog) => !dialog.source_matches(
                session.map(|s| s.session_id.as_str()),
                self.tab(),
                self.active_id(),
            ),
            Sheet::Find => p.target_id.as_deref() != self.active_id(),
            Sheet::SendKey(ref dialog) => {
                dialog.target(self.active_id(), &self.connection).is_none()
            }
            Sheet::RenameSession => p.target_session.as_ref().is_none_or(|id| {
                self.connection
                    .session
                    .state
                    .as_ref()
                    .is_none_or(|state| !state.sessions.iter().any(|s| &s.session_id == id))
            }),
            Sheet::RenameTab => p.target_session.as_ref().is_none_or(|id| {
                self.connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|state| state.session_view(id))
                    .is_none_or(|view| {
                        !view
                            .windows
                            .iter()
                            .any(|t| Some(&t.window_id) == p.target_id.as_ref())
                    })
            }),
            Sheet::Scratchpads | Sheet::RenamePane => session.is_none_or(|view| {
                if p.target_session.as_ref() != Some(&view.session_id) {
                    return true;
                }
                match p.kind {
                    Sheet::RenamePane => !view
                        .windows
                        .iter()
                        .flat_map(|t| &t.layers)
                        .flat_map(|l| &l.blocks)
                        .any(|b| Some(&b.block_id) == p.target_id.as_ref()),
                    _ => false,
                }
            }),
            _ => false,
        };
        if gone {
            self.close_sheet(window, cx);
        }
    }

    fn submit_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        let query = picker.field.text();
        let new_label = query.trim().to_owned();
        let action = match picker.kind {
            Sheet::Shortcuts(ref dialog) => {
                if let Some((_, row)) = self
                    .shortcut_rows(dialog, query)
                    .into_iter()
                    .nth(picker.chosen)
                    && let Some(Picker {
                        kind: Sheet::Shortcuts(dialog),
                        ..
                    }) = &mut self.picker
                {
                    let update = dialog.choose(row);
                    self.commit_shortcut(update, window, cx);
                }
                return;
            }
            Sheet::Targets(ref dialog) => {
                if let Some(selection) = dialog.submission(picker.chosen, query) {
                    self.lookup_target(Some(selection), window, cx);
                }
                return;
            }
            Sheet::SessionLayouts(ref dialog) => {
                let Some(row) = dialog.rows(query).nth(picker.chosen) else {
                    return;
                };
                if self.connection.identity.read_only || self.connection.session.commands.is_none()
                {
                    None
                } else {
                    match self.session_action(Some(&row.id), cx) {
                        Ok(action) => Some(action),
                        Err(error) => {
                            self.connection_notice(Some(format!("{error:#}")), cx);
                            None
                        }
                    }
                }
            }
            Sheet::Placement(ref dialog) => {
                if let Some((_, target)) = dialog
                    .rows(self.connection.session.state.as_deref(), self.tab(), query)
                    .into_iter()
                    .nth(picker.chosen)
                {
                    self.choose_placement(picker.id, &target.into_owned(), window, cx);
                }
                return;
            }
            Sheet::Projects(ref dialog) => {
                let action = dialog.submit(self.project_sources(), query);
                if let Some(action) = action {
                    self.choose_project(action, window, cx);
                }
                return;
            }
            ref kind if palette::is_navigation(kind) => {
                let rows = self.navigation_rows(picker, cx);
                let index = kind
                    .projects()
                    .map_or(picker.chosen, |list| list.chosen)
                    .min(rows.len().saturating_sub(1));
                if let Some(row) = rows.into_iter().nth(index) {
                    self.choose_navigation(row.selection, window, cx);
                }
                return;
            }
            Sheet::Commands(_) => {
                let rows = self.command_rows(cx);
                let index = picker.chosen.min(rows.len().saturating_sub(1));
                if let Some(row) = rows.into_iter().nth(index) {
                    self.choose_command(row, window, cx);
                }
                return;
            }
            Sheet::BlockOptions { ref flavor } => {
                match serde_json::from_str::<serde_json::Map<String, Value>>(&new_label) {
                    Ok(options) => {
                        let flavor = flavor.clone();
                        self.close_sheet(window, cx);
                        self.split_plugin(flavor, options, Caller::Local, cx);
                    }
                    Err(err) => {
                        if let Some(picker) = &mut self.picker {
                            picker.key_error = Some(err.to_string());
                        }
                        cx.notify();
                    }
                }
                return;
            }
            Sheet::Browser(ref browser) => {
                if let Some(row) = browser
                    .rows(query, cx.global::<Preferences>())
                    .into_iter()
                    .nth(picker.chosen)
                {
                    self.choose_file_row(row.selection, window, cx);
                }
                return;
            }
            Sheet::DownloadProgress(_) => return,
            Sheet::BrowserAddress => {
                let target = picker
                    .target_id
                    .as_ref()
                    .filter(|id| Some(id.as_str()) == self.active_id());
                match target
                    .map(|id| super::actions::browser_split(id.clone(), &new_label))
                    .transpose()
                {
                    Ok(action) => action,
                    Err(error) => {
                        if let Some(picker) = &mut self.picker {
                            picker.key_error = Some(error.to_string());
                        }
                        cx.notify();
                        return;
                    }
                }
            }
            Sheet::Option { spec, title } => {
                match option_input(
                    spec,
                    title,
                    cx.global::<Preferences>(),
                    query,
                    picker.chosen,
                ) {
                    Ok(None) => return,
                    Ok(Some(value)) => {
                        self.close_sheet(window, cx);
                        if self.can_set_option(spec) {
                            let system = window.appearance();
                            let requested = Change::from_setting(spec, &value, system)
                                .map(|change| (vec![spec], vec![change]));
                            self.persist_settings(requested, system, &mut Caller::Local, cx);
                        }
                    }
                    Err(_) if matches!(spec.field, Some(Field::PaddingX | Field::PaddingY)) => (),
                    Err(error) => {
                        if let Some(picker) = &mut self.picker {
                            picker.key_error = Some(error.to_string());
                        }
                        cx.notify();
                    }
                }
                return;
            }
            Sheet::Scratchpads => {
                if let Some(kind) = picker.selected(self.scratchpad_rows(query)) {
                    self.close_sheet(window, cx);
                    self.scratchpad_action(kind, &mut Caller::Local, cx);
                }
                return;
            }
            Sheet::NavigationHistory(forward) => {
                if let Some((index, _)) = picker.selected(self.history_rows(forward, cx)) {
                    self.close_sheet(window, cx);
                    self.revisit(index, &mut Caller::Local, window, cx);
                }
                return;
            }
            Sheet::ActivityStatus(id) => {
                let prefs = cx.global::<Preferences>();
                if let Some(channel) = picker.selected(activity_rows(id, prefs)) {
                    let change = activity_change(id, channel, prefs);
                    self.save_preference(change, None, cx);
                    cx.notify();
                }
                return;
            }
            Sheet::Themes(dark) => {
                if let Some(name) = picker.selected(theme_rows(dark)) {
                    self.close_sheet(window, cx);
                    self.save_preference(Change::Theme { dark, name }, None, cx);
                }
                return;
            }
            Sheet::Ports(ref dialog) => {
                if let Some(row) = dialog.submit(picker, &self.connection, cx) {
                    self.choose_port(row, window, cx);
                }
                return;
            }
            Sheet::SendKey(ref dialog) => {
                let Some(pane) = dialog.target(self.active_id(), &self.connection) else {
                    self.close_sheet(window, cx);
                    return;
                };
                if let Some(Picker {
                    id,
                    kind: Sheet::SendKey(dialog),
                    key_error,
                    ..
                }) = &mut self.picker
                    && let Err(error) = dialog.submit(*id, pane, &new_label, window, cx)
                {
                    *key_error = Some(error.to_string());
                    cx.notify();
                }
                return;
            }
            Sheet::CopyCharacter | Sheet::CopySearch => {
                self.copy_query(query.to_owned(), window, cx);
                return;
            }
            Sheet::Host(ref dialog) => {
                let input = if dialog.button().is_some() {
                    host::Input::Submit
                } else if let Some((_, input)) = dialog
                    .rows(query, self.host_connections(), cx)
                    .into_iter()
                    .nth(picker.chosen)
                {
                    input
                } else {
                    return;
                };
                self.choose_host(input, window, cx);
                return;
            }
            Sheet::RenameSession => picker.target_session.as_ref().map(|session_id| {
                WorkspaceAction::RenameSession(new_label).in_session(session_id.clone())
            }),
            Sheet::RenameTab => picker
                .target_id
                .as_ref()
                .zip(picker.target_session.as_ref())
                .map(|(id, session_id)| {
                    WorkspaceAction::RenameWindow {
                        window_id: id.clone(),
                        label: new_label,
                    }
                    .in_session(session_id.clone())
                }),
            Sheet::RenamePane => picker
                .target_id
                .as_ref()
                .map(|id| WorkspaceAction::RenameBlock {
                    block_id: id.clone(),
                    label: new_label,
                }),
            _ => return,
        };
        self.close_sheet(window, cx);
        if let Some(action) = action {
            self.send(action, cx);
        }
    }

    fn choose_placement(
        &mut self,
        request: uuid::Uuid,
        target: &placement::Target<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Picker {
            id,
            kind: Sheet::Placement(dialog),
            ..
        }) = &self.picker
        else {
            return;
        };
        if *id != request {
            return;
        }
        let effect = self
            .connection
            .session
            .state
            .as_deref()
            .and_then(|state| dialog.select(state, self.tab(), self.active_id(), target));
        self.close_sheet(window, cx);
        match effect {
            Some(placement::Effect::Run(command)) => self.perform_command(
                Command::Layout(command),
                ActionOrigin::Palette,
                Caller::Local,
                window,
                cx,
            ),
            Some(placement::Effect::Send(action)) => self.send(action, cx),
            None => (),
        }
    }

    pub(super) fn open_pair_link(
        &mut self,
        link: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_sheet(
            Sheet::Host(HostDialog::pair(link)),
            String::new(),
            window,
            cx,
        );
    }

    fn choose_host(&mut self, input: host::Input, window: &mut Window, cx: &mut Context<Self>) {
        use host::Effect;
        let Some(Picker {
            kind: Sheet::Host(dialog),
            field,
            key_error,
            ..
        }) = &mut self.picker
        else {
            return;
        };
        *key_error = None;
        match dialog.apply(input, field.text(), window, cx) {
            Err(error) => {
                *key_error = Some(format!("{error:#}"));
                cx.notify();
            }
            Ok(Effect::Stay) => cx.notify(),
            Ok(Effect::Next) => {
                if let Some(picker) = self.picker.take() {
                    self.open_sheet(picker.kind, String::new(), window, cx);
                }
            }
            Ok(Effect::Run(command)) => {
                self.close_sheet(window, cx);
                self.perform_command(
                    Command::Host(command),
                    ActionOrigin::Palette,
                    Caller::Local,
                    window,
                    cx,
                );
            }
            Ok(Effect::Remove(host)) => {
                self.close_sheet(window, cx);
                crate::workspace::hosts::remove_host(host, window, cx);
            }
            Ok(Effect::Move(id, down)) => {
                self.close_sheet(window, cx);
                self.move_saved_host(&id, down, cx);
            }
            Ok(Effect::Add(label, address)) => {
                self.close_sheet(window, cx);
                crate::workspace::hosts::add_host(
                    label,
                    address,
                    self.connection.identity.read_only,
                    window,
                    cx,
                );
            }
            Ok(Effect::Saved) => self.close_sheet(window, cx),
        }
    }

    pub(crate) fn host_progress(
        &mut self,
        origin: Option<uuid::Uuid>,
        detail: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(origin) = origin {
            if let Some(Picker {
                kind: Sheet::Host(dialog),
                ..
            }) = &mut self.picker
                && dialog.progress(origin, detail)
            {
                cx.notify();
            }
        } else {
            self.connection_notice(Some(detail), cx);
        }
    }

    fn shortcut_rows(&self, dialog: &ShortcutDialog, query: &str) -> Vec<(String, shortcuts::Row)> {
        let Some(state) = &self.connection.session.state else {
            return Vec::new();
        };
        let bindings = state
            .keymap
            .as_ref()
            .map(|keymap| keymap.bindings.as_slice())
            .unwrap_or_default();
        dialog.rows(
            query,
            crate::workspace::workspace_keys::builtin_actions()
                .iter()
                .chain(self.extra_actions()),
            bindings,
        )
    }

    fn commit_shortcut(
        &mut self,
        update: shortcuts::Update,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match update {
            shortcuts::Update::Show(dialog) => {
                self.open_sheet(Sheet::Shortcuts(dialog), String::new(), window, cx);
            }
            shortcuts::Update::Ignored => {}
            shortcuts::Update::Cancel => self.close_sheet(window, cx),
            shortcuts::Update::Changed => cx.notify(),
            shortcuts::Update::Save(target, edit) => {
                target.save(edit, cx);
                self.close_sheet(window, cx);
            }
        }
    }

    pub(super) fn move_picker_row(&mut self, previous: bool, cx: &mut Context<Self>) {
        if let Some(Picker {
            kind: Sheet::Ports(PortDialog::Listening(ports)),
            field,
            scroll,
            ..
        }) = &mut self.picker
        {
            if let Some(index) =
                ports.move_listening_port_selection(previous, field.text(), &self.connection)
            {
                scroll.scroll_to_item(index);
                cx.notify();
            }
            return;
        }
        let rows = match &self.picker {
            Some(Picker {
                kind: Sheet::Targets(dialog),
                ..
            }) => dialog.len(),
            Some(Picker {
                kind: Sheet::SessionLayouts(dialog),
                field,
                ..
            }) => dialog.rows(field.text()).count(),
            Some(Picker {
                kind: Sheet::Commands(_),
                ..
            }) => self.command_rows(cx).len(),
            Some(Picker {
                kind: Sheet::Ports(dialog),
                field,
                ..
            }) => dialog.rows(field.text(), &self.connection, cx).len(),
            Some(Picker {
                kind: Sheet::Browser(browser),
                field,
                ..
            }) => browser.rows(field.text(), cx.global::<Preferences>()).len(),
            Some(Picker {
                kind: Sheet::Shortcuts(dialog),
                field,
                ..
            }) => self.shortcut_rows(dialog, field.text()).len(),
            Some(Picker {
                kind: Sheet::Host(dialog),
                field,
                ..
            }) => dialog.rows(field.text(), self.host_connections(), cx).len(),
            Some(Picker {
                kind: Sheet::Projects(dialog),
                field,
                ..
            }) => dialog.rows(self.project_sources(), field.text()).len(),
            Some(Picker {
                kind: Sheet::Placement(dialog),
                field,
                ..
            }) => dialog
                .rows(
                    self.connection.session.state.as_deref(),
                    self.tab(),
                    field.text(),
                )
                .len(),
            Some(picker) if palette::is_navigation(&picker.kind) => {
                self.navigation_rows(picker, cx).len()
            }
            Some(picker) => {
                let query = picker.field.text();
                match picker.kind {
                    Sheet::ActivityStatus(id) => {
                        filtered(query, activity_rows(id, cx.global::<Preferences>())).len()
                    }
                    Sheet::NavigationHistory(forward) => {
                        filtered(query, self.history_rows(forward, cx)).len()
                    }
                    Sheet::Scratchpads => filtered(query, self.scratchpad_rows(query)).len(),
                    Sheet::Option { spec, title } => filtered(
                        query,
                        option_choices(spec, title, cx.global::<Preferences>()),
                    )
                    .len(),
                    Sheet::Themes(dark) => filtered(query, theme_rows(dark)).len(),
                    _ => 0,
                }
            }
            None => 0,
        };
        let Some(picker) = self.picker.as_mut().filter(|_| rows != 0) else {
            return;
        };
        if let Some(projects) = picker.kind.projects_mut() {
            picker.scroll.scroll_to_item(projects.step(rows, previous));
            cx.notify();
            return;
        }
        picker.chosen = cycle(picker.chosen, rows, previous).unwrap_or_default();
        if let Sheet::Commands(palette) = &picker.kind
            && palette::needs_virtual_list(rows)
        {
            let scroll = &palette.scroll;
            if scroll.item_count() != rows {
                scroll.reset(rows);
            }
            if scroll.bounds_for_item(picker.chosen).is_some() {
                scroll.scroll_to_reveal_item(picker.chosen);
            } else {
                scroll.scroll_to(gpui::ListOffset {
                    item_ix: picker.chosen,
                    offset_in_item: px(0.),
                });
            }
        } else {
            picker.scroll.scroll_to_item(picker.chosen);
        }
        cx.notify();
    }

    pub(super) fn picker_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Picker {
            kind: Sheet::Shortcuts(dialog),
            ..
        }) = &mut self.picker
            && let Some(update) = dialog.record(
                event,
                window.modifiers().shift,
                cx.keyboard_layout().name() == "English (US)",
            )
        {
            self.commit_shortcut(update, window, cx);
            cx.stop_propagation();
            return;
        }
        if let Some(picker) = self
            .picker
            .as_mut()
            .filter(|p| matches!(p.kind, Sheet::ConfirmClose(_)))
        {
            use crate::settings::confirmation;
            match confirmation::key(&event.keystroke, &mut picker.chosen, 3, Some(0)) {
                Some(confirmation::CHECKBOX) => self.toggle_close_opt_out(cx),
                Some(index) => self.answer_bulk_close(index == 1, window, cx),
                None => cx.notify(),
            }
            cx.stop_propagation();
            return;
        }
        if self
            .picker
            .as_ref()
            .is_some_and(|p| matches!(p.kind, Sheet::Prompt))
            && self.script_prompt_key(event, cx)
        {
            cx.stop_propagation();
            return;
        }
        if self
            .picker
            .as_ref()
            .is_some_and(|p| matches!(p.kind, Sheet::Find) && !p.field.is_composing())
        {
            let shortcut = self.connection.session.keys.resolve(
                event,
                window.modifiers().shift,
                cx.keyboard_layout().name() == "English (US)",
                |shortcut| {
                    matches!(
                        shortcut,
                        ShortcutCandidate::Command(Command::Terminal(
                            TerminalCommand::FindNext { .. }
                        ))
                    )
                },
            );
            if let Some(Shortcut::Command(command)) = shortcut {
                self.perform_command(command, ActionOrigin::Key, Caller::Local, window, cx);
                cx.stop_propagation();
                return;
            }
            if matches!(shortcut, Some(Shortcut::Consumed)) {
                cx.stop_propagation();
                return;
            }
        }
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        if let Some(mode) = self
            .picker
            .as_ref()
            .filter(|p| !p.field.is_composing())
            .and_then(|p| p.kind.list_mode())
            && let Some(shortcut) = self.connection.session.keys.list_binding(
                mode,
                event,
                window.modifiers().shift,
                cx.keyboard_layout().name() == "English (US)",
            )
        {
            match shortcut {
                Shortcut::Command(command) => {
                    self.perform_command(command, ActionOrigin::Key, Caller::Local, window, cx)
                }
                Shortcut::Builtin(builtin, args) => self.perform_builtin(
                    builtin,
                    &args,
                    ActionOrigin::Key,
                    Caller::Local,
                    window,
                    cx,
                ),
                Shortcut::Perform { action, args } => self.perform(
                    Invocation::local(&action, &args, ActionOrigin::Key),
                    window,
                    cx,
                ),
                Shortcut::Forward { .. } | Shortcut::ForwardCopy | Shortcut::Consumed => (),
            }
            cx.stop_propagation();
            return;
        }
        if mods.control
            && !mods.shift
            && !mods.alt
            && !mods.platform
            && matches!(key, "j" | "k")
            && self
                .picker
                .as_ref()
                .is_some_and(|p| !p.field.is_composing() && p.kind.list_mode().is_some())
        {
            if cx
                .global::<Preferences>()
                .flag(options::appearance::VIM_LIST)
            {
                self.move_picker_row(key == "k", cx);
                cx.stop_propagation();
                return;
            }
            if key == "k"
                && let Some(field) = self.picker.as_mut().and_then(Picker::editable_field)
            {
                field.delete_to_end();
                self.picker_edited(true, window, cx);
                cx.stop_propagation();
                return;
            }
        }
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.field.is_composing() && key != "escape" {
            return;
        }
        match key {
            "escape" => self.close_sheet(window, cx),
            "tab"
                if let Sheet::Navigate(nav) = &picker.kind
                    && let Some(filter) = nav.filter()
                    && !mods.alt
                    && !mods.control
                    && !mods.platform =>
            {
                Self::filter_navigation(picker, filter.next(mods.shift));
                cx.notify();
            }
            "enter" if matches!(picker.kind, Sheet::Find) => {
                if let Some(pane) = self
                    .connection
                    .session
                    .focused
                    .as_ref()
                    .and_then(|id| self.connection.pane_registry.terminals.get(id))
                {
                    pane.update(cx, |p, cx| p.find_next(mods.shift, cx));
                }
            }
            "enter"
                if (mods.control || mods.platform)
                    && matches!(picker.kind, Sheet::Ports(PortDialog::Listening(_))) =>
            {
                self.use_selected_port(true, window, cx);
            }
            "enter" => self.submit_sheet(window, cx),
            "up" | "down" => self.move_picker_row(key == "up", cx),
            _ => match picker
                .field
                .key(&event.keystroke, picker.field_locked(), cx)
            {
                field::KeyResult::Unhandled => return,
                field::KeyResult::Handled => cx.notify(),
                field::KeyResult::Edited => self.picker_edited(true, window, cx),
            },
        }
        cx.stop_propagation();
    }

    fn picker_edited(&mut self, committed: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        picker.key_error = None;
        picker.chosen = 0;
        if let Some(projects) = picker.kind.projects_mut() {
            projects.filter_changed();
        }
        if let Some(prompt) = &mut self.prompt {
            prompt.filter_changed();
        }
        if let Sheet::Commands(palette) = &picker.kind {
            palette.scroll.reset(0);
        }
        picker.scroll.scroll_to_item(0);
        if matches!(picker.kind, Sheet::Find)
            && let Some(pane) = self
                .connection
                .session
                .focused
                .as_ref()
                .and_then(|id| self.connection.pane_registry.terminals.get(id))
        {
            pane.update(cx, |p, cx| {
                p.find_text(Some(picker.field.text().to_owned()), cx)
            });
        }
        if matches!(picker.kind, Sheet::Targets(_)) {
            self.lookup_target(None, window, cx);
            cx.notify();
            return;
        }
        if let Sheet::Ports(PortDialog::Listening(ports)) = &mut picker.kind {
            ports.reset_listening_port_selection(picker.field.text(), &self.connection);
        }
        if committed
            && matches!(picker.kind, Sheet::CopyCharacter)
            && !picker.field.text().is_empty()
        {
            let value = picker.field.text().to_owned();
            self.copy_query(value, window, cx);
        }
        cx.notify();
    }

    fn value_list<T: PartialEq + 'static>(
        &self,
        picker: &Picker,
        c: Chrome,
        cx: &mut Context<Self>,
        source: impl Fn(&Self, &str, &gpui::App) -> Vec<(String, T)> + Copy + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let query = gpui::SharedString::from(picker.field.text().to_owned());
        let rows = filtered(&query, source(self, &query, cx));
        let mut list = choice_list(&picker.scroll);
        if rows.is_empty() && !matches!(picker.kind, Sheet::Scratchpads) {
            return list.child(div().p_2().text_color(rgb(c.muted)).child("No matches"));
        }
        let id = picker.id;
        let dynamic = match picker.kind {
            Sheet::Option { spec, .. } => options::terminal::FONT_FACES.contains(&spec.id),
            _ => true,
        };
        for (i, row) in rows.into_iter().enumerate() {
            let query = query.clone();
            list = list.child(
                choice_row(i, i == picker.chosen, c)
                    .child(
                        div()
                            .when(matches!(picker.kind, Sheet::NavigationHistory(_)), |d| {
                                d.flex_1().min_w_0().truncate()
                            })
                            .child(row.0.clone()),
                    )
                    .on_click(cx.listener(move |ui, _, window, cx| {
                        if !ui
                            .picker
                            .as_ref()
                            .is_some_and(|p| p.id == id && p.field.text() == query.as_str())
                        {
                            return;
                        }
                        if dynamic && !row_is_current(&query, source(ui, &query, cx), i, &row) {
                            return;
                        }
                        if let Some(picker) = &mut ui.picker {
                            picker.chosen = i;
                            ui.submit_sheet(window, cx);
                        }
                    })),
            );
        }
        list
    }

    pub(super) fn picker_view(
        &self,
        c: Chrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(picker) = &self.picker else {
            return div().into_any_element();
        };
        match &picker.kind {
            Sheet::Prompt => return self.script_prompt_view(c, cx),
            Sheet::ConfirmClose(dialog) => return dialog.view(picker.chosen, window, cx),
            kind if matches!(kind, Sheet::Commands(_)) || palette::is_navigation(kind) => {
                return self.palette_view(picker, c, cx);
            }
            _ => (),
        }
        let name = match picker.kind {
            Sheet::Browser(ref browser) => browser.title(),
            Sheet::BrowserAddress => "Address or search (optional)",
            Sheet::BlockOptions { .. } => "Plugin options (JSON object)",
            Sheet::DownloadProgress(_) => "Downloading File…",
            Sheet::Option { title, .. } => title,
            Sheet::Themes(_) => "Change Theme…",
            Sheet::Targets(_) => "Session, tab or pane · Label, position or ID",
            Sheet::Projects(ref dialog) => dialog.hint(),
            Sheet::SessionLayouts(_) => "New Session with Layout…",
            Sheet::Scratchpads => "Find a scratchpad or type a new name…",
            Sheet::NavigationHistory(false) => "Navigate Back",
            Sheet::NavigationHistory(true) => "Navigate Forward",
            Sheet::Shortcuts(ref dialog) => dialog.hint(),
            Sheet::RenameSession => "Rename Session",
            Sheet::RenameTab => "Rename Tab",
            Sheet::Placement(ref dialog) => dialog.hint(),
            Sheet::Host(ref dialog) => dialog.hint(),
            Sheet::Ports(ref dialog) => dialog.hint(),
            Sheet::RenamePane => "Rename Pane",
            Sheet::Find => "Find in Terminal…",
            Sheet::CopyCharacter => "Find character…",
            Sheet::CopySearch => "Search scrollback…",
            Sheet::SendKey(_) => "Key to send, e.g. ctrl+l",
            Sheet::ActivityStatus(id) => {
                options::find_generic(id).map_or("Activity", |spec| spec.title)
            }
            Sheet::Prompt
            | Sheet::ConfirmClose(_)
            | Sheet::Commands(_)
            | Sheet::Sessions(_)
            | Sheet::SessionMenu { .. }
            | Sheet::Navigate(_)
            | Sheet::ActivityFilter => unreachable!(),
        };
        let (file_rows, completion) = if let Sheet::Browser(browser) = &picker.kind {
            let query = picker.field.text();
            let rows = browser.rows(query, cx.global::<Preferences>());
            let completion = rows
                .get(picker.chosen)
                .and_then(|row| browser.listing.path_completion(query, row));
            (Some(rows), completion)
        } else {
            (None, None)
        };
        let input = if let Sheet::DownloadProgress(download) = &picker.kind {
            div()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(format!("Downloading {}", download.name))
                .child(div().text_color(rgb(c.muted)).child(download.description()))
        } else if let Sheet::Shortcuts(ShortcutDialog::Recording { keys, .. }) = &picker.kind {
            div()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child("Press a shortcut. Enter saves it.")
                .child(keys.join("  "))
        } else {
            div()
                .relative()
                .px(px(12.))
                .h(px(39.))
                .flex()
                .gap(px(7.))
                .items_center()
                .text_size(px(15.))
                .border_b_1()
                .border_color(rgb(c.line))
                .child(div().text_color(rgb(c.muted)).child("⌕"))
                .child(self.picker_text_field(name, completion, c, cx))
        };
        let mut menu = div()
            .id("picker-menu")
            .w(px(390.))
            .max_w_full()
            .rounded(px(10.))
            .bg(rgb(c.panel))
            .border_1()
            .border_color(rgb(c.line))
            .shadow_lg()
            .overflow_hidden()
            .occlude()
            .on_mouse_down_out(cx.listener(|ui, _, window, cx| ui.close_sheet(window, cx)))
            .child(input);
        if let Sheet::Host(dialog) = &picker.kind {
            menu = menu.child(dialog.content(
                picker,
                dialog.rows(picker.field.text(), self.host_connections(), cx),
                c,
                cx,
            ));
        } else if let Some(error) = &picker.key_error {
            menu = menu.child(div().px_2().py_1().child(error.clone()));
        }
        if let Sheet::Projects(dialog) = &picker.kind {
            menu = menu.child(dialog.content(
                picker,
                self.project_sources(),
                dialog.list.notice(self.project_hosts()),
                c,
                cx,
            ));
        }
        let button = match &picker.kind {
            Sheet::Host(dialog) => dialog.button(),
            Sheet::Ports(_) => Some("Forward"),
            Sheet::DownloadProgress(_) => Some("Cancel"),
            Sheet::CopyCharacter | Sheet::CopySearch => Some("Find"),
            Sheet::Projects(dialog) => (!dialog.is_list()).then_some("Save"),
            Sheet::Option { spec, .. } if spec.field.is_some() => Some("Set"),
            Sheet::SendKey(_) => Some("Send"),
            _ => Some("Rename"),
        };
        if let Some(rows) = file_rows {
            let mut list = choice_list(&picker.scroll);
            if rows.is_empty() {
                list = list.child(div().p_2().text_color(rgb(c.muted)).child("No matches"));
            }
            let id = picker.id;
            for (i, row) in rows.into_iter().enumerate() {
                let selection = Cell::new(Some(row.selection));
                list = list.child(
                    choice_row(i, i == picker.chosen, c)
                        .child(div().child(row.title))
                        .on_click(cx.listener(move |ui, _, window, cx| {
                            if ui.picker.as_ref().is_some_and(|p| p.id == id)
                                && let Some(selection) = selection.take()
                            {
                                ui.choose_file_row(selection, window, cx);
                            }
                        })),
                );
            }
            menu = menu.child(list);
        } else if let Sheet::Targets(dialog) = &picker.kind {
            menu = menu.child(dialog.content(picker, c, cx));
        } else if let Sheet::SessionLayouts(dialog) = &picker.kind {
            menu = menu.child(dialog.content(picker, c, cx));
        } else if let Sheet::Shortcuts(dialog) = &picker.kind {
            let rows = self.shortcut_rows(dialog, picker.field.text());
            menu = menu.child(dialog.content(picker, rows, c, cx));
        } else if let Sheet::Placement(dialog) = &picker.kind {
            if let Placement::Reattach {
                panes: Some(Err(error)),
                ..
            } = dialog
            {
                menu = menu.child(div().px_2().py_1().child(error.clone()));
            }
            let mut list = choice_list(&picker.scroll);
            let rows = dialog.rows(
                self.connection.session.state.as_deref(),
                self.tab(),
                picker.field.text(),
            );
            if rows.is_empty() {
                list = list.child(div().p_2().text_color(rgb(c.muted)).child(dialog.empty()));
            }
            let request = picker.id;
            for (i, (title, target)) in rows.into_iter().enumerate() {
                let target = target.into_owned();
                list = list.child(
                    choice_row(i, i == picker.chosen, c)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(title.into_owned()),
                        )
                        .on_click(cx.listener(move |ui, _, window, cx| {
                            ui.choose_placement(request, &target, window, cx);
                        })),
                );
            }
            menu = menu.child(list);
        } else if let Sheet::Ports(dialog) = &picker.kind
            && dialog.is_list()
        {
            menu = menu.child(dialog.content(picker, &self.connection, c, cx));
        } else if let Sheet::NavigationHistory(forward) = picker.kind {
            menu = menu.child(
                self.value_list(picker, c, cx, move |ui, _, cx| ui.history_rows(forward, cx)),
            );
        } else if matches!(picker.kind, Sheet::Scratchpads) {
            menu = menu
                .child(self.value_list(picker, c, cx, |ui, query, _| ui.scratchpad_rows(query)));
        } else if let Sheet::Themes(dark) = picker.kind {
            menu = menu.child(self.value_list(picker, c, cx, move |_, _, _| theme_rows(dark)));
        } else if let Sheet::ActivityStatus(id) = picker.kind {
            menu = menu.child(self.value_list(picker, c, cx, move |_, _, cx| {
                activity_rows(id, cx.global::<Preferences>())
            }));
        } else if let Sheet::Option { spec, title } = picker.kind
            && option_has_choices(spec)
        {
            menu = menu.child(self.value_list(picker, c, cx, move |_, _, cx| {
                option_choices(spec, title, cx.global::<Preferences>())
            }));
        } else if matches!(picker.kind, Sheet::Find) {
            let count = self
                .connection
                .session
                .focused
                .as_ref()
                .and_then(|id| self.connection.pane_registry.terminals.get(id))
                .map_or(0, |p| p.read(cx).find_count);
            menu = menu.child(
                div()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .child(div().flex_1().child(format!("{count} matches")))
                    .child(self.action_button("Find Previous", "↑", "client.find.previous", c, cx))
                    .child(self.action_button("Find Next", "↓", "client.find.next", c, cx)),
            );
        } else if let Some(button) = button {
            let cancel = matches!(&picker.kind, Sheet::DownloadProgress(_))
                || matches!(&picker.kind, Sheet::Host(dialog) if dialog.locked());
            menu = menu.child(
                div().flex().justify_end().p_1().child(
                    div()
                        .id("confirm-label")
                        .cursor_pointer()
                        .rounded(px(4.))
                        .bg(rgb(c.selected))
                        .px_2()
                        .py_1()
                        .child(button)
                        .on_click(cx.listener(move |ui, _, w, cx| {
                            if cancel {
                                ui.close_sheet(w, cx);
                            } else {
                                ui.submit_sheet(w, cx);
                            }
                        })),
                ),
            );
        }
        div()
            .absolute()
            .inset_0()
            .pt(px(48.))
            .px(px(8.))
            .flex()
            .flex_col()
            .items_center()
            .child(menu)
            .into_any_element()
    }
}

fn choice_list(scroll: &ScrollHandle) -> gpui::Stateful<gpui::Div> {
    div()
        .id("choices")
        .track_scroll(scroll)
        .overflow_y_scroll()
        .max_h(px(275.))
        .p(px(4.))
}

fn choice_row(i: usize, selected: bool, c: Chrome) -> gpui::Stateful<gpui::Div> {
    div()
        .id(("choice", i))
        .h(px(29.))
        .rounded(px(5.))
        .px(px(8.))
        .flex()
        .gap(px(12.))
        .items_center()
        .cursor_pointer()
        .when(selected, |s| s.bg(rgb(c.selected)))
        .hover(move |s| s.bg(rgb(c.hover)))
}

#[cfg(test)]
mod selection_tests {
    use super::{
        CommandPalette, HostId, Preferences, Sheet, activity_rows, filtered, options,
        row_is_current,
    };

    #[test]
    fn only_matching_actions_toggle_an_open_dialog() {
        let palette = |id| Sheet::Commands(Box::new(CommandPalette::new(HostId(id))));
        assert!(palette(1).toggles(&palette(1)));
        assert!(!palette(1).toggles(&palette(2)));
        assert!(Sheet::RenameTab.toggles(&Sheet::RenameTab));
        assert!(!Sheet::RenameTab.toggles(&Sheet::RenamePane));
        assert!(!Sheet::Prompt.toggles(&Sheet::Prompt));
    }

    #[test]
    fn unfiltered_activity_clicks_refuse_reversed_toggles() {
        let id = options::activity::DONE;
        let mut prefs = Preferences::default();
        let rows = activity_rows(id, &prefs);
        let (index, sound) = rows
            .iter()
            .enumerate()
            .find(|(_, row)| row.1 == Some("sound"))
            .unwrap();
        assert!(row_is_current("", activity_rows(id, &prefs), index, sound));
        prefs.activity.set_channel(id, "sound", false).unwrap();
        assert!(!row_is_current("", activity_rows(id, &prefs), index, sound));
        let disabled = vec![("Enable Activity".into(), None)];
        assert!(!row_is_current("", disabled, 0, &rows[0]));
    }

    #[test]
    fn filtering_preserves_original_history_indices_and_order() {
        let rows = vec![
            ("Alpha".into(), 7usize),
            ("Beta".into(), 2),
            ("Alpha".into(), 0),
        ];
        assert_eq!(
            filtered("aLp", rows),
            [("Alpha".into(), 7), ("Alpha".into(), 0)]
        );
    }

    #[test]
    fn clicks_refuse_reordered_rows_and_reused_history_indices() {
        let expected = ("Shell".to_owned(), (7usize, "pane A"));
        let rows = vec![("Editor".into(), (5, "pane B")), expected.clone()];
        assert!(row_is_current("shell", rows, 0, &expected));
        let shifted = vec![("Shell".into(), (6, "pane B")), expected.clone()];
        assert!(!row_is_current("shell", shifted, 0, &expected));
        let reused = vec![("Shell".into(), (7, "pane C"))];
        assert!(!row_is_current("shell", reused, 0, &expected));
        assert!(!row_is_current("shell", vec![], 0, &expected));
    }
}
