mod syntax;

use crate::workspace::workspace_ui::Chrome;
use anyhow::{Context, Result, ensure};
use gpui::{
    App, ClipboardItem, HighlightStyle, Hsla, IntoElement, ListHorizontalSizingBehavior,
    RenderOnce, ScrollStrategy, SharedString, StyledText, TextRun, UniformListScrollHandle, Window,
    div, font, prelude::*, px, rgb, uniform_list,
};
use rex_config::theme::blend;
use serde::{Deserialize, Serialize};
use std::{ops::Range, rc::Rc, sync::Arc};
use syntax::{Token, tokens};

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(crate) struct CodeExcerpt {
    first_line: u32,
    #[serde(default)]
    active_line: Option<u32>,
    #[serde(default)]
    language: String,
    path: Option<String>,
    text: Arc<str>,
}

impl CodeExcerpt {
    pub(super) fn validate(&self) -> Result<usize> {
        ensure!(
            self.text.len() <= 64 * 1024,
            "source excerpt exceeds 64 KiB"
        );
        let lines = self.text.lines().count();
        ensure!((1..=160).contains(&lines), "expected 1–160 source lines");
        ensure!(
            self.language.len() <= 32,
            "source language label is too long"
        );
        if let Some(path) = &self.path {
            ensure!(
                !path.is_empty() && path.len() <= 4096 && !path.chars().any(char::is_control),
                "invalid source path"
            );
        }
        ensure!(self.first_line > 0, "source line numbers start at 1");
        let last = self
            .first_line
            .checked_add(lines as u32 - 1)
            .context("source line number overflow")?;
        if let Some(active) = self.active_line {
            ensure!(
                (self.first_line..=last).contains(&active),
                "active line outside excerpt"
            );
        }
        Ok(lines)
    }

    pub(super) fn view(&self, key: SharedString, c: Chrome) -> impl IntoElement + use<> {
        SourceView {
            excerpt: self.clone(),
            key,
            c,
        }
    }
}

struct SourceLine {
    text: SharedString,
    spans: Vec<(Range<usize>, Token)>,
}

struct SourceBuffer {
    excerpt: CodeExcerpt,
    lines: Rc<[SourceLine]>,
    widest: usize,
    scroll: UniformListScrollHandle,
}

