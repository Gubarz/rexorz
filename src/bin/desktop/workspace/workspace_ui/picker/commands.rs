//! Command palette identity, ranking, and activation.
use super::{
    Caller, HostId, Picker, Sheet, WorkspaceUi, block_actions::BlockActions, palette::section,
};
use crate::{
    config::{custom_actions::Catalog, preferences::Preferences},
    workspace::{
        workspace_keys::{CommandShortcuts, ShortcutArgs, additional_actions},
        workspace_ui::{actions::palette_action, settings_actions::automation_action, updates},
    },
};
use gpui::{App, Context, ListAlignment, ListState, Window, px};
use rex_api::workspace::action::ActionOrigin;
use rex_commands::{Builtin, Command};
use rex_config::options;
use serde_json::Value;

pub(in crate::workspace::workspace_ui) struct CommandPalette {
    pub(super) host: HostId,
    pub(super) block_actions: BlockActions,
    pub(super) scroll: ListState,
}

// Toggling the palette on this host is independent of its scroll position and block snapshot.
impl PartialEq for CommandPalette {
    fn eq(&self, other: &Self) -> bool {
        self.host == other.host
    }
}

#[derive(Clone, PartialEq)]
pub(super) enum Selection {
    Command(Builtin, Command),
    Unavailable(Builtin),
    Builtin(Builtin),
    Registered(&'static str),
    Custom(String),
    Split(String),
    Extension { name: String, args: Value },
}

impl Selection {
    fn builtin(builtin: Builtin) -> Self {
        match Command::decode(builtin, &Value::Null) {
            Ok(Some(command)) => Self::Command(builtin, command),
            Ok(None) => Self::Builtin(builtin),
            Err(_) => Self::Unavailable(builtin),
        }
    }

    pub(super) fn resolve(&self, rows: Vec<CommandRow>) -> Option<(usize, CommandRow)> {
        rows.into_iter()
            .enumerate()
            .find(|(_, row)| row.selection == *self)
    }

    pub(super) fn id(&self) -> &str {
        match self {
            Self::Command(builtin, _) | Self::Unavailable(builtin) | Self::Builtin(builtin) => {
                builtin.id()
            }
            Self::Registered(id) => id,
            Self::Custom(_) => Builtin::CustomActionRun.id(),
            Self::Split(_) => Builtin::BlockSplit.id(),
            Self::Extension { name, .. } => name,
        }
    }

    pub(super) fn shortcut(&self, keys: &CommandShortcuts<'_>) -> Option<String> {
        match self {
            Self::Custom(id) => keys.label(self.id(), ShortcutArgs::Text("id", id)),
            Self::Split(flavor) => keys.label(self.id(), ShortcutArgs::Text("flavor", flavor)),
            Self::Extension { name, args } => keys.label(name, args),
            _ => keys.label(self.id(), &Value::Null),
        }
    }
}

pub(super) struct CommandRow {
    pub(super) title: String,
    pub(super) selection: Selection,
    pub(super) checked: bool,
    pub(super) disabled: Option<String>,
}

impl CommandRow {
    fn new(title: String, selection: Selection) -> Self {
        Self {
            title,
            selection,
            checked: false,
            disabled: None,
        }
    }
}

impl CommandPalette {
    pub(in crate::workspace::workspace_ui) fn new(host: HostId) -> Self {
        Self {
            host,
            block_actions: BlockActions::default(),
            scroll: ListState::new(0, ListAlignment::Top, px(70.)),
        }
    }

    fn extension(&self, title: String, name: String, args: Value) -> CommandRow {
        CommandRow {
            title,
            checked: self.block_actions.checked(&name, &args),
            disabled: self
                .block_actions
                .disabled_reason(&name, &args)
                .map(str::to_owned),
            selection: Selection::Extension { name, args },
        }
    }

    fn rank(rows: &mut Vec<CommandRow>, query: &str) {
        let query = query.to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        if !terms.is_empty() {
            rows.retain(|row| {
                let title = row.title.to_lowercase();
                terms.iter().all(|term| title.contains(term))
            });
        }
        // Keep sections together and promote the first exact title ahead of prefix matches.
        let exact = |row: &CommandRow| row.title.eq_ignore_ascii_case(query.trim());
        let first = rows.iter().find(|row| exact(row)).map(section);
        rows.sort_by_key(|row| {
            let group = section(row);
            (Some(group) != first, group, !exact(row))
        });
    }

