//! Saved theme choices are independent of the installed theme catalog.
use serde::{Deserialize, Serialize};

pub const fn default_id(dark: bool) -> &'static str {
    if dark { "merino-dark" } else { "merino-light" }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    #[serde(rename = "auto")]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::Dark => true,
            Self::Light => false,
            Self::System => system_dark,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ThemePreferences {
    pub appearance: Appearance,
    pub light_theme: Option<String>,
    pub dark_theme: Option<String>,
    pub extended_light_palette: bool,
    pub extended_dark_palette: bool,
}

impl Default for ThemePreferences {
    fn default() -> Self {
        Self {
            appearance: Appearance::System,
            light_theme: None,
            dark_theme: None,
            extended_light_palette: true,
            extended_dark_palette: true,
        }
    }
}

impl ThemePreferences {
    pub fn extended_palette(&self, dark: bool) -> bool {
        if dark {
            self.extended_dark_palette
        } else {
            self.extended_light_palette
        }
    }

    pub fn theme(&self, dark: bool) -> Option<&str> {
        if dark {
            &self.dark_theme
        } else {
            &self.light_theme
        }
        .as_deref()
    }

    pub fn resolved_id(&self, dark: bool) -> &str {
        self.theme(dark).unwrap_or_else(|| default_id(dark))
    }
}

#[cfg(test)]
mod tests {
    use super::{Appearance, ThemePreferences};
    use serde_json::json;

    #[test]
    fn partial_choices_preserve_the_other_scheme_and_its_defaults() -> anyhow::Result<()> {
        let saved: ThemePreferences = serde_json::from_value(json!({
            "dark_theme":"night", "extended_light_palette":false
        }))?;
        assert_eq!(saved.appearance, Appearance::System);
        assert_eq!(saved.theme(false), None);
        assert_eq!(saved.resolved_id(false), "merino-light");
        assert_eq!(saved.resolved_id(true), "night");
        assert!(!saved.extended_palette(false));
        assert!(saved.extended_palette(true));
        for dark in [true, false] {
            assert_eq!(Appearance::System.is_dark(dark), dark);
            assert!(Appearance::Dark.is_dark(dark));
            assert!(!Appearance::Light.is_dark(dark));
        }
        Ok(())
    }
}
