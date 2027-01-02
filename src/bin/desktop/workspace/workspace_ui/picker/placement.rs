//! Placement dialogs capture the source once and resolve destinations against the latest snapshot.
use super::label;
use rex_api::workspace::{
    LayoutAction, SessionInfo, WorkspaceAction, WorkspaceState, WorkspaceWindow,
};
use rex_commands::layout::{LayoutCommand, TabSource, TransferTarget};
use std::borrow::Cow;

#[derive(PartialEq)]
pub(in crate::workspace::workspace_ui) struct Detached {
    pub(super) id: String,
    pub(super) title: String,
}

#[derive(PartialEq)]
pub(in crate::workspace::workspace_ui) enum Placement {
    Move {
        session: String,
        block: String,
    },
    Transfer {
        session: String,
        window: String,
    },
    Reattach {
        session: String,
        anchor: String,
        panes: Option<Result<Vec<Detached>, String>>,
    },
}

#[derive(Debug, PartialEq)]
pub(super) enum Target<Id> {
    Tab { session: Id, window: Id },
    Session(Id),
    Pane(Id),
}

impl Target<&str> {
    pub(super) fn into_owned(self) -> Target<String> {
        match self {
            Self::Tab { session, window } => Target::Tab {
                session: session.into(),
                window: window.into(),
            },
            Self::Session(id) => Target::Session(id.into()),
            Self::Pane(id) => Target::Pane(id.into()),
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Effect {
    Send(WorkspaceAction),
    Run(LayoutCommand),
}

pub(in crate::workspace::workspace_ui) fn pane_move_targets<'a>(
    state: &'a WorkspaceState,
    window: &'a str,
) -> impl Iterator<Item = (&'a SessionInfo, &'a WorkspaceWindow)> {
    let active = state.view.as_ref().map(|view| view.session_id.as_str());
    state
        .sessions
        .iter()
        .filter(move |session| {
            Some(session.session_id.as_str()) == active || state.server.supports_window_transfer()
        })
        .flat_map(move |session| {
            state
                .session_view(&session.session_id)
                .into_iter()
                .flat_map(|view| &view.windows)
                .filter(move |tab| {
                    tab.window_id != window && tab.layers.iter().any(|l| !l.blocks.is_empty())
                })
                .map(move |tab| (session, tab))
        })
}

impl Placement {
    pub(super) fn hint(&self) -> &'static str {
        match self {
            Self::Reattach { .. } => "Reattach Pane…",
            Self::Move { .. } => "Move Pane to Tab…",
            Self::Transfer { .. } => "Move Tab to Session…",
        }
    }

    pub(super) fn empty(&self) -> &'static str {
        match self {
            Self::Reattach { panes: None, .. } => "Loading detached panes…",
            Self::Reattach {
                panes: Some(Err(_)),
                ..
            } => "Could not load detached panes",
            Self::Reattach {
                panes: Some(Ok(panes)),
                ..
            } if panes.is_empty() => "No detached panes in this session",
            _ => "No matches",
        }
    }

