use super::*;
use crate::workspace_ui::chrome::{blend, line_icon};
use gpui::FontWeight;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum NavigationFilter {
    #[default]
    All,
    Sessions,
    Panes,
    Activity,
}

impl NavigationFilter {
    const OPTIONS: [(Self, &str); 4] = [
        (Self::All, "All"),
        (Self::Sessions, "Sessions"),
        (Self::Panes, "Tabs & Panes"),
        (Self::Activity, "Activity"),
    ];

    pub(super) fn includes(self, section: Section) -> bool {
        match self {
            Self::All => true,
            Self::Sessions => matches!(section, Section::Sessions | Section::Projects),
            Self::Panes => section == Section::Panes,
            Self::Activity => section >= Section::Blocked,
        }
    }

    pub(super) fn next(self, reverse: bool) -> Self {
        let index = Self::OPTIONS.iter().position(|(filter, _)| *filter == self);
        Self::OPTIONS
            [cycle(index.unwrap_or_default(), Self::OPTIONS.len(), reverse).unwrap_or_default()]
        .0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Section {
    Sessions,
    Tabs,
    Panes,
    Projects,
    Work,
    Commands,
    Settings,
    Blocked,
    Error,
    Working,
    Done,
    OtherActivity,
}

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
            Self::Tabs | Self::Panes => crate::workspace_ui::chrome::sidebar_icon(false),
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

pub(super) fn is_palette(kind: Sheet) -> bool {
    matches!(
        kind,
        Sheet::Commands
            | Sheet::Sessions
            | Sheet::SessionMenu
            | Sheet::Navigate
            | Sheet::NavigateSession
            | Sheet::ActivityFilter
    )
}

pub(super) fn section(kind: Sheet, row: &Choice) -> Section {
    if kind == Sheet::ActivityFilter {
        return Section::Tabs;
    }
    if kind == Sheet::Commands {
        let action = row.action.as_str();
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
            || action == crate::custom_actions::ACTION
        {
            return Section::Work;
        }
        return Section::Commands;
    }
    match row.action.as_str() {
        "project.open" | "project.manage" => Section::Projects,
        "session.select" => Section::Sessions,
        "session.new" if row.args["menu_host"].is_object() => Section::Sessions,
        "goto" | "expand" => match row.args["display"]["status"].as_str() {
            Some("blocked") => Section::Blocked,
            Some("error") => Section::Error,
            Some("working") => Section::Working,
            Some("done") => Section::Done,
            Some(_) => Section::OtherActivity,
            None if row.args["window"].is_null() => Section::Sessions,
            None => Section::Panes,
        },
        _ => Section::Commands,
    }
}

const COMMAND_ROW_HEIGHT: f32 = 35.;

#[derive(Clone, Copy)]
enum CommandItem {
    Heading(Section),
    Choice(usize),
}

fn command_items(rows: &[Choice]) -> impl Iterator<Item = CommandItem> + '_ {
    let mut previous = None;
    rows.iter().enumerate().flat_map(move |(i, row)| {
        let section = section(Sheet::Commands, row);
        let heading =
            (previous.replace(section) != Some(section)).then_some(CommandItem::Heading(section));
        heading
            .into_iter()
            .chain(std::iter::once(CommandItem::Choice(i)))
    })
}

pub(super) fn scroll_to_command(
    scroll: &gpui::UniformListScrollHandle,
    rows: &[Choice],
    chosen: usize,
    up: bool,
) {
    let slot = if chosen == 0 {
        0
    } else {
        command_items(rows)
            .position(|item| matches!(item, CommandItem::Choice(i) if i == chosen))
            .unwrap_or(0)
    };
    scroll.scroll_to_item(
        slot,
        if up {
            gpui::ScrollStrategy::Top
        } else {
            gpui::ScrollStrategy::Bottom
        },
    );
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
    pub(super) fn filter_navigation(picker: &mut Picker, filter: NavigationFilter) {
        picker.navigation_filter = filter;
        picker.chosen = 0;
        picker.scroll.scroll_to_top_of_item(0);
    }

    pub(super) fn palette_view(
        &self,
        picker: &Picker,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let command = picker.kind == Sheet::Commands;
        let session_menu = picker.kind == Sheet::SessionMenu;
        let rows = self.choices(cx);
        let selection = blend(c.panel, c.accent, if c.dark { 0.26 } else { 0.20 });
        let hint = match picker.kind {
            Sheet::Commands => "Search commands…",
            Sheet::Sessions => "Find sessions or projects…",
            Sheet::SessionMenu => "Find sessions…",
            Sheet::NavigateSession => "Find tabs and panes…",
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
            .child(self.picker_text_field(hint, c, cx))
            .when(!picker.query.is_empty(), |field| {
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
                        .tooltip(|window, cx| crate::workspace_ui::hint("Clear search", window, cx))
                        .on_click(cx.listener(|ui, _, window, cx| {
                            if let Some(p) = &ui.picker {
                                let len = p.query.encode_utf16().count();
                                ui.edit(Some(0..len), "", None, window, cx);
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
        if picker.kind == Sheet::Navigate {
            let mut filters = div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(3.));
            for (i, (filter, name)) in NavigationFilter::OPTIONS.into_iter().enumerate() {
                let active = picker.navigation_filter == filter;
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
        if let Some(notice) = self.projects_notice(picker) {
            menu = menu.child(div().px_3().py_1().text_color(rgb(c.muted)).child(notice));
        }
        if Self::projects_busy(picker) {
            menu = menu.child(
                div()
                    .px_3()
                    .py_1()
                    .text_color(rgb(c.muted))
                    .child("Updating projects…"),
            );
        }
        let list = if let Some(scroll) = picker.command_scroll.as_ref().filter(|_| !rows.is_empty())
        {
            self.command_list(rows, scroll, c, cx)
        } else {
            self.palette_list(picker, &rows, c, cx)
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
            .when(picker.kind == Sheet::Navigate, |footer| {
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
        if let Some(anchor) = picker.session_menu_anchor {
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
        rows: &[Choice],
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut list = div()
            .id("choices")
            .track_scroll(&picker.scroll)
            .min_h_0()
            .max_h(px(333.))
            .overflow_y_scroll()
            .px(px(8.))
            .pb(px(5.));
        if rows.is_empty() {
            let message = if !picker.query.is_empty() {
                "No matches"
            } else if picker.navigation_filter == NavigationFilter::Activity {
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
        let shortcuts = matches!(picker.kind, Sheet::SessionMenu | Sheet::Sessions)
            .then(|| self.keys.command_shortcuts());
        let mut previous = None;
        for (i, row) in rows.iter().enumerate() {
            let section = section(picker.kind, row);
            let host = &row.args["menu_host"];
            let group = (section, host["id"].as_u64());
            let new_section = previous != Some(group);
            previous = Some(group);
            let heading = new_section.then(|| {
                if host.is_object() {
                    self.session_menu_heading(host, c, cx).into_any_element()
                } else {
                    div().child(section.label()).into_any_element()
                }
            });
            let shortcut = shortcuts
                .as_ref()
                .and_then(|keys| keys.label(&row.action, &row.args));
            let option = self.palette_option(picker, rows, i, c, shortcut, cx);
            list = list.child(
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
                    .child(option),
            );
        }

        list.into_any_element()
    }

    fn command_list(
        &self,
        rows: Vec<Choice>,
        scroll: &gpui::UniformListScrollHandle,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let items: Vec<_> = command_items(&rows).collect();
        let height = px((items.len() as f32 * COMMAND_ROW_HEIGHT + 5.).min(333.));
        gpui::uniform_list(
            "command-choices",
            items.len(),
            cx.processor(move |ui, range: Range<usize>, _, cx| {
                let Some(picker) = &ui.picker else {
                    return Vec::new();
                };
                let shortcuts = std::cell::LazyCell::new(|| ui.keys.command_shortcuts());
                range
                    .map(|slot| match items[slot] {
                        CommandItem::Heading(section) => div()
                            .h(px(COMMAND_ROW_HEIGHT))
                            .px(px(10.))
                            .pb(px(4.))
                            .flex()
                            .items_end()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(c.muted))
                            .child(section.label())
                            .into_any_element(),
                        CommandItem::Choice(i) => {
                            let row = &rows[i];
                            let shortcut = shortcuts.label(&row.action, &row.args);
                            ui.palette_option(picker, &rows, i, c, shortcut, cx)
                                .into_any_element()
                        }
                    })
                    .collect()
            }),
        )
        .track_scroll(scroll.clone())
        .min_h_0()
        .h(height)
        .w_full()
        .px(px(8.))
        .pb(px(5.))
        .into_any_element()
    }

    fn palette_option(
        &self,
        picker: &Picker,
        rows: &[Choice],
        i: usize,
        c: Chrome,
        shortcut: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let row = &rows[i];
        let section = section(picker.kind, row);
        let host = &row.args["menu_host"];
        let selected = picker.chosen.min(rows.len() - 1);
        let selection = blend(c.panel, c.accent, if c.dark { 0.26 } else { 0.20 });
        let command = picker.kind == Sheet::Commands;
        let mut row_chrome = c;
        if i == selected {
            row_chrome.muted = blend(c.muted, c.text, 0.42);
        }
        let is_current = row.args["current"] == true
            || picker.kind == Sheet::Sessions
                && row.action == "session.select"
                && self
                    .state
                    .as_ref()
                    .and_then(|state| state.view.as_ref())
                    .is_some_and(|view| row.args["session_id"] == view.session_id);
        let project = row.action == "project.open";
        let detail = row.args["display"]["detail"].as_str().map(str::to_owned);
        let status = row.args["display"]["status"].as_str();
        let title = row.args["display"]["title"]
            .as_str()
            .unwrap_or(&row.title)
            .to_owned();
        let mut option = div()
            .id(("choice", i))
            .h(px(if !command && (project || detail.is_some()) {
                43.
            } else {
                COMMAND_ROW_HEIGHT
            }))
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
            .when(!command, |item| {
                let color = status.map_or(c.muted, |state| {
                    super::super::activity::status_color(state, c)
                });
                let icon = if is_current {
                    line_icon(&[&[(2, 8), (6, 12), (14, 3)]])
                } else if row.action == "session.new" {
                    line_icon(&[&[(3, 8), (13, 8)], &[(8, 3), (8, 13)]])
                } else {
                    section.icon()
                };
                item.child(
                    div()
                        .text_color(rgb(if is_current { c.text } else { color }))
                        .child(icon),
                )
            })
            .when_some(
                row.args["session_id"].as_str().filter(|_| {
                    picker.kind == Sheet::Sessions
                        || host["id"].as_u64() == Some(self.connection.id.0)
                }),
                |item, id| self.draggable_session(item, id, &row.title, picker.origin, cx),
            )
            .child(if project {
                Self::project_row(row, row_chrome)
            } else {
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
                                .text_color(rgb(row_chrome.muted))
                                .truncate()
                                .child(detail),
                        )
                    })
                    .into_any_element()
            })
            .when_some(shortcut, |item, shortcut| {
                item.child(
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
                        .child(shortcut),
                )
            })
            .when_some(row.args["display"]["badge"].as_str(), |item, badge| {
                let needs_attention = matches!(section, Section::Blocked | Section::Error);
                item.child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(if needs_attention {
                            c.text
                        } else {
                            row_chrome.muted
                        }))
                        .text_size(px(11.))
                        .when(needs_attention, |pill| {
                            let color =
                                super::super::activity::status_color(status.unwrap_or_default(), c);
                            pill.px(px(5.))
                                .py(px(2.))
                                .rounded(px(5.))
                                .bg(rgb(blend(c.panel, color, 0.21)))
                        })
                        .child(badge.to_owned()),
                )
            });
        if let Some(context) = row.args["context"].as_str().filter(|_| project) {
            let context = context.to_owned();
            option = option
                .tooltip(move |window, cx| crate::workspace_ui::hint(context.clone(), window, cx));
        }
        let choice = row.clone();
        option.on_click(cx.listener(move |ui, _, window, cx| {
            ui.choose_row(choice.clone(), window, cx);
        }))
    }
}
