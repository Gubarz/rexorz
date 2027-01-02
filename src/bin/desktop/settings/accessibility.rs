use super::*;
use crate::platform::accessibility::{Event, ROOT, node_id};
use crate::plugins::{Plugins, manifest::SettingKind};
use accesskit::{Action, ActionData, Node, NodeId, Role, Toggled};
use controls::Number;
use dialog::Draft;
use interface::{Row, TOOLBAR_LAYOUTS};
use plugins::PluginEdit;
use rex_config::options::{self, Spec};

enum Target {
    Page(Page),
    Back,
    ServerVersion(server_releases::ServerReleaseControl),
    Toggle(&'static Spec, bool),
    ToggleFlag(fn(bool) -> Change, bool),
    ToolbarLayout(ToolbarLayout),
    Edit(Edit),
    Choice(usize),
    Input,
    Reset,
    Accept,
    Dismiss,
    Search,
    SearchInput,
    ClearSearch,
    SearchResult(search::SearchMatch),
    Number(Number),
    PluginValue(PluginEdit, String),
    PluginStep(PluginEdit, bool),
    InstallPlugin,
    ReloadPlugins,
    EnablePlugin(String, bool),
    InspectPlugin(inspector::Selection),
    CopyPluginLog,
    CheckClientUpdates,
    Skill(crate::config::agent_skills::Operation),
    Integration(crate::config::agent_integrations::Operation),
    CheckNotifications,
    TestNotifications,
    Shortcut(shortcuts::ShortcutControl),
    Layout(layouts::LayoutControl),
    CustomAction(custom_actions::ActionControl),
}

impl Settings {
    pub(super) fn accessibility_event(
        &mut self,
        event: Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            Event::Activate | Event::Deactivate => {
                self.accessibility
                    .set_active(matches!(event, Event::Activate));
                self.accessibility_focus = ROOT;
                cx.notify();
            }
            Event::Action(request) => {
                if !self.accessibility.active()
                    || !matches!(
                        request.action,
                        Action::Click
                            | Action::Focus
                            | Action::Increment
                            | Action::Decrement
                            | Action::SetValue
                    )
                {
                    return;
                }
                let prefs = cx.global::<Preferences>();
                let Some((id, _, Some(target))) = self
                    .accessible_controls(prefs, window, cx)
                    .into_iter()
                    .find(|(id, _, _)| *id == request.target_node)
                else {
                    return;
                };
                self.accessibility_focus = id;
                if let Target::Number(number) = target {
                    let value = match (request.action, &request.data) {
                        (Action::Increment, _) => Some(number.stepped(true)),
                        (Action::Decrement, _) => Some(number.stepped(false)),
                        (Action::SetValue, Some(ActionData::NumericValue(value)))
                            if value.is_finite() =>
                        {
                            Some(*value)
                        }
                        _ => None,
                    };
                    if let Some(value) = value {
                        self.set_number(number, value, cx);
                        return;
                    }
                }
                if matches!(target, Target::Input)
                    && let Some(dialog) = &self.dialog
                    && let Draft::Text { input, .. } = &dialog.draft
                {
                    input.read(cx).focus_handle().focus(window);
                }
                if matches!(target, Target::SearchInput)
                    && let Some(search) = &self.search
                {
                    search.input.read(cx).focus_handle().focus(window);
                }
                if matches!(target, Target::Shortcut(shortcuts::ShortcutControl::Search))
                    && request.action == Action::Focus
                {
                    self.use_shortcut_control(shortcuts::ShortcutControl::Search, window, cx);
                }
                if let Target::Layout(layouts::LayoutControl::Input(field)) = &target
                    && request.action == Action::Focus
                {
                    self.use_layout_control(layouts::LayoutControl::Input(*field), window, cx);
                }
                if let Target::CustomAction(custom_actions::ActionControl::Input(field)) = &target
                    && request.action == Action::Focus
                {
                    self.custom_action_control(
                        custom_actions::ActionControl::Input(*field),
                        window,
                        cx,
                    );
                }
                if request.action == Action::Click {
                    match target {
                        Target::Page(Page::Layouts) if self.layout_editor_open() => {
                            self.dismiss_layout_dialog(window, cx)
                        }
                        Target::Page(page) => self.show(page, cx),
                        Target::Back => self.go_back(window, cx),
                        Target::ServerVersion(control) => {
                            self.server_release_control(control, window, cx)
                        }
                        Target::Toggle(spec, value) => {
                            self.change(Change::Option(spec.id, value.into()), cx)
                        }
                        Target::ToggleFlag(change, value) => self.change(change(value), cx),
                        Target::ToolbarLayout(layout) => {
                            self.change(Change::ToolbarLayout(layout), cx)
                        }
                        Target::Edit(edit) => self.open_preference(edit, window, cx),
                        Target::PluginValue(setting, value) => {
                            self.set_plugin_value(setting, value, cx)
                        }
                        Target::PluginStep(setting, increase) => {
                            self.step_plugin_value(setting, increase, cx)
                        }
                        Target::InstallPlugin => Self::choose_plugin_folder(cx),
                        Target::ReloadPlugins => cx.global::<Plugins>().reload(),
                        Target::EnablePlugin(id, enabled) => {
                            self.set_visual_plugin_enabled(id, enabled, cx)
                        }
                        Target::InspectPlugin(selection) => self.inspect_plugin(selection, cx),
                        Target::CopyPluginLog => self.copy_plugin_log(cx),
                        Target::CheckClientUpdates => {
                            crate::workspace::workspace_ui::updates::check_now(cx)
                        }
                        Target::Skill(operation) => self.run_skill_operation(operation, cx),
                        Target::Integration(operation) => self.run_integration(operation, cx),
                        Target::CheckNotifications => crate::platform::notifications::check(cx),
                        Target::TestNotifications => crate::platform::notifications::test(cx),
                        Target::Choice(index) => self.choose_preference(index, window, cx),
                        Target::Input => {}
                        Target::Reset => {
                            self.reset_preference(window, cx);
                            if self
                                .dialog
                                .as_ref()
                                .is_some_and(|dialog| dialog.edit.dropdown())
                            {
                                self.accept_preference(window, cx);
                            }
                        }
                        Target::Accept => self.accept_preference(window, cx),
                        Target::Dismiss => self.dismiss_preference(window, cx),
                        Target::Search => {
                            if self.search.is_some() {
                                self.close_settings_search(window, cx);
                            } else {
                                self.focus_settings_search(window, cx);
                            }
                        }
                        Target::SearchInput => {}
                        Target::ClearSearch => self.clear_settings_search(window, cx),
                        Target::Layout(control) => self.use_layout_control(control, window, cx),
                        Target::Shortcut(control) => self.use_shortcut_control(control, window, cx),
                        Target::CustomAction(control) => {
                            self.custom_action_control(control, window, cx)
                        }
                        Target::SearchResult(result) => self.open_search_match(result, window, cx),
                        Target::Number(number)
                            if number.spec.field.is_none()
                                && !controls::uses_slider(number.spec) =>
                        {
                            self.open_preference(Edit::Option(number.spec), window, cx)
                        }
                        Target::Number(..) => {}
                    }
                }
                cx.notify();
            }
        }
    }

