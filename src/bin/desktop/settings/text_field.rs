use crate::{
    terminal::terminal_pane::input::{replace_utf16, utf16_range},
    workspace::workspace_ui::Chrome,
};
use anyhow::Result;
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, ElementInputHandler, EntityInputHandler,
    FocusHandle, KeyDownEvent, MouseButton, Pixels, Point, Render, ScrollHandle, ShapedLine,
    TextRun, UTF16Selection, Window, canvas, div, fill, point, prelude::*, px, rgb,
};
use std::{ops::Range, rc::Rc};

type Submit = Rc<dyn Fn(&str, &mut Context<TextField>) -> Result<()>>;

pub(crate) type FieldEvent = Rc<dyn Fn(&str, &mut Window, &mut App)>;

pub(crate) struct TextField {
    interactive: Option<InteractiveField>,
    submit: Option<Submit>,
    focus: FocusHandle,
    value: String,
    selection: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    geometry: Option<FieldLayout>,
    error: Option<String>,
    settings_style: bool,
    multiline: Option<Multiline>,
}

impl TextField {
    pub(crate) fn with_value(
        value: String,
        cx: &mut Context<Self>,
        submit: impl Fn(&str, &mut Context<Self>) -> Result<()> + 'static,
    ) -> Self {
        let mut field = Self::text(value, cx);
        field.submit = Some(Rc::new(submit));
        field
    }

    pub(crate) fn text(value: String, cx: &mut Context<Self>) -> Self {
        Self {
            submit: None,
            interactive: None,
            focus: cx.focus_handle(),
            selection: 0..value.encode_utf16().count(),
            reversed: false,
            value,
            marked: None,
            geometry: None,
            error: None,
            settings_style: false,
            multiline: None,
        }
    }

    pub(crate) fn use_settings_style(&mut self) {
        self.settings_style = true;
    }

    pub(crate) fn enable_multiline(&mut self, height: Pixels) {
        self.multiline = Some(Multiline {
            family: Some("monospace".into()),
            code_height: Some(height),
            ..Default::default()
        });
        self.selection = 0..0;
        self.reversed = false;
    }

    pub(crate) fn message(family: Option<gpui::SharedString>, cx: &mut Context<Self>) -> Self {
        let mut field = Self::text(String::new(), cx);
        field.multiline = Some(Multiline {
            family,
            ..Default::default()
        });
        field
    }

    pub(crate) fn configure(
        &mut self,
        value: String,
        placeholder: String,
        change: Option<FieldEvent>,
        submit: Option<FieldEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.interactive.is_none() {
            cx.on_blur(&self.focus, window, |field, _, cx| {
                if field.sync_model() {
                    cx.notify();
                }
            })
            .detach();
        }
        let pending = self
            .interactive
            .as_ref()
            .map_or(value != self.value, |field| {
                value != self.value && (field.pending || value != field.model)
            });
        self.interactive = Some(InteractiveField {
            model: value,
            pending,
            placeholder,
            change,
            submit,
        });
        if !self.focus.is_focused(window) {
            self.sync_model();
        }
    }

    fn sync_model(&mut self) -> bool {
        let Some(field) = &mut self.interactive else {
            return false;
        };
        if !std::mem::take(&mut field.pending) || self.value == field.model {
            return false;
        }
        self.value.clone_from(&field.model);
        self.selection = 0..self.value.encode_utf16().count();
        self.reversed = false;
        self.marked = None;
        true
    }

    pub(crate) fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub(crate) fn is_composing(&self) -> bool {
        self.marked.is_some()
    }

    pub(crate) fn value(&self) -> &str {
        &self.value
    }

    pub(crate) fn set_value(&mut self, value: String, cx: &mut Context<Self>) {
        self.selection = 0..value.encode_utf16().count();
        self.value = value;
        self.reversed = false;
        self.marked = None;
        self.error = None;
        cx.notify();
    }

    fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Option<Range<usize>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        apply_text_edit(
            &mut self.value,
            &mut self.marked,
            &mut self.selection,
            self.multiline.is_some(),
            range,
            text,
            selected,
        );
        self.reversed = false;
        self.error = None;
        self.follow_cursor();
        if self.marked.is_none() {
            self.changed(window, cx);
        }
        cx.notify();
    }

    fn changed(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(callback) = self
            .interactive
            .as_ref()
            .and_then(|field| field.change.as_ref())
        {
            callback(&self.value, window, cx);
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(callback) = self
            .interactive
            .as_ref()
            .and_then(|field| field.submit.as_ref())
        {
            callback(&self.value, window, cx);
        }
        if let Some(submit) = &self.submit {
            self.error = submit(&self.value, cx).err().map(|e| e.to_string());
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let command = key.modifiers.control || key.modifiers.platform;
        let units = self.value.encode_utf16().count();
        if self.marked.is_some() {
            if key.key == "escape" {
                self.replace(None, "", None, window, cx);
                cx.stop_propagation();
            }
            return;
        }
        match key.key.as_str() {
            "enter" if self.multiline.is_some() && !command => {
                self.replace(None, "\n", None, window, cx);
            }
            "enter" => self.save(window, cx),
            "a" if command => {
                self.selection = 0..units;
                self.reversed = false;
            }
            "v" if command => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    self.replace(None, &text, None, window, cx);
                }
            }
            "c" | "x" if command => {
                if !self.selection.is_empty() {
                    let (bytes, _) = utf16_range(&self.value, self.selection.clone());
                    cx.write_to_clipboard(ClipboardItem::new_string(self.value[bytes].to_owned()));
                    if key.key == "x" {
                        self.replace(None, "", None, window, cx);
                    }
                }
            }
            "up" | "down" if self.multiline.is_none() => return,
            "left" | "backspace" | "right" | "delete" | "home" | "end" | "up" | "down" => {
                let backward = matches!(key.key.as_str(), "backspace" | "left");
                let deleting = matches!(key.key.as_str(), "backspace" | "delete");
                let (anchor, caret) = if self.reversed {
                    (self.selection.end, self.selection.start)
                } else {
                    (self.selection.start, self.selection.end)
                };
                let (bytes, _) = utf16_range(&self.value, caret..caret);
                let destination = match key.key.as_str() {
                    "home" | "end" | "up" | "down" if self.multiline.is_some() && !command => {
                        line_destination(&self.value, bytes.start, &key.key)
                    }
                    "home" | "up" => 0,
                    "end" | "down" => units,
                    "left" if !key.modifiers.shift && !self.selection.is_empty() => {
                        self.selection.start
                    }
                    "right" if !key.modifiers.shift && !self.selection.is_empty() => {
                        self.selection.end
                    }
                    _ if backward => {
                        caret
                            - self.value[..bytes.start]
                                .chars()
                                .next_back()
                                .map_or(0, char::len_utf16)
                    }
                    _ => {
                        caret
                            + self.value[bytes.end..]
                                .chars()
                                .next()
                                .map_or(0, char::len_utf16)
                    }
                };
                if deleting {
                    let deletion = if self.selection.is_empty() {
                        caret.min(destination)..caret.max(destination)
                    } else {
                        self.selection.clone()
                    };
                    self.replace(Some(deletion), "", None, window, cx);
                } else {
                    let anchor = if key.modifiers.shift {
                        anchor
                    } else {
                        destination
                    };
                    self.selection = anchor.min(destination)..anchor.max(destination);
                    self.reversed = destination < anchor;
                }
            }
            _ => return,
        }
        self.follow_cursor();
        cx.stop_propagation();
        cx.notify();
    }

    fn follow_cursor(&self) {
        let Some(multiline) = &self.multiline else {
            return;
        };
        let scroll = &multiline.scroll;
        let caret = if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        };
        let (bytes, _) = utf16_range(&self.value, caret..caret);
        let before = &self.value[..bytes.start];
        let row = before.bytes().filter(|&ch| ch == b'\n').count();
        let col = before
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count();
        let caret_x = px(multiline.inset() + 7.83 * col as f32);
        let caret_y = px(8. + LINE_HEIGHT * row as f32);
        let offset = scroll.offset();
        let size = scroll.bounds().size;
        if size.width > px(0.) && size.height > px(0.) {
            let left = -offset.x;
            let top = -offset.y;
            let x = left.clamp(
                (caret_x + px(12.) - size.width).max(px(0.)).min(caret_x),
                caret_x,
            );
            let y = top.clamp(
                (caret_y + px(LINE_HEIGHT) - size.height)
                    .max(px(0.))
                    .min(caret_y),
                caret_y,
            );
            scroll.set_offset(point(-x, -y));
        }
    }

    fn index(&self, point: Point<Pixels>) -> Option<usize> {
        if let Some(multiline) = &self.multiline {
            let row = multiline.lines.iter().min_by_key(|line| {
                let y = line.layout.bounds.center().y;
                f32::from((y - point.y).abs()).to_bits()
            })?;
            return Some(
                row.units
                    + row
                        .layout
                        .index(self.value.get(row.bytes.clone())?, point)?,
            );
        }
        self.geometry.as_ref()?.index(&self.value, point)
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = if self.interactive.is_some() && !self.settings_style {
            let c = Chrome::appearance(window, cx);
            FieldColors {
                text: c.text,
                muted: c.muted,
                line: c.line,
                field: c.tab_well,
                accent: c.accent,
                selected: c.selected,
            }
        } else {
            crate::settings::input_colors(window, cx)
        };
        if let Some(state) = &self.multiline {
            return self.render_multiline(state, colors, cx);
        }
        let entity = cx.entity();
        let focus = self.focus.clone();
        let input = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
                entity.update(cx, |field, cx| {
                    let hint = field
                        .interactive
                        .as_ref()
                        .map(|field| field.placeholder.as_str())
                        .unwrap_or_default();
                    field.geometry = Some(paint_field(
                        FieldText {
                            value: &field.value,
                            placeholder: hint,
                            selection: &field.selection,
                            marked: field.marked.as_ref(),
                            reversed: field.reversed,
                        },
                        bounds,
                        Paint {
                            text: colors.text,
                            muted: colors.muted,
                            selection: colors.selected,
                            caret: colors.accent,
                            size: px(14.),
                            show_unfocused_selection: false,
                            draw_caret: true,
                        },
                        &focus,
                        window,
                        cx,
                    ));
                });
            },
        )
        .w_full()
        .h(px(if self.interactive.is_some() { 19. } else { 24. }));
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .id("option-input")
                    .track_focus(&self.focus)
                    .when(self.submit.is_none(), |input| {
                        input
                            .tab_index(0)
                            .focus(move |style| style.border_color(rgb(colors.accent)))
                    })
                    .on_key_down(cx.listener(Self::key))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|field, e: &gpui::MouseDownEvent, window, cx| {
                            if field.interactive.is_some() {
                                cx.stop_propagation();
                            }
                            field.focus.focus(window);
                            field.marked = None;
                            if let Some(i) = field.index(e.position) {
                                field.reversed = false;
                                field.selection = if e.click_count >= 2 {
                                    0..field.value.encode_utf16().count()
                                } else {
                                    i..i
                                };
                                cx.notify();
                            }
                        }),
                    )
                    .border_1()
                    .rounded(px(5.))
                    .border_color(rgb(colors.line))
                    .bg(rgb(colors.field))
                    .px_2()
                    .py_1()
                    .child(input),
            )
            .when(self.submit.is_some(), |body| {
                body.child(
                    div()
                        .id("apply-option")
                        .cursor_pointer()
                        .text_color(rgb(colors.accent))
                        .child("Apply")
                        .on_click(cx.listener(|field, _, window, cx| field.save(window, cx))),
                )
            });
        if let Some(error) = &self.error {
            body = body.child(div().text_color(rgb(0xc94b45)).child(error.clone()));
        }
        body
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        adj: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (bytes, units) = utf16_range(&self.value, r);
        *adj = Some(units);
        Some(self.value[bytes].to_owned())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.selection.clone(),
            reversed: self.reversed,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone()
    }
    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            self.changed(window, cx);
        }
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        s: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(r, s, None, window, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        s: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(r, s, Some(selection), window, cx);
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if let Some(multiline) = &self.multiline {
            return multiline.lines.iter().find_map(|line| {
                if r.start >= line.units && r.start <= line.end {
                    let end = r.end.clamp(r.start, line.end);
                    let span = r.start - line.units..end - line.units;
                    Some(line.layout.range(self.value.get(line.bytes.clone())?, span))
                } else {
                    None
                }
            });
        }
        self.geometry
            .as_ref()
            .map(|layout| layout.range(&self.value, r))
    }
    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.index(point)
    }
}

