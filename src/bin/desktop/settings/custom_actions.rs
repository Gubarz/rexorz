use super::*;
use crate::custom_actions::{
    ACTION, CENTERED, Capture, Catalog, Cwd, Failure, PasteMode, Placement, Shell, Side, Spec,
    Target,
};
use anyhow::Context as _;
use gpui::Entity;
use rex_client::workspace::SplitDirection;
use serde_json::json;
use std::{collections::HashMap, rc::Rc};

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(super) enum Field {
    Id,
    Title,
    Label,
    Command,
    Shell,
    Path,
    Template,
    Target,
    Bounds,
    Ratio,
    Json,
    Lua,
}

impl Field {
    pub(super) fn multiline(self) -> bool {
        matches!(self, Self::Json | Self::Template | Self::Lua)
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Id => "Action ID",
            Self::Title => "Title",
            Self::Label => "Pane Label",
            Self::Command => "Command Arguments",
            Self::Shell => "Shell",
            Self::Path => "Working Directory Path",
            Self::Template => "Output Template",
            Self::Target => "Target Pane Label",
            Self::Bounds => "Floating Bounds",
            Self::Ratio => "Split Ratio",
            Self::Json => "Action JSON",
            Self::Lua => "Lua Script",
        }
    }
}

pub(super) struct Editor {
    source: Option<String>,
    fields: HashMap<Field, Entity<OptionField>>,
    spec: Spec,
    json: bool,
}

impl Editor {
    pub(super) fn is_workflow(&self) -> bool {
        self.spec.lua.is_some()
    }

    fn text(&self, field: Field, cx: &App) -> String {
        self.fields[&field].read(cx).value().to_owned()
    }

    pub(super) fn visible_fields(&self, cx: &App) -> Vec<(Field, String)> {
        let fields = if self.is_workflow() {
            vec![Field::Title, Field::Id, Field::Lua]
        } else if self.json {
            vec![Field::Json]
        } else {
            let mut fields = vec![
                Field::Title,
                Field::Id,
                Field::Label,
                Field::Command,
                Field::Shell,
            ];
            match self.spec.placement {
                Placement::Floating { .. } => fields.push(Field::Bounds),
                Placement::Split { .. } => fields.push(Field::Ratio),
                Placement::Tab => (),
            }
            if matches!(self.spec.cwd, Cwd::Path(_)) {
                fields.push(Field::Path);
            }
            if matches!(self.spec.target, Target::PaneLabel(_)) {
                fields.push(Field::Target);
            }
            fields.push(Field::Template);
            fields
        };
        fields
            .into_iter()
            .map(|field| (field, self.text(field, cx)))
            .collect()
    }

    pub(super) fn visible_choices(&self) -> Vec<ChoiceGroup> {
        use ChoiceGroup::*;
        if self.json || self.is_workflow() {
            return Vec::new();
        }
        let mut groups = vec![Placement, Directory, Capture, Target, Paste, Failure, Trim];
        if matches!(
            self.spec.placement,
            crate::custom_actions::Placement::Split { .. }
        ) {
            groups.insert(1, SplitSide);
        }
        if self.spec.paste_mode == PasteMode::Bracketed {
            groups.push(Submit);
        }
        groups
    }

    pub(super) fn choice_edit(&self, group: ChoiceGroup) -> Edit {
        Edit::CustomAction(group, group.choices(&self.spec))
    }

    pub(super) fn switch(&self, group: ChoiceGroup) -> Option<(bool, ActionControl)> {
        let (enabled, apply): (bool, fn(&mut Spec)) = match group {
            ChoiceGroup::Trim => (self.spec.trim_trailing_newline, |spec| {
                spec.trim_trailing_newline = !spec.trim_trailing_newline;
            }),
            ChoiceGroup::Submit => (self.spec.submit, |spec| {
                spec.submit = !spec.submit;
            }),
            _ => return None,
        };
        Some((enabled, ActionControl::Choice(apply)))
    }

