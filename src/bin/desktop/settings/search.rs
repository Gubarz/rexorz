use super::*;
use crate::settings::text_field::TextField;
use gpui::MouseButton;
use rex_config::options;
use std::rc::Rc;

pub(super) struct Search {
    pub(super) input: gpui::Entity<TextField>,
    pub(super) query: String,
}

impl Search {
    pub(super) fn filtering(&self) -> bool {
        !self.query.trim().is_empty()
    }
}

#[derive(Clone)]
pub(super) struct SearchMatch {
    pub(super) page: Page,
    pub(super) title: SharedString,
    pub(super) row: Option<SharedString>,
    shortcut: bool,
}

impl SearchMatch {
    fn category(page: Page) -> Self {
        Self {
            page,
            title: page.title().into(),
            row: None,
            shortcut: false,
        }
    }

    fn setting(page: Page, title: &'static str) -> Self {
        Self {
            page,
            title: title.into(),
            row: Some(title.into()),
            shortcut: false,
        }
    }
}

fn find_settings(
    query: &str,
    owner: gpui::EntityId,
    prefs: &Preferences,
    show_resume_rules: bool,
    cx: &App,
) -> Vec<SearchMatch> {
    let query = query.to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut results = Vec::new();
    let mut add = |item: SearchMatch, keywords: &str| {
        let label = item.title.to_lowercase();
        let text = format!("{label} {keywords}").to_lowercase();
        if terms.iter().all(|term| text.contains(term)) {
            let rank = if label == query.trim() {
                0
            } else if label.starts_with(query.trim()) {
                1
            } else if terms.iter().all(|term| label.contains(term)) {
                2
            } else {
                3
            };
            results.push((rank, item));
        }
    };
    for (page, _, _) in navigation::pages() {
        let keywords = if page == Page::CustomActions {
            "commands hotkeys run output actions"
        } else if page == Page::Section("integrations") {
            "coding agents claude code codex opencode pi skills hooks automatic session naming"
        } else {
            page.navigation_group()
        };
        add(SearchMatch::category(page), keywords);
    }
    add(
        SearchMatch::category(Page::PluginInspector),
        "plugin diagnostics status restarts logs stderr",
    );
    for spec in options::generic().filter(|spec| prefs.shows_option(spec)) {
        if let Some(page) = Page::for_action(spec.id) {
            add(
                SearchMatch::setting(page, spec.title),
                &spec.id.replace(['.', '_'], " "),
            );
        }
    }
    for (page, title, terms) in [
        (
            Page::Section("general"),
            "Skills",
            "agent setup status remove rexorz",
        ),
        (
            Page::Interface,
            "Toolbar Layout",
            "above below left right toolbar",
        ),
        (Page::Interface, "Padding X", "pane horizontal"),
        (Page::Interface, "Padding Y", "pane vertical"),
        (
            Page::Interface,
            "Minimized Floating Windows",
            "corner position",
        ),
        (Page::Interface, "Focus Follows Mouse", "splits hover"),
        (
            Page::Interface,
            "Show Buttons on Inactive Panes",
            "pane header buttons",
        ),
        (Page::Terminal, "Font", "terminal typography typeface"),
        (Page::Terminal, "Font Size", "terminal typography text size"),
        (Page::Terminal, "Cursor Style", "block bar underline"),
        (Page::Terminal, "Force cursor style", "terminal cursor"),
        (Page::Terminal, "Blink Speed", "cursor"),
        (
            Page::Shortcuts,
            "Keybind Preset",
            "keyboard shortcuts tmux zellij",
        ),
        (
            Page::Layouts,
            "Default New-Session Layout",
            "template split float new session host",
        ),
        (
            Page::Layouts,
            "Per-Host Defaults",
            "local remote override template",
        ),
        (
            Page::Layouts,
            "Save Current Session as Layout",
            "capture template split float tabs",
        ),
        (Page::Appearance, "Color Scheme", "theme light dark auto"),
        (
            Page::Section("notifications"),
            "Notification Service",
            "desktop notification status check",
        ),
        (
            Page::Section("notifications"),
            "Send Test Notification",
            "desktop alerts test",
        ),
        (
            Page::Appearance,
            EXTENDED_PALETTE_LABEL,
            "appearance theme colors",
        ),
        (
            Page::Plugins,
            "Toolbar & Status Bar Preset",
            "compact workspace layout",
        ),
        (
            Page::Section("server"),
            "Server Version",
            "local server setup install download signed releases",
        ),
        (
            Page::Section("server"),
            "Tailscale",
            "remote access hostname tags control server",
        ),
        (
            Page::Section("server"),
            "Session Restore",
            "program resume pane ready restart",
        ),
    ] {
        add(SearchMatch::setting(page, title), terms);
    }
    if show_resume_rules {
        add(
            SearchMatch::setting(Page::Section("server"), "Resume Trust Rules"),
            "resume rules retained dropped flags local overrides",
        );
    }
    if prefs.terminal.cursor_blink == BlinkSpeed::Custom {
        add(
            SearchMatch::setting(Page::Terminal, "Blink Interval"),
            "cursor milliseconds",
        );
    }
    if matches!(
        prefs.window.toolbar_layout,
        ToolbarLayout::Left | ToolbarLayout::Right
    ) {
        add(
            SearchMatch::setting(Page::Interface, "Show Sidebar"),
            "toolbar",
        );
    }
    for row in shortcuts::actions(owner, prefs, cx) {
        let keywords = row.keywords();
        add(
            SearchMatch {
                page: Page::Shortcuts,
                title: if row.args.is_null() {
                    row.title.clone().into()
                } else {
                    format!("{} · {}", row.title, row.subtitle()).into()
                },
                row: Some(if row.args.is_null() {
                    row.id.into()
                } else {
                    format!("{} {}", row.title, row.subtitle()).into()
                }),
                shortcut: true,
            },
            &keywords,
        );
    }
    results.sort_by(|(a, first), (b, second)| {
        a.cmp(b)
            .then(first.title.as_ref().cmp(second.title.as_ref()))
    });
    results.into_iter().map(|(_, result)| result).collect()
}

