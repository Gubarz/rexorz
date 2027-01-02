//! Terminal operations shared by bindings, palette entries and client requests.

use crate::{Builtin, copy::CopyAction};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum TerminalCommand {
    ScrollLines(isize),
    ScrollPages(f64),
    ScrollEdge {
        bottom: bool,
    },
    FindOpen,
    FindNext {
        previous: bool,
    },
    JumpPrompt {
        previous: bool,
    },
    Font(i8),
    SelectAll,
    Copy,
    CopyMode(CopyAction),
    Paste,
    /// Only a palette invocation can prompt for the missing chord.
    PromptForKey,
    /// Arguments were supplied but did not contain a key string.
    MissingKey,
    SendKey(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidScrollCount;

impl TerminalCommand {
    /// Only commands outside this family return `Ok(None)`.
    pub fn decode(command: Builtin, args: &Value) -> Result<Option<Self>, InvalidScrollCount> {
        Ok(Some(match command {
            Builtin::ScrollLines => {
                let count = args["count"].as_i64().ok_or(InvalidScrollCount)?;
                let limit = isize::MAX as i64;
                Self::ScrollLines(count.clamp(-limit, limit) as isize)
            }
            Builtin::ScrollPages => {
                Self::ScrollPages(args["count"].as_f64().ok_or(InvalidScrollCount)?)
            }
            Builtin::ScrollPageUp => Self::ScrollPages(-1.0),
            Builtin::ScrollPageDown => Self::ScrollPages(1.0),
            Builtin::ScrollTop => Self::ScrollEdge { bottom: false },
            Builtin::ScrollBottom => Self::ScrollEdge { bottom: true },
            Builtin::FindOpen => Self::FindOpen,
            Builtin::FindNext => Self::FindNext { previous: false },
            Builtin::FindPrevious => Self::FindNext { previous: true },
            Builtin::PromptNext => Self::JumpPrompt { previous: false },
            Builtin::PromptPrevious => Self::JumpPrompt { previous: true },
            Builtin::FontIncrease => Self::Font(1),
            Builtin::FontDecrease => Self::Font(-1),
            Builtin::FontReset => Self::Font(0),
            Builtin::PaneSelectAll => Self::SelectAll,
            Builtin::PaneCopy => Self::Copy,
            Builtin::PanePaste => Self::Paste,
            Builtin::PaneSendKey if args.is_null() => Self::PromptForKey,
            // The terminal input layer validates the actual chord spelling.
            Builtin::PaneSendKey => match args["key"].as_str() {
                Some(key) => Self::SendKey(key.to_owned()),
                None => Self::MissingKey,
            },
            _ => return Ok(CopyAction::decode(command, args).map(Self::CopyMode)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{Builtin, CopyAction, InvalidScrollCount, TerminalCommand as Cmd};
    use serde_json::{Value, json};

    #[test]
    fn terminal_ids_decode_to_the_expected_operations() -> Result<(), &'static str> {
        let args = json!({"count": -2, "key": "ctrl+l"});
        for (id, expected) in [
            ("client.scroll.lines", Cmd::ScrollLines(-2)),
            ("client.scroll.pages", Cmd::ScrollPages(-2.0)),
            ("client.scroll.page_up", Cmd::ScrollPages(-1.0)),
            ("client.scroll.page_down", Cmd::ScrollPages(1.0)),
            ("client.scroll.top", Cmd::ScrollEdge { bottom: false }),
            ("client.scroll.bottom", Cmd::ScrollEdge { bottom: true }),
            ("client.find.open", Cmd::FindOpen),
            ("client.find.next", Cmd::FindNext { previous: false }),
            ("client.find.previous", Cmd::FindNext { previous: true }),
            ("client.prompt.next", Cmd::JumpPrompt { previous: false }),
            ("client.prompt.previous", Cmd::JumpPrompt { previous: true }),
            ("client.font.increase", Cmd::Font(1)),
            ("client.font.decrease", Cmd::Font(-1)),
            ("client.font.reset", Cmd::Font(0)),
            ("pane.select_all", Cmd::SelectAll),
            ("pane.copy", Cmd::Copy),
            ("pane.paste", Cmd::Paste),
            ("pane.send_key", Cmd::SendKey("ctrl+l".into())),
        ] {
            let command = Builtin::from_id(id).ok_or(id)?;
            assert_eq!(Cmd::decode(command, &args), Ok(Some(expected)), "{id}");
        }
        Ok(())
    }

    #[test]
    fn copy_mode_keeps_its_count_digit_separate_from_scrolling() {
        let args = json!({"count": -2, "digit": 7});
        assert_eq!(
            Cmd::decode(Builtin::PaneCopyModeCount, &args),
            Ok(Some(Cmd::CopyMode(CopyAction::Count(Some(7)))))
        );
    }

    #[test]
    fn lines_are_integral_and_pages_can_be_fractional() {
        let half = json!({"count": -0.5});
        assert_eq!(
            Cmd::decode(Builtin::ScrollLines, &half),
            Err(InvalidScrollCount)
        );
        assert_eq!(
            Cmd::decode(Builtin::ScrollPages, &half),
            Ok(Some(Cmd::ScrollPages(-0.5)))
        );
        assert_eq!(
            Cmd::decode(Builtin::ScrollPages, &Value::Null),
            Err(InvalidScrollCount)
        );
        for (count, delta) in [(0, 0), (i64::MIN, -isize::MAX), (i64::MAX, isize::MAX)] {
            assert_eq!(
                Cmd::decode(Builtin::ScrollLines, &json!({"count":count})),
                Ok(Some(Cmd::ScrollLines(delta)))
            );
        }
    }

    #[test]
    fn send_key_distinguishes_no_arguments_from_malformed_arguments() {
        let decode = |args| Cmd::decode(Builtin::PaneSendKey, &args);
        assert_eq!(decode(Value::Null), Ok(Some(Cmd::PromptForKey)));
        for args in [json!({}), json!({"key":null}), json!({"key":1}), json!("k")] {
            assert_eq!(decode(args), Ok(Some(Cmd::MissingKey)));
        }
        for key in ["ctrl+l", "", " "] {
            assert_eq!(
                decode(json!({"key":key})),
                Ok(Some(Cmd::SendKey(key.into())))
            );
        }
    }

    #[test]
    fn pane_metadata_and_window_zoom_stay_outside_terminal_dispatch() {
        for builtin in [
            Builtin::PaneCopyId,
            Builtin::ZoomIn,
            Builtin::ZoomOut,
            Builtin::ZoomReset,
        ] {
            assert_eq!(Cmd::decode(builtin, &Value::Null), Ok(None));
        }
    }
}
