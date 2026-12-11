use super::*;
use crate::workspace::workspace_ui::{SEARCH, hint, line_icon};

type Strokes = &'static [&'static [(u8, u8)]];

const INTERFACE: Strokes = &[
    &[(1, 2), (15, 2), (15, 12), (1, 12), (1, 2)],
    &[(1, 5), (15, 5)],
    &[(5, 5), (5, 12)],
    &[(8, 12), (8, 15)],
    &[(5, 15), (11, 15)],
];
const GENERAL: Strokes = &[
    &[(1, 4), (4, 4)],
    &[(4, 2), (7, 2), (7, 6), (4, 6), (4, 2)],
    &[(7, 4), (15, 4)],
    &[(1, 11), (9, 11)],
    &[(9, 9), (12, 9), (12, 13), (9, 13), (9, 9)],
    &[(12, 11), (15, 11)],
];
const THEMES: Strokes = &[
    &[(6, 9), (12, 2), (14, 2), (14, 4), (8, 11), (6, 9)],
    &[
        (7, 9),
        (5, 8),
        (3, 9),
        (2, 12),
        (1, 14),
        (5, 14),
        (7, 13),
        (8, 11),
    ],
];
const TERMINAL: Strokes = &[
    &[(1, 2), (15, 2), (15, 14), (1, 14), (1, 2)],
    &[(4, 5), (7, 8), (4, 11)],
    &[(8, 11), (12, 11)],
];
const SHORTCUTS: Strokes = &[
    &[(1, 3), (15, 3), (15, 13), (1, 13), (1, 3)],
    &[(4, 6), (5, 6)],
    &[(8, 6), (9, 6)],
    &[(12, 6), (13, 6)],
    &[(4, 10), (12, 10)],
];
const LAYOUTS: Strokes = &[
    &[(1, 2), (15, 2), (15, 14), (1, 14), (1, 2)],
    &[(6, 2), (6, 14)],
    &[(6, 8), (15, 8)],
];
const NOTIFICATIONS: Strokes = &[
    &[
        (2, 11),
        (4, 8),
        (4, 6),
        (5, 3),
        (7, 2),
        (9, 2),
        (11, 3),
        (12, 6),
        (12, 8),
        (14, 11),
        (14, 12),
        (2, 12),
        (2, 11),
    ],
    &[(6, 14), (7, 15), (9, 15), (10, 14)],
];
const HOSTS: Strokes = &[
    &[(1, 1), (12, 1), (12, 9), (1, 9), (1, 1)],
    &[(4, 12), (6, 12), (6, 9)],
    &[(12, 6), (15, 6), (15, 14), (7, 14), (7, 9)],
];
const SERVER: Strokes = &[
    &[(1, 2), (15, 2), (15, 14), (1, 14), (1, 2)],
    &[(1, 8), (15, 8)],
    &[(4, 5), (5, 5)],
    &[(4, 11), (5, 11)],
];
const DEVELOPER: Strokes = &[
    &[(5, 4), (1, 8), (5, 12)],
    &[(11, 4), (15, 8), (11, 12)],
    &[(9, 2), (7, 14)],
];
const PLUGINS: Strokes = &[
    &[(4, 2), (12, 2), (12, 10), (4, 10), (4, 2)],
    &[(6, 2), (6, 0)],
    &[(10, 2), (10, 0)],
    &[(8, 10), (8, 15)],
];
const INTEGRATIONS: Strokes = &[
    &[(2, 5), (14, 5), (14, 14), (2, 14), (2, 5)],
    &[(8, 5), (8, 1)],
    &[(5, 8), (5, 9)],
    &[(11, 8), (11, 9)],
    &[(6, 12), (10, 12)],
];
const BACK: Strokes = &[&[(11, 2), (5, 8), (11, 14)]];
pub(super) fn pages() -> [(Page, Strokes, bool); 13] {
    [
        (Page::Interface, INTERFACE, false),
        (Page::Section("general"), GENERAL, false),
        (Page::Appearance, THEMES, true),
        (Page::Terminal, TERMINAL, false),
        (Page::Shortcuts, SHORTCUTS, false),
        (Page::Layouts, LAYOUTS, false),
        (Page::CustomActions, SHORTCUTS, false),
        (Page::Section("notifications"), NOTIFICATIONS, true),
        (Page::Section("remote_hosts"), HOSTS, false),
        (Page::Section("server"), SERVER, false),
        (Page::Plugins, PLUGINS, true),
        (Page::Section("integrations"), INTEGRATIONS, false),
        (Page::Section("developer"), DEVELOPER, false),
    ]
}

fn header_drag_area() -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(gpui::MouseButton::Left, |event, window, _| {
            if event.click_count == 2 {
                window.zoom_window();
            } else {
                window.start_window_move();
            }
        })
}

