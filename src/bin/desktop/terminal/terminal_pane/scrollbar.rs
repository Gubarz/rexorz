use super::{Command, GridFrame, Preferences, TerminalPane};
use ghostty_vt::terminal::Scrollbar;
use gpui::{
    App, Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Window, canvas, div,
    fill, point, prelude::*, px, rgba, size,
};
use rex_config::options;

const WIDTH: f32 = 10.;

struct Thumb {
    top: Pixels,
    height: Pixels,
    travel: Pixels,
    rows: u64,
}

impl Thumb {
    fn layout(bar: Scrollbar, fraction: f32, height: Pixels) -> Option<Self> {
        let rows = bar.total.saturating_sub(bar.len);
        if rows == 0 || height < px(32.) {
            return None;
        }
        let thumb = (height * (bar.len as f32 / bar.total as f32)).clamp(px(24.), height - px(8.));
        let travel = height - thumb;
        let position = (bar.offset as f32 + fraction) / rows as f32;
        Some(Self {
            top: travel * position.clamp(0., 1.),
            height: thumb,
            travel,
            rows,
        })
    }

    fn target(&self, top: Pixels) -> Command {
        if top <= px(0.) || top >= self.travel {
            Command::ScrollEdge {
                bottom: top >= self.travel,
            }
        } else {
            Command::ScrollTo(((top / self.travel) * self.rows as f32).round() as usize)
        }
    }
}

impl TerminalPane {
    pub(super) fn scrollable_frame(&self, cx: &App) -> Option<&GridFrame> {
        let frame = self.frame.as_ref()?;
        (!self.copy_input
            && !frame.alternate_screen
            && frame.scrollbar.total > frame.scrollbar.len
            && cx
                .global::<Preferences>()
                .flag(options::terminal::SHOW_SCROLLBAR))
        .then_some(frame)
    }

    pub(super) fn scrollbar(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let frame = self.scrollable_frame(cx)?;
        let bar = frame.scrollbar;
        let fraction = frame.scroll_fraction;
        let color = frame.foreground << 8;
        let dragging = self.input.scrollbar_grab.is_some();
        Some(
            div()
                .id("terminal-scrollbar")
                .absolute()
                .right_0()
                .top_0()
                .w(px(WIDTH))
                .h_full()
                .hover(move |style| style.bg(rgba(color | 0x10)))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_scrollbar_drag))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            let Some(thumb) = Thumb::layout(bar, fraction, bounds.size.height)
                            else {
                                return;
                            };
                            let active = dragging || bounds.contains(&window.mouse_position());
                            let width = px(if active { 8. } else { 5. });
                            let origin =
                                bounds.origin + point((bounds.size.width - width) / 2., thumb.top);
                            let rect = Bounds::new(origin, size(width, thumb.height));
                            let alpha = if active { 0x9c } else { 0x54 };
                            window.paint_quad(
                                fill(rect, rgba(color | alpha)).corner_radii(width / 2.),
                            );
                        },
                    )
                    .size_full(),
                ),
        )
    }

    fn scroll_thumb(&self, cx: &App) -> Option<Thumb> {
        let frame = self.scrollable_frame(cx)?;
        Thumb::layout(
            frame.scrollbar,
            frame.scroll_fraction,
            self.bounds.size.height,
        )
    }

    fn begin_scrollbar_drag(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thumb) = self.scroll_thumb(cx) else {
            return;
        };
        self.focus.focus(window);
        self.clear_all_selection(cx);
        self.drag_origin = None;
        self.input.workspace_focus_click = false;
        self.input.wheel_remainder = 0.;
        let y = event.position.y - self.bounds.top();
        let grab = if (thumb.top..=thumb.top + thumb.height).contains(&y) {
            y - thumb.top
        } else {
            let center = thumb.height / 2.;
            self.enqueue(thumb.target(y - center), cx);
            center
        };
        self.input.scrollbar_grab = Some(grab);
        cx.notify();
        cx.stop_propagation();
    }

    pub(super) fn move_scrollbar(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button == Some(MouseButton::Left)
            && let Some(grab) = self.input.scrollbar_grab
            && let Some(thumb) = self.scroll_thumb(cx)
        {
            self.enqueue(
                thumb.target(event.position.y - self.bounds.top() - grab),
                cx,
            );
            cx.stop_propagation();
        } else {
            self.input.scrollbar_grab = None;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_uses_the_visible_fraction_and_seeks_absolute_rows() {
        let mut bar = Scrollbar {
            total: 100,
            len: 25,
            offset: 30,
        };
        let thumb = Thumb::layout(bar, 0.5, px(200.)).unwrap();
        assert_eq!(thumb.height, px(50.));
        assert_eq!(thumb.top, px(61.));
        assert!(matches!(thumb.target(px(100.)), Command::ScrollTo(50)));
        bar.len = bar.total;
        assert!(Thumb::layout(bar, 0., px(200.)).is_none());
    }

    #[test]
    fn large_histories_keep_a_grabbable_thumb_and_reach_both_ends() {
        let bar = Scrollbar {
            total: 100_000,
            len: 40,
            offset: 99_960,
        };
        let thumb = Thumb::layout(bar, 0., px(400.)).unwrap();
        assert_eq!(thumb.height, px(24.));
        assert_eq!(thumb.top, px(376.));
        assert!(matches!(
            thumb.target(px(-10.)),
            Command::ScrollEdge { bottom: false }
        ));
        assert!(matches!(thumb.target(px(188.)), Command::ScrollTo(49_980)));
        assert!(matches!(
            thumb.target(px(376.)),
            Command::ScrollEdge { bottom: true }
        ));
        assert!(Thumb::layout(bar, 0., px(20.)).is_none());
    }
}
