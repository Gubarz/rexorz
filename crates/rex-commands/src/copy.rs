//! Decode copy-mode bindings before they reach the workspace or terminal.
use crate::Builtin;
use serde_json::Value;
use std::borrow::Cow;

/// An omitted count uses the prefix currently being typed in the workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CopyAction {
    /// A malformed digit is unavailable, even after a nonzero prefix.
    Count(Option<u8>),
    OpenLink,
    PreviewLink,
    Prompt {
        prompt: CopyPrompt,
        count: Option<u32>,
    },
    Run {
        command: CopyCommand,
        count: Option<u32>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyPrompt {
    Find { backward: bool, till: bool },
    Search { backward: bool },
}

impl CopyPrompt {
    pub fn finish<'a>(self, text: impl Into<Cow<'a, str>>) -> CopyCommand {
        let text = text.into();
        match self {
            Self::Find { backward, till } => CopyCommand::Find {
                ch: text.chars().next(),
                backward,
                till,
            },
            Self::Search { backward } => CopyCommand::Search {
                text: text.into_owned(),
                backward,
            },
        }
    }
}

/// Only resolved commands cross the terminal worker queue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CopyCommand {
    Enter,
    Exit,
    Select(Mode),
    SwapEnds,
    Yank,
    CopyToLineEnd,
    Move {
        motion: Motion,
        extend: bool,
    },
    Find {
        ch: Option<char>,
        backward: bool,
        till: bool,
    },
    FindAgain {
        opposite: bool,
    },
    Search {
        text: String,
        backward: bool,
    },
    SearchAgain {
        opposite: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Character,
    Line,
    Block,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    HalfPageUp,
    HalfPageDown,
    PageUp,
    PageDown,
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    HistoryTop,
    HistoryBottom,
    LineStart,
    LineEnd,
    LineFirstNonBlank,
    MatchingBracket,
    WordForward,
    WordBackward,
    WordEnd,
    BigWordForward,
    BigWordBackward,
    BigWordEnd,
    ParagraphForward,
    ParagraphBackward,
    Unknown,
}

impl Motion {
    fn decode(name: &str) -> Self {
        match name {
            "left" => Self::Left,
            "right" => Self::Right,
            "up" => Self::Up,
            "down" => Self::Down,
            "half_page_up" => Self::HalfPageUp,
            "half_page_down" => Self::HalfPageDown,
            "page_up" => Self::PageUp,
            "page_down" => Self::PageDown,
            "screen_top" => Self::ScreenTop,
            "screen_middle" => Self::ScreenMiddle,
            "screen_bottom" => Self::ScreenBottom,
            "history_top" => Self::HistoryTop,
            "history_bottom" => Self::HistoryBottom,
            "line_start" => Self::LineStart,
            "line_end" => Self::LineEnd,
            "line_first_non_blank" => Self::LineFirstNonBlank,
            "matching_bracket" => Self::MatchingBracket,
            "word_forward" => Self::WordForward,
            "word_backward" => Self::WordBackward,
            "word_end" => Self::WordEnd,
            "big_word_forward" => Self::BigWordForward,
            "big_word_backward" => Self::BigWordBackward,
            "big_word_end" => Self::BigWordEnd,
            "paragraph_forward" => Self::ParagraphForward,
            "paragraph_backward" => Self::ParagraphBackward,
            _ => Self::Unknown,
        }
    }
}