const LINE_HEIGHT: f32 = 19.;
const GUTTER: f32 = 44.;

#[derive(Default)]
struct Multiline {
    family: Option<gpui::SharedString>,
    code_height: Option<Pixels>,
    scroll: ScrollHandle,
    lines: Vec<SourceLine>,
    anchor: Option<usize>,
}

impl Multiline {
    fn inset(&self) -> f32 {
        if self.code_height.is_some() {
            GUTTER
        } else {
            12.
        }
    }
}

struct SourceLine {
    bytes: Range<usize>,
    units: usize,
    end: usize,
    layout: FieldLayout,
}

fn line_destination(value: &str, caret: usize, key: &str) -> usize {
    let left = value[..caret].rfind('\n').map_or(0, |index| index + 1);
    if key == "up" && left == 0 {
        return 0;
    }
    let right = value[caret..]
        .find('\n')
        .map_or(value.len(), |index| caret + index);
    let column = value[left..caret].chars().count();
    let target = match key {
        "home" => left,
        "end" => right,
        "up" => value[..left - 1].rfind('\n').map_or(0, |at| at + 1),
        "down" if right != value.len() => right + 1,
        _ => value.len(),
    };
    let tail = match key {
        "up" | "down" => value[target..].split('\n').next().unwrap_or_default(),
        _ => "",
    };
    value[..target].encode_utf16().count()
        + tail
            .chars()
            .take(column)
            .map(char::len_utf16)
            .sum::<usize>()
}

