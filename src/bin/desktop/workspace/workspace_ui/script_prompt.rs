//! Script questions use the same text field, focus and input method as the workspace palette.
use super::{Chrome, Sheet, WorkspaceUi, cycle};
use gpui::{
    Context, Div, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, ScrollStrategy,
    StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, canvas, div,
    prelude::FluentBuilder, px, rgb, uniform_list,
};
use rex_api::prompt::{PromptAnswer, PromptEvent, PromptItem, PromptKind, PromptRequest};
use std::{
    collections::{HashSet, VecDeque},
    ops::Range,
};

pub(super) struct ScriptPrompt {
    request: PromptRequest,
    checked: HashSet<String>,
    chosen: usize,
    waiting: VecDeque<PromptRequest>,
    sending: bool,
    error: Option<String>,
    scroll: UniformListScrollHandle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Item(usize),
    Text,
}

#[derive(Debug, PartialEq, Eq)]
enum Update {
    Unchanged,
    Refresh,
    Replace,
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Cancel,
    Confirm,
    Submit,
    Click { index: usize, row: Row },
    Move { previous: bool },
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Unchanged,
    Refresh,
    Center(usize),
    Reply(String, PromptAnswer),
}

impl ScriptPrompt {
    fn new(request: PromptRequest, waiting: VecDeque<PromptRequest>) -> Self {
        let checked = match &request.kind {
            PromptKind::Pick {
                items,
                multiple: true,
                ..
            } => items
                .iter()
                .filter(|item| item.selected)
                .map(|item| item.id.clone())
                .collect(),
            _ => HashSet::new(),
        };
        Self {
            request,
            checked,
            chosen: 0,
            waiting,
            sending: false,
            error: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn receive(active: &mut Option<Self>, event: PromptEvent) -> Update {
        match event {
            PromptEvent::Requested(request) => {
                if let Some(current) = active {
                    if current.request.call_id != request.call_id
                        && !current.waiting.iter().any(|p| p.call_id == request.call_id)
                    {
                        current.waiting.push_back(request);
                    }
                    return Update::Unchanged;
                }
                *active = Some(Self::new(request, VecDeque::new()));
                Update::Replace
            }
            PromptEvent::Ended { call_id, .. } => {
                let Some(current) = active else {
                    return Update::Unchanged;
                };
                if current.request.call_id != call_id {
                    current.waiting.retain(|p| p.call_id != call_id);
                    return Update::Unchanged;
                }
                let mut waiting = std::mem::take(&mut current.waiting);
                *active = waiting
                    .pop_front()
                    .map(|request| Self::new(request, waiting));
                Update::Replace
            }
            PromptEvent::Error { call_id, message } => {
                let Some(prompt) = active.as_mut().filter(|p| p.request.call_id == call_id) else {
                    return Update::Unchanged;
                };
                prompt.failed(message);
                Update::Refresh
            }
        }
    }

    fn failed(&mut self, message: String) {
        self.error = Some(message);
        self.sending = false;
    }

    pub(super) fn filter_changed(&mut self) {
        self.chosen = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn rows(&self, query: &str) -> Vec<Row> {
        let PromptKind::Pick {
            items, allow_other, ..
        } = &self.request.kind
        else {
            return vec![Row::Text];
        };
        let filter = query.to_lowercase();
        let mut rows: Vec<_> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                filter.is_empty()
                    || [
                        Some(item.title.as_str()),
                        Some(item.id.as_str()),
                        item.subtitle.as_deref(),
                        item.detail.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|s| s.to_lowercase().contains(&filter))
            })
            .map(|(i, _)| Row::Item(i))
            .collect();
        if *allow_other {
            rows.push(Row::Text);
        }
        rows
    }

    fn checked_ids(&self) -> Vec<String> {
        match &self.request.kind {
            PromptKind::Pick { items, .. } => items
                .iter()
                .filter(|item| self.checked.contains(&item.id))
                .map(|item| item.id.clone())
                .collect(),
            _ => Vec::new(),
        }
    }

    fn reply(&mut self, answer: PromptAnswer) -> Outcome {
        self.sending = true;
        self.error = None;
        Outcome::Reply(self.request.call_id.clone(), answer)
    }

    fn act(&mut self, action: Action, text: &str) -> Outcome {
        if self.sending {
            return Outcome::Unchanged;
        }
        let row = match action {
            Action::Cancel => return self.reply(PromptAnswer::Cancel),
            Action::Move { previous } => {
                let Some(index) = cycle(self.chosen, self.rows(text).len(), previous) else {
                    return Outcome::Unchanged;
                };
                self.chosen = index;
                return Outcome::Center(index);
            }
            Action::Confirm
                if matches!(self.request.kind, PromptKind::Pick { multiple: true, .. }) =>
            {
                return self.reply(PromptAnswer::Ids(self.checked_ids()));
            }
            Action::Confirm | Action::Submit => {
                let Some(row) = self.rows(text).get(self.chosen).copied() else {
                    return Outcome::Unchanged;
                };
                row
            }
            Action::Click { index, row } => {
                self.chosen = index;
                row
            }
        };
        match (&self.request.kind, row) {
            (
                PromptKind::Input { .. }
                | PromptKind::Pick {
                    allow_other: true, ..
                },
                Row::Text,
            ) => self.reply(PromptAnswer::Text(text.to_owned())),
            (
                PromptKind::Pick {
                    items, multiple, ..
                },
                Row::Item(i),
            ) => {
                let Some(item) = items.get(i) else {
                    return Outcome::Unchanged;
                };
                if !*multiple {
                    return self.reply(PromptAnswer::Ids(vec![item.id.clone()]));
                }
                if !self.checked.remove(&item.id) {
                    self.checked.insert(item.id.clone());
                }
                Outcome::Refresh
            }
            _ => Outcome::Unchanged,
        }
    }
}

impl WorkspaceUi {
    pub(super) fn handle_script_prompt(
        &mut self,
        event: PromptEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ScriptPrompt::receive(&mut self.prompt, event) {
            Update::Unchanged => (),
            Update::Refresh => cx.notify(),
            Update::Replace => {
                // close_sheet would otherwise send cancellation to the new request.
                let next = self.prompt.take();
                if self.picker.is_some() {
                    self.close_sheet(window, cx);
                }
                if let Some(prompt) = next {
                    let initial = match &prompt.request.kind {
                        PromptKind::Input { value } | PromptKind::Pick { value, .. } => {
                            value.clone()
                        }
                    };
                    self.prompt = Some(prompt);
                    self.open_sheet(Sheet::Prompt, initial, window, cx);
                }
            }
        }
    }

