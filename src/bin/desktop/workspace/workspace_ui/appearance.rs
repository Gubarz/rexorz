use super::*;
use crate::settings::options::appearance as opt;
use gpui::{
    App, DispatchPhase, HitboxBehavior, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    ScrollDelta, ScrollWheelEvent, TouchPhase, WindowBackgroundAppearance,
};
use std::time::{Duration, Instant};

async fn apply_theme_color(
    args: &Value,
    cx: &mut gpui::AsyncWindowContext,
) -> anyhow::Result<Value> {
    use anyhow::Context as _;
    use serde::Deserialize;

    // Resolve the active theme after the preceding color edit has been published.
    static EDIT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let edit = crate::config::theme::ColorEdit::deserialize(args)?;
    let _guard = EDIT.lock().await;
    let theme = cx.update(|window, cx| {
        let mut theme = crate::config::theme::current(window, cx).editable_copy();
        let prefs = cx.global::<Preferences>();
        let colors = crate::config::theme::appearance::Colors::resolve(
            &theme,
            prefs.flag(opt::TINT),
            prefs.text(opt::STYLE),
        );
        theme.set_color(edit.slot, edit.color, colors);
        theme
    })?;
    let saved = cx
        .background_spawn(async move { crate::config::theme::import::save_edited(theme) })
        .await?;
    let receipt = cx.update(|_, cx| {
        let prefs = cx.global::<Preferences>();
        if prefs.theme(saved.dark) == Some(saved.id.as_str()) {
            cx.update_global::<Preferences, _>(|_, _| ());
            Ok(None)
        } else {
            prefs
                .set_persisted(Change::Theme {
                    dark: saved.dark,
                    name: saved.id.clone(),
                })
                .map(Some)
        }
    })??;
    if let Some(receipt) = receipt {
        receipt.await.context("preference writer stopped")??;
    }
    Ok(json!({
        "id": saved.id, "name": saved.name, "slot": edit.slot,
        "color": format!("#{:06X}", edit.color)
    }))
}

async fn import_theme(args: Value, cx: &mut gpui::AsyncWindowContext) -> anyhow::Result<Value> {
    use crate::config::theme::import;
    use anyhow::{Context as _, ensure};

    let interface: Option<crate::config::theme::appearance::Interface> = args
        .get("interface")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?;
    if let Some(interface) = &interface {
        interface.validate()?;
    }
    let picker = args.is_null() || args.as_object().is_some_and(|object| object.is_empty());
    let path = if picker {
        let choice = cx.update(|_, cx| cx.prompt_for_paths(import::picker_options()))?;
        let Some(path) = choice.await??.and_then(|mut paths| paths.pop()) else {
            return Ok(Value::Null);
        };
        Some(path)
    } else if let Some(path) = args.get("path") {
        ensure!(
            args.as_object().is_some_and(|object| object
                .keys()
                .all(|key| matches!(key.as_str(), "path" | "interface"))),
            "pass either path or name and colors"
        );
        Some(PathBuf::from(
            path.as_str()
                .filter(|p| !p.is_empty())
                .context("path must be a non-empty string")?,
        ))
    } else {
        None
    };
    let saved = cx
        .background_spawn(async move {
            match path {
                Some(path) => import::from_path(&path, interface),
                None => import::from_inline(args),
            }
        })
        .await?;
    let previous = cx.update(|_, cx| {
        let prefs = cx.global::<Preferences>();
        import::selected(prefs.theme(saved.dark), saved.dark)
    })?;
    let change = if picker {
        Change::ImportedTheme {
            dark: saved.dark,
            name: saved.id.clone(),
        }
    } else {
        Change::Theme {
            dark: saved.dark,
            name: saved.id.clone(),
        }
    };
    let receipt = cx.update(|_, cx| cx.global::<Preferences>().set_persisted(change))??;
    receipt.await.context("preference writer stopped")??;
    cx.update(|window, cx| theme_result(&saved, &previous, window, cx))
}

fn theme_result(
    theme: &crate::config::theme::Theme,
    previous: &crate::config::theme::Theme,
    window: &Window,
    cx: &App,
) -> Value {
    let prefs = cx.global::<Preferences>();
    let ui = super::chrome::Chrome::appearance(window, cx);
    let active_theme = crate::config::theme::current(window, cx);
    let colors = json!({
                "background":format!("#{:06X}",ui.background),"panel":format!("#{:06X}",ui.panel),
                "field":format!("#{:06X}",ui.tab_well),"text":format!("#{:06X}",ui.text),
                "muted":format!("#{:06X}",ui.muted),"line":format!("#{:06X}",ui.line),
                "selected":format!("#{:06X}",ui.selected),"hover":format!("#{:06X}",ui.hover),
                "accent":format!("#{:06X}",ui.accent)
    });
    json!({
        "id":theme.id,"name":theme.name,"dark":theme.dark,"colors":theme.colors(),
        "saved":true,"appearance":prefs.appearance,
        "active":active_theme.id == theme.id,
        "previous_theme":{"id":previous.id,"name":previous.name},
        "theme_interface":theme.interface,
        "interface":{
            "tint":prefs.flag(opt::TINT),
            "colors":colors,"style":prefs.text(opt::STYLE),
            "blur":prefs.flag(opt::BLUR) && prefs.text(opt::STYLE) == "glass" && window.supports_background_blur(),
            "blur_requested":prefs.flag(opt::BLUR),
            "blur_supported":window.supports_background_blur(),
            "window_opacity":crate::config::theme::appearance::opacity(prefs,false),
            "pane_opacity":crate::config::theme::appearance::opacity(prefs,true),
            "active_pane_border":{
                "enabled":prefs.flag(opt::BORDER),"color":prefs.text(opt::BORDER_COLOR),
                "resolved_color":format!("#{:06X}",active_theme.focus_color(prefs.text(opt::BORDER_COLOR)))
            }
        }
    })
}

