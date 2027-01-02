//! Shared desktop colors, tooltips and line icons.
use crate::config::preferences::Preferences;
use gpui::{
    App, AppContext, Bounds, Context, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, canvas, div, fill, point, px, rgb, size,
};
use rex_config::{options::appearance as opt, theme::appearance::Colors};

#[derive(Clone, Copy)]
pub(crate) struct Chrome {
    pub(crate) dark: bool,
    pub(crate) specular: bool,
    pub(crate) active_window: bool,
    pub(crate) background_alpha: u8,
    pub(crate) accent: u32,
    pub(crate) progress_error: u32,
    pub(crate) progress_pause: u32,
    pub(crate) terminal_bg: u32,
    pub(crate) terminal_fg: u32,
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
        let colors = Colors::resolve(&theme, prefs.flag(opt::TINT), prefs.text(opt::STYLE));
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

pub(crate) type Strokes = &'static [&'static [(u8, u8)]];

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
