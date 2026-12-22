//! Workspace toolbar, tab strip, and pane cards.
use super::*;
use crate::settings::options::appearance as opt;
use ghostty_vt::terminal::ProgressState;
use gpui::SharedString;
use gpui::{App, fill, img, point, size};
use rex_client::terminal::TerminalProgress;
use std::sync::{Arc, OnceLock};

pub(super) const TOOLBAR_SIZE: f32 = 42.;
const INACTIVE_CHROME_OPACITY: f32 = 0.72;
pub(super) const TAB_HEIGHT: f32 = 29.;
pub(super) const ACTION_WIDTH: f32 = 24.;
pub(super) const ACTION_HEIGHT: f32 = 25.;

#[derive(Clone, Copy)]
pub(crate) struct Chrome {
    pub(super) dark: bool,
    pub(super) specular: bool,
    active_window: bool,
    pub(crate) background_alpha: u8,
    pub(crate) accent: u32,
    progress_error: u32,
    progress_pause: u32,
    terminal_bg: u32,
    terminal_fg: u32,
    pub(crate) background: u32,
    pub(crate) panel: u32,
    pub(crate) tab_well: u32,
    pub(crate) selected: u32,
    pub(crate) line: u32,
    pub(crate) text: u32,
    pub(crate) muted: u32,
    pub(crate) hover: u32,
}

impl Chrome {
    pub(crate) fn appearance(window: &Window, cx: &App) -> Self {
        let theme = crate::config::theme::current(window, cx);
        let prefs = cx.global::<Preferences>();
        let dark = theme.dark;
        let active_window = window.is_window_active();
        let background_alpha = crate::config::theme::appearance::alpha(
            crate::quick_terminal::opacity(window, false, cx),
        );
        let terminal_bg = theme.background_color();
        let terminal_fg = theme.foreground_color();
        let colors = crate::config::theme::appearance::Colors::resolve(
            &theme,
            prefs.flag(opt::TINT),
            prefs.text(opt::STYLE),
        );
        Self {
            dark,
            active_window,
            specular: prefs.text(opt::STYLE) == "glass" && prefs.flag(opt::SPECULAR),
            background_alpha,
            accent: colors.accent,
            progress_error: theme.palette_color(1),
            progress_pause: theme.palette_color(3),
            terminal_bg,
            terminal_fg,
            background: colors.background,
            panel: colors.panel,
            tab_well: colors.field,
            selected: colors.selected,
            line: colors.line,
            text: colors.text,
            muted: colors.muted,
            hover: colors.hover,
        }
    }
}

pub(super) fn specular_edge() -> gpui::Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(1.))
        .bg(gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(gpui::rgba(0xffffff60), 0.),
            gpui::linear_color_stop(gpui::rgba(0xffffff00), 1.),
        ))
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

pub(crate) fn blend(a: u32, b: u32, weight: f32) -> u32 {
    let channel = |shift: usize| {
        let from = ((a >> shift) & 255) as f32;
        let to = ((b >> shift) & 255) as f32;
        (from + (to - from) * weight.clamp(0., 1.)).round() as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

pub(super) fn sidebar_text_size(prefs: &Preferences) -> f32 {
    match prefs.text(opt::SIDEBAR_SIZE) {
        "small" => 11.,
        "medium" => 13.,
        "large" => 16.,
        _ => 13. * super::system_appearance::text_scale().clamp(0.5, 3.),
    }
}

type Strokes = &'static [&'static [(u8, u8)]];

pub(crate) const SEARCH: Strokes = &[
    &[
        (2, 6),
        (3, 3),
        (6, 2),
        (9, 3),
        (10, 6),
        (9, 9),
        (6, 10),
        (3, 9),
        (2, 6),
    ],
    &[(9, 9), (14, 14)],
];

pub(crate) fn line_icon(strokes: Strokes) -> gpui::AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let color = window.text_style().color;
            let thickness = px(1.5);
            let diagonal = strokes.iter().any(|stroke| {
                stroke
                    .windows(2)
                    .any(|edge| edge[0].0 != edge[1].0 && edge[0].1 != edge[1].1)
            });
            if diagonal {
                let mut path = gpui::PathBuilder::stroke(thickness);
                let position = |(x, y)| bounds.origin + point(px(f32::from(x)), px(f32::from(y)));
                for stroke in strokes {
                    let Some((&first, rest)) = stroke.split_first() else {
                        continue;
                    };
                    let closed = rest.len() > 1 && rest.last() == Some(&first);
                    path.move_to(position(first));
                    for &next in &rest[..rest.len() - usize::from(closed)] {
                        path.line_to(position(next));
                    }
                    if closed {
                        path.close();
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
                return;
            }
            for stroke in strokes {
                for segment in stroke.windows(2) {
                    let [(x, y), (nx, ny)] =
                        [segment[0], segment[1]].map(|(x, y)| (f32::from(x), f32::from(y)));
                    let origin = bounds.origin
                        + point(
                            px(x.min(nx)) - thickness / 2.,
                            px(y.min(ny)) - thickness / 2.,
                        );
                    window.paint_quad(fill(
                        Bounds::new(
                            origin,
                            size(
                                px((nx - x).abs()) + thickness,
                                px((ny - y).abs()) + thickness,
                            ),
                        ),
                        color,
                    ));
                }
            }
        },
    )
    .size(px(16.))
    .flex_shrink_0()
    .into_any_element()
}