#[derive(Default)]
pub(super) struct AppearanceState {
    theme_id: Option<String>,
    hovered_toolbar: bool,
    pub(super) session_selector_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    pub(super) tab_scroll: gpui::ScrollHandle,
    pub(super) last_tab_in_strip: Option<String>,
    hovered_header: Option<(String, &'static str)>,
    reveal_toolbar: Option<Instant>,
    reveal_header: Option<(String, Instant)>,
    material: Option<WindowBackgroundAppearance>,
    sidebar_shown: Option<bool>,
    pub(super) sidebar_motion: Option<(f32, Instant)>,
    sidebar_drag: Option<SidebarDrag>,
    pub(super) panes: super::appearance_motion::PaneAnimations,
    pub(super) tab_indicator: [super::appearance_motion::TabMotion; 2],
    pub(super) floating_tab_bounds: [std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>; 2],
    swipe: SidebarSwipe,
    pinch_target: Option<String>,
    border: Option<Motion>,
    border_owner: Option<String>,
    previous_border: Option<[f32; 4]>,
}

impl AppearanceState {
    pub(super) fn sidebar_drag_active(&self) -> bool {
        self.sidebar_drag.is_some()
    }
}

struct SidebarDrag {
    origin: Pixels,
    initial_width: f32,
    width: f32,
    right: bool,
    plugin_limit: Option<f32>,
}

const MIN_SIDEBAR_WIDTH: f32 = crate::config::preferences::MIN_SIDEBAR_WIDTH as f32;
const MAX_SIDEBAR_WIDTH: f32 = crate::config::preferences::MAX_SIDEBAR_WIDTH as f32;

fn preferred_sidebar_width(p: &Preferences) -> f32 {
    f32::from(p.sidebar_width).clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH)
}

fn fit_sidebar(width: f32, window: &Window) -> f32 {
    width
        .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH)
        .min((f32::from(window.viewport_size().width) - 240.).max(0.))
}

#[derive(Clone, Copy)]
pub(super) struct Motion {
    pub(super) start: [f32; 4],
    pub(super) end: [f32; 4],
    pub(super) since: Instant,
}
impl Motion {
    fn progress(self, duration: f32) -> f32 {
        self.progress_at(Instant::now(), duration)
    }

    pub(super) fn progress_at(self, now: Instant, duration: f32) -> f32 {
        if duration <= 0. {
            1.
        } else {
            (now.saturating_duration_since(self.since).as_secs_f32() / duration).min(1.)
        }
    }