impl Settings {
    pub(super) fn navigation_sidebar(
        &self,
        width: gpui::Pixels,
        compact: bool,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let filtering = self.search.as_ref().is_some_and(search::Search::filtering);
        let mut categories = div()
            .id(if filtering {
                "settings-search-results"
            } else {
                "settings-categories"
            })
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .px(px(6.))
            .pt(px(4.))
            .pb(px(8.));
        if filtering {
            let results = self.settings_search_results(prefs, cx);
            categories = categories
                .when(results.is_empty(), |list| {
                    list.child(
                        div()
                            .p(px(10.))
                            .text_color(rgb(c.muted))
                            .child("No matching settings"),
                    )
                })
                .children(results.into_iter().enumerate().map(|(index, result)| {
                    Self::list_button_style(
                        format!("settings-result-{index}"),
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .min_w_0()
                            .gap(px(2.))
                            .child(result.title.clone())
                            .when(result.row.is_some(), |row| {
                                row.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(c.muted))
                                        .child(result.page.title()),
                                )
                            }),
                        c,
                    )
                    .tab_index(0)
                    .py(px(7.))
                    .px(px(9.))
                    .rounded(px(7.))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_search_match(result.clone(), window, cx)
                    }))
                }));
        } else {
            for (page, icon, divider) in pages() {
                let name = page.title();
                let selected = self.page.navigation_group() == page.navigation_group();
                if divider {
                    categories = categories.child(div().h(px(1.)).my(px(6.)).bg(rgb(c.line)));
                }
                categories = categories.child(
                    div()
                        .id(name)
                        .tab_index(0)
                        .w_full()
                        .h(px(42.))
                        .my(px(1.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .when(compact, |row| row.justify_center())
                        .when(!compact, |row| row.px(px(12.)))
                        .when(selected, |row| row.bg(rgb(c.selected)))
                        .hover(move |row| row.bg(rgb(if selected { c.selected } else { c.hover })))
                        .focus(move |row| row.border_color(rgb(c.accent)))
                        .cursor_pointer()
                        .when(compact, |row| {
                            row.tooltip(move |window, cx| hint(name, window, cx))
                        })
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if page == Page::Layouts && view.layout_editor_open() {
                                view.dismiss_layout_dialog(window, cx);
                            } else {
                                view.show(page, cx);
                            }
                        }))
                        .child(line_icon(icon))
                        .when(!compact, |row| row.child(name)),
                );
            }
        }
        let searching = self.search.is_some();
        div()
            .w(width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(rgb(c.sidebar))
            .border_r_1()
            .border_color(rgb(c.line))
            .child(
                div()
                    .relative()
                    .h(px(44.))
                    .flex_shrink_0()
                    .child(header_drag_area().size_full().when(!compact, |header| {
                        header
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(15.))
                            .child("Settings")
                    }))
                    .child(
                        div()
                            .id("settings-search")
                            .absolute()
                            .occlude()
                            .left(px(if compact { 11. } else { 6. }))
                            .top(px(5.))
                            .size(px(34.))
                            .tab_index(0)
                            .rounded(px(8.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .when(searching, |s| s.bg(rgb(c.selected)))
                            .hover(move |s| s.bg(rgb(c.hover)))
                            .focus(move |s| s.border_color(rgb(c.accent)))
                            .tooltip(move |window, cx| hint("Search Settings", window, cx))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if searching {
                                    view.close_settings_search(window, cx);
                                } else {
                                    view.focus_settings_search(window, cx);
                                }
                            }))
                            .child(line_icon(SEARCH)),
                    ),
            )
            .children(self.search_input(c, cx))
            .child(categories)
    }

    pub(super) fn settings_titlebar(
        &self,
        c: Colors,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let back =
            self.layout_editor_open() || self.page.parent().is_some() && !self.history.is_empty();
        let controls = matches!(
            window.window_decorations(),
            gpui::Decorations::Client { .. }
        ) && !window.is_fullscreen();
        let reserved = if controls {
            110.
        } else if back {
            44.
        } else {
            12.
        };
        div()
            .relative()
            .h(px(44.))
            .w_full()
            .flex_shrink_0()
            .child(
                header_drag_area().size_full().px(px(reserved)).child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(15.))
                        .child(
                            self.layout_editor_heading()
                                .unwrap_or_else(|| self.page.title()),
                        ),
                ),
            )
            .when(back, |bar| {
                bar.child(
                    div()
                        .id("settings-back")
                        .absolute()
                        .occlude()
                        .left(px(6.))
                        .top(px(5.))
                        .size(px(34.))
                        .tab_index(0)
                        .rounded(px(8.))
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgb(c.hover)))
                        .focus(move |s| s.border_color(rgb(c.accent)))
                        .tooltip(|window, cx| hint("Back", window, cx))
                        .on_click(cx.listener(|view, _, window, cx| view.go_back(window, cx)))
                        .child(line_icon(BACK)),
                )
            })
            .when(controls, |bar| {
                bar.child(
                    div()
                        .absolute()
                        .occlude()
                        .right(px(8.))
                        .top_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .child(crate::workspace::workspace_ui::window_controls(
                            window, c.text, c.hover,
                        )),
                )
            })
    }
}
