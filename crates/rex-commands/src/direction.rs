//! Cardinal directions used by pane commands.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Direction;

    #[test]
    fn only_lowercase_cardinal_directions_are_accepted() {
        for (name, direction) in [
            ("left", Direction::Left),
            ("right", Direction::Right),
            ("up", Direction::Up),
            ("down", Direction::Down),
        ] {
            assert_eq!(Direction::parse(name), Some(direction));
        }
        for name in ["", "Down", "up ", "next", "forward", "top"] {
            assert_eq!(Direction::parse(name), None);
        }
    }
}
