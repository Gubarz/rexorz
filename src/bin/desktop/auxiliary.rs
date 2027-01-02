use crate::{
    config::preferences::Preferences,
    presentation::{Strokes, hint, line_icon},
};
use gpui::{
    Bounds, Context, Decorations, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, Window,
    WindowBackgroundAppearance, WindowControlArea, WindowDecorations, WindowOptions, div, point,
    prelude::FluentBuilder, px, rgb,
};

pub(crate) const TITLEBAR_HEIGHT: f32 = 36.;

pub(crate) fn options() -> WindowOptions {
    WindowOptions {
        app_id: Some("rexorz".into()),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

pub(crate) fn observe_theme<T: 'static>(window: &mut Window, cx: &mut Context<T>) {
    cx.observe_global_in::<Preferences>(window, |_, _, cx| cx.notify())
        .detach();
    cx.observe_window_appearance(window, |_, _, cx| cx.notify())
        .detach();
}

pub(crate) fn frame(window: &Window, background: u32, text: u32) -> Div {
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .rounded(window_corner_radius(window))
        .flex()
        .flex_col()
        .bg(rgb(background))
        .text_color(rgb(text))
        .text_size(px(13.))
}

pub(crate) fn file_label(
    name: SharedString,
    width: gpui::Pixels,
    window: &Window,
    cx: &gpui::App,
) -> SharedString {
    cx.text_system()
        .line_wrapper(window.text_style().font(), px(13.))
        .truncate_line(name, width, "…", &mut Vec::new())
}

pub(crate) fn titlebar(
    window: &Window,
    title: impl Into<SharedString>,
    text: u32,
    hover: u32,
) -> Div {
    div()
        .h(px(TITLEBAR_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .pr(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .px(px(14.))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .window_control_area(WindowControlArea::Drag)
                .on_mouse_down(MouseButton::Left, |event, window, _| {
                    if event.click_count == 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                })
                .child(div().min_w_0().truncate().child(title.into())),
        )
        .when(
            matches!(window.window_decorations(), Decorations::Client { .. })
                && !window.is_fullscreen(),
            |bar| bar.child(window_controls(window, text, hover)),
        )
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
    use gpui::ResizeEdge::{Bottom, BottomLeft, BottomRight, Left, Right, Top, TopLeft, TopRight};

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

pub(crate) fn window_control_stack(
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
