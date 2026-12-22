use crate::config::config_file::{self, Edit};
use anyhow::{Context, Result, ensure};
use gpui::{App, Global, WindowAppearance};
use rex_client::server_install::releases::Channel;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    thread,
};
use tokio::sync::oneshot;

pub(crate) mod controls;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Appearance {
    #[default]
    #[serde(rename = "auto")]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub fn is_dark(self, window: WindowAppearance) -> bool {
        match self {
            Self::Dark => true,
            Self::Light => false,
            Self::System => matches!(
                window,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ToolbarLayout {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MinimizedCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

impl CursorShape {
    pub fn terminal(self) -> ghostty_vt::terminal::CursorStyle {
        use ghostty_vt::terminal::CursorStyle;
        match self {
            Self::Block => CursorStyle::Block,
            Self::Bar => CursorStyle::Bar,
            Self::Underline => CursorStyle::Underline,
        }
    }
    pub fn visual(self) -> ghostty_vt::render::CursorVisualStyle {
        use ghostty_vt::render::CursorVisualStyle;
        match self {
            Self::Block => CursorVisualStyle::Block,
            Self::Bar => CursorVisualStyle::Bar,
            Self::Underline => CursorVisualStyle::Underline,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum KeybindPreset {
    #[default]
    Default,
    Tmux,
    Zellij,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BlinkSpeed {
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
pub(crate) struct Preferences {
    pub appearance: Appearance,
    pub light_theme: Option<String>,
    pub dark_theme: Option<String>,
    pub toolbar_layout: ToolbarLayout,
    pub minimized_corner: MinimizedCorner,
    pub padding_x: u16,
    pub padding_y: u16,
    pub extended_light_palette: bool,
    pub extended_dark_palette: bool,
    pub focus_follows_mouse: bool,
    pub inactive_pane_buttons: bool,
    pub sidebar_visible: bool,
    pub sidebar_width: u16,
    pub plugin_sidebar_width: u16,
    pub font_size: f32,
    pub font_family: Option<String>,
    pub cursor_shape: CursorShape,
    pub force_cursor_shape: bool,
    pub cursor_blink: BlinkSpeed,
    pub cursor_interval_ms: u64,
    pub keybind_preset: KeybindPreset,
    pub server_release_channel: Channel,
    pub trusted_links: std::collections::BTreeSet<String>,
    pub remote_hosts: Vec<String>,
    pub host_order: Vec<String>,
    pub(crate) options: Map<String, Value>,
    #[serde(skip)]
    pub(crate) render: std::sync::OnceLock<std::sync::Arc<crate::terminal::grid::RenderConfig>>,
    pub(crate) recent_paths: std::collections::BTreeMap<String, Vec<String>>,
    pub activity_by_priority: bool,
    pub seen_activity: std::collections::BTreeMap<String, String>,
    pub muted_tabs: std::collections::BTreeSet<String>,
    activity_channels: std::collections::BTreeMap<String, std::collections::BTreeMap<String, bool>>,
}

pub(crate) const MAX_PADDING: u16 = 48;
pub(crate) const MIN_SIDEBAR_WIDTH: u16 = 128;
pub(crate) const MAX_SIDEBAR_WIDTH: u16 = 520;

impl Global for Preferences {}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            appearance: Appearance::System,
            light_theme: None,
            dark_theme: None,
            toolbar_layout: ToolbarLayout::Top,
            minimized_corner: MinimizedCorner::default(),
            padding_x: 10,
            padding_y: 6,
            extended_light_palette: true,
            extended_dark_palette: true,
            focus_follows_mouse: false,
            inactive_pane_buttons: true,
            sidebar_visible: false,
            sidebar_width: 172,
            plugin_sidebar_width: 260,
            font_size: crate::terminal::grid::DEFAULT_FONT_SIZE,
            font_family: None,
            cursor_shape: CursorShape::Block,
            force_cursor_shape: false,
            cursor_blink: BlinkSpeed::Normal,
            cursor_interval_ms: 500,
            keybind_preset: KeybindPreset::Default,
            server_release_channel: Channel::default(),
            trusted_links: Default::default(),
            remote_hosts: Vec::new(),
            host_order: Vec::new(),
            options: Map::new(),
            render: Default::default(),
            recent_paths: Default::default(),
            activity_by_priority: true,
            seen_activity: Default::default(),
            muted_tabs: Default::default(),
            activity_channels: Default::default(),
        }
    }
}

#[derive(Clone)]
pub(crate) enum Change {
    TrustedLink { url: String, allow: bool },
    RecentPath { host: String, path: String },
    ActivityGrouping(bool),
    SeenActivity(Vec<(String, String)>),
    TabMute { ids: Vec<String>, muted: bool },
    ActivityChannel(&'static str, &'static str, bool),
    Option(&'static str, Value),
    Appearance(Appearance, WindowAppearance),
    SystemAppearance(bool),
    Theme { dark: bool, name: String },
    ImportedTheme { dark: bool, name: String },
    ToolbarLayout(ToolbarLayout),
    MinimizedCorner(MinimizedCorner),
    Padding { vertical: bool, points: u16 },
    ExtendedPalette { dark: bool, enabled: bool },
    FocusFollowsMouse(bool),
    InactivePaneButtons(bool),
    SidebarVisible(bool),
    SidebarWidth(u16),
    PluginSidebarWidth(u16),
    FontSize(f32),
    FontFamily(Option<String>),
    CursorShape(CursorShape),
    ForceCursorShape(bool),
    CursorBlink(BlinkSpeed),
    CursorInterval(u64),
    KeybindPreset(KeybindPreset),
    ServerReleaseChannel(Channel),
    RememberHost(String),
    ForgetHost(String),
    HostOrder(Vec<String>),
}

pub(crate) fn config_path() -> Result<PathBuf> {
    config_file::path("preferences.json")
}

type SeenLedger = std::collections::BTreeMap<String, String>;
type Receipt = oneshot::Sender<Result<()>>;

enum WriteRequest {
    Change(Change, Option<Receipt>),
    Flush(mpsc::SyncSender<Result<()>>),
}
struct Publication {
    preferences: Option<Preferences>,
    replies: Vec<(Receipt, Result<()>)>,
}

struct PreferenceWriter {
    requests: mpsc::Sender<WriteRequest>,
    publications: async_channel::Receiver<Publication>,
}

impl PreferenceWriter {
    fn start(path: PathBuf) -> Result<Self> {
        let (requests, receiver) = mpsc::channel();
        let (publish, publications) = async_channel::unbounded();
        thread::Builder::new()
            .name("rex-preferences".into())
            .spawn(move || {
                let mut failure = None;
                while let Ok(first) = receiver.recv() {
                    let mut changes = Vec::new();
                    let mut receipts = Vec::new();
                    let mut flushes = Vec::new();
                    for request in std::iter::once(first).chain(receiver.try_iter()) {
                        match request {
                            WriteRequest::Change(change, receipt) => {
                                changes.push(change);
                                receipts.push(receipt);
                            }
                            WriteRequest::Flush(acknowledge) => flushes.push(acknowledge),
                        }
                    }
                    if !changes.is_empty() {
                        let mut preferences = None;
                        let results = match Preferences::write_to(&path, changes) {
                            Ok((saved, results)) => {
                                if results.iter().any(|result| matches!(result, Ok(true))) {
                                    preferences = Some(saved);
                                }
                                results
                            }
                            Err(error) => (0..receipts.len())
                                .map(|_| Err(anyhow::anyhow!("{error:#}")))
                                .collect(),
                        };
                        let mut replies = Vec::new();
                        for (receipt, result) in receipts.into_iter().zip(results) {
                            if let Err(error) = &result {
                                eprintln!(
                                    "Rexorz could not save a preference to {}: {error:#}",
                                    path.display()
                                );
                                if receipt.is_none() {
                                    failure.get_or_insert_with(|| format!("{error:#}"));
                                }
                            }
                            if let Some(receipt) = receipt {
                                replies.push((receipt, result.map(|_| ())));
                            }
                        }
                        if preferences.is_some() || !replies.is_empty() {
                            let _ = publish.try_send(Publication {
                                preferences,
                                replies,
                            });
                        }
                    }
                    if !flushes.is_empty() {
                        let failure = failure.take();
                        for reply in flushes {
                            let result = failure
                                .as_ref()
                                .map_or(Ok(()), |error| Err(anyhow::anyhow!("{error}")));
                            let _ = reply.send(result);
                        }
                    }
                }
            })?;
        Ok(Self {
            requests,
            publications,
        })
    }

    fn enqueue(change: Change, receipt: Option<Receipt>) -> Result<()> {
        let writer = WRITER
            .get_or_init(|| Self::start(config_path()?))
            .as_ref()
            .map_err(|error| anyhow::anyhow!("start preference writer: {error:#}"))?;
        writer
            .requests
            .send(WriteRequest::Change(change, receipt))
            .context("preference writer stopped")
    }
}

static WRITER: OnceLock<Result<PreferenceWriter>> = OnceLock::new();

fn activity_time(timestamp: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(timestamp, &time::format_description::well_known::Rfc3339).ok()
}

fn newer_activity(timestamp: &str, seen: &str) -> bool {
    timestamp != seen && activity_time(timestamp) > activity_time(seen)
}

fn merge_seen(ledger: &mut SeenLedger, entries: impl IntoIterator<Item = (String, String)>) {
    for (id, timestamp) in entries {
        let current = ledger.entry(id).or_default();
        if newer_activity(&timestamp, current) {
            *current = timestamp;
        }
    }
    if ledger.len() > 4096 {
        let mut by_time: Vec<_> = ledger
            .iter()
            .map(|(id, at)| (activity_time(at), id.clone()))
            .collect();
        by_time.sort_unstable();
        for (_, id) in by_time.into_iter().take(ledger.len() - 4096) {
            ledger.remove(&id);
        }
    }
}

impl Preferences {
    pub(crate) fn install(mut self, cx: &mut App) {
        let initial_sidebar = self.initial_sidebar_visible();
        let sidebar_change = (self.sidebar_visible != initial_sidebar)
            .then_some(Change::SidebarVisible(initial_sidebar));
        self.sidebar_visible = initial_sidebar;
        gpui::Window::set_max_fps(
            self.integer(crate::settings::options::appearance::MAX_FPS) as u16,
            cx,
        );
        cx.set_global(self);
        let Ok(writer) = WRITER.get_or_init(|| PreferenceWriter::start(config_path()?)) else {
            return;
        };
        if let Some(change) = sidebar_change
            && let Err(error) = writer.requests.send(WriteRequest::Change(change, None))
        {
            eprintln!("Could not save initial sidebar state: {error}");
        }
        let publications = writer.publications.clone();
        cx.spawn(async move |cx| {
            while let Ok(Publication {
                preferences,
                replies,
            }) = publications.recv().await
            {
                if let Some(preferences) = preferences
                    && cx
                        .update(|cx| {
                            gpui::Window::set_max_fps(
                                preferences.integer(crate::settings::options::appearance::MAX_FPS)
                                    as u16,
                                cx,
                            );
                            cx.set_global(preferences);
                        })
                        .is_err()
                {
                    break;
                }
                for (receipt, result) in replies {
                    let _ = receipt.send(result);
                }
            }
        })
        .detach();
    }

    fn initial_sidebar_visible(&self) -> bool {
        use crate::settings::options::appearance::SIDEBAR_STATE;
        match self.text(SIDEBAR_STATE) {
            "alwaysOpen" => true,
            "alwaysClosed" => false,
            _ => self.sidebar_visible,
        }
    }

    pub(crate) fn mark_seen(&self, entries: Vec<(String, String)>) -> Result<()> {
        PreferenceWriter::enqueue(Change::SeenActivity(entries), None)
    }

    pub(crate) fn activity_unseen(&self, key: &str, updated_at: &str) -> bool {
        self.seen_activity
            .get(key)
            .is_none_or(|seen| newer_activity(updated_at, seen))
    }

    pub(crate) fn activity_channel(&self, status: &str, channel: &str) -> bool {
        self.activity_channels
            .get(status)
            .and_then(|v| v.get(channel))
            .copied()
            .unwrap_or(true)
    }

    pub(crate) fn flag(&self, id: &str) -> bool {
        #[cfg(target_os = "linux")]
        if id == crate::settings::options::desktop::OPEN_AT_LOGIN {
            return super::login::entry().is_ok_and(|path| super::login::enabled(&path));
        }
        self.options
            .get(id)
            .and_then(Value::as_bool)
            .unwrap_or_else(|| {
                matches!(
                    crate::settings::options::find(id).map(|s| s.kind),
                    Some(crate::settings::options::Kind::Bool(true))
                )
            })
    }

    pub(crate) fn text(&self, id: &str) -> &str {
        self.options
            .get(id)
            .and_then(Value::as_str)
            .unwrap_or_else(|| {
                use crate::settings::options::Kind::*;
                match crate::settings::options::find(id).map(|s| s.kind) {
                    Some(Text(v) | Color(v) | Choice(_, v)) => v,
                    _ => "",
                }
            })
    }

    pub(crate) fn undo_close_seconds(&self) -> u64 {
        use crate::settings::options::appearance::{UNDO_CLOSE_ENABLED, UNDO_CLOSE_SECONDS};
        if self.flag(UNDO_CLOSE_ENABLED) {
            self.integer(UNDO_CLOSE_SECONDS) as u64
        } else {
            0
        }
    }

    pub(crate) fn integer(&self, id: &str) -> i64 {
        self.options
            .get(id)
            .and_then(Value::as_i64)
            .unwrap_or_else(
                || match crate::settings::options::find(id).map(|s| s.kind) {
                    Some(crate::settings::options::Kind::Integer(_, _, v)) => v,
                    _ => 0,
                },
            )
    }

    pub(crate) fn value(&self, id: &str) -> Value {
        #[cfg(target_os = "linux")]
        if id == crate::settings::options::desktop::OPEN_AT_LOGIN {
            return self.flag(id).into();
        }
        self.options
            .get(id)
            .cloned()
            .or_else(|| {
                use crate::settings::options::appearance::{PANE_OPACITY, WINDOW_OPACITY};
                matches!(id, WINDOW_OPACITY | PANE_OPACITY).then(|| {
                    crate::config::theme::appearance::opacity(self, id == PANE_OPACITY).into()
                })
            })
            .or_else(|| crate::settings::options::find(id).map(|s| s.default_value()))
            .unwrap_or(Value::Null)
    }

    pub(crate) fn startup_command(&self) -> Option<Vec<String>> {
        let value = self.value(crate::settings::options::terminal::STARTUP_COMMAND);
        let args = value.as_array().filter(|args| !args.is_empty())?;
        Some(
            args.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
        )
    }

    pub(crate) fn shows_option(&self, spec: &crate::settings::options::Spec) -> bool {
        use crate::settings::options::terminal as term;
        match spec.id {
            term::SHADER => self.flag(term::CURSOR_SHADERS),
            term::SYNTHESIZE => term::has_missing_styles(self),
            id if id.starts_with("client.setting.developer.experimental.") => {
                self.flag("client.setting.developer.mode.enabled")
            }
            _ => true,
        }
    }
    pub fn load() -> Result<Self> {
        let path = config_path()?;
        Self::read_at(&path).with_context(|| format!("load preferences from {}", path.display()))
    }

    fn decode(object: &Map<String, Value>) -> Result<Self> {
        use crate::settings::options::appearance::{UNDO_CLOSE_ENABLED, UNDO_CLOSE_SECONDS};
        let mut prefs: Self = serde_json::from_value(Value::Object(object.clone()))?;
        if prefs
            .options
            .get(UNDO_CLOSE_SECONDS)
            .and_then(Value::as_i64)
            == Some(0)
        {
            prefs.options.remove(UNDO_CLOSE_SECONDS);
            prefs
                .options
                .entry(UNDO_CLOSE_ENABLED)
                .or_insert(false.into());
        }
        for (id, value) in &prefs.options {
            if let Some(spec) = crate::settings::options::find(id) {
                spec.validate(value)
                    .with_context(|| format!("invalid preference {id}"))?;
            }
        }
        ensure!(
            (1..=60_000).contains(&prefs.cursor_interval_ms),
            "cursor_interval_ms must be between 1 and 60000"
        );
        ensure!(
            (6. ..=96.).contains(&prefs.font_size),
            "font_size must be between 6 and 96"
        );
        ensure!(
            prefs.padding_x <= MAX_PADDING && prefs.padding_y <= MAX_PADDING,
            "pane padding must be between 0 and {MAX_PADDING} points"
        );
        Ok(prefs)
    }

    fn read_at(path: &Path) -> Result<Self> {
        Self::decode(&config_file::read(path)?)
    }

    pub fn extended_palette(&self, dark: bool) -> bool {
        if dark {
            self.extended_dark_palette
        } else {
            self.extended_light_palette
        }
    }

    pub fn theme(&self, dark: bool) -> Option<&str> {
        if dark {
            &self.dark_theme
        } else {
            &self.light_theme
        }
        .as_deref()
    }

    pub(crate) fn app_link_policy(&self, url: &url::Url) -> &str {
        match self.text(crate::settings::options::desktop::LINKS) {
            "ask" if self.trusted_links.contains(url.as_str()) => "always",
            policy => policy,
        }
    }

    pub fn set(&self, change: Change) -> Result<()> {
        self.queue_change(change, None)
    }

    pub(crate) fn save_changes_sync(changes: Vec<Change>) -> Result<Self> {
        let (preferences, results) = Self::write_to(&config_path()?, changes)?;
        for result in results {
            result?;
        }
        Ok(preferences)
    }

    pub(crate) fn set_persisted(&self, change: Change) -> Result<oneshot::Receiver<Result<()>>> {
        let (reply, done) = oneshot::channel();
        self.queue_change(change, Some(reply))?;
        Ok(done)
    }

    pub(crate) fn set_many_persisted(
        &self,
        mut changes: Vec<Change>,
        system: WindowAppearance,
    ) -> Result<Vec<oneshot::Receiver<Result<()>>>> {
        let active_dark = changes
            .iter()
            .find_map(|change| match change {
                Change::Appearance(mode, _) => Some(*mode),
                _ => None,
            })
            .unwrap_or(self.appearance)
            .is_dark(system);
        // The active palette takes precedence over the inactive one, then explicit settings win.
        changes.sort_by_key(|change| match change {
            Change::Theme { dark, .. } if *dark != active_dark => 0,
            Change::Theme { .. } | Change::ImportedTheme { .. } => 1,
            Change::Appearance(..) => 2,
            _ => 3,
        });
        let Value::Object(mut object) = serde_json::to_value(self)? else {
            anyhow::bail!("expected preference object");
        };
        for change in &changes {
            Self::apply(&mut object, change.clone())?;
        }
        changes
            .into_iter()
            .map(|change| {
                let (reply, done) = oneshot::channel();
                PreferenceWriter::enqueue(change, Some(reply))?;
                Ok(done)
            })
            .collect()
    }

    fn queue_change(&self, change: Change, receipt: Option<Receipt>) -> Result<()> {
        let Value::Object(mut object) = serde_json::to_value(self)? else {
            anyhow::bail!("expected preference object");
        };
        Self::apply(&mut object, change.clone())?;
        PreferenceWriter::enqueue(change, receipt)
    }

    pub(crate) fn flush() -> Result<()> {
        if let Some(Ok(writer)) = WRITER.get() {
            let (reply, done) = mpsc::sync_channel(1);
            writer
                .requests
                .send(WriteRequest::Flush(reply))
                .context("preference writer stopped")?;
            done.recv().context("preference writer did not finish")??;
        }
        Ok(())
    }

    #[cfg(test)]
    fn set_at(&mut self, path: &Path, change: Change) -> Result<()> {
        let (mut next, results) = Self::write_to(path, [change])?;
        for result in results {
            result?;
        }
        merge_seen(
            &mut next.seen_activity,
            self.seen_activity
                .iter()
                .map(|(id, at)| (id.clone(), at.clone())),
        );
        *self = next;
        Ok(())
    }

    fn write_to(
        path: &Path,
        changes: impl IntoIterator<Item = Change>,
    ) -> Result<(Self, Vec<Result<bool>>)> {
        let (_, batch) = config_file::edit(path, |object| {
            let mut current = Self::decode(object)?;
            let mut changed = false;
            let results: Vec<_> = changes
                .into_iter()
                .map(|change| {
                    #[cfg(target_os = "linux")]
                    if let Change::Option(crate::settings::options::desktop::OPEN_AT_LOGIN, value) =
                        &change
                    {
                        let enabled = value
                            .as_bool()
                            .context("Open at login requires true or false")?;
                        super::login::set(
                            &super::login::entry()?,
                            &std::env::current_exe()?,
                            enabled,
                        )?;
                        return Ok(true);
                    }
                    let automatic = matches!(
                        change,
                        Change::SeenActivity(_) | Change::SystemAppearance(_)
                    );
                    let mut edited = object.clone();
                    current = Self::apply(&mut edited, change)?;
                    // Observers can retry evicted activity. Explicit edits still need the latest
                    // snapshot when a different writer has already saved the requested value.
                    if edited == *object {
                        return Ok(!automatic);
                    }
                    changed = true;
                    *object = edited;
                    Ok(true)
                })
                .collect();
            Ok(if changed {
                Edit::Write((current, results))
            } else {
                Edit::Skip((current, results))
            })
        })?;
        Ok(batch)
    }

    fn apply(object: &mut Map<String, Value>, change: Change) -> Result<Self> {
        let (key, value) = match change {
            Change::TrustedLink { url, allow } => {
                let mut links = Self::decode(object)?.trusted_links;
                if allow {
                    links.insert(url);
                } else {
                    links.remove(&url);
                }
                ("trusted_links", serde_json::to_value(links)?)
            }
            Change::RecentPath { host, path } => {
                let mut recent = Self::decode(object)?.recent_paths;
                let entries = recent.entry(host).or_default();
                entries.retain(|previous| previous != &path);
                entries.insert(0, path);
                entries.truncate(20);
                ("recent_paths", serde_json::to_value(recent)?)
            }
            Change::ActivityGrouping(priority) => ("activity_by_priority", priority.into()),
            Change::SeenActivity(entries) => {
                let mut seen = Self::decode(object)?.seen_activity;
                merge_seen(&mut seen, entries);
                ("seen_activity", serde_json::to_value(seen)?)
            }
            Change::TabMute { ids, muted } => {
                let mut state = Self::decode(object)?.muted_tabs;
                for id in ids {
                    if muted {
                        state.insert(id);
                    } else {
                        state.remove(&id);
                    }
                }
                ("muted_tabs", serde_json::to_value(state)?)
            }
            Change::ActivityChannel(id, channel, enabled) => {
                ensure!(
                    crate::settings::options::activity::is_status(id)
                        && crate::settings::options::activity::CHANNELS
                            .iter()
                            .any(|(c, _)| *c == channel),
                    "unknown activity channel"
                );
                let mut changes = Self::decode(object)?.activity_channels;
                changes
                    .entry(id.into())
                    .or_default()
                    .insert(channel.into(), enabled);
                ("activity_channels", serde_json::to_value(changes)?)
            }
            Change::Option(id, value) => {
                let spec = crate::settings::options::find(id).context("Unknown settings action")?;
                spec.validate(&value)?;
                let current = Self::decode(object)?;
                if crate::settings::options::terminal::FONT_FACES.contains(&id) {
                    crate::settings::options::terminal::ensure_faces();
                    let styles = crate::settings::options::terminal::font_styles(&current, id);
                    ensure!(
                        value
                            .as_str()
                            .is_some_and(|v| styles.iter().any(|style| style == v)),
                        "Choose an installed face of the current terminal font"
                    );
                }
                let mut options = current.options;
                options.insert(id.into(), value);
                ("options", Value::Object(options))
            }
            Change::Appearance(value, system) => {
                let current = Self::decode(object)?;
                let dark = value.is_dark(system);
                if current.appearance.is_dark(system) != dark {
                    current.restore_theme_interface(object, dark)?;
                }
                ("appearance", serde_json::to_value(value)?)
            }
            Change::SystemAppearance(dark) => {
                let current = Self::decode(object)?;
                if current.appearance == Appearance::System {
                    current.restore_theme_interface(object, dark)?;
                }
                return Self::decode(object);
            }
            Change::ImportedTheme { dark, name } => {
                object.insert(
                    "appearance".into(),
                    serde_json::to_value(if dark {
                        Appearance::Dark
                    } else {
                        Appearance::Light
                    })?,
                );
                return Self::apply(object, Change::Theme { dark, name });
            }
            Change::Theme { dark, name } => {
                ensure!(
                    !name.trim().is_empty(),
                    "theme identifier must contain text"
                );
                let theme = crate::config::theme::import::selected(Some(&name), dark);
                ensure!(
                    theme.id == name,
                    "Choose an available theme for this appearance"
                );
                Self::apply_theme_interface(object, &theme)?;
                (
                    if dark { "dark_theme" } else { "light_theme" },
                    Value::String(name),
                )
            }
            Change::Padding { vertical, points } => (
                if vertical { "padding_y" } else { "padding_x" },
                points.into(),
            ),
            Change::ExtendedPalette { dark, enabled } => (
                if dark {
                    "extended_dark_palette"
                } else {
                    "extended_light_palette"
                },
                enabled.into(),
            ),
            Change::FocusFollowsMouse(enabled) => ("focus_follows_mouse", enabled.into()),
            Change::InactivePaneButtons(enabled) => ("inactive_pane_buttons", enabled.into()),
            Change::ToolbarLayout(value) => ("toolbar_layout", serde_json::to_value(value)?),
            Change::ServerReleaseChannel(value) => {
                ("server_release_channel", serde_json::to_value(value)?)
            }
            Change::MinimizedCorner(value) => ("minimized_corner", serde_json::to_value(value)?),
            Change::SidebarVisible(value) => ("sidebar_visible", Value::Bool(value)),
            Change::SidebarWidth(value) => ("sidebar_width", value.into()),
            Change::PluginSidebarWidth(value) => ("plugin_sidebar_width", value.into()),
            Change::FontSize(value) => ("font_size", serde_json::to_value(value)?),
            Change::FontFamily(family) => {
                use crate::settings::options::terminal::{FONT_FACES, ensure_faces, font_styles};
                let mut current = Self::decode(object)?;
                current.font_family = family.clone();
                if FONT_FACES
                    .iter()
                    .any(|id| current.options.contains_key(*id))
                {
                    ensure_faces();
                    for id in FONT_FACES {
                        if !font_styles(&current, id)
                            .iter()
                            .any(|face| face == current.text(id))
                        {
                            current.options.remove(id);
                        }
                    }
                    object.insert("options".into(), Value::Object(current.options));
                }
                ("font_family", serde_json::to_value(family)?)
            }
            Change::CursorShape(v) => ("cursor_shape", serde_json::to_value(v)?),
            Change::ForceCursorShape(v) => ("force_cursor_shape", Value::Bool(v)),
            Change::CursorBlink(v) => ("cursor_blink", serde_json::to_value(v)?),
            Change::CursorInterval(v) => ("cursor_interval_ms", v.into()),
            Change::KeybindPreset(v) => ("keybind_preset", serde_json::to_value(v)?),
            Change::HostOrder(ids) => ("host_order", serde_json::to_value(ids)?),
            Change::RememberHost(ref host) | Change::ForgetHost(ref host) => {
                let mut hosts = Self::decode(object)?.remote_hosts;
                hosts.retain(|entry| entry != host);
                if matches!(change, Change::RememberHost(_)) {
                    hosts.insert(0, host.clone());
                }
                ("remote_hosts", serde_json::to_value(hosts)?)
            }
        };
        object.insert(key.to_owned(), value);
        Self::decode(object)
    }

    fn restore_theme_interface(&self, object: &mut Map<String, Value>, dark: bool) -> Result<()> {
        let theme = crate::config::theme::import::selected(self.theme(dark), dark);
        Self::apply_theme_interface(object, &theme)
    }

    fn apply_theme_interface(
        object: &mut Map<String, Value>,
        theme: &crate::config::theme::Theme,
    ) -> Result<()> {
        if let Some(interface) = &theme.interface {
            interface.validate()?;
            let options = object
                .entry("options")
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .context("Expected preference options to be an object")?;
            for (id, value) in interface.option_values() {
                options.insert(id.to_owned(), value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn undo_close_switch_remembers_the_time_limit_across_restarts() -> Result<()> {
        use crate::settings::options::appearance::{UNDO_CLOSE_ENABLED, UNDO_CLOSE_SECONDS};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("preferences.json");
        let mut prefs = Preferences::read_at(&path)?;
        assert_eq!(
            prefs.undo_close_seconds(),
            rex_api::workspace::DEFAULT_UNDO_CLOSE_SECS
        );
        prefs.set_at(&path, Change::Option(UNDO_CLOSE_SECONDS, 17.into()))?;
        prefs.set_at(&path, Change::Option(UNDO_CLOSE_ENABLED, false.into()))?;
        let mut prefs = Preferences::read_at(&path)?;
        assert_eq!(prefs.undo_close_seconds(), 0);
        assert_eq!(prefs.integer(UNDO_CLOSE_SECONDS), 17);
        prefs.set_at(&path, Change::Option(UNDO_CLOSE_ENABLED, true.into()))?;
        assert_eq!(Preferences::read_at(&path)?.undo_close_seconds(), 17);
        Ok(())
    }

    #[test]
    fn trusted_links_are_exact_revocable_and_respect_never() -> Result<()> {
        use crate::settings::options::desktop::LINKS;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("preferences.json");
        let url = url::Url::parse("example://project/file?line=1")?;
        let trust = |allow| Change::TrustedLink {
            url: url.to_string(),
            allow,
        };
        let mut prefs = Preferences::default();
        prefs.set_at(&path, trust(true))?;
        prefs.set_at(&path, trust(true))?;
        prefs = Preferences::read_at(&path)?;
        assert_eq!(prefs.trusted_links.len(), 1);
        assert_eq!(prefs.app_link_policy(&url), "always");
        assert_eq!(
            prefs.app_link_policy(&url::Url::parse("example://project/file?line=2")?),
            "ask"
        );
        prefs.set_at(&path, Change::Option(LINKS, "never".into()))?;
        assert_eq!(prefs.app_link_policy(&url), "never");
        prefs.set_at(&path, trust(false))?;
        prefs.set_at(&path, Change::Option(LINKS, "ask".into()))?;
        assert_eq!(Preferences::read_at(&path)?.app_link_policy(&url), "ask");
        Ok(())
    }

    #[test]
    fn a_saved_zero_time_limit_leaves_undo_close_off_until_enabled() -> Result<()> {
        use crate::settings::options::appearance::{UNDO_CLOSE_ENABLED, UNDO_CLOSE_SECONDS};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("preferences.json");
        fs::write(
            &path,
            json!({"options": {UNDO_CLOSE_SECONDS: 0}}).to_string(),
        )?;
        let mut prefs = Preferences::read_at(&path)?;
        assert!(!prefs.flag(UNDO_CLOSE_ENABLED));
        assert_eq!(prefs.undo_close_seconds(), 0);
        prefs.set_at(&path, Change::Option(UNDO_CLOSE_ENABLED, true.into()))?;
        assert_eq!(
            Preferences::read_at(&path)?.undo_close_seconds(),
            rex_api::workspace::DEFAULT_UNDO_CLOSE_SECS
        );
        Ok(())
    }

    #[test]
    fn a_rejected_change_keeps_valid_changes_and_seen_activity_in_one_write() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("preferences.json");
        let (_, results) = Preferences::write_to(
            &path,
            [
                Change::SidebarVisible(false),
                Change::Option("unknown.setting", json!(true)),
                Change::SeenActivity(vec![("pane".into(), "2026-11-24T00:00:00Z".into())]),
                Change::FontSize(18.),
            ],
        )?;
        assert_eq!(
            results.iter().map(Result::is_ok).collect::<Vec<_>>(),
            [true, false, true, true]
        );
        let persisted = Preferences::read_at(&path)?;
        assert!(!persisted.sidebar_visible);
        assert_eq!(persisted.font_size, 18.);
        assert_eq!(persisted.seen_activity["pane"], "2026-11-24T00:00:00Z");
        Ok(())
    }

    #[test]
    fn appearance_controls_upgrade_existing_preferences_and_reject_invalid_updates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        fs::write(&path, br#"{"font_size":14,"unknown":true}"#).unwrap();
        let mut prefs = Preferences::read_at(&path).unwrap();
        assert_eq!((prefs.padding_x, prefs.padding_y), (10, 6));
        assert!(!prefs.focus_follows_mouse);
        assert!(prefs.extended_palette(false) && prefs.extended_palette(true));
        for change in [
            Change::Padding {
                vertical: false,
                points: 0,
            },
            Change::Padding {
                vertical: true,
                points: MAX_PADDING,
            },
            Change::FocusFollowsMouse(true),
            Change::ExtendedPalette {
                dark: true,
                enabled: false,
            },
        ] {
            prefs.set_at(&path, change).unwrap();
        }
        let before = fs::read(&path).unwrap();
        assert!(
            prefs
                .set_at(
                    &path,
                    Change::Padding {
                        vertical: true,
                        points: MAX_PADDING + 1
                    }
                )
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        let prefs = Preferences::read_at(&path).unwrap();
        assert_eq!((prefs.padding_x, prefs.padding_y), (0, 48));
        assert!(prefs.focus_follows_mouse);
        assert!(prefs.extended_palette(false));
        assert!(!prefs.extended_palette(true));
        assert_eq!(prefs.font_size, 14.);
        assert_eq!(config_file::read::<Value>(&path).unwrap()["unknown"], true);
    }

    #[test]
    fn terminal_font_controls_follow_current_family_and_cursor_effects() {
        use crate::settings::options::{find, terminal};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let mut prefs = Preferences::default();
        let shader = find(terminal::SHADER).unwrap();
        assert!(!prefs.shows_option(shader));
        prefs
            .set_at(&path, Change::Option(terminal::CURSOR_SHADERS, true.into()))
            .unwrap();
        assert!(prefs.shows_option(shader));
        let invalid = Change::Option(
            terminal::FONT_STYLE,
            "Definitely not an installed face".into(),
        );
        assert!(prefs.set_at(&path, invalid).is_err());
        // Linux hosts can have minimal font installations.
        let styles = terminal::font_styles(&prefs, terminal::FONT_STYLE);
        if let Some(face) = styles.iter().find(|face| face.as_str() != "Regular") {
            let chosen = Change::Option(terminal::FONT_STYLE, face.as_str().into());
            prefs.set_at(&path, chosen).unwrap();
            prefs
                .set_at(
                    &path,
                    Change::FontFamily(Some("Unavailable test font".into())),
                )
                .unwrap();
            assert_eq!(prefs.text(terminal::FONT_STYLE), "Regular");
            assert!(prefs.shows_option(find(terminal::SYNTHESIZE).unwrap()));
            assert!(
                prefs
                    .set_at(
                        &path,
                        Change::Option(terminal::FONT_STYLE, face.as_str().into())
                    )
                    .is_err()
            );
        }
    }

    #[test]
    fn missing_file_uses_mac_defaults_without_creating_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let prefs = Preferences::read_at(&path).unwrap();
        assert_eq!(prefs.appearance, Appearance::System);
        assert_eq!(prefs.toolbar_layout, ToolbarLayout::Top);
        assert!(!prefs.sidebar_visible);
        assert_eq!(prefs.font_size, 12.);
        assert!(!path.exists());
    }

    #[test]
    fn saved_host_order_persists_independently_from_recent_hosts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("preferences.json");
        let mut prefs = Preferences::read_at(&path)?;
        assert!(prefs.host_order.is_empty());
        let order = vec!["id-b".to_owned(), "id-a".to_owned()];
        prefs.set_at(&path, Change::HostOrder(order.clone()))?;
        prefs.set_at(&path, Change::RememberHost("ssh://recent".into()))?;
        let prefs = Preferences::read_at(&path)?;
        assert_eq!(prefs.remote_hosts, ["ssh://recent"]);
        assert_eq!(prefs.host_order, order);
        Ok(())
    }

    #[test]
    fn independent_writers_preserve_themes_and_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        fs::write(&path, br#"{"future":{"tab_ids":[3,2]}}"#).unwrap();
        std::thread::scope(|scope| {
            for change in [
                Change::Appearance(Appearance::Dark, WindowAppearance::Light),
                Change::Theme {
                    dark: true,
                    name: "merino-dark".into(),
                },
                Change::Theme {
                    dark: false,
                    name: "merino-light".into(),
                },
                Change::ToolbarLayout(ToolbarLayout::Right),
                Change::SidebarVisible(false),
                Change::FontSize(16.5),
                Change::RememberHost("first".into()),
                Change::RememberHost("second".into()),
                Change::SeenActivity(vec![("first-pane".into(), "2026-11-24T00:00:00Z".into())]),
                Change::SeenActivity(vec![("second-pane".into(), "2026-11-25T00:00:00Z".into())]),
            ] {
                let path = &path;
                scope.spawn(move || Preferences::default().set_at(path, change).unwrap());
            }
        });
        let prefs = Preferences::read_at(&path).unwrap();
        assert_eq!(prefs.appearance, Appearance::Dark);
        assert_eq!(prefs.theme(true), Some("merino-dark"));
        assert_eq!(prefs.theme(false), Some("merino-light"));
        assert_eq!(prefs.toolbar_layout, ToolbarLayout::Right);
        assert!(!prefs.sidebar_visible);
        assert_eq!(prefs.font_size, 16.5);
        assert_eq!(prefs.remote_hosts.len(), 2);
        assert!(prefs.remote_hosts.contains(&"first".into()));
        assert!(prefs.remote_hosts.contains(&"second".into()));
        assert_eq!(prefs.seen_activity["first-pane"], "2026-11-24T00:00:00Z");
        assert_eq!(prefs.seen_activity["second-pane"], "2026-11-25T00:00:00Z");
        assert_eq!(
            config_file::read::<Value>(&path).unwrap()["future"],
            json!({"tab_ids":[3,2]})
        );
    }

    #[test]
    fn a_fully_rejected_batch_does_not_rewrite_the_document() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("preferences.json");
        let original = b"{  \"font_size\": 15, \"unknown\":{\"a\":2} }";
        fs::write(&path, original)?;
        let (prefs, results) = Preferences::write_to(
            &path,
            [
                Change::CursorInterval(0),
                Change::Option("unknown.setting", json!(true)),
            ],
        )?;
        assert_eq!(prefs.font_size, 15.);
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(Result::is_err));
        assert_eq!(fs::read(&path)?, original);
        Ok(())
    }

    #[test]
    fn preferences_refuse_a_symlink_to_the_lock_file() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("preferences.json");
        let other = directory.path().join("unrelated");
        fs::write(&other, b"unrelated")?;
        std::os::unix::fs::symlink(&other, path.with_extension("lock"))?;
        assert!(Preferences::write_to(&path, [Change::SidebarVisible(false)]).is_err());
        assert!(!path.exists());
        assert_eq!(fs::read(other)?, b"unrelated");
        Ok(())
    }

    #[test]
    fn writer_only_publishes_after_the_disk_transaction_succeeds() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("preferences.json");
        let writer = PreferenceWriter::start(path.clone())?;
        let (reply, _) = oneshot::channel();
        writer
            .requests
            .send(WriteRequest::Change(Change::FontSize(18.), Some(reply)))?;
        let Publication {
            preferences,
            replies,
        } = writer.publications.recv_blocking()?;
        assert_eq!(preferences.unwrap().font_size, 18.);
        assert_eq!(Preferences::read_at(&path)?.font_size, 18.);
        assert_eq!(replies.len(), 1);
        assert!(replies[0].1.is_ok());

        let external = br#"{"font_size":20.5}"#;
        fs::write(&path, external)?;
        writer
            .requests
            .send(WriteRequest::Change(Change::FontSize(20.5), None))?;
        let (send, receive) = mpsc::sync_channel(1);
        writer.requests.send(WriteRequest::Flush(send))?;
        receive.recv_timeout(std::time::Duration::from_secs(3))??;
        let published = writer.publications.try_recv()?;
        assert_eq!(published.preferences.unwrap().font_size, 20.5);
        assert!(published.replies.is_empty());
        assert_eq!(fs::read(&path)?, external);

        fs::write(&path, b"{")?;
        let (reply, _) = oneshot::channel();
        writer
            .requests
            .send(WriteRequest::Change(Change::FontSize(20.), Some(reply)))?;
        let Publication {
            preferences,
            replies,
        } = writer.publications.recv_blocking()?;
        assert!(preferences.is_none());
        assert_eq!(replies.len(), 1);
        assert!(replies[0].1.is_err());
        assert_eq!(fs::read(&path)?, b"{");
        Ok(())
    }

    #[test]
    fn damaged_files_and_invalid_changes_leave_disk_and_memory_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let mut prefs = Preferences::default();
        for bad in ["{", "[]", r#"{"appearance":"purple"}"#] {
            fs::write(&path, bad).unwrap();
            assert!(prefs.set_at(&path, Change::FontSize(14.)).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
            assert_eq!(prefs.font_size, 12.);
        }
        fs::write(&path, "{}").unwrap();
        for bad in [f32::NAN, 0., 97.] {
            assert!(prefs.set_at(&path, Change::FontSize(bad)).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
        }
    }

    #[test]
    fn sidebar_startup_policy_preserves_last_state_and_manual_changes() {
        use crate::settings::options::appearance::SIDEBAR_STATE;
        for last_visible in [false, true] {
            let mut prefs = Preferences {
                sidebar_visible: last_visible,
                ..Default::default()
            };
            assert_eq!(prefs.initial_sidebar_visible(), last_visible);
            for (policy, expected) in [
                ("alwaysOpen", true),
                ("alwaysClosed", false),
                ("lastState", last_visible),
            ] {
                prefs.options.insert(SIDEBAR_STATE.into(), policy.into());
                assert_eq!(prefs.initial_sidebar_visible(), expected);
                let restored: Preferences =
                    serde_json::from_value(serde_json::to_value(&prefs).unwrap()).unwrap();
                assert_eq!(restored.sidebar_visible, last_visible);
                assert_eq!(restored.initial_sidebar_visible(), expected);
            }
        }
    }

    #[test]
    fn keybind_preset_defaults_persists_and_rejects_unknown_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        fs::write(&path, br#"{"font_size":14}"#).unwrap();
        let mut prefs = Preferences::read_at(&path).unwrap();
        assert_eq!(prefs.keybind_preset, KeybindPreset::Default);

        for (preset, wire) in [
            (KeybindPreset::Tmux, "tmux"),
            (KeybindPreset::Zellij, "zellij"),
            (KeybindPreset::Default, "default"),
        ] {
            prefs.set_at(&path, Change::KeybindPreset(preset)).unwrap();
            assert_eq!(prefs.keybind_preset, preset);
            assert_eq!(
                config_file::read::<Value>(&path).unwrap()["keybind_preset"],
                wire
            );
            assert_eq!(Preferences::read_at(&path).unwrap().keybind_preset, preset);
        }

        fs::write(&path, r#"{"keybind_preset":"unknown"}"#).unwrap();
        assert!(Preferences::read_at(&path).is_err());
    }

    #[test]
    fn seen_activity_compares_instants_across_fractional_seconds_and_offsets() {
        let mut prefs = Preferences::default();
        let earlier = "2026-12-10T12:00:00Z";
        let later = "2026-12-10T12:00:00.5Z";
        prefs.seen_activity.insert("pane".into(), earlier.into());
        assert!(prefs.activity_unseen("pane", later));
        merge_seen(
            &mut prefs.seen_activity,
            [
                ("pane".into(), later.into()),
                ("pane".into(), earlier.into()),
            ],
        );
        assert_eq!(prefs.seen_activity["pane"], later);
        assert!(!prefs.activity_unseen("pane", "2026-12-10T13:00:00.500+01:00"));
    }

    #[test]
    fn stale_and_evicted_activity_do_not_rewrite_or_republish_preferences() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("preferences.json");
        let seen: SeenLedger = (0..4096)
            .map(|i| (format!("pane:{i}"), "2026-12-10T12:00:00Z".into()))
            .collect();
        let original = serde_json::to_vec(&json!({"seen_activity":seen}))?;
        fs::write(&path, &original)?;
        let writer = PreferenceWriter::start(path.clone())?;
        let stale = ["pane:1", "old:1"]
            .into_iter()
            .map(|id| (id.into(), "2026-12-09T12:00:00Z".into()))
            .collect();
        writer
            .requests
            .send(WriteRequest::Change(Change::SeenActivity(stale), None))?;
        let (send, receive) = mpsc::sync_channel(1);
        writer.requests.send(WriteRequest::Flush(send))?;
        receive.recv_timeout(std::time::Duration::from_secs(3))??;
        assert!(writer.publications.is_empty());
        assert_eq!(fs::read(&path)?, original);
        let prefs = Preferences::read_at(&path)?;
        assert!(!prefs.activity_unseen("pane:1", "2026-12-09T12:00:00Z"));
        assert!(prefs.activity_unseen("pane:1", "2026-12-11T12:00:00Z"));
        Ok(())
    }
}
