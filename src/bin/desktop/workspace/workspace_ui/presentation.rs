use super::{HostId, WorkspaceUi};
use crate::workspace::selection;
use gpui::{Context, Pixels, Size, Window};
use std::time::{Duration, Instant};

const GRACE: Duration = Duration::from_millis(160);

#[derive(Clone, Copy)]
struct Hold {
    until: Instant,
    viewport: Size<Pixels>,
}

#[derive(Default)]
pub(super) struct TabPresentation {
    shown: Option<(HostId, String)>,
    hold: Option<Hold>,
}

impl TabPresentation {
    fn is_shown(&self, selected: Option<(HostId, &str)>) -> bool {
        self.shown.as_ref().map(|(host, tab)| (*host, tab.as_str())) == selected
    }

    fn can_hold(&self, selected: Option<(HostId, &str)>) -> bool {
        self.shown.is_some() && selected.is_some() && !self.is_shown(selected)
    }

    fn update(
        &mut self,
        selected: Option<(HostId, &str)>,
        ready: bool,
        viewport: Size<Pixels>,
        now: Instant,
    ) -> Option<Instant> {
        if !ready && self.can_hold(selected) {
            let hold = self.hold.get_or_insert(Hold {
                until: now + GRACE,
                viewport,
            });
            if hold.viewport == viewport && now < hold.until {
                return Some(hold.until);
            }
        }
        if !self.is_shown(selected) {
            self.shown = selected.map(|(host, tab)| (host, tab.into()));
        }
        self.hold = None;
        None
    }

    pub(super) fn holding(&self) -> bool {
        self.hold.is_some()
    }
}

impl WorkspaceUi {
    pub(super) fn update_tab_presentation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.tab();
        let selected = tab.map(|tab| (self.connection.identity.id, tab.window_id.as_str()));
        if self.tab_presentation.is_shown(selected) && !self.tab_presentation.holding() {
            return;
        }
        let ready = !self.tab_presentation.can_hold(selected)
            || !window.is_window_active()
            || !window.can_hold_presentation()
            || cx.has_active_drag()
            || self.divider_drag.is_some()
            || self.floating_drag.is_some()
            || self.picker.is_some()
            || self.prompt.is_some()
            || tab.is_none_or(|tab| {
                selection::blocks(tab).into_iter().all(|(block, _)| {
                    !block.is_terminal()
                        || self
                            .connection
                            .pane_registry
                            .pane_errors
                            .contains_key(&block.block_id)
                        || self
                            .connection
                            .pane_registry
                            .terminals
                            .get(&block.block_id)
                            .is_some_and(|pane| pane.read(cx).displayed_frame().is_some())
                        || self
                            .connection
                            .pane_registry
                            .saved_screens
                            .iter()
                            .any(|(id, _)| id == &block.block_id)
                })
            });
        let now = Instant::now();
        let already_holding = self.tab_presentation.holding();
        let selected = selected.map(|(host, tab)| (host, tab.to_owned()));
        let deadline = self.tab_presentation.update(
            selected.as_ref().map(|(host, tab)| (*host, tab.as_str())),
            ready,
            window.viewport_size(),
            now,
        );
        window.hold_presentation_until(deadline);
        if let Some(deadline) = deadline
            && !already_holding
        {
            let timer = cx.background_executor().timer(deadline - now);
            cx.spawn_in(window, async move |ui, cx| {
                timer.await;
                let _ = ui.update_in(cx, |ui, window, cx| {
                    if ui
                        .tab_presentation
                        .hold
                        .is_some_and(|hold| hold.until == deadline)
                    {
                        cx.notify();
                        window.defer(cx, |window, cx| window.present_if_dirty(cx));
                    }
                });
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{px, size};

    fn showing_a_tab() -> (TabPresentation, Size<Pixels>, Instant) {
        let mut presentation = TabPresentation::default();
        let now = Instant::now();
        let viewport = size(px(800.), px(600.));
        presentation.update(Some((HostId(0), "a")), true, viewport, now);
        (presentation, viewport, now)
    }

    #[test]
    fn first_tab_and_warm_switch_do_not_wait() {
        let mut presentation = TabPresentation::default();
        let now = Instant::now();
        let viewport = size(px(800.), px(600.));
        assert_eq!(
            presentation.update(Some((HostId(0), "a")), false, viewport, now),
            None
        );
        assert_eq!(
            presentation.update(Some((HostId(0), "b")), true, viewport, now),
            None
        );
        assert!(presentation.is_shown(Some((HostId(0), "b"))));
    }

    #[test]
    fn cold_layout_waits_for_all_frames_or_the_original_deadline() {
        let (mut presentation, viewport, now) = showing_a_tab();
        assert_eq!(
            presentation.update(Some((HostId(0), "b")), false, viewport, now),
            Some(now + GRACE)
        );
        assert!(presentation.is_shown(Some((HostId(0), "a"))));
        let next = Some((HostId(1), "c"));
        assert_eq!(
            presentation.update(next, false, viewport, now + GRACE / 2),
            Some(now + GRACE)
        );
        assert_eq!(
            presentation.update(next, false, viewport, now + GRACE),
            None
        );
        assert!(presentation.is_shown(next));
    }

    #[test]
    fn ready_frames_cancel_a_hold_early() {
        let (mut presentation, viewport, now) = showing_a_tab();
        let next = Some((HostId(0), "b"));
        assert!(presentation.update(next, false, viewport, now).is_some());
        assert_eq!(
            presentation.update(next, true, viewport, now + GRACE / 2),
            None
        );
        assert!(presentation.is_shown(next));
    }

    #[test]
    fn resize_and_empty_destination_cancel_a_hold() {
        let (mut presentation, viewport, now) = showing_a_tab();
        let next = Some((HostId(0), "b"));
        assert!(presentation.update(next, false, viewport, now).is_some());
        assert_eq!(
            presentation.update(next, false, size(px(900.), px(600.)), now),
            None
        );
        assert!(
            presentation
                .update(Some((HostId(0), "c")), false, viewport, now)
                .is_some()
        );
        assert_eq!(presentation.update(None, false, viewport, now), None);
        assert!(presentation.is_shown(None));
    }
}
