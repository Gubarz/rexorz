use super::{Change, MAX_PADDING, MAX_SIDEBAR_WIDTH, MIN_SIDEBAR_WIDTH, Preferences};
use crate::settings::options::{Kind, Spec};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    PaddingX,
    PaddingY,
    ExtendedLight,
    ExtendedDark,
    FocusFollowsMouse,
    Appearance,
    ToolbarLayout,
    LightTheme,
    DarkTheme,
    FontFamily,
    FontSize,
    CursorBlink,
    CursorInterval,
    CursorShape,
    ForceCursorShape,
    MinimizedCorner,
    InactivePaneButtons,
    KeybindPreset,
    ServerReleaseChannel,
    SidebarVisible,
    SidebarWidth,
    PluginSidebarWidth,
}

pub(crate) struct Setting {
    pub(crate) spec: Spec,
    field: Field,
}

macro_rules! settings {
    ($( $field:ident, $id:literal, $title:literal, $kind:expr; )*) => {
        const SETTINGS: &[Setting] = &[$(Setting {
            spec: Spec::new(concat!("client.setting.", $id), $title, $kind),
            field: Field::$field,
        }),*];
    };
}

settings! {
    PaddingX, "interface.pane_padding.horizontal", "Padding X", Kind::Integer(0, MAX_PADDING as i64, 10);
    PaddingY, "interface.pane_padding.vertical", "Padding Y", Kind::Integer(0, MAX_PADDING as i64, 6);
    ExtendedLight, "themes.light.extended_palette", "Use Extended Light Theme Palette", Kind::Bool(true);
    ExtendedDark, "themes.dark.extended_palette", "Use Extended Dark Theme Palette", Kind::Bool(true);
    FocusFollowsMouse, "interface.splits_focus.focus_follows_mouse", "Focus Follows Mouse", Kind::Bool(false);
    Appearance, "interface.appearance.scheme", "Color Scheme", Kind::Choice(&["auto", "light", "dark"], "auto");
    ToolbarLayout, "interface.toolbar.layout", "Toolbar Layout", Kind::Choice(&["top", "bottom", "left", "right"], "top");
    LightTheme, "themes.light.palette", "Light Theme", Kind::Text("merino-light");
    DarkTheme, "themes.dark.palette", "Dark Theme", Kind::Text("merino-dark");
    FontFamily, "terminal.typography.font", "Terminal Font", Kind::Text("");
    FontSize, "terminal.typography.size", "Terminal Font Size", Kind::Integer(6, 96, 12);
    CursorBlink, "terminal.cursor.blink", "Cursor Blink Speed", Kind::Choice(&["off", "slow", "normal", "fast", "custom"], "normal");
    CursorInterval, "terminal.cursor.interval", "Cursor Blink Interval", Kind::Integer(1, 60_000, 500);
    CursorShape, "terminal.cursor.style", "Cursor Style", Kind::Choice(&["block", "bar", "underline"], "block");
    ForceCursorShape, "terminal.cursor.force", "Force Cursor Style", Kind::Bool(false);
    MinimizedCorner, "interface.floating_windows.minimized_corner", "Minimized Floating Windows", Kind::Choice(&["top_left", "top_right", "bottom_left", "bottom_right"], "bottom_right");
    InactivePaneButtons, "interface.splits_focus.inactive_pane_buttons", "Show Buttons on Inactive Panes", Kind::Bool(true);
    KeybindPreset, "shortcuts.keybind_preset", "Keybind Preset", Kind::Choice(&["default", "tmux", "zellij"], "default");
    ServerReleaseChannel, "server.release_channel", "Release Channel", Kind::Choice(&["stable", "preview", "snapshot"], "preview");
    SidebarVisible, "interface.window.sidebar_visible", "Show Sidebar", Kind::Bool(false);
    SidebarWidth, "interface.window.sidebar_width", "Sidebar Width", Kind::Integer(MIN_SIDEBAR_WIDTH as i64, MAX_SIDEBAR_WIDTH as i64, 172);
    PluginSidebarWidth, "interface.window.plugin_sidebar_width", "Plugin Sidebar Width", Kind::Integer(MIN_SIDEBAR_WIDTH as i64, MAX_SIDEBAR_WIDTH as i64, 260);
}

pub(crate) fn all() -> impl Iterator<Item = &'static Setting> {
    SETTINGS.iter()
}

pub(crate) fn find(id: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.spec.id == id)
}

impl Setting {
    pub(crate) fn schema(&self) -> Value {
        let mut schema = self.spec.schema();
        if self.field == Field::FontSize {
            schema["properties"]["value"]["type"] = "number".into();
        }
        schema
    }