    pub(super) fn publish_accessibility(
        &mut self,
        window: &Window,
        prefs: &Preferences,
        cx: &Context<Self>,
    ) {
        if !self.accessibility.active() {
            return;
        }
        let mut root = Node::new(Role::Window);
        root.set_label("Rexorz Settings");
        if self.custom_delete.is_some()
            || self.layouts.dialog.is_some() && !self.layout_editor_open()
            || self.shortcuts.record.is_some()
            || self
                .dialog
                .as_ref()
                .is_some_and(|dialog| !dialog.edit.dropdown())
        {
            root.set_modal();
        }
        let mut nodes: Vec<_> = self
            .accessible_controls(prefs, window, cx)
            .into_iter()
            .map(|(id, mut node, target)| {
                if let Some(target) = target {
                    if !matches!(target, Target::Number(number) if number.spec.field.is_some()) {
                        node.add_action(Action::Click);
                    }
                    node.add_action(Action::Focus);
                }
                (id, node)
            })
            .collect();
        root.set_children(nodes.iter().map(|(id, _)| *id).collect::<Vec<_>>());
        let focus = nodes
            .iter()
            .find(|(id, _)| *id == self.accessibility_focus)
            .map_or(ROOT, |(id, _)| *id);
        nodes.push((ROOT, root));
        self.accessibility.publish(nodes, focus, window);
    }

