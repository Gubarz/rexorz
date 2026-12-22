use super::{Kind::*, Spec};
use gpui::BorrowAppContext;

macro_rules! terminal_settings {
    ($($name:ident, $id:literal, $title:literal, $kind:expr;)*) => {
        $(pub(crate) const $name: &str = $id;)*
        pub(crate) const SPECS: &[Spec] = &[$(Spec::new($name, $title, $kind)),*];
    };
}

terminal_settings! {
    FONT_BOLD, "client.setting.terminal.typography.bold_face", "Bold Font Face", Text("Automatic");
    FONT_ITALIC, "client.setting.terminal.typography.italic_face", "Italic Font Face", Text("Automatic");
    FONT_BOLD_ITALIC, "client.setting.terminal.typography.bold_italic_face", "Bold Italic Font Face", Text("Automatic");
    FONT_STYLE, "client.setting.terminal.typography.style", "Terminal Font Style", Text("Regular");
    LINE_HEIGHT, "client.setting.terminal.typography.line_height", "Line Height", Text("0");
    CHARACTER_SPACING, "client.setting.terminal.advanced_fonts.character_spacing", "Character Spacing", Text("0");
    LIGATURES, "client.setting.terminal.advanced_fonts.ligatures", "Terminal Font Ligatures", Bool(false);
    BOLD_ITALIC, "client.setting.terminal.advanced_fonts.bold_italic", "Render Bold and Italic", Choice(&["both","boldOnly","italicOnly","neither"],"both");
    SYNTHESIZE, "client.setting.terminal.advanced_fonts.synthesize", "Force Bold and Italic Styles", Bool(false);
    SMOOTHING, "client.setting.terminal.advanced_fonts.smoothing", "Terminal Font Smoothing", Bool(true);
    FALLBACK_FONTS, "client.setting.terminal.advanced_fonts.fallback_fonts", "Fallback Fonts", Strings(&[]);
    CONTRAST, "client.setting.terminal.colors.contrast", "Improve Text Contrast", Bool(false);
    BOLD_BRIGHT, "client.setting.terminal.colors.bold_bright", "Bold Text Uses Bright Colors", Choice(&["off", "always", "light_themes", "dark_themes"], "off");
    PALETTE, "client.setting.terminal.colors.palette", "Force Theme Palette for Text", Bool(false);
    DISPLAY_P3, "client.setting.terminal.colors.display_p3", "Use Display P3 Color Space", Bool(false);
    CURSOR_THICKNESS, "client.setting.terminal.cursor.thickness", "Cursor Thickness (pixels)", Choice(&["0.5", "1", "1.5", "2", "2.5", "3"], "1");
    CURSOR_ROUNDED, "client.setting.terminal.cursor.rounded", "Rounded Cursor Corners", Bool(false);
    CURSOR_SMOOTH, "client.setting.terminal.cursor.smooth", "Smooth Cursor Movement", Bool(false);
    CURSOR_SHADERS, "client.setting.terminal.cursor.shaders", "Cursor Shaders", Bool(false);
    SHADER, "client.setting.terminal.cursor.shader", "Cursor Shader", Choice(&["warp","sweep","comet","blaze","blazeTapered","blazeNoTrail","rainbow","gradient","frozen"],"warp");
    SEQUENCE_HINTS, "client.setting.terminal.keyboard.sequence_hints", "Show Key Sequence Hints", Bool(true);
    OPTION, "client.setting.terminal.keyboard.option", "Option Key", Choice(&["alt","leftAlt","rightAlt","characters"],"alt");
    SMOOTH_SCROLL, "client.setting.terminal.scrolling.smooth", "Smooth Scrolling", Bool(false);
    SHOW_SCROLLBAR, "client.setting.terminal.scrolling.show_scrollbar", "Show Terminal Scrollbar", Bool(true);
    CTRL_SCROLL_FONT, "client.setting.terminal.scrolling.ctrl_scroll_font", "Ctrl+Scroll Changes Font Size", Bool(true);
    SMOOTH_RESIZE, "client.setting.terminal.resizing.smooth", "Smooth Terminal Resizing", Bool(false);
    COPY_ON_SELECT, "client.setting.terminal.selection.copy_on_select", "Copy on Selection", Bool(true);
    CLIPBOARD_READ, "client.setting.terminal.permissions.clipboard_read", "Clipboard Read Access", Choice(&["ask", "allow", "deny"], "ask");
    MIDDLE_PASTE, "client.setting.terminal.selection.middle_click", "Middle Click Paste", Choice(&["off", "primary", "clipboard"], if cfg!(target_os = "linux") { "primary" } else { "clipboard" });
    TRIM_PASTE, "client.setting.terminal.selection.trim_trailing_whitespace", "Trim Trailing Whitespace When Pasting", Bool(true);
    WARN_BEFORE_PASTING, "client.setting.terminal.selection.warn_before_pasting", "Warn Before Pasting", Bool(true);
    COPY_ANIMATION, "client.setting.terminal.selection.play_animation_on_copy", "Play Animation on Copy", Bool(false);
    KEEP_CELL_FG, "client.setting.terminal.selection.keep_cell_foreground", "Keep Cell Foreground", Bool(false);
    SELECTION_FG, "client.setting.terminal.selection.foreground", "Selection Foreground", Color("");
    KEEP_CELL_BG, "client.setting.terminal.selection.keep_cell_background", "Keep Cell Background", Bool(false);
    SELECTION_BG, "client.setting.terminal.selection.background", "Selection Background", Color("");
    SELECTION_CORNERS, "client.setting.terminal.selection.corners", "Rounded Selection Corners", Bool(false);
    PREFER_GENERATED, "client.setting.terminal.titles.prefer_generated", "Prefer Generated Titles", Bool(false);
    DEFAULT_FOLDER, "client.setting.terminal.new_sessions.default_folder", "Default Folder", Text("");
    UPLOAD_CONCURRENCY, "client.setting.terminal.uploads.concurrency", "Files to Upload at Once", Integer(1,16,4);
    COMPOSE_TERMINAL_FONT, "client.setting.terminal.compose_input.use_terminal_font", "Use Terminal Font in Compose Input", Bool(true);
    COMPOSE_SEND, "client.setting.terminal.compose_input.send_with", "Send Composed Input With", Choice(&["ctrlEnter","enter"],"ctrlEnter");
    SHELL_PROFILES, "client.setting.terminal.shell.profiles", "Shell Profiles (Name = Command)", Strings(&[]);
    STARTUP_COMMAND, "client.setting.terminal.shell.command", "Startup Command", Strings(&[]);
    ANCHOR, "client.setting.developer.experimental.terminal_anchor", "Terminal Anchoring", Choice(&["top","bottom"],"top");
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum SelectionColor {
    Cell,
    Theme,
    Custom(u32),
}

impl SelectionColor {
    pub(crate) fn read(prefs: &crate::Preferences, keep: &str, color: &str) -> Self {
        if prefs.flag(keep) {
            return Self::Cell;
        }
        u32::from_str_radix(prefs.text(color).trim_start_matches('#'), 16)
            .map_or(Self::Theme, Self::Custom)
    }

    pub(crate) fn override_for(self, theme: u32) -> Option<u32> {
        match self {
            Self::Cell => None,
            Self::Theme => Some(theme),
            Self::Custom(value) => Some(value),
        }
    }
}

/// Ghostty cell adjustments accept either signed pixels or a percentage of
/// the unmodified cell dimension.
pub(crate) fn adjustment(value: &str, base: f32) -> anyhow::Result<f32> {
    let value = value.trim();
    let (number, percent) = value
        .strip_suffix('%')
        .map_or((value, false), |n| (n, true));
    let amount: f32 = number.parse().map_err(|_| {
        anyhow::anyhow!("Enter a pixel adjustment or a percentage, such as 2 or -10%")
    })?;
    anyhow::ensure!(
        amount.is_finite() && (-1000.0..=1000.0).contains(&amount),
        "Adjustment must be between -1000 and 1000"
    );
    Ok(if percent {
        base * amount / 100.0
    } else {
        amount
    })
}

pub(crate) fn validate_text(id: &str, value: &str) -> anyhow::Result<()> {
    if matches!(id, LINE_HEIGHT | CHARACTER_SPACING) {
        adjustment(value, 1.0)?;
    }
    Ok(())
}

struct Face {
    family: String,
    style: String,
    weight: f32,
    slant: gpui::FontStyle,
}

static FACES: std::sync::OnceLock<Vec<Face>> = std::sync::OnceLock::new();

pub(crate) const MONOSPACE: &str = "IBM Plex Mono";
pub(crate) const SYMBOLS: &str = "Symbols Nerd Font Mono";
pub(crate) const TERMINAL_SYMBOLS: &str = "Rexorz Terminal Symbols";

fn faces() -> impl Iterator<Item = &'static Face> {
    use gpui::FontStyle::{Italic, Normal};

    static BUNDLED: std::sync::OnceLock<[Face; 4]> = std::sync::OnceLock::new();
    BUNDLED
        .get_or_init(|| {
            [
                ("Regular", 400., Normal),
                ("Bold", 700., Normal),
                ("Italic", 400., Italic),
                ("Bold Italic", 700., Italic),
            ]
            .map(|(style, weight, slant)| Face {
                family: MONOSPACE.into(),
                style: style.into(),
                weight,
                slant,
            })
        })
        .iter()
        .chain(FACES.get().into_iter().flatten())
}