    fn catalog(cx: &App) -> Vec<CommandRow> {
        let prefs = cx.global::<Preferences>();
        let visible = |id| options::find_generic(id).is_none_or(|spec| prefs.shows_option(spec));
        let mut rows: Vec<_> = Builtin::ALL
            .iter()
            .copied()
            .filter(|builtin| builtin.in_palette() && visible(builtin.id()))
            .map(|builtin| {
                let title = if builtin == Builtin::UpdateAccept {
                    updates::accept_title(cx).unwrap_or_else(|| builtin.title().into())
                } else {
                    builtin.title().into()
                };
                CommandRow::new(title, Selection::builtin(builtin))
            })
            .collect();
        rows.extend(
            additional_actions()
                .filter(|(id, _)| !automation_action(id) && visible(id))
                .map(|(id, title)| CommandRow::new(title.into(), Selection::Registered(id))),
        );
        rows
    }
}

impl WorkspaceUi {
    pub(super) fn command_rows(&self, cx: &App) -> Vec<CommandRow> {
        let Some(Picker {
            kind: Sheet::Commands(palette),
            field,
            ..
        }) = &self.picker
        else {
            return Vec::new();
        };
        let mut rows = CommandPalette::catalog(cx);
        if self.custom_action_available() {
            let terminal = self.command_action_available();
            rows.extend(
                cx.global::<Catalog>()
                    .actions
                    .iter()
                    .filter(|spec| spec.lua.is_some() || terminal)
                    .map(|spec| {
                        CommandRow::new(spec.title.clone(), Selection::Custom(spec.id.clone()))
                    }),
            );
        }
        if let Some(state) = &self.connection.session.state
            && self.active_id().is_some()
        {
            rows.extend(state.terminal_plugins.iter().map(|(flavor, spec)| {
                CommandRow::new(
                    format!("Open {} in Split", spec.title),
                    Selection::Split(flavor.clone()),
                )
            }));
        }
        let creator = self.active_id().and_then(|id| self.block_creator(id));
        for action in self.extra_actions().filter(|a| palette_action(a, creator)) {
            if let Some(title) = &action.title
                && !title.is_empty()
                && palette.block_actions.includes(action, &Value::Null)
            {
                rows.push(palette.extension(title.clone(), action.name.clone(), Value::Null));
            }
        }
        rows.extend(
            self.plugins
                .palette_choices(cx.global::<crate::plugins::Plugins>())
                .into_iter()
                .map(|(title, name, args)| palette.extension(title, name, args)),
        );
        CommandPalette::rank(&mut rows, field.text());
        rows
    }

    pub(super) fn can_choose_command(&self, selection: &Selection) -> bool {
        match selection {
            Selection::Command(_, command) => self.can_command(command, false),
            Selection::Unavailable(_) => false,
            Selection::Custom(_) => self.custom_action_available(),
            Selection::Split(flavor) => self.can_split_plugin(flavor),
            Selection::Extension { name, args } => self.can(name, args),
            Selection::Registered(id) => self.can_extension(id),
            Selection::Builtin(builtin) => self.can_builtin(*builtin, &Value::Null),
        }
    }