    fn accessible_controls(
        &self,
        prefs: &Preferences,
        window: &Window,
        cx: &App,
    ) -> Vec<(NodeId, Node, Option<Target>)> {
        let colors = Colors::appearance(window, cx);
        if let Some(dialog) = &self.custom_delete {
            use custom_actions::ActionControl::{CancelDelete, ConfirmDelete};
            let mut heading = Node::new(Role::Heading);
            heading.set_label(format!("Delete Custom Action: {}", dialog.title));
            return vec![
                (node_id("custom-delete-heading", "", 0), heading, None),
                plugin_button("Cancel", Target::CustomAction(CancelDelete)),
                plugin_button("Delete", Target::CustomAction(ConfirmDelete)),
            ];
        }
        if self.layouts.dialog.is_some() && !self.layout_editor_open() {
            return self.layout_accessibility(cx);
        }
        if let Some(record) = &self.shortcuts.record {
            let mut heading = Node::new(Role::Heading);
            heading.set_label(record.title());
            let mut nodes = vec![(node_id("shortcut-record-heading", "", 0), heading, None)];
            for (index, message) in record
                .warning(self.server.target.source, prefs, cx)
                .into_iter()
                .chain(record.error.clone())
                .enumerate()
            {
                let mut alert = Node::new(Role::Alert);
                alert.set_label(message);
                nodes.push((node_id("shortcut-record-alert", "", index), alert, None));
            }
            let remove = record.can_remove_key().then_some((
                "Remove Last Key".into(),
                shortcuts::ShortcutControl::RemoveLast,
            ));
            nodes.extend(shortcut_buttons(
                [
                    ("Save".into(), shortcuts::ShortcutControl::Save),
                    ("Cancel".into(), shortcuts::ShortcutControl::Cancel),
                ]
                .into_iter()
                .chain(remove),
            ));
            return nodes;
        }
        if let Some(dialog) = &self.dialog {
            return Self::accessible_preference(dialog, cx);
        }
        let mut nodes = Vec::new();
        if self.layout_editor_open() || self.page.parent().is_some() && !self.history.is_empty() {
            let mut back = Node::new(Role::Button);
            back.set_label("Back");
            nodes.push((node_id("settings-back", "", 0), back, Some(Target::Back)));
        }
        let mut search_button = Node::new(Role::Button);
        search_button.set_label("Search Settings");
        nodes.push((
            node_id("settings-search", "", 0),
            search_button,
            Some(Target::Search),
        ));
        if let Some(search) = &self.search {
            let mut input = Node::new(Role::TextInput);
            input.set_label("Search Settings");
            input.set_value(search.query.clone());
            nodes.push((
                node_id("settings-search-input", "", 0),
                input,
                Some(Target::SearchInput),
            ));
            if !search.query.is_empty() {
                let mut clear = Node::new(Role::Button);
                clear.set_label("Clear Settings Search");
                nodes.push((
                    node_id("clear-settings-search", "", 0),
                    clear,
                    Some(Target::ClearSearch),
                ));
            }
            nodes.extend(
                self.settings_search_results(prefs, cx)
                    .into_iter()
                    .enumerate()
                    .map(|(index, result)| {
                        let mut node = Node::new(Role::Button);
                        node.set_label(result.title.as_ref());
                        if result.row.is_some() {
                            node.set_description(result.page.title());
                        }
                        (
                            node_id("settings-search-match", &result.title, index),
                            node,
                            Some(Target::SearchResult(result)),
                        )
                    }),
            );
        }
        for (page, _, _) in navigation::pages().into_iter().filter(|_| {
            self.search
                .as_ref()
                .is_none_or(|search| !search.filtering())
        }) {
            let mut node = Node::new(Role::Button);
            node.set_label(page.title());
            let group = page.navigation_group();
            if group == self.page.navigation_group() {
                node.set_description("Current settings category");
            }
            nodes.push((
                node_id("settings-category", group, 0),
                node,
                Some(Target::Page(page)),
            ));
        }
        let mut heading = Node::new(Role::Heading);
        heading.set_label(
            self.layout_editor_heading()
                .unwrap_or_else(|| self.page.title()),
        );
        nodes.push((node_id("settings-heading", "", 0), heading, None));
        match self.page {
            Page::Appearance => {
                nodes.push(Self::accessible_editor(
                    prefs,
                    Edit::Theme(theme::current(window, cx).dark),
                    "Theme",
                    cx,
                ));
                for (title, section) in interface::appearance_sections(prefs) {
                    let mut heading = Node::new(Role::Heading);
                    heading.set_label(title);
                    nodes.push((node_id("settings-section", title, 0), heading, None));
                    nodes.extend(
                        section.map(|spec| Self::accessible_option(prefs, spec, colors, cx)),
                    );
                }
            }
            Page::Interface => {
                for (title, section) in interface::interface_sections(prefs) {
                    let mut heading = Node::new(Role::Heading);
                    heading.set_label(title);
                    nodes.push((node_id("settings-section", title, 0), heading, None));
                    for row in section {
                        match row {
                            Row::Option(id) => nodes.extend(
                                options::find_generic(id)
                                    .map(|spec| Self::accessible_option(prefs, spec, colors, cx)),
                            ),
                            Row::Edit(edit) => {
                                nodes.push(Self::accessible_editor(
                                    prefs,
                                    edit.clone(),
                                    edit.title(),
                                    cx,
                                ));
                            }
                            Row::Toggle(label, value, change) => {
                                let enabled = value(prefs);
                                nodes.push(Self::accessible_toggle(
                                    label,
                                    label,
                                    enabled,
                                    Target::ToggleFlag(change, !enabled),
                                ));
                            }
                            Row::ToolbarLayout => {
                                nodes.extend(TOOLBAR_LAYOUTS.map(|(label, layout)| {
                                    let mut node = Node::new(Role::RadioButton);
                                    node.set_label(label);
                                    node.set_toggled(if prefs.window.toolbar_layout == layout {
                                        Toggled::True
                                    } else {
                                        Toggled::False
                                    });
                                    (
                                        node_id("settings-toolbar-layout", label, 0),
                                        node,
                                        Some(Target::ToolbarLayout(layout)),
                                    )
                                }));
                            }
                        }
                    }
                }
            }
            Page::ServerVersions => {
                if self.can_choose_server_release_channel() {
                    let edit = Edit::ServerReleaseChannel;
                    nodes.push(Self::accessible_editor(
                        prefs,
                        edit.clone(),
                        edit.title(),
                        cx,
                    ));
                }
                for (label, control) in
                    self.server_version_controls(prefs.client.server_release_channel)
                {
                    let mut button = Node::new(Role::Button);
                    button.set_label(&label);
                    button.add_action(Action::Click);
                    nodes.push((
                        node_id("settings", &label, 0),
                        button,
                        Some(Target::ServerVersion(control)),
                    ));
                }
            }
            Page::Section("server") => {
                if self.server.target.personal {
                    let mut button = Node::new(Role::Button);
                    button.set_label("Manage Server Versions");
                    button.add_action(Action::Click);
                    nodes.push((
                        node_id("settings", "server-versions", 0),
                        button,
                        Some(Target::Page(Page::ServerVersions)),
                    ));
                }
                for (title, rows) in self.restore_sections(cx) {
                    let mut heading = Node::new(Role::Heading);
                    heading.set_label(title);
                    nodes.push((node_id("server-resume-section", title, 0), heading, None));
                    for (index, row) in rows.into_iter().enumerate() {
                        let mut node = Node::new(Role::Label);
                        node.set_value(format!("{} · {}", row.label, row.value));
                        if let Some(detail) = row.detail {
                            node.set_description(detail);
                        }
                        nodes.push((node_id("server-resume-row", title, index), node, None));
                    }
                }
            }
            Page::Section("integrations") => nodes.extend(self.integration_accessibility()),
            Page::Section(_) | Page::Terminal => {
                if self.page == Page::Terminal {
                    for (_, rows) in terminal::sections(prefs) {
                        for (row, _) in rows {
                            let label = row.title();
                            nodes.push(match row {
                                terminal::Row::Editor(edit) => {
                                    Self::accessible_editor(prefs, edit.clone(), edit.title(), cx)
                                }
                                terminal::Row::ForceCursor => {
                                    let enabled = prefs.terminal.force_cursor_shape;
                                    Self::accessible_toggle(
                                        label,
                                        label,
                                        enabled,
                                        Target::ToggleFlag(Change::ForceCursorShape, !enabled),
                                    )
                                }
                                terminal::Row::Stepper(field, ..) => {
                                    let Some(number) = Number::read(field.spec(), prefs) else {
                                        continue;
                                    };
                                    Self::accessible_number(number, label)
                                }
                            });
                        }
                    }
                }
                let group = self.page.navigation_group();
                nodes.extend(
                    options::generic()
                        .filter(|spec| spec.group() == group && prefs.shows_option(spec))
                        .map(|spec| Self::accessible_option(prefs, spec, colors, cx)),
                );
                if group == "general" {
                    let (enabled, available, status) = self.skills.summary();
                    let operation = if enabled {
                        crate::config::agent_skills::Operation::Remove
                    } else {
                        crate::config::agent_skills::Operation::Setup
                    };
                    let (id, mut toggle, target) = Self::accessible_toggle(
                        "rexorz-skill",
                        "Enable Rexorz Skill",
                        enabled,
                        Target::Skill(operation),
                    );
                    if !available {
                        toggle.set_disabled();
                    }
                    nodes.push((id, toggle, available.then_some(target).flatten()));
                    let mut node = Node::new(Role::Label);
                    node.set_label("Skill Status");
                    node.set_value(status);
                    nodes.push((node_id("settings", "skill-status", 0), node, None));
                    if let Some(message) = self
                        .skills
                        .report
                        .as_ref()
                        .and_then(|report| report["message"].as_str())
                    {
                        let mut node = Node::new(Role::Label);
                        node.set_value(message);
                        nodes.push((node_id("settings", "skill-message", 0), node, None));
                    }
                    let status = crate::workspace::workspace_ui::updates::check_status(cx);
                    let mut version = Node::new(Role::Label);
                    version.set_label("Current Version");
                    version.set_value(rex_client::BUILD_VERSION);
                    nodes.push((node_id("settings", "client-version", 0), version, None));
                    let mut state = Node::new(Role::Label);
                    state.set_label(status.text.clone());
                    if let Some(error) = &status.error {
                        state.set_description(error.clone());
                    }
                    nodes.push((node_id("settings", "client-update-status", 0), state, None));
                    if !status.busy {
                        nodes.push(plugin_button(
                            status.button_label(),
                            Target::CheckClientUpdates,
                        ));
                    }
                }
                if group == "notifications" {
                    let health = cx.global::<crate::platform::notifications::Health>();
                    let service = notification_settings::service_state(health);
                    let test = notification_settings::test_state(health);
                    for (label, description, target) in [
                        (
                            "Notification Service",
                            Some(service),
                            (!health.checking).then_some(Target::CheckNotifications),
                        ),
                        (
                            "Send Test Notification",
                            test,
                            (!health.testing).then_some(Target::TestNotifications),
                        ),
                    ] {
                        let mut node = Node::new(if target.is_some() {
                            Role::Button
                        } else {
                            Role::Label
                        });
                        node.set_label(label);
                        if let Some(description) = description {
                            node.set_description(description);
                        }
                        nodes.push((node_id("settings-notifications", label, 0), node, target));
                    }
                }
            }
            Page::Shortcuts => {
                let edit = Edit::KeybindPreset;
                nodes.push(Self::accessible_editor(
                    prefs,
                    edit.clone(),
                    edit.title(),
                    cx,
                ));
                let mut input = Node::new(Role::TextInput);
                input.set_label("Search shortcuts");
                input.set_value(self.shortcuts.query.clone());
                nodes.push((
                    node_id("shortcut-search", "", 0),
                    input,
                    Some(Target::Shortcut(shortcuts::ShortcutControl::Search)),
                ));
                let reset = shortcuts::has_overrides(cx)
                    .then(|| ("Reset All".into(), shortcuts::ShortcutControl::ResetAll));
                nodes.extend(shortcut_buttons(
                    shortcuts::Filter::VALUES
                        .into_iter()
                        .map(|(filter, label)| {
                            (label.into(), shortcuts::ShortcutControl::Filter(filter))
                        })
                        .chain([
                            (
                                "Copy Shortcuts as Lua".into(),
                                shortcuts::ShortcutControl::CopyAsLua,
                            ),
                            (
                                "Copy Config Path".into(),
                                shortcuts::ShortcutControl::CopyConfigPath,
                            ),
                        ])
                        .chain(reset)
                        .chain(
                            self.shortcut_rows(prefs, cx)
                                .iter()
                                .flat_map(shortcuts::ShortcutAction::accessible_actions),
                        ),
                ));
                if let Some(error) = &self.error {
                    let mut alert = Node::new(Role::Alert);
                    alert.set_label(error.clone());
                    nodes.push((node_id("shortcut-error", "", 0), alert, None));
                }
            }
            Page::Layouts => nodes.extend(self.layout_accessibility(cx)),
            Page::CustomActions => {
                use custom_actions::ActionControl::*;
                nodes.push(plugin_button(
                    "New Lua Workflow",
                    Target::CustomAction(NewWorkflow),
                ));
                nodes.push(plugin_button("New Command", Target::CustomAction(New)));
                for spec in &cx
                    .global::<crate::config::custom_actions::Catalog>()
                    .actions
                {
                    let id = &spec.id;
                    let mut controls = vec![
                        ("Run", Run(id.clone())),
                        ("Edit", Edit(id.clone())),
                        ("Duplicate", Duplicate(id.clone())),
                        ("Delete", Delete(id.clone())),
                        ("Record shortcut for", Shortcut(id.clone())),
                    ];
                    if spec.lua.is_some() {
                        controls.push(("Copy CLI command for", CopyWorkflowCommand(id.clone())));
                    }
                    for (label, control) in controls {
                        let mut node = Node::new(Role::Button);
                        node.set_label(format!("{label} {}", spec.title));
                        node.add_action(Action::Click);
                        nodes.push((
                            node_id(id, label, 0),
                            node,
                            Some(Target::CustomAction(control)),
                        ));
                    }
                }
            }
            Page::CustomActionEditor => {
                use custom_actions::ActionControl::*;
                if let Some(error) = &self.error {
                    let mut node = Node::new(Role::Alert);
                    node.set_label(error.clone());
                    nodes.push((node_id("custom-action-error", "", 0), node, None));
                }
                if let Some(editor) = &self.custom_editor {
                    for (field, value) in editor.visible_fields(cx) {
                        let mut node = Node::new(if field.multiline() {
                            Role::MultilineTextInput
                        } else {
                            Role::TextInput
                        });
                        let label = field.title();
                        node.set_label(label);
                        node.set_value(value);
                        nodes.push((
                            node_id("settings-custom-field", label, 0),
                            node,
                            Some(Target::CustomAction(Input(field))),
                        ));
                    }
                    for group in editor.visible_choices() {
                        let label = group.label();
                        if let Some((enabled, action)) = editor.switch(group) {
                            nodes.push(Self::accessible_toggle(
                                label,
                                label,
                                enabled,
                                Target::CustomAction(action),
                            ));
                        } else {
                            nodes.push(Self::accessible_editor(
                                prefs,
                                editor.choice_edit(group),
                                label,
                                cx,
                            ));
                        }
                    }
                    nodes.push(if editor.is_workflow() {
                        plugin_button("Lua API Reference", Target::CustomAction(LuaReference))
                    } else {
                        plugin_button("Edit as JSON or fields", Target::CustomAction(Json))
                    });
                }
                nodes.extend(
                    [("Test Run", Test), ("Save Action", Save)].into_iter().map(
                        |(label, control)| plugin_button(label, Target::CustomAction(control)),
                    ),
                );
            }
            Page::Plugins => {
                nodes.push(Self::accessible_editor(
                    prefs,
                    Edit::BarsPreset,
                    Edit::BarsPreset.title(),
                    cx,
                ));
                let snapshot = cx.global::<Plugins>().snapshot();
                nodes.extend([
                    plugin_button("Install Plugin…", Target::InstallPlugin),
                    plugin_button("Plugin Inspector", Target::Page(Page::PluginInspector)),
                    plugin_button("Reload All", Target::ReloadPlugins),
                ]);
                for plugin in &snapshot.plugins {
                    nodes.push(Self::accessible_toggle(
                        &format!("visual-plugin-{}", plugin.manifest.id),
                        &plugin.manifest.name,
                        plugin.manifest.enabled,
                        Target::EnablePlugin(plugin.manifest.id.clone(), !plugin.manifest.enabled),
                    ));
                    for setting in PluginEdit::entries(plugin) {
                        nodes.extend(Self::accessible_plugin_setting(prefs, setting, cx));
                    }
                }
            }
            Page::PluginInspector => nodes.extend(self.inspector_accessibility(cx)),
            _ => {}
        }
        nodes
    }

