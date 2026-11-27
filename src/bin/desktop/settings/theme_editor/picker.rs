//! GPU-rendered interactive HSV color picker (2D SV field, Hue bar, and R/G/B sliders).
use super::color_math::{from_channels, hsv_to_rgb, rgb_channels};
use crate::settings::{Colors, Settings};
use gpui::{
    BorderStyle, Bounds, Context, Corners, DispatchPhase, Div, Edges, Entity, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Window, canvas, div,
    linear_color_stop, linear_gradient, point, prelude::*, px, quad, rgb, rgba, size,
    transparent_black,
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DragControl {
    SvField,
    Hue,
    Red,
    Green,
    Blue,
}

#[derive(Clone, Copy)]
pub(super) struct PickerDrag {
    pub control: DragControl,
    pub bounds: Bounds<Pixels>,
}

const HUE_STOPS: [u32; 7] = [
    0xff0000, 0xffff00, 0x00ff00, 0x00ffff, 0x0000ff, 0xff00ff, 0xff0000,
];

fn normalized(pos: Point<Pixels>, bounds: Bounds<Pixels>) -> (f32, f32) {
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height).max(1.0);
    let x = (f32::from(pos.x - bounds.origin.x) / w).clamp(0.0, 1.0);
    let y = (f32::from(pos.y - bounds.origin.y) / h).clamp(0.0, 1.0);
    (x, y)
}

fn corner_inset(y: f32, height: f32, radius: f32) -> f32 {
    if y < radius {
        let dy = radius - y;
        (radius - (radius * radius - dy * dy).max(0.0).sqrt()).max(0.0)
    } else if height - y < radius {
        let dy = radius - (height - y);
        (radius - (radius * radius - dy * dy).max(0.0).sqrt()).max(0.0)
    } else {
        0.0
    }
}

fn paint_handle(window: &mut Window, center: Point<Pixels>, radius: f32, fill_rgb: u32) {
    let outer = radius + 2.0;
    window.paint_quad(quad(
        Bounds::new(
            point(center.x - px(outer), center.y - px(outer)),
            size(px(outer * 2.0), px(outer * 2.0)),
        ),
        Corners::all(px(outer)),
        rgba(0x00000088),
        Edges::default(),
        transparent_black(),
        BorderStyle::Solid,
    ));
    window.paint_quad(quad(
        Bounds::new(
            point(center.x - px(radius), center.y - px(radius)),
            size(px(radius * 2.0), px(radius * 2.0)),
        ),
        Corners::all(px(radius)),
        rgb(fill_rgb),
        Edges::all(px(2.0)),
        rgb(0xffffff),
        BorderStyle::Solid,
    ));
}

fn listen_for_picker_drag(window: &mut Window, view: Entity<Settings>, drag: PickerDrag) {
    window.on_mouse_event(
        move |event: &MouseDownEvent, phase: DispatchPhase, window, cx| {
            if phase.bubble()
                && event.button == MouseButton::Left
                && drag.bounds.contains(&event.position)
            {
                view.update(cx, |settings, cx| {
                    if let Some(editor) = &mut settings.theme_editor {
                        editor.drag = Some(drag);
                    }
                    settings.apply_picker_position(drag, event.position, cx);
                    settings.present_picker_drag(window, true, cx);
                });
                cx.stop_propagation();
            }
        },
    );
}

impl Settings {
    pub(super) fn present_picker_drag(
        &mut self,
        window: &mut Window,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        // Mirror workspace_ui::present_drag so continuous drags on X11 repaint
        // immediately without waiting for the next scheduled frame tick.
        if cx.compositor_name() != "X11" {
            return;
        }
        let now = Instant::now();
        let ready = force
            || self
                .theme_editor
                .as_ref()
                .and_then(|e| e.last_present)
                .is_none_or(|at| now.duration_since(at) >= Duration::from_millis(16));
        if ready && window.is_window_active() {
            if let Some(editor) = &mut self.theme_editor {
                editor.last_present = Some(now);
            }
            window.defer(cx, |window, cx| window.present_if_dirty(cx));
        }
    }

    pub(super) fn apply_picker_position(
        &mut self,
        drag: PickerDrag,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &mut self.theme_editor else {
            return;
        };
        let (nx, ny) = normalized(pos, drag.bounds);
        match drag.control {
            DragControl::SvField => {
                editor.hsv.1 = nx;
                editor.hsv.2 = 1.0 - ny;
                let rgb = hsv_to_rgb(editor.hsv.0, editor.hsv.1, editor.hsv.2);
                self.commit_picker_rgb(rgb, false, cx);
            }
            DragControl::Hue => {
                editor.hsv.0 = (nx * 360.0).min(359.999);
                let rgb = hsv_to_rgb(editor.hsv.0, editor.hsv.1, editor.hsv.2);
                self.commit_picker_rgb(rgb, false, cx);
            }
            DragControl::Red | DragControl::Green | DragControl::Blue => {
                let current = editor.active_rgb(cx);
                let (mut r, mut g, mut b) = rgb_channels(current);
                let channel = (nx * 255.0).round().clamp(0.0, 255.0) as u8;
                match drag.control {
                    DragControl::Red => r = channel,
                    DragControl::Green => g = channel,
                    DragControl::Blue => b = channel,
                    _ => unreachable!(),
                }
                self.commit_picker_rgb(from_channels(r, g, b), true, cx);
            }
        }
    }

