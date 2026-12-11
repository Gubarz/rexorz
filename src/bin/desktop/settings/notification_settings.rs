use super::*;
use crate::platform::notifications::{self, Health};

pub(super) fn service_state(health: &Health) -> &str {
    if health.checking {
        "Checking…"
    } else {
        match &health.service {
            Some(Ok(_)) => "Available",
            Some(Err(_)) => "Unavailable",
            None => "Not checked",
        }
    }
}

pub(super) fn test_state(health: &Health) -> Option<&str> {
    if health.testing {
        Some("Sending…")
    } else {
        health.test.as_ref().map(|result| match result {
            Ok(()) => "Accepted by the desktop service",
            Err(error) => error,
        })
    }
}

impl Settings {
    pub(super) fn notification_service_panel(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        let health = cx.global::<Health>();
        let checking = health.checking;
        let testing = health.testing;
        let status = service_state(health);
        let details = match health.service.as_ref().filter(|_| !checking) {
            Some(Ok(name)) | Some(Err(name)) if !name.is_empty() => format!("{status} · {name}"),
            _ => status.to_owned(),
        };
        let test_detail = test_state(health)
            .unwrap_or("Send a test even when desktop alerts are turned off.")
            .to_owned();
        let check = (!checking).then(|| {
            Self::button(
                "notification-check",
                "Check Again",
                false,
                c,
                cx,
                |_, cx| notifications::check(cx),
            )
        });
        let send = (!testing).then(|| {
            Self::button("notification-test", "Send Test", false, c, cx, |_, cx| {
                notifications::test(cx)
            })
        });
        let service = notification_row(
            "notification-service-row",
            "Notification Service",
            details,
            check,
            c,
        );
        let test = notification_row(
            "notification-test-row",
            "Send Test Notification",
            test_detail,
            send,
            c,
        );
        Self::section("Desktop Service").child(
            Self::list_group(c)
                .child(self.position_preference_row("Notification Service", service, cx))
                .child(self.position_preference_row("Send Test Notification", test, cx)),
        )
    }
}

fn notification_row(
    id: &'static str,
    title: &'static str,
    detail: String,
    control: Option<gpui::Stateful<Div>>,
    c: Colors,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(14.))
        .py(px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(title)
                .child(div().text_sm().text_color(rgb(c.muted)).child(detail)),
        )
        .children(control.map(|control| control.flex_shrink_0()))
}
