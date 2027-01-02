use super::{
    editor::{EditLayout, Handle, PanePath, split_rect},
    *,
};
use crate::workspace::workspace_ui::line_icon;
use gpui::{AnyElement, CursorStyle, Pixels, canvas};
use rex_api::workspace::{PaneTemplate, TabTemplate};
use rex_config::theme::blend;

const ADD: &[&[(u8, u8)]] = &[&[(8, 3), (8, 13)], &[(3, 8), (13, 8)]];
const TERM: &[&[(u8, u8)]] = &[
    &[(1, 3), (15, 3), (15, 13), (1, 13), (1, 3)],
    &[(4, 6), (6, 8), (4, 10)],
    &[(8, 10), (12, 10)],
];
const SPLIT_RIGHT: &[&[(u8, u8)]] = &[
    &[(1, 3), (15, 3), (15, 13), (1, 13), (1, 3)],
    &[(8, 3), (8, 13)],
];
const SPLIT_BELOW: &[&[(u8, u8)]] = &[
    &[(1, 3), (15, 3), (15, 13), (1, 13), (1, 3)],
    &[(1, 8), (15, 8)],
];
const FLOAT: &[&[(u8, u8)]] = &[
    &[(1, 11), (1, 2), (12, 2), (12, 5)],
    &[(4, 11), (1, 11)],
    &[(5, 6), (15, 6), (15, 14), (5, 14), (5, 6)],
];
const HANDLE: &[&[(u8, u8)]] = &[&[(5, 13), (13, 5)], &[(9, 13), (13, 9)]];
const LEFT: &[&[(u8, u8)]] = &[&[(9, 4), (5, 8), (9, 12)]];
const RIGHT: &[&[(u8, u8)]] = &[&[(7, 4), (11, 8), (7, 12)]];

impl Settings {
    pub(in crate::settings) fn layout_editor_open(&self) -> bool {
        matches!(self.layouts.dialog, Some(LayoutDialog::Edit(_)))
    }