pub(crate) fn sidebar_icon(right: bool) -> gpui::AnyElement {
    const OUTLINE: &[(u8, u8)] = &[(1, 2), (15, 2), (15, 14), (1, 14), (1, 2)];
    if right {
        line_icon(&[OUTLINE, &[(11, 2), (11, 14)]])
    } else {
        line_icon(&[OUTLINE, &[(5, 2), (5, 14)]])
    }
}

pub(crate) fn menu_icon() -> gpui::AnyElement {
    line_icon(&[&[(1, 3), (15, 3)], &[(1, 8), (15, 8)], &[(1, 13), (15, 13)]])
}

pub(crate) fn window_corner_radius(window: &Window) -> Pixels {
    if !window.is_fullscreen()
        && !window.is_maximized()
        && matches!(window.window_decorations(), Decorations::Client { tiling } if !tiling.is_tiled())
    {
        px(12.)
    } else {
        px(0.)
    }
}

pub(crate) fn paint_window_surface(bounds: Bounds<Pixels>, color: gpui::Rgba, window: &mut Window) {
    let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
    let quad = gpui::fill(viewport, color).corner_radii(window_corner_radius(window));
    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
        window.paint_quad(quad);
    });
}

/// Put these hit areas last on the window root, above the title bar and pane input.
pub(crate) fn window_resize_handles(window: &Window) -> impl Iterator<Item = gpui::Div> + use<> {
    use gpui::ResizeEdge::*;

    let tiled = match window.window_decorations() {
        Decorations::Client { tiling } if !window.is_fullscreen() && !window.is_maximized() => {
            tiling
        }
        _ => gpui::Tiling::tiled(),
    };
    [
        (Top, !tiled.top),
        (Bottom, !tiled.bottom),
        (Left, !tiled.left),
        (Right, !tiled.right),
        (TopLeft, !tiled.top && !tiled.left),
        (TopRight, !tiled.top && !tiled.right),
        (BottomLeft, !tiled.bottom && !tiled.left),
        (BottomRight, !tiled.bottom && !tiled.right),
    ]
    .into_iter()
    .filter(|(_, enabled)| *enabled)
    .map(|(edge, _)| {
        let grip = div().absolute().occlude();
        let border = px(5.);
        let corner = px(12.);
        let grip = match edge {
            Top => grip.top_0().left_0().right_0().h(border).cursor_ns_resize(),
            Bottom => grip
                .bottom_0()
                .left_0()
                .right_0()
                .h(border)
                .cursor_ns_resize(),
            Left => grip
                .left_0()
                .top_0()
                .bottom_0()
                .w(border)
                .cursor_ew_resize(),
            Right => grip
                .right_0()
                .top_0()
                .bottom_0()
                .w(border)
                .cursor_ew_resize(),
            TopLeft => grip.top_0().left_0().size(corner).cursor_nwse_resize(),
            TopRight => grip.top_0().right_0().size(corner).cursor_nesw_resize(),
            BottomLeft => grip.bottom_0().left_0().size(corner).cursor_nesw_resize(),
            BottomRight => grip.bottom_0().right_0().size(corner).cursor_nwse_resize(),
        };
        grip.on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.start_window_resize(edge);
            cx.stop_propagation();
        })
    })
}

