use super::*;
use crate::workspace::workspace_ui::updates;

impl Settings {
    pub(super) fn client_update_panel(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        let status = updates::check_status(cx);
        let check = if status.busy {
            div()
                .id("check-client-updates")
                .px(px(12.))
                .py(px(6.))
                .text_color(rgb(c.muted))
                .child(status.button_label())
        } else {
            Self::button(
                "check-client-updates",
                status.button_label(),
                false,
                c,
                cx,
                |_, cx| updates::check_now(cx),
            )
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers == gpui::Modifiers::default()
                    && matches!(event.keystroke.key.as_str(), "enter" | "return" | "space")
                {
                    updates::check_now(cx);
                    cx.stop_propagation();
                }
            }))
        };
        Self::section("Rexorz Updates")
            .child(
                Self::list_group(c)
                    .child(Self::value_row(
                        "Current Version",
                        div()
                            .text_color(rgb(c.muted))
                            .child(rex_client::BUILD_VERSION),
                    ))
                    .child(Self::value_row(status.text, check)),
            )
            .when_some(status.error, |section, error| {
                section.child(div().text_sm().text_color(rgb(c.muted)).child(error))
            })
    }
}