    pub(super) fn script_prompt_action(&mut self, action: Action, cx: &mut Context<Self>) {
        let (Some(prompt), Some(picker)) = (&mut self.prompt, &self.picker) else {
            return;
        };
        match prompt.act(action, picker.field.text()) {
            Outcome::Unchanged => return,
            Outcome::Refresh => (),
            Outcome::Center(index) => prompt.scroll.scroll_to_item(index, ScrollStrategy::Center),
            Outcome::Reply(call_id, answer) => {
                if let Err(error) = self
                    .connection
                    .session
                    .commands
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Disconnected from Rex"))
                    .and_then(|commands| commands.reply_prompt(call_id, answer))
                {
                    prompt.failed(error.to_string());
                }
            }
        }
        cx.notify();
    }

    pub(super) fn script_prompt_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(prompt), Some(picker)) = (&self.prompt, &self.picker) else {
            return false;
        };
        if picker.field.is_composing() {
            return false;
        }
        if prompt.sending {
            return true;
        }
        let stroke = &event.keystroke;
        let action = match stroke.key.as_str() {
            "escape" => Action::Cancel,
            "enter" if stroke.modifiers.platform => Action::Confirm,
            "enter" => Action::Submit,
            "up" | "down" => Action::Move {
                previous: stroke.key == "up",
            },
            _ => return false,
        };
        self.script_prompt_action(action, cx);
        true
    }

    pub(super) fn script_prompt_view(&self, c: Chrome, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (Some(prompt), Some(picker)) = (&self.prompt, &self.picker) else {
            return div().into_any_element();
        };
        let input = matches!(&prompt.request.kind, PromptKind::Input { .. });
        let placeholder = prompt.request.placeholder.clone().unwrap_or_else(|| {
            if input {
                "Enter text…".into()
            } else {
                "Filter items…".into()
            }
        });
        let query = picker.field.text();
        let rows = prompt.rows(query);
        let mut menu = div()
            .id("script-prompt")
            .pb(px(5.))
            .w(px(400.))
            .max_w_full()
            .rounded(px(10.))
            .bg(rgb(c.panel))
            .border_1()
            .border_color(rgb(c.line))
            .shadow_lg()
            .overflow_hidden()
            .occlude()
            .on_mouse_down_out(
                cx.listener(|ui, _, _, cx| ui.script_prompt_action(Action::Cancel, cx)),
            )
            .child(
                div()
                    .px(px(12.))
                    .pt(px(9.))
                    .pb(px(2.))
                    .text_size(px(12.))
                    .text_color(rgb(c.muted))
                    .child(prompt.request.title.clone()),
            )
            .child(
                div()
                    .h(px(36.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(rgb(c.line))
                    .child(self.picker_text_field(placeholder, None, c, cx)),
            );
        if rows.is_empty() {
            menu = menu.child(div().p_2().text_color(rgb(c.muted)).child("No matches"));
        } else {
            let size = rows.len();
            let list = uniform_list(
                "script-prompt-rows",
                size,
                cx.processor(move |ui, range: Range<usize>, _, cx| {
                    range
                        .filter_map(|i| rows.get(i).map(|row| ui.script_prompt_row(*row, i, c, cx)))
                        .collect()
                }),
            )
            .track_scroll(prompt.scroll.clone())
            .h(px((size.min(7) as f32) * 40.))
            .w_full();
            menu = menu.child(div().px(px(5.)).pt(px(5.)).child(list));
        }
        if matches!(
            &prompt.request.kind,
            PromptKind::Pick { multiple: true, .. }
        ) {
            let caption = prompt.request.confirm.as_deref().unwrap_or("Confirm");
            menu = menu.child(
                div()
                    .id("confirm-script-picks")
                    .mx(px(5.))
                    .rounded(px(6.))
                    .tab_index(0)
                    .cursor_pointer()
                    .px(px(12.))
                    .h(px(31.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(rgb(c.line))
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .child(format!("{caption} ({})", prompt.checked.len()))
                    .child("Super + Return")
                    .on_click(cx.listener(|ui, _, _, cx| {
                        ui.script_prompt_action(Action::Confirm, cx);
                    })),
            );
        }
        if let Some(err) = &prompt.error {
            menu = menu.child(
                div()
                    .px(px(10.))
                    .py(px(5.))
                    .text_color(rgb(c.text))
                    .child(err.clone()),
            );
        }
        div()
            .absolute()
            .inset_0()
            .pt(px(48.))
            .px(px(8.))
            .flex()
            .flex_col()
            .items_center()
            .child(menu)
            .into_any_element()
    }

    fn script_prompt_row(
        &self,
        row: Row,
        index: usize,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (Some(prompt), Some(picker)) = (&self.prompt, &self.picker) else {
            return div().into_any_element();
        };
        let mut el = div()
            .id(("script-choice", index))
            .rounded(px(6.))
            .h(px(40.))
            .px(px(10.))
            .flex()
            .gap(px(8.))
            .items_center()
            .cursor_pointer()
            .when(prompt.chosen == index, |s| s.bg(rgb(c.selected)))
            .hover(move |s| s.bg(rgb(c.hover)))
            .on_click(cx.listener(move |ui, _, _, cx| {
                ui.script_prompt_action(Action::Click { index, row }, cx);
            }));
        match (&prompt.request.kind, row) {
            (
                PromptKind::Pick {
                    items, multiple, ..
                },
                Row::Item(i),
            ) => {
                let item = &items[i];
                if *multiple {
                    el = el.child(
                        div()
                            .size(px(15.))
                            .border_1()
                            .border_color(rgb(c.muted))
                            .rounded(px(3.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(prompt.checked.contains(&item.id), |s| s.child("✓")),
                    );
                }
                if let Some(icon) = item.icon.as_deref().and_then(prompt_icon) {
                    el = el.child(icon_view(icon, c));
                }
                el = el.child(item_text(item, c));
                if let Some(detail) = &item.detail {
                    el = el.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(c.muted))
                            .child(detail.clone()),
                    );
                }
            }
            (_, Row::Text) => {
                let caption = if matches!(prompt.request.kind, PromptKind::Input { .. }) {
                    prompt.request.confirm.clone()
                } else {
                    None
                }
                .unwrap_or_else(|| format!("Use “{}”", picker.field.text()));
                el = el
                    .child(div().flex_1().child(caption))
                    .child(div().text_color(rgb(c.muted)).child("↩"));
            }
            _ => {}
        }
        el.into_any_element()
    }
}

fn item_text(item: &PromptItem, c: Chrome) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().child(item.title.clone()))
        .when_some(item.subtitle.as_ref(), |s, t| {
            s.child(
                div()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(rgb(c.muted))
                    .child(t.clone()),
            )
        })
}

// Sixteen pictograms defined by rex.ui.pick, drawn on a 16-point grid.
type Icon = &'static [&'static [(u8, u8)]];
fn prompt_icon(icon: &str) -> Option<Icon> {
    Some(match icon {
        "document" => &[
            &[(3, 1), (9, 1), (13, 5), (13, 15), (3, 15), (3, 1)],
            &[(9, 1), (9, 5), (13, 5)],
        ],
        "folder" => &[&[(1, 4), (6, 4), (8, 6), (15, 6), (14, 13), (2, 13), (1, 4)]],
        "branch" => &[
            &[(4, 2), (4, 14)],
            &[(12, 3), (12, 6), (10, 8), (6, 9), (4, 11)],
        ],
        "terminal" => &[
            &[(1, 3), (15, 3), (15, 13), (1, 13), (1, 3)],
            &[(4, 6), (6, 8), (4, 10)],
            &[(8, 10), (11, 10)],
        ],
        "code" => &[
            &[(5, 4), (1, 8), (5, 12)],
            &[(11, 4), (15, 8), (11, 12)],
            &[(10, 2), (6, 14)],
        ],
        "server" => &[
            &[(2, 2), (14, 2), (14, 7), (2, 7), (2, 2)],
            &[(2, 9), (14, 9), (14, 14), (2, 14), (2, 9)],
            &[(4, 4), (6, 4)],
            &[(4, 11), (6, 11)],
        ],
        "database" => &[
            &[
                (2, 4),
                (4, 2),
                (12, 2),
                (14, 4),
                (12, 6),
                (4, 6),
                (2, 4),
                (2, 12),
                (4, 14),
                (12, 14),
                (14, 12),
                (14, 4),
            ],
            &[(2, 8), (4, 10), (12, 10), (14, 8)],
        ],
        "package" => &[
            &[
                (1, 5),
                (8, 1),
                (15, 5),
                (15, 12),
                (8, 16),
                (1, 12),
                (1, 5),
                (8, 9),
                (15, 5),
            ],
            &[(8, 9), (8, 16)],
        ],
        "globe" => &[
            &[
                (8, 1),
                (12, 2),
                (15, 6),
                (15, 10),
                (12, 14),
                (8, 15),
                (4, 14),
                (1, 10),
                (1, 6),
                (4, 2),
                (8, 1),
                (5, 5),
                (5, 11),
                (8, 15),
                (11, 11),
                (11, 5),
                (8, 1),
            ],
            &[(1, 8), (15, 8)],
        ],
        "link" => &[
            &[(6, 6), (9, 3), (12, 2), (14, 4), (14, 6), (10, 10)],
            &[(10, 10), (6, 14), (3, 14), (1, 12), (2, 9), (6, 5)],
            &[(5, 11), (11, 5)],
        ],
        "person" => &[
            &[
                (8, 2),
                (10, 3),
                (11, 5),
                (10, 7),
                (8, 8),
                (6, 7),
                (5, 5),
                (6, 3),
                (8, 2),
            ],
            &[(2, 15), (3, 12), (6, 10), (10, 10), (13, 12), (14, 15)],
        ],
        "tag" => &[
            &[(2, 2), (8, 2), (15, 9), (9, 15), (2, 8), (2, 2)],
            &[(5, 5), (7, 5)],
        ],
        "clock" => &[
            &[
                (8, 1),
                (12, 2),
                (15, 6),
                (15, 10),
                (12, 14),
                (8, 15),
                (4, 14),
                (1, 10),
                (1, 6),
                (4, 2),
                (8, 1),
            ],
            &[(8, 4), (8, 8), (11, 10)],
        ],
        "star" => &[&[
            (8, 1),
            (10, 6),
            (15, 6),
            (11, 10),
            (12, 15),
            (8, 12),
            (4, 15),
            (5, 10),
            (1, 6),
            (6, 6),
            (8, 1),
        ]],
        "gear" => &[
            &[
                (7, 1),
                (9, 1),
                (10, 4),
                (13, 3),
                (15, 6),
                (13, 8),
                (15, 10),
                (13, 13),
                (10, 12),
                (9, 15),
                (7, 15),
                (6, 12),
                (3, 13),
                (1, 10),
                (3, 8),
                (1, 6),
                (3, 3),
                (6, 4),
                (7, 1),
            ],
            &[(8, 6), (10, 8), (8, 10), (6, 8), (8, 6)],
        ],
        "plus" => &[&[(8, 2), (8, 14)], &[(2, 8), (14, 8)]],
        _ => return None,
    })
}