impl SourceBuffer {
    fn new(excerpt: CodeExcerpt, window: &Window) -> Self {
        let mut block_comment = false;
        let lines: Rc<[SourceLine]> = excerpt
            .text
            .lines()
            .map(|raw| {
                let text = SharedString::from(raw.replace('\t', "    "));
                let spans = tokens(&text, &excerpt.language, &mut block_comment);
                SourceLine { text, spans }
            })
            .collect();
        let longest_ascii = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.text.is_ascii())
            .max_by_key(|(_, l)| l.text.len())
            .map(|(i, _)| i);
        let widest = lines
            .iter()
            .enumerate()
            .filter(|(i, l)| Some(*i) == longest_ascii || !l.text.is_ascii())
            .map(|(i, l)| {
                let run = TextRun {
                    len: l.text.len(),
                    font: font("DejaVu Sans Mono"),
                    color: Hsla::default(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                (
                    i,
                    window
                        .text_system()
                        .shape_line(l.text.clone(), px(12.), &[run], None)
                        .width,
                )
            })
            .max_by(|a, b| a.1.cmp(&b.1))
            .map(|(i, _)| i)
            .unwrap_or(0);
        let scroll = UniformListScrollHandle::new();
        if let Some(line) = excerpt.active_line {
            scroll.scroll_to_item((line - excerpt.first_line) as usize, ScrollStrategy::Center);
        }
        Self {
            excerpt,
            lines,
            widest,
            scroll,
        }
    }
}

#[derive(IntoElement)]
struct SourceView {
    excerpt: CodeExcerpt,
    key: SharedString,
    c: Chrome,
}

impl RenderOnce for SourceView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { excerpt, key, c } = self;
        let buffer = window.use_keyed_state(key.clone(), cx, |w, _| {
            SourceBuffer::new(excerpt.clone(), w)
        });
        if buffer.read(cx).excerpt != excerpt {
            buffer.update(cx, |state, _| {
                *state = SourceBuffer::new(excerpt.clone(), window)
            });
        }
        let buffer = buffer.read(cx);
        let lines = buffer.lines.clone();
        let count = lines.len();
        let first = excerpt.first_line;
        let last = first + (count as u32 - 1);
        let active = excerpt.active_line;
        let gutter = px(22. + 7. * last.to_string().len() as f32);
        let dark = Hsla::from(rgb(c.panel)).l < 0.5;
        let caption = if excerpt.language.is_empty() {
            format!("Lines {first}–{last}")
        } else {
            format!("{} · {first}–{last}", excerpt.language)
        };
        let copy_button = |id: &str, label: &'static str, value: Arc<str>| {
            div()
                .id(SharedString::from(format!("{key}-{id}")))
                .cursor_pointer()
                .px_1()
                .hover(move |el| el.text_color(rgb(c.text)))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()))
                })
                .child(label)
        };
        div()
            .w_full()
            .min_w_0()
            .flex_none()
            .border_1()
            .border_color(rgb(c.line))
            .rounded(px(4.))
            .overflow_hidden()
            .bg(rgb(c.panel))
            .child(
                div()
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(rgb(blend(c.panel, c.tab_well, 0.5)))
                    .text_size(px(11.))
                    .text_color(rgb(c.muted))
                    .child(caption)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .when_some(excerpt.path, |row, path| {
                                row.child(copy_button(
                                    "location",
                                    "Copy path:line",
                                    format!("{path}:{}", active.unwrap_or(first)).into(),
                                ))
                            })
                            .child(copy_button("copy", "Copy", excerpt.text)),
                    ),
            )
            .child(
                uniform_list(
                    SharedString::from(format!("{key}-lines")),
                    count,
                    move |range, _, _| {
                        range
                            .map(|offset| {
                                let line = &lines[offset];
                                let number = first + offset as u32;
                                let focused = active == Some(number);
                                let styled = StyledText::new(line.text.clone()).with_highlights(
                                    line.spans.iter().map(|(range, token)| {
                                        let color = match (token, dark) {
                                            (Token::Keyword, true) => 0xb4baff,
                                            (Token::Keyword, false) => 0x58448e,
                                            (Token::String, true) => 0xa5cbb2,
                                            (Token::String, false) => 0x2b6654,
                                            (Token::Number, true) => 0xe9b48d,
                                            (Token::Number, false) => 0x86441b,
                                            (Token::Type, true) => 0x84d4e3,
                                            (Token::Type, false) => 0x156475,
                                            (Token::Attribute, true) => 0xe5aad4,
                                            (Token::Attribute, false) => 0x863e72,
                                            (Token::Comment, _) => c.muted,
                                        };
                                        (range.clone(), HighlightStyle::from(rgb(color)))
                                    }),
                                );
                                div()
                                    .flex()
                                    .min_w_full()
                                    .h(px(18.))
                                    .font_family("DejaVu Sans Mono")
                                    .whitespace_nowrap()
                                    .text_size(px(12.))
                                    .line_height(px(18.))
                                    .text_color(rgb(c.text))
                                    .when(focused, |row| {
                                        row.bg(rgb(blend(c.panel, c.accent, 0.14)))
                                    })
                                    .child(
                                        div()
                                            .w(gutter)
                                            .flex_none()
                                            .pr_2()
                                            .text_right()
                                            .text_color(rgb(if focused { c.text } else { c.muted }))
                                            .child(number.to_string()),
                                    )
                                    .child(div().flex_none().px_2().child(styled))
                            })
                            .collect()
                    },
                )
                .w_full()
                .h(px((count as f32 * 18. + 8.).min(340.)))
                .py_1()
                .track_scroll(buffer.scroll.clone())
                .with_width_from_item(Some(buffer.widest))
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::protocol::UiNode;
    use serde_json::json;

    #[test]
    fn source_spans_use_utf8_byte_offsets_and_preserve_quoted_comments() {
        let line = "fn café() { \"// δ\" } // note";
        let got: Vec<_> = tokens(line, "rust", &mut false)
            .into_iter()
            .map(|(range, t)| (&line[range], t))
            .collect();
        assert_eq!(
            got,
            [
                ("fn", Token::Keyword),
                ("\"// δ\"", Token::String),
                ("// note", Token::Comment)
            ]
        );
    }

    #[test]
    fn source_excerpt_validates_line_numbers_and_bounds() {
        let valid = |first: u32, focus: u32, text: &str| {
            serde_json::from_value::<UiNode>(
                json!({"type":"code","first_line":first,"active_line":focus,"text":text}),
            )
            .is_ok_and(|node| node.validate().is_ok())
        };
        assert!(valid(40, 41, "fn main() {\n}"));
        assert!(valid(u32::MAX, u32::MAX, "last"));
        assert!(!valid(u32::MAX, u32::MAX, "a\nb"));
        assert!(!valid(0, 0, "first"));
        assert!(!valid(1, 3, "a\nb"));
        assert!(!valid(1, 1, &"λ".repeat(32769)));
        assert!(valid(1, 158, &"line\n".repeat(160)));
        assert!(!valid(1, 1, &"line\n".repeat(161)));
    }
}
