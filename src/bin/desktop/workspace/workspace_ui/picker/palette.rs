use super::navigation::{Filter, Navigator, Row, Scope, Section, Selection};
use super::projects::ProjectRow;
use super::{Picker, Sheet, WorkspaceUi, commands::CommandRow};
use crate::presentation::{Chrome, hint, line_icon, sidebar_icon};
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, relative, rgb,
};
use rex_commands::Builtin;
use rex_config::theme::blend;
use serde_json::Value;

impl Section {
    fn label(self) -> &'static str {
        match self {
            Self::Sessions => "Sessions",
            Self::Tabs => "Tabs",
            Self::Panes => "Tabs & Panes",
            Self::Projects => "Projects",
            Self::Work => "Work",
            Self::Commands => "Commands",
            Self::Settings => "Settings",
            Self::Blocked => "Blocked",
            Self::Error => "Error",
            Self::Working => "Working",
            Self::Done => "Done",
            Self::OtherActivity => "Other Activity",
        }
    }

    fn icon(self) -> gpui::AnyElement {
        match self {
            Self::Sessions => line_icon(&[
                &[(4, 2), (15, 2), (15, 11)],
                &[(1, 5), (12, 5), (12, 14), (1, 14), (1, 5)],
            ]),
            Self::Tabs | Self::Panes => sidebar_icon(false),
            Self::Projects => {
                line_icon(&[&[(1, 4), (6, 4), (8, 6), (15, 6), (15, 13), (1, 13), (1, 4)]])
            }
            Self::Blocked | Self::Error | Self::Working | Self::Done | Self::OtherActivity => {
                line_icon(&[&[(1, 8), (4, 8), (6, 4), (9, 12), (11, 8), (15, 8)]])
            }
            _ => line_icon(&[&[(3, 4), (7, 8), (3, 12)], &[(9, 12), (14, 12)]]),
        }
    }
}

pub(super) fn is_navigation(kind: &Sheet) -> bool {
    matches!(
        kind,
        Sheet::Sessions(_) | Sheet::SessionMenu { .. } | Sheet::Navigate(_) | Sheet::ActivityFilter
    )
}

pub(super) fn section(row: &CommandRow) -> Section {
    let action = row.selection.id();
    if action.starts_with("client.setting.")
        || action.starts_with("client.theme.")
        || action == "client.settings"
    {
        return Section::Settings;
    }
    if [
        "pane.",
        "session.",
        "layout.",
        "tab.",
        "terminal.",
        "block.",
    ]
    .iter()
    .any(|prefix| action.starts_with(prefix))
        || action == crate::config::custom_actions::ACTION
    {
        return Section::Work;
    }
    Section::Commands
}

const COMMAND_ROW_HEIGHT: f32 = 35.;

const MAX_LIST_HEIGHT: f32 = 333.;

pub(super) fn needs_virtual_list(choices: usize) -> bool {
    // Short lists size the menu to their rows and section headings.
    choices as f32 * COMMAND_ROW_HEIGHT >= MAX_LIST_HEIGHT
}

fn grouped_option(
    i: usize,
    heading: Option<gpui::AnyElement>,
    option: impl IntoElement,
    c: Chrome,
) -> gpui::Div {
    div()
        .when_some(heading, |group, heading| {
            group.child(
                div()
                    .pt(px(if i == 0 { 5. } else { 12. }))
                    .pb(px(4.))
                    .px(px(10.))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(c.muted))
                    .child(heading),
            )
        })
        .child(option)
}

fn keycap(key: &'static str, c: Chrome) -> gpui::Div {
    div()
        .h(px(19.))
        .min_w(px(22.))
        .px(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(c.line))
        .font_weight(FontWeight::MEDIUM)
        .child(key)
}

impl WorkspaceUi {
    pub(super) fn filter_navigation(picker: &mut Picker, next: Filter) {
        let Sheet::Navigate(Navigator {
            scope: Scope::Browse { filter, projects },
            ..
        }) = &mut picker.kind
        else {
            return;
        };
        *filter = next;
        projects.filter_changed();
        picker.scroll.scroll_to_top_of_item(0);
    }