pub(crate) fn ensure_faces() {
    FACES.get_or_init(load_faces);
}

pub(crate) fn load_in_background(cx: &mut gpui::App) {
    cx.spawn(async |cx| {
        cx.background_executor()
            .spawn(async { ensure_faces() })
            .await;
        let _ = cx.update(|cx| {
            cx.update_global::<crate::Preferences, _>(|_, _| ());
        });
    })
    .detach();
}

fn load_faces() -> Vec<Face> {
    let Ok(output) = std::process::Command::new("fc-list")
        .args([
            "--format",
            "%{family[0]}\t%{style[0]}\t%{weight}\t%{slant}\n",
        ])
        .output()
    else {
        return vec![];
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let family = fields.next()?.to_owned();
            let style = fields.next()?.to_owned();
            let weight = match fields.next()?.parse::<i32>().ok()? {
                0..=20 => 100.,
                21..=45 => 200.,
                46..=52 => 300.,
                53..=69 => 350.,
                70..=77 => 380.,
                78..=89 => 400.,
                90..=139 => 500.,
                140..=189 => 600.,
                190..=202 => 700.,
                203..=207 => 800.,
                _ => 900.,
            };
            let slant = match fields.next()? {
                "100" => gpui::FontStyle::Italic,
                "110" => gpui::FontStyle::Oblique,
                _ => gpui::FontStyle::Normal,
            };
            Some(Face {
                family,
                style,
                weight,
                slant,
            })
        })
        .collect()
}