    fn read(&self, cx: &App) -> Result<Spec> {
        if self.json {
            return serde_json::from_str(&self.text(Field::Json, cx)).context("Read action JSON");
        }
        let mut spec = self.spec.clone();
        let optional = |field| {
            let value = self.text(field, cx);
            (!value.trim().is_empty()).then_some(value)
        };
        spec.id = self.text(Field::Id, cx).trim().into();
        spec.title = self.text(Field::Title, cx).trim().into();
        if self.is_workflow() {
            spec.lua = Some(self.text(Field::Lua, cx));
            return Ok(spec);
        }
        spec.label = optional(Field::Label);
        spec.command = serde_json::from_str(&self.text(Field::Command, cx))
            .context("Command arguments must be a JSON array of strings")?;
        spec.shell = match self.text(Field::Shell, cx).as_str() {
            "" => Shell::Default,
            "none" => Shell::None,
            shell => Shell::Custom(shell.into()),
        };
        if matches!(spec.cwd, Cwd::Path(_)) {
            spec.cwd = Cwd::Path(self.text(Field::Path, cx));
        }
        spec.template = optional(Field::Template);
        if matches!(spec.target, Target::PaneLabel(_)) {
            spec.target = Target::PaneLabel(self.text(Field::Target, cx));
        }
        match &mut spec.placement {
            Placement::Floating { bounds } => {
                *bounds = serde_json::from_str(&self.text(Field::Bounds, cx))
                    .context("Bounds need four numbers: x, y, width and height")?
            }
            Placement::Split { ratio, .. } => {
                *ratio = self
                    .text(Field::Ratio, cx)
                    .parse()
                    .context("Enter a numeric split ratio")?
            }
            Placement::Tab => (),
        }
        Ok(spec)
    }
}

fn control(
    field: Field,
    value: String,
    window: &mut Window,
    cx: &mut Context<Settings>,
) -> Entity<OptionField> {
    let view = cx.weak_entity();
    cx.new(|cx| {
        let mut input = OptionField::text(value.clone(), cx);
        input.use_settings_style();
        if field.multiline() {
            input.enable_multiline(match field {
                Field::Json => px(385.),
                Field::Lua => px(272.),
                _ => px(95.),
            });
        }
        let placeholder = if field == Field::Shell {
            "Server default"
        } else {
            ""
        };
        input.configure(
            value,
            placeholder.into(),
            Some(Rc::new(move |_, _, cx| {
                let _ = view.update(cx, |settings, cx| {
                    if settings.error.take().is_some() {
                        cx.notify();
                    }
                });
            })),
            None,
            window,
            cx,
        );
        input
    })
}

#[derive(Clone)]
pub(super) enum ActionControl {
    New,
    NewWorkflow,
    Edit(String),
    Duplicate(String),
    Delete(String),
    CancelDelete,
    ConfirmDelete,
    Input(Field),
    Choice(fn(&mut Spec)),
    Run(String),
    Shortcut(String),
    CopyWorkflowCommand(String),
    LuaReference,
    Save,
    Test,
    Json,
}

pub(super) struct DeleteDialog {
    id: String,
    pub(super) title: String,
    cancel: FocusHandle,
    confirm: FocusHandle,
}

impl Settings {
    fn open_custom_editor(
        &mut self,
        source: Option<String>,
        spec: Spec,
        json: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show(Page::CustomActionEditor, cx);
        let bounds = match spec.placement {
            Placement::Floating { bounds } => bounds,
            _ => CENTERED,
        };
        let ratio = match spec.placement {
            Placement::Split { ratio, .. } => ratio,
            _ => 0.5,
        };
        let common = [
            (Field::Id, spec.id.clone()),
            (Field::Title, spec.title.clone()),
        ];
        let mut values = Vec::from(common);
        if let Some(lua) = &spec.lua {
            values.push((Field::Lua, lua.clone()));
        } else {
            values.extend([
                (Field::Label, spec.label.clone().unwrap_or_default()),
                (
                    Field::Command,
                    serde_json::to_string(&spec.command).unwrap_or_default(),
                ),
                (Field::Shell, spec.shell.value().to_owned()),
                (
                    Field::Path,
                    match &spec.cwd {
                        Cwd::Path(path) => path.clone(),
                        _ => String::new(),
                    },
                ),
                (Field::Template, spec.template.clone().unwrap_or_default()),
                (
                    Field::Target,
                    match &spec.target {
                        Target::PaneLabel(label) => label.clone(),
                        _ => String::new(),
                    },
                ),
                (
                    Field::Bounds,
                    serde_json::to_string(&bounds).unwrap_or_default(),
                ),
                (Field::Ratio, ratio.to_string()),
                (
                    Field::Json,
                    serde_json::to_string_pretty(&spec).unwrap_or_default(),
                ),
            ]);
        }
        let fields: HashMap<_, _> = values
            .into_iter()
            .map(|(field, value)| (field, control(field, value, window, cx)))
            .collect();
        fields[&if json { Field::Json } else { Field::Title }]
            .read(cx)
            .focus_handle()
            .focus(window);
        self.custom_editor = Some(Editor {
            source,
            fields,
            spec,
            json,
        });
        self.error = None;
        cx.notify();
    }