    pub(in crate::settings) fn layout_editor_heading(&self) -> Option<&'static str> {
        let Some(LayoutDialog::Edit(editor)) = &self.layouts.dialog else {
            return None;
        };
        Some(if editor.original.is_some() {
            "Edit Layout"
        } else {
            "New Layout"
        })
    }

    pub(in crate::settings) fn layout_editor_scroll(&self) -> Option<ScrollHandle> {
        let Some(LayoutDialog::Edit(editor)) = &self.layouts.dialog else {
            return None;
        };
        Some(editor.scroll.clone())
    }

    pub(in crate::settings) fn layout_editor_panel(
        &self,
        width: Pixels,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(LayoutDialog::Edit(editor)) = &self.layouts.dialog else {
            return div();
        };
        let advanced = editor.json.is_some();
        let view_tabs = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .rounded(px(8.))
            .bg(rgb(c.field))
            .p(px(3.))
            .child(self.editor_button(
                "layout-view-form",
                "Layout",
                LayoutControl::ShowJson(false),
                ButtonLook {
                    selected: !advanced,
                    enabled: editor.error.is_none() || !advanced,
                    primary: false,
                },
                c,
                cx,
            ))
            .child(self.editor_button(
                "layout-view-source",
                "JSON",
                LayoutControl::ShowJson(true),
                ButtonLook {
                    selected: advanced,
                    enabled: advanced || editor.error.is_none(),
                    primary: false,
                },
                c,
                cx,
            ));
        let mut page = div().flex().flex_col().gap(px(20.)).w_full().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(19.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if editor.template.name.trim().is_empty() {
                            "Untitled layout".into()
                        } else {
                            editor.template.name.clone()
                        }),
                )
                .child(view_tabs),
        );
        if let Some(source) = &editor.json {
            return page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(Self::heading("Layout JSON"))
                    .child(source.clone()),
            );
        }

        let Some([name, session]) = &editor.fields else {
            return page;
        };
        let names = Self::list_group(c)
            .child(Self::value_row(
                "Layout name",
                div().min_w_0().w(relative(0.55)).child(name.clone()),
            ))
            .child(Self::value_row(
                "Session name",
                div().min_w_0().w(relative(0.55)).child(session.clone()),
            ));
        let names = names.when_some(editor.include_cwd, |names, include| {
            names.child(self.switch_row(
                "layout-capture-directories",
                "Include working directories",
                include,
                LayoutControl::Cwd,
                c,
                cx,
            ))
        });
        let names = Self::section("Session").child(names);
        let wide = width >= px(650.);
        let diagram = self.diagram_panel(editor, wide, c, cx);
        let inspector = self.layout_inspector(editor, c, cx);
        if !wide {
            return page.child(diagram).child(inspector).child(names);
        }
        let main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(14.))
            .child(diagram)
            .child(names);
        page = page.child(
            div()
                .flex()
                .gap(px(20.))
                .items_start()
                .child(main)
                .child(inspector.w(px(246.)).flex_shrink_0()),
        );
        page
    }

    pub(in crate::settings) fn layout_editor_footer(
        &self,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let Some(LayoutDialog::Edit(editor)) = &self.layouts.dialog else {
            return None;
        };
        let error = editor.error.as_ref().or(self.error.as_ref());
        Some(
            div()
                .flex_none()
                .border_t_1()
                .border_color(rgb(c.line))
                .bg(rgb(c.background))
                .px(px(20.))
                .py(px(11.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(error.map(|error| {
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(if c.background < 0x808080 {
                            0xffb4aa
                        } else {
                            0xa62a23
                        }))
                        .child(error.clone())
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.))
                        .child(self.editor_button(
                            "cancel-layout",
                            "Cancel",
                            LayoutControl::Cancel,
                            ButtonLook::default(),
                            c,
                            cx,
                        ))
                        .child(self.editor_button(
                            "save-layout",
                            "Save",
                            LayoutControl::Save,
                            ButtonLook {
                                primary: true,
                                enabled: editor.error.is_none(),
                                ..ButtonLook::default()
                            },
                            c,
                            cx,
                        )),
                ),
        )
    }

    fn diagram_panel(
        &self,
        editor: &LayoutEditor,
        wide: bool,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut tabs = div()
            .id("layout-tab-strip")
            .flex()
            .items_center()
            .gap(px(2.))
            .min_w_0()
            .flex_1()
            .overflow_x_scroll()
            .track_scroll(&editor.diagram.tabs_scroll);
        for (index, _) in editor.template.tabs.iter().enumerate() {
            let current = index == editor.diagram.tab;
            let name = editor.tab_name(index);
            let label = div().truncate().max_w(px(142.)).child(name);
            tabs = tabs.child(
                self.editor_button(
                    format!("diagram-tab-{index}"),
                    label,
                    LayoutControl::Diagram(EditLayout::Tab(index)),
                    ButtonLook {
                        selected: current,
                        ..ButtonLook::default()
                    },
                    c,
                    cx,
                )
                .flex_shrink_0(),
            );
        }
        let toolbar = div()
            .flex()
            .flex_wrap()
            .gap(px(4.))
            .child(self.diagram_button(
                "split-right",
                icon_label(SPLIT_RIGHT, "Split right"),
                EditLayout::Split(SplitDirection::Horizontal),
                editor,
                c,
                cx,
            ))
            .child(self.diagram_button(
                "split-below",
                icon_label(SPLIT_BELOW, "Split below"),
                EditLayout::Split(SplitDirection::Vertical),
                editor,
                c,
                cx,
            ))
            .child(self.diagram_button(
                "add-float",
                icon_label(FLOAT, "Add floating pane"),
                EditLayout::AddFloat,
                editor,
                c,
                cx,
            ));
        let tab = editor.tab();
        let frame = editor.diagram.bounds.clone();
        let mut diagram = div()
            .id("layout-diagram")
            .relative()
            .w_full()
            .h(px(if wide { 288. } else { 252. }))
            .bg(rgb(blend(c.background, c.field, 0.35)))
            .border_1()
            .border_color(rgb(c.line))
            .rounded(px(7.))
            .overflow_hidden()
            .on_mouse_move(cx.listener(|view, event: &gpui::MouseMoveEvent, _, cx| {
                if let Some(LayoutDialog::Edit(editor)) = &mut view.layouts.dialog
                    && editor.diagram.drag.is_some()
                {
                    editor.drag_to(event.position);
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(finish_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(finish_drag))
            .child(
                canvas(move |bounds, _, _| frame.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .inset_0(),
            );
        let root = DiagramNode { editor, colors: c };
        diagram = diagram.child(root.render(&tab.root, [0., 0., 1., 1.], &PanePath::default(), cx));
        for (index, floating) in tab
            .floats
            .iter()
            .enumerate()
            .filter(|(_, layer)| !layer.minimized)
        {
            let path = PanePath {
                layer: Some(index),
                branches: Vec::new(),
            };
            let [x, y, w, h] = floating.bounds;
            let (title, selected) = float_summary(editor, tab, index);
            let header = move_handle(Handle::Move(index), format!("move-float-{index}"), c, cx)
                .top_0()
                .left_0()
                .right_0()
                .h(px(22.))
                .px(px(7.))
                .justify_start()
                .cursor(CursorStyle::OpenHand)
                .child(icon_label(FLOAT, div().truncate().child(title)));
            let resize = move_handle(
                Handle::Resize(index),
                format!("resize-float-{index}"),
                c,
                cx,
            )
            .right_0()
            .bottom_0()
            .size(px(19.))
            .cursor(CursorStyle::ResizeUpLeftDownRight)
            .child(line_icon(HANDLE));
            let strip: f32 = 22. / if wide { 288. } else { 252. };
            let content = [x, y + strip.min(h * 0.5), w, (h - strip).max(h * 0.5)];
            diagram = diagram.child(
                positioned([x, y, w, h]).p(px(2.)).child(
                    div()
                        .id(("diagram-float", index))
                        .size_full()
                        .occlude()
                        .relative()
                        .overflow_hidden()
                        .bg(rgb(c.sidebar))
                        .border_1()
                        .border_color(rgb(if selected { c.accent } else { c.line }))
                        .rounded(px(6.))
                        .shadow_md()
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .top(relative((h - content[3]) / h))
                                .bottom_0()
                                .child(
                                    root.render(&floating.root, content, &path, cx)
                                        .in_layer(content),
                                ),
                        )
                        .child(header)
                        .child(resize),
                ),
            );
        }
        let minimized = tab
            .floats
            .iter()
            .enumerate()
            .filter(|(_, layer)| layer.minimized)
            .map(|(index, _)| {
                let path = PanePath {
                    layer: Some(index),
                    branches: Vec::new(),
                };
                let (name, selected) = float_summary(editor, tab, index);
                self.editor_button(
                    format!("minimized-{index}"),
                    icon_label(FLOAT, format!("{name} (minimized)")),
                    LayoutControl::Diagram(EditLayout::SelectPane(path)),
                    ButtonLook {
                        selected,
                        ..ButtonLook::default()
                    },
                    c,
                    cx,
                )
            })
            .collect::<Vec<_>>();
        div()
            .w_full()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(rgb(c.field))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(rgb(c.line))
                    .px(px(8.))
                    .py(px(7.))
                    .child(tabs)
                    .child(self.diagram_button(
                        "add-tab",
                        icon_label(ADD, "Tab"),
                        EditLayout::AddTab,
                        editor,
                        c,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .px(px(9.))
                    .pt(px(7.))
                    .pb(px(9.))
                    .child(toolbar)
                    .child(diagram)
                    .when(tab.floats.iter().any(|layer| layer.minimized), |group| {
                        group.child(div().flex().flex_wrap().gap(px(4.)).children(minimized))
                    }),
            )
    }

    fn layout_inspector(&self, editor: &LayoutEditor, c: Colors, cx: &mut Context<Self>) -> Div {
        let Some([tab, pane, cwd]) = &editor.selection else {
            return div();
        };
        let startup = editor.diagram.tab == editor.template.active_tab.unwrap_or_default();
        let tab_section = Self::section("Tab").child(
            Self::list_group(c)
                .child(input_row("Name", tab.clone()))
                .child(self.switch_row(
                    "layout-startup-tab",
                    "Startup tab",
                    startup,
                    LayoutControl::Diagram(EditLayout::Startup),
                    c,
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(3.))
                        .p(px(6.))
                        .child(self.diagram_button(
                            "tab-earlier",
                            icon_label(LEFT, "Earlier"),
                            EditLayout::MoveTab(false),
                            editor,
                            c,
                            cx,
                        ))
                        .child(self.diagram_button(
                            "tab-later",
                            icon_label(RIGHT, "Later"),
                            EditLayout::MoveTab(true),
                            editor,
                            c,
                            cx,
                        ))
                        .child(self.diagram_button(
                            "tab-remove",
                            "Remove",
                            EditLayout::RemoveTab,
                            editor,
                            c,
                            cx,
                        )),
                ),
        );
        let mut pane_rows = Self::list_group(c)
            .child(input_row("Name", pane.clone()))
            .child(input_row("Working directory", cwd.clone()));
        if let Some((_, ratio)) = editor.parent_split() {
            pane_rows = pane_rows.child(self.geometry_row(
                "Split ratio",
                "ratio",
                ratio,
                EditLayout::Ratio,
                c,
                cx,
            ));
        }
        if let Some(layer) = editor
            .diagram
            .pane
            .layer
            .map(|index| &editor.tab().floats[index])
        {
            pane_rows = pane_rows.child(self.switch_row(
                "float-start-minimized",
                "Start minimized",
                layer.minimized,
                LayoutControl::Diagram(EditLayout::MinimizeFloat),
                c,
                cx,
            ));
            for (axis, label) in ["Left", "Top", "Width", "Height"].into_iter().enumerate() {
                pane_rows = pane_rows.child(self.geometry_row(
                    label,
                    label,
                    layer.bounds[axis],
                    move |delta| EditLayout::FloatGeometry(axis, delta),
                    c,
                    cx,
                ));
            }
        }
        if editor.can_remove_pane() {
            pane_rows = pane_rows.child(div().p(px(6.)).child(self.diagram_button(
                "pane-remove",
                "Remove pane",
                EditLayout::RemovePane,
                editor,
                c,
                cx,
            )));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(tab_section)
            .child(
                Self::section(if editor.diagram.pane.layer.is_some() {
                    "Floating pane"
                } else {
                    "Pane"
                })
                .child(pane_rows),
            )
    }

    fn geometry_row(
        &self,
        label: &str,
        id: &str,
        value: f32,
        action: impl Fn(f32) -> EditLayout,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let controls = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(self.editor_button(
                format!("geometry-{id}-down"),
                "−",
                LayoutControl::Diagram(action(-0.05)),
                ButtonLook::default(),
                c,
                cx,
            ))
            .child(
                div()
                    .min_w(px(39.))
                    .text_center()
                    .text_size(px(12.))
                    .child(format!("{:.0}%", value * 100.)),
            )
            .child(self.editor_button(
                format!("geometry-{id}-up"),
                "+",
                LayoutControl::Diagram(action(0.05)),
                ButtonLook::default(),
                c,
                cx,
            ));
        Self::value_row(label.to_owned(), controls)
            .min_h(px(39.))
            .px(px(10.))
    }

    fn switch_row(
        &self,
        id: &'static str,
        label: &'static str,
        active: bool,
        control: LayoutControl,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        div()
            .id(id)
            .tab_index(0)
            .px(px(10.))
            .min_h(px(40.))
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(px(7.))
            .focus(move |button| button.border_color(rgb(c.accent)))
            .hover(move |button| button.bg(rgb(c.hover)))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(9.))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.use_layout_control(control.clone(), window, cx)
            }))
            .child(label)
            .child(Self::switch(active, c))
    }

    fn diagram_button(
        &self,
        id: impl Into<SharedString>,
        body: impl IntoElement,
        action: EditLayout,
        editor: &LayoutEditor,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let enabled = editor.can_edit(&action);
        self.editor_button(
            id,
            body,
            LayoutControl::Diagram(action),
            ButtonLook {
                enabled,
                ..ButtonLook::default()
            },
            c,
            cx,
        )
    }

    fn editor_button(
        &self,
        id: impl Into<SharedString>,
        body: impl IntoElement,
        control: LayoutControl,
        look: ButtonLook,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let fill = if !look.enabled {
            c.field
        } else if look.primary {
            c.accent
        } else if look.selected {
            c.selected
        } else {
            c.field
        };
        let ink = if !look.enabled {
            c.muted
        } else if look.primary {
            if c.background < 0x808080 {
                0x141820
            } else {
                0xffffff
            }
        } else {
            c.text
        };
        let over = if look.primary {
            blend(c.accent, c.text, 0.10)
        } else {
            c.hover
        };
        div()
            .id(id.into())
            .rounded(px(6.))
            .px(px(8.))
            .min_h(px(29.))
            .border_1()
            .border_color(gpui::transparent_black())
            .bg(rgb(fill))
            .text_color(rgb(ink))
            .text_size(px(13.))
            .flex()
            .items_center()
            .justify_center()
            .when(look.primary, |button| {
                button
                    .px(px(17.))
                    .min_h(px(34.))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(look.enabled, |button| {
                button
                    .cursor_pointer()
                    .tab_index(0)
                    .hover(move |button| button.bg(rgb(over)))
                    .focus(move |button| {
                        button.border_color(rgb(if look.primary { c.text } else { c.accent }))
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.use_layout_control(control.clone(), window, cx)
                    }))
            })
            .child(body)
    }
}

#[derive(Clone, Copy)]
struct ButtonLook {
    enabled: bool,
    selected: bool,
    primary: bool,
}

impl Default for ButtonLook {
    fn default() -> Self {
        Self {
            enabled: true,
            selected: false,
            primary: false,
        }
    }
}

fn icon_label(icon: &'static [&'static [(u8, u8)]], label: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .child(line_icon(icon))
        .child(label)
}

fn input_row(label: &'static str, field: gpui::Entity<OptionField>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .px(px(10.))
        .py(px(8.))
        .child(div().text_size(px(13.)).child(label))
        .child(field)
}

fn positioned([x, y, w, h]: [f32; 4]) -> Div {
    div()
        .absolute()
        .left(relative(x))
        .top(relative(y))
        .w(relative(w))
        .h(relative(h))
}

fn finish_drag(
    view: &mut Settings,
    event: &gpui::MouseUpEvent,
    _: &mut Window,
    cx: &mut Context<Settings>,
) {
    if let Some(LayoutDialog::Edit(editor)) = &mut view.layouts.dialog
        && editor.diagram.drag.is_some()
    {
        editor.drag_to(event.position);
        editor.diagram.drag = None;
        cx.notify();
    }
}

fn move_handle(
    handle: Handle,
    id: String,
    c: Colors,
    cx: &mut Context<Settings>,
) -> gpui::Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .absolute()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(c.sidebar))
        .text_size(px(11.))
        .text_color(rgb(c.muted))
        .hover(move |bar| bar.bg(rgb(c.hover)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                if let Some(LayoutDialog::Edit(editor)) = &mut view.layouts.dialog {
                    if let Handle::Move(layer) | Handle::Resize(layer) = handle
                        && editor.diagram.pane.layer != Some(layer)
                    {
                        editor.select_first_pane(Some(layer));
                        view.sync_selection_fields(window, cx);
                    }
                    if let Some(LayoutDialog::Edit(editor)) = &mut view.layouts.dialog {
                        editor.start_drag(handle.clone(), event.position);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }),
        )
}

struct DiagramNode<'a> {
    editor: &'a LayoutEditor,
    colors: Colors,
}