fn icon_view(lines: Icon, c: Chrome) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let mut path = gpui::PathBuilder::stroke(px(1.2));
            for line in lines {
                for (i, &(x, y)) in line.iter().enumerate() {
                    let pos = bounds.origin + gpui::point(px(x.into()), px(y.into()));
                    if i == 0 {
                        path.move_to(pos)
                    } else {
                        path.line_to(pos)
                    }
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(c.muted));
            }
        },
    )
    .size(px(16.))
    .flex_shrink_0()
}

#[cfg(test)]
mod tests {
    use super::{
        Action, Outcome, PromptAnswer, PromptEvent, PromptRequest, Row, ScriptPrompt, Update,
        VecDeque,
    };
    use serde_json::json;

    fn prompt(multiple: bool, other: bool) -> ScriptPrompt {
        let kind = serde_json::from_value(json!({"kind":"pick","items":[
            {"id":"one","title":"first","subtitle":"Source","detail":"A","selected":true},
            {"id":"two","title":"second","subtitle":"Docs","detail":"B","selected":false},
            {"id":"three","title":"third","subtitle":"Source","detail":"C","selected":true}
        ],"multiple":multiple,"allow_other":other}))
        .unwrap();
        ScriptPrompt::new(
            PromptRequest {
                call_id: "id".into(),
                action: "test".into(),
                title: "Choose".into(),
                placeholder: None,
                confirm: None,
                kind,
                timeout_ms: 300000,
            },
            VecDeque::new(),
        )
    }

