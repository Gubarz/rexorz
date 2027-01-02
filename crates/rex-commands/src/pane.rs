//! Commands targeting the active pane or its visible neighbours.
use crate::{Builtin, direction::Direction};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneCommand {
    Split(PaneDirection),
    Focus(PaneDirection),
    Cycle { previous: bool },
    Zoom,
    Close,
    Rename,
    CopyId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneDirection {
    Fixed(Direction),
    Auto,
    Invalid,
}

impl PaneDirection {
    pub fn best_fit(size: Option<(f32, f32)>) -> Direction {
        if size.is_some_and(|(width, height)| width < height * 1.4) {
            Direction::Down
        } else {
            Direction::Right
        }
    }
}

impl PaneCommand {
    pub fn decode(builtin: Builtin, args: &Value) -> Option<Self> {
        use PaneDirection::{Auto, Fixed, Invalid};
        let mut command = match builtin {
            Builtin::PaneSplit | Builtin::PaneSplitAuto => Self::Split(Auto),
            Builtin::PaneSplitLeft => Self::Split(Fixed(Direction::Left)),
            Builtin::PaneSplitRight => Self::Split(Fixed(Direction::Right)),
            Builtin::PaneSplitUp => Self::Split(Fixed(Direction::Up)),
            Builtin::PaneSplitDown => Self::Split(Fixed(Direction::Down)),
            Builtin::PaneFocus => Self::Focus(Invalid),
            Builtin::PaneFocusLeft => Self::Focus(Fixed(Direction::Left)),
            Builtin::PaneFocusRight => Self::Focus(Fixed(Direction::Right)),
            Builtin::PaneFocusUp => Self::Focus(Fixed(Direction::Up)),
            Builtin::PaneFocusDown => Self::Focus(Fixed(Direction::Down)),
            Builtin::PaneFocusNext => Self::Cycle { previous: false },
            Builtin::PaneFocusPrevious => Self::Cycle { previous: true },
            Builtin::PaneZoom => Self::Zoom,
            Builtin::PaneClose => Self::Close,
            Builtin::PaneRename => Self::Rename,
            Builtin::PaneCopyId => Self::CopyId,
            _ => return None,
        };
        // A string argument overrides even a named direction. Other values keep the alias.
        if let Self::Split(direction) | Self::Focus(direction) = &mut command
            && let Some(name) = args["direction"].as_str()
        {
            *direction = match name {
                "horizontal" => Fixed(Direction::Right),
                "vertical" => Fixed(Direction::Down),
                "auto" | "split" => Auto,
                _ => Direction::parse(name).map_or(Invalid, Fixed),
            };
        }
        Some(command)
    }

    pub fn requires_writer(self) -> bool {
        !matches!(self, Self::Cycle { .. } | Self::CopyId)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Builtin, Direction, PaneCommand as Cmd,
        PaneDirection::{self, Auto, Fixed, Invalid},
    };
    use crate::Command;
    use serde_json::{Value, json};

    #[test]
    fn pane_aliases() {
        for (split, focus, direction) in [
            (
                Builtin::PaneSplitLeft,
                Builtin::PaneFocusLeft,
                Direction::Left,
            ),
            (
                Builtin::PaneSplitRight,
                Builtin::PaneFocusRight,
                Direction::Right,
            ),
            (Builtin::PaneSplitUp, Builtin::PaneFocusUp, Direction::Up),
            (
                Builtin::PaneSplitDown,
                Builtin::PaneFocusDown,
                Direction::Down,
            ),
        ] {
            assert_eq!(
                Cmd::decode(split, &Value::Null),
                Some(Cmd::Split(Fixed(direction)))
            );
            assert_eq!(
                Cmd::decode(focus, &json!({"direction": false})),
                Some(Cmd::Focus(Fixed(direction)))
            );
        }
        assert_eq!(
            Cmd::decode(Builtin::PaneSplit, &Value::Null),
            Some(Cmd::Split(Auto))
        );
        assert_eq!(
            Cmd::decode(Builtin::PaneFocus, &Value::Null),
            Some(Cmd::Focus(Invalid))
        );
        for (name, direction) in [
            ("up", Fixed(Direction::Up)),
            ("horizontal", Fixed(Direction::Right)),
            ("vertical", Fixed(Direction::Down)),
            ("auto", Auto),
            ("split", Auto),
            ("unknown", Invalid),
        ] {
            let args = json!({"direction":name});
            assert_eq!(
                Cmd::decode(Builtin::PaneFocusLeft, &args),
                Some(Cmd::Focus(direction))
            );
            assert_eq!(
                Cmd::decode(Builtin::PaneSplitLeft, &args),
                Some(Cmd::Split(direction))
            );
        }
    }

    #[test]
    fn auto_uses_live_aspect_ratio() {
        assert_eq!(PaneDirection::best_fit(None), Direction::Right);
        assert_eq!(PaneDirection::best_fit(Some((139., 100.))), Direction::Down);
        assert_eq!(
            PaneDirection::best_fit(Some((140., 100.))),
            Direction::Right
        );
    }

    #[test]
    fn pane_command_scope() {
        let mut local = Vec::new();
        for &builtin in Builtin::ALL {
            if let Ok(Some(Command::Pane(command))) = Command::decode(builtin, &Value::Null)
                && !command.requires_writer()
            {
                local.push(builtin);
            }
        }
        assert_eq!(
            local,
            [
                Builtin::PaneFocusNext,
                Builtin::PaneFocusPrevious,
                Builtin::PaneCopyId
            ]
        );
        for builtin in [
            Builtin::Close,
            Builtin::PaneCloseOthers,
            Builtin::PaneSplitOnHost,
            Builtin::PaneFocusBack,
        ] {
            assert_eq!(Cmd::decode(builtin, &Value::Null), None);
        }
    }
}
