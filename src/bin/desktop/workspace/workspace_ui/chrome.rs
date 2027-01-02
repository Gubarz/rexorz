//! Workspace toolbar, tab strip, and pane cards.
use super::*;
use crate::auxiliary::{window_control_stack, window_corner_radius};
use crate::presentation::{Chrome, SEARCH, hint, line_icon, menu_icon, sidebar_icon};
use ghostty_vt::terminal::ProgressState;
use gpui::SharedString;
use gpui::{App, fill, img, point, size};
use rex_config::options::appearance as opt;
use rex_config::theme::blend;
use rex_terminal_model::TerminalProgress;
use std::sync::{Arc, OnceLock};

pub(super) mod tab_strip;

pub(super) const TOOLBAR_SIZE: f32 = 42.;
const INACTIVE_CHROME_OPACITY: f32 = 0.72;
pub(super) const TAB_HEIGHT: f32 = 31.;
pub(super) const TAB_RADIUS: f32 = 15.;
pub(super) const ACTION_WIDTH: f32 = 24.;
pub(super) const ACTION_HEIGHT: f32 = 25.;
pub(super) const ACTION_INSET: f32 = 6.;

pub(super) fn specular_edge() -> gpui::Div {
    let shine = |angle| {
        gpui::linear_gradient(
            angle,
            gpui::linear_color_stop(gpui::rgba(0xffffff60), 0.),
            gpui::linear_color_stop(gpui::rgba(0xffffff00), 1.),
        )
    };
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(1.))
        .flex()
        .child(div().w(relative(0.15)).bg(shine(270.)))
        .child(div().flex_1().bg(shine(90.)))
}

fn progress_bar(progress: TerminalProgress, c: Chrome, top: bool, inset: Pixels) -> gpui::Div {
    use ProgressState::*;

    let color = rgb(match progress.state {
        Error => c.progress_error,
        Pause => c.progress_pause,
        Remove | Set | Indeterminate => c.accent,
    });
    div()
        .absolute()
        .left(inset)
        .right(inset)
        .h(px(2.))
        .when(top, |s| s.top_0())
        .when(!top, |s| s.bottom_0())
        .when(progress.state == Indeterminate, |s| {
            s.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        if window.content_mask().bounds.intersect(&bounds).is_empty() {
                            return;
                        }
                        static START: OnceLock<std::time::Instant> = OnceLock::new();
                        let elapsed = START.get_or_init(std::time::Instant::now).elapsed();
                        let phase = ((elapsed.as_secs_f64() % 1.2) / 1.2) as f32;
                        let left = (1.28 * phase - 0.28).max(0.);
                        let right = (1.28 * phase).min(1.);
                        window.paint_quad(fill(
                            Bounds::new(
                                point(bounds.left() + bounds.size.width * left, bounds.top()),
                                size(bounds.size.width * (right - left), bounds.size.height),
                            ),
                            color,
                        ));
                        window.request_animation_frame();
                    },
                )
                .size_full(),
            )
        })
        .when(progress.state != Indeterminate, |s| {
            s.child(
                div()
                    .h_full()
                    .min_w(px(2.))
                    .w(relative(
                        f32::from(progress.percentage.unwrap_or(100)) / 100.,
                    ))
                    .bg(color),
            )
        })
}

pub(super) fn sidebar_text_size(prefs: &Preferences) -> f32 {
    prefs.integer(opt::SIDEBAR_SIZE) as f32 * super::system_appearance::text_scale().clamp(0.5, 3.)
}

