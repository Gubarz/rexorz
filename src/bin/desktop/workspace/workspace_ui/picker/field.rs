//! Native text input for workspace pickers with matching paint, hit-testing and IME bounds.
use super::*;
use crate::settings::text_field::{FieldLayout, FieldText, Paint, paint_field};
use crate::terminal::terminal_pane::input::replace_utf16;

pub(in crate::workspace::workspace_ui) struct Field {
    text: String,
    // Offsets are in UTF-16 units, including the marked span and drag anchor.
    selection: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    dragging: bool,
    // Wayland and X11 query IME bounds after preedit, before the next paint.
    layout: Option<FieldLayout>,
}

pub(super) enum KeyResult {
    Unhandled,
    Handled,
    Edited,
}

enum Input {
    Commit,
    Preedit(Option<Range<usize>>),
}

impl Field {
    pub(super) fn new(text: String) -> Self {
        Self {
            selection: 0..text.encode_utf16().count(),
            text,
            reversed: false,
            marked: None,
            dragging: false,
            layout: None,
        }
    }

    pub(in crate::workspace::workspace_ui) fn text(&self) -> &str {
        &self.text
    }

    pub(in crate::workspace::workspace_ui) fn is_composing(&self) -> bool {
        self.marked.is_some()
    }

    pub(in crate::workspace::workspace_ui) fn set_text(&mut self, text: String) {
        self.text = text;
        self.move_cursor(self.text.encode_utf16().count(), false);
        self.marked = None;
        self.dragging = false;
    }

    fn hit(&self, point: Point<Pixels>) -> Option<usize> {
        self.layout.as_ref()?.index(&self.text, point)
    }

    fn range_bounds(&self, range: Range<usize>) -> Option<Bounds<Pixels>> {
        Some(self.layout.as_ref()?.range(&self.text, range))
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    fn move_cursor(&mut self, index: usize, extend: bool) {
        let anchor = if !extend {
            index
        } else if self.reversed {
            self.selection.end
        } else {
            self.selection.start
        };
        self.reversed = index < anchor;
        self.selection = index.min(anchor)..index.max(anchor);
    }

    fn adjacent(&self, left: bool) -> usize {
        let cursor = self.cursor();
        let (bytes, _) = utf16_range(&self.text, cursor..cursor);
        if left {
            cursor
                - self.text[..bytes.start]
                    .chars()
                    .next_back()
                    .map_or(0, char::len_utf16)
        } else {
            cursor
                + self.text[bytes.start..]
                    .chars()
                    .next()
                    .map_or(0, char::len_utf16)
        }
    }

    fn arrow(&mut self, left: bool, extend: bool) {
        let index = if extend || self.selection.is_empty() {
            self.adjacent(left)
        } else if left {
            self.selection.start
        } else {
            self.selection.end
        };
        self.move_cursor(index, extend);
    }

    fn delete(&mut self, backspace: bool) {
        if self.selection.is_empty() {
            self.move_cursor(self.adjacent(backspace), true);
        }
        self.replace(None, "", Input::Commit);
    }

    pub(super) fn delete_to_end(&mut self) {
        let range = self.selection.start..self.text.encode_utf16().count();
        self.replace(Some(range), "", Input::Commit);
    }

    fn replace(&mut self, range: Option<Range<usize>>, text: &str, input: Input) {
        let range = range
            .or_else(|| self.marked.take())
            .unwrap_or_else(|| self.selection.clone());
        let single_line;
        let text = if text.contains('\n') {
            single_line = text.lines().collect::<Vec<_>>().join(" ");
            &single_line
        } else {
            text
        };
        let (composing, selected) = match input {
            Input::Preedit(selected) => (true, selected),
            Input::Commit => (false, None),
        };
        let (span, selection) = replace_utf16(&mut self.text, range, text, selected);
        self.marked = (composing && !span.is_empty()).then_some(span);
        self.selection = selection;
        self.reversed = false;
    }

    pub(super) fn key(
        &mut self,
        stroke: &gpui::Keystroke,
        locked: bool,
        cx: &mut gpui::App,
    ) -> KeyResult {
        let key = stroke.key.as_str();
        let command = stroke.modifiers.control || stroke.modifiers.platform;
        match key {
            "a" if command => {
                self.selection = 0..self.text.encode_utf16().count();
                self.reversed = false;
            }
            "c" | "x" if command => {
                if !self.selection.is_empty() {
                    let (bytes, _) = utf16_range(&self.text, self.selection.clone());
                    cx.write_to_clipboard(ClipboardItem::new_string(self.text[bytes].to_owned()));
                    if !locked && key == "x" {
                        self.replace(None, "", Input::Commit);
                        return KeyResult::Edited;
                    }
                }
            }
            "v" if command => {
                if !locked && let Some(text) = cx.read_from_clipboard().and_then(|v| v.text()) {
                    self.replace(None, &text, Input::Commit);
                    return KeyResult::Edited;
                }
            }
            "backspace" | "delete" => {
                if !locked {
                    self.delete(key == "backspace");
                    return KeyResult::Edited;
                }
            }
            "left" | "right" => self.arrow(key == "left", stroke.modifiers.shift),
            "home" => self.move_cursor(0, stroke.modifiers.shift),
            "end" => self.move_cursor(self.text.encode_utf16().count(), stroke.modifiers.shift),
            _ => return KeyResult::Unhandled,
        }
        KeyResult::Handled
    }
}

impl Picker {
    fn active_field(&self) -> Option<&Field> {
        (!matches!(
            self.kind,
            Sheet::Shortcuts(ShortcutDialog::Recording { .. })
        ))
        .then_some(&self.field)
    }

