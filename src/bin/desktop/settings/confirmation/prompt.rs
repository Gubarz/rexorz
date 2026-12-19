use super::{Colors, dialog_button, dialog_panel, key};
use crate::settings::modal_backdrop;
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, PromptButton, PromptHandle,
    PromptLevel, PromptResponse, Render, RenderablePromptHandle, ScrollHandle, SharedString,
    Window, div, prelude::*, px, rgb,
};

struct Dialog {
    focus: FocusHandle,
    title: SharedString,
    detail: Option<SharedString>,
    buttons: Vec<PromptButton>,
    cancel: Option<usize>,
    chosen: usize,
    scroll: ScrollHandle,
}

fn dismiss_index(buttons: &[PromptButton]) -> Option<usize> {
    match buttons {
        [PromptButton::Ok(_)] => Some(0),
        _ => buttons
            .iter()
            .position(|b| matches!(b, PromptButton::Cancel(_))),
    }
}

pub(crate) fn prompt(
    _: PromptLevel,
    message: &str,
    detail: Option<&str>,
    buttons: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let cancel = dismiss_index(buttons);
    let view = cx.new(|cx| {
        cx.observe_global::<crate::Preferences>(|_, cx| cx.notify())
            .detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        let chosen = cancel.unwrap_or(0);
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(chosen);
        Dialog {
            focus: cx.focus_handle(),
            title: message.to_owned().into(),
            detail: detail.map(|s| s.to_owned().into()),
            buttons: buttons.to_vec(),
            cancel,
            chosen,
            scroll,
        }
    });
    handle.with_view(view, window, cx)
}

impl EventEmitter<PromptResponse> for Dialog {}

impl Focusable for Dialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Dialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::appearance(window, cx);
        let height = window.viewport_size().height;
        let list = self.buttons.len() > 2;
        let actions = div()
            .id("dialog-actions")
            .flex()
            .flex_shrink_0()
            .gap(px(8.))
            .when(list, |row| {
                row.flex_col()
                    .max_h((height - px(120.)).max(px(48.)))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
            })
            .when(!list, |row| row.flex_wrap().justify_end())
            .children(self.buttons.iter().enumerate().map(|(index, action)| {
                dialog_button(index, action.label().clone(), c, self.chosen == index)
                    .when(list, |button| {
                        button.block().w_full().whitespace_normal().py(px(4.))
                    })
                    .when(!list, |button| button.min_w(px(64.)).justify_center())
                    .when(!list && Some(index) != self.cancel, |button| {
                        button.bg(rgb(c.selected))
                    })
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(PromptResponse(index))))
            }));

        modal_backdrop(
            "dialog-backdrop",
            |view: &mut Self, _, cx| {
                if let Some(index) = view.cancel {
                    cx.emit(PromptResponse(index));
                }
            },
            cx,
        )
        .size_full()
        .when(height < px(300.), |el| el.p_2())
        .track_focus(&self.focus)
        .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
            let previous = view.chosen;
            if let Some(index) = key(
                &event.keystroke,
                &mut view.chosen,
                view.buttons.len(),
                view.cancel,
            ) {
                cx.emit(PromptResponse(index));
            } else if view.chosen != previous {
                view.scroll.scroll_to_item(view.chosen);
                cx.notify();
            }
            cx.stop_propagation();
        }))
        .child(dialog_panel(window, c, self.title.clone(), self.detail.clone()).child(actions))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismiss_uses_the_button_role_and_preserves_the_callers_indices() {
        let cancel = PromptButton::cancel("Cancel");
        assert_eq!(dismiss_index(&[PromptButton::ok("OK")]), Some(0));
        assert_eq!(
            dismiss_index(&[cancel.clone(), PromptButton::new("Restart Server")]),
            Some(0)
        );
        assert_eq!(
            dismiss_index(&[PromptButton::cancel("Deny"), PromptButton::ok("Allow Once")]),
            Some(0)
        );
        assert_eq!(
            dismiss_index(&[
                PromptButton::new("Stable"),
                PromptButton::new("Preview"),
                cancel
            ]),
            Some(2)
        );
        assert_eq!(dismiss_index(&[PromptButton::new("Open")]), None);
    }
}