    fn save_custom_action(
        &mut self,
        source: Option<String>,
        spec: Option<Spec>,
        close: bool,
        cx: &mut Context<Self>,
    ) {
        if self.custom_saving {
            return;
        }
        self.custom_saving = true;
        self.error = None;
        let orphan = source
            .as_ref()
            .filter(|id| spec.as_ref().is_none_or(|spec| spec.id != **id))
            .cloned();
        let save = cx.background_spawn(async move { Catalog::edit(source.as_deref(), spec) });
        let show_editor = self.page == Page::CustomActionEditor;
        cx.spawn(async move |view, cx| {
            let result = match save.await {
                Ok(catalog) => {
                    let reset = cx.update(|cx| {
                        cx.set_global(catalog);
                        orphan.map(|id| {
                            crate::shortcuts::save_background(
                                ACTION.into(),
                                json!({"id": id}),
                                crate::shortcuts::Edit::Reset,
                                cx,
                            )
                        })
                    });
                    match reset {
                        Ok(Some(task)) => task.await,
                        Ok(None) => Ok(()),
                        Err(error) => Err(error),
                    }
                }
                Err(error) => Err(error),
            };
            let _ = view.update(cx, |view, cx| {
                view.custom_saving = false;
                match result {
                    Ok(()) => {
                        if close && show_editor && view.page == Page::CustomActionEditor {
                            view.show(Page::CustomActions, cx);
                        }
                    }
                    Err(error) => view.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn run_custom_from_settings(&mut self, args: &serde_json::Value, cx: &mut Context<Self>) {
        self.error = None;
        let source = self.server.target.source;
        if let Some(handle) = cx
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<crate::workspace_ui::WorkspaceUi>())
            .find(|window| {
                window
                    .entity(cx)
                    .is_ok_and(|entity| entity.entity_id() == source)
            })
        {
            if let Err(error) = handle.update(cx, |workspace, window, cx| {
                workspace.test_custom_action(args, window, cx)
            }) {
                self.error = Some(error.to_string());
            }
        } else {
            self.error = Some("Open a workspace to run the action".into());
        }
        cx.notify();
    }

    pub(super) fn custom_action_control(
        &mut self,
        action: ActionControl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use ActionControl::*;
        match action {
            New => self.open_custom_editor(None, Spec::default(), false, window, cx),
            NewWorkflow => self.open_custom_editor(
                None,
                Spec {
                    lua: Some(
                        "rex.client.queue(\"client.tab.new\", {})\nrex.client.queue(\"pane.split.right\", {})"
                            .into(),
                    ),
                    ..Spec::default()
                },
                false,
                window,
                cx,
            ),
            control @ (Edit(_) | Duplicate(_)) => {
                let (id, duplicate) = match control {
                    Edit(id) => (id, false),
                    Duplicate(id) => (id, true),
                    _ => unreachable!(),
                };
                let Some(mut spec) = cx
                    .global::<Catalog>()
                    .actions
                    .iter()
                    .find(|spec| spec.id == id)
                    .cloned()
                else {
                    return;
                };
                let source = if duplicate {
                    let present = &cx.global::<Catalog>().actions;
                    let new_id = (1..)
                        .map(|n| {
                            if n == 1 {
                                format!("{id}-copy")
                            } else {
                                format!("{id}-copy-{n}")
                            }
                        })
                        .find(|candidate| present.iter().all(|spec| spec.id != *candidate));
                    spec.id = new_id.unwrap_or_default();
                    spec.title.push_str(" Copy");
                    None
                } else {
                    Some(id)
                };
                self.open_custom_editor(source, spec, false, window, cx);
            }
            Delete(id) => {
                if self.custom_saving {
                    return;
                }
                let Some(title) = cx
                    .global::<Catalog>()
                    .actions
                    .iter()
                    .find(|spec| spec.id == id)
                    .map(|spec| spec.title.clone())
                else {
                    return;
                };
                let cancel = cx.focus_handle().tab_index(0).tab_stop(true);
                cancel.focus(window);
                self.custom_delete = Some(DeleteDialog {
                    id,
                    title,
                    cancel,
                    confirm: cx.focus_handle().tab_index(0).tab_stop(true),
                });
                cx.notify();
            }
            CancelDelete => self.dismiss_custom_delete(window, cx),
            ConfirmDelete => {
                if let Some(dialog) = self.custom_delete.take() {
                    self.focus.focus(window);
                    self.save_custom_action(Some(dialog.id), None, false, cx);
                }
            }
            Input(field) => {
                if let Some(editor) = &self.custom_editor {
                    editor.fields[&field].read(cx).focus_handle().focus(window);
                }
            }
            Choice(apply) => {
                if let Some(editor) = &mut self.custom_editor {
                    apply(&mut editor.spec);
                    cx.notify();
                }
            }
            Run(id) => self.run_custom_from_settings(&json!({"id":id}), cx),
            CopyWorkflowCommand(id) => cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                format!("rexorz-headless run {id}"),
            )),
            LuaReference => cx.open_url("https://www.superlogical.com/rex/docs/reference/lua"),
            Shortcut(id) => {
                let prefs = cx.global::<Preferences>();
                if let Some(action) = shortcuts::actions(self.server.target.source, prefs, cx)
                    .into_iter()
                    .find(|row| row.id == ACTION && row.args["id"] == id)
                {
                    let previous = action.primary_keys();
                    self.show(Page::Shortcuts, cx);
                    self.start_recording(action, previous, window, cx);
                }
            }
            Save | Test | Json => {
                let Some(editor) = &self.custom_editor else {
                    return;
                };
                let mode = editor.json;
                let source = editor.source.clone();
                let spec = match editor.read(cx) {
                    Ok(spec) => spec,
                    Err(error) => {
                        self.error = Some(format!("{error:#}"));
                        cx.notify();
                        return;
                    }
                };
                if matches!(action, Json) {
                    self.open_custom_editor(source, spec, !mode, window, cx);
                } else if matches!(action, Test) {
                    if let Err(error) = spec.validate() {
                        self.error = Some(error.to_string());
                    } else if let Ok(args) = serde_json::to_value(spec) {
                        self.run_custom_from_settings(&args, cx);
                    }
                } else {
                    self.save_custom_action(source, Some(spec), true, cx);
                }
                cx.notify();
            }
        }
    }

    pub(super) fn dismiss_custom_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.custom_delete = None;
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn custom_delete_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = &self.custom_delete else {
            return false;
        };
        match event.keystroke.key.as_str() {
            "escape" => self.dismiss_custom_delete(window, cx),
            "enter" => {
                let action = if dialog.confirm.is_focused(window) {
                    ActionControl::ConfirmDelete
                } else {
                    ActionControl::CancelDelete
                };
                self.custom_action_control(action, window, cx);
            }
            "tab" => {
                if dialog.confirm.is_focused(window) {
                    dialog.cancel.focus(window);
                } else {
                    dialog.confirm.focus(window);
                }
            }
            _ => (),
        }
        cx.stop_propagation();
        true
    }

    pub(super) fn render_custom_delete(
        &self,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let dialog = self.custom_delete.as_ref()?;
        Some(
            modal_backdrop(
                "custom-delete-dialog-backdrop",
                Self::dismiss_custom_delete,
                cx,
            )
            .child(
                modal_panel("custom-delete-dialog", c)
                    .child(Self::heading("Delete Custom Action"))
                    .child(format!("Delete {} and remove its shortcut?", dialog.title))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Self::custom_button(
                                    "Cancel",
                                    "custom-delete-cancel",
                                    ActionControl::CancelDelete,
                                    c,
                                    cx,
                                )
                                .track_focus(&dialog.cancel),
                            )
                            .child(
                                Self::custom_button(
                                    "Delete",
                                    "custom-delete-confirm",
                                    ActionControl::ConfirmDelete,
                                    c,
                                    cx,
                                )
                                .bg(rgb(c.selected))
                                .track_focus(&dialog.confirm),
                            ),
                    ),
            ),
        )
    }