impl WorkspaceUi {
    pub(super) fn action_button(
        &self,
        title: &'static str,
        glyph: &'static str,
        action: &'static str,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .id(match action {
                "client.sidebar.toggle" | "client.sidebar.activity.toggle" => action,
                _ => title,
            })
            .w(px(ACTION_WIDTH))
            .h(px(ACTION_HEIGHT))
            .when(
                matches!(
                    action,
                    "client.sidebar.toggle"
                        | "client.palette.toggle"
                        | "client.tab.new"
                        | "session.new"
                        | "client.sidebar.filter.focus"
                ),
                |button| button.flex_shrink_0(),
            )
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(16.))
            .text_color(rgb(c.muted))
            .when(
                action == "client.sidebar.toggle" && self.appearance.sidebar.visible(),
                |s| s.bg(rgb(c.selected)).text_color(rgb(c.text)),
            )
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(c.hover)).text_color(rgb(c.text)))
            .tooltip(move |window, cx| hint(title, window, cx))
            .child(match action {
                "pane.split.right" => chrome_glyph("ui-split-right", c),
                "pane.split.down" => chrome_glyph("ui-split-down", c),
                "pane.zoom" => {
                    let zoomed = self.tab().is_some_and(|t| t.zoomed_block_id.is_some());
                    chrome_glyph(if zoomed { "ui-restore" } else { "ui-zoom" }, c)
                }
                "pane.close" => chrome_glyph("ui-close", c),
                "client.sidebar.toggle" => sidebar_icon(
                    cx.global::<Preferences>().window.toolbar_layout == ToolbarLayout::Right,
                ),
                "client.palette.toggle" => menu_icon(),
                "client.tab.new" | "session.new" => chrome_glyph("ui-plus", c),
                "client.sidebar.filter.focus" => line_icon(SEARCH),
                _ => div().child(glyph).into_any_element(),
            })
            .on_click(cx.listener(move |ui, _, window, cx| {
                cx.stop_propagation();
                ui.act(action, &Value::Null, window, cx);
            }))
            .when(action == "client.tab.new", |button| {
                self.pane_tab_drop_target(button, None, false, cx)
            })
            .when(
                action == "client.sidebar.toggle" && !self.appearance.sidebar.visible(),
                |button| self.pane_sidebar_hover_target(button, cx),
            )
            .into_any_element()
    }

    pub(super) fn tabs(
        &self,
        host: &HostConnection,
        view: Option<&rex_api::workspace::SessionView>,
        c: Chrome,
        vertical: bool,
        hints: Option<&tab_order::Hints<'_>>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(hints) = hints else {
            return div().into_any_element();
        };
        let prefs = cx.global::<Preferences>();
        let prefer_generated = prefs.flag(rex_config::options::terminal::PREFER_GENERATED);
        let host_id = host.identity.id;
        let current_host = host_id == self.connection.identity.id;
        let current_session = current_host
            && view
                .zip(
                    host.session
                        .state
                        .as_ref()
                        .and_then(|state| state.view.as_ref()),
                )
                .is_some_and(|(displayed, active)| displayed.session_id == active.session_id);
        let can_close = host.session.commands.is_some() && !host.identity.read_only;
        let strip = self.appearance.tab_strip.view(
            c,
            prefs,
            vertical,
            current_session,
            view.map_or(0, |view| view.windows.len()),
        );
        let mut icons = TabIcons::new(prefs, vertical);
        if strip.narrow {
            icons.count = icons.count.min(1);
        }
        let mut bar = strip.bar(view.map(|view| view.session_id.as_str()));
        if let (Some(state), Some(view)) = (&host.session.state, view) {
            let active = current_session.then(|| self.tab()).flatten();
            let visible = view.windows.iter().enumerate().filter(|(_, tab)| {
                !current_host || self.role.shows_tab(&view.session_id, &tab.window_id)
            });
            for (index, (i, tab)) in visible.enumerate() {
                let selected = active.is_some_and(|t| t.window_id == tab.window_id);
                let id = tab.window_id.clone();
                let session = view.session_id.clone();
                let tab_hint = hints
                    .get(&(host_id, session.as_str(), id.as_str()))
                    .copied();
                let grouped = host.session.tab_selection.includes(&session, &id);
                let first = tab.title_block();
                let name = host.tab_display_title(state, tab, prefer_generated);
                let cwd = first
                    .and_then(|block| state.pane_cwd_label(block))
                    .filter(|path| !name.contains(path));
                let title = if name.trim().is_empty() {
                    format!("Tab {}", i + 1)
                } else {
                    name
                };
                let close = can_close.then(|| {
                    let target = id.clone();
                    let session = session.clone();
                    cx.listener(move |ui, _: &gpui::ClickEvent, window, cx| {
                        cx.stop_propagation();
                        ui.request_close(
                            host_id,
                            layout_actions::Close::Tabs {
                                session: session.clone(),
                                windows: vec![target.clone()],
                            },
                            &mut Caller::Local,
                            window,
                            cx,
                        );
                    })
                });
                let pill = strip.pill(
                    index,
                    tab_strip::Tab {
                        id: &id,
                        session: &session,
                        title: &title,
                        cwd: cwd.as_deref(),
                        selected,
                        grouped,
                        can_close,
                        shortcut: tab_hint,
                        icons: tab_icons(tab, state, c, &icons, selected, cx),
                        progress: Self::tab_progress(host, tab, cx),
                        activity: Self::tab_activity_label(host, tab, c, cx),
                    },
                );
                bar = bar.child(
                    pill.map(|pill| {
                        if current_host && self.connection.pane_registry.detached.contains_key(&id)
                        {
                            pill.tooltip(|window, cx| hint("Show Detached Window", window, cx))
                        } else {
                            pill.hoverable_tooltip(preview::tooltip(
                                cx,
                                host_id,
                                session.clone(),
                                id.clone(),
                            ))
                        }
                    })
                    .when(current_host, |pill| {
                        let pill =
                            self.draggable_tab(pill, &view.session_id, tab, &title, vertical, cx);
                        self.with_context_menu(
                            pill,
                            super::context_menu::MenuTarget::Tab {
                                session: view.session_id.clone(),
                                id: id.clone(),
                            },
                            cx,
                        )
                    })
                    .children(strip.close_slot(close))
                    .on_click(cx.listener(
                        move |ui, event: &gpui::ClickEvent, window, cx| {
                            if ui.connection.identity.id != host_id {
                                ui.select_attached_host(host_id, window, cx);
                            }
                            if ui.connection.identity.id != host_id
                                || ui.select_tab_range(&session, &id, event.modifiers().shift, cx)
                            {
                                return;
                            }
                            if ui
                                .connection
                                .session
                                .state
                                .as_ref()
                                .and_then(|state| state.view.as_ref())
                                .is_some_and(|view| view.session_id == session)
                            {
                                ui.choose_tab_from_input(id.clone(), window, cx);
                            } else {
                                ui.open_activity_target(
                                    super::activity::Target::tab(session.clone(), id.clone()),
                                    &mut Caller::Local,
                                    window,
                                    cx,
                                );
                            }
                        },
                    )),
                );
            }
        }
        strip.finish(bar, (!vertical).then(|| self.floating_tab_region(0, c)))
    }

    fn tab_progress(
        host: &HostConnection,
        tab: &WorkspaceWindow,
        cx: &App,
    ) -> Option<TerminalProgress> {
        use ProgressState::*;

        tab.layers
            .iter()
            .flat_map(|layer| &layer.blocks)
            .filter_map(|block| {
                let progress = host
                    .pane_registry
                    .terminals
                    .get(&block.block_id)?
                    .read(cx)
                    .progress()?;
                let rank = match progress.state {
                    Error => 3,
                    Set | Indeterminate => 2,
                    Pause => 1,
                    Remove => return None,
                };
                let focused = tab.focused_block_id.as_ref() == Some(&block.block_id);
                Some(((rank, focused), progress))
            })
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, progress)| progress)
    }

    pub(super) fn toolbar(
        &mut self,
        window: &Window,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let view = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref());
        let session = view
            .map(|v| label(&v.label, "Session"))
            .unwrap_or_else(|| "Sessions".into());
        let prefs = cx.global::<Preferences>();
        let toolbar_layout = prefs.window.toolbar_layout;
        let top = toolbar_layout == ToolbarLayout::Top;
        let vertical = self.appearance.sidebar.vertical();
        let tabs_fill = !vertical && prefs.flag(opt::FILL);
        let selector_bounds = self.appearance.session_selector_bounds.clone();
        let controls = div()
            .size_full()
            .when(!c.active_window, |s| s.opacity(INACTIVE_CHROME_OPACITY))
            .when(vertical, |s| s.flex_col().py(px(7.)))
            .when(!vertical, |s| s.px(px(6.)).pt(px(3.)))
            .gap(px(8.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .child(self.action_button(
                if self.appearance.sidebar.visible() {
                    "Hide Sidebar"
                } else {
                    "Show Sidebar"
                },
                "",
                "client.sidebar.toggle",
                c,
                cx,
            ))
            .child(self.action_button("Command Palette", "", "client.palette.toggle", c, cx))
            .when(top, |toolbar| {
                toolbar.children(self.navigation_buttons(c, cx))
            })
            .child(
                div()
                    .id("session-selector")
                    .relative()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .when(vertical, |s| {
                        s.size(px(28.))
                            .justify_center()
                            .tooltip(|window, cx| hint("Switch Session", window, cx))
                    })
                    .when(!vertical, |s| {
                        s.max_w(px(220.)).px(px(5.)).h(px(36.)).gap(px(6.))
                    })
                    .cursor_pointer()
                    .rounded(px(6.))
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .child(chrome_glyph("ui-host", c))
                    .when(!vertical, |selector| {
                        selector.child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .line_height(px(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(session),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(10.))
                                        .line_height(px(12.))
                                        .text_color(rgb(c.muted))
                                        .child(self.connection.identity.name.clone()),
                                ),
                        )
                    })
                    .child(
                        canvas(
                            move |bounds, _, _| selector_bounds.set(Some(bounds)),
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .on_click(cx.listener(|ui, event: &gpui::ClickEvent, window, cx| {
                        ui.open_session_menu(event.position(), window, cx);
                    })),
            )
            .when(!vertical, |s| {
                let hints = self.strip_hints(None, cx.global::<Preferences>());
                s.child(self.tabs(&self.connection, view, c, false, hints.as_ref(), cx))
            })
            .when(self.can("client.tab.new", &Value::Null), |s| {
                s.child(self.action_button("New Tab", "+", "client.tab.new", c, cx))
            })
            .child(
                div()
                    .id("drag-toolbar")
                    .when(vertical, |s| s.w_full())
                    .when(!vertical, |s| s.h_full().min_w(px(12.)))
                    .when(!tabs_fill, |s| s.flex_1())
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |event, window, _| {
                        if event.click_count == 2 {
                            window.zoom_window();
                        } else {
                            window.start_window_move();
                        }
                    }),
            )
            .when(
                matches!(window.window_decorations(), Decorations::Client { .. })
                    && !window.is_fullscreen(),
                |s| s.child(window_control_stack(window, c.text, c.hover, vertical)),
            );
        let corner_radius = window_corner_radius(window);
        div()
            .map(|toolbar| match toolbar_layout {
                ToolbarLayout::Top => toolbar.rounded_t(corner_radius),
                ToolbarLayout::Bottom => toolbar.rounded_b(corner_radius),
                ToolbarLayout::Left => toolbar.rounded_l(corner_radius),
                ToolbarLayout::Right => toolbar.rounded_r(corner_radius),
            })
            .bg(gpui::rgba(
                (c.background << 8) | u32::from(c.background_alpha),
            ))
            .flex_shrink_0()
            .when(vertical, |s| s.w(px(TOOLBAR_SIZE)).h_full())
            .when(!vertical, |s| s.w_full().h(px(TOOLBAR_SIZE)))
            .child(controls)
            .into_any_element()
    }

    pub(super) fn pane_card(
        &self,
        block: &WorkspaceBlock,
        visual: super::appearance_motion::PaneVisual,
        selected: bool,
        c: Chrome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let prefs = cx.global::<Preferences>();
        let rect = visual.rect;
        let show_buttons =
            (selected || prefs.window.inactive_pane_buttons) && !self.connection.identity.read_only;
        let compact = crate::quick_terminal::compact(window, cx);
        let pane_radius = super::appearance::pane_radius(compact);
        let inner_radius = pane_radius - px(1.);
        let header_height = px(if compact { 24. } else { 34. });
        let header_mode = prefs.text(
            if crate::quick_terminal::is_window(window.window_handle(), cx) {
                rex_config::options::desktop::QUICK_HEADER
            } else {
                opt::HEADERS
            },
        );
        let hover_area = match header_mode {
            "onHover" => Some(("onHover", None)),
            "onHeaderHover" => Some(("onHeaderHover", Some(header_height))),
            _ => None,
        };
        let show_header = self.header_visible(&block.block_id, header_mode);
        let dock_header = header_mode == "always";
        let glass = prefs.text(opt::STYLE) == "glass" && prefs.flag(opt::GLASS);
        let pane_alpha = crate::config::theme::appearance::alpha(crate::quick_terminal::opacity(
            window, true, cx,
        ));
        let header_alpha = if glass {
            if prefs.client.options.contains_key(opt::PANE_OPACITY) {
                pane_alpha
            } else {
                0xc5
            }
        } else {
            0xff
        };
        let inactive = !selected || (!c.active_window && prefs.flag(opt::INACTIVE_WINDOW));
        let fade_surface = inactive && matches!(prefs.text(opt::FADE), "both" | "surface");
        let fade_content = inactive && matches!(prefs.text(opt::FADE), "both" | "content");
        let surface_opacity = prefs.integer(opt::INACTIVE_SURFACE_OPACITY) as f32 / 100.;
        let content_tint = crate::config::theme::appearance::alpha(
            (100 - prefs.integer(opt::INACTIVE_CONTENT_OPACITY)) as u8,
        );
        let pane = self
            .connection
            .pane_registry
            .terminals
            .get(&block.block_id)
            .map(|p| p.read(cx));
        let frame = pane.and_then(TerminalPane::displayed_frame);
        let progress = pane.and_then(TerminalPane::progress);
        let surface_color = |color| {
            if fade_surface {
                blend(color, c.panel, 1. - surface_opacity)
            } else {
                color
            }
        };
        // Scrolling changes the program's top row. Only the header should follow it.
        let content_color = surface_color(c.terminal_bg);
        let header_color = frame
            .and_then(|frame| frame.program_header_color(prefs))
            .map(surface_color)
            .unwrap_or(content_color);
        let id = block.block_id.clone();
        let hover_id = id.clone();
        let title = self
            .connection
            .browser_title(block)
            .map(str::to_owned)
            .or_else(|| {
                self.connection.session.state.as_ref().map(|s| {
                    s.display_title(
                        block,
                        prefs.flag(rex_config::options::terminal::PREFER_GENERATED),
                    )
                })
            })
            .unwrap_or_else(|| label(&block.label, "Terminal"));
        let cwd = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.pane_cwd_label(block));
        let status = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.pane_status(block));
        let mut header = div()
            .size_full()
            .pl(px(11.))
            .pr(px(6.))
            .gap(px(4.))
            .flex()
            .items_center()
            .child(program_icon(
                Some(block),
                self.connection.session.state.as_deref(),
                c.dark,
                15.,
            ))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label(&title, "Terminal")),
            );
        if let Some(cwd) = cwd.filter(|cwd| !title.contains(cwd.as_str())) {
            header = header.child(div().truncate().text_color(rgb(c.muted)).child(cwd));
        }
        if let Some(status) = status {
            header = header.child(
                div()
                    .text_size(px(10.))
                    .text_color(rgb(c.muted))
                    .child(status.to_owned()),
            );
        }
        if let Some(resume) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|state| state.pane_resume(&block.block_id))
        {
            let label = resume.display_status();
            header = header.child(
                div()
                    .id(SharedString::from(format!("pane-resume:{id}")))
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .text_color(rgb(c.muted))
                    .child(if resume.ready { "↻" } else { "⊘" })
                    .tooltip(move |window, cx| hint(label.clone(), window, cx)),
            );
        }
        header = header.children(super::plugin_slots::pane_slot(
            self.connection.session.state.as_deref(),
            crate::plugins::manifest::Slot::PaneHeader,
            block,
            selected,
            c,
            cx,
        ));
        header = header.child(div().flex_1());
        header = self.floating_header(header, block, cx);
        let mut header = self.draggable_pane_header(header, &block.block_id, &title);
        // Zoomed siblings still count because they can be restored.
        let tab = self.tab();
        let zoomable_tab = tab.filter(|tab| {
            tab.layers
                .iter()
                .filter(|layer| layer.state.as_deref() != Some("minimized"))
                .flat_map(|layer| &layer.blocks)
                .nth(1)
                .is_some()
        });
        let can_toggle_zoom =
            zoomable_tab.is_some() || tab.is_some_and(|tab| tab.zoomed_block_id.is_some());
        if !self.connection.identity.read_only
            && self.connection.session.commands.is_some()
            && can_toggle_zoom
        {
            let target = block.block_id.clone();
            header = header.on_click(cx.listener(move |ui, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    ui.send(WorkspaceAction::ZoomBlock(target.clone()), cx);
                    cx.stop_propagation();
                }
            }));
        }
        if show_buttons {
            let controls = div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.action_button("Split Pane Right", "◫", "pane.split.right", c, cx))
                .child(self.action_button("Split Pane Down", "⊟", "pane.split.down", c, cx))
                .when_some(zoomable_tab, |controls, tab| {
                    let title = if tab.zoomed_block_id.is_some() {
                        "Unzoom Pane"
                    } else {
                        "Zoom Pane"
                    };
                    controls.child(self.action_button(title, "⤢", "pane.zoom", c, cx))
                })
                .children(self.floating_pop_button(&block.block_id, c, cx))
                .children(self.floating_minimize_button(&block.block_id, c, cx))
                .child(self.action_button("Close Pane", "×", "pane.close", c, cx));
            header = header.child(controls);
        }
        let header = header
            .when(fade_surface, |header| header.opacity(surface_opacity))
            .when_some(progress.filter(|_| dock_header), |header, progress| {
                header
                    .relative()
                    .child(progress_bar(progress, c, false, px(0.)))
            });
        // The background color is already dimmed. Only fade the header contents.
        let header = div()
            .h(header_height)
            .flex_shrink_0()
            .rounded_t(inner_radius)
            .bg(gpui::rgba((header_color << 8) | u32::from(header_alpha)))
            .child(header);
        let (docked, floating) = if dock_header {
            (Some(header), None)
        } else if show_header {
            let id = id.clone();
            (
                None,
                Some(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .occlude()
                        .capture_any_mouse_down(cx.listener(move |ui, event, window, cx| {
                            ui.pane_pointer_down(&id, true, event, window, cx);
                        }))
                        .child(header),
                ),
            )
        } else {
            (None, None)
        };
        let pane_footers = super::plugin_slots::pane_slot(
            self.connection.session.state.as_deref(),
            crate::plugins::manifest::Slot::PaneFooter,
            block,
            selected,
            c,
            cx,
        );
        let has_footer = !pane_footers.is_empty();
        let body_top_radius = if dock_header { px(0.) } else { inner_radius };
        let body_bottom_radius = if has_footer { px(0.) } else { inner_radius };
        let content = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .rounded(pane_radius)
            .overflow_hidden()
            .border_1()
            .border_color(rgb(c.line))
            .children(docked);
        let mut body = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .when(
                self.connection.pane_registry.terminals.get(&id).is_none(),
                |body| {
                    body.rounded_t(body_top_radius)
                        .rounded_b(body_bottom_radius)
                        .bg(gpui::rgba((header_color << 8) | u32::from(header_alpha)))
                },
            );
        if let Some(status) = &block.availability {
            let message = [&status.message, &status.reason, &status.state]
                .into_iter()
                .find(|text| !text.is_empty())
                .cloned()
                .unwrap_or_default();
            body = body.child(div().p_2().text_color(rgb(c.muted)).child(message));
        } else if block.creator_name == "com.superlogical.onboarding" {
            body = body.child(self.onboarding_pane(block, c, cx));
        } else if block.creator_name == "com.superlogical.tunnel"
            && let Some(view) = self
                .connection
                .session
                .state
                .as_ref()
                .and_then(|state| state.view.as_ref())
        {
            let key = gpui::SharedString::from(format!("tunnel-{}", block.block_id));
            let card = window.use_keyed_state(key, cx, |_, cx| {
                super::tunnel::TunnelPane::new(
                    self.connection.identity.socket.clone(),
                    view.session_id.clone(),
                    block.block_id.clone(),
                    cx,
                )
            });
            body = body.child(card);
        } else if let Some(browser) = self.connection.pane_registry.browsers.get(&id) {
            body = body.child(browser.clone());
        } else if let Some(pane) = self.connection.pane_registry.terminals.get(&id) {
            let defer = visual.moving || self.appearance.sidebar.animating();
            let prefs = cx.global::<Preferences>();
            let surface = crate::terminal::grid::PaneSurface {
                padding_x: px(f32::from(prefs.window.padding_x)),
                top: if dock_header {
                    px(0.)
                } else {
                    px(f32::from(prefs.window.padding_y))
                },
                bottom: px(f32::from(prefs.window.padding_y)),
                top_radius: body_top_radius,
                bottom_radius: body_bottom_radius,
                theme_background: c.terminal_bg,
                fade: fade_surface.then_some((c.panel, 1. - surface_opacity)),
            };
            if pane.read(cx).surface != surface {
                pane.update(cx, |pane, cx| {
                    pane.surface = surface;
                    cx.notify();
                });
            }
            if !pane.read(cx).file_drag.matches(block) {
                pane.update(cx, |pane, cx| {
                    pane.file_drag.update(block);
                    cx.notify();
                });
            }
            let deferred = pane.read(cx).defer_resize;
            if deferred != defer {
                pane.update(cx, |pane, _| pane.defer_resize = defer);
            }
            let view = gpui::AnyView::from(pane.clone());
            let view = if deferred && !defer {
                view
            } else {
                view.cached(gpui::StyleRefinement::default().size_full())
            };
            body = body.child(view).when(fade_content, |body| {
                // Tint the finished grid once so opaque Kitty patches still occlude older images.
                body.child(
                    div()
                        .absolute()
                        .top(surface.top)
                        .bottom(surface.bottom)
                        .left(surface.padding_x)
                        .right(surface.padding_x)
                        .bg(gpui::rgba((content_color << 8) | u32::from(content_tint))),
                )
            });
        } else if let Some(view) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|state| state.view.as_ref())
            && let target = (crate::plugins::protocol::BlockTarget {
                block_id: block.block_id.clone(),
                session_id: view.session_id.clone(),
            })
            && let Some(surface) = cx
                .global::<crate::plugins::Plugins>()
                .block_renderer_for(&block.creator_name, &target)
        {
            let dispatch = super::plugin_slots::bind(
                crate::plugins::manifest::Slot::BlockRenderer,
                &surface.plugin_id,
                &surface.surface_id,
                Some(target),
                cx,
            );
            body = body.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .p_2()
                    .overflow_hidden()
                    .child(if let Some(tree) = surface.tree {
                        crate::plugins::render::render_node(
                            &tree,
                            c,
                            &dispatch,
                            &format!(
                                "block-renderer-{}-{}:{}",
                                block.block_id, surface.plugin_id, surface.surface_id
                            ),
                            0,
                        )
                    } else {
                        div()
                            .text_color(rgb(c.muted))
                            .child(
                                surface
                                    .last_error
                                    .unwrap_or_else(|| "Waiting for block renderer…".into()),
                            )
                            .into_any_element()
                    }),
            );
        } else {
            let message = self
                .connection
                .pane_registry
                .terminals
                .error(&id)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Unsupported block · {}", block.creator_name));
            body = body.child(div().p_2().text_color(rgb(c.muted)).child(message));
        }
        let pane_overlays = super::plugin_slots::pane_slot(
            self.connection.session.state.as_deref(),
            crate::plugins::manifest::Slot::PaneOverlay,
            block,
            selected,
            c,
            cx,
        );
        if !pane_overlays.is_empty() {
            let bottom = if selected && self.copy_input.is_some() {
                36.
            } else {
                6.
            };
            body = body.child(
                div()
                    .absolute()
                    .bottom(px(bottom))
                    .left(px(8.))
                    .right(px(8.))
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .max_w_full()
                            .overflow_hidden()
                            .occlude()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(6.))
                            .py(px(3.))
                            .rounded(px(6.))
                            .bg(gpui::rgba((c.panel << 8) | 0xcc))
                            .children(pane_overlays),
                    ),
            );
        }
        let content = content
            .child(body)
            .when(c.specular, |card| {
                card.child(specular_edge().mx(inner_radius))
            })
            .when(has_footer, |card| {
                card.child(
                    div()
                        .px(px(8.))
                        .py(px(3.))
                        .flex_shrink_0()
                        .rounded_b(inner_radius)
                        .border_t_1()
                        .border_color(rgb(c.line))
                        .bg(rgb(c.panel))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .children(pane_footers),
                )
            });
        div()
            .absolute()
            .left(relative(rect[0]))
            .top(relative(rect[1]))
            .w(relative(rect[2]))
            .h(relative(rect[3]))
            .p(px(if compact { 1. } else { 4. }))
            .opacity(visual.opacity)
            .id(SharedString::from(format!("pane-{}", block.block_id)))
            .child(
                div()
                    .id("pane-focus")
                    .size_full()
                    .occlude()
                    .on_hover(cx.listener(move |ui, inside, window, cx| {
                        if *inside
                            && cx.global::<Preferences>().window.focus_follows_mouse
                            && ui.active_id() != Some(hover_id.as_str())
                            && window.is_window_active()
                            && ui.picker.is_none()
                            && ui.prompt.is_none()
                            && !ui.divider.dragging()
                            && !ui.floating.dragging()
                            && super::pane_drag::PaneDrag::active(cx).is_none()
                        {
                            ui.choose_pane(hover_id.clone(), &mut Caller::Local, window, cx);
                        }
                    }))
                    .capture_any_mouse_down(cx.listener(
                        move |ui, event: &gpui::MouseDownEvent, window, cx| {
                            ui.pane_pointer_down(&id, false, event, window, cx);
                        },
                    ))
                    .child(content.children(floating).when_some(
                        progress.filter(|_| !dock_header),
                        |card, progress| {
                            card.child(progress_bar(
                                progress,
                                c,
                                true,
                                px(if compact { 0. } else { 4. }),
                            ))
                        },
                    ))
                    .when_some(hover_area, |card, (mode, height)| {
                        card.child(self.track_pane_header_hover(&block.block_id, mode, height, cx))
                    })
                    .map(|card| self.pane_drop_target(card, &block.block_id, c.accent, window, cx)),
            )
            .into_any_element()
    }

    fn pane_pointer_down(
        &mut self,
        id: &str,
        over_header: bool,
        event: &gpui::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Right
            && let Some(view) = self
                .connection
                .session
                .state
                .as_ref()
                .and_then(|state| state.view.as_ref())
            && (over_header
                || event.modifiers.shift
                || self.block_menu_creator(id).is_some()
                || !self
                    .connection
                    .pane_registry
                    .terminals
                    .get(id)
                    .is_some_and(|pane| {
                        let pane = pane.read(cx);
                        pane.grid_bounds().contains(&event.position)
                            && pane
                                .frame
                                .as_ref()
                                .is_some_and(|frame| frame.mouse_reporting)
                    }))
            && self.open_context_menu(
                super::context_menu::MenuTarget::Pane {
                    session: view.session_id.clone(),
                    id: id.to_owned(),
                },
                over_header,
                event,
                window,
                cx,
            )
        {
            return;
        }
        if !over_header
            && let Some(pane) = self.connection.pane_registry.terminals.get(id)
            && pane.read(cx).bounds.contains(&event.position)
        {
            pane.update(cx, |pane, _| pane.capture_pointer_focus(window));
        }
        self.choose_pane(id.to_owned(), &mut Caller::Local, window, cx);
    }
}

