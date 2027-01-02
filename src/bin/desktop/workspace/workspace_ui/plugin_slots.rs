use super::{Caller, Chrome, HostId, Sheet, WorkspaceUi, chrome, hint, label, picker, selection};
use crate::config::preferences::Preferences;
use crate::plugins::{
    Plugins,
    api::{BlockMount, Endpoint, WindowRoutes},
    builtin_bars::{BarAction, BuiltinBarContext, render_slot_bars},
    manifest::{BarZone, Slot, SubscriptionKind},
    protocol::{BlockTarget, UiAction},
    render::{ActionDispatch, render_node},
    supervisor::WorkspaceEvents,
};
use gpui::{
    AnyElement, AnyWindowHandle, App, Context, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px, rgb,
};
use rex_api::workspace::WorkspaceBlock;
use rex_config::preferences::ToolbarLayout;
use serde_json::{Value, json};
use std::{collections::HashMap, rc::Rc};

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

pub(super) struct PluginUiState {
    pub(super) left_panel: Option<(String, String)>,
    pub(super) right_panel: Option<(String, String)>,
    pub(super) right_hidden: bool,
    right_focus: FocusHandle,
    pub(super) overlay: Option<(Slot, String, String)>,
}

impl PluginUiState {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            left_panel: None,
            right_panel: None,
            right_hidden: false,
            right_focus: cx.focus_handle(),
            overlay: None,
        }
    }
}

