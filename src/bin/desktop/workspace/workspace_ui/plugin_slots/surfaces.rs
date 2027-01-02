//! Per-window selections and dispatch for manifest-declared surfaces.
use crate::plugins::{
    Plugins,
    manifest::{Slot, SurfaceSpec},
    protocol::{BlockTarget, UiAction},
    supervisor::{PluginRuntimeState, PluginSnapshot},
};
use gpui::App;
use serde_json::{Value, json};

mod render;
pub(in super::super) use render::{bind, pane_slot};

type Surface<'a> = (&'a PluginRuntimeState, &'a SurfaceSpec);

fn surfaces(snapshot: &PluginSnapshot, slot: Slot) -> impl Iterator<Item = Surface<'_>> {
    snapshot
        .plugins
        .iter()
        .filter(|plugin| plugin.manifest.enabled)
        .flat_map(move |plugin| {
            plugin
                .manifest
                .surfaces
                .iter()
                .filter(move |spec| spec.slot == slot)
                .map(move |spec| (plugin, spec))
        })
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    slot: Slot,
    plugin: String,
    surface: String,
}

impl Key {
    fn new(slot: Slot, plugin: &str, surface: impl Into<String>) -> Self {
        Self {
            slot,
            plugin: plugin.to_owned(),
            surface: surface.into(),
        }
    }

    fn matches(&self, (plugin, spec): Surface<'_>) -> bool {
        self.plugin == plugin.manifest.id && self.surface == spec.id && self.slot == spec.slot
    }

    fn resolve<'a>(&self, snapshot: &'a PluginSnapshot) -> Option<Surface<'a>> {
        surfaces(snapshot, self.slot).find(|item| self.matches(*item))
    }
}

#[derive(Default)]
pub(in super::super) struct PluginUiState {
    left: Option<Key>,
    right: Option<Key>,
    right_hidden: bool,
    overlay: Option<Key>,
}

enum Change {
    None,
    Opened,
    Dismissed,
    Run(String, Value),
}

impl PluginUiState {
    /// Returns whether a disappearing overlay must return focus to the terminal.
    pub(in super::super) fn reconcile(&mut self, snapshot: &PluginSnapshot) -> bool {
        // Keep the preferred panels through reloads. selected() resolves a
        // temporary fallback while a panel is unavailable.
        self.overlay
            .take_if(|key| key.resolve(snapshot).is_none())
            .is_some()
    }

    pub(in super::super) fn right_visible(&self, snapshot: &PluginSnapshot) -> bool {
        !self.right_hidden && snapshot.has_slot(Slot::RightSidebar)
    }

    pub(super) fn toggle_right(&mut self, snapshot: &PluginSnapshot) -> Option<bool> {
        if !snapshot.has_slot(Slot::RightSidebar) {
            return None;
        }
        self.right_hidden = !self.right_hidden;
        Some(!self.right_hidden)
    }

