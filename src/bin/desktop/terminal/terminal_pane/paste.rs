use crate::settings::{
    confirmation::{self, Confirmation},
    modal_backdrop,
};
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, PromptResponse, Render,
    SharedString, Window, prelude::*,
};

pub(super) const PASTE: usize = 1;
pub(super) const PASTE_AND_DISABLE: usize = 2;

pub(super) struct PastePrompt {
    focus: FocusHandle,
    preview: SharedString,
    chosen: usize,
    opt_out: bool,
}

fn preview(text: &str) -> String {
    let mut result = String::new();
    let mut chars = text.chars().peekable();
    for _ in 0..1024 {
        match chars.next() {
            None => return result,
            Some('\r') => {
                chars.next_if_eq(&'\n');
                result.push('\n');
            }
            Some('\n') => result.push('\n'),
            Some('\t') => result.push_str("    "),
            Some(ch) if ch.is_control() => result.extend(ch.escape_default()),
            Some(ch) => result.push(ch),
        }
    }
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

impl PastePrompt {
    pub(super) fn new(text: &str, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            preview: preview(text).into(),
            chosen: 0,
            opt_out: false,
        }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.opt_out = !self.opt_out;
        cx.notify();
    }

    fn answer(&mut self, approved: bool, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(PromptResponse(match (approved, self.opt_out) {
            (false, _) => 0,
            (true, false) => PASTE,
            (true, true) => PASTE_AND_DISABLE,
        }));
    }
}

impl EventEmitter<PromptResponse> for PastePrompt {}

impl Focusable for PastePrompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PastePrompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = Confirmation {
            question: "Paste into terminal?",
            detail: "Pasting this text may run commands immediately.".into(),
            preview: Some(self.preview.clone()),
            buttons: ["Cancel", "Paste"],
            chosen: self.chosen,
            opt_out: self.opt_out,
        };
        modal_backdrop(
            "paste-confirmation",
            |view: &mut Self, window, cx| view.answer(false, window, cx),
            cx,
        )
        .size_full()
        .when(window.viewport_size().height < gpui::px(300.), |el| {
            el.p_2()
        })
        .track_focus(&self.focus)
        .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
            match confirmation::key(&event.keystroke, &mut view.chosen, 3, Some(0)) {
                Some(confirmation::CHECKBOX) => view.toggle(cx),
                Some(index) => view.answer(index == 1, window, cx),
                None => cx.notify(),
            }
            cx.stop_propagation();
        }))
        .child(panel.panel(window, cx, Self::toggle, Self::answer))
    }
}

#[cfg(test)]
mod tests {
    use super::preview;

    #[test]
    fn preview_keeps_lines_quotes_and_backslashes_but_exposes_control_bytes() {
        assert_eq!(
            preview("one\r\ntwo\rthree\n'four'\t\\file\u{1b}"),
            "one\ntwo\nthree\n'four'    \\file\\u{1b}"
        );
    }

    #[test]
    fn preview_only_marks_truncated_text() {
        let full = "λ".repeat(1024);
        assert_eq!(preview(&full), full);
        assert_eq!(preview(&format!("{full}more")), format!("{full}…"));
    }
}
