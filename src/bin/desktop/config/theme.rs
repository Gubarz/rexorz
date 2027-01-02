use crate::config::preferences::Preferences;
use gpui::{App, Window, WindowAppearance};
use rex_api::connection::{TerminalTheme, ThemeScheme};
use rex_config::theme::{Appearance, default_id};
use serde::{Deserialize, Serialize};
pub(crate) mod appearance;
pub(crate) mod import;
use serde_json::{Value, json};
use std::sync::OnceLock;

// Source colors from the Mac build 2061 theme catalog. Entries 16–255 of
// each wide-gamut palette are converted to sRGB for the Rex control API.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Theme {
    pub id: String,
    pub name: String,
    pub dark: bool,
    #[serde(with = "color_hex")]
    pub background: u32,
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

pub(crate) const SET_COLOR: &str = rex_commands::Builtin::ThemeSetColor.id();

#[derive(Deserialize)]
pub(crate) struct ColorEdit {
    pub(crate) slot: ColorSlot,
    #[serde(with = "color_hex")]
    pub(crate) color: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ColorSlot {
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

pub(crate) fn all() -> &'static [std::sync::Arc<Theme>] {
    static CATALOG: OnceLock<Vec<std::sync::Arc<Theme>>> = OnceLock::new();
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
                std::sync::Arc::new(Theme {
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

pub(crate) fn available() -> Vec<std::sync::Arc<Theme>> {
    import::available()
}

pub(crate) fn system_dark(window: WindowAppearance) -> bool {
    matches!(
        window,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

pub(crate) fn current(window: &Window, cx: &App) -> std::sync::Arc<Theme> {
    let prefs = cx.global::<Preferences>();
    let appearance = if prefs.flag(rex_config::options::appearance::SYSTEM_INACTIVE)
        && !window.is_window_active()
    {
        Appearance::System
    } else {
        prefs.themes.appearance
    };
    let dark = appearance.is_dark(system_dark(window.appearance()));
    import::selected(prefs.themes.theme(dark), dark)
}

impl Theme {
    pub(crate) fn colors(&self) -> Value {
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

    fn fallback(dark: bool) -> Self {
        let (name, background, foreground) = if dark {
            ("Merino Dark", 0x202124, 0xe8eaed)
        } else {
            ("Merino Light", 0xf5f5f5, 0x202124)
        };
        let palette = ghostty_vt::style::Palette::default()
            .0
            .map(|rgb| u32::from_be_bytes([0, rgb.r, rgb.g, rgb.b]));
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

    pub(crate) fn editable_copy(&self) -> Self {
        let mut draft = self.clone();
        if !draft.id.starts_with("imported-") {
            draft.id = format!("imported-{}", uuid::Uuid::new_v4());
            draft.name.push_str(" Custom");
        }
        draft
    }

    pub(crate) fn color_at(&self, slot: ColorSlot) -> u32 {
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

    pub(crate) fn set_color(
        &mut self,
        slot: ColorSlot,
        rgb: u32,
        application_colors: appearance::Colors,
    ) {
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

    pub(crate) fn preview_colors(&self) -> impl Iterator<Item = u32> + '_ {
        self.palette[1..6].iter().copied()
    }

    pub fn wire(&self, extended: bool) -> TerminalTheme {
        let standard = ghostty_vt::style::Palette::default();
        let palette: Vec<_> = self
            .palette
            .iter()
            .enumerate()
            .map(|(i, color)| {
                if extended || i < 16 {
                    format!("{i}=#{color:06x}")
                } else {
                    let rgb = standard.0[i];
                    format!("{i}=#{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b)
                }
            })
            .collect();
        TerminalTheme {
            foreground: format!("#{:06x}", self.foreground),
            background: format!("#{:06x}", self.background),
            cursor: format!("#{:06x}", self.cursor),
            scheme: if self.dark {
                ThemeScheme::Dark
            } else {
                ThemeScheme::Light
            },
            palette,
        }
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

    pub(crate) fn focus_color(&self, selector: &str) -> u32 {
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

fn parse_color(hex: &str) -> Option<u32> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_edit_identifiers_cover_terminal_palette_and_application_slots() {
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
            }))
            .unwrap();
            assert_eq!(edit.slot, slot);
            assert_eq!(serde_json::to_value(edit.slot).unwrap(), value);
        }
    }

    #[test]
    fn application_color_edits_preserve_terminal_colors_and_saved_appearance() {
        let mut theme = Theme::fallback(true);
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
        let saved = serde_json::to_value(&theme).unwrap();
        assert_eq!(saved["interface"]["pane_opacity"], 35);
        assert_eq!(saved["interface"]["colors"]["accent"], "#ed2487");
        let loaded: Theme = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded.color_at(slot), 0xed2487);
    }

    #[test]
    fn application_color_changes_preserve_automatic_mode_until_a_real_edit() {
        let slot = ColorSlot::Application(appearance::AppColor::Accent);
        for (dark, tint, style) in [(true, false, "classic"), (false, true, "glass")] {
            let mut theme = Theme::fallback(dark);
            let colors = appearance::Colors::resolve(&theme, tint, style);
            theme.set_color(slot, colors.accent, colors);
            assert!(theme.interface.is_none());

            theme.interface = Some(appearance::Interface {
                pane_opacity: Some(35),
                ..Default::default()
            });
            let original = serde_json::to_value(&theme).unwrap();
            theme.set_color(slot, colors.accent, colors);
            assert_eq!(serde_json::to_value(&theme).unwrap(), original);

            theme.set_color(slot, 0xed2487, colors);
            let mut expected = colors;
            expected.accent = 0xed2487;
            assert!(theme.interface.as_ref().unwrap().colors == Some(expected));
            assert_eq!(theme.interface.as_ref().unwrap().pane_opacity, Some(35));
        }
    }
    #[test]
    fn disabling_extended_colors_preserves_the_base_palette_for_both_appearances() {
        for id in ["merino-dark", "merino-light"] {
            let theme = all().iter().find(|t| t.id == id).unwrap();
            let extended = theme.wire(true);
            let basic = theme.wire(false);
            let palette = &basic.palette;
            assert_eq!(&palette[..16], &extended.palette[..16]);
            for (index, value) in [
                (16, "000000"),
                (17, "00005f"),
                (123, "87ffff"),
                (231, "ffffff"),
                (232, "080808"),
                (255, "eeeeee"),
            ] {
                assert_eq!(palette[index], format!("{index}=#{value}"));
            }
            assert_ne!(palette[18], extended.palette[18]);
            assert_eq!(basic.background, extended.background);
        }
    }

    #[test]
    fn all_mac_palettes_have_unique_ids_and_valid_terminal_colors() {
        let mut ids = std::collections::HashSet::new();
        for theme in all() {
            assert!(ids.insert(&theme.id));
            let colors = theme.wire(true);
            let entries = &colors.palette;
            assert_eq!(entries.len(), 256);
            for entry in entries {
                ghostty_vt::style::Palette::parse_palette_entry(entry).unwrap();
            }
            assert_ne!(theme.selection().0, theme.selection().1);
            theme.cursor_text();
        }
        assert_eq!(ids.len(), 41);
    }
}
