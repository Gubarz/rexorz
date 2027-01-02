use super::{Change, Preferences};
use anyhow::Result;
use rex_config::options::{Field, Spec};
use serde::Deserialize;
use serde_json::{Value, json};

impl Preferences {
    pub(crate) fn setting(&self, spec: &Spec) -> Value {
        let Some(field) = spec.field else {
            return self.value(spec.id);
        };
        match field {
            Field::PaddingX => self.padding_x.into(),
            Field::PaddingY => self.padding_y.into(),
            Field::ExtendedLight => self.extended_light_palette.into(),
            Field::ExtendedDark => self.extended_dark_palette.into(),
            Field::FocusFollowsMouse => self.focus_follows_mouse.into(),
            Field::Appearance => json!(self.appearance),
            Field::ToolbarLayout => json!(self.toolbar_layout),
            Field::LightTheme => self.theme(false).unwrap_or("merino-light").into(),
            Field::DarkTheme => self.theme(true).unwrap_or("merino-dark").into(),
            Field::FontFamily => self.font_family.clone().unwrap_or_default().into(),
            Field::FontSize => json!(self.font_size),
            Field::CursorBlink => json!(self.cursor_blink),
            Field::CursorInterval => self.cursor_interval_ms.into(),
            Field::CursorShape => json!(self.cursor_shape),
            Field::ForceCursorShape => self.force_cursor_shape.into(),
            Field::MinimizedCorner => json!(self.minimized_corner),
            Field::InactivePaneButtons => self.inactive_pane_buttons.into(),
            Field::KeybindPreset => json!(self.keybind_preset),
            Field::ServerReleaseChannel => json!(self.server_release_channel),
            Field::SidebarVisible => self.sidebar_visible.into(),
            Field::SidebarWidth => self.sidebar_width.into(),
            Field::PluginSidebarWidth => self.plugin_sidebar_width.into(),
        }
    }
}

impl Change {
    pub(crate) fn from_setting(
        spec: &Spec,
        value: &Value,
        system: gpui::WindowAppearance,
    ) -> Result<Self> {
        spec.validate(value)?;
        let Some(field) = spec.field else {
            return Ok(Self::Option(spec.id, value.clone()));
        };
        Ok(match field {
            Field::PaddingX | Field::PaddingY => Self::Padding {
                vertical: field == Field::PaddingY,
                points: u16::deserialize(value)?,
            },
            Field::ExtendedLight | Field::ExtendedDark => Self::ExtendedPalette {
                dark: field == Field::ExtendedDark,
                enabled: bool::deserialize(value)?,
            },
            Field::FocusFollowsMouse => Self::FocusFollowsMouse(bool::deserialize(value)?),
            Field::Appearance => Self::Appearance(Deserialize::deserialize(value)?, system),
            Field::ToolbarLayout => Self::ToolbarLayout(Deserialize::deserialize(value)?),
            Field::LightTheme | Field::DarkTheme => Self::Theme {
                dark: field == Field::DarkTheme,
                name: String::deserialize(value)?,
            },
            Field::FontFamily => {
                let family = <&str>::deserialize(value)?.trim();
                Self::FontFamily((!family.is_empty()).then(|| family.to_owned()))
            }
            Field::FontSize => Self::FontSize(f32::deserialize(value)?),
            Field::CursorBlink => Self::CursorBlink(Deserialize::deserialize(value)?),
            Field::CursorInterval => Self::CursorInterval(u64::deserialize(value)?),
            Field::CursorShape => Self::CursorShape(Deserialize::deserialize(value)?),
            Field::ForceCursorShape => Self::ForceCursorShape(bool::deserialize(value)?),
            Field::MinimizedCorner => Self::MinimizedCorner(Deserialize::deserialize(value)?),
            Field::InactivePaneButtons => Self::InactivePaneButtons(bool::deserialize(value)?),
            Field::KeybindPreset => Self::KeybindPreset(Deserialize::deserialize(value)?),
            Field::ServerReleaseChannel => {
                Self::ServerReleaseChannel(Deserialize::deserialize(value)?)
            }
            Field::SidebarVisible => Self::SidebarVisible(bool::deserialize(value)?),
            Field::SidebarWidth => Self::SidebarWidth(u16::deserialize(value)?),
            Field::PluginSidebarWidth => Self::PluginSidebarWidth(u16::deserialize(value)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, Preferences, Result, Value, json};
    use rex_config::options::{FIELDS, find};

    #[test]
    fn every_field_round_trips_its_current_value_through_existing_changes() -> Result<()> {
        let system = gpui::WindowAppearance::Light;
        let prefs = Preferences::default();
        let object = serde_json::to_value(&prefs)?.as_object().unwrap().clone();
        for spec in FIELDS {
            let value = prefs.setting(spec);
            assert_eq!(value, spec.default_value(), "{}", spec.id);
            let restored = Preferences::apply(
                &mut object.clone(),
                Change::from_setting(spec, &value, system)?,
            )?;
            assert_eq!(restored.setting(spec), value, "{}", spec.id);
            assert!(
                Change::from_setting(spec, &Value::Null, system).is_err(),
                "{}",
                spec.id
            );
        }
        Ok(())
    }

    #[test]
    fn field_ids_cannot_be_written_as_generic_options() -> Result<()> {
        let id = "client.setting.interface.window.sidebar_width";
        let mut object = json!({"options":{(id):"unknown legacy data"}})
            .as_object()
            .unwrap()
            .clone();
        let prefs = Preferences::decode(&object)?;
        assert_eq!(prefs.options[id], "unknown legacy data");
        assert_eq!(prefs.setting(find(id).unwrap()), 172);
        assert!(Preferences::apply(&mut object, Change::Option(id, json!(321))).is_err());
        Ok(())
    }

    #[test]
    fn numeric_and_enum_settings_enforce_their_declared_wire_values() -> Result<()> {
        let system = gpui::WindowAppearance::Light;
        let size = find("client.setting.terminal.typography.size").unwrap();
        assert_eq!(size.schema()["properties"]["value"]["type"], "number");
        assert!(
            matches!(Change::from_setting(size, &json!(13.5), system)?, Change::FontSize(value) if value == 13.5)
        );
        for value in [json!(5.5), json!(96.5), json!("14")] {
            assert!(Change::from_setting(size, &value, system).is_err());
        }
        let layout = find("client.setting.interface.toolbar.layout").unwrap();
        assert!(Change::from_setting(layout, &json!("sideways"), system).is_err());
        assert!(matches!(
            Change::from_setting(layout, &json!("left"), system)?,
            Change::ToolbarLayout(super::super::ToolbarLayout::Left)
        ));
        let width = find("client.setting.interface.window.sidebar_width").unwrap();
        assert!(Change::from_setting(width, &json!(127), system).is_err());
        assert!(Change::from_setting(width, &json!(521), system).is_err());
        Ok(())
    }
}
