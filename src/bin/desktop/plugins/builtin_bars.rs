use super::{
    manifest::{BarSpec, BarWidget, BarZone, Slot, plugin_widget},
    protocol::{Tone, UiAction},
    render::{ActionDispatch, render_node, tone_color},
    supervisor::{PluginRuntimeState, PluginSnapshot, PluginStatus},
};
use crate::workspace::workspace_ui::{Chrome, hint, menu_icon, sidebar_icon, window_controls};
use gpui::{
    AnyElement, Decorations, FontWeight, MouseButton, SharedString, Window, WindowControlArea, div,
    prelude::*, px, rgb,
};

pub(crate) struct BuiltinBarContext<'a> {
    pub(crate) window: &'a Window,
    pub(crate) toolbar_hidden: bool,
    pub(crate) sidebar_visible: bool,
    pub(crate) sidebar_right: bool,
    pub(crate) host: &'a str,
    pub(crate) session_name: &'a str,
    pub(crate) mode_badge: Option<String>,
    pub(crate) cwd: Option<String>,
    pub(crate) tabs: Vec<(String, String, bool)>,
    pub(crate) working_count: usize,
    pub(crate) attention_count: usize,
    pub(crate) forwards_count: usize,
}

pub(crate) fn render_slot_bars(
    slot: Slot,
    ctx: &BuiltinBarContext<'_>,
    c: Chrome,
    dispatch_for: &impl Fn(&str, &str) -> ActionDispatch,
    snapshot: &PluginSnapshot,
) -> Vec<AnyElement> {
    let specs: &[BarSpec] = match slot {
        Slot::TopBar => &snapshot.bars.top_bar,
        Slot::BottomBar => &snapshot.bars.bottom_bar,
        _ => &[],
    };

    let mut rows = Vec::new();
    let mut explicitly_placed = std::collections::HashSet::new();

    for (bar_idx, bar) in specs.iter().enumerate() {
        let prefix = format!("{slot:?}-bar-{bar_idx}");
        let left = render_zone(
            &bar.left,
            ctx,
            (slot, snapshot),
            c,
            dispatch_for,
            &mut explicitly_placed,
            &format!("{prefix}-l"),
        );
        let center = render_zone(
            &bar.center,
            ctx,
            (slot, snapshot),
            c,
            dispatch_for,
            &mut explicitly_placed,
            &format!("{prefix}-c"),
        );
        let right = render_zone(
            &bar.right,
            ctx,
            (slot, snapshot),
            c,
            dispatch_for,
            &mut explicitly_placed,
            &format!("{prefix}-r"),
        );
        rows.push(bar_container(
            &format!("{prefix}-{}", bar.id),
            bar.clamped_height(),
            (slot, ctx.toolbar_hidden),
            left,
            center,
            right,
            c,
        ));
    }

    let mut auto_left = Vec::new();
    let mut auto_center = Vec::new();
    let mut auto_right = Vec::new();
    let mut plugin_surfaces: Vec<_> = snapshot
        .plugins
        .iter()
        .filter(|plugin| plugin.manifest.enabled)
        .flat_map(|plugin| {
            plugin
                .manifest
                .surfaces
                .iter()
                .filter(move |surface| surface.slot == slot)
                .map(move |surface| (plugin, surface))
        })
        .collect();
    plugin_surfaces
        .sort_by_key(|(plugin, surface)| (surface.priority, &plugin.manifest.id, &surface.id));

    for (idx, (plugin, surface)) in plugin_surfaces.into_iter().enumerate() {
        let pair = (plugin.manifest.id.clone(), surface.id.clone());
        if explicitly_placed.contains(&pair) {
            continue;
        }
        let el = if let Some(rendered) = plugin.surfaces.get(&surface.id) {
            let dispatch = dispatch_for(&plugin.manifest.id, &surface.id);
            Some(render_node(
                rendered,
                c,
                &dispatch,
                &format!("{slot:?}-auto-bar-{idx}"),
                idx,
            ))
        } else if matches!(
            plugin.status,
            PluginStatus::Failed | PluginStatus::BackingOff
        ) {
            Some(plugin_error_pill(
                &format!("{slot:?}-auto-error-{idx}"),
                plugin,
                c,
                dispatch_for("__builtin", "plugin-error"),
            ))
        } else {
            None
        };
        if let Some(el) = el {
            match surface.zone {
                BarZone::Left => auto_left.push(el),
                BarZone::Center => auto_center.push(el),
                BarZone::Right => auto_right.push(el),
            }
        }
    }

    if !auto_left.is_empty() || !auto_center.is_empty() || !auto_right.is_empty() {
        rows.push(bar_container(
            match slot {
                Slot::TopBar => "plugin-top-bar",
                _ => "plugin-bottom-bar",
            },
            26.0,
            (slot, ctx.toolbar_hidden),
            auto_left,
            auto_center,
            auto_right,
            c,
        ));
    }

    rows
}