    pub(crate) fn value(&self, prefs: &Preferences) -> Value {
        match self.field {
            Field::PaddingX => prefs.padding_x.into(),
            Field::PaddingY => prefs.padding_y.into(),
            Field::ExtendedLight => prefs.extended_light_palette.into(),
            Field::ExtendedDark => prefs.extended_dark_palette.into(),
            Field::FocusFollowsMouse => prefs.focus_follows_mouse.into(),
            Field::Appearance => json!(prefs.appearance),
            Field::ToolbarLayout => json!(prefs.toolbar_layout),
            Field::LightTheme => prefs.theme(false).unwrap_or("merino-light").into(),
            Field::DarkTheme => prefs.theme(true).unwrap_or("merino-dark").into(),
            Field::FontFamily => prefs.font_family.clone().unwrap_or_default().into(),
            Field::FontSize => json!(prefs.font_size),
            Field::CursorBlink => json!(prefs.cursor_blink),
            Field::CursorInterval => prefs.cursor_interval_ms.into(),
            Field::CursorShape => json!(prefs.cursor_shape),
            Field::ForceCursorShape => prefs.force_cursor_shape.into(),
            Field::MinimizedCorner => json!(prefs.minimized_corner),
            Field::InactivePaneButtons => prefs.inactive_pane_buttons.into(),
            Field::KeybindPreset => json!(prefs.keybind_preset),
            Field::ServerReleaseChannel => json!(prefs.server_release_channel),
            Field::SidebarVisible => prefs.sidebar_visible.into(),
            Field::SidebarWidth => prefs.sidebar_width.into(),
            Field::PluginSidebarWidth => prefs.plugin_sidebar_width.into(),
        }
    }

    #[expect(
        clippy::unwrap_used,
        reason = "The setting validates the JSON type and range before conversion"
    )]
    pub(crate) fn change(&self, value: &Value, system: gpui::WindowAppearance) -> Result<Change> {
        if let (Field::FontSize, Kind::Integer(min, max, _)) = (self.field, self.spec.kind) {
            ensure!(
                value.as_f64().is_some_and(
                    |number| number.is_finite() && (min as f64..=max as f64).contains(&number)
                ),
                "Enter a font size from {min} to {max}"
            );
        } else {
            self.spec.validate(value)?;
        }
        Ok(match self.field {
            Field::PaddingX | Field::PaddingY => Change::Padding {
                vertical: self.field == Field::PaddingY,
                points: value.as_u64().unwrap() as u16,
            },
            Field::ExtendedLight | Field::ExtendedDark => Change::ExtendedPalette {
                dark: self.field == Field::ExtendedDark,
                enabled: value.as_bool().unwrap(),
            },
            Field::FocusFollowsMouse => Change::FocusFollowsMouse(value.as_bool().unwrap()),
            Field::Appearance => Change::Appearance(serde_json::from_value(value.clone())?, system),
            Field::ToolbarLayout => Change::ToolbarLayout(serde_json::from_value(value.clone())?),
            Field::LightTheme | Field::DarkTheme => Change::Theme {
                dark: self.field == Field::DarkTheme,
                name: value.as_str().unwrap().to_owned(),
            },
            Field::FontFamily => {
                let family = value.as_str().unwrap().trim();
                Change::FontFamily((!family.is_empty()).then(|| family.to_owned()))
            }
            Field::FontSize => Change::FontSize(value.as_f64().unwrap() as f32),
            Field::CursorBlink => Change::CursorBlink(serde_json::from_value(value.clone())?),
            Field::CursorInterval => Change::CursorInterval(value.as_u64().unwrap()),
            Field::CursorShape => Change::CursorShape(serde_json::from_value(value.clone())?),
            Field::ForceCursorShape => Change::ForceCursorShape(value.as_bool().unwrap()),
            Field::MinimizedCorner => {
                Change::MinimizedCorner(serde_json::from_value(value.clone())?)
            }
            Field::InactivePaneButtons => Change::InactivePaneButtons(value.as_bool().unwrap()),
            Field::KeybindPreset => Change::KeybindPreset(serde_json::from_value(value.clone())?),
            Field::ServerReleaseChannel => {
                Change::ServerReleaseChannel(serde_json::from_value(value.clone())?)
            }
            Field::SidebarVisible => Change::SidebarVisible(value.as_bool().unwrap()),
            Field::SidebarWidth => Change::SidebarWidth(value.as_u64().unwrap() as u16),
            Field::PluginSidebarWidth => Change::PluginSidebarWidth(value.as_u64().unwrap() as u16),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_field_round_trips_its_current_value_through_existing_changes() -> Result<()> {
        let system = gpui::WindowAppearance::Light;
        let prefs = Preferences::default();
        let object = serde_json::to_value(&prefs)?.as_object().unwrap().clone();
        for setting in all() {
            let value = setting.value(&prefs);
            let restored =
                Preferences::apply(&mut object.clone(), setting.change(&value, system)?)?;
            assert_eq!(setting.value(&restored), value, "{}", setting.spec.id);
            assert!(
                setting.change(&Value::Null, system).is_err(),
                "{}",
                setting.spec.id
            );
        }
        Ok(())
    }

    #[test]
    fn numeric_and_enum_settings_enforce_their_declared_wire_values() -> Result<()> {
        let system = gpui::WindowAppearance::Light;
        let size = find("client.setting.terminal.typography.size").unwrap();
        assert_eq!(size.schema()["properties"]["value"]["type"], "number");
        assert!(
            matches!(size.change(&json!(13.5), system)?, Change::FontSize(value) if value == 13.5)
        );
        for value in [json!(5.5), json!(96.5), json!("14")] {
            assert!(size.change(&value, system).is_err());
        }
        let layout = find("client.setting.interface.toolbar.layout").unwrap();
        assert!(layout.change(&json!("sideways"), system).is_err());
        assert!(matches!(
            layout.change(&json!("left"), system)?,
            Change::ToolbarLayout(super::super::ToolbarLayout::Left)
        ));
        let width = find("client.setting.interface.window.sidebar_width").unwrap();
        assert!(width.change(&json!(127), system).is_err());
        assert!(width.change(&json!(521), system).is_err());
        Ok(())
    }
}