    #[test]
    fn filtering_preserves_server_order_and_all_checked_items() {
        let prompt = prompt(true, false);
        assert_eq!(prompt.rows("source"), [Row::Item(0), Row::Item(2)]);
        assert_eq!(prompt.rows("DOCS"), [Row::Item(1)]);
        assert!(prompt.rows("unknown").is_empty());
        assert_eq!(prompt.checked_ids(), ["one", "three"]);
    }

    #[test]
    fn free_text_remains_available_alongside_matches() {
        let mut prompt = prompt(false, true);
        assert_eq!(prompt.rows("First"), [Row::Item(0), Row::Text]);
        assert_eq!(prompt.rows("custom"), [Row::Text]);
        assert!(prompt.checked.is_empty());
        assert_eq!(
            prompt.act(Action::Submit, "custom"),
            Outcome::Reply("id".into(), PromptAnswer::Text("custom".into()))
        );
    }

    #[test]
    fn queued_prompts_advance_in_order_without_duplicates_or_expired_calls() {
        let mut active = None;
        let request = |id: &str| {
            PromptEvent::Requested(PromptRequest {
                call_id: id.into(),
                ..prompt(false, false).request
            })
        };
        let end = |id: &str| PromptEvent::Ended {
            call_id: id.into(),
            reason: "ended".into(),
        };
        assert_eq!(
            ScriptPrompt::receive(&mut active, request("a")),
            Update::Replace
        );
        for id in ["a", "b", "c", "b", "d"] {
            assert_eq!(
                ScriptPrompt::receive(&mut active, request(id)),
                Update::Unchanged
            );
        }
        assert_eq!(
            ScriptPrompt::receive(&mut active, end("c")),
            Update::Unchanged
        );
        for id in ["a", "b", "d"] {
            assert_eq!(active.as_ref().unwrap().request.call_id, id);
            assert_eq!(ScriptPrompt::receive(&mut active, end(id)), Update::Replace);
        }
        assert!(active.is_none());
    }