impl Settings {
    pub(super) fn focus_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_preference(window, cx);
        if let Some(search) = &self.search {
            search.input.read(cx).focus_handle().focus(window);
            return;
        }
        let update = cx.weak_entity();
        let submit = update.clone();
        let input = cx.new(|cx| {
            let mut field = TextField::text(String::new(), cx);
            field.configure(
                String::new(),
                "Search settings".into(),
                Some(Rc::new(move |text, _, cx| {
                    let _ = update.update(cx, |view, cx| {
                        if let Some(search) = &mut view.search {
                            search.query = text.into();
                            cx.notify();
                        }
                    });
                })),
                Some(Rc::new(move |_, window, cx| {
                    let _ = submit.update(cx, |view, cx| {
                        let prefs = cx.global::<Preferences>();
                        if let Some(result) =
                            view.settings_search_results(prefs, cx).into_iter().next()
                        {
                            view.open_search_match(result, window, cx);
                        }
                    });
                })),
                window,
                cx,
            );
            field
        });
        input.read(cx).focus_handle().focus(window);
        self.search = Some(Search {
            input,
            query: String::new(),
        });
        cx.notify();
    }

    pub(super) fn close_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search = None;
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn clear_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = &mut self.search {
            search.query.clear();
            search
                .input
                .update(cx, |field, cx| field.set_value(String::new(), cx));
            search.input.read(cx).focus_handle().focus(window);
            cx.notify();
        }
    }

    pub(super) fn settings_search_results(
        &self,
        prefs: &Preferences,
        cx: &App,
    ) -> Vec<SearchMatch> {
        self.search.as_ref().map_or_else(Vec::new, |search| {
            find_settings(
                &search.query,
                self.server.target.source,
                prefs,
                self.show_resume_rules(cx),
                cx,
            )
        })
    }

    pub(super) fn open_search_match(
        &mut self,
        result: SearchMatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if result.page == Page::Layouts && self.layout_editor_open() {
            self.dismiss_layout_dialog(window, cx);
        }
        self.show(result.page, cx);
        if result.shortcut {
            self.shortcuts.filter = shortcuts::Filter::All;
            self.shortcuts.query = result
                .row
                .as_ref()
                .map_or_else(String::new, ToString::to_string);
            if let Some(input) = &self.shortcuts.input {
                input.update(cx, |field, cx| {
                    field.set_value(self.shortcuts.query.clone(), cx)
                });
            }
            self.scroll.set_offset(Default::default());
        } else {
            self.reveal = result.row;
        }
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn search_input(&self, c: Colors, cx: &mut Context<Self>) -> Option<Div> {
        let search = self.search.as_ref()?;
        Some(
            div()
                .px(px(7.))
                .py(px(4.))
                .flex()
                .items_center()
                .gap(px(4.))
                .child(div().flex_1().min_w_0().child(search.input.clone()))
                .when(!search.query.is_empty(), |row| {
                    row.child(
                        div()
                            .id("clear-settings-search")
                            .size(px(26.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .text_color(rgb(c.muted))
                            .cursor_pointer()
                            .tab_index(0)
                            .hover(move |s| s.bg(rgb(c.hover)))
                            .focus(move |s| s.border_color(rgb(c.accent)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.clear_settings_search(window, cx);
                            }))
                            .child(crate::workspace::workspace_ui::line_icon(&[
                                &[(4, 4), (12, 12)],
                                &[(12, 4), (4, 12)],
                            ])),
                    )
                }),
        )
    }
}