    fn integration_accessibility(&self) -> Vec<(NodeId, Node, Option<Target>)> {
        let mut nodes = Vec::new();
        if self.skills.integrating {
            let mut working = Node::new(Role::Label);
            working.set_value("Working…");
            nodes.push((node_id("integrations", "working", 0), working, None));
            return nodes;
        }
        let mut refresh = Node::new(Role::Button);
        refresh.set_label("Refresh Integrations");
        nodes.push((
            node_id("integrations", "refresh", 0),
            refresh,
            Some(Target::Integration(
                crate::config::agent_integrations::Operation::Status,
            )),
        ));
        if let Some(error) = &self.skills.integration_error {
            let mut alert = Node::new(Role::Alert);
            alert.set_label(error.clone());
            nodes.push((node_id("integrations", "error", 0), alert, None));
        }
        for group in &self.skills.groups {
            if let Some(notice) = group.shared_notice() {
                let mut note = Node::new(Role::Label);
                note.set_value(notice);
                nodes.push((node_id("shared-skill", &group.agents[0].id, 0), note, None));
            }
            for agent in &group.agents {
                let mut status = Node::new(Role::Label);
                status.set_value(skills::integration_label(agent));
                nodes.push((node_id("agent-status", &agent.id, 0), status, None));
                for (label, operation) in
                    skills::integration_controls(agent, group.agents.len() > 1)
                {
                    let mut button = Node::new(Role::Button);
                    let label = format!("{label} {}", agent.name());
                    button.set_label(&label);
                    nodes.push((
                        node_id("agent-action", &label, 0),
                        button,
                        Some(Target::Integration(operation)),
                    ));
                }
            }
            if let Some((enabled, operation)) = group.naming_control() {
                let label = format!("Automatic Session Naming for {}", group.names());
                nodes.push(Self::accessible_toggle(
                    &label,
                    &label,
                    enabled,
                    Target::Integration(operation),
                ));
            }
        }
        nodes
    }