    pub(super) fn palette_view(
        &self,
        picker: &Picker,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let command = matches!(picker.kind, Sheet::Commands(_));
        let session_menu = matches!(picker.kind, Sheet::SessionMenu { .. });
        let active_filter = match &picker.kind {
            Sheet::Navigate(nav) => nav.filter(),
            _ => None,
        };
        let selection = blend(c.panel, c.accent, if c.dark { 0.26 } else { 0.20 });
        let hint = match picker.kind {
            Sheet::Commands(_) => "Search commands…",
            Sheet::Sessions(_) => "Find sessions or projects…",
            Sheet::SessionMenu { .. } => "Find sessions…",
            Sheet::Navigate(_) if active_filter.is_none() => "Find tabs and panes…",
            Sheet::ActivityFilter => "Filter tabs…",
            _ => "Search sessions, tabs, panes, and activity…",
        };
        let field = div()
            .h(px(39.))
            .flex_shrink_0()
            .mx(px(8.))
            .mt(px(8.))
            .mb(px(4.))
            .px(px(10.))
            .gap(px(9.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(rgb(blend(
                c.panel,
                c.text,
                if c.dark { 0.08 } else { 0.055 },
            )))
            .child(div().text_color(rgb(c.muted)).child(line_icon(&[
                &[
                    (3, 2),
                    (8, 2),
                    (11, 5),
                    (11, 9),
                    (8, 12),
                    (3, 12),
                    (1, 9),
                    (1, 5),
                    (3, 2),
                ],
                &[(10, 11), (15, 15)],
            ])))
            .child(self.picker_text_field(hint, None, c, cx))
            .when(!picker.field.text().is_empty(), |field| {
                field.child(
                    div()
                        .id("palette-clear")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(25.))
                        .flex_shrink_0()
                        .rounded(px(6.))
                        .text_color(rgb(c.muted))
                        .cursor_pointer()
                        .hover(move |button| button.bg(rgb(c.hover)).text_color(rgb(c.text)))
                        .child(line_icon(&[&[(4, 4), (12, 12)], &[(12, 4), (4, 12)]]))
                        .tooltip(|window, cx| crate::presentation::hint("Clear search", window, cx))
                        .on_click(cx.listener(|ui, _, window, cx| {
                            if let Some(field) = ui.picker.as_mut().and_then(Picker::editable_field)
                            {
                                field.set_text(String::new());
                                ui.picker_edited(true, window, cx);
                            }
                        })),
                )
            });
        let mut menu = div()
            .id("picker-menu")
            .w(px(if session_menu { 342. } else { 544. }))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .rounded(px(13.))
            .bg(rgb(c.panel))
            .border_1()
            .border_color(rgb(c.line))
            .shadow_lg()
            .overflow_hidden()
            .text_color(rgb(c.text))
            .occlude()
            .on_mouse_down_out(cx.listener(|ui, _, window, cx| ui.close_sheet(window, cx)))
            .child(field);
        if let Some(active_filter) = active_filter {
            let mut filters = div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(3.));
            for (i, (filter, name)) in Filter::OPTIONS.into_iter().enumerate() {
                let active = active_filter == filter;
                filters = filters.child(
                    div()
                        .id(("navigation-filter", i))
                        .flex()
                        .items_center()
                        .h(px(27.))
                        .rounded(px(6.))
                        .px(px(9.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .text_color(rgb(if active { c.text } else { c.muted }))
                        .when(active, |tab| tab.bg(rgb(selection)))
                        .when(!active, |tab| tab.hover(move |tab| tab.bg(rgb(c.hover))))
                        .cursor_pointer()
                        .child(name)
                        .on_click(cx.listener(move |ui, _, _, cx| {
                            if let Some(picker) = &mut ui.picker {
                                Self::filter_navigation(picker, filter);
                                cx.notify();
                            }
                        })),
                );
            }
            menu = menu.child(filters);
        }
        if let Some(projects) = picker.kind.projects() {
            if let Some(notice) = projects.notice(self.project_hosts()) {
                menu = menu.child(div().px_3().py_1().text_color(rgb(c.muted)).child(notice));
            }
            if projects.busy() {
                menu = menu.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_color(rgb(c.muted))
                        .child("Updating projects…"),
                );
            }
        }
        let list = if let Sheet::Commands(palette) = &picker.kind {
            let rows = self.command_rows(cx);
            if needs_virtual_list(rows.len()) {
                self.command_list(rows, &palette.scroll, picker.id, c, cx)
            } else {
                let mut list = choice_list(picker, rows.is_empty(), c);
                let shortcuts = self.connection.session.keys.command_shortcuts();
                let selected = picker.chosen.min(rows.len().saturating_sub(1));
                let mut previous = None;
                for (i, row) in rows.iter().enumerate() {
                    let group = section(row);
                    let heading = (previous != Some(group))
                        .then(|| div().child(group.label()).into_any_element());
                    previous = Some(group);
                    let shortcut = row.selection.shortcut(&shortcuts);
                    let option = self.palette_option(picker, row, (i, selected), c, shortcut, cx);
                    list = list.child(grouped_option(i, heading, option, c));
                }
                list.into_any_element()
            }
        } else {
            let rows = self.navigation_rows(picker, cx);
            self.palette_list(picker, rows, c, cx)
        };
        let footer = div()
            .border_t_1()
            .border_color(rgb(blend(c.panel, c.line, 0.66)))
            .flex_shrink_0()
            .px(px(12.))
            .h(px(34.))
            .gap(px(12.))
            .flex()
            .items_center()
            .justify_end()
            .text_color(rgb(c.muted))
            .text_size(px(11.))
            .when(active_filter.is_some(), |footer| {
                footer.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child("Filter")
                        .child(keycap("Tab", c)),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(if command { "Run" } else { "Open" })
                    .child(keycap("Enter", c)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child("Close")
                    .child(keycap("Esc", c)),
            );
        let menu = menu
            .child(list)
            .when(!session_menu, |menu| menu.child(footer));
        if let Sheet::SessionMenu { anchor, .. } = picker.kind {
            return div()
                .absolute()
                .inset_0()
                .child(anchor.wrap(menu))
                .into_any_element();
        }
        div()
            .absolute()
            .inset_0()
            .pt(px(48.))
            .pb(px(12.))
            .px(px(10.))
            .flex()
            .flex_col()
            .items_center()
            .child(menu)
            .into_any_element()
    }

    fn palette_list(
        &self,
        picker: &Picker,
        rows: Vec<Row>,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut list = choice_list(picker, rows.is_empty(), c);
        let shortcuts = matches!(picker.kind, Sheet::SessionMenu { .. } | Sheet::Sessions(_))
            .then(|| self.connection.session.keys.command_shortcuts());
        let mut session_labels = shortcuts
            .as_ref()
            .filter(|_| matches!(picker.kind, Sheet::Sessions(_)))
            .map(|keys| keys.session_labels());
        let mut previous = None;
        let selected = picker
            .kind
            .projects()
            .map_or(picker.chosen, |list| list.chosen)
            .min(rows.len().saturating_sub(1));
        for (i, row) in rows.into_iter().enumerate() {
            let group = (row.section, row.heading.as_ref().map(|host| host.id));
            let heading = (previous != Some(group)).then(|| {
                if let Some(host) = &row.heading {
                    self.session_menu_heading(host, c, cx).into_any_element()
                } else {
                    div().child(row.section.label()).into_any_element()
                }
            });
            previous = Some(group);
            let shortcut = match &row.selection {
                Selection::Builtin(builtin) => shortcuts
                    .as_ref()
                    .and_then(|keys| keys.label(builtin.id(), &Value::Null)),
                Selection::Session { id, .. } => session_labels
                    .as_mut()
                    .and_then(|labels| labels.remove(id.as_str())),
                _ => None,
            };
            let option = self.navigation_option(picker, row, (i, selected), c, shortcut, cx);
            list = list.child(grouped_option(i, heading, option, c));
        }
        list.into_any_element()
    }

    fn command_list(
        &self,
        rows: Vec<CommandRow>,
        scroll: &gpui::ListState,
        id: uuid::Uuid,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if scroll.item_count() != rows.len() {
            scroll.reset(rows.len());
        }
        let shortcuts = self.connection.session.keys.command_shortcuts();
        let labels: Vec<_> = rows
            .iter()
            .map(|row| row.selection.shortcut(&shortcuts))
            .collect();
        gpui::list(
            scroll.clone(),
            cx.processor(move |ui, i: usize, _, cx| {
                let Some(picker) = ui.picker.as_ref().filter(|p| p.id == id) else {
                    return div().into_any_element();
                };
                let group = section(&rows[i]);
                let heading = (i == 0 || section(&rows[i - 1]) != group)
                    .then(|| div().child(group.label()).into_any_element());
                let option = ui.palette_option(
                    picker,
                    &rows[i],
                    (i, picker.chosen.min(rows.len() - 1)),
                    c,
                    labels[i].clone(),
                    cx,
                );
                grouped_option(i, heading, option, c)
                    .px(px(8.))
                    .into_any_element()
            }),
        )
        .w_full()
        .h(px(MAX_LIST_HEIGHT))
        .min_h_0()
        .pb(px(5.))
        .into_any_element()
    }

    fn palette_option(
        &self,
        picker: &Picker,
        row: &CommandRow,
        (i, selected): (usize, usize),
        c: Chrome,
        shortcut: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let option = option_row(i, selected, false, c)
            .when(
                row.disabled.is_some() || !self.can_choose_command(&row.selection),
                |row| row.opacity(0.5),
            )
            .when(row.checked, |item| {
                item.child(div().text_color(rgb(c.accent)).child(line_icon(&[&[
                    (2, 8),
                    (6, 12),
                    (14, 3),
                ]])))
            })
            .child(option_text(row.title.clone(), None, c.muted))
            .when_some(row.disabled.clone(), |item, reason| {
                item.child(
                    div()
                        .max_w(relative(0.42))
                        .truncate()
                        .text_size(px(11.))
                        .child(reason.clone()),
                )
                .tooltip(move |window, cx| hint(reason.clone(), window, cx))
            })
            .when_some(shortcut, |item, label| item.child(key_label(label, c)));
        let id = picker.id;
        let selection = row.selection.clone();
        option.on_click(cx.listener(move |ui, _, window, cx| {
            if ui.picker.as_ref().is_some_and(|p| p.id == id)
                && let Some((_, current)) = selection.resolve(ui.command_rows(cx))
            {
                ui.choose_command(current, window, cx);
            }
        }))
    }

    fn navigation_option(
        &self,
        picker: &Picker,
        row: Row,
        (i, selected): (usize, usize),
        c: Chrome,
        shortcut: Option<String>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let muted = if i == selected {
            blend(c.muted, c.text, 0.42)
        } else {
            c.muted
        };
        let section = row.section;
        let status = row.status.as_deref();
        let color = status.map_or(c.muted, |state| {
            super::super::activity::status_color(state, c)
        });
        let icon = if row.current {
            line_icon(&[&[(2, 8), (6, 12), (14, 3)]])
        } else if matches!(
            row.selection,
            Selection::Builtin(Builtin::SessionNew) | Selection::NewOnHost(_)
        ) {
            line_icon(&[&[(3, 8), (13, 8)], &[(8, 3), (8, 13)]])
        } else {
            section.icon()
        };
        let mut option = option_row(i, selected, row.detail.is_some(), c).child(
            div()
                .text_color(rgb(if row.current { c.text } else { color }))
                .child(icon),
        );
        if let Selection::Session { host, id } = &row.selection
            && host.is_none_or(|id| id == self.connection.identity.id)
        {
            let title = row
                .heading
                .as_ref()
                .map(|host| format!("{} · {}", row.title, host.name));
            option = self.draggable_session(
                option,
                id,
                title.as_deref().unwrap_or(&row.title),
                picker.origin,
                cx,
            );
        }
        if let Selection::Project(ProjectRow::Open { context, .. }) = &row.selection {
            let context = context.clone();
            option = option
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(row.title))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(rgb(muted))
                                .child(row.detail.unwrap_or_default()),
                        ),
                )
                .tooltip(move |window, cx| hint(context.clone(), window, cx));
        } else {
            option = option.child(option_text(row.title, row.detail, muted));
        }
        let option = option
            .when_some(shortcut, |item, label| item.child(key_label(label, c)))
            .when_some(row.badge, |item, badge| {
                let needs_attention = matches!(section, Section::Blocked | Section::Error);
                item.child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(if needs_attention { c.text } else { muted }))
                        .text_size(px(11.))
                        .when(needs_attention, |pill| {
                            pill.px(px(5.))
                                .py(px(2.))
                                .rounded(px(5.))
                                .bg(rgb(blend(c.panel, color, 0.21)))
                        })
                        .child(badge),
                )
            });
        let selection = row.selection;
        option.on_click(cx.listener(move |ui, _, window, cx| {
            ui.choose_navigation(selection.clone(), window, cx);
        }))
    }
}

