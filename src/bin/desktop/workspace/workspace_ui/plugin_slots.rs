use super::{Caller, HostId, Sheet, WorkspaceUi, label, picker, selection};
use crate::config::preferences::Preferences;
use crate::plugins::{
    Plugins,
    api::{BlockMount, Endpoint, WindowRoutes},
    builtin_bars::{BarAction, BuiltinBarContext, render_slot_bars},
    manifest::{Slot, SubscriptionKind},
    protocol::BlockTarget,
    supervisor::WorkspaceEvents,
};
use crate::presentation::Chrome;
use gpui::{AnyElement, App, Context, Window};
use rex_config::preferences::ToolbarLayout;
use serde_json::{Value, json};
use std::{collections::HashMap, rc::Rc};

mod surfaces;
pub(super) use surfaces::{PluginUiState, bind, pane_slot};
mod terminal;

// Compact tabs belong to the originating host and window. Sidebar navigation
// indexes can also include tabs from other sessions and attached hosts.
fn resolve_bar_tab<'a>(
    origin: HostId,
    id: &str,
    current: HostId,
    mut local_ids: impl Iterator<Item = &'a str>,
) -> Option<String> {
    if current != origin {
        return None;
    }
    local_ids.find(|&local| local == id).map(str::to_owned)
}

pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        "rexorz.plugins.reload"
            | "rexorz.terminal.paste"
            | "rexorz.source.open_split"
            | "rexorz.plugin.open"
            | "rexorz.plugins.inspector"
            | "rexorz.settings.plugins"
            | "rexorz.plugins.right_sidebar.toggle"
    )
}

