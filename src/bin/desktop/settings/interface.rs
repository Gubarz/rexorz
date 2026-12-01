use super::*;
use crate::options::{self, appearance::*};
use dialog::Edit;

#[derive(Clone)]
pub(super) enum Row {
    Option(&'static str),
    Edit(Edit),
    Toggle(&'static str, fn(&Preferences) -> bool, fn(bool) -> Change),
    ToolbarLayout,
}

pub(super) const TOOLBAR_LAYOUTS: [(&str, ToolbarLayout); 4] = [
    ("Above", ToolbarLayout::Top),
    ("Below", ToolbarLayout::Bottom),
    ("Left", ToolbarLayout::Left),
    ("Right", ToolbarLayout::Right),
];
const SHOW_SIDEBAR: &str = "Show Sidebar";
const SECTIONS: &[(&str, &[Row])] = &[
    (
        "Toolbar",
        &[
            Row::ToolbarLayout,
            Row::Option(TOOLBAR),
            Row::Toggle(
                SHOW_SIDEBAR,
                |prefs| prefs.sidebar_visible,
                Change::SidebarVisible,
            ),
            Row::Option(NAVIGATION_BUTTONS),
        ],
    ),
    (
        "Pane Padding",
        &[
            Row::Edit(Edit::Padding(false)),
            Row::Edit(Edit::Padding(true)),
            Row::Option(PADDING_COLOR),
            Row::Option(PROGRAM_HEADER),
        ],
    ),
    (
        "Splits & Focus",
        &[
            Row::Toggle(
                "Show Buttons on Inactive Panes",
                |prefs| prefs.inactive_pane_buttons,
                Change::InactivePaneButtons,
            ),
            Row::Toggle(
                "Focus Follows Mouse",
                |prefs| prefs.focus_follows_mouse,
                Change::FocusFollowsMouse,
            ),
            Row::Option(AUTOBALANCE),
        ],
    ),
    ("Floating Windows", &[Row::Edit(Edit::MinimizedCorner)]),
    (
        "Tabs",
        &[
            Row::Option(FILL),
            Row::Option(ICON_COLOR),
            Row::Option(SHELL_ICON),
            Row::Option(ICON_COUNT),
        ],
    ),
    ("Panes", &[Row::Option(DENSITY), Row::Option(HEADERS)]),
    (
        "Pane Highlights",
        &[
            Row::Option(BORDER),
            Row::Option(BORDER_COLOR),
            Row::Option(BORDER_OPACITY),
            Row::Option(BORDER_ANIMATION),
            Row::Option(FADE),
            Row::Option(INACTIVE_WINDOW),
        ],
    ),
    (
        "Sidebar",
        &[
            Row::Option(SIDEBAR_SIZE),
            Row::Option(PRESERVE_WIDTH),
            Row::Option(SIDEBAR_SWIPE),
        ],
    ),
    (
        "Interface Appearance",
        &[
            Row::Option(STYLE),
            Row::Option(TINT),
            Row::Option(GLASS),
            Row::Option(BLUR),
            Row::Option(WINDOW_OPACITY),
            Row::Option(PANE_OPACITY),
        ],
    ),
    (
        "Motion & Gestures",
        &[Row::Option(GESTURES), Row::Option(ANIMATION)],
    ),
];

impl Row {
    fn visible(&self, prefs: &Preferences) -> bool {
        match self {
            Self::Option(id) => options::find(id).is_some_and(|spec| prefs.shows_option(spec)),
            Self::Toggle(SHOW_SIDEBAR, ..) => matches!(
                prefs.toolbar_layout,
                ToolbarLayout::Left | ToolbarLayout::Right
            ),
            _ => true,
        }
    }
}

pub(super) fn interface_sections(
    prefs: &Preferences,
) -> impl Iterator<Item = (&'static str, impl Iterator<Item = Row> + '_)> {
    SECTIONS.iter().map(move |(title, rows)| {
        (
            *title,
            rows.iter().filter(|row| row.visible(prefs)).cloned(),
        )
    })
}

impl Settings {
    pub(super) fn interface(&self, prefs: &Preferences, c: Colors, cx: &mut Context<Self>) -> Div {
        let mut list = div().flex().flex_col().gap(px(26.));
        for (title, section) in interface_sections(prefs) {
            let mut rows = Self::list_group(c);
            for row in section {
                rows = match row {
                    Row::Option(id) => {
                        let Some(spec) = options::find(id) else {
                            continue;
                        };
                        rows.child(self.option_row(spec, prefs, c, cx))
                    }
                    Row::Edit(Edit::Padding(vertical)) => {
                        rows.child(self.padding_stepper(vertical, prefs, c, cx))
                    }
                    Row::Edit(edit) => rows.child(self.preference_row(edit, prefs, c, cx)),
                    Row::Toggle(label, value, change) => rows.child(self.position_preference_row(
                        label,
                        Self::toggle(label, value(prefs), c, cx, change),
                        cx,
                    )),
                    Row::ToolbarLayout => rows.child(self.position_preference_row(
                        "Toolbar Layout",
                        Self::toolbar_layout(prefs, c, cx).id("toolbar-placement"),
                        cx,
                    )),
                };
            }
            list = list.child(Self::section(title).child(rows));
        }
        list
    }

    fn toolbar_layout(prefs: &Preferences, c: Colors, cx: &mut Context<Self>) -> Div {
        let cards = TOOLBAR_LAYOUTS.into_iter().map(|(label, layout)| {
            let selected = prefs.toolbar_layout == layout;
            let card = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .child(toolbar_preview(layout, selected, c))
                .child(label);
            Self::button(label, card, selected, c, cx, move |view, cx| {
                view.change(Change::ToolbarLayout(layout), cx);
            })
            .flex_1()
            .min_w_0()
            .px(px(4.))
            .py(px(10.))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .child("Toolbar Layout")
            .child(div().flex().gap(px(6.)).children(cards))
    }
}

fn toolbar_preview(layout: ToolbarLayout, selected: bool, c: Colors) -> Div {
    let horizontal = matches!(layout, ToolbarLayout::Top | ToolbarLayout::Bottom);
    let rail = div()
        .when_else(
            horizontal,
            |bar| bar.h(px(5.)).w_full(),
            |bar| bar.w(px(5.)).h_full(),
        )
        .bg(rgb(if selected { c.accent } else { c.muted }));
    div()
        .w(px(44.))
        .h(px(29.))
        .flex_none()
        .rounded(px(3.))
        .overflow_hidden()
        .border_1()
        .border_color(rgb(c.line))
        .bg(rgb(c.background))
        .flex()
        .when(horizontal, |s| s.flex_col())
        .when(layout == ToolbarLayout::Bottom, |s| s.flex_col_reverse())
        .when(layout == ToolbarLayout::Right, |s| s.flex_row_reverse())
        .child(rail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_sections_cover_every_registered_interface_option_once() {
        let mut expected: Vec<_> = options::all()
            .filter(|spec| spec.group() == "interface")
            .map(|spec| spec.id)
            .collect();
        let mut grouped: Vec<_> = SECTIONS
            .iter()
            .flat_map(|(_, rows)| *rows)
            .filter_map(|row| {
                if let Row::Option(id) = row {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect();
        expected.sort_unstable();
        grouped.sort_unstable();
        assert_eq!(grouped, expected);
    }
}