fn bar_container(
    id: &str,
    height: f32,
    (slot, toolbar_hidden): (Slot, bool),
    left: Vec<AnyElement>,
    center: Vec<AnyElement>,
    right: Vec<AnyElement>,
    c: Chrome,
) -> AnyElement {
    let mut bar = div()
        .id(SharedString::from(format!("rex-bar-{slot:?}-{id}")))
        .h(px(height))
        .w_full()
        .px(px(8.))
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(8.))
        .overflow_hidden()
        .relative()
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    crate::workspace::workspace_ui::paint_window_surface(
                        bounds,
                        rgb(c.panel),
                        window,
                    );
                },
            )
            .absolute()
            .inset_0(),
        )
        .text_size(px(11.));
    bar = match slot {
        Slot::TopBar => bar.border_b_1().border_color(rgb(c.line)),
        _ => bar.border_t_1().border_color(rgb(c.line)),
    };
    if toolbar_hidden && slot == Slot::TopBar {
        bar = bar
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |event, window, _| {
                if event.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            });
    }
    let zone = || {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .overflow_hidden()
    };
    bar.child(zone().flex_1().children(left))
        .child(zone().justify_center().children(center))
        .child(zone().flex_1().justify_end().children(right))
        .into_any_element()
}

fn render_zone(
    items: &[String],
    ctx: &BuiltinBarContext<'_>,
    (slot, snapshot): (Slot, &PluginSnapshot),
    c: Chrome,
    dispatch_for: &impl Fn(&str, &str) -> ActionDispatch,
    placed: &mut std::collections::HashSet<(String, String)>,
    prefix: &str,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        if let Some((plugin_id, surface_filter)) = plugin_widget(item) {
            if let Some(plugin) = snapshot
                .plugins
                .iter()
                .find(|p| p.manifest.enabled && p.manifest.id == plugin_id)
            {
                let surface = if let Some(sid) = surface_filter {
                    plugin.manifest.surface(sid)
                } else {
                    plugin.manifest.surfaces.iter().find(|s| s.slot == slot)
                };
                if let Some(surface) = surface.filter(|surface| surface.slot == slot) {
                    placed.insert((plugin.manifest.id.clone(), surface.id.clone()));
                    if let Some(rendered) = plugin.surfaces.get(&surface.id) {
                        let dispatch = dispatch_for(&plugin.manifest.id, &surface.id);
                        out.push(render_node(
                            rendered,
                            c,
                            &dispatch,
                            &format!("{prefix}-{idx}"),
                            idx,
                        ));
                    } else if matches!(
                        plugin.status,
                        PluginStatus::Failed | PluginStatus::BackingOff
                    ) {
                        out.push(plugin_error_pill(
                            &format!("{prefix}-error-{idx}"),
                            plugin,
                            c,
                            dispatch_for("__builtin", "plugin-error"),
                        ));
                    }
                }
            }
            continue;
        }
        if let Some(widget) = render_builtin_widget(item, ctx, c, dispatch_for, prefix, idx) {
            out.push(widget);
        }
    }
    out
}