    fn custom_button(
        label: impl Into<SharedString>,
        id: impl Into<SharedString>,
        action: ActionControl,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        list_action_button(id, label, c)
            .hover(move |style| style.bg(rgb(c.selected)))
            .on_click(cx.listener(move |settings, _, window, cx| {
                settings.custom_action_control(action.clone(), window, cx)
            }))
    }

    pub(super) fn custom_action_panel(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        let prefs = cx.global::<Preferences>();
        let shortcuts = shortcuts::actions(self.server.target.source, prefs, cx);
        let actions = cx.global::<Catalog>().actions.clone();
        let new = Self::custom_button("New Command", "custom-new", ActionControl::New, c, cx);
        let workflow = Self::custom_button(
            "New Lua Workflow",
            "custom-new-workflow",
            ActionControl::NewWorkflow,
            c,
            cx,
        );
        let mut list = Self::list_group(c);
        if actions.is_empty() {
            list = list
                .child(Self::value_row("No custom actions yet", div()).text_color(rgb(c.muted)));
        }
        for spec in actions {
            let id = spec.id.clone();
            let key = shortcuts
                .iter()
                .find(|row| row.id == ACTION && row.args["id"] == id)
                .map_or_else(
                    || "Record Shortcut".into(),
                    shortcuts::ShortcutAction::primary_key_label,
                );
            let mut controls = vec![
                (key, "shortcut", ActionControl::Shortcut(id.clone())),
                ("Run".into(), "run", ActionControl::Run(id.clone())),
                ("Edit".into(), "edit", ActionControl::Edit(id.clone())),
                (
                    "Duplicate".into(),
                    "duplicate",
                    ActionControl::Duplicate(id.clone()),
                ),
                ("Delete".into(), "delete", ActionControl::Delete(id.clone())),
            ];
            let summary = if spec.lua.is_some() {
                controls.insert(
                    3,
                    (
                        "Copy CLI Command".into(),
                        "copy-cli",
                        ActionControl::CopyWorkflowCommand(id.clone()),
                    ),
                );
                format!("Lua workflow · {id}")
            } else {
                spec.command.join(" ")
            };
            list = list.child(
                div()
                    .px(px(14.))
                    .py(px(9.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(136.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().truncate().child(spec.title))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(c.muted))
                                    .truncate()
                                    .child(summary),
                            ),
                    )
                    .child(div().flex().flex_wrap().gap(px(4.)).children(
                        controls.into_iter().map(|(title, name, action)| {
                            Self::custom_button(title, format!("{id}-{name}"), action, c, cx)
                        }),
                    )),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(workflow)
                    .child(new),
            )
            .child(list)
    }