#[cfg(test)]
#[test]
fn up_on_the_first_line_goes_to_the_start() {
    assert_eq!(line_destination("a🦀\nnext", 5, "up"), 0);
    assert_eq!(line_destination("a🦀\nnext", 9, "up"), 3);
}

impl TextField {
    fn render_multiline(
        &self,
        state: &Multiline,
        colors: FieldColors,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let scroll = state.scroll.clone();
        let viewport = scroll.bounds().size;
        let entity = cx.entity();
        let focus = self.focus.clone();
        let rows = self.value.bytes().filter(|&ch| ch == b'\n').count() + 1;
        let longest = self
            .value
            .split('\n')
            .map(|text| text.chars().count())
            .max()
            .unwrap_or_default();
        let code = state.code_height.is_some();
        div().when(!code, |el| el.size_full()).child(
            div()
                .id("multiline-input")
                .track_focus(&self.focus)
                .tab_index(0)
                .overflow_scroll()
                .track_scroll(&scroll)
                .map(|input| match state.code_height {
                    Some(height) => input
                        .h(height)
                        .focus(move |input| input.border_color(rgb(colors.accent))),
                    None => input.h_full(),
                })
                .w_full()
                .rounded(px(9.))
                .border_1()
                .border_color(rgb(colors.line))
                .bg(rgb(colors.field))
                .when_some(state.family.clone(), |input, family| {
                    input.font_family(family)
                })
                .on_key_down(cx.listener(Self::key))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|field, event: &gpui::MouseDownEvent, window, cx| {
                        field.focus.focus(window);
                        field.marked = None;
                        if let Some(index) = field.index(event.position) {
                            let anchor = if event.modifiers.shift {
                                if field.reversed {
                                    field.selection.end
                                } else {
                                    field.selection.start
                                }
                            } else {
                                index
                            };
                            if let Some(state) = &mut field.multiline {
                                state.anchor = Some(anchor);
                            }
                            field.selection = anchor.min(index)..anchor.max(index);
                            field.reversed = index < anchor;
                            cx.notify();
                        }
                    }),
                )
                .on_mouse_move(cx.listener(|field, event: &gpui::MouseMoveEvent, _, cx| {
                    if event.pressed_button == Some(MouseButton::Left)
                        && let Some(anchor) =
                            field.multiline.as_ref().and_then(|state| state.anchor)
                        && let Some(index) = field.index(event.position)
                    {
                        field.selection = anchor.min(index)..anchor.max(index);
                        field.reversed = index < anchor;
                        cx.notify();
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_selection))
                .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_selection))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, cx| {
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, entity.clone()),
                                cx,
                            );
                            entity.update(cx, |field, cx| {
                                if !code
                                    && !field.value.is_empty()
                                    && viewport != scroll.bounds().size
                                {
                                    field.follow_cursor();
                                    window.request_animation_frame();
                                }
                                field.paint_multiline(bounds, &colors, window, cx)
                            });
                        },
                    )
                    .min_w_full()
                    .w(px(state.inset() + 8.2 * longest as f32 + 14.))
                    .h(px(LINE_HEIGHT * rows as f32 + 16.)),
                ),
        )
    }

    fn finish_selection(&mut self, _: &gpui::MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if let Some(state) = &mut self.multiline {
            state.anchor = None;
        }
    }

    fn paint_multiline(
        &mut self,
        bounds: Bounds<Pixels>,
        colors: &FieldColors,
        window: &mut Window,
        cx: &mut App,
    ) {
        let clip = window.content_mask().bounds;
        let cursor = if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        };
        let Some(state) = &mut self.multiline else {
            return;
        };
        state.lines.clear();
        let mut units = 0;
        let mut bytes = 0;
        for (row, value) in self.value.split('\n').enumerate() {
            let y = bounds.top() + px(8. + LINE_HEIGHT * row as f32);
            if y > clip.bottom() {
                break;
            }
            let end = units + value.encode_utf16().count();
            if y + px(LINE_HEIGHT) >= clip.top() {
                let range = |global: &Range<usize>| {
                    global.start.clamp(units, end) - units..global.end.clamp(units, end) - units
                };
                let selection = range(&self.selection);
                let marked = self.marked.as_ref().map(range);
                if state.code_height.is_some() {
                    let label = (row + 1).to_string();
                    let label_run = TextRun {
                        len: label.len(),
                        font: window.text_style().font(),
                        color: rgb(colors.muted).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let number =
                        window
                            .text_system()
                            .shape_line(label.into(), px(11.), &[label_run], None);
                    let _ = number.paint(
                        point(bounds.left() + px(GUTTER - 12.) - number.width, y),
                        px(LINE_HEIGHT),
                        window,
                        cx,
                    );
                }
                let layout = paint_field(
                    FieldText {
                        value,
                        placeholder: if state.code_height.is_none() && self.value.is_empty() {
                            "Type a message"
                        } else {
                            ""
                        },
                        selection: &selection,
                        marked: marked.as_ref(),
                        reversed: self.reversed,
                    },
                    Bounds::new(
                        point(bounds.left() + px(state.inset()), y),
                        gpui::size(bounds.size.width - px(state.inset()), px(LINE_HEIGHT)),
                    ),
                    Paint {
                        text: colors.text,
                        muted: colors.muted,
                        selection: colors.selected,
                        caret: colors.accent,
                        size: px(13.),
                        show_unfocused_selection: false,
                        draw_caret: self.selection.is_empty() && (units..=end).contains(&cursor),
                    },
                    &self.focus,
                    window,
                    cx,
                );
                state.lines.push(SourceLine {
                    bytes: bytes..bytes + value.len(),
                    units,
                    end,
                    layout,
                });
            }
            units = end + 1;
            bytes += value.len() + 1;
        }
    }
}