    pub(super) fn choose_command(
        &mut self,
        row: CommandRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if row.disabled.is_some() || !self.can_choose_command(&row.selection) {
            let action = row.selection.id();
            let reason = if let Some(reason) = row.disabled.as_deref() {
                reason
            } else if action == "client.notice.dismiss" {
                "There is no notice to dismiss."
            } else if self.connection.session.commands.is_none() {
                "Connect to a Rex server to use this command."
            } else if self.connection.identity.read_only {
                "This window is read-only."
            } else if action.starts_with("client.tab.move_to_") {
                "Moving a tab requires an attached tab, another session, and a server that supports tab transfers."
            } else if action.starts_with("client.navigate.") {
                "There is no destination in this direction in navigation history."
            } else if action.starts_with("pane.copy_mode.") {
                "Select a terminal that supports copy mode."
            } else if self.active_id().is_none() {
                "Select a pane to use this command."
            } else {
                "The current pane or session does not support this command."
            };
            drop(window.prompt(
                gpui::PromptLevel::Info,
                &row.title,
                Some(reason),
                &["OK"],
                cx,
            ));
            return;
        }
        if let Selection::Split(flavor) = &row.selection
            && let Some(spec) = self
                .connection
                .session
                .state
                .as_ref()
                .and_then(|state| state.terminal_plugins.get(flavor))
            && !spec.required_options.is_empty()
        {
            let options = spec
                .required_options
                .iter()
                .cloned()
                .map(|key| (key, Value::Null))
                .collect();
            self.open_sheet(
                Sheet::BlockOptions {
                    flavor: flavor.clone(),
                },
                Value::Object(options).to_string(),
                window,
                cx,
            );
            return;
        }
        self.close_sheet(window, cx);
        match row.selection {
            Selection::Command(_, command) => {
                self.perform_command(command, ActionOrigin::Palette, Caller::Local, window, cx)
            }
            Selection::Unavailable(_) => {}
            Selection::Builtin(builtin) => self.perform_builtin(
                builtin,
                &Value::Null,
                ActionOrigin::Palette,
                Caller::Local,
                window,
                cx,
            ),
            Selection::Registered(id) => self.act(id, &Value::Null, window, cx),
            Selection::Custom(id) => {
                let spec = cx.global::<Catalog>().resolve_id(&id);
                self.run_custom_action(spec, None, window, cx);
            }
            Selection::Split(flavor) => {
                self.split_plugin(flavor, Default::default(), Caller::Local, cx)
            }
            Selection::Extension { name, args } => self.act(&name, &args, window, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Builtin, Command, CommandPalette, CommandRow, Selection};
    use rex_commands::terminal::TerminalCommand;
    use serde_json::json;

    #[test]
    fn missing_counts_do_not_fall_back_to_named_dispatch() {
        for builtin in [Builtin::ScrollLines, Builtin::ScrollPages] {
            let selection = Selection::builtin(builtin);
            assert!(matches!(selection, Selection::Unavailable(_)));
            assert_eq!(selection.id(), builtin.id());
        }
        assert!(matches!(
            Selection::builtin(Builtin::FindOpen),
            Selection::Command(_, Command::Terminal(TerminalCommand::FindOpen))
        ));
        assert!(matches!(
            Selection::builtin(Builtin::WindowNew),
            Selection::Builtin(Builtin::WindowNew)
        ));
    }

    #[test]
    fn ranking_preserves_exact_match_precedence_and_section_order() {
        let mut rows = vec![
            CommandRow::new(
                "New session".into(),
                Selection::Builtin(Builtin::SessionNew),
            ),
            CommandRow::new(
                "New option".into(),
                Selection::Registered("client.setting.demo"),
            ),
            CommandRow::new("New".into(), Selection::Registered("client.setting.other")),
            CommandRow::new("Settings".into(), Selection::Registered("client.settings")),
        ];
        CommandPalette::rank(&mut rows, " NEW ");
        assert_eq!(
            rows.iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            ["New", "New option", "New session"]
        );
        CommandPalette::rank(&mut rows, "SeSSion new");
        assert!(matches!(
            rows.as_slice(),
            [CommandRow {
                selection: Selection::Builtin(Builtin::SessionNew),
                ..
            }]
        ));
    }

    #[test]
    fn refreshing_keeps_arguments_and_does_not_select_by_title() {
        let surface = |id: &str| Selection::Extension {
            name: "rexorz.plugin.open".into(),
            args: json!({"plugin":"demo", "surface":id, "slot":"window"}),
        };
        let selected = surface("b");
        let rows = vec![
            CommandRow::new("Inspector".into(), surface("a")),
            CommandRow::new("Renamed".into(), surface("b")),
        ];
        assert!(
            surface("missing")
                .resolve(vec![CommandRow::new("Inspector".into(), surface("a"))])
                .is_none()
        );
        assert_eq!(
            selected.resolve(rows).map(|(i, row)| (i, row.title)),
            Some((1, "Renamed".into()))
        );
        assert!(Selection::Split("demo".into()) != Selection::Split("other".into()));
        assert!(Selection::Custom("demo".into()) != Selection::Custom("other".into()));
    }
}
