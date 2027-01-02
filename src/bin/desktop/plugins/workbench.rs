use super::{
    controls::value_event,
    protocol::{Tone, UiAction, UiNode, validate_control_id},
    render::{ActionDispatch, render_node, tone_color},
};
use crate::workspace::workspace_ui::Chrome;
use anyhow::{Result, ensure};
use gpui::{
    AnyElement, App, Div, FontWeight, IntoElement, KeyDownEvent, RenderOnce, SharedString, Window,
    div, prelude::*, px, relative, rgb,
};
use rex_config::theme::blend;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NarrowPane {
    #[default]
    Primary,
    Detail,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Split {
    primary: Box<UiNode>,
    detail: Box<UiNode>,
    compact_controls: Option<Box<UiNode>>,
    #[serde(default = "default_fraction")]
    fraction: f32,
    #[serde(default = "default_breakpoint")]
    breakpoint: f32,
    #[serde(default)]
    narrow: NarrowPane,
    #[serde(default)]
    pub(super) fill: bool,
}

fn default_fraction() -> f32 {
    0.64
}

fn default_breakpoint() -> f32 {
    760.
}

impl Split {
    pub(super) fn children(&self) -> impl Iterator<Item = &UiNode> {
        [self.primary.as_ref(), self.detail.as_ref()]
            .into_iter()
            .chain(self.compact_controls.as_deref())
    }

    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            (0.15..=0.85).contains(&self.fraction),
            "invalid split fraction"
        );
        ensure!(
            (200.0..=2400.0).contains(&self.breakpoint),
            "invalid split breakpoint"
        );
        Ok(())
    }

    pub(super) fn render(
        &self,
        c: Chrome,
        dispatch: &ActionDispatch,
        key: SharedString,
    ) -> AnyElement {
        SplitView {
            primary: render_node(&self.primary, c, dispatch, &key, 0),
            detail: render_node(&self.detail, c, dispatch, &key, 1),
            compact_controls: self
                .compact_controls
                .as_ref()
                .map(|node| render_node(node, c, dispatch, &key, 2)),
            fraction: self.fraction,
            breakpoint: self.breakpoint,
            narrow: self.narrow,
            fill: self.fill,
            key,
            c,
        }
        .into_any_element()
    }
}

#[derive(IntoElement)]
struct SplitView {
    key: SharedString,
    c: Chrome,
    primary: AnyElement,
    detail: AnyElement,
    compact_controls: Option<AnyElement>,
    fraction: f32,
    breakpoint: f32,
    narrow: NarrowPane,
    fill: bool,
}

impl RenderOnce for SplitView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let breakpoint = px(self.breakpoint);
        let key = self.key;
        let wide = window.use_keyed_state(key.clone(), cx, |window, _| {
            window.viewport_size().width >= breakpoint
        });
        let pane = |side| {
            div()
                .id(SharedString::from(format!("{key}-{side}")))
                .min_w_0()
                .when(self.fill, |pane| {
                    pane.h_full().min_h_0().overflow_y_scroll()
                })
        };
        let mut body = div()
            .w_full()
            .min_w_0()
            .when(self.fill, |row| row.h_full().min_h_0());
        if *wide.read(cx) {
            body = body
                .flex()
                .child(
                    pane("primary")
                        .w(relative(self.fraction))
                        .pr_3()
                        .child(self.primary),
                )
                .child(
                    pane("detail")
                        .flex_1()
                        .pl_3()
                        .border_l_1()
                        .border_color(rgb(self.c.line))
                        .child(self.detail),
                );
        } else {
            let active = match self.narrow {
                NarrowPane::Primary => pane("primary").child(self.primary),
                NarrowPane::Detail => pane("detail").child(self.detail),
            };
            body = body
                .flex()
                .flex_col()
                .when_some(self.compact_controls, |column, controls| {
                    column.child(div().w_full().flex_shrink_0().pb_1().child(controls))
                })
                .child(active.w_full().when(self.fill, |pane| pane.flex_1()));
        }
        div()
            .w_full()
            .min_w_0()
            .when(self.fill, |split| {
                split.h_full().flex_1().min_h_0().overflow_hidden()
            })
            .on_children_prepainted(move |children, window, cx| {
                if let Some(child) = children.first() {
                    let next = child.size.width >= breakpoint;
                    if *wide.read(cx) != next {
                        wide.update(cx, |wide, _| *wide = next);
                        window.request_animation_frame();
                    }
                }
            })
            .child(body)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct LedgerColumn {
    label: String,
    #[serde(default = "default_weight")]
    weight: f32,
    #[serde(default)]
    mono: bool,
}