pub(crate) fn window_controls(window: &Window, text: u32, hover: u32) -> gpui::AnyElement {
    window_control_stack(window, text, hover, false)
}

fn window_control_stack(
    window: &Window,
    text: u32,
    hover: u32,
    vertical: bool,
) -> gpui::AnyElement {
    const MINIMIZE: Strokes = &[&[(3, 10), (13, 10)]];
    const MAXIMIZE: Strokes = &[&[(3, 3), (13, 3), (13, 13), (3, 13), (3, 3)]];
    const RESTORE: Strokes = &[
        &[(5, 3), (13, 3), (13, 11)],
        &[(3, 5), (11, 5), (11, 13), (3, 13), (3, 5)],
    ];
    let maximize = if window.is_maximized() {
        ("Restore", WindowControlArea::Max, RESTORE)
    } else {
        ("Maximize", WindowControlArea::Max, MAXIMIZE)
    };
    let mut buttons = div()
        .flex()
        .when(vertical, |stack| stack.flex_col())
        .items_center()
        .flex_shrink_0()
        .gap(px(2.));
    for (name, area, strokes) in [
        ("Minimize", WindowControlArea::Min, MINIMIZE),
        maximize,
        ("Close Window", WindowControlArea::Close, &[]),
    ] {
        buttons = buttons.child(
            div()
                .id(name)
                .w(px(30.))
                .h(px(28.))
                .rounded(px(4.))
                .text_color(rgb(text))
                .window_control_area(area)
                .flex()
                .items_center()
                .justify_center()
                .hover(move |s| match area {
                    WindowControlArea::Close => s.bg(rgb(0xb12f38)).text_color(rgb(0xffffff)),
                    _ => s.bg(rgb(hover)),
                })
                .tooltip(move |window, cx| hint(name, window, cx))
                .child(if area == WindowControlArea::Close {
                    div()
                        .text_size(px(18.))
                        .line_height(px(16.))
                        .child("×")
                        .into_any_element()
                } else {
                    line_icon(strokes)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    match area {
                        WindowControlArea::Close => window.remove_window(),
                        WindowControlArea::Min => window.minimize_window(),
                        _ => window.zoom_window(),
                    }
                }),
        );
    }
    buttons.into_any_element()
}

