use super::*;
use gpui::App;

const HISTORY_LIMIT: usize = 128;

#[derive(Clone, PartialEq)]
pub(super) struct Place {
    host: HostId,
    session: String,
    window: String,
    block: String,
    zoomed: Option<String>,
    tiled_zoomed: Option<String>,
    activity: super::activity::Filter,
}

#[derive(Default)]
pub(super) struct History {
    places: Vec<Place>,
    cursor: usize,
    pending: Option<Step>,
    next_token: u64,
    hold: Option<gpui::Task<()>>,
}

struct Step {
    index: usize,
    token: u64,
    host: HostId,
}

impl History {
    pub(super) fn cancel_step(&mut self) {
        self.pending = None;
    }

    fn observe(&mut self, place: Place) {
        if self.pending.is_some() {
            return;
        }
        if self.places.get(self.cursor) == Some(&place) {
            return;
        }
        self.places.truncate(self.cursor + 1);
        if self.places.len() == HISTORY_LIMIT {
            self.places.remove(0);
        }
        self.places.push(place);
        self.cursor = self.places.len() - 1;
    }

    fn begin(&mut self, index: usize, host: HostId) -> u64 {
        self.next_token = self.next_token.wrapping_add(1);
        self.pending = Some(Step {
            index,
            token: self.next_token,
            host,
        });
        self.next_token
    }

    pub(super) fn cancel_host(&mut self, host: HostId) {
        if self.pending.as_ref().is_some_and(|step| step.host == host) {
            self.cancel_step();
        }
    }

    fn settle(&mut self, token: u64, host: HostId, restored: bool, place: Option<Place>) {
        let Some(step) = self
            .pending
            .as_ref()
            .filter(|step| step.token == token && step.host == host)
        else {
            return;
        };
        let index = step.index;
        self.pending = None;
        if let Some(place) = place {
            if restored {
                self.cursor = index;
                self.places[index] = place;
            } else {
                self.observe(place);
            }
        }
    }

    fn destination(
        &self,
        forward: bool,
        valid: impl Fn(&Place) -> bool,
    ) -> Option<(usize, &Place)> {
        self.entries(forward).find(|(_, place)| valid(place))
    }

    fn entries(&self, forward: bool) -> impl Iterator<Item = (usize, &Place)> {
        let range = if self.pending.is_some() {
            0..0
        } else if forward {
            (self.cursor + 1).min(self.places.len())..self.places.len()
        } else {
            0..self.cursor
        };
        let count = range.len();
        (0..count).map(move |offset| {
            let i = if forward {
                range.start + offset
            } else {
                range.end - offset - 1
            };
            (i, &self.places[i])
        })
    }
}

pub(super) fn direction(action: &str) -> Option<bool> {
    match action {
        "client.navigate.back" => Some(false),
        "client.navigate.forward" => Some(true),
        _ => None,
    }
}