fn default_weight() -> f32 {
    1.
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct LedgerRow {
    id: String,
    cells: Vec<String>,
    #[serde(default)]
    tone: Tone,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Ledger {
    id: String,
    columns: Vec<LedgerColumn>,
    rows: Vec<LedgerRow>,
    selected: Option<String>,
    on_select: Option<UiAction>,
    empty: Option<String>,
}

impl Ledger {
    pub(super) fn validate(&self) -> Result<usize> {
        validate_control_id(&self.id)?;
        ensure!(
            (1..=16).contains(&self.columns.len()),
            "ledger requires 1 to 16 columns"
        );
        for col in &self.columns {
            ensure!(
                (0.1..=100.).contains(&col.weight),
                "invalid ledger column weight"
            );
        }
        let mut ids = HashSet::new();
        for row in &self.rows {
            validate_control_id(&row.id)?;
            ensure!(ids.insert(row.id.as_str()), "duplicate ledger row id");
            ensure!(
                row.cells.len() == self.columns.len(),
                "ledger row width must match columns"
            );
        }
        ensure!(
            self.selected.as_deref().is_none_or(|id| ids.contains(id)),
            "selected ledger row is missing"
        );
        Ok(self.columns.len() + (self.columns.len() + 1) * self.rows.len())
    }

    fn line(&self, cells: impl Iterator<Item = String>, dot: Option<u32>, header: bool) -> Div {
        let total: f32 = self.columns.iter().map(|col| col.weight).sum();
        div().w_full().min_w_0().flex().items_center().children(
            self.columns
                .iter()
                .zip(cells)
                .enumerate()
                .map(|(i, (column, text))| {
                    div()
                        .w(relative(column.weight / total))
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .px_1()
                        .gap_1()
                        .when(i == 0, |cell| {
                            cell.child(
                                div()
                                    .flex_shrink_0()
                                    .size(px(5.))
                                    .rounded_full()
                                    .when_some(dot, |mark, value| mark.bg(rgb(value))),
                            )
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .when(!header && column.mono, |cell| {
                                    cell.font_family("monospace").text_size(px(11.))
                                })
                                .child(text),
                        )
                }),
        )
    }

    pub(super) fn render(
        &self,
        c: Chrome,
        dispatch: &ActionDispatch,
        key: &SharedString,
    ) -> AnyElement {
        let event = value_event(&self.id, self.on_select.as_ref(), dispatch);
        let mut table = div()
            .id(key.clone())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .border_1()
            .border_color(rgb(c.line))
            .rounded(px(4.))
            .overflow_hidden()
            .child(
                self.line(self.columns.iter().map(|col| col.label.clone()), None, true)
                    .h(px(27.))
                    .bg(rgb(c.tab_well))
                    .text_color(rgb(c.muted))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD),
            );
        if let Some(change) = event.clone() {
            let ids: Vec<_> = self.rows.iter().map(|row| row.id.clone()).collect();
            let selected = self
                .rows
                .iter()
                .position(|r| self.selected.as_ref() == Some(&r.id));
            table = table
                .focusable()
                .tab_stop(true)
                .focus(move |s| s.border_color(rgb(c.accent)))
                .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                    let next = match ev.keystroke.key.as_str() {
                        "down" => selected.map_or(0, |i| i + 1),
                        "up" => {
                            selected.map_or(ids.len().saturating_sub(1), |i| i.saturating_sub(1))
                        }
                        "home" => 0,
                        "end" => ids.len().saturating_sub(1),
                        _ => return,
                    };
                    if let Some(id) = ids.get(next) {
                        change(id, window, cx);
                        cx.stop_propagation();
                        window.prevent_default();
                    }
                });
        }
        if self.rows.is_empty() {
            return table
                .child(
                    div()
                        .px_2()
                        .py_3()
                        .text_color(rgb(c.muted))
                        .child(self.empty.clone().unwrap_or_else(|| "No rows".into())),
                )
                .into_any_element();
        }
        table
            .children(self.rows.iter().map(|row| {
                let active = Some(&row.id) == self.selected.as_ref();
                let color = tone_color(row.tone, None, c);
                self.line(row.cells.iter().cloned(), Some(color), false)
                    .id(SharedString::from(format!("{key}-{}", row.id)))
                    .h(px(31.))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(rgb(c.line))
                    .when(active, |line| {
                        line.bg(rgb(blend(c.background, c.accent, 0.18)))
                    })
                    .when_some(event.clone(), |line, change| {
                        let id = row.id.clone();
                        line.cursor_pointer()
                            .hover(move |line| line.bg(rgb(c.hover)))
                            .on_click(move |_, window, cx| {
                                change(&id, window, cx);
                                cx.stop_propagation();
                            })
                    })
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn ledger() -> Value {
        json!({"type":"ledger","id":"issues","columns":[{"label":"ID"},{"label":"Summary","weight":3}],
            "rows":[{"id":"rex-1","cells":["rex-1","Publish binary"]}],"selected":"rex-1"})
    }

    #[test]
    fn split_counts_both_branches_and_ledger_cells() {
        let tree: UiNode = serde_json::from_value(
            json!({"type":"split","primary":ledger(),"detail":{"type":"spacer"}}),
        )
        .unwrap();
        assert_eq!(tree.validate().unwrap(), 8);
        for invalid in [
            json!({"fraction":0}),
            json!({"breakpoint":-1}),
            json!({"detail":{"type":"input","id":""}}),
        ] {
            let mut tree = serde_json::to_value(&tree).unwrap();
            tree.as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            assert!(
                serde_json::from_value::<UiNode>(tree)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
    }

    #[test]
    fn split_counts_and_validates_compact_controls() {
        let mut tree = json!({"type":"split","primary":{"type":"spacer"},"detail":{"type":"spacer"},"compact_controls":ledger()});
        assert_eq!(
            serde_json::from_value::<UiNode>(tree.clone())
                .unwrap()
                .validate()
                .unwrap(),
            9
        );
        tree["compact_controls"]["selected"] = json!("unknown");
        assert!(
            serde_json::from_value::<UiNode>(tree)
                .unwrap()
                .validate()
                .is_err()
        );
    }

    #[test]
    fn ledger_rejects_invalid_rows_weights_and_selections() {
        for invalid in [
            json!({"selected":"missing"}),
            json!({"columns":[{"label":"ID","weight":0},{"label":"Summary"}]}),
            json!({"rows":[{"id":"one","cells":["one"]}]}),
            json!({"rows":[{"id":"one","cells":["one",""]},{"id":"one","cells":["one",""]}]}),
        ] {
            let mut tree = ledger();
            tree.as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            assert!(
                serde_json::from_value::<UiNode>(tree)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
    }
}
