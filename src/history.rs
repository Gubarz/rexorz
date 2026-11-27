//! Navigation scopes and continuation for the Rex principal's focus history.

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Session,
    Tab,
    TabInSession,
    Pane,
    PaneInSession,
    PaneInTab,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryAction {
    Back(Scope),
    Recent(Scope),
}

impl HistoryAction {
    pub fn from_id(id: &str) -> Option<Self> {
        use Scope::*;
        Some(match id {
            "session.back" => Self::Back(Session),
            "session.recent" => Self::Recent(Session),
            "client.tab.back" => Self::Back(Tab),
            "client.tab.recent" => Self::Recent(Tab),
            "client.tab.back.in_session" => Self::Back(TabInSession),
            "client.tab.recent.in_session" => Self::Recent(TabInSession),
            "pane.focus_back" => Self::Back(Pane),
            "pane.focus_recent" => Self::Recent(Pane),
            "pane.focus_back.in_session" => Self::Back(PaneInSession),
            "pane.focus_back.in_tab" => Self::Back(PaneInTab),
            "pane.focus_recent.in_tab" => Self::Recent(PaneInTab),
            _ => return None,
        })
    }

    pub(crate) fn request(self, session: &str, window: &str) -> Value {
        let (Self::Back(scope) | Self::Recent(scope)) = self;
        match scope {
            Scope::Session => json!({"not_session_id":session}),
            Scope::Tab => json!({"not_window_id":window}),
            Scope::TabInSession => json!({"session_id":session,"not_window_id":window}),
            Scope::Pane => json!({}),
            Scope::PaneInSession => json!({"session_id":session}),
            Scope::PaneInTab => json!({"window_id":window}),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Reversal {
    pub reversed: bool,
    pub cursor: Option<u64>,
    pub session_id: Option<String>,
    pub block_id: Option<String>,
}

pub(crate) struct Walk {
    pub action: HistoryAction,
    pub block: String,
    pub cursor: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_actions_send_the_documented_filters() {
        for (id, expected) in [
            ("session.recent", json!({"not_session_id":"s"})),
            ("client.tab.recent", json!({"not_window_id":"w"})),
            (
                "client.tab.back.in_session",
                json!({"session_id":"s","not_window_id":"w"}),
            ),
            ("pane.focus_back", json!({})),
            ("pane.focus_back.in_session", json!({"session_id":"s"})),
            ("pane.focus_recent.in_tab", json!({"window_id":"w"})),
        ] {
            assert_eq!(
                HistoryAction::from_id(id).unwrap().request("s", "w"),
                expected
            );
        }
        assert!(HistoryAction::from_id("session.previous").is_none());
    }
}