impl WorkspaceUi {
    pub(super) fn dismiss_plugin_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.plugins.overlay.take().is_none() {
            return false;
        }
        self.focus_terminal(window, cx);
        cx.notify();
        true
    }

    pub(super) fn refresh_plugin_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = cx.global::<Plugins>().snapshot();
        if self
            .plugins
            .overlay
            .as_ref()
            .is_some_and(|(slot, plugin, surface)| {
                !snapshot.plugins.iter().any(|entry| {
                    entry.manifest.enabled
                        && entry.manifest.id == *plugin
                        && entry
                            .manifest
                            .surface(surface)
                            .is_some_and(|spec| spec.slot == *slot)
                })
            })
        {
            self.dismiss_plugin_overlay(window, cx);
        }
        if !snapshot.has_slot(Slot::RightSidebar) {
            self.hide_plugin_dock(window, cx);
        }
    }

    pub(super) fn hide_plugin_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_sidebar_drag(true);
        if self.plugins.right_focus.contains_focused(window, cx) {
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

    fn open_plugin_overlay(
        &mut self,
        slot: Slot,
        plugin: &str,
        surface: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = cx.global::<Plugins>().snapshot();
        if !snapshot.plugins.iter().any(|entry| {
            entry.manifest.enabled
                && entry.manifest.id == plugin
                && entry
                    .manifest
                    .surface(surface)
                    .is_some_and(|spec| spec.slot == slot)
        }) {
            return;
        }
        let key = (slot, plugin.to_owned(), surface.to_owned());
        if self.plugins.overlay.as_ref() == Some(&key) && slot == Slot::Popover {
            self.dismiss_plugin_overlay(window, cx);
        } else {
            self.plugins.overlay = Some(key);
            cx.global::<Plugins>()
                .send_ui_event(plugin, surface, None, "open".into(), Value::Null);
        }
        cx.notify();
    }

    pub(super) fn plugin_dispatch(
        &self,
        plugin_id: &str,
        surface_id: &str,
        cx: &Context<Self>,
    ) -> ActionDispatch {
        self.plugin_dispatch_for(plugin_id, surface_id, None, cx)
    }

    pub(super) fn plugin_dispatch_for(
        &self,
        plugin_id: &str,
        surface_id: &str,
        target: Option<BlockTarget>,
        cx: &Context<Self>,
    ) -> ActionDispatch {
        let view = cx.entity();
        let plugin_id = plugin_id.to_owned();
        let surface_id = surface_id.to_owned();
        Rc::new(move |action, window, cx| match action {
            UiAction::RexAction { action, args } => {
                if cx.global::<Plugins>().allows_action(&plugin_id, &action) {
                    view.update(cx, |ui, cx| ui.act(&action, &args, window, cx));
                }
            }
            UiAction::OpenPopover { surface } => {
                view.update(cx, |ui, cx| {
                    ui.open_plugin_overlay(Slot::Popover, &plugin_id, &surface, window, cx)
                });
            }
            UiAction::OpenHud { surface } => {
                view.update(cx, |ui, cx| {
                    ui.open_plugin_overlay(Slot::Hud, &plugin_id, &surface, window, cx)
                });
            }
            UiAction::OpenWindow { surface } => {
                if Plugins::open_window(&plugin_id, &surface, cx) {
                    view.update(cx, |ui, cx| {
                        if ui.plugins.overlay.as_ref().is_some_and(|(slot, p, s)| {
                            *slot == Slot::Popover && p == &plugin_id && s == &surface_id
                        }) {
                            ui.dismiss_plugin_overlay(window, cx);
                        }
                    });
                }
            }
            UiAction::CloseSurface { surface } => {
                view.update(cx, |ui, cx| {
                    if ui
                        .plugins
                        .overlay
                        .as_ref()
                        .is_some_and(|(_, p, s)| p == &plugin_id && s == &surface)
                    {
                        ui.dismiss_plugin_overlay(window, cx);
                    }
                });
                Plugins::close_window(&plugin_id, &surface, cx);
            }
            UiAction::PluginEvent { event, payload } => {
                cx.global::<Plugins>().send_ui_event(
                    &plugin_id,
                    &surface_id,
                    target.clone(),
                    event,
                    payload,
                );
            }
        })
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
            sidebar_visible: self.sidebar_visible,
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
            &|plugin_id, surface_id| self.plugin_dispatch(plugin_id, surface_id, cx),
            &snapshot,
        )
    }

    pub(super) fn render_left_sidebar_dock(
        &self,
        c: Chrome,
        current: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let custom = cx.global::<Plugins>().sidebar_surfaces(Slot::LeftSidebar);
        if custom.is_empty() {
            return self.activity_sidebar(c, current, cx);
        }
        let active_custom = self.plugins.left_panel.as_ref().and_then(|(pid, sid)| {
            custom
                .iter()
                .find(|item| &item.plugin_id == pid && &item.surface_id == sid)
                .cloned()
        });

        let mut rail = div()
            .w(px(30.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .py(px(4.))
            .border_r_1()
            .border_color(rgb(c.line))
            .child(
                div()
                    .id("sidebar-rail-builtin")
                    .size(px(24.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(active_custom.is_none(), |s| s.bg(rgb(c.selected)))
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .tooltip(|w, cx| hint("Sessions & Status", w, cx))
                    .child("S")
                    .on_click(cx.listener(|ui, _, _, cx| {
                        ui.plugins.left_panel = None;
                        cx.notify();
                    })),
            );

        for (i, item) in custom.iter().enumerate() {
            let selected = active_custom.as_ref().is_some_and(|active| {
                active.plugin_id == item.plugin_id && active.surface_id == item.surface_id
            });
            let target = (item.plugin_id.clone(), item.surface_id.clone());
            rail = rail.child(
                div()
                    .id(("sidebar-rail-left", i))
                    .size(px(24.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(selected, |s| s.bg(rgb(c.selected)))
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .child(item.icon.clone())
                    .on_click(cx.listener(move |ui, _, _, cx| {
                        ui.plugins.left_panel = Some(target.clone());
                        cx.notify();
                    })),
            );
        }

        let body = if let Some(active) = active_custom {
            let dispatch = self.plugin_dispatch(&active.plugin_id, &active.surface_id, cx);
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .p(px(6.))
                .gap(px(6.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(active.title),
                )
                .child(if let Some(tree) = active.tree {
                    render_node(
                        &tree,
                        c,
                        &dispatch,
                        &format!("left-sb-{}:{}", active.plugin_id, active.surface_id),
                        0,
                    )
                } else {
                    div()
                        .text_color(rgb(c.muted))
                        .child(active.last_error.unwrap_or_else(|| "Loading…".into()))
                        .into_any_element()
                })
                .into_any_element()
        } else {
            self.activity_sidebar(c, current, cx)
        };

        div()
            .size_full()
            .flex()
            .flex_row()
            .min_h_0()
            .child(rail)
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child(body),
            )
            .into_any_element()
    }

    pub(super) fn render_right_sidebar_dock(
        &self,
        width: f32,
        c: Chrome,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if width <= 0. {
            return None;
        }
        let custom = cx.global::<Plugins>().sidebar_surfaces(Slot::RightSidebar);
        if custom.is_empty() {
            return None;
        }
        let active = self
            .plugins
            .right_panel
            .as_ref()
            .and_then(|(pid, sid)| {
                custom
                    .iter()
                    .find(|item| &item.plugin_id == pid && &item.surface_id == sid)
                    .cloned()
            })
            .or_else(|| custom.first().cloned())?;

        let dispatch = self.plugin_dispatch(&active.plugin_id, &active.surface_id, cx);
        let mut header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(active.title),
            );
        if custom.len() > 1 {
            let mut switcher = div().flex().items_center().gap(px(2.));
            for (i, item) in custom.iter().enumerate() {
                let target = (item.plugin_id.clone(), item.surface_id.clone());
                let is_active =
                    item.plugin_id == active.plugin_id && item.surface_id == active.surface_id;
                switcher = switcher.child(
                    div()
                        .id(("right-sb-switch", i))
                        .size(px(20.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .when(is_active, |el| el.bg(rgb(c.selected)))
                        .hover(move |el| el.bg(rgb(c.hover)))
                        .child(item.icon.clone())
                        .on_click(cx.listener(move |ui, _, _, cx| {
                            ui.plugins.right_panel = Some(target.clone());
                            cx.notify();
                        })),
                );
            }
            header = header.child(switcher);
        }

        Some(
            div()
                .id("right-plugin-dock")
                .track_focus(&self.plugins.right_focus)
                .w(px(width))
                .flex_shrink_0()
                .h_full()
                .flex()
                .flex_col()
                .relative()
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            chrome::paint_window_surface(
                                bounds,
                                gpui::rgba((c.panel << 8) | u32::from(c.background_alpha)),
                                window,
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .p(px(8.))
                .gap(px(6.))
                .child(header)
                .child(
                    div()
                        .id("right-sb-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(if let Some(tree) = active.tree {
                            render_node(
                                &tree,
                                c,
                                &dispatch,
                                &format!("right-sb-{}:{}", active.plugin_id, active.surface_id),
                                0,
                            )
                        } else {
                            div()
                                .text_color(rgb(c.muted))
                                .child(active.last_error.unwrap_or_else(|| "Loading…".into()))
                                .into_any_element()
                        }),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_plugin_overlays(
        &self,
        c: Chrome,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (slot, pid, sid) = self.plugins.overlay.as_ref()?;
        let snapshot = cx.global::<Plugins>().snapshot();
        let plugin = snapshot
            .plugins
            .iter()
            .find(|plugin| &plugin.manifest.id == pid)?;
        let spec = plugin
            .manifest
            .surface(sid)
            .filter(|spec| spec.slot == *slot)?;
        let is_hud = *slot == Slot::Hud;
        let viewport = window.viewport_size();
        let width = spec
            .width
            .unwrap_or(if is_hud { 520. } else { 320. })
            .clamp(180., 900.)
            .min((f32::from(viewport.width) - 28.).max(0.));
        let height = (f32::from(viewport.height) - 64.).clamp(0., if is_hud { 560. } else { 460. });
        let anchor = spec
            .anchor
            .as_deref()
            .and_then(|id| plugin.manifest.surface(id));
        let anchor_top = anchor.is_some_and(|anchor| anchor.slot == Slot::TopBar);
        let zone = anchor.map_or(BarZone::Right, |anchor| anchor.zone);
        let dispatch = self.plugin_dispatch(pid, sid, cx);
        let body = if let Some(tree) = plugin.surfaces.get(sid) {
            render_node(tree, c, &dispatch, &format!("overlay-{pid}:{sid}"), 0)
        } else {
            div()
                .text_color(rgb(c.muted))
                .child(
                    plugin
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "Waiting for plugin surface…".into()),
                )
                .into_any_element()
        };

        Some(
            div()
                .id("plugin-overlay-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .when(is_hud, |el| {
                    el.flex().items_center().justify_center().child(
                        gpui::canvas(
                            |_, _, _| (),
                            |bounds, (), window, _| {
                                chrome::paint_window_surface(
                                    bounds,
                                    gpui::rgba(0x00000066),
                                    window,
                                );
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ui, _, window, cx| {
                        ui.dismiss_plugin_overlay(window, cx);
                    }),
                )
                .child(
                    div()
                        .id("plugin-overlay-card")
                        .when(!is_hud, |el| {
                            let placed = match zone {
                                BarZone::Left => el.left(px(14.)),
                                BarZone::Center => el.left((viewport.width - px(width)) / 2.),
                                BarZone::Right => el.right(px(14.)),
                            };
                            placed
                                .absolute()
                                .when(anchor_top, |s| s.top(px(34.)))
                                .when(!anchor_top, |s| s.bottom(px(34.)))
                        })
                        .w(px(width))
                        .max_h(px(height))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(c.line))
                        .bg(rgb(c.panel))
                        .shadow_lg()
                        .p(px(10.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(plugin.title(spec).to_owned()),
                                )
                                .child(
                                    div()
                                        .id("plugin-overlay-close")
                                        .cursor_pointer()
                                        .px_1()
                                        .rounded(px(4.))
                                        .hover(move |s| s.bg(rgb(c.hover)))
                                        .child("×")
                                        .on_click(cx.listener(|ui, _, window, cx| {
                                            ui.dismiss_plugin_overlay(window, cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .id("plugin-overlay-body")
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(body),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn can_plugin_action(action: &str) -> Option<bool> {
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
        .then_some(true)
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
                if cx
                    .global::<Plugins>()
                    .snapshot()
                    .has_slot(Slot::RightSidebar)
                {
                    self.plugins.right_hidden = !self.plugins.right_hidden;
                    if self.plugins.right_hidden {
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
                        self.open_plugin_overlay(Slot::Hud, plugin_id, surface_id, window, cx)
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

    pub(super) fn plugin_palette_choices(&self, cx: &gpui::App) -> Vec<(String, String, Value)> {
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
        if cx
            .global::<Plugins>()
            .snapshot()
            .has_slot(Slot::RightSidebar)
        {
            items.push((
                if self.plugins.right_hidden {
                    "Show Right Plugin Sidebar"
                } else {
                    "Hide Right Plugin Sidebar"
                }
                .into(),
                "rexorz.plugins.right_sidebar.toggle".to_owned(),
                Value::Null,
            ));
        }
        for (plugin_id, surface_id, title, slot) in cx.global::<Plugins>().palette_surfaces() {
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

    pub(super) fn render_pane_plugin_slot(
        &self,
        slot: Slot,
        block: &WorkspaceBlock,
        selected: bool,
        c: Chrome,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let (program, cwd) = self
            .connection
            .session
            .state
            .as_ref()
            .map(|s| (s.pane_program(block), s.pane_cwd(block)))
            .unwrap_or((None, None));
        let matches = cx.global::<Plugins>().pane_surfaces(
            slot,
            program,
            &block.label,
            cwd,
            &block.creator_name,
            selected,
        );
        matches
            .into_iter()
            .map(|(pid, sid, tree)| {
                let dispatch = self.plugin_dispatch(&pid, &sid, cx);
                let prefix =
                    SharedString::from(format!("pane-{}-{slot:?}-{pid}:{sid}", block.block_id));
                render_node(&tree, c, &dispatch, &prefix, 0)
            })
            .collect()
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
