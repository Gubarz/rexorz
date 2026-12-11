mod editor;
mod view;

use super::*;
use crate::{
    config::layouts::{self, LOCAL_HOST, LayoutCatalog},
    workspace::workspace_ui::WorkspaceUi,
};
use anyhow::{Result, ensure};
use editor::{Diagram, EditLayout};
use gpui::{MouseButton, relative};
use rex_api::workspace::{LayoutNodeTemplate, SessionLayoutTemplate, SplitDirection};
use rex_client::remote::hosts::saved_hosts;
use std::rc::Rc;

#[derive(Default)]
pub(super) struct LayoutsPage {
    pub(super) dialog: Option<LayoutDialog>,
    hosts: Vec<(String, String)>,
    hosts_fetch: Option<gpui::Task<()>>,
}

pub(super) enum LayoutDialog {
    Default(Option<String>),
    Edit(Box<LayoutEditor>),
    Delete(String),
}

pub(super) struct LayoutEditor {
    template: SessionLayoutTemplate,
    original: Option<String>,
    fields: Option<[gpui::Entity<OptionField>; 2]>,
    json: Option<gpui::Entity<OptionField>>,
    error: Option<String>,
    include_cwd: Option<bool>,
    captured: Option<SessionLayoutTemplate>,
    diagram: Diagram,
    selection: Option<[gpui::Entity<OptionField>; 3]>,
    scroll: ScrollHandle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Name,
    SessionLabel,
    TabName,
    PaneName,
    Directory,
    Json,
}

#[derive(Clone)]
pub(super) enum LayoutControl {
    New,
    Capture,
    Default(Option<String>),
    Assign(Option<String>, Option<String>),
    Edit(String),
    Duplicate(String),
    Delete(String),
    ConfirmDelete(String),
    Save,
    ShowJson(bool),
    Cwd,
    Diagram(EditLayout),
    Input(Field),
    Cancel,
}