    pub(super) fn at(self, t: f32) -> [f32; 4] {
        if t >= 1. {
            return self.end;
        }
        let ease = ease_out(t);
        std::array::from_fn(|i| self.start[i] + ease * (self.end[i] - self.start[i]))
    }
}
pub(super) fn ease_out(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

pub(super) fn duration(p: &Preferences) -> f32 {
    if !super::system_appearance::animations_enabled() {
        return 0.;
    }
    match p.text(opt::ANIMATION) {
        "natural" => 0.24,
        "snappy" => 0.12,
        _ => 0.,
    }
}

pub(super) fn request_frame(window: &Window, kind: &str) {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TRACE.get_or_init(|| std::env::var_os("REXORZ_TRACE_ANIMATIONS").is_some()) {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let elapsed = START.get_or_init(Instant::now).elapsed().as_micros();
        eprintln!("rexorz-animation {kind} {elapsed}");
    }
    window.request_animation_frame();
}

pub(super) fn pane_bounds(workspace: Bounds<Pixels>, [x, y, w, h]: [f32; 4]) -> Bounds<Pixels> {
    Bounds::new(
        gpui::point(
            workspace.left() + workspace.size.width * x,
            workspace.top() + workspace.size.height * y,
        ),
        gpui::size(workspace.size.width * w, workspace.size.height * h),
    )
}

pub(super) fn pane_radius(compact: bool) -> Pixels {
    px(if compact { 3. } else { 10. })
}

pub(super) fn rounded_pane_cover(
    bounds: Bounds<Pixels>,
    radius: Pixels,
    scale: f32,
) -> impl Iterator<Item = Bounds<Pixels>> {
    // The border shader blends across the outside edge of the pane.
    let antialias = px(1. / scale);
    let bounds = bounds.inset(antialias);
    let radius = f32::from(
        (radius - antialias)
            .min(bounds.size.width / 2.)
            .min(bounds.size.height / 2.)
            .max(px(0.)),
    );
    let rows = ((radius * scale).ceil() as u32).max(1);
    let row_height = radius / rows as f32;
    let band = move |top, bottom, inset| {
        Bounds::from_corners(
            gpui::point(bounds.left() + inset, top),
            gpui::point(bounds.right() - inset, bottom),
        )
    };
    let middle = band(
        bounds.top() + px(radius),
        bounds.bottom() - px(radius),
        px(0.),
    );
    // Leave the backdrop beneath the antialiased edge, and exclude the pane interior
    // so translucent panes retain their own opacity.
    std::iter::once(middle).chain((0..rows).flat_map(move |row| {
        let start = row as f32 * row_height;
        let end = (row + 1) as f32 * row_height;
        let inset = px(radius - (radius.powi(2) - (radius - start).powi(2)).sqrt());
        [
            band(bounds.top() + px(start), bounds.top() + px(end), inset),
            band(
                bounds.bottom() - px(end),
                bounds.bottom() - px(start),
                inset,
            ),
        ]
    }))
}

pub(super) fn uncovered_bounds(
    bounds: Bounds<Pixels>,
    covers: &[Bounds<Pixels>],
) -> Vec<Bounds<Pixels>> {
    let mut visible = vec![bounds];
    for cover in covers {
        visible = visible
            .into_iter()
            .flat_map(|rect| {
                let cut = rect.intersect(cover);
                let make = |x1, y1, x2, y2| {
                    (x1 < x2 && y1 < y2)
                        .then(|| Bounds::from_corners(gpui::point(x1, y1), gpui::point(x2, y2)))
                };
                if cut.size.width <= px(0.) || cut.size.height <= px(0.) {
                    return [Some(rect), None, None, None];
                }
                [
                    make(rect.left(), rect.top(), rect.right(), cut.top()),
                    make(rect.left(), cut.bottom(), rect.right(), rect.bottom()),
                    make(rect.left(), cut.top(), cut.left(), cut.bottom()),
                    make(cut.right(), cut.top(), rect.right(), cut.bottom()),
                ]
            })
            .flatten()
            .collect();
    }
    visible
}

impl WorkspaceUi {
    pub(super) fn prune_manual_splits(&mut self, state: &WorkspaceState) {
        if self.connection.pane_registry.manual_splits.is_empty() {
            return;
        }
        fn collect<'a>(layout: &'a rex_api::workspace::LayoutNode, live: &mut HashSet<&'a str>) {
            if let Some(split) = &layout.split {
                live.insert(&split.split_id);
                collect(&split.before, live);
                collect(&split.after, live);
            }
        }
        let mut live = HashSet::new();
        for layout in state
            .sessions
            .iter()
            .filter_map(|session| state.session_view(&session.session_id))
            .flat_map(|view| &view.windows)
            .flat_map(|window| &window.layers)
            .filter_map(|layer| layer.layout.as_ref())
        {
            collect(layout, &mut live);
        }
        self.connection
            .pane_registry
            .manual_splits
            .retain(|id| live.contains(id.as_str()));
    }

    pub(super) fn autobalance_changed_layout(&self, next: &WorkspaceState, cx: &Context<Self>) {
        if self.connection.identity.read_only || !cx.global::<Preferences>().flag(opt::AUTOBALANCE)
        {
            return;
        }
        let Some(previous) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
        else {
            return;
        };
        let Some(view) = &next.view else {
            return;
        };
        if previous.session_id != view.session_id {
            return;
        }
        for tab in &view.windows {
            let count = |tab: &WorkspaceWindow| {
                tab.layers
                    .iter()
                    .filter(|l| l.kind == "tiled")
                    .map(|l| l.blocks.len())
                    .sum::<usize>()
            };
            if previous
                .windows
                .iter()
                .find(|t| t.window_id == tab.window_id)
                .is_some_and(|t| count(t) != count(tab))
                && count(tab) > 1
                && let Some(commands) = &self.connection.session.commands
            {
                let _ = commands.send(WorkspaceAction::Layout(
                    rex_api::workspace::LayoutAction::AutoBalance {
                        window_id: tab.window_id.clone(),
                        preserved: self.connection.pane_registry.manual_splits.clone(),
                    },
                ));
            }
        }
    }

    pub(super) fn apply_window_appearance(&mut self, window: &mut Window, cx: &Context<Self>) {
        let theme = crate::config::theme::current(window, cx);
        let prefs = cx.global::<Preferences>();
        let selected_id = prefs.theme(theme.dark).unwrap_or(theme.id.as_str());
        if self.appearance.theme_id.is_none() {
            self.appearance.theme_id = Some(selected_id.to_owned());
        } else if self.appearance.theme_id.as_deref() != Some(selected_id)
            && selected_id == theme.id
        {
            self.appearance.theme_id = Some(theme.id.clone());
            if let Some(interface) = &theme.interface {
                let changed = interface.option_values().iter().any(|(id, value)| {
                    #[expect(
                        clippy::expect_used,
                        reason = "Theme appearance emits IDs from the settings catalog"
                    )]
                    let current = prefs.options.get(*id).cloned().unwrap_or_else(|| {
                        crate::settings::options::find(id)
                            .expect("theme interface setting")
                            .default_value()
                    });
                    current != *value
                });
                if changed
                    && let Err(error) = prefs.set(Change::Theme {
                        dark: theme.dark,
                        name: theme.id.clone(),
                    })
                {
                    eprintln!("Could not apply theme appearance: {error:#}");
                }
            }
        }
        let p = cx.global::<Preferences>();
        let material = if p.text(opt::STYLE) == "glass"
            && p.flag(opt::BLUR)
            && window.supports_background_blur()
        {
            WindowBackgroundAppearance::Blurred
        } else if super::chrome::window_corner_radius(window) > px(0.)
            || crate::config::theme::appearance::opacity(p, false) < 100
            || crate::config::theme::appearance::opacity(p, true) < 100
        {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        };
        if self.appearance.material.replace(material) != Some(material) {
            window.set_background_appearance(material);
        }
        let vertical = matches!(p.toolbar_layout, ToolbarLayout::Left | ToolbarLayout::Right);
        let right = p.toolbar_layout == ToolbarLayout::Right;
        let shown = p.sidebar_visible || self.connection.activity.open;
        if let Some(before) = self.appearance.sidebar_shown.replace(shown) {
            if before != shown {
                let previous = self.sidebar_width(before, window, cx);
                self.appearance.sidebar_motion = Some((previous, Instant::now()));
            }
            // Only vertical tabs have the option to expand the outer window.
            let docked = vertical && shown;
            if (self.sidebar && before) != docked
                && !p.flag(opt::PRESERVE_WIDTH)
                && !window.is_fullscreen()
                && !window.is_maximized()
            {
                let mut size = window.viewport_size();
                let width = preferred_sidebar_width(p);
                size.width = (size.width + px(if docked { width } else { -width })).max(px(320.));
                window.resize(size);
            }
        }
        if self
            .appearance
            .sidebar_drag
            .as_ref()
            .is_some_and(|drag| drag.plugin_limit.is_none() && (!shown || drag.right != right))
        {
            self.appearance.sidebar_drag = None;
        }
        self.sidebar = vertical;
        self.sidebar_visible = shown;
        if let Some((_, time)) = self.appearance.sidebar_motion {
            if time.elapsed().as_secs_f32() < duration(p) {
                request_frame(window, "sidebar");
            } else {
                self.appearance.sidebar_motion = None;
            }
        }
    }

    pub(super) fn sidebar_width(&self, shown: bool, window: &Window, cx: &Context<Self>) -> f32 {
        let to = if shown {
            fit_sidebar(
                self.appearance.sidebar_drag.as_ref().map_or_else(
                    || preferred_sidebar_width(cx.global::<Preferences>()),
                    |drag| {
                        if drag.plugin_limit.is_none() {
                            drag.width
                        } else {
                            preferred_sidebar_width(cx.global::<Preferences>())
                        }
                    },
                ),
                window,
            )
        } else {
            0.
        };
        if let Some((from, start)) = self.appearance.sidebar_motion {
            let d = duration(cx.global::<Preferences>());
            let t = if d > 0. {
                (start.elapsed().as_secs_f32() / d).min(1.)
            } else {
                1.
            };
            return from + (to - from) * (t * t * (3. - 2. * t));
        }
        to
    }

    pub(super) fn cancel_sidebar_drag(&mut self, plugin_only: bool) {
        if !plugin_only
            || self
                .appearance
                .sidebar_drag
                .as_ref()
                .is_some_and(|drag| drag.plugin_limit.is_some())
        {
            self.appearance.sidebar_drag = None;
        }
    }

    pub(super) fn sidebar_resize_handle(
        &self,
        width: f32,
        right: bool,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.sidebar_visible || width == 0. || self.appearance.sidebar_motion.is_some() {
            return None;
        }
        Some(self.resize_handle(width, right, None, c, cx))
    }

    pub(super) fn plugin_sidebar_width(&self, limit: f32, cx: &App) -> f32 {
        let width = self
            .appearance
            .sidebar_drag
            .as_ref()
            .filter(|drag| drag.plugin_limit.is_some())
            .map_or_else(
                || f32::from(cx.global::<Preferences>().plugin_sidebar_width),
                |drag| drag.width,
            );
        width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH).min(limit)
    }

    pub(super) fn plugin_sidebar_resize_handle(
        &self,
        width: f32,
        limit: f32,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        (width > 0.).then(|| self.resize_handle(width, true, Some(limit), c, cx))
    }

    fn resize_handle(
        &self,
        width: f32,
        right: bool,
        plugin_limit: Option<f32>,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let active = self
            .appearance
            .sidebar_drag
            .as_ref()
            .is_some_and(|drag| drag.plugin_limit.is_some() == plugin_limit.is_some());
        div()
            .id(if plugin_limit.is_some() {
                "plugin-sidebar-resize"
            } else {
                "sidebar-resize"
            })
            .absolute()
            .top_0()
            .bottom(px(if plugin_limit.is_some() { 0. } else { 4. }))
            .when(right, |s| s.right(px(width)))
            .when(!right, |s| s.left(px(width)))
            .w(px(8.))
            .cursor_ew_resize()
            .occlude()
            .flex()
            .justify_center()
            .hover(|s| s.bg(gpui::rgba((c.selected << 8) | 0xc0)))
            .when(active, |s| s.bg(rgb(c.selected)))
            .child(div().w(px(1.)).h_full().bg(rgb(c.line)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |ui, event: &gpui::MouseDownEvent, _, cx| {
                    ui.appearance.sidebar_drag = Some(SidebarDrag {
                        origin: event.position.x,
                        initial_width: width,
                        width,
                        right,
                        plugin_limit,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    fn resize_sidebar(
        &mut self,
        x: Pixels,
        done: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = &mut self.appearance.sidebar_drag else {
            return;
        };
        let delta = f32::from(x - drag.origin);
        let requested = drag.initial_width + if drag.right { -delta } else { delta };
        let width = drag.plugin_limit.map_or_else(
            || fit_sidebar(requested, window),
            |limit| {
                requested
                    .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH)
                    .min(limit)
            },
        );
        if done {
            let initial_width = drag.initial_width.round() as u16;
            let plugin = drag.plugin_limit.is_some();
            self.appearance.sidebar_drag = None;
            let width = width.round() as u16;
            if width != initial_width {
                self.save_preference(
                    if plugin {
                        Change::PluginSidebarWidth(width)
                    } else {
                        Change::SidebarWidth(width.max(MIN_SIDEBAR_WIDTH as u16))
                    },
                    cx,
                );
            }
        } else if width != drag.width {
            drag.width = width;
        } else {
            return;
        }
        cx.notify();
        self.present_drag(window, cx);
    }

    pub(super) fn appearance_toolbar(
        &mut self,
        window: &Window,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let mode = cx.global::<Preferences>().text(opt::TOOLBAR);
        if mode == "always"
            || (mode == "onHover"
                && (self.appearance.hovered_toolbar
                    || super::pane_drag::PaneDrag::active(cx).is_some()))
            || self
                .appearance
                .reveal_toolbar
                .is_some_and(|time| time > Instant::now())
        {
            Some(self.toolbar(window, c, cx))
        } else {
            None
        }
    }

    pub(super) fn toolbar_hover_listener(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let view = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let motion = view.clone();
                window.on_mouse_event(
                    move |event: &MouseMoveEvent, phase: DispatchPhase, window, cx| {
                        if phase.capture() {
                            motion.update(cx, |ui, cx| ui.track_toolbar_hover(event, window, cx));
                        }
                    },
                );
                let leave = view;
                window.on_mouse_event(move |_: &MouseExitEvent, phase: DispatchPhase, _, cx| {
                    if phase.capture() && leave.read(cx).appearance.hovered_toolbar {
                        leave.update(cx, |ui, cx| {
                            ui.appearance.hovered_toolbar = false;
                            cx.notify();
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn track_toolbar_hover(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if cx.global::<Preferences>().text(opt::TOOLBAR) != "onHover" {
            return;
        }
        let viewport = window.viewport_size();
        let distance = match cx.global::<Preferences>().toolbar_layout {
            ToolbarLayout::Top => event.position.y,
            ToolbarLayout::Bottom => viewport.height - event.position.y,
            ToolbarLayout::Left => event.position.x,
            ToolbarLayout::Right => viewport.width - event.position.x,
        };
        let in_toolbar = distance >= px(0.)
            && if self.appearance.hovered_toolbar {
                distance < px(super::chrome::TOOLBAR_SIZE)
            } else {
                distance < px(9.) && event.pressed_button.is_none()
            };
        if in_toolbar != self.appearance.hovered_toolbar {
            self.appearance.hovered_toolbar = in_toolbar;
            cx.notify();
        }
    }
    pub(super) fn header_visible(&self, id: &str, mode: &str) -> bool {
        mode == "always"
            || self
                .appearance
                .hovered_header
                .as_ref()
                .is_some_and(|(pane, area)| pane == id && *area == mode)
            || self
                .appearance
                .reveal_header
                .as_ref()
                .is_some_and(|(pane, end)| pane == id && *end > Instant::now())
    }

    pub(super) fn track_pane_header_hover(
        &self,
        id: &str,
        mode: &'static str,
        strip_height: Option<Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let view = cx.entity();
        let id = id.to_owned();
        // Keep a hitbox above the overlay so entering the controls keeps the header visible.
        // A normal hitbox leaves clicks and scrolling available to the elements below.
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                let motion = (view.clone(), id.clone());
                let visible = move |cx: &App, view: &Entity<Self>, id: &str| {
                    view.read(cx)
                        .appearance
                        .hovered_header
                        .as_ref()
                        .is_some_and(|(pane, area)| pane == id && *area == mode)
                };
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let (view, id) = &motion;
                    let was_hovered = visible(cx, view, id);
                    let can_enter = event.pressed_button.is_none() && !cx.has_active_drag();
                    let hovered = hitbox.is_hovered(window)
                        && (was_hovered
                            || can_enter
                                && (strip_height.is_none()
                                    || event.position.y < bounds.top() + px(10.)
                                    || view.read(cx).header_visible(id, mode)));
                    if was_hovered != hovered {
                        view.update(cx, |ui, cx| {
                            ui.appearance.hovered_header = hovered.then(|| (id.clone(), mode));
                            cx.notify();
                        });
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase.capture() && visible(cx, &view, &id) {
                        view.update(cx, |ui, cx| {
                            ui.appearance.hovered_header = None;
                            cx.notify();
                        });
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .when_some(strip_height, |s, height| s.h(height))
        .when(strip_height.is_none(), |s| s.bottom_0())
        .into_any_element()
    }

    pub(super) fn perform_appearance(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let end = Instant::now() + Duration::from_secs(2);
        match action {
            "client.toolbar.reveal" => self.appearance.reveal_toolbar = Some(end),
            "client.pane_header.reveal" => {
                self.appearance.reveal_header = self.active_id().map(|id| (id.to_owned(), end))
            }
            crate::config::theme::SET_COLOR | "client.theme.import" => {
                let import = action == "client.theme.import";
                let args = args.clone();
                let reply = self
                    .external_call
                    .take()
                    .zip(self.connection.session.commands.clone());
                cx.spawn_in(window, async move |view, cx| {
                    let result = if import {
                        import_theme(args, cx).await
                    } else {
                        apply_theme_color(&args, cx).await
                    }
                    .map_err(|e| e.to_string());
                    if let Err(message) = &result {
                        let _ = view.update_in(cx, |ui, _, cx| {
                            ui.connection_notice(Some(message.clone()), cx);
                        });
                    }
                    if let Some((request, commands)) = reply {
                        let outcome = result
                            .as_ref()
                            .map_err(|msg| ("failed", msg.as_str()))
                            .cloned();
                        let _ = commands.reply_perform(request.call_id, outcome);
                    }
                })
                .detach();
                return true;
            }
            _ => return false,
        }
        let timer = cx
            .background_executor()
            .timer(end.saturating_duration_since(Instant::now()));
        cx.spawn(async move |entity, cx| {
            timer.await;
            let _ = entity.update(cx, |_, cx| cx.notify());
        })
        .detach();
        cx.notify();
        true
    }

    pub(super) fn appearance_input(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let view = cx.entity();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                if view.read(cx).appearance.sidebar_drag.is_some() {
                    window.set_window_cursor_style(gpui::CursorStyle::ResizeLeftRight);
                }
                let resize_move = view.clone();
                let resize_up = view.clone();
                window.on_mouse_event(
                    move |event: &MouseMoveEvent, phase: DispatchPhase, window, cx| {
                        if phase.capture() && resize_move.read(cx).appearance.sidebar_drag.is_some()
                        {
                            resize_move.update(cx, |ui, cx| {
                                ui.resize_sidebar(
                                    event.position.x,
                                    event.pressed_button != Some(MouseButton::Left),
                                    window,
                                    cx,
                                );
                            });
                            cx.stop_propagation();
                        }
                    },
                );
                window.on_mouse_event(
                    move |event: &MouseUpEvent, phase: DispatchPhase, window, cx| {
                        if phase.capture()
                            && event.button == MouseButton::Left
                            && resize_up.read(cx).appearance.sidebar_drag.is_some()
                        {
                            resize_up.update(cx, |ui, cx| {
                                ui.resize_sidebar(event.position.x, true, window, cx);
                            });
                            cx.stop_propagation();
                        }
                    },
                );
                let pinch_view = view.clone();
                window.on_mouse_event(
                    move |event: &gpui::PinchEvent, phase: DispatchPhase, _, cx| {
                        if phase.capture() {
                            pinch_view.update(cx, |ui, cx| ui.pinch(event, bounds, cx));
                        }
                    },
                );
                window.on_mouse_event(
                    move |event: &ScrollWheelEvent, phase: DispatchPhase, window, cx| {
                        if phase.capture() {
                            view.update(cx, |ui, cx| ui.appearance_scroll(event, window, cx));
                        }
                    },
                );
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }
    fn pinch(&mut self, event: &gpui::PinchEvent, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        if self.connection.identity.read_only
            || !cx.global::<Preferences>().flag(opt::GESTURES)
            || self.picker.is_some()
            || self.prompt.is_some()
        {
            self.appearance.pinch_target = None;
            return;
        }
        match event.phase {
            TouchPhase::Started => {
                self.appearance.pinch_target = self.tab().and_then(|tab| {
                    Self::blocks(tab)
                        .into_iter()
                        .rev()
                        .find(|(_, r)| {
                            let local = Bounds::new(
                                gpui::point(
                                    bounds.origin.x + bounds.size.width * r[0],
                                    bounds.origin.y + bounds.size.height * r[1],
                                ),
                                gpui::size(bounds.size.width * r[2], bounds.size.height * r[3]),
                            );
                            local.contains(&event.position)
                        })
                        .map(|(b, _)| b.block_id.clone())
                });
            }
            TouchPhase::Moved => {
                if let Some(target) = self.appearance.pinch_target.as_ref() {
                    let zoomed =
                        self.tab().and_then(|t| t.zoomed_block_id.as_deref()) == Some(target);
                    if pinch_toggles_zoom(event.scale, zoomed)
                        && let Some(target) = self.appearance.pinch_target.take()
                    {
                        self.send(WorkspaceAction::ZoomBlock(target), cx);
                    }
                }
            }
            TouchPhase::Ended => {
                self.appearance.pinch_target = None;
            }
        }
    }

    fn appearance_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = cx.global::<Preferences>();
        if self.picker.is_some() || self.prompt.is_some() {
            return;
        }
        let outcome = self.appearance.swipe.interpret(
            event,
            p.flag(opt::GESTURES),
            p.text(opt::SIDEBAR_SWIPE),
            p.toolbar_layout,
        );
        if let SwipeOutcome::Show(visible) = outcome
            && visible != self.sidebar_visible
        {
            self.act("client.sidebar.toggle", &Value::Null, window, cx);
        }
        if outcome != SwipeOutcome::Ignore {
            cx.stop_propagation();
        }
    }

    pub(super) fn track_rects(&mut self, preview: Option<&WorkspaceWindow>, cx: &Context<Self>) {
        if !cx.global::<Preferences>().flag(opt::BORDER) {
            self.appearance.border = None;
            self.appearance.border_owner = None;
            self.appearance.previous_border = None;
            return;
        }
        let tab = preview.or_else(|| self.tab());
        let panes = tab.map(Self::blocks).unwrap_or_default();
        let active = self.active_id().map(str::to_owned);
        let rect_of = |owner: Option<&str>| {
            panes
                .iter()
                .find_map(|(pane, rect)| (Some(pane.block_id.as_str()) == owner).then_some(*rect))
        };
        let Some(rect) = rect_of(active.as_deref()) else {
            self.appearance.border = None;
            self.appearance.border_owner = None;
            self.appearance.previous_border = None;
            return;
        };
        if self.appearance.border_owner == active
            && self
                .appearance
                .border
                .is_some_and(|border| border.end == rect)
        {
            return;
        }
        // Keep focus animations in one layer. A ring changing layers would
        // otherwise travel across the pane whose stacking order is changing.
        let old_rect = rect_of(self.appearance.border_owner.as_deref());
        let same_layer = tab.is_some_and(|tab| {
            tab.layers.iter().any(|layer| {
                let contains =
                    |id: Option<&str>| layer.blocks.iter().any(|b| Some(b.block_id.as_str()) == id);
                contains(active.as_deref()) && contains(self.appearance.border_owner.as_deref())
            })
        });
        let previous = self.appearance.border.filter(|motion| {
            same_layer
                && preview.is_none()
                && self.appearance.border_owner != active
                && old_rect == Some(motion.end)
        });
        let duration = duration(cx.global::<Preferences>());
        self.appearance.previous_border =
            previous.map(|motion| motion.at(motion.progress(duration)));
        self.appearance.border = Some(Motion {
            start: self.appearance.previous_border.unwrap_or(rect),
            end: rect,
            since: Instant::now(),
        });
        self.appearance.border_owner = active;
    }
    pub(super) fn pane_border(
        &self,
        tab: Option<&WorkspaceWindow>,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let p = cx.global::<Preferences>();
        let Some(m) = self
            .appearance
            .border
            .filter(|_| p.flag(opt::BORDER) && self.active_id().is_some())
        else {
            return div().into_any_element();
        };
        let mode = p.text(opt::BORDER_ANIMATION);
        let owner = self.active_id().unwrap_or_default();
        let moving = self.appearance.panes.moving(owner);
        let t = if moving || m.start == m.end && self.appearance.previous_border.is_none() {
            1.
        } else {
            m.progress(if mode == "off" { 0. } else { duration(p) })
        };
        if t < 1. {
            request_frame(window, "border");
        }
        let theme = crate::config::theme::current(window, cx);
        let color = theme.focus_color(p.text(opt::BORDER_COLOR));
        let alpha = p.integer(opt::BORDER_OPACITY) as f32 / 100.
            * if window.is_window_active() { 1. } else { 0.6 };
        let inset = if p.text(opt::DENSITY) == "compact" {
            1.
        } else {
            4.
        };
        let covers: Vec<_> = tab
            .filter(|tab| tab.zoomed_block_id.is_none())
            .into_iter()
            .flat_map(|tab| &tab.layers)
            .skip_while(|layer| {
                !layer
                    .blocks
                    .iter()
                    .any(|b| Some(&b.block_id) == self.appearance.border_owner.as_ref())
            })
            .skip(1)
            .filter(|layer| layer.state.as_deref() != Some("minimized") && !layer.blocks.is_empty())
            .flat_map(|layer| {
                if layer
                    .blocks
                    .iter()
                    .any(|block| self.appearance.panes.moving(&block.block_id))
                {
                    layer
                        .blocks
                        .iter()
                        .map(|block| {
                            self.appearance
                                .panes
                                .visual(&block.block_id, layer.bounds)
                                .rect
                        })
                        .collect::<Vec<_>>()
                } else {
                    vec![layer.bounds]
                }
            })
            .collect();
        let rect = if moving {
            self.appearance.panes.visual(owner, m.end).rect
        } else if mode == "move" {
            m.at(t)
        } else {
            m.end
        };
        let fade = mode == "fade" && self.appearance.previous_border.is_some();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let covers: Vec<_> = covers.iter().map(|&r| pane_bounds(bounds, r)).collect();
                let ring = |r, opacity, window: &mut Window| {
                    let rect = pane_bounds(bounds, r).inset(px(inset));
                    let quad = gpui::quad(
                        rect,
                        px(if inset == 1. { 3. } else { 10. }),
                        gpui::rgba(0),
                        px(2.),
                        gpui::rgba((color << 8) | (opacity * alpha * 255.) as u32),
                        gpui::BorderStyle::Solid,
                    );
                    if covers.is_empty() {
                        window.paint_quad(quad);
                    } else {
                        for clip in uncovered_bounds(rect, &covers) {
                            window.with_content_mask(
                                Some(gpui::ContentMask { bounds: clip }),
                                |window| {
                                    window.paint_quad(quad.clone());
                                },
                            );
                        }
                    }
                };
                if fade && t < 1. {
                    ring(m.start, 1. - t, window);
                }
                ring(rect, if fade { t } else { 1. }, window);
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }
}

#[derive(Default)]
struct SidebarSwipe {
    offset: f32,
    fired: bool,
    last: Option<Instant>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SwipeOutcome {
    Ignore,
    Tracking,
    Show(bool),
}
impl SidebarSwipe {
    fn interpret(
        &mut self,
        event: &ScrollWheelEvent,
        enabled: bool,
        mode: &str,
        side: ToolbarLayout,
    ) -> SwipeOutcome {
        if !enabled
            || !matches!(side, ToolbarLayout::Left | ToolbarLayout::Right)
            || mode == "off"
            || event.modifiers.alt != (mode == "optionSwipe")
        {
            *self = Self::default();
            return SwipeOutcome::Ignore;
        }
        let ScrollDelta::Pixels(delta) = event.delta else {
            return SwipeOutcome::Ignore;
        };
        if matches!(event.touch_phase, TouchPhase::Started | TouchPhase::Ended)
            || self
                .last
                .is_none_or(|t| t.elapsed() > Duration::from_millis(240))
        {
            *self = Self::default();
        }
        self.last = Some(Instant::now());
        let dx = f32::from(delta.x);
        if dx.abs() <= f32::from(delta.y).abs() * 1.5 {
            return SwipeOutcome::Ignore;
        }
        self.offset += dx;
        if !self.fired && self.offset.abs() >= 45. {
            self.fired = true;
            SwipeOutcome::Show((self.offset > 0.) == (side == ToolbarLayout::Left))
        } else {
            SwipeOutcome::Tracking
        }
    }
}

fn pinch_toggles_zoom(scale: f32, zoomed: bool) -> bool {
    scale.is_finite()
        && if zoomed {
            scale > 0. && scale <= 0.84
        } else {
            scale >= 1.16
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_backdrop_covers_rounded_corners_and_leaves_the_pane_interior_clear() {
        let bounds =
            Bounds::from_corners(gpui::point(px(0.), px(0.)), gpui::point(px(80.), px(50.)));
        for scale in [1., 1.25, 2.] {
            let cover: Vec<_> = rounded_pane_cover(bounds, pane_radius(false), scale).collect();
            let backdrop = uncovered_bounds(bounds, &cover);
            let paints = |x, y| {
                backdrop
                    .iter()
                    .any(|band| band.contains(&gpui::point(px(x), px(y))))
            };
            for (x, y) in [
                (0.5, 0.5),
                (0.5, 7.5),
                (79.5, 0.5),
                (0.5, 49.5),
                (79.5, 49.5),
            ] {
                assert!(paints(x, y));
            }
            for (x, y) in [(10.5, 1.5), (1.5, 10.5), (5.5, 5.5), (40., 25.)] {
                assert!(!paints(x, y));
            }
        }
    }

    #[test]
    fn sidebar_swipes_match_the_selected_modifier_edge_and_gesture_switch() {
        let mut swipe = SidebarSwipe::default();
        let mut event = ScrollWheelEvent {
            position: Default::default(),
            delta: ScrollDelta::Pixels(gpui::point(px(25.), px(2.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
        };
        let left = ToolbarLayout::Left;
        assert_eq!(
            swipe.interpret(&event, false, "swipe", left),
            SwipeOutcome::Ignore
        );
        assert_eq!(
            swipe.interpret(&event, true, "off", left),
            SwipeOutcome::Ignore
        );
        assert_eq!(
            swipe.interpret(&event, true, "optionSwipe", left),
            SwipeOutcome::Ignore
        );
        assert_eq!(
            swipe.interpret(&event, true, "swipe", left),
            SwipeOutcome::Tracking
        );
        assert_eq!(
            swipe.interpret(&event, true, "swipe", left),
            SwipeOutcome::Show(true)
        );
        assert_eq!(
            swipe.interpret(&event, true, "swipe", left),
            SwipeOutcome::Tracking
        );
        event.touch_phase = TouchPhase::Started;
        event.modifiers.alt = true;
        event.delta = ScrollDelta::Pixels(gpui::point(px(65.), px(1.)));
        assert_eq!(
            swipe.interpret(&event, true, "optionSwipe", ToolbarLayout::Right),
            SwipeOutcome::Show(false)
        );
        assert_eq!(
            swipe.interpret(&event, true, "swipe", left),
            SwipeOutcome::Ignore
        );
        event.delta = ScrollDelta::Pixels(gpui::point(px(20.), px(80.)));
        assert_eq!(
            swipe.interpret(&event, true, "optionSwipe", left),
            SwipeOutcome::Ignore
        );
    }
    #[test]
    fn pinch_crosses_a_threshold_only_in_the_intended_direction() {
        assert!(pinch_toggles_zoom(1.3, false));
        assert!(pinch_toggles_zoom(0.7, true));
        for scale in [1., 0.99, 1.01, f32::NAN] {
            for zoomed in [true, false] {
                assert!(!pinch_toggles_zoom(scale, zoomed));
            }
        }
        assert!(!pinch_toggles_zoom(1.3, true));
        assert!(!pinch_toggles_zoom(0.7, false));
    }
}
