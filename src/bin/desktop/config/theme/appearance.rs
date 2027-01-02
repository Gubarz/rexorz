use super::color_hex;
use anyhow::{Context, Result};
use rex_config::options::{appearance as opt, find_generic};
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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) enum AppColor {
    #[serde(rename = "application_background")]
    Background,
    #[serde(rename = "application_panel")]
    Panel,
    #[serde(rename = "application_field")]
    Field,
    #[serde(rename = "application_text")]
    Text,
    #[serde(rename = "application_muted")]
    Muted,
    #[serde(rename = "application_line")]
    Line,
    #[serde(rename = "application_selected")]
    Selected,
    #[serde(rename = "application_hover")]
    Hover,
    #[serde(rename = "application_accent")]
    Accent,
}

impl AppColor {
    pub(crate) const ALL: [Self; 9] = [
        Self::Background,
        Self::Panel,
        Self::Field,
        Self::Text,
        Self::Muted,
        Self::Line,
        Self::Selected,
        Self::Hover,
        Self::Accent,
    ];
}

impl Colors {
    pub(crate) fn resolve(theme: &super::Theme, tint: bool, style: &str) -> Self {
        if let Some(saved) = theme
            .interface
            .as_ref()
            .and_then(|interface| interface.colors)
        {
            return saved;
        }
        let mut colors = if theme.dark {
            Self {
                background: 0x2e282d,
                panel: 0x332e34,
                field: 0x3a343b,
                selected: 0x484147,
                line: 0x554e56,
                text: 0xe4e5e8,
                muted: 0xa9a5ae,
                hover: 0x4c454d,
                accent: theme.palette_color(4),
            }
        } else {
            Self {
                background: 0xece5ec,
                panel: 0xfffeff,
                field: 0xe5dfe6,
                selected: 0xfffdff,
                line: 0xd3cdd5,
                text: 0x23252b,
                muted: 0x65636a,
                hover: 0xf3eef3,
                accent: theme.palette_color(4),
            }
        };
        if tint {
            for surface in [
                &mut colors.panel,
                &mut colors.background,
                &mut colors.selected,
                &mut colors.field,
            ] {
                *surface =
                    crate::workspace::workspace_ui::blend(*surface, theme.background_color(), 0.20);
            }
        }
        if style == "classic" {
            colors.background = if theme.dark { 0x272729 } else { 0xf0f0f1 };
            colors.field = crate::workspace::workspace_ui::blend(colors.panel, colors.text, 0.09);
        }
        colors
    }

    pub(crate) fn color_at(self, slot: AppColor) -> u32 {
        match slot {
            AppColor::Background => self.background,
            AppColor::Panel => self.panel,
            AppColor::Field => self.field,
            AppColor::Text => self.text,
            AppColor::Muted => self.muted,
            AppColor::Line => self.line,
            AppColor::Selected => self.selected,
            AppColor::Hover => self.hover,
            AppColor::Accent => self.accent,
        }
    }

    pub(crate) fn set_color(&mut self, slot: AppColor, value: u32) {
        let color = match slot {
            AppColor::Background => &mut self.background,
            AppColor::Panel => &mut self.panel,
            AppColor::Field => &mut self.field,
            AppColor::Text => &mut self.text,
            AppColor::Muted => &mut self.muted,
            AppColor::Line => &mut self.line,
            AppColor::Selected => &mut self.selected,
            AppColor::Hover => &mut self.hover,
            AppColor::Accent => &mut self.accent,
        };
        *color = value;
    }
}

impl Interface {
    pub(crate) fn validate(&self) -> Result<()> {
        for (id, value) in self.option_values() {
            find_generic(id)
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

pub(crate) fn opacity(prefs: &crate::config::preferences::Preferences, pane: bool) -> u8 {
    if prefs.text(opt::STYLE) == "classic" {
        return 100;
    }
    let id = if pane {
        opt::PANE_OPACITY
    } else {
        opt::WINDOW_OPACITY
    };
    let configured = prefs.client.options.contains_key(id);
    let glass_window = !pane && prefs.text(opt::STYLE) == "glass";
    if configured || glass_window {
        prefs.integer(id) as u8
    } else {
        100
    }
}

pub(crate) fn apply_backdrop_color(window: &gpui::Window, prefs: &crate::Preferences) {
    if window.supports_backdrop_color() {
        let setting = |id| {
            if prefs.text(opt::STYLE) == "glass" {
                prefs.integer(id) as f64 / 100.
            } else {
                1.
            }
        };
        window.set_backdrop_color(setting(opt::BRIGHTNESS), setting(opt::SATURATION));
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
        let mut prefs = crate::config::preferences::Preferences::default();
        assert_eq!(opacity(&prefs, false), 92);
        assert_eq!(opacity(&prefs, true), 100);
        prefs
            .client
            .options
            .insert(opt::STYLE.into(), Value::from("classic"));
        assert_eq!(opacity(&prefs, false), 100);
        for (percent, expected_alpha) in [(0, 0), (50, 128), (100, 255)] {
            prefs
                .client
                .options
                .insert(opt::WINDOW_OPACITY.into(), Value::from(percent));
            prefs
                .client
                .options
                .insert(opt::PANE_OPACITY.into(), Value::from(percent));
            assert_eq!(opacity(&prefs, false), 100);
            assert_eq!(opacity(&prefs, true), 100);
            prefs
                .client
                .options
                .insert(opt::STYLE.into(), Value::from("glass"));
            assert_eq!(opacity(&prefs, false), percent);
            assert_eq!(opacity(&prefs, true), percent);
            assert_eq!(alpha(percent), expected_alpha);
            prefs
                .client
                .options
                .insert(opt::STYLE.into(), Value::from("classic"));
        }
    }
}
