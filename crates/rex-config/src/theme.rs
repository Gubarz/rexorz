//! Saved theme preferences, bundled palettes and shared color calculations.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, OnceLock},
};

pub mod appearance;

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

// Source colors from the Mac build 2061 theme catalog. Entries 16–255 of
// each wide-gamut palette are converted to sRGB for the Rex control API.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub dark: bool,
    #[serde(with = "color_hex")]
    background: u32,
    #[serde(with = "color_hex")]
    foreground: u32,
    #[serde(with = "color_hex")]
    cursor: u32,
    #[serde(with = "color_hex")]
    cursor_text: u32,
    #[serde(with = "color_hex")]
    selection_foreground: u32,
    #[serde(with = "color_hex")]
    selection_background: u32,
    #[serde(with = "palette_hex")]
    palette: [u32; 256],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<appearance::Interface>,
}

#[derive(Deserialize)]
pub struct ColorEdit {
    pub slot: ColorSlot,
    #[serde(with = "color_hex")]
    pub color: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorSlot {
    Background,
    Foreground,
    Cursor,
    CursorText,
    SelectionBackground,
    SelectionForeground,
    #[serde(untagged)]
    Application(appearance::AppColor),
    #[serde(untagged)]
    Indexed(u8),
}

type BundledTheme = (&'static str, &'static str, bool, [u32; 6], [u32; 256]);
include!(concat!(env!("OUT_DIR"), "/themes.rs"));

pub fn all() -> &'static [Arc<Theme>] {
    static CATALOG: OnceLock<Vec<Arc<Theme>>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        THEMES
            .iter()
            .map(|(id, name, dark, colors, palette)| {
                let [
                    background,
                    foreground,
                    cursor,
                    cursor_text,
                    selection_foreground,
                    selection_background,
                ] = *colors;
                Arc::new(Theme {
                    id: (*id).into(),
                    name: (*name).into(),
                    dark: *dark,
                    background,
                    foreground,
                    cursor,
                    cursor_text,
                    selection_foreground,
                    selection_background,
                    palette: *palette,
                    interface: None,
                })
            })
            .collect()
    })
}

pub fn bundled(id: &str) -> Option<&'static Arc<Theme>> {
    static BUNDLED: OnceLock<HashMap<&'static str, &'static Arc<Theme>>> = OnceLock::new();
    BUNDLED
        .get_or_init(|| {
            all()
                .iter()
                .map(|theme| (theme.id.as_str(), theme))
                .collect()
        })
        .get(id)
        .copied()
}

impl Theme {
    pub fn colors(&self) -> Value {
        let mut colors = serde_json::Map::new();
        for (name, slot) in [
            ("background", ColorSlot::Background),
            ("foreground", ColorSlot::Foreground),
            ("cursor", ColorSlot::Cursor),
            ("cursor_text", ColorSlot::CursorText),
            ("selection_background", ColorSlot::SelectionBackground),
            ("selection_foreground", ColorSlot::SelectionForeground),
        ] {
            colors.insert(name.into(), json!(format!("#{:06X}", self.color_at(slot))));
        }
        colors.insert(
            "palette".into(),
            json!(
                self.palette
                    .iter()
                    .map(|color| format!("#{color:06X}"))
                    .collect::<Vec<_>>()
            ),
        );
        Value::Object(colors)
    }

    pub fn fallback(dark: bool, palette: [u32; 256]) -> Self {
        let (name, background, foreground) = if dark {
            ("Merino Dark", 0x202124, 0xe8eaed)
        } else {
            ("Merino Light", 0xf5f5f5, 0x202124)
        };
        Self {
            id: default_id(dark).into(),
            name: name.into(),
            dark,
            background,
            foreground,
            cursor: foreground,
            cursor_text: background,
            selection_background: foreground,
            selection_foreground: background,
            palette,
            interface: None,
        }
    }

    pub fn color_at(&self, slot: ColorSlot) -> u32 {
        match slot {
            ColorSlot::Background => self.background,
            ColorSlot::Foreground => self.foreground,
            ColorSlot::Cursor => self.cursor,
            ColorSlot::CursorText => self.cursor_text,
            ColorSlot::SelectionBackground => self.selection_background,
            ColorSlot::SelectionForeground => self.selection_foreground,
            ColorSlot::Application(slot) => {
                appearance::Colors::resolve(self, true, "glass").color_at(slot)
            }
            ColorSlot::Indexed(index) => self.palette[usize::from(index)],
        }
    }

