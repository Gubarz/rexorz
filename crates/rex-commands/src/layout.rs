//! Layout requests from shortcuts, menus and external commands.

use crate::Builtin;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MoveDirection {
    Backward,
    Forward,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TabSource {
    Current,
    Window {
        session: Option<String>,
        window: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum TransferTarget {
    Picker,
    Adjacent(MoveDirection),
    Session(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayoutCommand {
    Onboarding,
    AgentsSetup,
    ShortcutsEdit,
    SessionClose,
    SessionUndoClose,
    TabMove(MoveDirection),
    TabTransfer {
        source: TabSource,
        target: TransferTarget,
    },
    TabMoveToNewWindow,
    TabClose,
    TabCloseOthers,
    PaneGoTo,
    PaneMoveToTab,
    PaneMoveToNewTab,
    PaneCloseOthers,
    PaneBalance,
    InvalidArguments,
}

impl LayoutCommand {
    pub fn decode(action: Builtin, args: &Value) -> Option<Self> {
        Some(match action {
            Builtin::Onboarding => Self::Onboarding,
            Builtin::AgentsSetup => Self::AgentsSetup,
            Builtin::ShortcutsEdit => Self::ShortcutsEdit,
            Builtin::SessionClose => Self::SessionClose,
            Builtin::SessionUndoClose => Self::SessionUndoClose,
            Builtin::TabMoveBackward => Self::TabMove(MoveDirection::Backward),
            Builtin::TabMoveForward => Self::TabMove(MoveDirection::Forward),
            Builtin::TabMove => match args["direction"].as_str() {
                Some("backward") => Self::TabMove(MoveDirection::Backward),
                Some("forward") => Self::TabMove(MoveDirection::Forward),
                _ => Self::InvalidArguments,
            },
            Builtin::TabMoveToSession
            | Builtin::TabMoveToNextSession
            | Builtin::TabMoveToPreviousSession => {
                // A named session must also identify the source window.
                let source = match (args["session_id"].as_str(), args["window_id"].as_str()) {
                    (None, None) => TabSource::Current,
                    (session, Some(window)) => TabSource::Window {
                        session: session.map(str::to_owned),
                        window: window.to_owned(),
                    },
                    (Some(_), None) => return Some(Self::InvalidArguments),
                };
                let target = match action {
                    Builtin::TabMoveToNextSession => {
                        TransferTarget::Adjacent(MoveDirection::Forward)
                    }
                    Builtin::TabMoveToPreviousSession => {
                        TransferTarget::Adjacent(MoveDirection::Backward)
                    }
                    _ => match args["to_session_id"].as_str() {
                        None => TransferTarget::Picker,
                        Some(id) => TransferTarget::Session(id.to_owned()),
                    },
                };
                Self::TabTransfer { source, target }
            }
            Builtin::TabMoveToNewWindow => Self::TabMoveToNewWindow,
            Builtin::TabClose => Self::TabClose,
            Builtin::TabCloseOthers => Self::TabCloseOthers,
            Builtin::PaneGoTo => Self::PaneGoTo,
            Builtin::PaneMoveToTab => Self::PaneMoveToTab,
            Builtin::PaneMoveToNewTab => Self::PaneMoveToNewTab,
            Builtin::PaneCloseOthers => Self::PaneCloseOthers,
            Builtin::PaneBalance => Self::PaneBalance,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Builtin, LayoutCommand as Cmd, MoveDirection, TabSource, TransferTarget};
    use serde_json::{Value, json};

    #[test]
    fn moves_normalize_aliases_and_keep_invalid_requests_in_the_family() {
        for (alias, name, direction) in [
            (Builtin::TabMoveForward, "forward", MoveDirection::Forward),
            (
                Builtin::TabMoveBackward,
                "backward",
                MoveDirection::Backward,
            ),
        ] {
            let expected = Some(Cmd::TabMove(direction));
            assert_eq!(Cmd::decode(alias, &Value::Null), expected);
            assert_eq!(
                Cmd::decode(Builtin::TabMove, &json!({"direction": name})),
                expected
            );
        }
        for args in [Value::Null, json!({"direction": "left"})] {
            assert_eq!(
                Cmd::decode(Builtin::TabMove, &args),
                Some(Cmd::InvalidArguments)
            );
        }
        assert_eq!(
            Cmd::decode(Builtin::TabClose, &Value::Null),
            Some(Cmd::TabClose)
        );
        assert_eq!(Cmd::decode(Builtin::TabNew, &Value::Null), None);
    }

    #[test]
    fn transfer_preserves_source_and_destination_intent() {
        for args in [
            Value::Null,
            json!({}),
            json!({"session_id": false, "window_id": 3, "to_session_id": false}),
        ] {
            assert_eq!(
                Cmd::decode(Builtin::TabMoveToSession, &args),
                Some(Cmd::TabTransfer {
                    source: TabSource::Current,
                    target: TransferTarget::Picker,
                })
            );
        }
        assert_eq!(
            Cmd::decode(
                Builtin::TabMoveToPreviousSession,
                &json!({"window_id": "w"})
            ),
            Some(Cmd::TabTransfer {
                source: TabSource::Window {
                    session: None,
                    window: "w".into()
                },
                target: TransferTarget::Adjacent(MoveDirection::Backward),
            })
        );
        let args = json!({"session_id": "s", "window_id": "w", "to_session_id": "t"});
        assert_eq!(
            Cmd::decode(Builtin::TabMoveToSession, &args),
            Some(Cmd::TabTransfer {
                source: TabSource::Window {
                    session: Some("s".into()),
                    window: "w".into()
                },
                target: TransferTarget::Session("t".into()),
            })
        );
        for args in [
            json!({"session_id": "s"}),
            json!({"session_id": "s", "window_id": 3}),
        ] {
            assert_eq!(
                Cmd::decode(Builtin::TabMoveToSession, &args),
                Some(Cmd::InvalidArguments)
            );
        }
    }
}