    pub(in crate::settings) fn picker_drag_tracker(
        &self,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let view = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let view_move = view.clone();
                window.on_mouse_event(
                    move |event: &MouseMoveEvent, phase: DispatchPhase, window, cx| {
                        if !phase.capture() {
                            return;
                        }
                        let drag = view_move
                            .read(cx)
                            .theme_editor
                            .as_ref()
                            .and_then(|e| e.drag);
                        let Some(drag) = drag else { return };
                        if event.pressed_button == Some(MouseButton::Left) {
                            view_move.update(cx, |settings, cx| {
                                settings.apply_picker_position(drag, event.position, cx);
                                settings.present_picker_drag(window, false, cx);
                            });
                            cx.stop_propagation();
                        } else {
                            view_move.update(cx, |settings, _| {
                                if let Some(editor) = &mut settings.theme_editor {
                                    editor.drag = None;
                                }
                            });
                        }
                    },
                );
                let view_up = view;
                window.on_mouse_event(
                    move |event: &MouseUpEvent, phase: DispatchPhase, window, cx| {
                        if !phase.capture() || event.button != MouseButton::Left {
                            return;
                        }
                        let drag = view_up.read(cx).theme_editor.as_ref().and_then(|e| e.drag);
                        if let Some(drag) = drag {
                            view_up.update(cx, |settings, cx| {
                                settings.apply_picker_position(drag, event.position, cx);
                                if let Some(editor) = &mut settings.theme_editor {
                                    editor.drag = None;
                                }
                                settings.present_picker_drag(window, true, cx);
                            });
                            cx.stop_propagation();
                        }
                    },
                );
            },
        )
        .size_0()
        .into_any_element()
    }

    pub(super) fn color_picker_widget(
        &self,
        hue: f32,
        sat: f32,
        val: f32,
        current_rgb: u32,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let view = cx.entity();
        let sv_view = view.clone();
        let sv_square = canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let radius = 7.0_f32;
                let width = f32::from(bounds.size.width).max(1.0);
                let height = f32::from(bounds.size.height).max(1.0);
                // Render exact sRGB HSV at 1px vertical resolution inside the 1px border
                // so horizontal gradients avoid linear-alpha drift and follow the rounded
                // corner arc cleanly without corner bleed.
                let rows = (height.ceil() as usize).max(1);
                for i in 0..rows {
                    let y0 = (i as f32).max(0.5);
                    let y1 = ((i + 1) as f32).min(height - 0.5);
                    if y1 <= y0 {
                        continue;
                    }
                    let v = 1.0 - (i as f32 + 0.5) / rows as f32;
                    let left_color = rgb(hsv_to_rgb(hue, 0.0, v));
                    let right_color = rgb(hsv_to_rgb(hue, 1.0, v));
                    let inset = corner_inset(y0, height, radius)
                        .max(corner_inset(y1, height, radius))
                        .max(0.5);
                    let strip_w = (width - inset * 2.0).max(0.0);
                    if strip_w <= 0.0 {
                        continue;
                    }
                    let strip_bounds = Bounds::new(
                        point(bounds.origin.x + px(inset), bounds.origin.y + px(y0)),
                        size(px(strip_w), px((y1 - y0) + 0.35)),
                    );
                    let gradient = linear_gradient(
                        90.0,
                        linear_color_stop(left_color, 0.0),
                        linear_color_stop(right_color, 1.0),
                    );
                    window.paint_quad(quad(
                        strip_bounds,
                        Corners::default(),
                        gradient,
                        Edges::default(),
                        transparent_black(),
                        BorderStyle::Solid,
                    ));
                }
                window.paint_quad(quad(
                    bounds,
                    Corners::all(px(radius)),
                    transparent_black(),
                    Edges::all(px(1.0)),
                    rgb(c.line),
                    BorderStyle::Solid,
                ));
                let handle = point(
                    bounds.origin.x + px((sat * width).clamp(2.0, (width - 2.0).max(2.0))),
                    bounds.origin.y
                        + px(((1.0 - val) * height).clamp(2.0, (height - 2.0).max(2.0))),
                );
                paint_handle(window, handle, 6.0, current_rgb);

                listen_for_picker_drag(
                    window,
                    sv_view,
                    PickerDrag {
                        control: DragControl::SvField,
                        bounds,
                    },
                );
            },
        )
        .w_full()
        .h(px(164.))
        .cursor(gpui::CursorStyle::Crosshair);

        let hue_view = view.clone();
        let hue_bar = canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let width = f32::from(bounds.size.width).max(1.0);
                let height = f32::from(bounds.size.height).max(1.0);
                let radius = px(height / 2.0);
                let seg_w = width / 6.0;
                for i in 0..6 {
                    let x0 = i as f32 * seg_w;
                    let x1 = if i == 5 {
                        width
                    } else {
                        (i + 1) as f32 * seg_w + 0.5
                    };
                    let seg_bounds = Bounds::new(
                        point(bounds.origin.x + px(x0), bounds.origin.y),
                        size(px(x1 - x0), bounds.size.height),
                    );
                    let corners = match i {
                        0 => Corners {
                            top_left: radius,
                            bottom_left: radius,
                            top_right: px(0.),
                            bottom_right: px(0.),
                        },
                        5 => Corners {
                            top_left: px(0.),
                            bottom_left: px(0.),
                            top_right: radius,
                            bottom_right: radius,
                        },
                        _ => Corners::default(),
                    };
                    let gradient = linear_gradient(
                        90.0,
                        linear_color_stop(rgb(HUE_STOPS[i]), 0.0),
                        linear_color_stop(rgb(HUE_STOPS[i + 1]), 1.0),
                    );
                    window.paint_quad(quad(
                        seg_bounds,
                        corners,
                        gradient,
                        Edges::default(),
                        transparent_black(),
                        BorderStyle::Solid,
                    ));
                }
                window.paint_quad(quad(
                    bounds,
                    Corners::all(radius),
                    transparent_black(),
                    Edges::all(px(1.0)),
                    rgb(c.line),
                    BorderStyle::Solid,
                ));
                let pad = (height * 0.5).min(width * 0.5);
                let handle_x = ((hue.rem_euclid(360.0) / 360.0) * width).clamp(pad, width - pad);
                let handle = point(
                    bounds.origin.x + px(handle_x),
                    bounds.origin.y + px(height * 0.5),
                );
                paint_handle(window, handle, 6.5, hsv_to_rgb(hue, 1.0, 1.0));

                listen_for_picker_drag(
                    window,
                    hue_view,
                    PickerDrag {
                        control: DragControl::Hue,
                        bounds,
                    },
                );
            },
        )
        .w_full()
        .h(px(16.))
        .cursor_pointer();

        let (r, g, b) = rgb_channels(current_rgb);
        let channels = [
            (
                "R",
                r,
                DragControl::Red,
                from_channels(0, g, b),
                from_channels(255, g, b),
            ),
            (
                "G",
                g,
                DragControl::Green,
                from_channels(r, 0, b),
                from_channels(r, 255, b),
            ),
            (
                "B",
                b,
                DragControl::Blue,
                from_channels(r, g, 0),
                from_channels(r, g, 255),
            ),
        ];
        let mut sliders = div().flex().flex_col().gap(px(6.));
        for (label, value, control, low_rgb, high_rgb) in channels {
            let slider_view = view.clone();
            let ratio = f32::from(value) / 255.0;
            let track = canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let width = f32::from(bounds.size.width).max(1.0);
                    let height = f32::from(bounds.size.height).max(1.0);
                    let radius = px(height / 2.0);
                    let gradient = linear_gradient(
                        90.0,
                        linear_color_stop(rgb(low_rgb), 0.0),
                        linear_color_stop(rgb(high_rgb), 1.0),
                    );
                    window.paint_quad(quad(
                        bounds,
                        Corners::all(radius),
                        gradient,
                        Edges::all(px(1.0)),
                        rgb(c.line),
                        BorderStyle::Solid,
                    ));
                    let pad = (height * 0.5).min(width * 0.5);
                    let handle_x = (ratio * width).clamp(pad, width - pad);
                    let handle = point(
                        bounds.origin.x + px(handle_x),
                        bounds.origin.y + px(height * 0.5),
                    );
                    paint_handle(window, handle, 5.5, current_rgb);

                    listen_for_picker_drag(
                        window,
                        slider_view.clone(),
                        PickerDrag { control, bounds },
                    );
                },
            )
            .flex_1()
            .h(px(12.))
            .cursor_pointer();
            sliders = sliders.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(14.))
                            .text_size(px(11.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(c.muted))
                            .child(label),
                    )
                    .child(track)
                    .child(
                        div()
                            .w(px(28.))
                            .text_size(px(11.))
                            .font_family("monospace")
                            .text_color(rgb(c.muted))
                            .flex()
                            .justify_end()
                            .child(value.to_string()),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(sv_square)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(11.))
                            .text_color(rgb(c.muted))
                            .child("Hue")
                            .child(format!("{}°", (hue.round() as u16) % 360)),
                    )
                    .child(hue_bar),
            )
            .child(sliders)
    }
}
