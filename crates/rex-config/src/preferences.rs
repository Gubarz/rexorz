//! Values saved in preferences.json. Each group keeps its original top-level keys.
use crate::{options, release::Channel};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_FONT_SIZE: f32 = 12.;
pub(crate) const DEFAULT_PADDING_X: u16 = 10;
pub(crate) const DEFAULT_PADDING_Y: u16 = 6;
pub(crate) const DEFAULT_SIDEBAR_WIDTH: u16 = 172;
pub(crate) const DEFAULT_PLUGIN_SIDEBAR_WIDTH: u16 = 260;
pub(crate) const DEFAULT_CURSOR_INTERVAL_MS: u64 = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolbarLayout {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MinimizedCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct WindowPreferences {
    pub toolbar_layout: ToolbarLayout,
    pub minimized_corner: MinimizedCorner,
    pub padding_x: u16,
    pub padding_y: u16,
    pub focus_follows_mouse: bool,
    pub inactive_pane_buttons: bool,
    pub sidebar_visible: bool,
    pub sidebar_width: u16,
    pub plugin_sidebar_width: u16,
}

impl Default for WindowPreferences {
    fn default() -> Self {
        Self {
            toolbar_layout: ToolbarLayout::default(),
            minimized_corner: MinimizedCorner::default(),
            padding_x: DEFAULT_PADDING_X,
            padding_y: DEFAULT_PADDING_Y,
            focus_follows_mouse: false,
            inactive_pane_buttons: true,
            sidebar_visible: false,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            plugin_sidebar_width: DEFAULT_PLUGIN_SIDEBAR_WIDTH,
        }
    }
}

impl WindowPreferences {
    pub fn validate(&self) -> Result<()> {
        use options::MAX_PADDING;
        ensure!(
            self.padding_x <= MAX_PADDING && self.padding_y <= MAX_PADDING,
            "pane padding must be between 0 and {MAX_PADDING} points"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlinkSpeed {
    Off,
    Slow,
    #[default]
    Normal,
    Fast,
    Custom,
}

impl BlinkSpeed {
    pub fn millis(self, custom: u64) -> Option<u64> {
        match self {
            Self::Off => None,
            Self::Slow => Some(750),
            Self::Normal => Some(500),
            Self::Fast => Some(250),
            Self::Custom => Some(custom),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct TerminalPreferences {
    pub font_size: f32,
    pub font_family: Option<String>,
    pub cursor_shape: CursorShape,
    pub force_cursor_shape: bool,
    pub cursor_blink: BlinkSpeed,
    pub cursor_interval_ms: u64,
}

impl Default for TerminalPreferences {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_FONT_SIZE,
            font_family: None,
            cursor_shape: CursorShape::default(),
            force_cursor_shape: false,
            cursor_blink: BlinkSpeed::default(),
            cursor_interval_ms: DEFAULT_CURSOR_INTERVAL_MS,
        }
    }
}

impl TerminalPreferences {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=60_000).contains(&self.cursor_interval_ms),
            "cursor_interval_ms must be between 1 and 60000"
        );
        ensure!(
            (6. ..=96.).contains(&self.font_size),
            "font_size must be between 6 and 96"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeybindPreset {
    #[default]
    Default,
    Tmux,
    Zellij,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ClientPreferences {
    pub keybind_preset: KeybindPreset,
    pub server_release_channel: Channel,
    pub trusted_links: BTreeSet<String>,
    pub options: Map<String, Value>,
}

impl ClientPreferences {
    pub fn migrate_and_validate(&mut self) -> Result<()> {
        use options::appearance::{UNDO_CLOSE_ENABLED, UNDO_CLOSE_SECONDS};
        if self.options.get(UNDO_CLOSE_SECONDS).and_then(Value::as_i64) == Some(0) {
            self.options.remove(UNDO_CLOSE_SECONDS);
            self.options
                .entry(UNDO_CLOSE_ENABLED)
                .or_insert(false.into());
        }
        for (id, value) in &self.options {
            if let Some(spec) = options::find_generic(id) {
                spec.validate(value)
                    .with_context(|| format!("invalid preference {id}"))?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ActivityPreferences {
    pub activity_by_priority: bool,
    pub seen_activity: BTreeMap<String, String>,
    pub muted_tabs: BTreeSet<String>,
    pub activity_channels: BTreeMap<String, BTreeMap<String, bool>>,
}

impl Default for ActivityPreferences {
    fn default() -> Self {
        Self {
            activity_by_priority: true,
            seen_activity: BTreeMap::new(),
            muted_tabs: BTreeSet::new(),
            activity_channels: BTreeMap::new(),
        }
    }
}

impl ActivityPreferences {
    pub fn activity_channel(&self, status: &str, channel: &str) -> bool {
        self.activity_channels
            .get(status)
            .and_then(|v| v.get(channel))
            .copied()
            .unwrap_or(true)
    }

    pub fn set_channel(&mut self, id: &str, channel: &str, enabled: bool) -> Result<()> {
        use options::activity::{CHANNELS, is_status};
        ensure!(
            is_status(id) && CHANNELS.iter().any(|(c, _)| *c == channel),
            "unknown activity channel"
        );
        self.activity_channels
            .entry(id.into())
            .or_default()
            .insert(channel.into(), enabled);
        Ok(())
    }

    pub fn set_muted(&mut self, ids: Vec<String>, muted: bool) {
        for id in ids {
            if muted {
                self.muted_tabs.insert(id);
            } else {
                self.muted_tabs.remove(&id);
            }
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct HostHistory {
    pub remote_hosts: Vec<String>,
    pub host_order: Vec<String>,
    pub recent_paths: BTreeMap<String, Vec<String>>,
}

impl HostHistory {
    pub fn record_path(&mut self, host: String, path: String) {
        let entries = self.recent_paths.entry(host).or_default();
        entries.retain(|previous| previous != &path);
        entries.insert(0, path);
        entries.truncate(20);
    }

    pub fn set_remembered(&mut self, host: &str, remember: bool) {
        self.remote_hosts.retain(|entry| entry != host);
        if remember {
            self.remote_hosts.insert(0, host.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActivityPreferences, ClientPreferences, HostHistory, TerminalPreferences, WindowPreferences,
    };
    use crate::options::{
        MAX_PADDING,
        activity::{DONE, WORKING},
        appearance::{UNDO_CLOSE_ENABLED, UNDO_CLOSE_SECONDS},
    };
    use anyhow::Result;
    use serde_json::json;

    #[test]
    fn invalid_saved_dimensions_and_cursor_times_are_rejected() {
        for size in [f32::NAN, 5.5, 96.5] {
            let terminal = TerminalPreferences {
                font_size: size,
                ..Default::default()
            };
            assert!(terminal.validate().is_err());
        }
        for millis in [0, 60_001] {
            let terminal = TerminalPreferences {
                cursor_interval_ms: millis,
                ..Default::default()
            };
            assert!(terminal.validate().is_err());
        }
        let window = WindowPreferences {
            padding_y: MAX_PADDING + 1,
            ..Default::default()
        };
        assert!(window.validate().is_err());
    }

    #[test]
    fn migrating_zero_preserves_an_explicit_switch_and_unknown_options() -> Result<()> {
        let mut client: ClientPreferences = serde_json::from_value(json!({
            "options":{(UNDO_CLOSE_SECONDS):0,(UNDO_CLOSE_ENABLED):true,"future":[1,2]}
        }))?;
        client.migrate_and_validate()?;
        assert!(!client.options.contains_key(UNDO_CLOSE_SECONDS));
        assert_eq!(client.options[UNDO_CLOSE_ENABLED], true);
        assert_eq!(client.options["future"], json!([1, 2]));
        client
            .options
            .insert(UNDO_CLOSE_ENABLED.into(), "invalid".into());
        assert!(client.migrate_and_validate().is_err());
        Ok(())
    }

    #[test]
    fn channel_overrides_are_specific_to_a_status_and_channel() -> Result<()> {
        let mut activity = ActivityPreferences::default();
        assert!(activity.activity_channel(DONE, "sound"));
        activity.set_channel(DONE, "sound", false)?;
        assert!(!activity.activity_channel(DONE, "sound"));
        assert!(activity.activity_channel(WORKING, "sound"));
        assert!(activity.activity_channel(DONE, "tabs"));
        assert!(activity.set_channel("invalid", "sound", true).is_err());
        assert!(activity.set_channel(DONE, "invalid", true).is_err());
        Ok(())
    }

    #[test]
    fn recent_paths_are_unique_bounded_and_per_host() {
        let mut history = HostHistory::default();
        history.record_path("work".into(), "/work".into());
        for i in 0..21 {
            history.record_path("lab".into(), format!("/{i}"));
        }
        history.record_path("lab".into(), "/1".into());
        let recent = &history.recent_paths["lab"];
        assert_eq!(recent.len(), 20);
        assert_eq!(recent[0], "/1");
        assert_eq!(recent[1], "/20");
        assert_eq!(recent[19], "/2");
        assert_eq!(history.recent_paths["work"], ["/work"]);
    }
}
