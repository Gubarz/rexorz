use gpui::BorrowAppContext;
use rex_config::options::terminal::FONT_STYLE;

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
    prefs
        .terminal
        .font_family
        .as_deref()
        .unwrap_or(default_family)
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
    use super::{FONT_STYLE, MONOSPACE, font_styles, has_missing_styles, style_for};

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
}