    pub fn set_color(&mut self, slot: ColorSlot, rgb: u32, application_colors: appearance::Colors) {
        let field = match slot {
            ColorSlot::Background => &mut self.background,
            ColorSlot::Foreground => &mut self.foreground,
            ColorSlot::Cursor => &mut self.cursor,
            ColorSlot::CursorText => &mut self.cursor_text,
            ColorSlot::SelectionBackground => &mut self.selection_background,
            ColorSlot::SelectionForeground => &mut self.selection_foreground,
            ColorSlot::Application(slot) => {
                let colors = self
                    .interface
                    .as_ref()
                    .and_then(|interface| interface.colors)
                    .unwrap_or(application_colors);
                if colors.color_at(slot) == rgb {
                    return;
                }
                let interface = self.interface.get_or_insert_with(Default::default);
                interface.colors.get_or_insert(colors).set_color(slot, rgb);
                return;
            }
            ColorSlot::Indexed(index) => &mut self.palette[usize::from(index)],
        };
        *field = rgb;
    }

    pub fn preview_colors(&self) -> impl Iterator<Item = u32> + '_ {
        self.palette[1..6].iter().copied()
    }

    pub fn foreground_color(&self) -> u32 {
        self.foreground
    }
    pub fn palette_color(&self, index: usize) -> u32 {
        self.palette.get(index).copied().unwrap_or(self.foreground)
    }
    pub fn background_color(&self) -> u32 {
        self.background
    }
    pub fn selection(&self) -> (u32, u32) {
        (self.selection_background, self.selection_foreground)
    }
    pub fn cursor_text(&self) -> u32 {
        self.cursor_text
    }

    pub fn focus_color(&self, selector: &str) -> u32 {
        match selector {
            "foreground" => self.foreground,
            "accent" => self
                .interface
                .as_ref()
                .and_then(|ui| ui.colors.as_ref())
                .map_or(self.palette_color(4), |colors| colors.accent),
            name => {
                let names = [
                    "black",
                    "red",
                    "green",
                    "yellow",
                    "blue",
                    "magenta",
                    "cyan",
                    "white",
                    "brightBlack",
                    "brightRed",
                    "brightGreen",
                    "brightYellow",
                    "brightBlue",
                    "brightMagenta",
                    "brightCyan",
                    "brightWhite",
                ];
                self.palette_color(
                    names
                        .iter()
                        .position(|candidate| *candidate == name)
                        .unwrap_or(4),
                )
            }
        }
    }
}