    #[test]
    fn only_a_matching_error_allows_retry_after_cancellation() {
        let mut active = Some(prompt(false, false));
        let error = |id: &str| PromptEvent::Error {
            call_id: id.into(),
            message: "retry".into(),
        };
        let current = active.as_mut().unwrap();
        assert_eq!(
            current.act(Action::Cancel, ""),
            Outcome::Reply("id".into(), PromptAnswer::Cancel)
        );
        assert_eq!(
            ScriptPrompt::receive(&mut active, error("other")),
            Update::Unchanged
        );
        assert_eq!(
            active.as_mut().unwrap().act(Action::Submit, ""),
            Outcome::Unchanged
        );
        assert_eq!(
            ScriptPrompt::receive(&mut active, error("id")),
            Update::Refresh
        );
        let current = active.as_mut().unwrap();
        assert_eq!(current.error.as_deref(), Some("retry"));
        assert_eq!(
            current.act(Action::Submit, "DOCS"),
            Outcome::Reply("id".into(), PromptAnswer::Ids(vec!["two".into()]))
        );
        assert!(current.error.is_none());
        current.failed("disconnected".into());
        assert!(!current.sending);
    }

    #[test]
    fn filtered_navigation_and_clicks_keep_hidden_checks_in_server_order() {
        let mut current = prompt(true, false);
        assert_eq!(
            current.act(Action::Move { previous: true }, "Source"),
            Outcome::Center(1)
        );
        assert_eq!(current.act(Action::Submit, "Source"), Outcome::Refresh);
        assert_eq!(current.checked_ids(), ["one"]);
        current.filter_changed();
        assert_eq!(current.chosen, 0);
        assert_eq!(current.act(Action::Submit, "unknown"), Outcome::Unchanged);
        assert_eq!(
            current.act(
                Action::Click {
                    index: 0,
                    row: Row::Item(1)
                },
                "Docs"
            ),
            Outcome::Refresh
        );
        assert_eq!(
            current.act(Action::Confirm, "Docs"),
            Outcome::Reply(
                "id".into(),
                PromptAnswer::Ids(vec!["one".into(), "two".into()])
            )
        );
    }
}
