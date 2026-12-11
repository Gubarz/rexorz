use super::{Health, Kind, Tab};
use crate::workspace::workspace_ui::NotificationTarget;
use gpui::{App, BorrowAppContext};

const UNAVAILABLE: &str = "Desktop notifications are unavailable on this platform";

pub(crate) fn send(_: String, _: String, _: Kind, _: NotificationTarget, _: &mut App) {}
pub(crate) fn seen(_: Tab, _: &App) {}

pub(crate) fn check(cx: &mut App) {
    cx.update_global::<Health, _>(|health, _| {
        health.service = Some(Err(UNAVAILABLE.into()));
    });
}

pub(crate) fn test(cx: &mut App) {
    cx.update_global::<Health, _>(|health, _| {
        health.test = Some(Err(UNAVAILABLE.into()));
    });
}
