use super::{Change, Key, PluginUiState, Surface, surfaces};
use crate::{
    auxiliary::paint_window_surface,
    plugins::{
        Plugins,
        manifest::{BarZone, Slot},
        protocol::BlockTarget,
        render::{ActionDispatch, render_node},
        supervisor::PluginSnapshot,
    },
    presentation::{Chrome, hint},
    workspace::workspace_ui::WorkspaceUi,
};
use gpui::{
    AnyElement, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, rgb,
};
use rex_api::workspace::{WorkspaceBlock, WorkspaceState};
use std::rc::Rc;

pub(in crate::workspace::workspace_ui) fn bind(
    slot: Slot,
    plugin: &str,
    surface: &str,
    target: Option<BlockTarget>,
    cx: &Context<WorkspaceUi>,
) -> ActionDispatch {
    let view = cx.weak_entity();
    let key = Key::new(slot, plugin, surface);
    Rc::new(move |action, window, cx| {
        let _ = view.update(cx, |ui, cx| {
            match ui.plugins.dispatch(&key, target.as_ref(), action, cx) {
                Change::None => {}
                Change::Opened => cx.notify(),
                Change::Dismissed => {
                    ui.focus_terminal(window, cx);
                    cx.notify();
                }
                Change::Run(action, args) => ui.act(&action, &args, window, cx),
            }
        });
    })
}

fn panel_button(
    (plugin, spec): Surface<'_>,
    index: usize,
    active: Option<Surface<'_>>,
    c: Chrome,
    cx: &Context<WorkspaceUi>,
) -> impl IntoElement + use<> {
    let key = Key::new(spec.slot, &plugin.manifest.id, &spec.id);
    let selected = active.is_some_and(|item| key.matches(item));
    let icon = spec
        .icon
        .clone()
        .unwrap_or_else(|| plugin.title(spec).chars().next().unwrap_or('P').to_string());
    let (name, size, radius) = if spec.slot == Slot::LeftSidebar {
        ("sidebar-rail-left", 24., 5.)
    } else {
        ("right-sb-switch", 20., 4.)
    };
    div()
        .id((name, index))
        .size(px(size))
        .rounded(px(radius))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(selected, |s| s.bg(rgb(c.selected)))
        .hover(move |s| s.bg(rgb(c.hover)))
        .child(icon)
        .on_click(cx.listener(move |ui, _, _, cx| {
            if ui.plugins.select(&key, &cx.global::<Plugins>().snapshot()) {
                cx.notify();
            }
        }))
}

fn surface_body((plugin, spec): Surface<'_>, c: Chrome, cx: &Context<WorkspaceUi>) -> AnyElement {
    let (prefix, waiting) = match spec.slot {
        Slot::LeftSidebar => ("left-sb", "Loading…"),
        Slot::RightSidebar => ("right-sb", "Loading…"),
        _ => ("overlay", "Waiting for plugin surface…"),
    };
    let Some(tree) = plugin.surfaces.get(&spec.id) else {
        return div()
            .text_color(rgb(c.muted))
            .child(plugin.last_error.clone().unwrap_or_else(|| waiting.into()))
            .into_any_element();
    };
    let plugin_id = &plugin.manifest.id;
    let dispatch = bind(spec.slot, plugin_id, &spec.id, None, cx);
    render_node(
        tree,
        c,
        &dispatch,
        &format!("{prefix}-{plugin_id}:{}", spec.id),
        0,
    )
}

impl PluginUiState {
    pub(in crate::workspace::workspace_ui) fn left_panel(
        &self,
        snapshot: &PluginSnapshot,
        c: Chrome,
        cx: &Context<WorkspaceUi>,
    ) -> Option<AnyElement> {
        let active @ (plugin, spec) = self.selected(Slot::LeftSidebar, snapshot)?;
        Some(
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
                        .child(plugin.title(spec).to_owned()),
                )
                .child(surface_body(active, c, cx))
                .into_any_element(),
        )
    }

    pub(in crate::workspace::workspace_ui) fn left_dock(
        &self,
        snapshot: &PluginSnapshot,
        body: AnyElement,
        c: Chrome,
        cx: &Context<WorkspaceUi>,
    ) -> AnyElement {
        let mut custom = surfaces(snapshot, Slot::LeftSidebar).peekable();
        if custom.peek().is_none() {
            return body;
        }
        let selected = self.selected(Slot::LeftSidebar, snapshot);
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
                    .when(selected.is_none(), |s| s.bg(rgb(c.selected)))
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .tooltip(|w, cx| hint("Sessions & Status", w, cx))
                    .child("S")
                    .on_click(cx.listener(|ui, _, _, cx| {
                        if ui.plugins.select_activity() {
                            cx.notify();
                        }
                    })),
            );
        for (index, item) in custom.enumerate() {
            rail = rail.child(panel_button(item, index, selected, c, cx));
        }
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

    pub(in crate::workspace::workspace_ui) fn right_dock(
        &self,
        snapshot: &PluginSnapshot,
        width: f32,
        focus: &FocusHandle,
        c: Chrome,
        cx: &Context<WorkspaceUi>,
    ) -> Option<AnyElement> {
        if width <= 0. {
            return None;
        }
        let active @ (plugin, spec) = self.selected(Slot::RightSidebar, snapshot)?;
        let mut header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(plugin.title(spec).to_owned()),
            );
        if surfaces(snapshot, Slot::RightSidebar).nth(1).is_some() {
            let mut switcher = div().flex().items_center().gap(px(2.));
            for (index, item) in surfaces(snapshot, Slot::RightSidebar).enumerate() {
                switcher = switcher.child(panel_button(item, index, Some(active), c, cx));
            }
            header = header.child(switcher);
        }
        Some(
            div()
                .id("right-plugin-dock")
                .track_focus(focus)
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
                            paint_window_surface(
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
                        .child(surface_body(active, c, cx)),
                )
                .into_any_element(),
        )
    }

    pub(in crate::workspace::workspace_ui) fn overlay(
        &self,
        snapshot: &PluginSnapshot,
        c: Chrome,
        window: &Window,
        cx: &Context<WorkspaceUi>,
    ) -> Option<AnyElement> {
        let (plugin, spec) = self.overlay.as_ref()?.resolve(snapshot)?;
        let is_hud = spec.slot == Slot::Hud;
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
        let body = surface_body((plugin, spec), c, cx);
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
                                paint_window_surface(bounds, gpui::rgba(0x00000066), window);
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
}

pub(in crate::workspace::workspace_ui) fn pane_slot(
    state: Option<&WorkspaceState>,
    slot: Slot,
    block: &WorkspaceBlock,
    selected: bool,
    c: Chrome,
    cx: &Context<WorkspaceUi>,
) -> Vec<AnyElement> {
    let (program, cwd) = state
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
            let dispatch = bind(slot, &pid, &sid, None, cx);
            let prefix =
                SharedString::from(format!("pane-{}-{slot:?}-{pid}:{sid}", block.block_id));
            render_node(&tree, c, &dispatch, &prefix, 0)
        })
        .collect()
}