    fn inspector_accessibility(&self, cx: &App) -> Vec<(NodeId, Node, Option<Target>)> {
        let snapshot = cx.global::<Plugins>().snapshot();
        let entries = inspector::inspector_entries(&snapshot);
        let mut nodes = vec![plugin_button("Reload All", Target::ReloadPlugins)];
        if let Some(error) = &snapshot.bars_error {
            let mut alert = Node::new(Role::Alert);
            alert.set_label("Bars configuration");
            alert.set_description(error.as_str());
            nodes.push((node_id("plugin-inspector-bars", "", 0), alert, None));
        }
        let Some(selected) = self.selected_plugin(&entries) else {
            let mut empty = Node::new(Role::Heading);
            empty.set_label("No visual plugins installed");
            nodes.push((node_id("plugin-inspector-empty", "", 0), empty, None));
            nodes.push(plugin_button("Install Plugin…", Target::InstallPlugin));
            return nodes;
        };
        let selected_key = selected.key();
        nodes.extend(entries.into_iter().map(|entry| {
            let key = entry.key();
            let mut row = Node::new(Role::RadioButton);
            row.set_label(entry.name());
            row.set_description(entry.status().0);
            row.set_toggled(if key == selected_key {
                Toggled::True
            } else {
                Toggled::False
            });
            (
                node_id("plugin-inspector-entry", &key, 0),
                row,
                Some(Target::InspectPlugin(entry.selection())),
            )
        }));
        for (label, message) in selected.diagnostics() {
            let mut node = Node::new(Role::Label);
            node.set_label(label);
            node.set_description(message);
            nodes.push((node_id("plugin-inspector-diagnostic", label, 0), node, None));
        }
        if let inspector::Entry::Plugin(plugin) = selected {
            let mut runtime = Node::new(Role::Label);
            runtime.set_label(format!("Restarts {}", plugin.restarts));
            runtime.set_description(format!(
                "{} {}",
                plugin.manifest.id, plugin.manifest.version
            ));
            nodes.push((node_id("plugin-inspector-runtime", "", 0), runtime, None));
            for (surface, panes) in inspector::active_surfaces(plugin) {
                let mut node = Node::new(Role::Label);
                node.set_label(surface);
                if panes != 0 {
                    node.set_description(format!("{panes} panes"));
                }
                nodes.push((node_id("plugin-inspector-surface", surface, 0), node, None));
            }
            if !plugin.stderr_tail.is_empty() {
                nodes.push(plugin_button("Copy Log", Target::CopyPluginLog));
            }
        }
        nodes
    }