fn render_builtin_widget(
    name: &str,
    ctx: &BuiltinBarContext<'_>,
    c: Chrome,
    dispatch_for: &impl Fn(&str, &str) -> ActionDispatch,
    prefix: &str,
    idx: usize,
) -> Option<AnyElement> {
    let key = SharedString::from(format!("{prefix}-w-{idx}"));
    let widget = BarWidget::named(name)?;
    match widget {
        BarWidget::SidebarToggle | BarWidget::PaletteButton => {
            let sidebar = widget == BarWidget::SidebarToggle;
            let (title, action, icon) = if sidebar {
                (
                    if ctx.sidebar_visible {
                        "Hide Sidebar"
                    } else {
                        "Show Sidebar"
                    },
                    "client.sidebar.toggle",
                    sidebar_icon(ctx.sidebar_right),
                )
            } else {
                ("Command Palette", "client.palette.toggle", menu_icon())
            };
            let dispatch = dispatch_for("__builtin", name);
            Some(
                div()
                    .id(key)
                    .size(px(22.))
                    .flex_shrink_0()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(sidebar && ctx.sidebar_visible, |s| s.bg(rgb(c.selected)))
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .tooltip(move |w, cx| hint(title, w, cx))
                    .child(icon)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        dispatch(
                            UiAction::RexAction {
                                action: action.into(),
                                args: serde_json::Value::Null,
                            },
                            window,
                            cx,
                        )
                    })
                    .into_any_element(),
            )
        }
        BarWidget::WindowControls => {
            (matches!(ctx.window.window_decorations(), Decorations::Client { .. })
                && !ctx.window.is_fullscreen())
            .then(|| window_controls(ctx.window, c.text, c.hover))
        }
        BarWidget::ModeBadge => {
            let label = ctx.mode_badge.as_deref().unwrap_or("NORMAL");
            let tone = if ctx.mode_badge.is_some() {
                Tone::Warn
            } else {
                Tone::Accent
            };
            Some(status_pill(label, tone, c))
        }
        BarWidget::HostPill => Some(status_pill(ctx.host, Tone::Neutral, c)),
        BarWidget::SessionName => Some(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(c.text))
                .truncate()
                .child(ctx.session_name.to_owned())
                .into_any_element(),
        ),
        BarWidget::CwdShort => ctx.cwd.as_ref().map(|cwd| {
            div()
                .text_color(rgb(c.muted))
                .truncate()
                .child(cwd.clone())
                .into_any_element()
        }),
        BarWidget::TabsCompact => {
            let dispatch = dispatch_for("__builtin", "tabs");
            let mut row = div().flex().items_center().gap(px(4.));
            for (i, (_id, title, active)) in ctx.tabs.iter().enumerate() {
                let tab_key = SharedString::from(format!("{key}-t-{i}"));
                let d = dispatch.clone();
                let tab_index = i + 1;
                row = row.child(
                    div()
                        .id(tab_key)
                        .cursor_pointer()
                        .px(px(7.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .when(*active, |s| {
                            s.bg(rgb(c.selected)).font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!*active, |s| s.text_color(rgb(c.muted)))
                        .hover(move |s| s.bg(rgb(c.hover)))
                        .child(format!("{tab_index}:{title}"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| {
                            d(
                                UiAction::RexAction {
                                    action: "client.tab.goto".into(),
                                    args: serde_json::json!({"index": tab_index}),
                                },
                                window,
                                cx,
                            );
                        }),
                );
            }
            Some(row.into_any_element())
        }
        BarWidget::ActivitySummary => {
            if ctx.attention_count == 0 && ctx.working_count == 0 {
                return None;
            }
            let (text, tone) = if ctx.attention_count > 0 {
                (
                    format!(
                        "{} attention · {} working",
                        ctx.attention_count, ctx.working_count
                    ),
                    Tone::Warn,
                )
            } else {
                (format!("{} working", ctx.working_count), Tone::Info)
            };
            Some(status_pill(&text, tone, c))
        }
        BarWidget::PortsPill => (ctx.forwards_count > 0)
            .then(|| status_pill(&format!("{} fwd", ctx.forwards_count), Tone::Ok, c)),
        BarWidget::Clock => {
            let now = time::OffsetDateTime::now_utc();
            let formatted = format!("{:02}:{:02}Z", now.hour(), now.minute());
            Some(
                div()
                    .text_color(rgb(c.muted))
                    .font_family("monospace")
                    .child(formatted)
                    .into_any_element(),
            )
        }
    }
}

fn status_pill(text: &str, tone: Tone, c: Chrome) -> AnyElement {
    let fg = tone_color(tone, None, c);
    div()
        .flex_shrink_0()
        .px(px(7.))
        .py(px(1.))
        .rounded_full()
        .bg(rgb(c.tab_well))
        .text_color(rgb(fg))
        .font_weight(FontWeight::MEDIUM)
        .child(text.to_owned())
        .into_any_element()
}

fn plugin_error_pill(
    id: &str,
    plugin: &PluginRuntimeState,
    c: Chrome,
    dispatch: ActionDispatch,
) -> AnyElement {
    let name = &plugin.manifest.name;
    let label = match plugin.status {
        PluginStatus::BackingOff => format!("{name}: restarting"),
        _ => format!("{name}: error"),
    };
    let plugin_id = plugin.manifest.id.clone();
    div()
        .id(SharedString::from(id.to_owned()))
        .cursor_pointer()
        .tooltip(|w, cx| hint("Open Plugin Inspector", w, cx))
        .child(status_pill(&label, Tone::Danger, c))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            dispatch(
                UiAction::RexAction {
                    action: "rexorz.plugins.inspector".into(),
                    args: serde_json::json!({"plugin_id": plugin_id}),
                },
                window,
                cx,
            );
        })
        .into_any_element()
}