impl WorkspaceUi {
    pub(super) fn navigation_buttons(
        &self,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.role.is_workspace()
            || self.connection.identity.read_only
            || !cx
                .global::<Preferences>()
                .flag(rex_config::options::appearance::NAVIGATION_BUTTONS)
        {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .gap(px(2.))
                .children(
                    [
                        ("Navigate Back", "‹", false),
                        ("Navigate Forward", "›", true),
                    ]
                    .map(|(title, glyph, forward)| {
                        let enabled = self.navigation_destination(forward).is_some();
                        div()
                            .id(title)
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .text_color(rgb(c.muted))
                            .text_size(px(20.))
                            .child(glyph)
                            .when(!enabled, |button| button.opacity(0.4))
                            .when(enabled, |button| {
                                button
                                    .cursor_pointer()
                                    .hover(move |style| {
                                        style.bg(rgb(c.hover)).text_color(rgb(c.text))
                                    })
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if view.picker.is_none() {
                                            view.navigate_history(
                                                forward,
                                                &mut Caller::Local,
                                                window,
                                                cx,
                                            );
                                        }
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |view, _, window, cx| {
                                            view.hold_navigation_button(forward, window, cx);
                                        }),
                                    )
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|view, _, _, _| {
                                            view.navigation_history.hold = None;
                                        }),
                                    )
                                    .on_mouse_up_out(
                                        MouseButton::Left,
                                        cx.listener(|view, _, _, _| {
                                            view.navigation_history.hold = None;
                                        }),
                                    )
                            })
                            .tooltip(move |window, cx| crate::presentation::hint(title, window, cx))
                    }),
                )
                .into_any_element(),
        )
    }

    pub(super) fn record_navigation(&mut self) {
        if let Some(place) = self.navigation_place() {
            self.navigation_history.observe(place);
        }
    }

    fn navigation_place(&self) -> Option<Place> {
        let view = self.connection.session.state.as_ref()?.view.as_ref()?;
        let tab = view
            .windows
            .iter()
            .find(|tab| Some(&tab.window_id) == view.active_window_id.as_ref())?;
        Some(Place {
            host: self.connection.identity.id,
            session: view.session_id.clone(),
            window: tab.window_id.clone(),
            block: tab.focused_block_id.clone()?,
            zoomed: tab.zoomed_block_id.clone(),
            tiled_zoomed: tab.tiled_zoomed_block_id.clone(),
            activity: self.connection.activity.filter(),
        })
    }

    pub(super) fn settle_navigation(&mut self, token: u64, restored: bool) {
        let place = self.navigation_place();
        let host = self.connection.identity.id;
        self.navigation_history.settle(token, host, restored, place);
    }

    pub(super) fn navigation_destination(&self, forward: bool) -> Option<(usize, &Place)> {
        if !self.role.is_workspace() || self.connection.identity.read_only {
            return None;
        }
        self.navigation_history
            .destination(forward, |place| self.history_place(place).is_some())
    }

    pub(super) fn navigate_history(
        &mut self,
        forward: bool,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((index, _)) = self.navigation_destination(forward) else {
            return;
        };
        self.revisit(index, caller, window, cx);
    }

    pub(super) fn revisit(
        &mut self,
        index: usize,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = self
            .navigation_history
            .places
            .get(index)
            .filter(|place| self.history_place(place).is_some())
            .cloned()
        else {
            return;
        };
        let token = self.navigation_history.begin(index, place.host);
        if place.host != self.connection.identity.id {
            if let Some(reply) = caller.take_reply() {
                let _ = reply.finish(Ok(Value::Null));
            }
            if let Some(selection) = self.attached.selection(place.host) {
                self.switch_attached_host(&selection, window, cx);
            }
            if self.connection.identity.id != place.host {
                self.navigation_history.cancel_step();
                return;
            }
        }
        self.connection.activity.restore_filter(place.activity);
        self.update_activity(window, cx);
        let request = caller.take_receipt();
        if self
            .connection
            .session
            .commands
            .as_ref()
            .is_none_or(|commands| {
                commands
                    .restore_navigation(
                        WorkspaceAction::Layout(
                            rex_api::workspace::LayoutAction::RestoreNavigation {
                                session: place.session,
                                window: place.window,
                                block: place.block,
                                zoomed: place.zoomed,
                                tiled_zoomed: place.tiled_zoomed,
                            },
                        ),
                        request,
                        token,
                    )
                    .is_err()
            })
        {
            self.connection.session.notice = Some("Rex disconnected".into());
            self.navigation_history.cancel_step();
        } else {
            self.connection.session.notice = None;
        }
        cx.notify();
    }

    fn history_place(
        &self,
        place: &Place,
    ) -> Option<(&HostConnection, &WorkspaceState, &WorkspaceWindow)> {
        let host = self.host_connections().find(|host| {
            host.identity.id == place.host
                && host.session.commands.is_some()
                && !host.identity.read_only
        })?;
        let state = host.session.state.as_ref()?;
        let tab = state
            .session_view(&place.session)?
            .windows
            .iter()
            .find(|window| window.window_id == place.window)?;
        let valid = [
            Some(place.block.as_str()),
            place.zoomed.as_deref(),
            place.tiled_zoomed.as_deref(),
        ]
        .into_iter()
        .flatten()
        .all(|id| {
            tab.layers
                .iter()
                .flat_map(|layer| &layer.blocks)
                .any(|pane| pane.block_id == id)
        });
        (valid && !host.pane_registry.detached.contains_key(&place.window))
            .then_some((host, state, tab))
    }

    pub(super) fn history_rows(&self, forward: bool, cx: &App) -> Vec<picker::Choice> {
        let generated = cx
            .global::<Preferences>()
            .flag(rex_config::options::terminal::PREFER_GENERATED);
        self.navigation_history
            .entries(forward)
            .filter_map(|(index, place)| {
                let (host, state, tab) = self.history_place(place)?;
                let view = state.session_view(&place.session)?;
                let pane = tab
                    .layers
                    .iter()
                    .flat_map(|layer| &layer.blocks)
                    .find(|pane| pane.block_id == place.block)?;
                let description = if place.zoomed.is_some() || place.tiled_zoomed.is_some() {
                    " · Zoomed"
                } else {
                    ""
                };
                Some(picker::Choice {
                    title: format!(
                        "{} · {} · {}{description}",
                        label(&state.display_title(pane, generated), "Pane"),
                        label(&view.label, "Session"),
                        host.identity.name
                    ),
                    action: String::new(),
                    args: json!({"index":index}),
                })
            })
            .collect()
    }

    fn hold_navigation_button(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = window.mouse_position();
        self.navigation_history.hold = Some(cx.spawn_in(window, async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(450))
                .await;
            let _ = view.update_in(cx, |ui, window, cx| {
                let point = window.mouse_position();
                if (point.x - origin.x).abs().max((point.y - origin.y).abs()) < px(8.)
                    && ui.picker.is_none()
                    && ui.navigation_destination(forward).is_some()
                {
                    ui.open_sheet(Sheet::NavigationHistory(forward), String::new(), window, cx);
                }
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(host: u64, block: &str) -> Place {
        Place {
            host: HostId(host),
            session: "session".into(),
            window: "window".into(),
            block: block.into(),
            zoomed: None,
            tiled_zoomed: None,
            activity: super::super::activity::Activity::default().filter(),
        }
    }

    #[test]
    fn acknowledged_navigation_uses_authoritative_place() {
        let mut history = History::default();
        let original = place(1, "original");
        let current = place(2, "current");
        let actual = place(1, "actual");
        history.observe(original);
        history.observe(current.clone());
        let token = history.begin(0, HostId(1));
        history.observe(actual.clone());
        history.settle(token + 1, HostId(1), true, Some(actual.clone()));
        assert!(history.destination(false, |_| true).is_none());
        history.settle(token, HostId(1), true, Some(actual.clone()));
        assert!(history.places[0] == actual);
        assert!(history.destination(true, |_| true) == Some((1, &current)));
    }

    #[test]
    fn canceled_and_failed_steps_release_history() {
        let mut history = History::default();
        let original = place(1, "original");
        history.observe(original.clone());
        history.observe(place(2, "current"));
        let token = history.begin(0, HostId(1));
        history.cancel_host(HostId(2));
        assert!(history.destination(false, |_| true).is_none());
        history.cancel_host(HostId(1));
        history.settle(token, HostId(1), true, Some(original.clone()));
        assert!(history.destination(false, |_| true) == Some((0, &original)));
        let token = history.begin(0, HostId(1));
        history.settle(token, HostId(1), false, None);
        assert!(history.destination(false, |_| true) == Some((0, &original)));
        history.observe(place(2, "next"));
        assert_eq!(history.places.len(), 3);
    }
}