fn tab_pill_shown(fill: bool, count: usize) -> bool {
    !fill || count > 1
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
                action == "client.sidebar.toggle" && self.sidebar_visible,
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
                "client.sidebar.toggle" => {
                    sidebar_icon(cx.global::<Preferences>().toolbar_layout == ToolbarLayout::Right)
                }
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
                action == "client.sidebar.toggle" && !self.sidebar_visible,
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
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let prefs = cx.global::<Preferences>();
        if prefs.flag(opt::HIDE_SINGLE_TAB) && self.tab_destinations(vertical, cx).len() == 1 {
            return div().into_any_element();
        }
        let destinations = (!self.tab_hints.is_empty()).then(|| {
            let across = self.sidebar
                && self.pinned_tab.is_none()
                && !prefs.flag(opt::GO_TO_TAB_CURRENT_SESSION);
            self.tab_destinations(across, cx)
        });
        let fill = !vertical && prefs.flag(opt::FILL);
        let prefer_generated = prefs.flag(crate::settings::options::terminal::PREFER_GENERATED);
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
        let reserve_status = vertical && prefs.flag(crate::settings::options::activity::TABS);
        let icons = TabIcons::new(prefs, vertical);
        let text_size = if vertical {
            sidebar_text_size(prefs)
        } else {
            13.
        };
        let count_tabs = view.map_or(0, |view| view.windows.len());
        let tab_background = tab_pill_shown(fill, count_tabs);
        let duration = super::appearance::duration(prefs);
        let animate = current_session && tab_background && duration > 0.;
        let measure = animate.then(super::appearance_motion::TabMeasure::default);
        if measure.is_none() && (current_session || !vertical) {
            *self.appearance.tab_indicator[usize::from(vertical)].borrow_mut() =
                super::appearance_motion::TabIndicator::default();
        }
        let mut bar = div()
            .id(gpui::SharedString::from(
                if let Some(view) = view.filter(|_| vertical) {
                    format!("sidebar-tabs:{}", view.session_id)
                } else {
                    "tabs".to_owned()
                },
            ))
            .relative()
            .when(fill, |s| s.flex_1())
            .min_w_0()
            .flex()
            .items_center()
            .when(vertical, |s| s.flex_col().w_full().flex_shrink_0())
            .when(vertical && !c.active_window, |s| {
                s.opacity(INACTIVE_CHROME_OPACITY)
            })
            .when(!vertical, |s| {
                s.overflow_x_scroll()
                    .track_scroll(&self.appearance.tab_scroll)
                    .rounded_full()
                    .when(tab_background, |s| s.bg(rgb(c.tab_well)))
                    .p(px(2.))
            })
            .children(measure.clone().map(|measure| {
                super::appearance_motion::tab_pill_background(measure, c, vertical)
            }));
        if let (Some(state), Some(view)) = (&host.session.state, view) {
            let active = current_session.then(|| self.tab()).flatten();
            for (i, tab) in view.windows.iter().enumerate() {
                if current_session
                    && self
                        .pinned_tab
                        .as_ref()
                        .is_some_and(|id| *id != tab.window_id)
                {
                    continue;
                }
                let selected = active.is_some_and(|t| t.window_id == tab.window_id);
                let id = tab.window_id.clone();
                let session = view.session_id.clone();
                let tab_hint = destinations.as_ref().and_then(|tabs| {
                    let index = tabs
                        .iter()
                        .position(|(h, s, t)| *h == host_id && *s == session && *t == id)?;
                    self.tab_hints.get(&(index as i64 + 1)).or_else(|| {
                        (index + 1 == tabs.len())
                            .then(|| self.tab_hints.get(&-1))
                            .flatten()
                    })
                });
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
                let tab_text = match cwd {
                    Some(path) => {
                        let text = format!("{title} {path}");
                        let suffix = title.len()..text.len();
                        gpui::StyledText::new(text).with_highlights([(suffix, rgb(c.muted).into())])
                    }
                    None => gpui::StyledText::new(title.clone()),
                };
                let progress = Self::tab_progress(host, tab, cx);
                let (activity, message) = Self::tab_activity_label(host, tab, c, cx)
                    .map(|(dot, msg)| (Some(dot), msg))
                    .unwrap_or_default();
                let activity = activity.or_else(|| {
                    reserve_status.then(|| {
                        div()
                            .size(px(super::activity::ACTIVITY_DOT_SIZE))
                            .flex_shrink_0()
                            .into_any_element()
                    })
                });
                bar = bar.child(
                    div()
                        .id(gpui::SharedString::from(id.clone()))
                        .h(px(TAB_HEIGHT))
                        .flex_shrink_0()
                        .when(!vertical && !fill, |s| {
                            s.max_w(px(232.)).when(message.is_some(), |s| s.w(px(232.)))
                        })
                        .when(fill, |s| s.flex_1().min_w_0())
                        .when(fill && can_close, |s| s.min_w(px(112.)))
                        .px(px(11.))
                        .when(can_close || vertical, |s| {
                            s.pr(px(if vertical { 0. } else { 6. }))
                        })
                        .gap(px(9.))
                        .flex()
                        .items_center()
                        .rounded(px(if vertical { 7. } else { 15. }))
                        .when_some(progress, |pill, progress| {
                            pill.relative().overflow_hidden().child(progress_bar(
                                progress,
                                c,
                                false,
                                px(if vertical { 4. } else { 8. }),
                            ))
                        })
                        .when(vertical, |s| s.w_full())
                        .cursor_pointer()
                        .when(selected && tab_background, |tab| {
                            if let Some(measure) = &measure {
                                tab.relative()
                                    .child(super::appearance_motion::measure_tab_pill(
                                        measure.clone(),
                                        self.appearance.tab_indicator[usize::from(vertical)]
                                            .clone(),
                                        (view.session_id.clone(), vertical),
                                        id.clone(),
                                        duration,
                                    ))
                            } else {
                                tab.bg(rgb(c.selected)).shadow_sm()
                            }
                        })
                        .when(grouped && !selected, |tab| tab.bg(rgb(c.selected)))
                        .text_color(rgb(if selected || grouped { c.text } else { c.muted }))
                        .when(!selected && !grouped, |s| {
                            s.hover(move |h| h.bg(rgb(c.hover)))
                        })
                        .when_some(tab_hint, |pill, key| {
                            pill.child(
                                div()
                                    .rounded_sm()
                                    .px_1()
                                    .bg(rgb(c.panel))
                                    .text_size(px(11.))
                                    .child(key.clone()),
                            )
                        })
                        .children(tab_icons(tab, state, c, &icons, selected, cx))
                        .child(message.unwrap_or_else(|| {
                            div()
                                .min_w_0()
                                .when(vertical || fill, |s| s.flex_grow())
                                .truncate()
                                .text_size(px(text_size))
                                .child(tab_text)
                                .into_any_element()
                        }))
                        .children(activity)
                        .map(|pill| {
                            if current_host
                                && self.connection.pane_registry.detached.contains_key(&id)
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
                            let pill = self.draggable_tab(
                                pill,
                                &view.session_id,
                                tab,
                                &title,
                                vertical,
                                cx,
                            );
                            self.with_context_menu(
                                pill,
                                super::context_menu::MenuTarget::Tab {
                                    session: view.session_id.clone(),
                                    id: id.clone(),
                                },
                                cx,
                            )
                        })
                        .when(can_close, |pill| {
                            let target = id.clone();
                            let session = session.clone();
                            pill.child(
                                div()
                                    .id("close-tab")
                                    .w(px(if vertical { ACTION_WIDTH } else { 20. }))
                                    .h(px(if vertical { ACTION_HEIGHT } else { 20. }))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(rgb(c.line)))
                                    .tooltip(|window, cx| {
                                        hint("Close Tab and All Panes", window, cx)
                                    })
                                    .child(chrome_glyph("ui-close", c))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |ui, _, window, cx| {
                                        cx.stop_propagation();
                                        ui.close_tabs_on(
                                            host_id,
                                            session.clone(),
                                            vec![target.clone()],
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        })
                        .when(vertical && !can_close, |pill| {
                            pill.child(
                                div()
                                    .w(px(ACTION_WIDTH))
                                    .h(px(ACTION_HEIGHT))
                                    .flex_shrink_0(),
                            )
                        })
                        .on_click(
                            cx.listener(move |ui, event: &gpui::ClickEvent, window, cx| {
                                if ui.connection.identity.id != host_id {
                                    ui.select_attached_host(host_id, window, cx);
                                }
                                if ui.connection.identity.id != host_id
                                    || ui.select_tab_range(
                                        &session,
                                        &id,
                                        event.modifiers().shift,
                                        cx,
                                    )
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
                                        window,
                                        cx,
                                    );
                                }
                            }),
                        ),
                );
            }
        }
        if vertical {
            bar.into_any_element()
        } else {
            div()
                .relative()
                .flex()
                .min_w_0()
                .when(fill, |rail| rail.flex_1())
                .child(bar.flex_1())
                .child(self.floating_tab_region(0, c))
                .into_any_element()
        }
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
        let toolbar_layout = prefs.toolbar_layout;
        let top = toolbar_layout == ToolbarLayout::Top;
        let tabs_fill = !self.sidebar && prefs.flag(opt::FILL);
        if !self.sidebar
            && let Some(view) = view
            && let Some(tab) = self.tab()
            && self.appearance.last_tab_in_strip.as_ref() != Some(&tab.window_id)
            && let Some(index) = view
                .windows
                .iter()
                .position(|t| t.window_id == tab.window_id)
        {
            let indicator = usize::from(
                tab_pill_shown(tabs_fill, view.windows.len())
                    && super::appearance::duration(prefs) > 0.,
            );
            let index = if self.pinned_tab.is_some() { 0 } else { index };
            self.appearance.tab_scroll.scroll_to_item(index + indicator);
            self.appearance.last_tab_in_strip = Some(tab.window_id.clone());
        }
        let selector_bounds = self.appearance.session_selector_bounds.clone();
        let controls = div()
            .size_full()
            .when(!c.active_window, |s| s.opacity(INACTIVE_CHROME_OPACITY))
            .when(self.sidebar, |s| s.flex_col().py(px(7.)))
            .when(!self.sidebar, |s| s.px(px(6.)).pt(px(3.)))
            .gap(px(8.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .child(self.action_button(
                if self.sidebar_visible {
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
                    .when(self.sidebar, |s| {
                        s.size(px(28.))
                            .justify_center()
                            .tooltip(|window, cx| hint("Switch Session", window, cx))
                    })
                    .when(!self.sidebar, |s| {
                        s.max_w(px(220.)).px(px(5.)).h(px(36.)).gap(px(6.))
                    })
                    .cursor_pointer()
                    .rounded(px(6.))
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .child(chrome_glyph("ui-host", c))
                    .when(!self.sidebar, |selector| {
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
            .when(!self.sidebar, |s| {
                s.child(self.tabs(&self.connection, view, c, false, cx))
            })
            .when(self.can("client.tab.new", &Value::Null), |s| {
                s.child(self.action_button("New Tab", "+", "client.tab.new", c, cx))
            })
            .child(
                div()
                    .id("drag-toolbar")
                    .when(self.sidebar, |s| s.w_full())
                    .when(!self.sidebar, |s| s.h_full().min_w(px(12.)))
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
                |s| s.child(window_control_stack(window, c.text, c.hover, self.sidebar)),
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
            .when(self.sidebar, |s| s.w(px(TOOLBAR_SIZE)).h_full())
            .when(!self.sidebar, |s| s.w_full().h(px(TOOLBAR_SIZE)))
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
        let (padding_x, padding_y) = (f32::from(prefs.padding_x), f32::from(prefs.padding_y));
        let show_buttons =
            (selected || prefs.inactive_pane_buttons) && !self.connection.identity.read_only;
        let compact = crate::quick_terminal::compact(window, cx);
        let pane_radius = super::appearance::pane_radius(compact);
        let inner_radius = pane_radius - px(1.);
        let header_height = px(if compact { 24. } else { 34. });
        let header_mode = prefs.text(
            if crate::quick_terminal::is_window(window.window_handle(), cx) {
                crate::options::desktop::QUICK_HEADER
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
            if prefs.options.contains_key(opt::PANE_OPACITY) {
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
        let fill = prefs.text(opt::PADDING_COLOR);
        let pane = self
            .connection
            .pane_registry
            .terminals
            .get(&block.block_id)
            .map(|p| p.read(cx));
        let frame = pane.and_then(TerminalPane::displayed_frame);
        let progress = pane.and_then(TerminalPane::progress);
        let colors = frame.and_then(|frame| frame.program_edge_colors(fill));
        let terminal_background = frame
            .filter(|_| fill != "off")
            .map_or(c.terminal_bg, |frame| frame.background);
        let edges = colors.unwrap_or([terminal_background; 4]).map(|color| {
            if fade_surface {
                blend(color, c.panel, 1. - surface_opacity)
            } else {
                color
            }
        });
        let header_color = if prefs.flag(opt::PROGRAM_HEADER) && colors.is_some() {
            edges[2]
        } else if fade_surface {
            blend(c.terminal_bg, c.panel, 1. - surface_opacity)
        } else {
            c.terminal_bg
        };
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
                        prefs.flag(crate::settings::options::terminal::PREFER_GENERATED),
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
            .h(header_height)
            .pl(px(11.))
            .pr(px(6.))
            .gap(px(4.))
            .flex_shrink_0()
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
        header = header.children(self.render_pane_plugin_slot(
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
            .rounded_t(inner_radius)
            .bg(gpui::rgba((header_color << 8) | u32::from(header_alpha)))
            .when(fade_surface, |header| header.opacity(surface_opacity))
            .when_some(progress.filter(|_| dock_header), |header, progress| {
                header
                    .relative()
                    .child(progress_bar(progress, c, false, px(0.)))
            });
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
        let pane_footers = self.render_pane_plugin_slot(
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
                !self.connection.pane_registry.terminals.contains_key(&id),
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
            let defer = visual.moving || self.appearance.sidebar_motion.is_some();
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
            let paint_padding = canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let x = px(padding_x).min(bounds.size.width / 2.);
                    let top =
                        if dock_header { px(0.) } else { px(padding_y) }.min(bounds.size.height);
                    let bottom = px(padding_y).min(bounds.size.height - top);
                    let middle_top = bounds.top() + top;
                    let middle_bottom = bounds.bottom() - bottom;
                    let rect = |left, top, right, bottom| {
                        Bounds::from_corners(point(left, top), point(right, bottom))
                    };
                    let regions = [
                        rect(bounds.left(), middle_top, bounds.left() + x, middle_bottom),
                        rect(
                            bounds.right() - x,
                            middle_top,
                            bounds.right(),
                            middle_bottom,
                        ),
                        rect(bounds.left(), bounds.top(), bounds.right(), middle_top),
                        rect(
                            bounds.left(),
                            middle_bottom,
                            bounds.right(),
                            bounds.bottom(),
                        ),
                    ];
                    let radii = gpui::Corners {
                        top_left: body_top_radius,
                        top_right: body_top_radius,
                        bottom_left: body_bottom_radius,
                        bottom_right: body_bottom_radius,
                    }
                    .clamp_radii_for_quad_size(bounds.size);
                    for (region, color) in regions.into_iter().zip(edges) {
                        if !region.is_empty() {
                            window.with_content_mask(
                                Some(gpui::ContentMask { bounds: region }),
                                |window| {
                                    window.paint_quad(
                                        gpui::fill(
                                            bounds,
                                            gpui::rgba((color << 8) | u32::from(pane_alpha)),
                                        )
                                        .corner_radii(radii),
                                    );
                                },
                            );
                        }
                    }
                },
            )
            .absolute()
            .inset_0();
            body = body.child(
                div()
                    .min_h_0()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .relative()
                    .child(paint_padding)
                    .when(!dock_header, |s| {
                        s.child(div().h(px(padding_y)).flex_shrink_0())
                    })
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .child(div().w(px(padding_x)).h_full().flex_shrink_0())
                            .child(
                                div()
                                    .id("grid")
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .overflow_hidden()
                                    .child(view)
                                    .when(fade_content, |s| {
                                        // Tint the finished grid once so opaque Kitty patches
                                        // still cover older images underneath them.
                                        s.child(div().absolute().inset_0().bg(gpui::rgba(
                                            (header_color << 8) | u32::from(content_tint),
                                        )))
                                    }),
                            ),
                    )
                    .child(div().h(px(padding_y)).flex_shrink_0())
                    .overflow_hidden(),
            );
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
            let dispatch =
                self.plugin_dispatch_for(&surface.plugin_id, &surface.surface_id, Some(target), cx);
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
                .pane_errors
                .get(&id)
                .cloned()
                .unwrap_or_else(|| format!("Unsupported block · {}", block.creator_name));
            body = body.child(div().p_2().text_color(rgb(c.muted)).child(message));
        }
        let pane_overlays = self.render_pane_plugin_slot(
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
            .when(c.specular, |card| card.child(specular_edge()))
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
                            && cx.global::<Preferences>().focus_follows_mouse
                            && ui.active_id() != Some(hover_id.as_str())
                            && window.is_window_active()
                            && ui.picker.is_none()
                            && ui.prompt.is_none()
                            && ui.divider_drag.is_none()
                            && ui.floating_drag.is_none()
                            && super::pane_drag::PaneDrag::active(cx).is_none()
                        {
                            ui.choose_pane(hover_id.clone(), window, cx);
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
                || !self
                    .connection
                    .pane_registry
                    .terminals
                    .get(id)
                    .is_some_and(|pane| {
                        let pane = pane.read(cx);
                        pane.bounds.contains(&event.position)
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
                event,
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
        self.choose_pane(id.to_owned(), window, cx);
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

fn program_icon(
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

struct Hint(SharedString);
impl Render for Hint {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        div()
            .max_w(px(360.))
            .bg(rgb(c.panel))
            .text_color(rgb(c.text))
            .text_size(px(11.))
            .rounded(px(4.))
            .px_2()
            .py_1()
            .child(self.0.clone())
    }
}
pub(crate) fn hint(
    text: impl Into<SharedString>,
    _: &mut Window,
    cx: &mut gpui::App,
) -> gpui::AnyView {
    cx.new(|_| Hint(text.into())).into()
}