    fn layout_accessibility(&self, cx: &App) -> Vec<(NodeId, Node, Option<Target>)> {
        self.accessible_layout_controls(cx)
            .into_iter()
            .enumerate()
            .map(|(index, (label, control))| {
                let mut node = if let layouts::LayoutControl::Input(field) = control {
                    let mut node = Node::new(if field == layouts::Field::Json {
                        Role::MultilineTextInput
                    } else {
                        Role::TextInput
                    });
                    if let Some(input) = self.layout_input(field) {
                        node.set_value(input.read(cx).value().to_owned());
                    }
                    node
                } else {
                    Node::new(Role::Button)
                };
                node.set_label(label.as_str());
                (
                    node_id("settings-layout", &label, index),
                    node,
                    Some(Target::Layout(control)),
                )
            })
            .collect()
    }

    fn accessible_plugin_setting(
        prefs: &Preferences,
        setting: PluginEdit,
        cx: &App,
    ) -> Vec<(NodeId, Node, Option<Target>)> {
        let id = setting.row_id();
        match &setting.spec.kind {
            SettingKind::Bool { default } => {
                let enabled = setting.value().as_bool().unwrap_or(*default);
                let mut node = Node::new(Role::Switch);
                node.set_label(setting.spec.title.as_str());
                node.set_toggled(if enabled {
                    Toggled::True
                } else {
                    Toggled::False
                });
                vec![(
                    node_id("settings-plugin-toggle", id.as_ref(), 0),
                    node,
                    Some(Target::PluginValue(setting, (!enabled).to_string())),
                )]
            }
            SettingKind::Integer { default, min, max } => {
                let value = setting.value().as_i64().unwrap_or(*default);
                [
                    ("Decrease", false, value > *min),
                    ("Increase", true, value < *max),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (action, increase, enabled))| {
                    let mut node = Node::new(Role::Button);
                    node.set_label(format!("{action} {}", setting.spec.title));
                    node.set_description(format!("Current value {value}"));
                    if !enabled {
                        node.set_disabled();
                    }
                    (
                        node_id("settings-plugin-step", id.as_ref(), i),
                        node,
                        enabled.then(|| Target::PluginStep(setting.clone(), increase)),
                    )
                })
                .collect()
            }
            SettingKind::Choice { .. } | SettingKind::String { .. } => {
                vec![Self::accessible_editor(
                    prefs,
                    Edit::Plugin(setting),
                    id.as_ref(),
                    cx,
                )]
            }
        }
    }

    fn accessible_option(
        prefs: &Preferences,
        spec: &'static Spec,
        colors: Colors,
        cx: &App,
    ) -> (NodeId, Node, Option<Target>) {
        let (id, mut node, target) = match spec.kind {
            options::Kind::Bool(_) => {
                let enabled = prefs.flag(spec.id);
                Self::accessible_toggle(
                    spec.id,
                    spec.title,
                    enabled,
                    Target::Toggle(spec, !enabled),
                )
            }
            options::Kind::Integer(..) if let Some(number) = Number::read(spec, prefs) => {
                Self::accessible_number(number, spec.title)
            }
            _ => Self::accessible_editor(prefs, Edit::Option(spec), spec.id, cx),
        };
        if !controls::material_enabled(spec.id, prefs.text(options::appearance::STYLE))
            || (spec.id == options::appearance::TINT && !colors.tint_enabled)
            || (spec.id == options::appearance::BLUR && !colors.blur_supported)
            || (matches!(
                spec.id,
                options::appearance::BRIGHTNESS | options::appearance::SATURATION
            ) && !colors.backdrop_color_supported)
        {
            node.set_disabled();
            (id, node, None)
        } else {
            (id, node, target)
        }
    }

    fn accessible_number(number: Number, label: &str) -> (NodeId, Node, Option<Target>) {
        let role = if controls::uses_slider(number.spec) {
            Role::Slider
        } else {
            Role::SpinButton
        };
        let mut node = Node::new(role);
        node.set_label(label);
        node.set_numeric_value(number.current);
        node.set_min_numeric_value(number.min);
        node.set_max_numeric_value(number.max);
        node.set_numeric_value_step(number.step);
        node.add_action(Action::Increment);
        node.add_action(Action::Decrement);
        node.add_action(Action::SetValue);
        (
            node_id("settings-option", number.spec.id, 0),
            node,
            Some(Target::Number(number)),
        )
    }

    fn accessible_toggle(
        id: &str,
        label: &str,
        enabled: bool,
        target: Target,
    ) -> (NodeId, Node, Option<Target>) {
        let mut node = Node::new(Role::CheckBox);
        node.set_label(label);
        node.set_toggled(if enabled {
            Toggled::True
        } else {
            Toggled::False
        });
        (node_id("settings-option", id, 0), node, Some(target))
    }

    fn accessible_editor(
        prefs: &Preferences,
        edit: Edit,
        id: &str,
        cx: &App,
    ) -> (NodeId, Node, Option<Target>) {
        let mut node = Node::new(Role::Button);
        node.set_label(edit.title());
        node.set_description(edit.summary(prefs, cx));
        (
            node_id("settings-option", id, 0),
            node,
            Some(Target::Edit(edit)),
        )
    }

    fn accessible_preference(
        dialog: &PreferenceDialog,
        cx: &App,
    ) -> Vec<(NodeId, Node, Option<Target>)> {
        let title = dialog.edit.title();
        let mut heading = Node::new(Role::Heading);
        heading.set_label(title);
        let mut nodes = vec![(node_id("settings-dialog", title, 0), heading, None)];
        match &dialog.draft {
            Draft::Choices {
                items, selected, ..
            } => {
                for (index, item) in items.iter().enumerate() {
                    let mut node = Node::new(Role::RadioButton);
                    node.set_label(item.label.clone());
                    if let Some(description) = item.description() {
                        node.set_description(description);
                    }
                    node.set_toggled(if *selected == Some(index) {
                        Toggled::True
                    } else {
                        Toggled::False
                    });
                    nodes.push((
                        node_id("settings-choice", title, index),
                        node,
                        Some(Target::Choice(index)),
                    ));
                }
            }
            Draft::Text { input, hint, .. } => {
                let mut node = Node::new(Role::TextInput);
                node.set_label(title);
                node.set_description(hint.clone());
                node.set_value(input.read(cx).value());
                nodes.push((
                    node_id("settings-input", title, 0),
                    node,
                    Some(Target::Input),
                ));
            }
        }
        let actions = [
            (
                "Restore Default",
                dialog.can_reset().then_some(Target::Reset),
            ),
            ("Dismiss", Some(Target::Dismiss)),
            ("OK", (!dialog.edit.dropdown()).then_some(Target::Accept)),
        ];
        for (label, target) in actions {
            if let Some(target) = target {
                let mut node = Node::new(Role::Button);
                node.set_label(label);
                nodes.push((
                    node_id("settings-dialog-button", label, 0),
                    node,
                    Some(target),
                ));
            }
        }
        nodes
    }
}

fn plugin_button(label: &'static str, target: Target) -> (NodeId, Node, Option<Target>) {
    let mut node = Node::new(Role::Button);
    node.set_label(label);
    (
        node_id("settings-plugin-button", label, 0),
        node,
        Some(target),
    )
}

fn shortcut_buttons(
    items: impl IntoIterator<Item = (String, shortcuts::ShortcutControl)>,
) -> impl Iterator<Item = (NodeId, Node, Option<Target>)> {
    items
        .into_iter()
        .enumerate()
        .map(|(index, (label, control))| {
            let mut node = Node::new(Role::Button);
            node.set_label(label.as_str());
            (
                node_id("settings-shortcut", &label, index),
                node,
                Some(Target::Shortcut(control)),
            )
        })
}
