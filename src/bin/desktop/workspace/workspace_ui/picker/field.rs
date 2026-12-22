//! Native text input for workspace pickers with matching paint, hit-testing and IME bounds.
use super::*;
pub(super) use crate::settings::text_field::FieldLayout;
use crate::settings::text_field::{FieldText, Paint, paint_field};

impl Picker {
    pub(super) fn hit(&self, point: Point<Pixels>) -> Option<usize> {
        self.field_layout.as_ref()?.index(&self.query, point)
    }

    pub(super) fn range_bounds(&self, range: Range<usize>) -> Option<Bounds<Pixels>> {
        Some(self.field_layout.as_ref()?.range(&self.query, range))
    }

    pub(super) fn cursor(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    pub(super) fn move_cursor(&mut self, index: usize, extend: bool) {
        let anchor = if extend {
            if self.reversed {
                self.selection.end
            } else {
                self.selection.start
            }
        } else {
            index
        };
        self.reversed = index < anchor;
        self.selection = index.min(anchor)..index.max(anchor);
    }
}

impl WorkspaceUi {
    pub(in crate::workspace::workspace_ui) fn picker_text_field(
        &self,
        hint: impl Into<String>,
        completion: Option<String>,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let hint = hint.into();
        let entity = cx.entity();
        let focus = self.focus.clone();
        let paint = canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
                entity.update(cx, |ui, cx| {
                    let Some(p) = ui.picker.as_mut() else {
                        return;
                    };
                    p.field_layout = Some(paint_field(
                        FieldText {
                            value: &p.query,
                            placeholder: &hint,
                            selection: &p.selection,
                            marked: p.marked.as_ref(),
                            reversed: p.reversed,
                        },
                        bounds,
                        Paint {
                            text: c.text,
                            muted: c.muted,
                            selection: crate::config::theme::current(window, cx).selection().0,
                            caret: c.text,
                            size: px(15.),
                            show_unfocused_selection: true,
                            draw_caret: true,
                        },
                        &focus,
                        window,
                        cx,
                    ));
                    if let Some(suffix) = completion.as_deref()
                        && p.marked.is_none()
                        && p.selection.is_empty()
                        && p.cursor() == p.query.encode_utf16().count()
                        && let Some(caret) = p.range_bounds(p.selection.clone())
                    {
                        let run = gpui::TextRun {
                            len: suffix.len(),
                            font: window.text_style().font(),
                            color: rgb(c.muted).into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window.text_system().shape_line(
                            suffix.to_owned().into(),
                            px(15.),
                            &[run],
                            None,
                        );
                        let _ = line.paint(caret.top_right(), bounds.size.height, window, cx);
                    }
                });
            },
        );
        div()
            .id("picker-text")
            .flex_1()
            .h(px(21.))
            .overflow_hidden()
            .cursor_text()
            .child(paint.size_full())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ui, event: &gpui::MouseDownEvent, _, cx| {
                    if let Some(p) = ui.picker.as_mut()
                        && let Some(i) = p.hit(event.position)
                    {
                        p.move_cursor(i, event.modifiers.shift);
                        p.dragging = true;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|ui, event: &gpui::MouseMoveEvent, _, cx| {
                if let Some(p) = ui.picker.as_mut()
                    && p.dragging
                    && let Some(i) = p.hit(event.position)
                {
                    p.move_cursor(i, true);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|ui, _, _, _| {
                    if let Some(p) = ui.picker.as_mut() {
                        p.dragging = false;
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|ui, _, _, _| {
                    if let Some(p) = ui.picker.as_mut() {
                        p.dragging = false;
                    }
                }),
            )
            .into_any_element()
    }
}
