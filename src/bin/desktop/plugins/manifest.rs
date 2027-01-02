use super::protocol::API_VERSION;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SubscriptionKind {
    Focus,
    Workspace,
    Activity,
    Mode,
    Ports,
    Theme,
    Host,
    Tick,
}

impl SubscriptionKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Focus => "focus",
            Self::Workspace => "workspace",
            Self::Activity => "activity",
            Self::Mode => "mode",
            Self::Ports => "ports",
            Self::Theme => "theme",
            Self::Host => "host",
            Self::Tick => "tick",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Slot {
    TopBar,
    BottomBar,
    LeftSidebar,
    RightSidebar,
    PaneHeader,
    PaneFooter,
    PaneOverlay,
    BlockRenderer,
    Window,
    Hud,
    Popover,
}

impl Slot {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::TopBar => "top_bar",
            Self::BottomBar => "bottom_bar",
            Self::LeftSidebar => "left_sidebar",
            Self::RightSidebar => "right_sidebar",
            Self::PaneHeader => "pane_header",
            Self::PaneFooter => "pane_footer",
            Self::PaneOverlay => "pane_overlay",
            Self::BlockRenderer => "block_renderer",
            Self::Window => "window",
            Self::Hud => "hud",
            Self::Popover => "popover",
        }
    }
}

impl Serialize for Slot {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BarZone {
    Left,
    Center,
    #[default]
    Right,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Permissions {
    #[serde(default)]
    pub(crate) rex_actions: Vec<String>,
    #[serde(default)]
    pub(crate) rex_api: Vec<String>,
    #[serde(default)]
    pub(crate) allow_windows: bool,
    #[serde(default)]
    pub(crate) allow_notify: bool,
}

impl Permissions {
    pub(crate) fn allows_action(&self, action: &str) -> bool {
        self.rex_actions
            .iter()
            .any(|allowed| allowed == "*" || allowed == action)
    }