pub(super) fn chrome_glyph(name: &str, c: Chrome) -> gpui::AnyElement {
    glyph(name, c.dark, 16.).opacity(0.57).into_any_element()
}

type ProgramGlyphSheet = (Arc<gpui::RenderImage>, Vec<u8>, u32);

fn program_glyphs() -> &'static Option<ProgramGlyphSheet> {
    static SHEET: OnceLock<Option<ProgramGlyphSheet>> = OnceLock::new();
    SHEET.get_or_init(|| {
        let mut pixels = image::load_from_memory(include_bytes!("program-glyphs.png"))
            .ok()?
            .into_rgba8();
        let width = pixels.width();
        let alpha = pixels.pixels().map(|p| p.0[3]).collect();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Some((
            Arc::new(gpui::RenderImage::new([image::Frame::new(pixels)])),
            alpha,
            width,
        ))
    })
}

fn glyph_names() -> &'static [&'static str] {
    static NAMES: OnceLock<Vec<&str>> = OnceLock::new();
    NAMES.get_or_init(|| include_str!("program-glyphs.txt").lines().collect())
}

fn glyph(name: &str, light_ink: bool, size: f32) -> gpui::Div {
    let names = glyph_names();
    let Some((image, _, _)) = program_glyphs() else {
        return div();
    };
    let index = names
        .binary_search(&name)
        .unwrap_or_else(|_| names.binary_search(&"terminal").unwrap_or_default());
    let columns = 16;
    let rows = names.len().div_ceil(columns);
    let x = index % columns;
    let y = index / columns + if light_ink { rows } else { 0 };
    div()
        .relative()
        .flex_shrink_0()
        .size(px(size))
        .overflow_hidden()
        .child(
            img(image.clone())
                .absolute()
                .left(px(-(x as f32) * size))
                .top(px(-(y as f32) * size))
                .w(px(columns as f32 * size))
                .h(px((rows * 2) as f32 * size)),
        )
}

