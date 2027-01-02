#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    #[default]
    Preview,
    Snapshot,
}

impl Channel {
    pub const ALL: [Self; 3] = [Self::Stable, Self::Preview, Self::Snapshot];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable",
            Self::Preview => "Preview",
            Self::Snapshot => "Snapshot",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Channel;

    #[test]
    fn channel_values_match_saved_settings() -> serde_json::Result<()> {
        let saved = r#"["stable","preview","snapshot"]"#;
        assert_eq!(Channel::default(), Channel::Preview);
        assert_eq!(serde_json::to_string(&Channel::ALL)?, saved);
        assert_eq!(serde_json::from_str::<[Channel; 3]>(saved)?, Channel::ALL);
        assert_eq!(
            Channel::ALL.map(Channel::label),
            ["Stable", "Preview", "Snapshot"]
        );
        Ok(())
    }
}