impl Settings {
    pub(super) fn refresh_layouts(&mut self, cx: &mut Context<Self>) {
        match LayoutCatalog::load() {
            Ok(catalog) => cx.set_global(catalog),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
        let hosts = cx.background_spawn(async { saved_hosts() });
        self.layouts.hosts_fetch = Some(cx.spawn(async move |view, cx| {
            let hosts = hosts.await;
            let _ = view.update(cx, |view, cx| {
                if let Ok(hosts) = hosts {
                    view.layouts.hosts = hosts
                        .hosts
                        .into_iter()
                        .map(|host| (host.label.clone(), host.label))
                        .collect();
                }
                view.layouts.hosts_fetch = None;
                cx.notify();
            });
        }));
    }

    fn host_rows(&self, catalog: &LayoutCatalog) -> Vec<(String, String)> {
        let mut rows = vec![(LOCAL_HOST.to_owned(), "Local".to_owned())];
        for (key, name) in &self.layouts.hosts {
            if !rows.iter().any(|(host, _)| host == key) {
                rows.push((key.clone(), name.clone()));
            }
        }
        for key in catalog.host_defaults.keys() {
            if !rows.iter().any(|(host, _)| host == key) {
                rows.push((key.clone(), key.clone()));
            }
        }
        rows
    }

    pub(super) fn layouts_panel(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        let catalog = cx
            .try_global::<LayoutCatalog>()
            .cloned()
            .unwrap_or_default();
        let label = |id: Option<&str>, default: &str| {
            id.and_then(|id| catalog.find(id))
                .map_or_else(|| default.to_owned(), |layout| layout.name.clone())
        };
        let default = Self::value_row(
            "Default New-Session Layout",
            self.layout_button(
                "default-session-layout",
                label(catalog.default_session_layout.as_deref(), "Standard"),
                LayoutControl::Default(None),
                c,
                cx,
            ),
        );
        let mut hosts = Self::list_group(c);
        for (host, title) in self.host_rows(&catalog) {
            let value = label(
                catalog.host_defaults.get(&host).map(String::as_str),
                "Use Global Default",
            );
            hosts = hosts.child(Self::value_row(
                title,
                self.layout_button(
                    format!("host-layout-{host}"),
                    value,
                    LayoutControl::Default(Some(host)),
                    c,
                    cx,
                ),
            ));
        }
        let mut templates = Self::list_group(c);
        for layout in &catalog.templates {
            let (tabs, panes, floats) = layout.counts();
            let previews =
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .children(layout.tabs.iter().take(5).map(|tab| {
                        div()
                            .relative()
                            .w(px(28.))
                            .h(px(18.))
                            .rounded(px(3.))
                            .overflow_hidden()
                            .bg(rgb(c.background))
                            .child(layout_preview(&tab.root, [0., 0., 1., 1.], c))
                            .children(tab.floats.iter().filter(|layer| !layer.minimized).map(
                                |layer| {
                                    let [x, y, w, h] = layer.bounds;
                                    div()
                                        .absolute()
                                        .left(relative(x))
                                        .top(relative(y))
                                        .w(relative(w))
                                        .h(relative(h))
                                        .rounded(px(1.))
                                        .border_1()
                                        .border_color(rgb(c.accent))
                                },
                            ))
                    }));
            let title = div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(layout.name.clone())
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(c.muted))
                        .child(format!("{tabs} tabs · {panes} panes · {floats} floats")),
                )
                .child(previews);
            let row = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .p(px(12.))
                .child(div().flex_1().min_w_0().child(title))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .justify_end()
                        .child(self.layout_button(
                            format!("edit-{}", layout.id),
                            "Edit",
                            LayoutControl::Edit(layout.id.clone()),
                            c,
                            cx,
                        ))
                        .child(self.layout_button(
                            format!("duplicate-{}", layout.id),
                            "Duplicate",
                            LayoutControl::Duplicate(layout.id.clone()),
                            c,
                            cx,
                        ))
                        .child(self.layout_button(
                            format!("delete-{}", layout.id),
                            "Delete",
                            LayoutControl::Delete(layout.id.clone()),
                            c,
                            cx,
                        )),
                );
            templates = templates.child(row);
        }
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(Self::list_group(c).child(self.position_preference_row(
                "Default New-Session Layout",
                default.id("layout-default-row"),
                cx,
            )))
            .child(
                self.position_preference_row(
                    "Per-Host Defaults",
                    Self::section("Per-Host Defaults")
                        .child(hosts)
                        .id("layout-host-defaults"),
                    cx,
                ),
            )
            .child(
                Self::section("Session Layouts")
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(7.))
                            .child(self.layout_button(
                                "create-layout",
                                "New Layout",
                                LayoutControl::New,
                                c,
                                cx,
                            ))
                            .child({
                                let button = self.layout_button(
                                    "save-session-layout",
                                    "Save Current Session as Layout",
                                    LayoutControl::Capture,
                                    c,
                                    cx,
                                );
                                self.position_preference_row(
                                    "Save Current Session as Layout",
                                    button,
                                    cx,
                                )
                            }),
                    )
                    .when(templates.has_rows, |section| section.child(templates)),
            )
    }

    fn layout_button(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        control: LayoutControl,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        list_action_button(id, label, c).on_click(cx.listener(move |view, _, window, cx| {
            view.use_layout_control(control.clone(), window, cx)
        }))
    }

    pub(super) fn start_layout_edit(
        &mut self,
        template: SessionLayoutTemplate,
        original: Option<String>,
        capture: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = template.active_tab.unwrap_or_default();
        self.error = None;
        let captured = capture.map(|_| template.clone());
        let mut editor = LayoutEditor {
            template,
            original,
            fields: None,
            json: None,
            error: None,
            include_cwd: capture,
            captured,
            diagram: Diagram {
                tab: selected,
                ..Diagram::default()
            },
            selection: None,
            scroll: ScrollHandle::new(),
        };
        if let Some(captured) = &editor.captured
            && capture == Some(false)
        {
            let captured = captured.clone();
            editor.update_captured_directories(&captured, false);
        }
        editor.select_first_pane(None);
        self.layouts.dialog = Some(LayoutDialog::Edit(Box::new(editor)));
        self.layout_mode(false, window, cx);
        self.focus.focus(window);
    }

    fn layout_mode(&mut self, json: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(LayoutDialog::Edit(editor)) = &mut self.layouts.dialog else {
            return;
        };
        if json && (editor.json.is_some() || editor.error.is_some())
            || !json && (editor.fields.is_some() || editor.json.is_some() && editor.error.is_some())
        {
            return;
        }
        editor.diagram.drag = None;
        editor.scroll.set_offset(Default::default());
        if json {
            let text = serde_json::to_string_pretty(&editor.template).unwrap_or_default();
            let field = make_field(Field::Json, text, "Layout JSON", window, cx);
            field.read(cx).focus_handle().focus(window);
            editor.fields = None;
            editor.selection = None;
            editor.json = Some(field);
        } else {
            let name = make_field(
                Field::Name,
                editor.template.name.clone(),
                "Layout name",
                window,
                cx,
            );
            let label = make_field(
                Field::SessionLabel,
                editor.template.session_label.clone().unwrap_or_default(),
                "Automatic",
                window,
                cx,
            );
            editor.json = None;
            editor.fields = Some([name, label]);
            self.sync_selection_fields(window, cx);
            self.focus.focus(window);
        }
        cx.notify();
    }

    fn sync_selection_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(LayoutDialog::Edit(editor)) = &mut self.layouts.dialog else {
            return;
        };
        let [tab, pane, directory] = editor.selection_fields();
        editor.selection = Some([
            make_field(Field::TabName, tab, "Automatic", window, cx),
            make_field(Field::PaneName, pane, "Automatic", window, cx),
            make_field(Field::Directory, directory, "Home directory", window, cx),
        ]);
    }

    pub(super) fn layout_input(&self, field: Field) -> Option<&gpui::Entity<OptionField>> {
        let Some(LayoutDialog::Edit(editor)) = &self.layouts.dialog else {
            return None;
        };
        match field {
            Field::Name => editor.fields.as_ref().map(|fields| &fields[0]),
            Field::SessionLabel => editor.fields.as_ref().map(|fields| &fields[1]),
            Field::TabName => editor.selection.as_ref().map(|fields| &fields[0]),
            Field::PaneName => editor.selection.as_ref().map(|fields| &fields[1]),
            Field::Directory => editor.selection.as_ref().map(|fields| &fields[2]),
            Field::Json => editor.json.as_ref(),
        }
    }

    fn update_layout_field(&mut self, field: Field, value: &str, cx: &mut Context<Self>) {
        let Some(LayoutDialog::Edit(editor)) = &mut self.layouts.dialog else {
            return;
        };
        self.error = None;
        let result = match field {
            Field::Name => {
                editor.template.name = value.to_owned();
                Ok(())
            }
            Field::SessionLabel => {
                editor.template.session_label = (!value.is_empty()).then(|| value.to_owned());
                Ok(())
            }
            Field::TabName | Field::PaneName | Field::Directory => {
                editor.update_selection_field(field, (!value.is_empty()).then(|| value.to_owned()));
                Ok(())
            }
            Field::Json => serde_json::from_str::<SessionLayoutTemplate>(value)
                .map_err(anyhow::Error::from)
                .and_then(|parsed| {
                    ensure!(
                        editor.original.as_ref().is_none_or(|id| id == &parsed.id),
                        "The existing layout ID cannot change"
                    );
                    parsed.validate()?;
                    ensure!(
                        editor.original.is_some()
                            || cx
                                .try_global::<LayoutCatalog>()
                                .is_none_or(|catalog| catalog.find(&parsed.id).is_none()),
                        "Layout ID {} already exists",
                        parsed.id
                    );
                    if editor.template.tabs != parsed.tabs {
                        editor.include_cwd = None;
                    }
                    editor.diagram.tab = editor.diagram.tab.min(parsed.tabs.len() - 1);
                    editor.template = parsed;
                    editor.select_first_pane(None);
                    Ok(())
                }),
        };
        editor.error = result
            .and_then(|()| Ok(editor.template.validate()?))
            .err()
            .map(|error| error.to_string());
        cx.notify();
    }

    pub(super) fn dismiss_layout_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layouts.dialog = None;
        self.error = None;
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn use_layout_control(
        &mut self,
        control: LayoutControl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use LayoutControl::*;
        let result: Result<()> = (|| {
            match control {
                New => self.start_layout_edit(layouts::blank(), None, None, window, cx),
                Capture => {
                    let layout =
                        WorkspaceUi::capture_settings_layout(self.server.target.source, true, cx)?;
                    self.start_layout_edit(layout, None, Some(false), window, cx);
                }
                Default(host) => {
                    self.layouts.dialog = Some(LayoutDialog::Default(host));
                    self.focus.focus(window);
                }
                Assign(host, id) => {
                    let catalog = LayoutCatalog::update(|catalog| {
                        catalog.assign(host.as_deref(), id);
                        Ok(())
                    })?;
                    cx.set_global(catalog);
                    self.dismiss_layout_dialog(window, cx);
                }
                action @ (Edit(_) | Duplicate(_)) => {
                    let (id, editing) = match action {
                        Edit(id) => (id, true),
                        Duplicate(id) => (id, false),
                        _ => unreachable!(),
                    };
                    let mut template = cx
                        .global::<LayoutCatalog>()
                        .find(&id)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("Layout was deleted"))?;
                    let original = if editing {
                        Some(id)
                    } else {
                        template.id = layouts::id();
                        template.name = format!(
                            "{} copy",
                            template.name.chars().take(123).collect::<String>()
                        );
                        None
                    };
                    self.start_layout_edit(template, original, None, window, cx);
                }
                Delete(id) => {
                    self.layouts.dialog = Some(LayoutDialog::Delete(id));
                    self.focus.focus(window);
                }
                ConfirmDelete(id) => {
                    let catalog = LayoutCatalog::update(|catalog| {
                        catalog.delete(&id);
                        Ok(())
                    })?;
                    cx.set_global(catalog);
                    self.dismiss_layout_dialog(window, cx);
                }
                Save => {
                    let Some(LayoutDialog::Edit(editor)) = &self.layouts.dialog else {
                        return Ok(());
                    };
                    if editor.error.is_some() {
                        return Ok(());
                    }
                    let mut template = editor.template.clone();
                    template.name = template.name.trim().to_owned();
                    let catalog = LayoutCatalog::update(|catalog| {
                        catalog.store(template, editor.original.as_deref())
                    })?;
                    cx.set_global(catalog);
                    self.dismiss_layout_dialog(window, cx);
                }
                ShowJson(json) => self.layout_mode(json, window, cx),
                Cwd => {
                    let Some(LayoutDialog::Edit(editor)) = &mut self.layouts.dialog else {
                        return Ok(());
                    };
                    if let (Some(included), Some(layout)) =
                        (editor.include_cwd, editor.captured.clone())
                    {
                        editor.update_captured_directories(&layout, !included);
                        editor.include_cwd = Some(!included);
                        self.sync_selection_fields(window, cx);
                    }
                }
                Diagram(action) => {
                    if let Some(LayoutDialog::Edit(editor)) = &mut self.layouts.dialog
                        && editor.edit_diagram(&action)
                        && !matches!(
                            action,
                            EditLayout::Ratio(_)
                                | EditLayout::FloatGeometry(..)
                                | EditLayout::MinimizeFloat
                                | EditLayout::Startup
                        )
                    {
                        self.sync_selection_fields(window, cx);
                    }
                }
                Input(field) => {
                    if let Some(input) = self.layout_input(field) {
                        input.read(cx).focus_handle().focus(window);
                    }
                }
                Cancel => self.dismiss_layout_dialog(window, cx),
            }
            Ok(())
        })();
        self.error = result.err().map(|error| format!("{error:#}"));
        cx.notify();
    }

    pub(super) fn layout_dialog_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = &self.layouts.dialog else {
            return false;
        };
        match event.keystroke.key.as_str() {
            "escape" if self.search.is_none() => self.dismiss_layout_dialog(window, cx),
            "enter" if matches!(dialog, LayoutDialog::Edit(_)) && self.focus.is_focused(window) => {
                self.use_layout_control(LayoutControl::Save, window, cx)
            }
            _ => return false,
        }
        true
    }

    pub(super) fn render_layout_dialog(
        &self,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let dialog = self.layouts.dialog.as_ref()?;
        if matches!(dialog, LayoutDialog::Edit(_)) {
            return None;
        }
        let mut body = div().flex().flex_col().gap(px(10.));
        let mut footer = div()
            .flex()
            .justify_end()
            .gap(px(6.))
            .child(self.layout_button(
                "cancel-layout-dialog",
                "Cancel",
                LayoutControl::Cancel,
                c,
                cx,
            ));
        let heading = match dialog {
            LayoutDialog::Default(host) => {
                body = body.child(self.layout_button(
                    "clear-layout-default",
                    if host.is_some() {
                        "Use Global Default"
                    } else {
                        "Standard (single shell)"
                    },
                    LayoutControl::Assign(host.clone(), None),
                    c,
                    cx,
                ));
                if let Some(catalog) = cx.try_global::<LayoutCatalog>() {
                    for template in catalog.templates.clone() {
                        body = body.child(self.layout_button(
                            format!("select-layout-{}", template.id),
                            template.name,
                            LayoutControl::Assign(host.clone(), Some(template.id)),
                            c,
                            cx,
                        ));
                    }
                }
                "Default Session Layout"
            }
            LayoutDialog::Delete(id) => {
                body = body.child("Delete this layout and clear its default assignments?");
                footer = footer.child(self.layout_button(
                    "confirm-delete-layout",
                    "Delete",
                    LayoutControl::ConfirmDelete(id.clone()),
                    c,
                    cx,
                ));
                "Delete Layout"
            }
            LayoutDialog::Edit(_) => return None,
        };
        Some(
            div()
                .id("layout-dialog-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(gpui::rgba(if c.background < 0x808080 {
                    0x0000009a
                } else {
                    0x171a244d
                }))
                .flex()
                .items_center()
                .justify_center()
                .p(px(20.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        view.dismiss_layout_dialog(window, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .id("layout-dialog")
                        .tab_group()
                        .w_full()
                        .max_w(px(555.))
                        .max_h_full()
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .p(px(16.))
                        .rounded(px(14.))
                        .bg(rgb(c.field))
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(Self::heading(heading))
                        .child(
                            div()
                                .id("layout-dialog-controls")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(body),
                        )
                        .children(
                            self.error
                                .as_ref()
                                .map(|error| div().text_color(rgb(c.muted)).child(error.clone())),
                        )
                        .child(footer),
                ),
        )
    }

    pub(super) fn accessible_layout_controls(&self, cx: &App) -> Vec<(String, LayoutControl)> {
        let catalog = cx
            .try_global::<LayoutCatalog>()
            .cloned()
            .unwrap_or_default();
        use LayoutControl::*;
        match &self.layouts.dialog {
            Some(LayoutDialog::Default(host)) => {
                let clear = if host.is_some() {
                    "Use Global Default"
                } else {
                    "Standard (single shell)"
                };
                std::iter::once((clear.into(), Assign(host.clone(), None)))
                    .chain(catalog.templates.iter().map(|template| {
                        (
                            template.name.clone(),
                            Assign(host.clone(), Some(template.id.clone())),
                        )
                    }))
                    .chain([("Cancel".into(), Cancel)])
                    .collect()
            }
            Some(LayoutDialog::Edit(editor)) => {
                let mut controls = vec![("Cancel".into(), Cancel)];
                if editor.error.is_none() {
                    controls.push(("Save".into(), Save));
                    controls.push((
                        if editor.json.is_some() {
                            "Layout"
                        } else {
                            "JSON"
                        }
                        .into(),
                        ShowJson(editor.json.is_none()),
                    ));
                }
                if editor.json.is_some() {
                    controls.push(("Layout JSON".into(), Input(Field::Json)));
                } else {
                    controls.extend(view::diagram_controls(editor));
                    controls.extend([
                        ("Layout Name".into(), Input(Field::Name)),
                        ("Session Name".into(), Input(Field::SessionLabel)),
                        ("Tab Name".into(), Input(Field::TabName)),
                        ("Pane Name".into(), Input(Field::PaneName)),
                        ("Working Directory".into(), Input(Field::Directory)),
                    ]);
                    if editor.include_cwd.is_some() {
                        controls.push(("Include Pane Working Directories".into(), Cwd));
                    }
                }
                controls
            }
            Some(LayoutDialog::Delete(id)) => vec![
                ("Cancel".into(), Cancel),
                ("Delete".into(), ConfirmDelete(id.clone())),
            ],
            None => [
                ("New Layout".into(), New),
                ("Save Current Session as Layout".into(), Capture),
                ("Default New-Session Layout".into(), Default(None)),
            ]
            .into_iter()
            .chain(
                self.host_rows(&catalog)
                    .into_iter()
                    .map(|(host, label)| (label, Default(Some(host)))),
            )
            .chain(catalog.templates.iter().flat_map(|layout| {
                [
                    (format!("Edit {}", layout.name), Edit(layout.id.clone())),
                    (
                        format!("Duplicate {}", layout.name),
                        Duplicate(layout.id.clone()),
                    ),
                    (format!("Delete {}", layout.name), Delete(layout.id.clone())),
                ]
            }))
            .collect(),
        }
    }
}