fn program_name<'a>(
    block: Option<&'a WorkspaceBlock>,
    state: Option<&'a WorkspaceState>,
) -> &'a str {
    let Some(block) = block else {
        return "terminal";
    };
    if block.creator_name != "com.superlogical.terminal" {
        return "placeholder";
    }
    match state
        .and_then(|s| s.pane_program(block))
        .unwrap_or("terminal")
    {
        "codex" => "openai",
        "nvim" => "neovim",
        "nu" => "nushell",
        "kubectl" => "kube",
        "psql" => "postgres",
        "python3" => "python",
        "sh" | "dash" | "ksh" | "csh" | "tcsh" | "ash" => "terminal",
        name => name,
    }
}

pub(super) fn program_icon(
    block: Option<&WorkspaceBlock>,
    state: Option<&WorkspaceState>,
    light_ink: bool,
    size: f32,
) -> gpui::AnyElement {
    glyph(program_name(block, state), light_ink, size).into_any_element()
}

pub(super) struct TabIcons {
    count: usize,
    color: String,
    shell: String,
}

impl TabIcons {
    pub(super) fn new(prefs: &Preferences, vertical: bool) -> Self {
        Self {
            count: (prefs.integer(opt::ICON_COUNT) as usize).min(if vertical { 3 } else { 5 }),
            color: prefs.text(opt::ICON_COLOR).to_owned(),
            shell: prefs.text(opt::SHELL_ICON).to_owned(),
        }
    }
}

