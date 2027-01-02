use rex_config::options::appearance as opt;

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
    use super::{alpha, opacity, opt};
    use anyhow::Result;
    use rex_config::theme::appearance::Interface;
    use serde_json::Value;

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