fn choice_list(picker: &Picker, empty: bool, c: Chrome) -> gpui::Stateful<gpui::Div> {
    let mut list = div()
        .id("choices")
        .track_scroll(&picker.scroll)
        .min_h_0()
        .max_h(px(MAX_LIST_HEIGHT))
        .overflow_y_scroll()
        .px(px(8.))
        .pb(px(5.));
    if empty {
        let message = if !picker.field.text().is_empty() {
            "No matches"
        } else if matches!(&picker.kind, Sheet::Navigate(nav) if nav.filter() == Some(Filter::Activity))
        {
            "No recent activity"
        } else {
            "Nothing to show"
        };
        list = list.child(
            div()
                .px(px(10.))
                .py(px(15.))
                .text_color(rgb(c.muted))
                .child(message),
        );
    }
    list
}

fn option_text(title: String, detail: Option<String>, muted: u32) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .child(title),
        )
        .when_some(detail, |text, detail| {
            text.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(muted))
                    .truncate()
                    .child(detail),
            )
        })
}

fn key_label(shortcut: String, c: Chrome) -> gpui::Div {
    div()
        .min_w_0()
        .max_w(relative(0.48))
        .truncate()
        .rounded(px(4.))
        .px(px(5.))
        .py(px(2.))
        .bg(rgb(blend(c.panel, c.text, 0.075)))
        .text_color(rgb(c.text))
        .text_size(px(11.))
        .child(shortcut)
}

fn option_row(i: usize, selected: usize, tall: bool, c: Chrome) -> gpui::Stateful<gpui::Div> {
    let selection = blend(c.panel, c.accent, if c.dark { 0.26 } else { 0.20 });
    div()
        .id(("choice", i))
        .w_full()
        .h(px(if tall { 43. } else { COMMAND_ROW_HEIGHT }))
        .rounded(px(7.))
        .px(px(9.))
        .flex()
        .gap(px(8.))
        .items_center()
        .cursor_pointer()
        .border_1()
        .border_color(gpui::transparent_black())
        .when(i == selected, |item| {
            item.bg(rgb(selection))
                .border_color(rgb(blend(c.panel, c.accent, 0.53)))
        })
        .when(i != selected, |item| {
            item.hover(move |item| item.bg(rgb(c.hover)))
        })
}