    pub(super) fn rows<'a>(
        &'a self,
        state: Option<&'a WorkspaceState>,
        tab: Option<&'a WorkspaceWindow>,
        query: &str,
    ) -> Vec<(Cow<'a, str>, Target<&'a str>)> {
        let Some(state) = state else {
            return Vec::new();
        };
        let query = query.to_lowercase();
        let matches = |title: &str| query.is_empty() || title.to_lowercase().contains(&query);
        match self {
            Self::Transfer { session, .. } => state
                .sessions
                .iter()
                .enumerate()
                .filter(|(_, other)| other.session_id != *session)
                .filter_map(|(index, other)| {
                    let title = if other.label.trim().is_empty() {
                        Cow::Owned(format!("Session {}", index + 1))
                    } else {
                        Cow::Borrowed(other.label.as_str())
                    };
                    matches(&title).then_some((title, Target::Session(other.session_id.as_str())))
                })
                .collect(),
            Self::Move { session, .. } => {
                let Some(tab) = tab else { return Vec::new() };
                pane_move_targets(state, &tab.window_id)
                    .filter_map(|(other, tab)| {
                        let title = if tab.label.trim().is_empty() {
                            "Tab"
                        } else {
                            &tab.label
                        };
                        let title = if *session == other.session_id {
                            Cow::Borrowed(title)
                        } else {
                            Cow::Owned(format!("{} / {title}", label(&other.label, "Session")))
                        };
                        matches(&title).then_some((
                            title,
                            Target::Tab {
                                session: other.session_id.as_str(),
                                window: tab.window_id.as_str(),
                            },
                        ))
                    })
                    .collect()
            }
            Self::Reattach {
                panes: Some(Ok(panes)),
                ..
            } => panes
                .iter()
                .filter(|pane| matches(&pane.title))
                .map(|pane| {
                    (
                        Cow::Borrowed(pane.title.as_str()),
                        Target::Pane(pane.id.as_str()),
                    )
                })
                .collect(),
            Self::Reattach { .. } => Vec::new(),
        }
    }

    pub(super) fn source_matches(
        &self,
        session_id: Option<&str>,
        tab: Option<&WorkspaceWindow>,
        active: Option<&str>,
    ) -> bool {
        match self {
            Self::Reattach {
                session, anchor, ..
            } => session_id == Some(session) && active == Some(anchor),
            Self::Move { session, block } => {
                session_id == Some(session)
                    && tab.is_some_and(|tab| {
                        tab.layers
                            .iter()
                            .flat_map(|layer| &layer.blocks)
                            .any(|pane| pane.block_id == *block)
                    })
            }
            // Transfers can originate from a different session. The tab group owns eligibility.
            Self::Transfer { .. } => true,
        }
    }

    pub(super) fn select(
        &self,
        state: &WorkspaceState,
        tab: Option<&WorkspaceWindow>,
        active: Option<&str>,
        target: &Target<String>,
    ) -> Option<Effect> {
        if !self.source_matches(
            state.view.as_ref().map(|view| view.session_id.as_str()),
            tab,
            active,
        ) {
            return None;
        }
        match (self, target) {
            (Self::Transfer { session, window }, Target::Session(to))
                if to != session && state.sessions.iter().any(|s| s.session_id == *to) =>
            {
                Some(Effect::Run(LayoutCommand::TabTransfer {
                    source: TabSource::Window {
                        session: Some(session.clone()),
                        window: window.clone(),
                    },
                    target: TransferTarget::Session(to.clone()),
                }))
            }
            (
                Self::Move { session, block },
                Target::Tab {
                    session: to,
                    window,
                },
            ) => {
                let tab = tab?;
                if !pane_move_targets(state, &tab.window_id)
                    .any(|(s, t)| s.session_id == *to && t.window_id == *window)
                {
                    return None;
                }
                Some(Effect::Send(WorkspaceAction::Layout(if to == session {
                    LayoutAction::MovePane {
                        window_id: tab.window_id.clone(),
                        block_id: block.clone(),
                        destination: Some(window.clone()),
                    }
                } else {
                    LayoutAction::TransferPane {
                        session: session.clone(),
                        window_id: tab.window_id.clone(),
                        block_id: block.clone(),
                        to_session: to.clone(),
                        to_window: window.clone(),
                        placement: None,
                    }
                })))
            }
            (
                Self::Reattach {
                    anchor,
                    panes: Some(Ok(panes)),
                    ..
                },
                Target::Pane(id),
            ) if panes.iter().any(|pane| pane.id == *id) => {
                // A different window can dock the pane after the listing arrives.
                if state
                    .view
                    .as_ref()?
                    .windows
                    .iter()
                    .flat_map(|window| &window.layers)
                    .flat_map(|layer| &layer.blocks)
                    .any(|pane| pane.block_id == *id)
                {
                    return None;
                }
                Some(Effect::Send(WorkspaceAction::DockBlock {
                    block_id: id.clone(),
                    anchor: anchor.clone(),
                }))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Detached, Effect, Placement, Target};
    use rex_api::workspace::{LayoutAction, WorkspaceAction, WorkspaceState};
    use rex_commands::layout::{LayoutCommand, TabSource, TransferTarget};
    use serde_json::{from_value, json};

    fn state() -> WorkspaceState {
        let mut state = WorkspaceState::default();
        state.sessions = from_value(json!([
            {"session_id":"here","label":"First"},
            {"session_id":"other","label":""}
        ]))
        .unwrap();
        state.view = Some(from_value(json!({
            "session_id":"here","revision":1,
            "windows":[
                {"window_id":"w","layers":[{"layer_id":"a","kind":"tiled","bounds":[0,0,1,1],
                    "blocks":[{"block_id":"active"},{"block_id":"picked"}]}]},
                {"window_id":"empty","layers":[]},
                {"window_id":"tools","label":"Tools","layers":[{"layer_id":"b","kind":"tiled","bounds":[0,0,1,1],
                    "blocks":[{"block_id":"target"}]}]}
            ]
        })).unwrap());
        state
    }

    #[test]
    fn move_retains_the_context_pane_and_rechecks_both_ends() {
        let mut state = state();
        let dialog = Placement::Move {
            session: "here".into(),
            block: "picked".into(),
        };
        let source = &state.view.as_ref().unwrap().windows[0];
        let rows = dialog.rows(Some(&state), Some(source), "");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "Tools");
        let target = rows.into_iter().next().unwrap().1.into_owned();
        assert_eq!(
            dialog.select(&state, Some(source), Some("active"), &target),
            Some(Effect::Send(WorkspaceAction::Layout(
                LayoutAction::MovePane {
                    window_id: "w".into(),
                    block_id: "picked".into(),
                    destination: Some("tools".into())
                }
            )))
        );
        assert!(!dialog.source_matches(Some("other"), Some(source), Some("picked")));
        assert!(!dialog.source_matches(
            Some("here"),
            Some(&state.view.as_ref().unwrap().windows[2]),
            None
        ));
        state.view.as_mut().unwrap().windows.pop();
        let source = &state.view.as_ref().unwrap().windows[0];
        assert_eq!(
            dialog.select(&state, Some(source), Some("active"), &target),
            None
        );
    }

    #[test]
    fn transfer_uses_the_captured_tab_and_rejects_a_removed_session() {
        let mut state = state();
        let dialog = Placement::Transfer {
            session: "here".into(),
            window: "tools".into(),
        };
        let rows = dialog.rows(Some(&state), None, "sEsSiOn 2");
        assert_eq!(rows.len(), 1);
        let target = rows.into_iter().next().unwrap().1.into_owned();
        assert_eq!(
            dialog.select(&state, None, None, &target),
            Some(Effect::Run(LayoutCommand::TabTransfer {
                source: TabSource::Window {
                    session: Some("here".into()),
                    window: "tools".into()
                },
                target: TransferTarget::Session("other".into())
            }))
        );
        state.sessions.pop();
        assert_eq!(dialog.select(&state, None, None, &target), None);
    }

    #[test]
    fn reattach_requires_the_same_focused_anchor_and_a_listed_pane() {
        let mut state = state();
        let dialog = Placement::Reattach {
            session: "here".into(),
            anchor: "active".into(),
            panes: Some(Ok(vec![Detached {
                id: "detached".into(),
                title: "Detached".into(),
            }])),
        };
        let target = Target::Pane("detached".into());
        assert_eq!(
            dialog.select(&state, None, Some("active"), &target),
            Some(Effect::Send(WorkspaceAction::DockBlock {
                block_id: "detached".into(),
                anchor: "active".into()
            }))
        );
        assert_eq!(dialog.select(&state, None, Some("picked"), &target), None);
        assert_eq!(
            dialog.select(
                &state,
                None,
                Some("active"),
                &Target::Pane("missing".into())
            ),
            None
        );
        state.view.as_mut().unwrap().windows[2].layers[0].blocks[0].block_id = "detached".into();
        assert_eq!(dialog.select(&state, None, Some("active"), &target), None);
    }
}
