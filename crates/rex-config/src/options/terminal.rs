use super::{
    Kind::{Bool, Choice, Color, Integer, Number, Strings, Text},
    Spec,
};

macro_rules! terminal_settings {
    ($($name:ident, $id:literal, $title:literal, $kind:expr;)*) => {
        $(pub const $name: &str = $id;)*
        pub(super) const SPECS: &[Spec] = &[$(Spec::new($name, $title, $kind)),*];
    };
}

terminal_settings! {
    FONT_BOLD, "client.setting.terminal.typography.bold_face", "Bold Font Face", Text("Automatic");
    FONT_ITALIC, "client.setting.terminal.typography.italic_face", "Italic Font Face", Text("Automatic");
    FONT_BOLD_ITALIC, "client.setting.terminal.typography.bold_italic_face", "Bold Italic Font Face", Text("Automatic");
    FONT_STYLE, "client.setting.terminal.typography.style", "Terminal Font Style", Text("Regular");
    LINE_HEIGHT, "client.setting.terminal.typography.line_height", "Line Height", Number(-1000., 1000., 0.);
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

pub const FONT_FACES: [&str; 4] = [FONT_STYLE, FONT_BOLD, FONT_ITALIC, FONT_BOLD_ITALIC];

#[derive(Clone, Copy, Debug)]
pub enum SelectionColor {
    Cell,
    Theme,
    Custom(u32),
}

impl SelectionColor {
    pub fn read(keep: bool, color: &str) -> Self {
        if keep {
            return Self::Cell;
        }
        u32::from_str_radix(color.trim_start_matches('#'), 16).map_or(Self::Theme, Self::Custom)
    }

    pub fn override_for(self, theme: u32) -> Option<u32> {
        match self {
            Self::Cell => None,
            Self::Theme => Some(theme),
            Self::Custom(value) => Some(value),
        }
    }
}

/// Ghostty cell adjustments accept either signed pixels or a percentage of
/// the unmodified cell dimension.
pub fn adjustment(value: &str, base: f32) -> anyhow::Result<f32> {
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

pub(super) fn validate_text(id: &str, value: &str) -> anyhow::Result<()> {
    if id == CHARACTER_SPACING {
        adjustment(value, 1.0)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{CHARACTER_SPACING, adjustment, validate_text};

    #[test]
    fn signed_cell_adjustments_accept_percent_and_pixels() {
        assert_eq!(adjustment("10%", 20.).unwrap(), 2.);
        assert_eq!(adjustment("-2.5", 20.).unwrap(), -2.5);
        for value in ["NaN", "-inf", "1em", "20000%", ""] {
            assert!(validate_text(CHARACTER_SPACING, value).is_err());
        }
    }
}