pub(crate) fn selected_family(prefs: &crate::Preferences) -> &str {
    let default_family = if faces().any(|face| face.family == "Menlo") {
        "Menlo"
    } else {
        MONOSPACE
    };
    prefs.font_family.as_deref().unwrap_or(default_family)
}

pub(crate) fn has_missing_styles(prefs: &crate::Preferences) -> bool {
    let family = selected_family(prefs);
    let mut bold = false;
    let mut italic = false;
    for face in faces().filter(|face| face.family.eq_ignore_ascii_case(family)) {
        bold |= face.weight >= 600.;
        italic |= face.slant != gpui::FontStyle::Normal;
    }
    !bold || !italic
}

pub(crate) const FONT_FACES: [&str; 4] = [FONT_STYLE, FONT_BOLD, FONT_ITALIC, FONT_BOLD_ITALIC];

pub(crate) fn font_styles(prefs: &crate::Preferences, id: &str) -> Vec<String> {
    let family = selected_family(prefs);
    let mut values = faces()
        .filter(|face| face.family.eq_ignore_ascii_case(family))
        .map(|face| face.style.clone())
        .collect::<Vec<_>>();
    values.sort();
    values.dedup();
    if !values.iter().any(|s| s == "Regular") {
        values.insert(0, "Regular".into());
    }
    if id != FONT_STYLE {
        values.insert(0, "Automatic".into());
    }
    values
}

pub(crate) fn style_for(family: &str, style: &str) -> Option<(gpui::FontWeight, gpui::FontStyle)> {
    faces()
        .find(|face| face.family.eq_ignore_ascii_case(family) && face.style == style)
        .map(|face| (gpui::FontWeight(face.weight), face.slant))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_family_has_all_four_styles() -> anyhow::Result<()> {
        let prefs: crate::Preferences =
            serde_json::from_value(serde_json::json!({ "font_family": MONOSPACE }))?;
        assert!(!has_missing_styles(&prefs));
        let styles = font_styles(&prefs, FONT_STYLE);
        for name in ["Bold", "Bold Italic", "Italic", "Regular"] {
            assert!(styles.iter().any(|style| style == name));
        }
        assert_eq!(
            style_for(MONOSPACE, "Bold Italic"),
            Some((gpui::FontWeight::BOLD, gpui::FontStyle::Italic))
        );
        Ok(())
    }

    #[test]
    fn signed_cell_adjustments_accept_percent_and_pixels() {
        assert_eq!(adjustment("10%", 20.).unwrap(), 2.);
        assert_eq!(adjustment("-2.5", 20.).unwrap(), -2.5);
        for value in ["NaN", "-inf", "1em", "20000%", ""] {
            assert!(validate_text(LINE_HEIGHT, value).is_err());
        }
    }
}
