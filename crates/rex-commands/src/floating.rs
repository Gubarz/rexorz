//! Pane operations whose target layer is resolved against the live layout.

use crate::{Builtin, direction::Direction};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FloatCommand {
    Toggle,
    New,
    Lower,
    Close,
    Minimize,
    MinimizeAll,
    InvalidDirection,
    Adjust {
        direction: Direction,
        pixels: f32,
        operation: Adjustment,
    },
}

/// A malformed tile argument disables only the tiled operation. Floating
/// layers ignore wrap and use the default pixel step for an invalid amount.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Adjustment {
    Move { wrap: Option<bool> },
    Resize { percent: Option<f32> },
}

impl FloatCommand {
    pub fn decode(action: Builtin, args: &Value) -> Option<Self> {
        let alias = match action {
            Builtin::PaneFloat => return Some(Self::Toggle),
            Builtin::PaneNewFloating => return Some(Self::New),
            Builtin::LayerLower => return Some(Self::Lower),
            Builtin::LayerClose => return Some(Self::Close),
            Builtin::PaneMinimizeFloating => return Some(Self::Minimize),
            Builtin::PaneMinimizeAllFloating => return Some(Self::MinimizeAll),
            Builtin::PaneMoveLeft => Some(Direction::Left),
            Builtin::PaneMoveRight => Some(Direction::Right),
            Builtin::PaneMoveUp => Some(Direction::Up),
            Builtin::PaneMoveDown => Some(Direction::Down),
            Builtin::PaneMove | Builtin::PaneResize => None,
            _ => return None,
        };
        // An explicit string overrides the alias even if it is invalid.
        let Some(direction) = args["direction"].as_str().map_or(alias, Direction::parse) else {
            return Some(Self::InvalidDirection);
        };
        let amount = args.get("amount");
        let step = amount
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.)
            .map(|v| v as f32);
        let operation = if action == Builtin::PaneResize {
            Adjustment::Resize {
                percent: if amount.is_none() { Some(5.) } else { step },
            }
        } else {
            Adjustment::Move {
                wrap: args.get("wrap").map_or(Some(true), Value::as_bool),
            }
        };
        Some(Self::Adjust {
            direction,
            pixels: step.unwrap_or(12.),
            operation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Adjustment, Builtin, Direction, FloatCommand as Cmd};
    use serde_json::{Value, json};

    #[test]
    fn layer_commands_exclude_tab_transfers() {
        for (action, expected) in [
            (Builtin::PaneFloat, Cmd::Toggle),
            (Builtin::PaneNewFloating, Cmd::New),
            (Builtin::LayerLower, Cmd::Lower),
            (Builtin::LayerClose, Cmd::Close),
            (Builtin::PaneMinimizeFloating, Cmd::Minimize),
            (Builtin::PaneMinimizeAllFloating, Cmd::MinimizeAll),
        ] {
            assert_eq!(Cmd::decode(action, &Value::Null), Some(expected));
        }
        for action in [
            Builtin::PaneMoveToTab,
            Builtin::PaneMoveToNewTab,
            Builtin::PaneClose,
        ] {
            assert_eq!(Cmd::decode(action, &Value::Null), None);
        }
    }

    #[test]
    fn move_aliases_supply_only_the_default_direction() {
        for (alias, direction) in [
            (Builtin::PaneMoveLeft, Direction::Left),
            (Builtin::PaneMoveRight, Direction::Right),
            (Builtin::PaneMoveUp, Direction::Up),
            (Builtin::PaneMoveDown, Direction::Down),
        ] {
            let expected = Some(Cmd::Adjust {
                direction,
                pixels: 12.,
                operation: Adjustment::Move { wrap: Some(true) },
            });
            assert_eq!(Cmd::decode(alias, &Value::Null), expected);
            assert_eq!(Cmd::decode(alias, &json!({"direction": 3})), expected);
            assert_eq!(
                Cmd::decode(alias, &json!({"direction": "invalid"})),
                Some(Cmd::InvalidDirection)
            );
        }
        let args = json!({"direction": "down", "amount": 3.5, "wrap": false});
        for action in [Builtin::PaneMoveLeft, Builtin::PaneMove] {
            assert_eq!(
                Cmd::decode(action, &args),
                Some(Cmd::Adjust {
                    direction: Direction::Down,
                    pixels: 3.5,
                    operation: Adjustment::Move { wrap: Some(false) },
                })
            );
        }
        for action in [Builtin::PaneMove, Builtin::PaneResize] {
            assert_eq!(
                Cmd::decode(action, &Value::Null),
                Some(Cmd::InvalidDirection)
            );
        }
    }

    #[test]
    fn floating_steps_and_tile_arguments_have_distinct_defaults() {
        let resize = |args| Cmd::decode(Builtin::PaneResize, &args);
        let expected = |pixels, percent| {
            Some(Cmd::Adjust {
                direction: Direction::Up,
                pixels,
                operation: Adjustment::Resize { percent },
            })
        };
        assert_eq!(resize(json!({"direction":"up"})), expected(12., Some(5.)));
        assert_eq!(
            resize(json!({"direction":"up","amount":2.5})),
            expected(2.5, Some(2.5))
        );
        for amount in [json!(null), json!(0), json!(-1), json!("5")] {
            assert_eq!(
                resize(json!({"direction":"up","amount":amount})),
                expected(12., None)
            );
        }
        assert_eq!(
            Cmd::decode(Builtin::PaneMoveLeft, &json!({"wrap":null, "amount":7})),
            Some(Cmd::Adjust {
                direction: Direction::Left,
                pixels: 7.,
                operation: Adjustment::Move { wrap: None },
            })
        );
    }
}
