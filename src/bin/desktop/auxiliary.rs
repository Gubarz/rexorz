use crate::{
    config::preferences::Preferences,
    workspace::workspace_ui::{window_controls, window_corner_radius},
};
use gpui::{
    Context, Decorations, Div, FontWeight, MouseButton, SharedString, Window,
    WindowBackgroundAppearance, WindowControlArea, WindowDecorations, WindowOptions, div,
    prelude::*, px, rgb,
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
