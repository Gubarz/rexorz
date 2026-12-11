use super::{
    protocol::{SelectOption, UiAction},
    render::ActionDispatch,
};
use crate::{
    settings::text_field::{FieldEvent, TextField},
    workspace::workspace_ui::Chrome,
};
use gpui::{
    App, Bounds, Context, FocusHandle, IntoElement, KeyDownEvent, MouseButton, Pixels, Render,
    RenderOnce, SharedString, Window, canvas, deferred, div, prelude::*, px, rgb,
};
use serde_json::{Value, json};
use std::rc::Rc;

pub(super) fn value_event(
    id: &str,
    action: Option<&UiAction>,
    dispatch: &ActionDispatch,
) -> Option<FieldEvent> {
    let action = action?.clone();
    let id = id.to_owned();
    let dispatch = dispatch.clone();
    Some(Rc::new(move |value, window, cx| {
        let mut action = action.clone();
        match &mut action {
            UiAction::PluginEvent { payload, .. } => {
                if !payload.is_object() {
                    *payload = if payload.is_null() {
                        json!({})
                    } else {
                        json!({ "data": payload.take() })
                    };
                }
                payload["id"] = json!(id);
                payload["value"] = json!(value);
            }
            UiAction::RexAction { args, .. } => {
                if args.is_null() {
                    *args = json!({});
                }
                if let Some(args) = args.as_object_mut() {
                    args.insert("value".into(), Value::String(value.to_owned()));
                }
            }
            _ => {}
        }
        dispatch(action, window, cx);
    }))
}

#[derive(IntoElement)]
pub(super) struct InputWidget {
    pub(super) key: SharedString,
    pub(super) value: String,
    pub(super) placeholder: String,
    pub(super) change: Option<FieldEvent>,
    pub(super) submit: Option<FieldEvent>,
}

impl RenderOnce for InputWidget {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let field = window.use_keyed_state(self.key, cx, |_, cx| {
            TextField::text(self.value.clone(), cx)
        });
        field.update(cx, |field, cx| {
            field.configure(
                self.value,
                self.placeholder,
                self.change,
                self.submit,
                window,
                cx,
            );
        });
        div().w_full().min_w_0().child(field)
    }
}

#[derive(IntoElement)]
pub(super) struct SelectWidget {
    pub(super) key: SharedString,
    pub(super) options: Vec<SelectOption>,
    pub(super) selected: Option<String>,
    pub(super) change: Option<FieldEvent>,
}

impl RenderOnce for SelectWidget {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let select = window.use_keyed_state(self.key, cx, |window, cx| SelectView {
            options: Vec::new(),
            selected: None,
            model: None,
            cursor: None,
            change: None,
            trigger: None,
            menu: None,
            focus: cx.focus_handle(),
            c: Chrome::appearance(window, cx),
        });
        let colors = Chrome::appearance(window, cx);
        select.update(cx, |view, _| {
            view.cursor = view.cursor.and_then(|cursor| {
                self.options
                    .len()
                    .checked_sub(1)
                    .map(|last| cursor.min(last))
            });
            view.options = self.options;
            if view.model != self.selected {
                view.selected.clone_from(&self.selected);
                view.model = self.selected;
            } else if view.selected_index().is_none() {
                view.selected = None;
            }
            view.change = self.change;
            view.c = colors;
        });
        select
    }
}

struct SelectView {
    options: Vec<SelectOption>,
    selected: Option<String>,
    model: Option<String>,
    cursor: Option<usize>,
    change: Option<FieldEvent>,
    focus: FocusHandle,
    trigger: Option<Bounds<Pixels>>,
    menu: Option<Bounds<Pixels>>,
    c: Chrome,
}

impl SelectView {
    fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_deref()?;
        self.options
            .iter()
            .position(|option| option.value == selected)
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        if self.cursor.take().is_none() && !self.options.is_empty() {
            self.cursor = Some(self.selected_index().unwrap_or(0));
        }
        cx.notify();
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor = None;
        self.menu = None;
        if let Some(option) = self.options.get(index) {
            self.selected = Some(option.value.clone());
            if let Some(change) = &self.change {
                change(&option.value, window, cx);
            }
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "enter" | "space" => {
                if let Some(index) = self.cursor {
                    self.choose(index, window, cx);
                } else {
                    self.toggle(cx);
                }
            }
            "up" | "down" if !self.options.is_empty() => {
                let last = self.options.len() - 1;
                self.cursor = Some(match self.cursor {
                    Some(index) if event.keystroke.key == "up" => index.saturating_sub(1),
                    Some(index) => (index + 1).min(last),
                    None => self.selected_index().unwrap_or(0),
                });
                cx.notify();
            }
            "escape" if self.cursor.take().is_some() => {
                self.menu = None;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for SelectView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.c;
        let label = self
            .selected_index()
            .map_or("Choose…", |i| self.options[i].label.as_str());
        let menu_height = px((self.options.len() as f32 * 24.).min(180.));
        let open_above = self.trigger.is_some_and(|bounds| {
            bounds.bottom() + menu_height > window.viewport_size().height
                && bounds.top() > menu_height
        });
        let trigger_view = cx.weak_entity();
        let menu_view = trigger_view.clone();
        div()
            .id("plugin-select")
            .track_focus(&self.focus)
            .tab_index(0)
            .w_full()
            .relative()
            .rounded(px(5.))
            .border_1()
            .border_color(rgb(c.line))
            .focus(move |s| s.border_color(rgb(c.accent)))
            .flex()
            .flex_col()
            .min_w_0()
            .gap_1()
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                if !view
                    .menu
                    .is_some_and(|bounds| bounds.contains(&event.position))
                    && view.cursor.take().is_some()
                {
                    cx.notify();
                }
            }))
            .child(
                div()
                    .id("plugin-select-trigger")
                    .relative()
                    .w_full()
                    .flex()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_1()
                    .rounded(px(5.))
                    .bg(rgb(c.tab_well))
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .cursor_pointer()
                    .child(div().truncate().child(label.to_owned()))
                    .child("⌄")
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                let _ =
                                    trigger_view.update(cx, |view, _| view.trigger = Some(bounds));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, window, cx| {
                            view.focus.focus(window);
                            cx.stop_propagation();
                        }),
                    )
                    .on_click(cx.listener(|view, _, _, cx| view.toggle(cx))),
            )
            .when_some(self.cursor, |root, cursor| {
                root.child(deferred(
                    div()
                        .id("plugin-select-options")
                        .absolute()
                        .left_0()
                        .w_full()
                        .when(open_above, |s| s.bottom_full())
                        .when(!open_above, |s| s.top_full())
                        .occlude()
                        .flex()
                        .flex_col()
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .rounded(px(5.))
                        .border_1()
                        .border_color(rgb(c.line))
                        .bg(rgb(c.panel))
                        .child(
                            canvas(
                                move |bounds, _, cx| {
                                    let _ =
                                        menu_view.update(cx, |view, _| view.menu = Some(bounds));
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .children(self.options.iter().enumerate().map(|(i, option)| {
                            div()
                                .id(("choice", i))
                                .px_2()
                                .py_1()
                                .cursor_pointer()
                                .when(i == cursor, |s| s.bg(rgb(c.selected)))
                                .hover(move |s| s.bg(rgb(c.hover)))
                                .child(div().truncate().child(option.label.clone()))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.choose(i, window, cx);
                                }))
                        })),
                ))
            })
    }
}