impl DiagramNode<'_> {
    fn render(
        &self,
        node: &LayoutNodeTemplate,
        area: [f32; 4],
        path: &PanePath,
        cx: &mut Context<Settings>,
    ) -> DiagramContents {
        let mut children = Vec::new();
        self.collect(node, area, path, &mut children, cx);
        DiagramContents(children)
    }

    fn collect(
        &self,
        node: &LayoutNodeTemplate,
        rect: [f32; 4],
        path: &PanePath,
        out: &mut Vec<([f32; 4], AnyElement)>,
        cx: &mut Context<Settings>,
    ) {
        let c = self.colors;
        match node {
            LayoutNodeTemplate::Pane(pane) => {
                out.push((rect, self.pane(path, pane, cx).into_any_element()))
            }
            LayoutNodeTemplate::Split {
                direction,
                ratio,
                before,
                after,
            } => {
                let [first, second] = split_rect(rect, *direction, *ratio);
                self.collect(before, first, &path.child(false), out, cx);
                self.collect(after, second, &path.child(true), out, cx);
                let [x, y, w, h] = second;
                let horizontal = *direction == SplitDirection::Horizontal;
                let handle = move_handle(
                    Handle::Split(path.clone(), rect, *direction),
                    format!("split-handle-{}", path.id()),
                    c,
                    cx,
                )
                .when(horizontal, |bar| {
                    bar.top_0()
                        .bottom_0()
                        .left(px(-5.))
                        .w(px(10.))
                        .cursor(CursorStyle::ResizeColumn)
                })
                .when(!horizontal, |bar| {
                    bar.left_0()
                        .right_0()
                        .top(px(-5.))
                        .h(px(10.))
                        .cursor(CursorStyle::ResizeRow)
                })
                .bg(gpui::transparent_black())
                .child(
                    div()
                        .rounded_full()
                        .bg(rgb(c.line))
                        .when(horizontal, |grip| grip.w(px(2.)).h(px(19.)))
                        .when(!horizontal, |grip| grip.w(px(19.)).h(px(2.))),
                );
                out.push((
                    [
                        x,
                        y,
                        if horizontal { 0. } else { w },
                        if horizontal { h } else { 0. },
                    ],
                    div()
                        .size_full()
                        .relative()
                        .child(handle)
                        .into_any_element(),
                ));
            }
        }
    }

    fn pane(&self, path: &PanePath, pane: &PaneTemplate, cx: &mut Context<Settings>) -> Div {
        let active = *path == self.editor.diagram.pane;
        let c = self.colors;
        let action = LayoutControl::Diagram(EditLayout::SelectPane(path.clone()));
        let bg = if active {
            blend(c.field, c.accent, 0.12)
        } else {
            c.field
        };
        let line = if active { c.accent } else { c.line };
        div().size_full().p(px(3.)).child(
            div()
                .id(SharedString::from(path.id()))
                .tab_index(0)
                .size_full()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .rounded(px(5.))
                .border_1()
                .border_color(rgb(line))
                .bg(rgb(bg))
                .hover(move |pane| pane.bg(rgb(blend(bg, c.hover, 0.55))))
                .focus(move |pane| pane.border_color(rgb(c.accent)))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.use_layout_control(action.clone(), window, cx);
                    cx.stop_propagation();
                }))
                .when(
                    path.layer.is_none() || !path.branches.is_empty(),
                    |pane_box| {
                        pane_box.child(
                            div()
                                .h(px(30.))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .px(px(8.))
                                .text_color(rgb(if active { c.text } else { c.muted }))
                                .text_size(px(12.))
                                .child(line_icon(TERM))
                                .child(div().truncate().child(self.editor.pane_name(path, pane))),
                        )
                    },
                ),
        )
    }
}

