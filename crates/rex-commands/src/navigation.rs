//! Session and tab navigation. The desktop resolves destinations against the live visible order.
use crate::{Builtin, Command};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionCommand {
    Refresh,
    Select(String),
    Cycle { previous: bool },
    MissingId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabCommand {
    Indexed(i64),
    Adjacent { previous: bool },
    MissingIndex,
}

impl TabCommand {
    /// Bindings and tab-strip hints use the same signed index, including -1 for the last tab.
    pub fn indexed(args: &Value) -> Self {
        args["index"]
            .as_i64()
            .map_or(Self::MissingIndex, Self::Indexed)
    }
}

/// Key sequences can inspect the selected ID without allocating until the binding wins.
pub fn selected_session(args: &Value) -> Option<&str> {
    args["session_id"].as_str()
}

pub(super) fn decode(builtin: Builtin, args: &Value) -> Option<Command> {
    Some(match builtin {
        Builtin::SessionRefresh => Command::Session(SessionCommand::Refresh),
        Builtin::SessionSelect => Command::Session(match selected_session(args) {
            Some(id) => SessionCommand::Select(id.to_owned()),
            None => SessionCommand::MissingId,
        }),
        Builtin::SessionNext | Builtin::SessionPrevious => {
            Command::Session(SessionCommand::Cycle {
                previous: builtin == Builtin::SessionPrevious,
            })
        }
        Builtin::TabGoto => Command::Tab(TabCommand::indexed(args)),
        Builtin::TabNext | Builtin::TabPrevious => Command::Tab(TabCommand::Adjacent {
            previous: builtin == Builtin::TabPrevious,
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{Builtin, Command, SessionCommand as Session, TabCommand as Tab};
    use serde_json::{Value, json};

    #[test]
    fn session_commands() {
        for (builtin, expected) in [
            (Builtin::SessionRefresh, Session::Refresh),
            (Builtin::SessionNext, Session::Cycle { previous: false }),
            (Builtin::SessionPrevious, Session::Cycle { previous: true }),
            (Builtin::SessionSelect, Session::MissingId),
        ] {
            assert_eq!(
                Command::decode(builtin, &Value::Null),
                Ok(Some(Command::Session(expected)))
            );
        }
        assert_eq!(
            Command::decode(
                Builtin::SessionSelect,
                &json!({"session_id":"s1","extra":true})
            ),
            Ok(Some(Command::Session(Session::Select("s1".into()))))
        );
        assert_eq!(
            Command::decode(Builtin::SessionSwitch, &Value::Null),
            Ok(None)
        );
    }

    #[test]
    fn tab_commands() {
        for index in [-1, 0, 1, 4] {
            assert_eq!(
                Command::decode(Builtin::TabGoto, &json!({"index":index})),
                Ok(Some(Command::Tab(Tab::Indexed(index))))
            );
        }
        for args in [Value::Null, json!({"index":"1"}), json!({"index":2.5})] {
            assert_eq!(
                Command::decode(Builtin::TabGoto, &args),
                Ok(Some(Command::Tab(Tab::MissingIndex)))
            );
        }
        for (builtin, previous) in [(Builtin::TabNext, false), (Builtin::TabPrevious, true)] {
            assert_eq!(
                Command::decode(builtin, &json!({"index":5})),
                Ok(Some(Command::Tab(Tab::Adjacent { previous })))
            );
        }
    }
}