impl WorkspaceUi {
    pub(super) fn dismiss_plugin_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.plugins.dismiss() {
            return false;
        }
        self.focus_terminal(window, cx);
        cx.notify();
        true
    }

    pub(super) fn hide_plugin_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.appearance.sidebar.cancel_plugin_drag();
        if self.plugin_sidebar_focus.contains_focused(window, cx) {
            self.focus_terminal(window, cx);
        }
    }

    pub(super) fn publish_plugin_events(&mut self, window: &Window, cx: &App) {
        if self.divider.dragging() || self.floating.dragging() {
            return;
        }
        let plugins = cx.global::<Plugins>();
        let snapshot = plugins.snapshot();
        let state = self.connection.session.state.as_ref();
        let view = state.and_then(|state| state.view.as_ref());
        let active_tab = std::cell::LazyCell::new(|| self.tab());
        let endpoint = self.connection.session.commands.as_ref().map(|_| Endpoint {
            socket: self.connection.identity.socket.clone(),
            read_only: self.connection.identity.read_only,
            session_id: view.map(|view| view.session_id.clone()),
        });
        let mut blocks = HashMap::new();
        if let Some(endpoint) = &endpoint
            && let Some(view) = view
            && snapshot.has_block_renderers()
            && let Some(tab) = *active_tab
        {
            for (block, _) in selection::blocks(tab) {
                if block.is_terminal()
                    || matches!(
                        block.creator_name.as_str(),
                        "com.superlogical.onboarding"
                            | "com.superlogical.tunnel"
                            | super::browser::CREATOR
                    )
                {
                    continue;
                }
                if let Some((plugin, surface)) = snapshot.block_renderer(&block.creator_name) {
                    let target = BlockTarget {
                        block_id: block.block_id.clone(),
                        session_id: view.session_id.clone(),
                    };
                    blocks.insert(
                        target,
                        BlockMount {
                            plugin: plugin.manifest.id.clone(),
                            surface: surface.id.clone(),
                            creator: block.creator_name.clone(),
                            label: block.label.clone(),
                            endpoint: endpoint.clone(),
                        },
                    );
                }
            }
        }
        let owns_context = plugins.update_routes(window, WindowRoutes { endpoint, blocks });
        if snapshot.plugins.is_empty() || !owns_context {
            return;
        }
        let mut events = WorkspaceEvents::new();
        let mut publish = |kind, value: &mut dyn FnMut() -> Value| {
            if snapshot
                .plugins
                .iter()
                .any(|plugin| plugin.manifest.subscriptions.wants(kind))
            {
                events.insert(kind, value());
            }
        };
        publish(SubscriptionKind::Host, &mut || {
            json!({
                "host": self.connection.identity.name,
                "read_only": self.connection.identity.read_only,
                "local": self.connection.identity.is_local(),
            })
        });
        publish(SubscriptionKind::Mode, &mut || {
            let mode = self.plugin_mode();
            json!({
                "mode": mode.as_deref().unwrap_or("NORMAL"),
                "copy_mode": self.copy_input.is_some(),
            })
        });
        publish(SubscriptionKind::Theme, &mut || {
            let theme = crate::config::theme::current(window, cx);
            json!({ "id": theme.id, "name": theme.name, "dark": theme.dark, "background": theme.background_color() })
        });
        let session_id = view.map(|view| view.session_id.as_str());
        let session_label = view.map(|view| view.label.as_str());
        publish(SubscriptionKind::Focus, &mut || {
            let active_pane = self.active_id();
            let block = active_pane.zip(*active_tab).and_then(|(id, tab)| {
                tab.layers
                    .iter()
                    .flat_map(|layer| &layer.blocks)
                    .find(|block| block.block_id == id)
            });
            let can_paste = !self.connection.identity.read_only
                && self.copy_input.is_none()
                && self.connection.session.commands.is_some()
                && active_pane
                    .is_some_and(|id| self.connection.pane_registry.terminals.get(id).is_some());
            json!({
                "host": self.connection.identity.name,
                "session_id": session_id,
                "session_label": session_label,
                "window_id": active_tab.map(|t| t.window_id.as_str()),
                "block_id": active_pane,
                "terminal": block.is_some_and(|block| block.is_terminal()),
                "can_paste": can_paste,
                "local": self.connection.identity.is_local(),
                "cwd": state.zip(block).and_then(|(state, block)| state.pane_cwd(block)),
                "program": state.zip(block).and_then(|(state, block)| state.pane_program(block)),
            })
        });
        publish(SubscriptionKind::Workspace, &mut || {
            let mut tabs = Vec::new();
            let mut sessions = Vec::new();
            if let Some(state) = state {
                let prefer_generated = cx
                    .global::<Preferences>()
                    .flag(rex_config::options::terminal::PREFER_GENERATED);
                if let Some(view) = view {
                    let active_id = active_tab.map(|tab| tab.window_id.as_str());
                    tabs = view.windows.iter().enumerate().map(|(index, tab)| json!({
                        "index": index + 1,
                        "window_id": tab.window_id,
                        "label": label(&self.connection.tab_display_title(state, tab, prefer_generated), &format!("Tab {}", index + 1)),
                        "active": Some(tab.window_id.as_str()) == active_id,
                        "panes": tab.layers.iter().map(|layer| layer.blocks.len()).sum::<usize>(),
                    })).collect();
                }
                sessions = state
                    .sessions
                    .iter()
                    .map(|session| {
                        json!({
                            "session_id": session.session_id, "label": session.label
                        })
                    })
                    .collect();
            }
            json!({
                "host": self.connection.identity.name,
                "session_id": session_id,
                "session_label": session_label,
                "sessions": sessions,
                "tabs": tabs,
            })
        });
        publish(SubscriptionKind::Activity, &mut || {
            let (working, attention) = self.activity_counts(cx);
            json!({
                "working": working,
                "attention": attention,
                "total": self.connection.activity.row_count(),
            })
        });
        publish(
            SubscriptionKind::Ports,
            &mut || json!({ "active_forwards": self.connection.port_forwards.read(cx).active_count() }),
        );
        plugins.publish_workspace(events);
    }

    fn plugin_mode(&self) -> Option<String> {
        if self.copy_input.is_some() {
            Some("COPY".into())
        } else {
            self.connection
                .session
                .keys
                .mode_hint(|action, args| self.can(action, args))
                .map(|(badge, _)| badge)
        }
    }

    fn bar_action(
        &mut self,
        origin: HostId,
        action: &BarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            BarAction::ToggleSidebar => self.toggle_sidebar(None, cx),
            BarAction::TogglePalette => self.toggle_action_sheet(
                Sheet::Commands(Box::new(picker::CommandPalette::new(
                    self.connection.identity.id,
                ))),
                String::new(),
                &mut Caller::Local,
                window,
                cx,
            ),
            BarAction::InspectPlugin(plugin) => self.inspect_plugin(Some(plugin.clone()), cx),
            BarAction::SelectTab(id) => {
                let Some(view) = self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|s| s.view.as_ref())
                else {
                    return;
                };
                let target = resolve_bar_tab(
                    origin,
                    id,
                    self.connection.identity.id,
                    self.local_tabs(view).map(|tab| tab.window_id.as_str()),
                );
                if let Some(target) = target {
                    self.choose_tab_from_input(target, window, cx);
                }
            }
        }
    }

    fn inspect_plugin(&mut self, plugin: Option<String>, cx: &mut Context<Self>) {
        if let Err(error) =
            crate::settings::open_plugin_inspector(self.settings_target(cx), plugin, cx)
        {
            self.connection_notice(Some(format!("{error:#}")), cx);
        }
    }

    pub(super) fn render_plugin_bars(
        &self,
        slot: Slot,
        c: Chrome,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let snapshot = cx.global::<Plugins>().snapshot();
        if !snapshot.has_bars(slot) {
            return Vec::new();
        }
        let prefer_generated = cx
            .global::<Preferences>()
            .flag(rex_config::options::terminal::PREFER_GENERATED);
        let session_name = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
            .map(|v| label(&v.label, "Session"))
            .unwrap_or_else(|| "No Session".into());
        let mode_badge = self.plugin_mode();
        let active_tab = self.tab();
        let active_pane = self.active_id();
        let cwd = self.connection.session.state.as_ref().and_then(|s| {
            let block = active_tab?
                .layers
                .iter()
                .flat_map(|l| &l.blocks)
                .find(|b| Some(b.block_id.as_str()) == active_pane)?;
            s.pane_cwd_label(block)
        });
        let tabs = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| {
                let view = s.view.as_ref()?;
                let active_id = active_tab.map(|t| t.window_id.as_str());
                Some(
                    self.local_tabs(view)
                        .enumerate()
                        .map(|(i, tab)| {
                            (
                                tab.window_id.clone(),
                                label(
                                    &self.connection.tab_display_title(s, tab, prefer_generated),
                                    &format!("Tab {}", i + 1),
                                ),
                                Some(tab.window_id.as_str()) == active_id,
                            )
                        })
                        .collect(),
                )
            })
            .unwrap_or_default();
        let (working_count, attention_count) = self.activity_counts(cx);
        let forwards_count = self.connection.port_forwards.read(cx).active_count();
        let origin = self.connection.identity.id;
        let ctx = BuiltinBarContext {
            dispatch: Rc::new(
                cx.listener(move |ui, action, window, cx| {
                    ui.bar_action(origin, action, window, cx)
                }),
            ),
            window,
            toolbar_hidden: snapshot.bars.hide_default_toolbar,
            sidebar_visible: self.appearance.sidebar.visible(),
            sidebar_right: cx.global::<Preferences>().window.toolbar_layout == ToolbarLayout::Right,
            host: &self.connection.identity.name,
            session_name: &session_name,
            mode_badge,
            cwd,
            tabs,
            working_count,
            attention_count,
            forwards_count,
        };
        render_slot_bars(
            slot,
            &ctx,
            c,
            &|plugin_id, surface_id| bind(slot, plugin_id, surface_id, None, cx),
            &snapshot,
        )
    }

    pub(super) fn perform_plugin_action(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            "rexorz.terminal.paste" => {
                self.paste_from_plugin(args, window, cx);
                true
            }
            "rexorz.source.open_split" => {
                self.open_plugin_source(args, window, cx);
                true
            }
            "rexorz.settings.plugins" => {
                self.open_settings(Some(action), cx);
                true
            }
            "rexorz.plugins.inspector" => {
                self.inspect_plugin(args["plugin_id"].as_str().map(str::to_owned), cx);
                true
            }
            "rexorz.plugins.right_sidebar.toggle" => {
                if let Some(visible) = self
                    .plugins
                    .toggle_right(&cx.global::<Plugins>().snapshot())
                {
                    if !visible {
                        self.hide_plugin_dock(window, cx);
                    }
                    cx.notify();
                }
                true
            }
            "rexorz.plugins.reload" => {
                cx.global::<Plugins>().reload();
                self.dismiss_plugin_overlay(window, cx);
                self.connection_notice(Some("Reloaded Rexorz UI plugins and bars".into()), cx);
                true
            }
            "rexorz.plugin.open" => {
                let (Some(plugin_id), Some(surface_id)) =
                    (args["plugin"].as_str(), args["surface"].as_str())
                else {
                    return true;
                };
                match args["slot"].as_str() {
                    Some("hud") => {
                        if self
                            .plugins
                            .open_hud(plugin_id, surface_id, cx.global::<Plugins>())
                        {
                            cx.notify();
                        }
                    }
                    _ => {
                        Plugins::open_window(plugin_id, surface_id, cx);
                    }
                }
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HostId, resolve_bar_tab};

    #[test]
    fn compact_tabs_follow_identity_across_reordering_and_ignore_stale_clicks() {
        let origin = HostId(1);
        let click = |host, tabs: [&str; 2]| resolve_bar_tab(origin, "b", host, tabs.into_iter());
        assert_eq!(click(origin, ["a", "b"]).as_deref(), Some("b"));
        assert_eq!(click(origin, ["b", "a"]).as_deref(), Some("b"));
        assert_eq!(click(origin, ["a", "c"]), None);
        assert_eq!(click(HostId(2), ["a", "b"]), None);
    }
}