    pub(super) fn custom_editor_panel(
        &self,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(editor) = &self.custom_editor else {
            return div();
        };
        let spec = &editor.spec;
        let field = |field: Field| {
            let row = Self::value_row(
                field.title(),
                div()
                    .w(px(260.))
                    .max_w(gpui::relative(0.58))
                    .child(editor.fields[&field].clone()),
            );
            if field == Field::Shell {
                row.id("custom-shell-row")
                    .tooltip(|window, cx| {
                        crate::workspace_ui::hint(
                            "Enter none to run the command directly",
                            window,
                            cx,
                        )
                    })
                    .into_any_element()
            } else {
                row.into_any_element()
            }
        };
        let extended_input = |field: Field, hint: &str| -> Div {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(14.))
                .py(px(10.))
                .child(field.title())
                .child(editor.fields[&field].clone())
                .when(!hint.is_empty(), |row| {
                    row.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(c.muted))
                            .child(hint.to_owned()),
                    )
                })
        };
        let toolbar = div()
            .flex()
            .flex_wrap()
            .gap(px(7.))
            .justify_end()
            .when(!editor.is_workflow(), |toolbar| {
                toolbar.child(Self::custom_button(
                    if editor.json { "Fields" } else { "JSON" },
                    "custom-json",
                    ActionControl::Json,
                    c,
                    cx,
                ))
            })
            .children([
                Self::custom_button("Test Run", "custom-test", ActionControl::Test, c, cx),
                Self::custom_button(
                    if self.custom_saving {
                        "Saving…"
                    } else {
                        "Save"
                    },
                    "custom-save",
                    ActionControl::Save,
                    c,
                    cx,
                ),
            ]);
        if editor.is_workflow() {
            return div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(
                    Self::list_group(c)
                        .child(field(Field::Title))
                        .child(field(Field::Id)),
                )
                .child(Self::list_group(c).child(extended_input(Field::Lua, "")))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.))
                        .child(Self::custom_button(
                            "Lua API Reference",
                            "custom-lua-reference",
                            ActionControl::LuaReference,
                            c,
                            cx,
                        ))
                        .child(toolbar),
                );
        }
        if editor.json {
            return div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(Self::list_group(c).child(extended_input(Field::Json, "")))
                .child(toolbar);
        }
        let choice = |group, cx: &mut Context<Self>| {
            self.preference_row(editor.choice_edit(group), prefs, c, cx)
        };
        let toggle = |group: ChoiceGroup, cx: &mut Context<Self>| {
            editor.switch(group).map(|(enabled, action)| {
                let title = group.label();
                Self::list_button_style(
                    title,
                    Self::value_row(title, Self::switch(enabled, c))
                        .min_h_0()
                        .p_0(),
                    c,
                )
                .tab_index(0)
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.custom_action_control(action.clone(), window, cx)
                }))
            })
        };
        let command = Self::list_group(c)
            .child(extended_input(
                Field::Command,
                "Example  [\"fzf\", \"--multi\"]",
            ))
            .child(field(Field::Shell));
        let mut pane = Self::list_group(c).child(choice(ChoiceGroup::Placement, cx));
        match spec.placement {
            Placement::Floating { .. } => pane = pane.child(field(Field::Bounds)),
            Placement::Split { .. } => {
                pane = pane
                    .child(choice(ChoiceGroup::SplitSide, cx))
                    .child(field(Field::Ratio));
            }
            Placement::Tab => (),
        }
        pane = pane.child(choice(ChoiceGroup::Directory, cx));
        if matches!(spec.cwd, Cwd::Path(_)) {
            pane = pane.child(field(Field::Path));
        }
        let mut output = Self::list_group(c)
            .child(choice(ChoiceGroup::Capture, cx))
            .child(choice(ChoiceGroup::Target, cx));
        if matches!(spec.target, Target::PaneLabel(_)) {
            output = output.child(field(Field::Target));
        }
        output = output
            .child(extended_input(
                Field::Template,
                "{output}   {cwd}   {exit_code}   {host}   {session}",
            ))
            .child(choice(ChoiceGroup::Paste, cx))
            .child(choice(ChoiceGroup::Failure, cx));
        for group in [ChoiceGroup::Trim, ChoiceGroup::Submit] {
            if (group == ChoiceGroup::Trim || spec.paste_mode == PasteMode::Bracketed)
                && let Some(row) = toggle(group, cx)
            {
                output = output.child(row);
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(
                Self::section("Action").child(
                    Self::list_group(c)
                        .child(field(Field::Title))
                        .child(field(Field::Id))
                        .child(field(Field::Label)),
                ),
            )
            .child(Self::section("Command").child(command))
            .child(Self::section("Pane").child(pane))
            .child(Self::section("Output").child(output))
            .child(toolbar)
    }
}

