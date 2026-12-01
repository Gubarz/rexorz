use super::color_hex;
use crate::options::{appearance as opt, find};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Interface {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_pane_border: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blur: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_opacity: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane_opacity: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colors: Option<Colors>,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Colors {
    #[serde(with = "color_hex")]
    pub background: u32,
    #[serde(with = "color_hex")]
    pub panel: u32,
    #[serde(with = "color_hex")]
    pub field: u32,
    #[serde(with = "color_hex")]
    pub text: u32,
    #[serde(with = "color_hex")]
    pub muted: u32,
    #[serde(with = "color_hex")]
    pub line: u32,
    #[serde(with = "color_hex")]
    pub selected: u32,
    #[serde(with = "color_hex")]
    pub hover: u32,
    #[serde(with = "color_hex")]
    pub accent: u32,
}

impl Interface {
    pub(crate) fn validate(&self) -> Result<()> {
        for (id, value) in self.option_values() {
            find(id)
                .context("Unknown theme appearance setting")?
                .validate(&value)?;
        }
        Ok(())
    }

    pub(crate) fn option_values(&self) -> Vec<(&'static str, Value)> {
        let mut values: Vec<_> = [
            (opt::TINT, self.tint.map(Value::from)),
            (
                opt::STYLE,
                self.style.as_ref().map(|style| Value::from(style.clone())),
            ),
            (opt::BLUR, self.blur.map(Value::from)),
            (opt::WINDOW_OPACITY, self.window_opacity.map(Value::from)),
            (opt::PANE_OPACITY, self.pane_opacity.map(Value::from)),
        ]
        .into_iter()
        .filter_map(|(id, value)| value.map(|value| (id, value)))
        .collect();
        if let Some(color) = &self.active_pane_border {
            let enabled = color != "off";
            values.push((opt::BORDER, Value::from(enabled)));
            if enabled {
                values.push((opt::BORDER_COLOR, Value::from(color.clone())));
            }
        }
        values
    }
}

pub(crate) fn opacity(prefs: &crate::preferences::Preferences, pane: bool) -> u8 {
    if prefs.text(opt::STYLE) == "classic" {
        return 100;
    }
    let id = if pane {
        opt::PANE_OPACITY
    } else {
        opt::WINDOW_OPACITY
    };
    let configured = prefs.options.contains_key(id);
    let glass_window = !pane && prefs.text(opt::STYLE) == "glass";
    if configured || glass_window {
        prefs.integer(id) as u8
    } else {
        100
    }
}

pub(crate) fn alpha(opacity: u8) -> u8 {
    let scaled = u16::from(opacity) * 255;
    ((scaled + 50) / 100) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_saved_materials_and_rejects_invalid_controls() -> Result<()> {
        let interface: Interface = serde_json::from_str(
            r#"{"style":"classic","blur":false,"window_opacity":100,"pane_opacity":0,"active_pane_border":"accent"}"#,
        )?;
        interface.validate()?;
        for input in [
            r#"{"style":"unknown"}"#,
            r#"{"window_opacity":101}"#,
            r#"{"pane_opacity":101}"#,
            r#"{"active_pane_border":"pink"}"#,
        ] {
            assert!(
                serde_json::from_str::<Interface>(input)?
                    .validate()
                    .is_err()
            );
        }
        assert!(serde_json::from_str::<Interface>(r#"{"unknown":true}"#).is_err());
        Ok(())
    }

    #[test]
    fn terminal_opacity_preserves_independent_pane_header_setting() {
        for opacity in [0, 35, 100] {
            let interface = Interface {
                pane_opacity: Some(opacity),
                ..Default::default()
            };
            assert!(
                interface
                    .option_values()
                    .iter()
                    .all(|(id, _)| *id != opt::GLASS)
            );
        }
    }

    #[test]
    fn background_opacity_preserves_defaults_and_maps_explicit_percentages() {
        let mut prefs = crate::preferences::Preferences::default();
        assert_eq!(opacity(&prefs, false), 92);
        assert_eq!(opacity(&prefs, true), 100);
        prefs
            .options
            .insert(opt::STYLE.into(), Value::from("classic"));
        assert_eq!(opacity(&prefs, false), 100);
        for (percent, expected_alpha) in [(0, 0), (50, 128), (100, 255)] {
            prefs
                .options
                .insert(opt::WINDOW_OPACITY.into(), Value::from(percent));
            prefs
                .options
                .insert(opt::PANE_OPACITY.into(), Value::from(percent));
            assert_eq!(opacity(&prefs, false), 100);
            assert_eq!(opacity(&prefs, true), 100);
            prefs
                .options
                .insert(opt::STYLE.into(), Value::from("glass"));
            assert_eq!(opacity(&prefs, false), percent);
            assert_eq!(opacity(&prefs, true), percent);
            assert_eq!(alpha(percent), expected_alpha);
            prefs
                .options
                .insert(opt::STYLE.into(), Value::from("classic"));
        }
    }
}