    fn selected<'a>(&self, slot: Slot, snapshot: &'a PluginSnapshot) -> Option<Surface<'a>> {
        match slot {
            Slot::LeftSidebar => self.left.as_ref()?.resolve(snapshot),
            Slot::RightSidebar if !self.right_hidden => self
                .right
                .as_ref()
                .and_then(|key| key.resolve(snapshot))
                .or_else(|| surfaces(snapshot, slot).next()),
            Slot::Popover | Slot::Hud => self.overlay.as_ref()?.resolve(snapshot),
            _ => None,
        }
    }

    fn select_activity(&mut self) -> bool {
        self.left.take().is_some()
    }

    fn select(&mut self, key: &Key, snapshot: &PluginSnapshot) -> bool {
        if key.resolve(snapshot).is_none() {
            return false;
        }
        let current = match key.slot {
            Slot::LeftSidebar => &mut self.left,
            Slot::RightSidebar if !self.right_hidden => &mut self.right,
            _ => return false,
        };
        if current.as_ref() == Some(key) {
            return false;
        }
        *current = Some(key.clone());
        true
    }

    pub(super) fn dismiss(&mut self) -> bool {
        self.overlay.take().is_some()
    }

    fn open(&mut self, key: Key, snapshot: &PluginSnapshot) -> Change {
        if !matches!(key.slot, Slot::Popover | Slot::Hud) || key.resolve(snapshot).is_none() {
            return Change::None;
        }
        if key.slot == Slot::Popover && self.overlay.as_ref() == Some(&key) {
            self.overlay = None;
            return Change::Dismissed;
        }
        self.overlay = Some(key);
        Change::Opened
    }

    fn open_overlay(&mut self, key: Key, snapshot: &PluginSnapshot, plugins: &Plugins) -> Change {
        let change = self.open(key, snapshot);
        if let Change::Opened = change
            && let Some(key) = &self.overlay
        {
            plugins.send_ui_event(&key.plugin, &key.surface, None, "open".into(), Value::Null);
        }
        change
    }

    pub(super) fn open_hud(&mut self, plugin: &str, surface: &str, plugins: &Plugins) -> bool {
        let key = Key::new(Slot::Hud, plugin, surface);
        matches!(
            self.open_overlay(key, &plugins.snapshot(), plugins),
            Change::Opened
        )
    }

    // A retained GPUI listener may belong to a surface that has since moved,
    // been disabled, or lost selection. Check the source as well as the target.
    fn accepts(&self, source: &Key, snapshot: &PluginSnapshot) -> bool {
        match source.slot {
            Slot::LeftSidebar | Slot::RightSidebar | Slot::Popover | Slot::Hud => self
                .selected(source.slot, snapshot)
                .is_some_and(|selected| source.matches(selected)),
            _ => source.resolve(snapshot).is_some(),
        }
    }

    fn dispatch(
        &mut self,
        source: &Key,
        target: Option<&BlockTarget>,
        action: UiAction,
        cx: &mut App,
    ) -> Change {
        let plugins = cx.global::<Plugins>();
        let snapshot = plugins.snapshot();
        if !self.accepts(source, &snapshot) {
            return Change::None;
        }
        let plugin = &source.plugin;
        match action {
            UiAction::RexAction { action, args } => {
                if plugins.allows_action(plugin, &action) {
                    return Change::Run(action, args);
                }
            }
            UiAction::OpenPopover { surface } => {
                return self.open_overlay(
                    Key::new(Slot::Popover, plugin, surface),
                    &snapshot,
                    plugins,
                );
            }
            UiAction::OpenHud { surface } => {
                return self.open_overlay(Key::new(Slot::Hud, plugin, surface), &snapshot, plugins);
            }
            UiAction::OpenWindow { surface } => {
                if Plugins::open_window(plugin, &surface, cx)
                    && source.slot == Slot::Popover
                    && self.overlay.as_ref() == Some(source)
                {
                    self.overlay = None;
                    return Change::Dismissed;
                }
            }
            UiAction::CloseSurface { surface } => {
                let dismissed = self
                    .overlay
                    .take_if(|key| key.plugin == *plugin && key.surface == surface);
                Plugins::close_window(plugin, &surface, cx);
                if dismissed.is_some() {
                    return Change::Dismissed;
                }
            }
            UiAction::PluginEvent { event, payload } => {
                plugins.send_ui_event(plugin, &source.surface, target.cloned(), event, payload);
            }
        }
        Change::None
    }

    pub(in super::super) fn palette_choices(
        &self,
        plugins: &Plugins,
    ) -> Vec<(String, String, Value)> {
        let mut items = vec![
            (
                "Plugins & Bars Settings".into(),
                "rexorz.settings.plugins".into(),
                Value::Null,
            ),
            (
                "Plugin Inspector".to_owned(),
                "rexorz.plugins.inspector".to_owned(),
                Value::Null,
            ),
            (
                "Reload UI Plugins & Bars".to_owned(),
                "rexorz.plugins.reload".to_owned(),
                Value::Null,
            ),
        ];
        if plugins.snapshot().has_slot(Slot::RightSidebar) {
            items.push((
                if self.right_hidden {
                    "Show Right Plugin Sidebar"
                } else {
                    "Hide Right Plugin Sidebar"
                }
                .into(),
                "rexorz.plugins.right_sidebar.toggle".to_owned(),
                Value::Null,
            ));
        }
        for (plugin_id, surface_id, title, slot) in plugins.palette_surfaces() {
            let slot_name = match slot {
                Slot::Hud => "hud",
                _ => "window",
            };
            items.push((
                format!("Plugin: {title}"),
                "rexorz.plugin.open".to_owned(),
                json!({
                    "plugin": plugin_id,
                    "surface": surface_id,
                    "slot": slot_name,
                }),
            ));
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, Key, PluginRuntimeState, PluginSnapshot, PluginUiState, Slot};
    use crate::plugins::{manifest::PluginManifest, supervisor::PluginStatus};
    use serde_json::{Value, json};

    fn snapshot() -> anyhow::Result<PluginSnapshot> {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "id": "tools", "name": "Tools", "command": ["tools"],
            "surfaces": [
                {"id":"menu", "slot":"popover"},
                {"id":"panel", "slot":"hud"},
                {"id":"files", "slot":"left_sidebar"},
                {"id":"log", "slot":"right_sidebar"},
                {"id":"report", "slot":"right_sidebar"}
            ]
        }))?;
        manifest.validate()?;
        Ok(PluginSnapshot {
            plugins: vec![PluginRuntimeState {
                manifest,
                status: PluginStatus::Running,
                config: Value::Null,
                config_error: None,
                restarts: 0,
                last_error: None,
                stderr_tail: String::new(),
                surfaces: Default::default(),
                titles: Default::default(),
                block_surfaces: Default::default(),
            }],
            ..Default::default()
        })
    }

    #[test]
    fn repeated_popover_click_toggles_but_a_hud_reopens() -> anyhow::Result<()> {
        let snapshot = snapshot()?;
        let mut state = PluginUiState::default();
        let popover = Key::new(Slot::Popover, "tools", "menu");
        let hud = Key::new(Slot::Hud, "tools", "panel");
        assert!(matches!(
            state.open(popover.clone(), &snapshot),
            Change::Opened
        ));
        assert!(matches!(
            state.open(popover.clone(), &snapshot),
            Change::Dismissed
        ));
        assert!(!state.accepts(&popover, &snapshot));
        for _ in 0..2 {
            assert!(matches!(state.open(hud.clone(), &snapshot), Change::Opened));
        }
        let wrong_slot = Key::new(Slot::Popover, "tools", "panel");
        assert!(matches!(state.open(wrong_slot, &snapshot), Change::None));
        assert!(state.accepts(&hud, &snapshot));
        assert!(state.dismiss());
        assert!(!state.dismiss());
        Ok(())
    }

    #[test]
    fn removal_rejects_old_clicks_and_restores_the_first_right_panel() -> anyhow::Result<()> {
        let available = snapshot()?;
        let mut snapshot = available.clone();
        let mut state = PluginUiState::default();
        let first = Key::new(Slot::RightSidebar, "tools", "log");
        let second = Key::new(Slot::RightSidebar, "tools", "report");
        assert!(state.accepts(&first, &snapshot));
        assert!(state.select(&second, &snapshot));
        assert!(!state.accepts(&first, &snapshot));
        assert_eq!(state.toggle_right(&snapshot), Some(false));
        assert!(!state.accepts(&second, &snapshot));
        assert_eq!(state.toggle_right(&snapshot), Some(true));
        assert!(state.accepts(&second, &snapshot));
        snapshot.plugins[0]
            .manifest
            .surfaces
            .retain(|spec| spec.id != "report");
        assert!(!state.select(&second, &snapshot));
        assert!(!state.accepts(&second, &snapshot));
        assert!(!state.reconcile(&snapshot));
        assert!(state.accepts(&first, &snapshot));
        assert!(!state.reconcile(&available));
        assert!(state.accepts(&second, &available));
        assert!(!state.accepts(&first, &available));
        Ok(())
    }

    #[test]
    fn disable_dismisses_the_overlay_once_and_preserves_panel_selection() -> anyhow::Result<()> {
        let mut snapshot = snapshot()?;
        let mut state = PluginUiState::default();
        let left = Key::new(Slot::LeftSidebar, "tools", "files");
        let hud = Key::new(Slot::Hud, "tools", "panel");
        assert!(state.select(&left, &snapshot));
        assert!(matches!(state.open(hud.clone(), &snapshot), Change::Opened));
        snapshot.plugins[0].manifest.enabled = false;
        assert!(!state.accepts(&hud, &snapshot));
        assert!(state.reconcile(&snapshot));
        assert!(!state.reconcile(&snapshot));
        assert!(!state.accepts(&left, &snapshot));
        assert!(!state.select(&left, &snapshot));
        assert_eq!(state.toggle_right(&snapshot), None);
        snapshot.plugins[0].manifest.enabled = true;
        assert!(!state.reconcile(&snapshot));
        assert!(!state.accepts(&hud, &snapshot));
        assert!(state.accepts(&left, &snapshot));
        Ok(())
    }
}
