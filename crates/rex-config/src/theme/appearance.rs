use super::{blend, color_hex};
use crate::options::{appearance as opt, find_generic};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Interface {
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
pub struct Colors {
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
pub enum AppColor {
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
    pub const ALL: [Self; 9] = [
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
    pub fn resolve(theme: &super::Theme, tint: bool, style: &str) -> Self {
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
                *surface = blend(*surface, theme.background_color(), 0.20);
            }
        }
        if style == "classic" {
            colors.background = if theme.dark { 0x272729 } else { 0xf0f0f1 };
            colors.field = blend(colors.panel, colors.text, 0.09);
        }
        colors
    }

    pub fn color_at(self, slot: AppColor) -> u32 {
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

    pub fn set_color(&mut self, slot: AppColor, value: u32) {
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
    pub fn validate(&self) -> Result<()> {
        for (id, value) in self.option_values() {
            find_generic(id)
                .context("Unknown theme appearance setting")?
                .validate(&value)?;
        }
        Ok(())
    }

    pub fn option_values(&self) -> Vec<(&'static str, Value)> {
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