    pub(crate) fn allows_api(&self, method: &str) -> bool {
        self.rex_api.iter().any(|allowed| {
            allowed == method
                || allowed.strip_suffix(".*").is_some_and(|prefix| {
                    !prefix.is_empty()
                        && method
                            .strip_prefix(prefix)
                            .and_then(|suffix| suffix.strip_prefix('.'))
                            .is_some_and(|name| !name.is_empty())
                })
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Subscriptions {
    #[serde(default)]
    pub(crate) events: Vec<SubscriptionKind>,
    #[serde(default)]
    pub(crate) interval_ms: Option<u64>,
}

impl Subscriptions {
    pub(crate) fn interval_ms(&self) -> Option<u64> {
        self.interval_ms.map(|ms| ms.clamp(250, 86_400_000))
    }

    pub(crate) fn wants(&self, kind: SubscriptionKind) -> bool {
        self.events.contains(&kind)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct SurfaceSpec {
    pub(crate) id: String,
    pub(crate) slot: Slot,
    #[serde(default)]
    pub(crate) zone: BarZone,
    #[serde(default)]
    pub(crate) priority: i32,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) anchor: Option<String>,
    #[serde(default)]
    pub(crate) width: Option<f32>,
    #[serde(default)]
    pub(crate) default_size: Option<[f32; 2]>,
    #[serde(default)]
    pub(crate) creator: Option<String>,
    #[serde(default)]
    pub(crate) match_program: Option<String>,
    #[serde(default)]
    pub(crate) match_label: Option<String>,
    #[serde(default)]
    pub(crate) match_cwd: Option<String>,
    #[serde(default)]
    pub(crate) match_focused: bool,
}

impl SurfaceSpec {
    pub(crate) fn display_title<'a>(&'a self, plugin_name: &'a str) -> &'a str {
        self.title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or(plugin_name)
    }

    pub(crate) fn matches_pane(
        &self,
        program: Option<&str>,
        label: &str,
        cwd: Option<&str>,
        creator: &str,
    ) -> bool {
        if let Some(expected) = &self.creator
            && expected != creator
        {
            return false;
        }
        if let Some(expected) = &self.match_program
            && !program.is_some_and(|p| p.eq_ignore_ascii_case(expected))
        {
            return false;
        }
        if let Some(expected) = &self.match_label
            && !label.to_lowercase().contains(&expected.to_lowercase())
        {
            return false;
        }
        if let Some(expected) = &self.match_cwd
            && !cwd.is_some_and(|dir| dir.contains(expected.as_str()))
        {
            return false;
        }
        true
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct SettingSpec {
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) description: Option<String>,
    #[serde(flatten)]
    pub(crate) kind: SettingKind,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum SettingKind {
    Bool {
        default: bool,
    },
    Integer {
        default: i64,
        min: i64,
        max: i64,
    },
    String {
        default: String,
    },
    Choice {
        options: Vec<String>,
        default: String,
    },
}

impl SettingKind {
    pub(crate) fn default_value(&self) -> Value {
        match self {
            Self::Bool { default } => (*default).into(),
            Self::Integer { default, .. } => (*default).into(),
            Self::String { default } | Self::Choice { default, .. } => default.as_str().into(),
        }
    }

    pub(crate) fn accepts(&self, value: &Value) -> bool {
        match self {
            Self::Bool { .. } => value.is_boolean(),
            Self::Integer { min, max, .. } => value
                .as_i64()
                .is_some_and(|value| (*min..=*max).contains(&value)),
            Self::String { .. } => value.is_string(),
            Self::Choice { options, .. } => value
                .as_str()
                .is_some_and(|value| options.iter().any(|option| option == value)),
        }
    }

    pub(super) fn parse(&self, raw: &str) -> Result<Value> {
        let value = match self {
            Self::Bool { .. } => raw
                .parse::<bool>()
                .context("Expected true or false")?
                .into(),
            Self::Integer { .. } => raw.parse::<i64>().context("Expected an integer")?.into(),
            Self::String { .. } | Self::Choice { .. } => raw.into(),
        };
        ensure!(
            self.accepts(&value),
            "Value is outside the allowed range or choices"
        );
        Ok(value)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct PluginManifest {
    #[serde(default = "default_api_version")]
    pub(crate) api_version: u32,
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) version: String,
    #[serde(default = "default_enabled")]
    pub(crate) enabled: bool,
    pub(crate) command: Vec<String>,
    #[serde(default)]
    pub(crate) permissions: Permissions,
    #[serde(default)]
    pub(crate) subscriptions: Subscriptions,
    #[serde(default)]
    pub(crate) surfaces: Vec<SurfaceSpec>,
    #[serde(default)]
    pub(crate) settings: Vec<SettingSpec>,
    #[serde(skip)]
    pub(crate) root: PathBuf,
}

fn default_api_version() -> u32 {
    API_VERSION
}

fn default_enabled() -> bool {
    true
}

impl PluginManifest {
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("reading plugin manifest {}", path.display()))?;
        let mut manifest: Self = serde_json::from_str(&raw)
            .with_context(|| format!("parsing plugin manifest {}", path.display()))?;
        manifest.root = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        manifest.validate()?;
        Ok(manifest)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.api_version == API_VERSION,
            "unsupported plugin api_version {}",
            self.api_version
        );
        ensure!(
            self.id != "__builtin" && valid_id(&self.id),
            "invalid plugin id '{}'",
            self.id
        );
        ensure!(!self.name.trim().is_empty(), "plugin name cannot be empty");
        ensure!(
            !self.version.chars().any(char::is_control),
            "plugin version cannot contain control characters"
        );
        ensure!(
            !self.command.is_empty() && !self.command[0].trim().is_empty(),
            "plugin command cannot be empty"
        );
        let mut ids = HashSet::new();
        for surface in &self.surfaces {
            ensure!(
                valid_id(&surface.id),
                "invalid surface id '{}' in plugin '{}'",
                surface.id,
                self.id
            );
            ensure!(
                ids.insert(surface.id.as_str()),
                "duplicate surface id '{}'",
                surface.id
            );
            if let Some(anchor) = &surface.anchor {
                ensure!(
                    self.surface(anchor).is_some_and(|source| matches!(
                        source.slot,
                        Slot::TopBar | Slot::BottomBar
                    )),
                    "popover anchor '{}' must reference a bar surface",
                    anchor
                );
            }
            if surface.slot == Slot::BlockRenderer {
                ensure!(
                    surface
                        .creator
                        .as_deref()
                        .is_some_and(|c| !c.trim().is_empty()),
                    "block_renderer surface '{}' must specify creator",
                    surface.id
                );
            }
        }
        ids.clear();
        for setting in &self.settings {
            let key = &setting.key;
            ensure!(
                !key.is_empty()
                    && key.len() <= 64
                    && key.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
                    }),
                "Invalid setting key '{key}'"
            );
            ensure!(ids.insert(key.as_str()), "Duplicate setting '{key}'");
            ensure!(
                !setting.title.trim().is_empty(),
                "Setting '{key}' needs a title"
            );
            ensure!(
                setting.kind.accepts(&setting.kind.default_value()),
                "Invalid default for setting '{key}'"
            );
            if let SettingKind::Choice { options, .. } = &setting.kind {
                let mut seen = HashSet::new();
                ensure!(
                    options
                        .iter()
                        .all(|item| !item.trim().is_empty() && seen.insert(item)),
                    "Setting '{key}' needs distinct, non-empty choices",
                );
            }
        }
        Ok(())
    }

    pub(crate) fn surface(&self, id: &str) -> Option<&SurfaceSpec> {
        self.surfaces.iter().find(|surface| surface.id == id)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BarWidget {
    SidebarToggle,
    PaletteButton,
    WindowControls,
    ModeBadge,
    HostPill,
    SessionName,
    CwdShort,
    TabsCompact,
    ActivitySummary,
    PortsPill,
    Clock,
}

impl BarWidget {
    pub(super) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "sidebar_toggle" => Self::SidebarToggle,
            "palette_button" => Self::PaletteButton,
            "window_controls" => Self::WindowControls,
            "mode_badge" => Self::ModeBadge,
            "host_pill" => Self::HostPill,
            "session_name" => Self::SessionName,
            "cwd_short" => Self::CwdShort,
            "tabs_compact" => Self::TabsCompact,
            "activity_summary" => Self::ActivitySummary,
            "ports_pill" => Self::PortsPill,
            "clock" => Self::Clock,
            _ => return None,
        })
    }
}

pub(super) fn plugin_widget(name: &str) -> Option<(&str, Option<&str>)> {
    let name = name.strip_prefix("plugin:")?;
    let (id, surface) = name
        .split_once(':')
        .map_or((name, None), |(id, surface)| (id, Some(surface)));
    (valid_id(id) && surface.is_none_or(valid_id)).then_some((id, surface))
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BarsConfig {
    #[serde(default)]
    pub(crate) hide_default_toolbar: bool,
    #[serde(default)]
    pub(crate) top_bar: Vec<BarSpec>,
    #[serde(default)]
    pub(crate) bottom_bar: Vec<BarSpec>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BarSpec {
    pub(crate) id: String,
    #[serde(default = "default_bar_height")]
    pub(crate) height: f32,
    #[serde(default)]
    pub(crate) left: Vec<String>,
    #[serde(default)]
    pub(crate) center: Vec<String>,
    #[serde(default)]
    pub(crate) right: Vec<String>,
}

fn default_bar_height() -> f32 {
    26.0
}

impl BarSpec {
    pub(crate) fn clamped_height(&self) -> f32 {
        if self.height.is_finite() {
            self.height.clamp(20.0, 64.0)
        } else {
            default_bar_height()
        }
    }
}

impl BarsConfig {
    pub(crate) fn uses_clock(&self) -> bool {
        self.top_bar.iter().chain(&self.bottom_bar).any(|bar| {
            bar.left
                .iter()
                .chain(&bar.center)
                .chain(&bar.right)
                .any(|item| item == "clock")
        })
    }

    pub(crate) fn parse(raw: &str) -> Result<Self> {
        let config: Self = serde_json::from_str(raw)?;
        config.validate()?;
        Ok(config)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        for bars in [&self.top_bar, &self.bottom_bar] {
            let mut ids = HashSet::new();
            for bar in bars {
                ensure!(
                    valid_id(&bar.id) && ids.insert(&bar.id),
                    "Invalid or duplicate bar ID {}",
                    bar.id
                );
                ensure!(
                    (20. ..=64.).contains(&bar.height),
                    "Bar height must be between 20 and 64"
                );
                for item in bar.left.iter().chain(&bar.center).chain(&bar.right) {
                    ensure!(
                        BarWidget::named(item).is_some() || plugin_widget(item).is_some(),
                        "Unknown bar widget {item}"
                    );
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("rexorz"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".config/rexorz"))
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && !id.starts_with('.')
        && !id.contains("..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_plugin_manifest_and_block_renderer() {
        let raw = r#"{
            "api_version": 1,
            "id": "counter-ui",
            "name": "Counter UI",
            "command": ["python3", "main.py"],
            "permissions": { "rex_actions": ["client.tab.goto"], "allow_windows": true },
            "subscriptions": { "events": ["focus", "activity"], "interval_ms": 50 },
            "surfaces": [
                { "id": "pill", "slot": "bottom_bar", "zone": "right" },
                { "id": "counter", "slot": "block_renderer", "creator": "org.example.counter" }
            ]
        }"#;
        let manifest: PluginManifest = serde_json::from_str(raw).unwrap();
        manifest.validate().unwrap();
        assert_eq!(manifest.subscriptions.interval_ms(), Some(250));
        assert!(manifest.permissions.allows_action("client.tab.goto"));
        assert!(!manifest.permissions.allows_action("server.stop"));
    }

    #[test]
    fn reserves_builtin_id_and_denies_bar_actions_by_default() -> anyhow::Result<()> {
        let mut manifest: PluginManifest =
            serde_json::from_str(r#"{"id":"status","name":"Status","command":["status"]}"#)?;
        manifest.validate()?;
        for action in [
            "client.sidebar.toggle",
            "client.palette.toggle",
            "client.tab.goto",
            "rexorz.plugins.inspector",
        ] {
            assert!(!manifest.permissions.allows_action(action));
        }
        manifest.id = "__builtin".into();
        assert!(manifest.validate().is_err());
        Ok(())
    }

    #[test]
    fn rejects_block_renderer_without_creator() {
        let raw = r#"{
            "id": "bad",
            "name": "Bad",
            "command": ["true"],
            "surfaces": [{ "id": "view", "slot": "block_renderer" }]
        }"#;
        let manifest: PluginManifest = serde_json::from_str(raw).unwrap();
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn parses_bars_config() {
        let raw = r#"{
            "bottom_bar": [
                { "id": "status", "height": 24, "left": ["mode_badge", "host_pill"], "right": ["plugin:quota:pill", "clock"] }
            ]
        }"#;
        let bars: BarsConfig = serde_json::from_str(raw).unwrap();
        assert!(!bars.hide_default_toolbar);
        assert_eq!(bars.bottom_bar.len(), 1);
        assert_eq!(bars.bottom_bar[0].clamped_height(), 24.0);
    }
    #[test]
    fn parses_replacement_toolbar_bars_and_scoped_api_permissions() {
        let raw = r#"{"hide_default_toolbar":true,"top_bar":[{"id":"toolbar","left":["sidebar_toggle","palette_button"],"right":["window_controls"]}]}"#;
        let bars: BarsConfig = serde_json::from_str(raw).unwrap();
        assert!(bars.hide_default_toolbar);
        assert_eq!(bars.top_bar[0].right, ["window_controls"]);
        let permissions: Permissions =
            serde_json::from_str(r#"{"rex_api":["org.example.counter.*","session.list","*"]}"#)
                .unwrap();
        assert!(permissions.allows_api("org.example.counter.add"));
        assert!(permissions.allows_api("session.list"));
        assert!(!permissions.allows_api("org.example.counterfeit.add"));
        assert!(!permissions.allows_api("org.example.counter"));
        assert!(!permissions.allows_api("server.stop"));
    }
}