    pub(super) fn field_locked(&self) -> bool {
        matches!(&self.kind, Sheet::Host(dialog) if dialog.locked())
    }

    pub(super) fn editable_field(&mut self) -> Option<&mut Field> {
        self.active_field()?;
        (!self.field_locked()).then_some(&mut self.field)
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
                    let Some(p) = ui.picker.as_mut().map(|p| &mut p.field) else {
                        return;
                    };
                    p.layout = Some(paint_field(
                        FieldText {
                            value: &p.text,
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
                        && p.cursor() == p.text.encode_utf16().count()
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
                    if let Some(p) = ui.picker.as_mut().map(|p| &mut p.field)
                        && let Some(i) = p.hit(event.position)
                    {
                        p.move_cursor(i, event.modifiers.shift);
                        p.dragging = true;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|ui, event: &gpui::MouseMoveEvent, _, cx| {
                if let Some(p) = ui.picker.as_mut().map(|p| &mut p.field)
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
                        p.field.dragging = false;
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|ui, _, _, _| {
                    if let Some(p) = ui.picker.as_mut() {
                        p.field.dragging = false;
                    }
                }),
            )
            .into_any_element()
    }
}

impl EntityInputHandler for WorkspaceUi {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.picker.as_ref()?.active_field()?.text();
        let (bytes, units) = utf16_range(text, range);
        *adjusted = Some(units);
        Some(text[bytes].into())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let field = self.picker.as_ref()?.active_field()?;
        Some(UTF16Selection {
            range: field.selection.clone(),
            reversed: field.reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.picker.as_ref()?.active_field()?.marked.clone()
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self.picker.as_mut().and_then(Picker::editable_field) {
            field.marked = None;
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(field) = self.picker.as_mut().and_then(Picker::editable_field) {
            field.replace(range, text, Input::Commit);
            self.picker_edited(true, window, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(field) = self.picker.as_mut().and_then(Picker::editable_field) {
            field.replace(range, text, Input::Preedit(selected));
            self.picker_edited(false, window, cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.picker
            .as_ref()?
            .active_field()?
            .range_bounds(range)
            .or(Some(bounds))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.picker.as_ref()?.active_field()?.hit(point)
    }
}

#[cfg(test)]
mod tests {
    use super::{Field, Input};

    #[test]
    fn shifted_arrows_keep_the_anchor_when_crossing_a_surrogate_pair() {
        let mut field = Field::new("a🦀b".into());
        assert_eq!(field.selection, 0..4);
        field.move_cursor(3, false);
        field.arrow(true, true);
        assert_eq!(field.selection, 1..3);
        assert_eq!(field.cursor(), 1);
        field.arrow(false, true);
        assert_eq!(field.selection, 3..3);
        field.arrow(false, true);
        assert_eq!(field.selection, 3..4);
        assert_eq!(field.cursor(), 4);
        field.arrow(true, false);
        assert_eq!(field.selection, 3..3);
        field.delete(true);
        assert_eq!(field.text(), "ab");
        assert_eq!(field.selection, 1..1);
    }

    #[test]
    fn preedit_replaces_its_previous_span_and_commit_preserves_surrounding_text() {
        let mut field = Field::new("a🦀b".into());
        field.replace(Some(2..3), "ni", Input::Preedit(Some(0..1)));
        assert_eq!(field.text(), "anib");
        assert_eq!(field.marked, Some(1..3));
        assert_eq!(field.selection, 1..2);
        field.replace(None, "に", Input::Preedit(None));
        assert_eq!(field.text(), "aにb");
        assert_eq!(field.marked, Some(1..2));
        field.replace(None, "二", Input::Commit);
        assert_eq!(field.text(), "a二b");
        assert_eq!(field.selection, 2..2);
        assert!(!field.is_composing());
    }

    #[test]
    fn ime_can_query_the_caret_between_preedit_and_repaint() {
        let mut field = Field::new(String::new());
        assert_eq!(field.range_bounds(0..0), None);
        field.layout = Some(Default::default());
        let caret = field.range_bounds(0..0).unwrap();
        assert_eq!(caret.size.width, gpui::px(1.));
        field.replace(None, "ni", Input::Preedit(None));
        assert_eq!(field.range_bounds(2..2), Some(caret));
        field.replace(None, "に", Input::Commit);
        assert_eq!(field.range_bounds(1..1), Some(caret));
        field.set_text(String::new());
        assert_eq!(field.range_bounds(0..0), Some(caret));
    }

    #[test]
    fn directory_reset_and_single_line_paste_have_distinct_caret_behavior() {
        let mut field = Field::new("selected".into());
        field.replace(None, "a\r\n🦀\nb", Input::Commit);
        assert_eq!(field.text(), "a 🦀 b");
        assert_eq!(field.selection, 6..6);
        field.replace(None, "ni", Input::Preedit(None));
        field.move_cursor(1, true);
        field.dragging = true;
        field.set_text("🦀/foo".into());
        assert!(!field.is_composing());
        assert!(!field.dragging);
        assert!(!field.reversed);
        assert_eq!(field.selection, 6..6);
        field.move_cursor(3, true);
        field.delete_to_end();
        assert_eq!(field.text(), "🦀/");
        assert_eq!(field.selection, 3..3);
    }
}