pub(super) type Choice = (&'static str, bool, fn(&mut Spec));

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ChoiceGroup {
    Placement,
    Directory,
    Capture,
    Target,
    Paste,
    Failure,
    SplitSide,
    Trim,
    Submit,
}

impl ChoiceGroup {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Placement => "Placement",
            Self::Directory => "Working Directory",
            Self::Capture => "Capture",
            Self::Target => "Target",
            Self::Paste => "Paste Mode",
            Self::Failure => "On Failure",
            Self::SplitSide => "Split Side",
            Self::Trim => "Trim Trailing Newline",
            Self::Submit => "Press Enter After Pasting",
        }
    }

    pub(super) fn default_choice(self) -> Option<usize> {
        self.choices(&Spec::default())
            .iter()
            .position(|(_, selected, _)| *selected)
    }

    fn choices(self, spec: &Spec) -> Vec<Choice> {
        match self {
            Self::Placement => vec![
                (
                    "Floating",
                    matches!(spec.placement, Placement::Floating { .. }),
                    |spec| spec.placement = Placement::Floating { bounds: CENTERED },
                ),
                (
                    "Split side by side",
                    matches!(
                        spec.placement,
                        Placement::Split {
                            direction: SplitDirection::Horizontal,
                            ..
                        }
                    ),
                    |spec| {
                        spec.placement = Placement::Split {
                            direction: SplitDirection::Horizontal,
                            side: Side::After,
                            ratio: 0.5,
                        }
                    },
                ),
                (
                    "Split stacked",
                    matches!(
                        spec.placement,
                        Placement::Split {
                            direction: SplitDirection::Vertical,
                            ..
                        }
                    ),
                    |spec| {
                        spec.placement = Placement::Split {
                            direction: SplitDirection::Vertical,
                            side: Side::After,
                            ratio: 0.5,
                        }
                    },
                ),
                ("Tab", matches!(spec.placement, Placement::Tab), |spec| {
                    spec.placement = Placement::Tab
                }),
            ],
            Self::Directory => vec![
                ("Current pane", matches!(spec.cwd, Cwd::Inherit), |spec| {
                    spec.cwd = Cwd::Inherit
                }),
                ("Home", matches!(spec.cwd, Cwd::Home), |spec| {
                    spec.cwd = Cwd::Home
                }),
                ("Path", matches!(spec.cwd, Cwd::Path(_)), |spec| {
                    spec.cwd = Cwd::Path(String::new())
                }),
            ],
            Self::Capture => vec![
                ("None", spec.capture == Capture::None, |spec| {
                    spec.capture = Capture::None
                }),
                ("Output file", spec.capture == Capture::OutputFile, |spec| {
                    spec.capture = Capture::OutputFile
                }),
                (
                    "Screen text",
                    spec.capture == Capture::ScreenOutput,
                    |spec| spec.capture = Capture::ScreenOutput,
                ),
                (
                    "Template",
                    spec.capture == Capture::StaticTemplate,
                    |spec| spec.capture = Capture::StaticTemplate,
                ),
            ],
            Self::Target => vec![
                ("Prior pane", matches!(spec.target, Target::Prior), |spec| {
                    spec.target = Target::Prior
                }),
                (
                    "Active pane",
                    matches!(spec.target, Target::Active),
                    |spec| spec.target = Target::Active,
                ),
                (
                    "Pane Label",
                    matches!(spec.target, Target::PaneLabel(_)),
                    |spec| spec.target = Target::PaneLabel(String::new()),
                ),
            ],
            Self::Paste => vec![
                (
                    "Bracketed",
                    spec.paste_mode == PasteMode::Bracketed,
                    |spec| spec.paste_mode = PasteMode::Bracketed,
                ),
                ("Raw", spec.paste_mode == PasteMode::Raw, |spec| {
                    spec.paste_mode = PasteMode::Raw
                }),
            ],
            Self::Failure => vec![
                ("Ignore", spec.on_nonzero_exit == Failure::Ignore, |spec| {
                    spec.on_nonzero_exit = Failure::Ignore
                }),
                (
                    "Keep open",
                    spec.on_nonzero_exit == Failure::KeepOpen,
                    |spec| spec.on_nonzero_exit = Failure::KeepOpen,
                ),
                ("Send", spec.on_nonzero_exit == Failure::Send, |spec| {
                    spec.on_nonzero_exit = Failure::Send
                }),
            ],
            Self::SplitSide => {
                let before = matches!(
                    spec.placement,
                    Placement::Split {
                        side: Side::Before,
                        ..
                    }
                );
                vec![
                    ("Before current pane", before, |spec| {
                        if let Placement::Split { side, .. } = &mut spec.placement {
                            *side = Side::Before;
                        }
                    }),
                    ("After current pane", !before, |spec| {
                        if let Placement::Split { side, .. } = &mut spec.placement {
                            *side = Side::After;
                        }
                    }),
                ]
            }
            Self::Trim | Self::Submit => Vec::new(),
        }
    }
}