struct DiagramContents(Vec<([f32; 4], AnyElement)>);

impl DiagramContents {
    fn in_layer(self, [x, y, w, h]: [f32; 4]) -> Div {
        div()
            .size_full()
            .relative()
            .children(
                self.0
                    .into_iter()
                    .map(move |([left, top, width, height], child)| {
                        positioned([(left - x) / w, (top - y) / h, width / w, height / h])
                            .child(child)
                    }),
            )
    }
}

impl IntoElement for DiagramContents {
    type Element = Div;
    fn into_element(self) -> Div {
        self.in_layer([0., 0., 1., 1.])
    }
}

fn float_summary(editor: &LayoutEditor, tab: &TabTemplate, index: usize) -> (String, bool) {
    let name = match &tab.floats[index].root {
        LayoutNodeTemplate::Pane(pane) => {
            pane.label.clone().unwrap_or_else(|| "Floating pane".into())
        }
        _ => "Floating window".into(),
    };
    (name, editor.diagram.pane.layer == Some(index))
}

pub(super) fn diagram_controls(editor: &LayoutEditor) -> Vec<(String, LayoutControl)> {
    use EditLayout::*;
    let mut items = Vec::new();
    let mut add = |label: String, action: EditLayout| {
        if editor.can_edit(&action) {
            items.push((label, LayoutControl::Diagram(action)));
        }
    };
    for (index, _) in editor.template.tabs.iter().enumerate() {
        add(format!("Select tab {}", editor.tab_name(index)), Tab(index));
    }
    for (label, action) in [
        ("Add tab", AddTab),
        ("Move tab earlier", MoveTab(false)),
        ("Move tab later", MoveTab(true)),
        ("Remove tab", RemoveTab),
        ("Set startup tab", Startup),
        ("Split right", Split(SplitDirection::Horizontal)),
        ("Split below", Split(SplitDirection::Vertical)),
        ("Add floating pane", AddFloat),
        ("Remove pane", RemovePane),
    ] {
        add(label.into(), action);
    }
    let tab = editor.tab();
    let mut leaves = Vec::new();
    accessible_panes(editor, &tab.root, &PanePath::default(), &mut leaves);
    for (index, layer) in tab.floats.iter().enumerate() {
        accessible_panes(
            editor,
            &layer.root,
            &PanePath {
                layer: Some(index),
                branches: Vec::new(),
            },
            &mut leaves,
        );
    }
    for (name, path) in leaves {
        add(format!("Select pane {name}"), SelectPane(path));
    }
    if editor.parent_split().is_some() {
        add("Decrease split ratio".into(), Ratio(-0.05));
        add("Increase split ratio".into(), Ratio(0.05));
    }
    if editor.diagram.pane.layer.is_some() {
        add("Start minimized".into(), MinimizeFloat);
        for (axis, label) in ["left", "top", "width", "height"].into_iter().enumerate() {
            add(
                format!("Decrease float {label}"),
                FloatGeometry(axis, -0.05),
            );
            add(format!("Increase float {label}"), FloatGeometry(axis, 0.05));
        }
    }
    items
}

fn accessible_panes(
    editor: &LayoutEditor,
    node: &LayoutNodeTemplate,
    path: &PanePath,
    out: &mut Vec<(String, PanePath)>,
) {
    match node {
        LayoutNodeTemplate::Pane(pane) => out.push((editor.pane_name(path, pane), path.clone())),
        LayoutNodeTemplate::Split { before, after, .. } => {
            accessible_panes(editor, before, &path.child(false), out);
            accessible_panes(editor, after, &path.child(true), out);
        }
    }
}