fn make_field(
    field: Field,
    text: String,
    placeholder: &str,
    window: &mut Window,
    cx: &mut Context<Settings>,
) -> gpui::Entity<OptionField> {
    let view = cx.weak_entity();
    cx.new(|cx| {
        let mut input = OptionField::text(text.clone(), cx);
        input.use_settings_style();
        let submit: Option<crate::settings::text_field::FieldEvent> =
            (field == Field::Json).then(|| {
                input.enable_multiline(px(385.));
                let view = view.clone();
                Rc::new(move |_: &str, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |view, cx| {
                        view.use_layout_control(LayoutControl::Save, window, cx);
                    });
                }) as crate::settings::text_field::FieldEvent
            });
        input.configure(
            text,
            placeholder.into(),
            Some(Rc::new(move |value, _, cx| {
                let _ = view.update(cx, |view, cx| view.update_layout_field(field, value, cx));
            })),
            submit,
            window,
            cx,
        );
        input
    })
}

fn layout_preview(node: &LayoutNodeTemplate, [x, y, w, h]: [f32; 4], c: Colors) -> Div {
    let mut outer = div()
        .absolute()
        .left(relative(x))
        .top(relative(y))
        .w(relative(w))
        .h(relative(h));
    match node {
        LayoutNodeTemplate::Pane(_) => {
            outer = outer
                .p(px(1.))
                .child(div().size_full().rounded(px(1.)).bg(rgb(c.selected)))
        }
        LayoutNodeTemplate::Split {
            direction,
            ratio,
            before,
            after,
        } => {
            let (first, second) = match direction {
                SplitDirection::Horizontal => ([0., 0., *ratio, 1.], [*ratio, 0., 1. - ratio, 1.]),
                SplitDirection::Vertical => ([0., 0., 1., *ratio], [0., *ratio, 1., 1. - ratio]),
            };
            outer = outer
                .child(layout_preview(before, first, c))
                .child(layout_preview(after, second, c));
        }
    }
    outer
}