pub fn parse_color(hex: &str) -> Option<u32> {
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    (hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

mod color_hex {
    use super::parse_color;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "Serde supplies a reference to the field"
    )]
    pub(super) fn serialize<S: Serializer>(rgb: &u32, out: S) -> Result<S::Ok, S::Error> {
        out.collect_str(&format_args!("#{rgb:06x}"))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<u32, D::Error> {
        let value = String::deserialize(input)?;
        parse_color(&value).ok_or_else(|| D::Error::custom("invalid theme color"))
    }
}

mod palette_hex {
    use super::parse_color;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use std::fmt::Write;

    pub(super) fn serialize<S: Serializer>(
        palette: &[u32; 256],
        out: S,
    ) -> Result<S::Ok, S::Error> {
        let mut text = String::with_capacity(256 * 7 - 1);
        for (index, rgb) in palette.iter().enumerate() {
            if index != 0 {
                text.push(' ');
            }
            write!(text, "{rgb:06x}").map_err(serde::ser::Error::custom)?;
        }
        out.serialize_str(&text)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<[u32; 256], D::Error> {
        let text = String::deserialize(input)?;
        let values = text
            .split_ascii_whitespace()
            .map(|rgb| parse_color(rgb).ok_or_else(|| D::Error::custom("invalid palette color")))
            .collect::<Result<Vec<_>, _>>()?;
        values
            .try_into()
            .map_err(|_| D::Error::custom("theme palette must contain 256 colors"))
    }
}

pub fn blend(a: u32, b: u32, weight: f32) -> u32 {
    let channel = |shift: usize| {
        let from = ((a >> shift) & 255) as f32;
        let to = ((b >> shift) & 255) as f32;
        (from + (to - from) * weight.clamp(0., 1.)).round() as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

pub fn theme_from_fields(
    name: &str,
    values: &BTreeMap<String, String>,
    interface: Option<appearance::Interface>,
    standard: [u32; 256],
) -> Result<Theme> {
    if let Some(interface) = &interface {
        interface.validate()?;
    }
    let bg = values
        .get("background")
        .map(String::as_str)
        .unwrap_or("000000");
    let fg = values
        .get("foreground")
        .map(String::as_str)
        .unwrap_or("ffffff");
    let luminance = |c: u32| {
        let channel = |shift: u32| {
            let s = ((c >> shift) & 255) as f32 / 255.;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    };
    let bg = parse_color(bg).context("invalid background")?;
    let fg = parse_color(fg).context("invalid foreground")?;
    let dark = luminance(bg) < luminance(fg);
    // Content-derived identifiers allow files with the same display name to coexist.
    let interface_bytes = interface
        .as_ref()
        .map(serde_json::to_vec)
        .transpose()?
        .unwrap_or_default();
    let digest = values
        .iter()
        .flat_map(|(k, v)| k.bytes().chain([0]).chain(v.bytes()))
        .chain(name.bytes())
        .chain(interface_bytes)
        .fold(0xcbf29ce484222325u64, |hash, b| {
            (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
    let palette = std::array::from_fn(|i| {
        values
            .get(&format!("palette-{i}"))
            .and_then(|value| parse_color(value))
            .unwrap_or(standard[i])
    });
    let field = |key: &str, default| {
        values
            .get(key)
            .and_then(|value| parse_color(value))
            .unwrap_or(default)
    };
    Ok(Theme {
        id: format!("imported-{digest:016x}"),
        name: name.to_owned(),
        dark,
        background: field("background", bg),
        foreground: field("foreground", fg),
        cursor: field("cursor-color", fg),
        cursor_text: field("cursor-text", bg),
        selection_background: field("selection-background", fg),
        selection_foreground: field("selection-foreground", bg),
        palette,
        interface,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Appearance, ColorEdit, ColorSlot, Theme, ThemePreferences, all, appearance,
        appearance::Interface, bundled, default_id, theme_from_fields,
    };
    use anyhow::{Context, Result};
    use serde_json::json;
    use std::{
        collections::{BTreeMap, HashSet},
        sync::Arc,
    };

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

    #[test]
    fn surface_tint_rounds_each_channel_and_clamps_weights() {
        assert_eq!(super::blend(0x104fba, 0x21f04d, 0.5), 0x19a084);
        assert_eq!(super::blend(0x104fba, 0x21f04d, -1.), 0x104fba);
        assert_eq!(super::blend(0x104fba, 0x21f04d, 2.), 0x21f04d);
    }

    #[test]
    fn catalog_matches_source_and_resolves_both_merino_defaults() -> Result<()> {
        let source: Vec<Theme> = serde_json::from_str(include_str!("../themes.json"))?;
        let mut ids = HashSet::new();
        assert_eq!(all().len(), 41);
        assert_eq!(source.len(), all().len());
        for (theme, expected) in all().iter().zip(source) {
            assert!(ids.insert(&theme.id));
            assert!(**theme == expected, "generated palette for {}", theme.id);
            assert!(Arc::ptr_eq(
                theme,
                bundled(&theme.id).context("unknown id")?
            ));
            let saved = serde_json::to_value(theme.as_ref())?;
            assert_eq!(
                saved["palette"]
                    .as_str()
                    .context("palette")?
                    .split_ascii_whitespace()
                    .count(),
                256
            );
            assert!(serde_json::from_value::<Theme>(saved)? == expected);
        }
        for dark in [true, false] {
            assert_eq!(
                bundled(default_id(dark))
                    .context("missing Merino theme")?
                    .dark,
                dark
            );
        }
        Ok(())
    }

    #[test]
    fn saved_themes_require_rgb_and_exactly_256_palette_colors() -> Result<()> {
        let valid = serde_json::to_value(all()[0].as_ref())?;
        for count in [255, 257] {
            let mut saved = valid.clone();
            saved["palette"] = json!("abcdef ".repeat(count));
            assert!(serde_json::from_value::<Theme>(saved).is_err());
        }
        for bad in ["#abc", "#12345678", "xyz000", "+12345"] {
            let mut saved = valid.clone();
            saved["cursorText"] = json!(bad);
            assert!(serde_json::from_value::<Theme>(saved).is_err());
            let mut saved = valid.clone();
            saved["palette"] = json!(format!("{}{bad}", "abcdef ".repeat(255)));
            assert!(serde_json::from_value::<Theme>(saved).is_err());
        }
        Ok(())
    }

    #[test]
    fn color_edit_identifiers_cover_terminal_palette_and_application_slots() -> Result<()> {
        for (value, slot) in [
            (json!("foreground"), ColorSlot::Foreground),
            (json!(42), ColorSlot::Indexed(42)),
            (
                json!("application_accent"),
                ColorSlot::Application(appearance::AppColor::Accent),
            ),
        ] {
            let edit: ColorEdit = serde_json::from_value(json!({
                "slot":value,"color":"#ed2487"
            }))?;
            assert_eq!(edit.color, 0xed2487);
            assert_eq!(edit.slot, slot);
            assert_eq!(serde_json::to_value(edit.slot)?, value);
        }
        Ok(())
    }

    #[test]
    fn application_color_edits_preserve_terminal_colors_and_saved_appearance() -> Result<()> {
        let mut theme = bundled(default_id(true))
            .context("Merino Dark")?
            .as_ref()
            .clone();
        let terminal = theme.colors();
        theme.interface = Some(appearance::Interface {
            pane_opacity: Some(35),
            ..Default::default()
        });
        let slot = ColorSlot::Application(appearance::AppColor::Accent);
        let colors = appearance::Colors::resolve(&theme, false, "classic");
        theme.set_color(slot, 0xed2487, colors);
        assert_eq!(theme.color_at(slot), 0xed2487);
        assert_eq!(theme.colors(), terminal);
        let saved = serde_json::to_value(&theme)?;
        assert_eq!(saved["interface"]["pane_opacity"], 35);
        assert_eq!(saved["interface"]["colors"]["accent"], "#ed2487");
        let loaded: Theme = serde_json::from_value(saved)?;
        assert_eq!(loaded.color_at(slot), 0xed2487);
        Ok(())
    }

    #[test]
    fn application_color_changes_preserve_automatic_mode_until_a_real_edit() -> Result<()> {
        let slot = ColorSlot::Application(appearance::AppColor::Accent);
        for (dark, tint, style) in [(true, false, "classic"), (false, true, "glass")] {
            let mut theme = bundled(default_id(dark))
                .context("Merino")?
                .as_ref()
                .clone();
            let colors = appearance::Colors::resolve(&theme, tint, style);
            theme.set_color(slot, colors.accent, colors);
            assert!(theme.interface.is_none());

            theme.interface = Some(appearance::Interface {
                pane_opacity: Some(35),
                ..Default::default()
            });
            let original = serde_json::to_value(&theme)?;
            theme.set_color(slot, colors.accent, colors);
            assert_eq!(serde_json::to_value(&theme)?, original);

            theme.set_color(slot, 0xed2487, colors);
            let mut expected = colors;
            expected.accent = 0xed2487;
            let saved = theme.interface.context("saved interface")?;
            assert!(saved.colors == Some(expected));
            assert_eq!(saved.pane_opacity, Some(35));
        }
        Ok(())
    }

    #[test]
    fn app_appearance_roundtrips_and_distinguishes_named_themes() -> Result<()> {
        let values = BTreeMap::from([
            ("background".into(), "1b0c17".into()),
            ("foreground".into(), "ffe6f2".into()),
        ]);
        let interface: Interface = serde_json::from_value(serde_json::json!({
            "style":"glass","window_opacity":80,"pane_opacity":60,
            "active_pane_border":"accent",
            "colors":{
                "background":"#1B0C17","panel":"#281321","field":"#341A2C",
                "text":"#FFE6F2","muted":"#B891A7","line":"#68304F",
                "selected":"#68304F","hover":"#452039","accent":"#E0218A"
            }
        }))?;
        let theme = theme_from_fields("Pink", &values, Some(interface.clone()), [0x123456; 256])?;
        assert_eq!(theme.id, "imported-3c33e2d593cd44c2");
        assert_eq!(theme.palette_color(255), 0x123456);
        let encoded = serde_json::to_vec(&theme)?;
        let decoded: Theme = serde_json::from_slice(&encoded)?;
        assert!(decoded == theme);
        assert_eq!(decoded.focus_color("accent"), 0xe0218a);
        assert_eq!(
            theme_from_fields("Pink", &values, Some(interface.clone()), [0; 256])?.id,
            theme.id
        );
        let opaque = Interface {
            window_opacity: Some(100),
            ..interface
        };
        assert_ne!(
            theme_from_fields("Pink", &values, Some(opaque), [0; 256])?.id,
            theme.id
        );
        Ok(())
    }
}
