use super::*;
use gpui::{Bounds, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, canvas, point, relative};
use rex_config::options::{
    Kind, Spec,
    activity::VOLUME,
    appearance::{BORDER_OPACITY, PANE_OPACITY, WINDOW_OPACITY},
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
pub(super) struct Number {
    pub spec: &'static Spec,
    pub current: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

impl Number {
    pub(super) fn read(spec: &'static Spec, prefs: &Preferences) -> Option<Self> {
        let (min, max, current) = match spec.kind {
            Kind::Integer(min, max, default) => (
                min as f64,
                max as f64,
                prefs.setting(spec).as_i64().unwrap_or(default) as f64,
            ),
            Kind::Number(min, max, default) => {
                (min, max, prefs.setting(spec).as_f64().unwrap_or(default))
            }
            _ => return None,
        };
        Some(Self {
            spec,
            current,
            min,
            max,
            step: spec.step().unwrap_or(1.),
        })
    }

    pub(super) fn stepped(self, increase: bool) -> f64 {
        self.current + if increase { self.step } else { -self.step }
    }

    pub(super) fn change(self, value: f64, system: gpui::WindowAppearance) -> Result<Change> {
        Change::from_setting(self.spec, &self.spec.clamp_number(value)?, system)
    }
}

pub(super) struct SliderDrag {
    bounds: Bounds<Pixels>,
    option: &'static str,
    range: [i64; 2],
    value: i64,
}

impl SliderDrag {
    fn value_at(&self, x: Pixels) -> i64 {
        let portion = ((x - self.bounds.left()) / self.bounds.size.width.max(px(1.))).clamp(0., 1.);
        let [min, max] = self.range;
        min + (portion * (max - min) as f32).round() as i64
    }
}

pub(super) fn uses_slider(spec: &Spec) -> bool {
    matches!(
        spec.id,
        BORDER_OPACITY | VOLUME | WINDOW_OPACITY | PANE_OPACITY
    )
}

pub(super) fn material_enabled(option: &str, style: &str) -> bool {
    use options::appearance::{BLUR, GLASS};
    let glass_control = matches!(option, BLUR | GLASS | WINDOW_OPACITY | PANE_OPACITY);
    !glass_control || style != "classic"
}

impl Settings {
    pub(super) fn set_number(&mut self, number: Number, value: f64, cx: &mut Context<Self>) {
        match number.change(value, cx.window_appearance()) {
            Ok(change) => self.change(change, cx),
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    pub(super) fn position_preference_row(
        &self,
        row_id: impl Into<SharedString>,
        row: gpui::Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let row_id = row_id.into();
        let dropdown = self
            .dialog
            .as_ref()
            .filter(|dialog| dialog.edit.dropdown() && dialog.edit.row_id() == row_id);
        let reveal = self.reveal.as_ref() == Some(&row_id);
        if !reveal && dropdown.is_none() {
            return row;
        }
        let previous = dropdown.and_then(|dialog| dialog.anchor);
        let view = cx.weak_entity();
        row.relative().child(
            canvas(
                move |bounds, window, _| {
                    if !reveal && previous == Some(bounds) {
                        return;
                    }
                    let row_id = row_id.clone();
                    window.on_next_frame(move |_, cx| {
                        let _ = view.update(cx, |view, cx| {
                            if view.reveal.as_ref() == Some(&row_id) {
                                view.reveal = None;
                                let area = view.scroll.bounds();
                                if bounds.top() < area.top() || bounds.bottom() > area.bottom() {
                                    let y = (view.scroll.offset().y + area.top() + px(12.)
                                        - bounds.top())
                                    .clamp(-view.scroll.max_offset().height, px(0.));
                                    view.scroll.set_offset(point(px(0.), y));
                                    cx.notify();
                                    return;
                                }
                            }
                            if let Some(dialog) = &mut view.dialog
                                && dialog.edit.dropdown()
                                && dialog.edit.row_id() == row_id
                            {
                                dialog.anchor = Some(bounds);
                            }
                            cx.notify();
                        });
                    });
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
    }

    pub(super) fn stepper(
        title: &'static str,
        value: String,
        available: [bool; 2],
        c: Colors,
        cx: &mut Context<Self>,
        change: impl Fn(bool) -> Change + Clone + 'static,
    ) -> gpui::Stateful<Div> {
        let controls =
            Self::stepper_controls(title, value, available, c, cx, move |view, cx, increase| {
                view.change(change(increase), cx);
            });
        Self::value_row(title, controls).id(title)
    }

    pub(super) fn stepper_controls(
        id: &str,
        value: String,
        available: [bool; 2],
        c: Colors,
        cx: &mut Context<Self>,
        change: impl Fn(&mut Self, &mut Context<Self>, bool) + Clone + 'static,
    ) -> Div {
        let mut controls = div()
            .flex()
            .items_center()
            .gap(px(7.))
            .flex_none()
            .child(div().min_w(px(36.)).flex().justify_end().child(value));
        for (index, (mark, increment)) in [("−", false), ("+", true)].into_iter().enumerate() {
            let id = format!("{id}-{increment}");
            let change = change.clone();
            let control = if available[index] {
                Self::button(id, mark, false, c, cx, move |view, cx| {
                    change(view, cx, increment);
                })
            } else {
                div()
                    .id(SharedString::from(id))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(c.hover))
                    .text_color(rgb(c.muted))
                    .child(mark)
            };
            controls = controls.child(control.w(px(29.)).min_h(px(29.)).px(px(0.)).rounded_full());
        }
        controls
    }

    pub(super) fn padding_stepper(
        &self,
        vertical: bool,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let points = if vertical {
            prefs.window.padding_y
        } else {
            prefs.window.padding_x
        };
        let title = if vertical { "Padding Y" } else { "Padding X" };
        let row = Self::stepper(
            title,
            format!("{points} pt"),
            [points > 0, points < MAX_PADDING],
            c,
            cx,
            move |increase| Change::Padding {
                vertical,
                points: if increase { points + 1 } else { points - 1 },
            },
        );
        self.position_preference_row(title, row, cx)
    }

    pub(super) fn integer_slider(
        &self,
        spec: &'static Spec,
        [min, max, _]: [i64; 3],
        current: i64,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let current = current.clamp(min, max);
        let enabled = material_enabled(
            spec.id,
            cx.global::<Preferences>().text(options::appearance::STYLE),
        );
        let value = self
            .slider_drag
            .as_ref()
            .filter(|drag| drag.option == spec.id)
            .map_or(current, |drag| drag.value);
        let portion = (value - min) as f32 / (max - min) as f32;
        let bounds = Rc::new(Cell::new(None));
        let measure = bounds.clone();
        let track = div().relative().flex_1().min_w(px(60.)).h(px(22.)).child(
            div()
                .absolute()
                .left(px(7.))
                .right(px(7.))
                .top(px(9.))
                .h(px(4.))
                .rounded_full()
                .bg(rgb(c.line))
                .child(
                    div()
                        .h_full()
                        .w(relative(portion))
                        .rounded_full()
                        .bg(rgb(c.accent)),
                )
                .child(
                    div()
                        .absolute()
                        .left(relative(portion))
                        .top(px(-5.))
                        .ml(px(-7.))
                        .size(px(14.))
                        .rounded_full()
                        .bg(rgb(c.text)),
                )
                .child(
                    canvas(
                        move |bounds, _, _| measure.set(Some(bounds)),
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                ),
        );
        let slider = div()
            .id(spec.id)
            .relative()
            .min_w_0()
            .w(px(220.))
            .max_w(relative(0.58))
            .px(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(gpui::transparent_black())
            .focus(move |s| s.border_color(rgb(c.accent)))
            .flex()
            .items_center()
            .gap(px(4.))
            .when(enabled, |slider| slider.tab_index(0).cursor_pointer())
            .when(!enabled, |slider| slider.opacity(0.45))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                    if !enabled {
                        return;
                    }
                    if let Some(bounds) = bounds.get() {
                        let mut drag = SliderDrag {
                            bounds,
                            option: spec.id,
                            range: [min, max],
                            value,
                        };
                        drag.value = drag.value_at(event.position.x);
                        view.slider_drag = Some(drag);
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
                if !enabled {
                    cx.stop_propagation();
                    return;
                }
                let next = match event.keystroke.key.as_str() {
                    "left" | "down" => (current - 1).max(min),
                    "right" | "up" => (current + 1).min(max),
                    "home" => min,
                    "end" => max,
                    _ => return,
                };
                if next != current {
                    view.change(Change::Option(spec.id, next.into()), cx);
                }
                cx.stop_propagation();
            }))
            .child(track)
            .child(
                div()
                    .min_w(px(39.))
                    .flex()
                    .justify_end()
                    .text_color(rgb(c.muted))
                    .child(format!("{value}%")),
            );
        Self::value_row(spec.title, slider).id(spec.title)
    }

    pub(super) fn slider_drag_tracker(cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let motion = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() && motion.read(cx).slider_drag.is_some() {
                        motion.update(cx, |view, cx| view.drag_slider(event, cx));
                    }
                });
                let release = view;
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase.capture()
                        && event.button == MouseButton::Left
                        && release.read(cx).slider_drag.is_some()
                    {
                        release.update(cx, |view, cx| {
                            view.finish_slider_drag(Some(event.position.x), cx)
                        });
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn drag_slider(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_slider_drag(None, cx);
            return;
        }
        if let Some(drag) = &mut self.slider_drag {
            let next = drag.value_at(event.position.x);
            if next != drag.value {
                drag.value = next;
                cx.notify();
            }
        }
    }

    pub(super) fn finish_slider_drag(&mut self, x: Option<Pixels>, cx: &mut Context<Self>) {
        if let Some(drag) = self.slider_drag.take() {
            let value = x.map_or(drag.value, |x| drag.value_at(x));
            if material_enabled(
                drag.option,
                cx.global::<Preferences>().text(options::appearance::STYLE),
            ) {
                self.change(Change::Option(drag.option, value.into()), cx);
            }
        }
    }
}