struct InteractiveField {
    model: String,
    pending: bool,
    placeholder: String,
    change: Option<FieldEvent>,
    submit: Option<FieldEvent>,
}

pub(crate) struct FieldColors {
    pub(crate) text: u32,
    pub(crate) muted: u32,
    pub(crate) line: u32,
    pub(crate) field: u32,
    pub(crate) accent: u32,
    pub(crate) selected: u32,
}

#[cfg_attr(test, derive(Default))]
pub(crate) struct FieldLayout {
    bounds: Bounds<Pixels>,
    origin: Point<Pixels>,
    line: ShapedLine,
}

impl FieldLayout {
    pub(crate) fn index(&self, value: &str, point: Point<Pixels>) -> Option<usize> {
        let index = self
            .line
            .closest_index_for_x(point.x - self.origin.x)
            .min(value.len());
        Some(value.get(..index)?.encode_utf16().count())
    }

    pub(crate) fn range(&self, value: &str, range: Range<usize>) -> Bounds<Pixels> {
        let (bytes, _) = utf16_range(value, range);
        let x = self.origin.x + self.line.x_for_index(bytes.start);
        let right = self.origin.x + self.line.x_for_index(bytes.end);
        Bounds::from_corners(
            point(x, self.bounds.top()),
            point(right.max(x + px(1.)), self.bounds.bottom()),
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Paint {
    pub(crate) text: u32,
    pub(crate) muted: u32,
    pub(crate) selection: u32,
    pub(crate) caret: u32,
    pub(crate) size: Pixels,
    pub(crate) show_unfocused_selection: bool,
    pub(crate) draw_caret: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct FieldText<'a> {
    pub(crate) value: &'a str,
    pub(crate) placeholder: &'a str,
    pub(crate) selection: &'a Range<usize>,
    pub(crate) marked: Option<&'a Range<usize>>,
    pub(crate) reversed: bool,
}

pub(crate) fn paint_field(
    text: FieldText<'_>,
    bounds: Bounds<Pixels>,
    colors: Paint,
    focus: &FocusHandle,
    window: &mut Window,
    cx: &mut App,
) -> FieldLayout {
    let empty = text.value.is_empty();
    let visible = if empty { text.placeholder } else { text.value };
    let run = TextRun {
        len: visible.len(),
        font: window.text_style().font(),
        color: rgb(if empty { colors.muted } else { colors.text }).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line =
        window
            .text_system()
            .shape_line(visible.to_owned().into(), colors.size, &[run], None);
    let (selection, _) = utf16_range(text.value, text.selection.clone());
    let cursor = line.x_for_index(if text.reversed {
        selection.start
    } else {
        selection.end
    });
    let origin = point(
        bounds.left() - (cursor + px(3.) - bounds.size.width).max(px(0.)),
        bounds.top(),
    );
    let layout = FieldLayout {
        bounds,
        origin,
        line,
    };
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        if !selection.is_empty() && (colors.show_unfocused_selection || focus.is_focused(window)) {
            window.paint_quad(fill(
                layout.range(text.value, text.selection.clone()),
                rgb(colors.selection),
            ));
        }
        let _ = layout.line.paint(origin, bounds.size.height, window, cx);
        if let Some(marked) = text.marked.filter(|range| !range.is_empty()) {
            let mut underline = layout.range(text.value, marked.clone());
            underline.origin.y = bounds.bottom() - px(1.);
            underline.size.height = px(1.);
            window.paint_quad(fill(underline, rgb(colors.text)));
        }
        if colors.draw_caret && selection.is_empty() && focus.is_focused(window) {
            window.paint_quad(fill(
                Bounds::new(
                    point(origin.x + cursor, bounds.top() + px(2.)),
                    gpui::size(px(1.), (bounds.size.height - px(4.)).max(px(1.))),
                ),
                rgb(colors.caret),
            ));
        }
    });
    layout
}

fn apply_text_edit(
    value: &mut String,
    marked: &mut Option<Range<usize>>,
    selection: &mut Range<usize>,
    multiline: bool,
    range: Option<Range<usize>>,
    text: &str,
    selected: Option<Option<Range<usize>>>,
) {
    let range = range
        .or_else(|| marked.take())
        .unwrap_or_else(|| selection.clone());
    let text = if multiline {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.replace(['\r', '\n'], " ")
    };
    let composing = selected.is_some();
    let (span, next_selection) = replace_utf16(value, range, &text, selected.flatten());
    *marked = (composing && !span.is_empty()).then_some(span);
    *selection = next_selection;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(
        value: &mut String,
        marked: &mut Option<Range<usize>>,
        selection: &mut Range<usize>,
        text: &str,
        caret: Option<Range<usize>>,
    ) {
        apply_text_edit(value, marked, selection, false, None, text, Some(caret));
    }

    fn commit(
        value: &mut String,
        marked: &mut Option<Range<usize>>,
        selection: &mut Range<usize>,
        text: &str,
    ) {
        apply_text_edit(value, marked, selection, false, None, text, None);
    }

    fn end_composition(
        value: &mut String,
        marked: &mut Option<Range<usize>>,
        selection: &mut Range<usize>,
    ) {
        if marked.is_some() {
            commit(value, marked, selection, "");
        }
    }

    #[test]
    fn end_composition_before_commit_does_not_duplicate_korean_syllable() {
        let mut value = "ab".to_owned();
        let mut marked = None;
        let mut selection = 1..1;

        mark(&mut value, &mut marked, &mut selection, "가", Some(1..1));
        assert_eq!(value, "a가b");
        assert_eq!(marked, Some(1..2));

        // Microsoft Korean IME can deliver WM_IME_ENDCOMPOSITION before the commit text.
        end_composition(&mut value, &mut marked, &mut selection);
        assert_eq!(value, "ab");
        assert_eq!(marked, None);
        assert_eq!(selection, 1..1);

        commit(&mut value, &mut marked, &mut selection, "가");
        assert_eq!(value, "a가b");
        assert_eq!(marked, None);
        assert_eq!(selection, 2..2);
    }

    #[test]
    fn canceled_composition_removes_preedit_and_preserves_unmarked_selection() {
        let mut value = "hello".to_owned();
        let mut marked = None;
        let mut selection = 5..5;

        mark(&mut value, &mut marked, &mut selection, "か", Some(1..1));
        assert_eq!(value, "helloか");
        end_composition(&mut value, &mut marked, &mut selection);
        assert_eq!(value, "hello");
        assert_eq!(marked, None);
        assert_eq!(selection, 5..5);

        // Once unmarked, an extra WM_IME_ENDCOMPOSITION must not delete selected text.
        selection = 0..5;
        end_composition(&mut value, &mut marked, &mut selection);
        assert_eq!(value, "hello");
        assert_eq!(selection, 0..5);
    }

    #[test]
    fn simultaneous_result_and_next_composition_keeps_both_syllables() {
        let mut value = String::new();
        let mut marked = None;
        let mut selection = 0..0;

        mark(&mut value, &mut marked, &mut selection, "간", Some(1..1));
        commit(&mut value, &mut marked, &mut selection, "가");
        mark(&mut value, &mut marked, &mut selection, "나", Some(1..1));

        assert_eq!(value, "가나");
        assert_eq!(marked, Some(1..2));
        assert_eq!(selection, 2..2);

        // Backspacing the final jamo clears marked state rather than leaving an empty range.
        mark(&mut value, &mut marked, &mut selection, "", None);
        assert_eq!(value, "가");
        assert_eq!(marked, None);
        assert_eq!(selection, 1..1);
    }
}
