//! Script questions use the same text field, focus and input method as the workspace palette.
use super::*;
use gpui::{Div, ScrollStrategy, UniformListScrollHandle, uniform_list};
use rex_api::prompt::{PromptAnswer, PromptEvent, PromptItem, PromptKind, PromptRequest};
use std::collections::VecDeque;

pub(super) struct ScriptPrompt {
    request: PromptRequest,
    checked: HashSet<String>,
    waiting: VecDeque<PromptRequest>,
    sending: bool,
    error: Option<String>,
    scroll: UniformListScrollHandle,
    last_filter: std::cell::RefCell<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Item(usize),
    Text,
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
            waiting,
            sending: false,
            error: None,
            scroll: UniformListScrollHandle::new(),
            last_filter: Default::default(),
        }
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
}

impl WorkspaceUi {
    pub(super) fn handle_script_prompt(
        &mut self,
        event: PromptEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PromptEvent::Requested(request) => {
                if let Some(current) = &mut self.prompt {
                    if current.request.call_id != request.call_id
                        && !current.waiting.iter().any(|p| p.call_id == request.call_id)
                    {
                        current.waiting.push_back(request);
                    }
                } else {
                    self.present_script_prompt(request, VecDeque::new(), window, cx);
                }
            }
            PromptEvent::Ended { call_id, .. } => {
                let Some(current) = &mut self.prompt else {
                    return;
                };
                if current.request.call_id != call_id {
                    current.waiting.retain(|p| p.call_id != call_id);
                    return;
                }
                let mut waiting = std::mem::take(&mut current.waiting);
                self.prompt = None;
                self.close_sheet(window, cx);
                if let Some(request) = waiting.pop_front() {
                    self.present_script_prompt(request, waiting, window, cx);
                }
            }
            PromptEvent::Error { call_id, message } => {
                if let Some(current) = &mut self.prompt
                    && current.request.call_id == call_id
                {
                    current.error = Some(message);
                    current.sending = false;
                    cx.notify();
                }
            }
        }
    }

    fn present_script_prompt(
        &mut self,
        request: PromptRequest,
        waiting: VecDeque<PromptRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picker.is_some() {
            self.close_sheet(window, cx);
        }
        let value = match &request.kind {
            PromptKind::Input { value } | PromptKind::Pick { value, .. } => value.clone(),
        };
        self.prompt = Some(ScriptPrompt::new(request, waiting));
        self.open_sheet(Sheet::Prompt, value, window, cx);
    }

    fn answer_script_prompt(&mut self, answer: PromptAnswer, cx: &mut Context<Self>) {
        let Some(prompt) = &mut self.prompt else {
            return;
        };
        if prompt.sending {
            return;
        }
        match self
            .connection
            .session
            .commands
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Disconnected from Rex"))
            .and_then(|commands| commands.reply_prompt(prompt.request.call_id.clone(), answer))
        {
            Ok(()) => {
                prompt.sending = true;
                prompt.error = None;
            }
            Err(error) => prompt.error = Some(error.to_string()),
        }
        cx.notify();
    }

    pub(super) fn cancel_script_prompt(&mut self, cx: &mut Context<Self>) {
        self.answer_script_prompt(PromptAnswer::Cancel, cx);
    }

    fn submit_script_row(&mut self, row: Row, cx: &mut Context<Self>) {
        let (Some(prompt), Some(picker)) = (&mut self.prompt, &self.picker) else {
            return;
        };
        if prompt.sending {
            return;
        }
        let answer = match (&prompt.request.kind, row) {
            (PromptKind::Input { .. }, Row::Text)
            | (
                PromptKind::Pick {
                    allow_other: true, ..
                },
                Row::Text,
            ) => PromptAnswer::Text(picker.field.text().to_owned()),
            (
                PromptKind::Pick {
                    items, multiple, ..
                },
                Row::Item(i),
            ) => {
                let Some(item) = items.get(i) else { return };
                if *multiple {
                    if !prompt.checked.remove(&item.id) {
                        prompt.checked.insert(item.id.clone());
                    }
                    cx.notify();
                    return;
                }
                PromptAnswer::Ids(vec![item.id.clone()])
            }
            _ => return,
        };
        self.answer_script_prompt(answer, cx);
    }

    pub(super) fn script_prompt_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(prompt), Some(picker)) = (&self.prompt, &mut self.picker) else {
            return false;
        };
        let stroke = &event.keystroke;
        if picker.field.is_composing() {
            return false;
        }
        if !prompt.sending {
            match stroke.key.as_str() {
                "escape" => self.cancel_script_prompt(cx),
                "enter"
                    if stroke.modifiers.platform
                        && matches!(
                            &prompt.request.kind,
                            PromptKind::Pick { multiple: true, .. }
                        ) =>
                {
                    self.answer_script_prompt(PromptAnswer::Ids(prompt.checked_ids()), cx);
                }
                "enter" => {
                    if let Some(row) = prompt.rows(picker.field.text()).get(picker.chosen).copied()
                    {
                        self.submit_script_row(row, cx);
                    }
                }
                "up" | "down" => {
                    let count = prompt.rows(picker.field.text()).len();
                    if count > 0 {
                        let next = cycle(picker.chosen, count, stroke.key == "up").unwrap_or(0);
                        picker.chosen = next;
                        prompt.scroll.scroll_to_item(next, ScrollStrategy::Center);
                        cx.notify();
                    }
                }
                _ => return false,
            }
        }
        cx.stop_propagation();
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
        if *prompt.last_filter.borrow() != query {
            query.clone_into(&mut prompt.last_filter.borrow_mut());
            prompt.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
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
            .on_mouse_down_out(cx.listener(|ui, _, _, cx| ui.cancel_script_prompt(cx)))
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
                        if let Some(prompt) = &ui.prompt {
                            ui.answer_script_prompt(PromptAnswer::Ids(prompt.checked_ids()), cx);
                        }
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
            .when(picker.chosen == index, |s| s.bg(rgb(c.selected)))
            .hover(move |s| s.bg(rgb(c.hover)))
            .on_click(cx.listener(move |ui, _, _, cx| {
                if let Some(picker) = &mut ui.picker {
                    picker.chosen = index;
                }
                ui.submit_script_row(row, cx);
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
    use super::*;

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
        let prompt = prompt(false, true);
        assert_eq!(prompt.rows("First"), [Row::Item(0), Row::Text]);
        assert_eq!(prompt.rows("custom"), [Row::Text]);
        assert!(prompt.checked.is_empty());
    }
}
