use super::{Colors, list_action_button, modal_panel};
use gpui::{
    Context, Div, FontWeight, Keystroke, SharedString, Stateful, Window, div, prelude::*, px, rgb,
};

mod prompt;
pub(crate) use prompt::prompt;

pub(crate) const OPT_OUT: &str = "Don’t ask again";
pub(crate) const CHECKBOX: usize = 2;

pub(crate) fn key(
    stroke: &Keystroke,
    chosen: &mut usize,
    count: usize,
    cancel: Option<usize>,
) -> Option<usize> {
    match stroke.key.as_str() {
        "escape" => cancel,
        "enter" | "return" | "space" if *chosen < count => Some(*chosen),
        "up" | "down" | "tab" | "left" | "right" if count > 1 => {
            let reverse = matches!(stroke.key.as_str(), "up" | "left") || stroke.modifiers.shift;
            *chosen = (*chosen + if reverse { count - 1 } else { 1 }) % count;
            None
        }
        _ => None,
    }
}

fn dialog_panel(
    window: &Window,
    c: Colors,
    title: SharedString,
    detail: Option<SharedString>,
) -> Stateful<Div> {
    let height = window.viewport_size().height;
    let compact = height < px(300.);
    modal_panel("confirmation", c)
        .max_h_full()
        .overflow_y_scroll()
        .when(compact, |panel| panel.px(px(12.)).py(px(8.)).gap(px(6.)))
        .text_color(rgb(c.text))
        .text_size(px(14.))
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .text_size(px(15.))
                .font_weight(FontWeight::BOLD)
                .child(title),
        )
        .when_some(detail, |panel, detail| {
            panel.child(
                div()
                    .id("confirmation-detail")
                    .w_full()
                    .flex_shrink_0()
                    .max_h((height - px(if compact { 124. } else { 208. })).max(px(42.)))
                    .overflow_scroll()
                    .text_color(rgb(c.muted))
                    .child(detail),
            )
        })
}

fn dialog_button(
    index: usize,
    label: impl Into<SharedString>,
    c: Colors,
    selected: bool,
) -> Stateful<Div> {
    list_action_button(format!("confirmation-{index}"), label, c)
        .flex_shrink_0()
        .max_w_full()
        .when(selected, |button| button.border_color(rgb(c.accent)))
}

pub(crate) struct Confirmation {
    pub(crate) question: &'static str,
    pub(crate) detail: SharedString,
    pub(crate) preview: Option<SharedString>,
    pub(crate) buttons: [&'static str; 2],
    pub(crate) chosen: usize,
    pub(crate) opt_out: bool,
}

impl Confirmation {
    pub(crate) fn panel<V: 'static>(
        self,
        window: &Window,
        cx: &Context<V>,
        toggle: fn(&mut V, &mut Context<V>),
        answer: fn(&mut V, bool, &mut Window, &mut Context<V>),
    ) -> impl IntoElement + use<V> {
        let c = Colors::appearance(window, cx);
        let height = window.viewport_size().height;
        let compact = height < px(300.);
        let preview_height =
            (height - px(if compact { 160. } else { 250. })).clamp(px(40.), px(152.));
        let footer =
            div().flex().flex_wrap().justify_end().gap(px(8.)).children(
                self.buttons.into_iter().enumerate().map(|(index, label)| {
                    dialog_button(index, label, c, self.chosen == index)
                        .when(index == 1, |button| button.bg(rgb(c.selected)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            answer(view, index == 1, window, cx)
                        }))
                }),
            );
        dialog_panel(window, c, self.question.into(), Some(self.detail))
            .when_some(self.preview, |panel, preview| {
                panel.child(
                    div()
                        .id("paste-preview")
                        .flex_shrink_0()
                        .max_h(preview_height)
                        .overflow_scroll()
                        .rounded(px(8.))
                        .bg(rgb(c.background))
                        .px(px(10.))
                        .py(px(if compact { 3. } else { 10. }))
                        .font_family(
                            crate::terminal::grid::terminal_font(
                                window,
                                cx.global::<crate::Preferences>(),
                            )
                            .family,
                        )
                        .text_size(px(13.))
                        .line_height(px(if compact { 17. } else { 19. }))
                        .child(preview),
                )
            })
            .child(
                div()
                    .id("confirmation-opt-out")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .child(
                        div()
                            .size(px(17.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(if self.chosen == CHECKBOX {
                                c.accent
                            } else {
                                c.muted
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(self.opt_out, |box_| {
                                box_.bg(rgb(c.accent)).text_color(rgb(0xffffff)).child(
                                    crate::workspace::workspace_ui::line_icon(&[&[
                                        (3, 8),
                                        (6, 11),
                                        (13, 4),
                                    ]]),
                                )
                            }),
                    )
                    .child(OPT_OUT)
                    .on_click(cx.listener(move |view, _, _, cx| toggle(view, cx))),
            )
            .child(footer)
    }
}
