//! Color conversions, WCAG contrast math, and human-readable metadata for every theme slot.
use crate::config::theme::ColorSlot;
use crate::config::theme::appearance::AppColor;
use anyhow::{Result, ensure};

pub(super) const TERMINAL_COLORS: [(ColorSlot, &str); 6] = [
    (ColorSlot::Foreground, "Foreground"),
    (ColorSlot::Background, "Background"),
    (ColorSlot::Cursor, "Cursor"),
    (ColorSlot::CursorText, "Cursor Text"),
    (ColorSlot::SelectionForeground, "Selected Text"),
    (ColorSlot::SelectionBackground, "Selection Background"),
];

pub(super) const ANSI_NAMES: [&str; 16] = [
    "Black",
    "Red",
    "Green",
    "Yellow",
    "Blue",
    "Magenta",
    "Cyan",
    "White",
    "Bright Black",
    "Bright Red",
    "Bright Green",
    "Bright Yellow",
    "Bright Blue",
    "Bright Magenta",
    "Bright Cyan",
    "Bright White",
];

pub(super) const ANSI_SHORT: [&str; 8] = [
    "Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White",
];

pub(super) struct SlotInfo {
    pub title: String,
    pub category: &'static str,
    pub description: String,
    pub contrast_against: (ColorSlot, &'static str),
}

pub(super) fn slot_info(slot: ColorSlot) -> SlotInfo {
    match slot {
        ColorSlot::Application(color) => {
            let (title, description, against, against_title) = match color {
                AppColor::Background => (
                    "Window Background",
                    "Surface behind the application workspace.",
                    AppColor::Text,
                    "Interface Text",
                ),
                AppColor::Panel => (
                    "Sidebar & Toolbar",
                    "Application navigation and toolbar panels.",
                    AppColor::Text,
                    "Interface Text",
                ),
                AppColor::Field => (
                    "Tabs & Fields",
                    "Tab wells, inputs, and field surfaces.",
                    AppColor::Text,
                    "Interface Text",
                ),
                AppColor::Text => (
                    "Interface Text",
                    "Primary text in the workspace, settings, and dialogs.",
                    AppColor::Panel,
                    "Sidebar & Toolbar",
                ),
                AppColor::Muted => (
                    "Secondary Text",
                    "Supporting labels and less prominent interface text.",
                    AppColor::Panel,
                    "Sidebar & Toolbar",
                ),
                AppColor::Line => (
                    "Separators",
                    "Dividers and borders between interface surfaces.",
                    AppColor::Panel,
                    "Sidebar & Toolbar",
                ),
                AppColor::Selected => (
                    "Interface Selection",
                    "Selected navigation items and controls.",
                    AppColor::Text,
                    "Interface Text",
                ),
                AppColor::Hover => (
                    "Hover",
                    "Surface fill beneath a hovered control.",
                    AppColor::Text,
                    "Interface Text",
                ),
                AppColor::Accent => (
                    "Accent",
                    "Primary interface accent and the accent focus ring.",
                    AppColor::Panel,
                    "Sidebar & Toolbar",
                ),
            };
            SlotInfo {
                title: title.into(),
                category: "Application",
                description: description.into(),
                contrast_against: (ColorSlot::Application(against), against_title),
            }
        }
        ColorSlot::Foreground => SlotInfo {
            title: "Foreground".into(),
            category: "Core",
            description: "Default text color for shells, command output, and plain prose.".into(),
            contrast_against: (ColorSlot::Background, "Background"),
        },
        ColorSlot::Background => SlotInfo {
            title: "Background".into(),
            category: "Core",
            description: "Main terminal surface behind text cells and pane padding.".into(),
            contrast_against: (ColorSlot::Foreground, "Foreground"),
        },
        ColorSlot::Cursor => SlotInfo {
            title: "Cursor".into(),
            category: "Core",
            description: "Caret block, bar, or underline color inside the focused pane.".into(),
            contrast_against: (ColorSlot::Background, "Background"),
        },
        ColorSlot::CursorText => SlotInfo {
            title: "Cursor Text".into(),
            category: "Core",
            description: "Character color painted on top of a filled block cursor.".into(),
            contrast_against: (ColorSlot::Cursor, "Cursor"),
        },
        ColorSlot::SelectionForeground => SlotInfo {
            title: "Selected Text".into(),
            category: "Core",
            description: "Foreground ink inside mouse or copy-mode text selections.".into(),
            contrast_against: (ColorSlot::SelectionBackground, "Selection Bg"),
        },
        ColorSlot::SelectionBackground => SlotInfo {
            title: "Selection Background".into(),
            category: "Core",
            description: "Highlight fill behind selected terminal text.".into(),
            contrast_against: (ColorSlot::SelectionForeground, "Selected Text"),
        },
        ColorSlot::Indexed(i) if i < 16 => {
            let (category, description) = match i {
                0 => (
                    "ANSI Normal",
                    "Dark surfaces, shadowed chrome, and inverted dark text.",
                ),
                1 => (
                    "ANSI Normal",
                    "Errors, failed checks, git deletions, and danger badges.",
                ),
                2 => (
                    "ANSI Normal",
                    "Success states, git additions, prompts, and executables.",
                ),
                3 => (
                    "ANSI Normal",
                    "Warnings, modified files, numbers, and search accents.",
                ),
                4 => (
                    "ANSI Normal",
                    "Directories, info labels, links, and function names.",
                ),
                5 => (
                    "ANSI Normal",
                    "Git branches, language keywords, and special tokens.",
                ),
                6 => (
                    "ANSI Normal",
                    "Symlinks, types, metadata, and secondary highlights.",
                ),
                7 => (
                    "ANSI Normal",
                    "Light foreground accents, status text, and muted prose.",
                ),
                8 => (
                    "ANSI Bright",
                    "Dimmed text, code comments, hints, and subtle borders.",
                ),
                9 => (
                    "ANSI Bright",
                    "Emphasized errors, critical alerts, and bold deletions.",
                ),
                10 => (
                    "ANSI Bright",
                    "Emphasized success, passing tests, and active prompts.",
                ),
                11 => (
                    "ANSI Bright",
                    "Highlighted warnings, strings, and attention markers.",
                ),
                12 => (
                    "ANSI Bright",
                    "Emphasized directories, URLs, and focused references.",
                ),
                13 => (
                    "ANSI Bright",
                    "Emphasized keywords, constants, and accent tags.",
                ),
                14 => (
                    "ANSI Bright",
                    "Emphasized types, escape sequences, and inline hints.",
                ),
                _ => (
                    "ANSI Bright",
                    "High-contrast bold white text and bright headings.",
                ),
            };
            SlotInfo {
                title: format!("ANSI {i} · {}", ANSI_NAMES[usize::from(i)]),
                category,
                description: description.into(),
                contrast_against: (ColorSlot::Background, "Background"),
            }
        }
        ColorSlot::Indexed(i) if i < 232 => {
            let n = i - 16;
            let r = n / 36;
            let g = (n / 6) % 6;
            let b = n % 6;
            SlotInfo {
                title: format!("Color {i} · Cube ({r}, {g}, {b})"),
                category: "256-Color Cube",
                description: format!(
                    "Entry in the 6×6×6 extended RGB cube (R={r}/5, G={g}/5, B={b}/5) used by 256-color TUI apps."
                ),
                contrast_against: (ColorSlot::Background, "Background"),
            }
        }
        ColorSlot::Indexed(i) => {
            let step = usize::from(i - 232) + 1;
            let pct = ((step as f32 / 24.0) * 100.0).round() as u8;
            SlotInfo {
                title: format!("Color {i} · Grayscale {step}/24"),
                category: "256-Color Gray",
                description: format!(
                    "Step {step} of 24 (~{pct}% brightness) in the extended grayscale ramp for subtle TUI shading."
                ),
                contrast_against: (ColorSlot::Background, "Background"),
            }
        }
    }
}

pub(super) fn parse_hex(input: &str) -> Result<u32> {
    let value = input.trim();
    let hex = value.strip_prefix('#').unwrap_or(value);
    ensure!(
        hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "Enter six hex digits, like #5c9cf5."
    );
    Ok(u32::from_str_radix(hex, 16)?)
}

pub(super) fn rgb_channels(rgb: u32) -> (u8, u8, u8) {
    (
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
    )
}

pub(super) fn from_channels(r: u8, g: u8, b: u8) -> u32 {
    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

/// Convert sRGB `0xRRGGBB` into `(hue [0..360), saturation [0..1], value [0..1])`.
/// When the color is achromatic (`max == min`), `fallback_hue` is preserved so the
/// hue slider doesn't jump to red while dragging through white, gray, or black.
pub(super) fn rgb_to_hsv(rgb: u32, fallback_hue: f32) -> (f32, f32, f32) {
    let (r, g, b) = rgb_channels(rgb);
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let hue = if delta <= 1e-6 {
        fallback_hue.rem_euclid(360.0)
    } else if (max - rf).abs() <= 1e-6 {
        (60.0 * ((gf - bf) / delta)).rem_euclid(360.0)
    } else if (max - gf).abs() <= 1e-6 {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };
    let sat = if max <= 1e-6 { 0.0 } else { delta / max };
    (hue, sat.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

/// Convert HSV `(hue [0..360), saturation [0..1], value [0..1])` to sRGB `0xRRGGBB`.
pub(super) fn hsv_to_rgb(hue: f32, sat: f32, val: f32) -> u32 {
    let h = hue.rem_euclid(360.0);
    let s = sat.clamp(0.0, 1.0);
    let v = val.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (rf, gf, bf) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    from_channels(
        ((rf + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((gf + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((bf + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

pub(super) fn rgb_to_hsl(rgb: u32) -> (u16, u8, u8) {
    let (h, s_v, v) = rgb_to_hsv(rgb, 0.0);
    let l = v * (1.0 - s_v / 2.0);
    let s = if l <= 1e-6 || (1.0 - l) <= 1e-6 {
        0.0
    } else {
        (v - l) / l.min(1.0 - l)
    };
    (
        (h.round() as u16) % 360,
        (s * 100.0).round().clamp(0.0, 100.0) as u8,
        (l * 100.0).round().clamp(0.0, 100.0) as u8,
    )
}

pub(super) fn relative_luminance(rgb: u32) -> f32 {
    let linear = |channel: u8| {
        let s = f32::from(channel) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = rgb_channels(rgb);
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

pub(super) fn contrast_ratio(a: u32, b: u32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

pub(super) fn contrast_badge(ratio: f32, dark_ui: bool) -> (&'static str, u32) {
    if ratio >= 7.0 {
        ("AAA", if dark_ui { 0x6dd58c } else { 0x16794b })
    } else if ratio >= 4.5 {
        ("AA", if dark_ui { 0x7ab8ff } else { 0x1c65b8 })
    } else if ratio >= 3.0 {
        ("AA Large", if dark_ui { 0xf0c164 } else { 0x9c6500 })
    } else {
        ("Low", if dark_ui { 0xff8a80 } else { 0xb72b25 })
    }
}

pub(super) fn is_light_color(rgb: u32) -> bool {
    relative_luminance(rgb) > 0.42
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_rgb_round_trip_preserves_colors_and_achromatic_hue() {
        for sample in [
            0x000000, 0xffffff, 0xff0000, 0x00ff00, 0x0000ff, 0xffff00, 0x00ffff, 0xff00ff,
            0x5c9cf5, 0x222226, 0xf7b955, 0x808080,
        ] {
            let (h, s, v) = rgb_to_hsv(sample, 210.0);
            assert_eq!(hsv_to_rgb(h, s, v), sample, "sample #{sample:06x}");
        }
        assert_eq!(rgb_to_hsv(0x000000, 210.0).0, 210.0);
        assert_eq!(rgb_to_hsv(0x888888, 135.0).0, 135.0);
    }

    #[test]
    fn contrast_ratio_matches_wcag_reference_endpoints() {
        let bw = contrast_ratio(0xffffff, 0x000000);
        assert!((bw - 21.0).abs() < 0.01);
        assert_eq!(contrast_badge(bw, true).0, "AAA");
        assert!((contrast_ratio(0x336699, 0x336699) - 1.0).abs() < 0.001);
        assert_eq!(contrast_badge(1.5, true).0, "Low");
    }

    #[test]
    fn every_slot_has_descriptive_metadata() {
        for color in AppColor::ALL {
            let info = slot_info(ColorSlot::Application(color));
            assert!(!info.title.is_empty() && !info.description.is_empty());
        }
        for (slot, _) in TERMINAL_COLORS {
            let info = slot_info(slot);
            assert!(!info.title.is_empty() && !info.description.is_empty());
        }
        for i in 0..=255u8 {
            let info = slot_info(ColorSlot::Indexed(i));
            assert!(!info.title.is_empty() && !info.description.is_empty());
        }
    }
}