pub(super) fn tab_icons(
    tab: &WorkspaceWindow,
    state: &WorkspaceState,
    c: Chrome,
    options: &TabIcons,
    active_tab: bool,
    cx: &mut gpui::App,
) -> Option<gpui::AnyElement> {
    if options.count == 0 {
        return None;
    }
    let first = tab.title_block();
    let mut blocks = Vec::with_capacity(options.count);
    if let Some(focused) = first {
        blocks.push(focused);
    }
    for block in tab.layers.iter().flat_map(|l| &l.blocks) {
        if blocks.len() == options.count {
            break;
        }
        if first.is_none_or(|b| b.block_id != block.block_id) {
            blocks.push(block);
        }
    }
    let count = blocks.len().max(1);
    let mut stack = div()
        .relative()
        .flex_shrink_0()
        .when(count > 1, |s| s.mr(px(5.)))
        .h(px(19.))
        .w(px(23. + 5. * (count - 1) as f32));
    for i in (0..count).rev() {
        let block = blocks.get(i).copied();
        let name = program_name(block, Some(state));
        let colored = match options.color.as_str() {
            "never" => false,
            "activeTabs" => active_tab,
            "activePanes" => first
                .zip(block)
                .is_some_and(|(a, b)| a.block_id == b.block_id),
            _ => true,
        };
        let mut glyph_ink = None;
        let (mut paper, mut light_ink) = match name {
            "openai" => (0xf6f5f0, false),
            "bun" => (0xf8eedc, false),
            "bash" | "fish" | "nushell" | "zsh" | "node" => (0x538957, true),
            "python" => (0x507e9a, true),
            _ => (if c.dark { 0x424648 } else { 0xe4e8e4 }, c.dark),
        };
        if !colored {
            paper = blend(c.panel, c.text, 0.12);
            light_ink = c.dark;
        } else if matches!(name, "terminal" | "bash" | "fish" | "zsh" | "nushell") {
            match options.shell.as_str() {
                "theme" => {
                    paper = c.terminal_bg;
                    glyph_ink = Some(c.terminal_fg);
                }
                "accent" => {
                    paper = c.accent;
                    light_ink = (paper >> 16) < 150;
                }
                _ => {}
            }
        }
        stack = stack.child(
            div()
                .absolute()
                .left(px(i as f32 * 5.))
                .top(px(i.min(1) as f32))
                .w(px(23.))
                .h(px(18. - i.min(1) as f32 * 2.))
                .rounded(px(4.5))
                .border_1()
                .border_color(rgb(c.line))
                .bg(rgb(paper))
                .flex()
                .items_center()
                .justify_center()
                .child(match glyph_ink {
                    Some(ink) => tinted_glyph(name, ink, cx),
                    None => glyph(name, light_ink, 12.).into_any_element(),
                }),
        );
    }
    Some(stack.into_any_element())
}

