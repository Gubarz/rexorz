use crate::config::preferences::Preferences;
use gpui::{App, Window, WindowAppearance};
use rex_api::connection::{TerminalTheme, ThemeScheme};
use rex_config::theme::{Appearance, ColorSlot, Theme};

pub(crate) mod appearance;
pub(crate) mod import;

pub(crate) const SET_COLOR: &str = rex_commands::Builtin::ThemeSetColor.id();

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

fn standard_palette() -> [u32; 256] {
    ghostty_vt::style::Palette::default()
        .0
        .map(|rgb| u32::from_be_bytes([0, rgb.r, rgb.g, rgb.b]))
}

pub(crate) fn editable_copy(theme: &Theme) -> Theme {
    let mut draft = theme.clone();
    if !draft.id.starts_with("imported-") {
        draft.id = format!("imported-{}", uuid::Uuid::new_v4());
        draft.name.push_str(" Custom");
    }
    draft
}

pub(crate) fn wire(theme: &Theme, extended: bool) -> TerminalTheme {
    let palette = standard_palette()
        .into_iter()
        .enumerate()
        .map(|(i, standard)| {
            let color = if extended || i < 16 {
                theme.palette_color(i)
            } else {
                standard
            };
            format!("{i}=#{color:06x}")
        })
        .collect();
    TerminalTheme {
        foreground: format!("#{:06x}", theme.foreground_color()),
        background: format!("#{:06x}", theme.background_color()),
        cursor: format!("#{:06x}", theme.color_at(ColorSlot::Cursor)),
        scheme: if theme.dark {
            ThemeScheme::Dark
        } else {
            ThemeScheme::Light
        },
        palette,
    }
}

#[cfg(test)]
mod tests {
    use super::wire;
    use rex_config::theme::all;

    #[test]
    fn disabling_extended_colors_preserves_the_base_palette_for_both_appearances() {
        for id in ["merino-dark", "merino-light"] {
            let theme = all().iter().find(|t| t.id == id).unwrap();
            let extended = wire(theme, true);
            let basic = wire(theme, false);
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
            let colors = wire(theme, true);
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
