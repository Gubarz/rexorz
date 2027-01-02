use super::*;
use dialog::Edit;
use rex_config::options::{
    self,
    appearance::{
        ANIMATION, AUTOBALANCE, BLUR, BORDER, BORDER_ANIMATION, BORDER_COLOR, BORDER_OPACITY,
        BRIGHTNESS, CONFIRM_PANES, CONFIRM_SESSION, DENSITY, FADE, FILL, GESTURES, GLASS,
        GO_TO_TAB_CURRENT_SESSION, HEADERS, HIDE_SINGLE_TAB, ICON_COLOR, ICON_COUNT,
        INACTIVE_CONTENT_OPACITY, INACTIVE_SURFACE_OPACITY, INACTIVE_WINDOW, LAST_TAB, MAX_FPS,
        NAVIGATION_BUTTONS, PADDING_COLOR, PANE_OPACITY, PRESERVE_WIDTH, PROGRAM_HEADER,
        SATURATION, SHELL_ICON, SIDEBAR_SIZE, SIDEBAR_STATE, SIDEBAR_SWIPE, SPECULAR, STYLE,
        SYSTEM_INACTIVE, TAB_HINT_DELAY, TAB_HINTS, TINT, TOOLBAR, UNDO_CLOSE_ENABLED,
        UNDO_CLOSE_SECONDS, VIM_LIST, WINDOW_OPACITY,
    },
};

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
        "Quick Terminal",
        &[
            #[cfg(target_os = "linux")]
            Row::Option(options::desktop::QUICK_SHORTCUT),
            Row::Option(options::desktop::QUICK_HOST),
            Row::Option(options::desktop::QUICK_EDGE),
            Row::Option(options::desktop::QUICK_DISPLAY),
            Row::Option(options::desktop::QUICK_WIDTH),
            Row::Option(options::desktop::QUICK_HEIGHT),
            Row::Option(options::desktop::QUICK_HIDE_ON_BLUR),
            Row::Option(options::desktop::QUICK_STYLE),
            Row::Option(options::desktop::QUICK_DENSITY),
            Row::Option(options::desktop::QUICK_OPACITY),
            Row::Option(options::desktop::QUICK_HEADER),
        ],
    ),
    (
        "Toolbar",
        &[
            Row::ToolbarLayout,
            Row::Option(TOOLBAR),
            Row::Toggle(
                SHOW_SIDEBAR,
                |prefs| prefs.window.sidebar_visible,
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
        ],
    ),
    (
        "Splits & Focus",
        &[
            Row::Toggle(
                "Show Buttons on Inactive Panes",
                |prefs| prefs.window.inactive_pane_buttons,
                Change::InactivePaneButtons,
            ),
            Row::Toggle(
                "Focus Follows Mouse",
                |prefs| prefs.window.focus_follows_mouse,
                Change::FocusFollowsMouse,
            ),
            Row::Option(AUTOBALANCE),
        ],
    ),
    ("Rendering", &[Row::Option(MAX_FPS)]),
    ("Floating Windows", &[Row::Edit(Edit::MinimizedCorner)]),
    (
        "Tabs",
        &[
            Row::Option(FILL),
            Row::Option(HIDE_SINGLE_TAB),
            Row::Option(TAB_HINTS),
            Row::Option(TAB_HINT_DELAY),
            Row::Option(ICON_COUNT),
            Row::Option(GO_TO_TAB_CURRENT_SESSION),
            Row::Option(LAST_TAB),
        ],
    ),
    (
        "Close Confirmations",
        &[Row::Option(CONFIRM_PANES), Row::Option(CONFIRM_SESSION)],
    ),
    (
        "Undo Close",
        &[
            Row::Option(UNDO_CLOSE_ENABLED),
            Row::Option(UNDO_CLOSE_SECONDS),
        ],
    ),
    ("Keyboard and Trackpad", &[Row::Option(VIM_LIST)]),
    ("Panes", &[Row::Option(DENSITY), Row::Option(HEADERS)]),
    (
        "Sidebar",
        &[
            Row::Option(SIDEBAR_STATE),
            Row::Option(SIDEBAR_SIZE),
            Row::Option(PRESERVE_WIDTH),
            Row::Option(SIDEBAR_SWIPE),
        ],
    ),
    (
        "Motion & Gestures",
        &[Row::Option(GESTURES), Row::Option(ANIMATION)],
    ),
];