fn tinted_glyph(name: &str, ink: u32, cx: &mut gpui::App) -> gpui::AnyElement {
    use std::sync::Mutex;
    type Cache = Mutex<HashMap<(usize, u32), Arc<gpui::RenderImage>>>;
    static TINTED: OnceLock<Cache> = OnceLock::new();
    let index = glyph_names().binary_search(&name).unwrap_or(0);
    let Some((_, alpha, width)) = program_glyphs() else {
        return div().into_any_element();
    };
    let mut cache = TINTED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if cache.len() >= 256 && !cache.contains_key(&(index, ink)) {
        let evicted: Vec<_> = cache.drain().map(|(_, image)| image).collect();
        // Evict after this frame has finished painting.
        cx.defer(move |cx| {
            for image in evicted {
                cx.drop_image(image, None);
            }
        });
    }
    let image = cache
        .entry((index, ink))
        .or_insert_with(|| {
            let tile = width / 16;
            let x = (index % 16) as u32 * tile;
            let y = (index / 16) as u32 * tile;
            let pixels = image::RgbaImage::from_fn(tile, tile, |dx, dy| {
                image::Rgba([
                    ink as u8,
                    (ink >> 8) as u8,
                    (ink >> 16) as u8,
                    alpha[((y + dy) * width + x + dx) as usize],
                ])
            });
            Arc::new(gpui::RenderImage::new([image::Frame::new(pixels)]))
        })
        .clone();
    img(image).size(px(12.)).into_any_element()
}