impl CopyAction {
    pub fn decode(action: Builtin, args: &Value) -> Option<Self> {
        let count = || args["count"].as_u64().map(|n| n.clamp(1, 9999) as u32);
        let command = match action {
            Builtin::PaneCopyModeEnter => CopyCommand::Enter,
            Builtin::PaneCopyModeExit => CopyCommand::Exit,
            Builtin::PaneCopyModeCount => {
                let digit = args["digit"].as_u64().filter(|&n| n <= 9);
                return Some(Self::Count(digit.map(|n| n as u8)));
            }
            Builtin::PaneCopyModeOpenLink => return Some(Self::OpenLink),
            Builtin::PaneCopyModePreviewLink => return Some(Self::PreviewLink),
            Builtin::PaneCopyModeSelect => CopyCommand::Select(match args["mode"].as_str() {
                Some("line") => Mode::Line,
                Some("block") => Mode::Block,
                _ => Mode::Character,
            }),
            Builtin::PaneCopyModeSwapEnds => CopyCommand::SwapEnds,
            Builtin::PaneCopyModeYank => CopyCommand::Yank,
            Builtin::PaneCopyModeCopyToLineEnd => CopyCommand::CopyToLineEnd,
            Builtin::PaneCopyModeMove => CopyCommand::Move {
                motion: Motion::decode(args["motion"].as_str().unwrap_or_default()),
                extend: args["extend"] == true,
            },
            Builtin::PaneCopyModeFind | Builtin::PaneCopyModeSearch => {
                let backward = args["direction"] == "backward";
                let prompt = if action == Builtin::PaneCopyModeFind {
                    CopyPrompt::Find {
                        backward,
                        till: args["till"] == true,
                    }
                } else {
                    CopyPrompt::Search { backward }
                };
                // Only a missing key asks the user. Empty search repeats the last query.
                let Some(text) = args.get("text") else {
                    return Some(Self::Prompt {
                        prompt,
                        count: count(),
                    });
                };
                prompt.finish(text.as_str().unwrap_or_default())
            }
            Builtin::PaneCopyModeFindAgain => CopyCommand::FindAgain {
                opposite: args["direction"] == "opposite",
            },
            Builtin::PaneCopyModeSearchAgain => CopyCommand::SearchAgain {
                opposite: args["direction"] == "opposite",
            },
            _ => return None,
        };
        Some(Self::Run {
            command,
            count: count(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{CopyAction, CopyCommand, CopyPrompt, Motion};
    use crate::Builtin;
    use serde_json::{Value, json};

    #[test]
    fn covers_exactly_the_registered_copy_mode_family() {
        for &action in Builtin::ALL {
            assert_eq!(
                CopyAction::decode(action, &Value::Null).is_some(),
                action.id().starts_with("pane.copy_mode."),
                "{action:?}"
            );
        }
    }

    #[test]
    fn invalid_digits_cannot_be_mistaken_for_zero() {
        for (digit, expected) in [(0, Some(0)), (9, Some(9)), (10, None), (-1, None)] {
            assert_eq!(
                CopyAction::decode(Builtin::PaneCopyModeCount, &json!({"digit": digit})),
                Some(CopyAction::Count(expected))
            );
        }
    }

    #[test]
    fn explicit_counts_override_the_prefix_and_are_clamped_before_narrowing() {
        for (value, count) in [(0, 1), (8, 8), (u64::MAX, 9999)] {
            let args = json!({"count": value, "motion": "big_word_end", "extend": true});
            assert_eq!(
                CopyAction::decode(Builtin::PaneCopyModeMove, &args),
                Some(CopyAction::Run {
                    command: CopyCommand::Move {
                        motion: Motion::BigWordEnd,
                        extend: true
                    },
                    count: Some(count),
                })
            );
        }
    }

    #[test]
    fn find_prompt_and_inline_text_resolve_identically() {
        let mut args = json!({"count": 3, "direction": "backward", "till": true});
        let prompt = CopyPrompt::Find {
            backward: true,
            till: true,
        };
        let count = Some(3);
        assert_eq!(
            CopyAction::decode(Builtin::PaneCopyModeFind, &args),
            Some(CopyAction::Prompt { prompt, count })
        );
        let command = prompt.finish("界x".to_owned());
        assert_eq!(
            command,
            CopyCommand::Find {
                ch: Some('界'),
                backward: true,
                till: true
            }
        );
        args["text"] = json!("界x");
        assert_eq!(
            CopyAction::decode(Builtin::PaneCopyModeFind, &args),
            Some(CopyAction::Run { command, count })
        );
    }

    #[test]
    fn only_absent_text_opens_a_prompt() {
        for args in [json!({"text": ""}), json!({"text": null})] {
            for (action, prompt) in [
                (
                    Builtin::PaneCopyModeSearch,
                    CopyPrompt::Search { backward: false },
                ),
                (
                    Builtin::PaneCopyModeFind,
                    CopyPrompt::Find {
                        backward: false,
                        till: false,
                    },
                ),
            ] {
                assert_eq!(
                    CopyAction::decode(action, &args),
                    Some(CopyAction::Run {
                        command: prompt.finish(String::new()),
                        count: None
                    })
                );
            }
        }
    }
}