const APPEARANCE_SECTIONS: &[(&str, &[&str])] = &[
    (
        "Application Appearance",
        &[
            STYLE,
            TINT,
            GLASS,
            BLUR,
            WINDOW_OPACITY,
            PANE_OPACITY,
            BRIGHTNESS,
            SATURATION,
            SPECULAR,
            SYSTEM_INACTIVE,
        ],
    ),
    (
        "Focus Ring",
        &[BORDER, BORDER_COLOR, BORDER_OPACITY, BORDER_ANIMATION],
    ),
    ("Tab Icon Colors", &[ICON_COLOR, SHELL_ICON]),
    ("Program Colors", &[PADDING_COLOR, PROGRAM_HEADER]),
    (
        "Inactive Panes",
        &[
            FADE,
            INACTIVE_SURFACE_OPACITY,
            INACTIVE_CONTENT_OPACITY,
            INACTIVE_WINDOW,
        ],
    ),
];

pub(super) fn appearance_option(id: &str) -> bool {
    APPEARANCE_SECTIONS
        .iter()
        .any(|(_, options)| options.contains(&id))
}

pub(super) fn appearance_sections(
    prefs: &Preferences,
) -> impl Iterator<
    Item = (
        &'static str,
        impl Iterator<Item = &'static options::Spec> + '_,
    ),
> {
    APPEARANCE_SECTIONS.iter().map(move |(title, ids)| {
        (
            *title,
            ids.iter()
                .filter_map(|id| options::find_generic(id))
                .filter(|spec| prefs.shows_option(spec)),
        )
    })
}

impl Row {
    fn visible(&self, prefs: &Preferences) -> bool {
        match self {
            Self::Option(id)
                if [
                    options::desktop::QUICK_OPACITY,
                    options::desktop::QUICK_DENSITY,
                ]
                .contains(id) =>
            {
                prefs.text(options::desktop::QUICK_STYLE) == "custom"
            }
            Self::Option(id) => {
                options::find_generic(id).is_some_and(|spec| prefs.shows_option(spec))
            }
            Self::Toggle(SHOW_SIDEBAR, ..) => matches!(
                prefs.window.toolbar_layout,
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
                        let Some(spec) = options::find_generic(id) else {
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

    pub(super) fn appearance_options(
        &self,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut list = div().flex().flex_col().gap(px(26.));
        for (title, section) in appearance_sections(prefs) {
            let mut rows = Self::list_group(c);
            for spec in section {
                rows = rows.child(self.option_row(spec, prefs, c, cx));
            }
            let section = Self::section(title)
                .child(rows)
                .when(
                    title == "Application Appearance" && !c.blur_supported,
                    |section| {
                        section.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(c.muted))
                                .child("Background blur is unavailable on this display."),
                        )
                    },
                )
                .when(
                    title == "Application Appearance" && prefs.text(STYLE) == "classic",
                    |section| {
                        section.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(c.muted))
                                .child("Choose Glass to adjust transparency and blur."),
                        )
                    },
                )
                .when(
                    title == "Application Appearance" && !c.tint_enabled,
                    |section| {
                        section.child(div().text_size(px(12.)).text_color(rgb(c.muted)).child(
                            "Use Automatic Application Colors in the theme editor to enable tint.",
                        ))
                    },
                );
            list = list.child(section);
        }
        list
    }

    fn toolbar_layout(prefs: &Preferences, c: Colors, cx: &mut Context<Self>) -> Div {
        let cards = TOOLBAR_LAYOUTS.into_iter().map(|(label, layout)| {
            let selected = prefs.window.toolbar_layout == layout;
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
    fn appearance_and_interface_sections_cover_every_interface_option_once() {
        let mut expected: Vec<_> = options::generic()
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
            .chain(
                APPEARANCE_SECTIONS
                    .iter()
                    .flat_map(|(_, ids)| ids.iter().copied()),
            )
            .collect();
        expected.sort_unstable();
        grouped.sort_unstable();
        assert_eq!(grouped, expected);
    }

    #[test]
    fn visual_options_open_appearance_and_layout_options_open_interface() {
        for spec in options::generic().filter(|spec| spec.group() == "interface") {
            let expected = if appearance_option(spec.id) {
                Page::Appearance
            } else {
                Page::Interface
            };
            assert_eq!(Page::for_action(spec.id), Some(expected), "{}", spec.id);
        }
    }
}
