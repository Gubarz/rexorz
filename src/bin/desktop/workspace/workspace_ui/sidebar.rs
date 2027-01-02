//! Window-local sidebar placement and resizing for the workspace and plugin docks.
use rex_config::{
    options::{MAX_SIDEBAR_WIDTH, MIN_SIDEBAR_WIDTH},
    preferences::{ToolbarLayout, WindowPreferences},
};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Sidebar {
    toolbar: ToolbarLayout,
    shown: Option<bool>,
    slide: Option<Slide>,
    drag: Option<Drag>,
}

struct Slide {
    start: Instant,
    from: f32,
    progress: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Handle {
    pub(super) width: f32,
    pub(super) right: bool,
    plugin_limit: Option<f32>,
}

impl Handle {
    pub(super) fn plugin(self) -> bool {
        self.plugin_limit.is_some()
    }
}

struct Drag {
    handle: Handle,
    origin: f32,
    width: f32,
}

pub(super) struct Geometry {
    pub(super) width: f32,
    pub(super) right: bool,
    pub(super) plugin_width: f32,
    pub(super) handle: Option<Handle>,
    pub(super) plugin_handle: Option<Handle>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Resize {
    Unchanged,
    Redraw,
    Workspace(u16),
    Plugin(u16),
}

fn clamp(width: f32) -> f32 {
    width.clamp(f32::from(MIN_SIDEBAR_WIDTH), f32::from(MAX_SIDEBAR_WIDTH))
}

fn fit(width: f32, viewport: f32) -> f32 {
    clamp(width).min((viewport - 240.).max(0.))
}

pub(super) fn shown(prefs: &WindowPreferences, activity_open: bool) -> bool {
    prefs.sidebar_visible || activity_open
}

impl Sidebar {
    pub(super) fn vertical(&self) -> bool {
        matches!(self.toolbar, ToolbarLayout::Left | ToolbarLayout::Right)
    }

    pub(super) fn visible(&self) -> bool {
        self.shown.unwrap_or(true)
    }

    pub(super) fn animating(&self) -> bool {
        self.slide.is_some()
    }

    /// Returns a requested outer window width only when the vertical dock changes.
    pub(super) fn update(
        &mut self,
        prefs: &WindowPreferences,
        activity_open: bool,
        viewport: f32,
        seconds: f32,
        now: Instant,
    ) -> Option<f32> {
        if let Some(slide) = &mut self.slide {
            let elapsed = now.saturating_duration_since(slide.start).as_secs_f32();
            if elapsed < seconds {
                let t = elapsed / seconds;
                slide.progress = t * t * (3. - 2. * t);
            } else {
                self.slide = None;
            }
        }

        let visible = shown(prefs, activity_open);
        let before = self.shown.map(|shown| shown && self.vertical());
        if self.shown.is_some_and(|old| visible != old) && seconds > 0. {
            self.slide = Some(Slide {
                start: now,
                from: self.width(prefs, viewport, false),
                progress: 0.,
            });
        }
        self.toolbar = prefs.toolbar_layout;
        self.shown = Some(visible);
        if self.drag.as_ref().is_some_and(|drag| {
            !drag.handle.plugin()
                && (!visible || drag.handle.right != (self.toolbar == ToolbarLayout::Right))
        }) {
            self.cancel_drag();
        }

        let docked = visible && self.vertical();
        before.filter(|was_docked| *was_docked != docked).map(|_| {
            let width = clamp(f32::from(prefs.sidebar_width));
            (viewport + if docked { width } else { -width }).max(320.)
        })
    }

    fn width(&self, prefs: &WindowPreferences, viewport: f32, quick: bool) -> f32 {
        let target = if self.visible() && !quick {
            let width = self
                .drag
                .as_ref()
                .filter(|drag| !drag.handle.plugin())
                .map_or(f32::from(prefs.sidebar_width), |drag| drag.width);
            fit(width, viewport)
        } else {
            0.
        };
        self.slide.as_ref().map_or(target, |slide| {
            slide.from + (target - slide.from) * slide.progress
        })
    }

    pub(super) fn geometry(
        &self,
        prefs: &WindowPreferences,
        viewport: f32,
        toolbar_width: f32,
        quick: bool,
        plugin_available: impl FnOnce() -> bool,
    ) -> Geometry {
        let width = self.width(prefs, viewport, quick);
        let right = self.toolbar == ToolbarLayout::Right;
        let limit = viewport - width - toolbar_width - 244.;
        let plugin_width = if !quick && limit >= 110. && plugin_available() {
            let requested = self
                .drag
                .as_ref()
                .filter(|drag| drag.handle.plugin())
                .map_or(f32::from(prefs.plugin_sidebar_width), |drag| drag.width);
            clamp(requested).min(limit)
        } else {
            0.
        };
        Geometry {
            width,
            right,
            plugin_width,
            handle: (self.visible() && width > 0. && !self.animating()).then_some(Handle {
                width,
                right,
                plugin_limit: None,
            }),
            plugin_handle: (plugin_width > 0.).then_some(Handle {
                width: plugin_width,
                right: true,
                plugin_limit: Some(limit),
            }),
        }
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn resizing(&self, handle: Handle) -> bool {
        self.drag
            .as_ref()
            .is_some_and(|drag| drag.handle.plugin() == handle.plugin())
    }

    pub(super) fn begin_resize(&mut self, handle: Handle, origin: f32) {
        self.drag = Some(Drag {
            handle,
            origin,
            width: handle.width,
        });
    }

    pub(super) fn cancel_drag(&mut self) {
        self.drag = None;
    }

    pub(super) fn cancel_plugin_drag(&mut self) {
        if self.drag.as_ref().is_some_and(|drag| drag.handle.plugin()) {
            self.cancel_drag();
        }
    }

    pub(super) fn resize(&mut self, x: f32, done: bool, viewport: f32) -> Resize {
        let Some(drag) = &mut self.drag else {
            return Resize::Unchanged;
        };
        let handle = drag.handle;
        let delta = x - drag.origin;
        let requested = handle.width + if handle.right { -delta } else { delta };
        let width = handle.plugin_limit.map_or_else(
            || fit(requested, viewport),
            |limit| clamp(requested).min(limit),
        );
        if !done {
            if width == drag.width {
                return Resize::Unchanged;
            }
            drag.width = width;
            return Resize::Redraw;
        }
        self.cancel_drag();
        let width = width.round() as u16;
        if width == handle.width.round() as u16 {
            Resize::Redraw
        } else if handle.plugin() {
            Resize::Plugin(width)
        } else {
            Resize::Workspace(width.max(MIN_SIDEBAR_WIDTH))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Resize, Sidebar};
    use rex_config::preferences::{ToolbarLayout, WindowPreferences};
    use std::time::{Duration, Instant};

    fn preferences(side: ToolbarLayout) -> WindowPreferences {
        WindowPreferences {
            toolbar_layout: side,
            sidebar_visible: true,
            sidebar_width: 200,
            plugin_sidebar_width: 240,
            ..Default::default()
        }
    }

    #[test]
    fn activity_reverses_a_closing_dock_from_its_current_width() {
        let mut prefs = preferences(ToolbarLayout::Left);
        let mut sidebar = Sidebar::default();
        let start = Instant::now();
        assert_eq!(sidebar.update(&prefs, false, 800., 1., start), None);
        assert!(!sidebar.animating());

        prefs.sidebar_visible = false;
        assert_eq!(sidebar.update(&prefs, false, 800., 1., start), Some(600.));
        assert!(sidebar.vertical() && !sidebar.visible());
        let halfway = start + Duration::from_millis(500);
        assert_eq!(sidebar.update(&prefs, true, 600., 1., halfway), Some(800.));
        let opening = sidebar.geometry(&prefs, 800., 0., false, || false);
        assert_eq!(opening.width, 100.);
        assert!(opening.handle.is_none());

        let end = halfway + Duration::from_secs(1);
        assert_eq!(sidebar.update(&prefs, true, 800., 1., end), None);
        assert!(sidebar.visible() && !sidebar.animating());
        assert_eq!(
            sidebar.geometry(&prefs, 800., 0., false, || false).width,
            200.
        );
        prefs.toolbar_layout = ToolbarLayout::Top;
        assert_eq!(sidebar.update(&prefs, true, 800., 1., end), Some(600.));
        assert!(sidebar.visible() && !sidebar.vertical());
    }

    #[test]
    fn workspace_resize_only_persists_a_changed_width_on_release() {
        let prefs = preferences(ToolbarLayout::Left);
        let mut sidebar = Sidebar::default();
        sidebar.update(&prefs, false, 800., 0., Instant::now());
        let layout = sidebar.geometry(&prefs, 800., 0., false, || true);
        let handle = layout.handle.unwrap();
        sidebar.begin_resize(handle, 200.);
        assert_eq!(sidebar.resize(240., false, 800.), Resize::Redraw);
        assert_eq!(sidebar.resize(240., false, 800.), Resize::Unchanged);
        assert_eq!(
            sidebar.geometry(&prefs, 800., 0., false, || true).width,
            240.
        );
        sidebar.cancel_plugin_drag();
        assert_eq!(sidebar.resize(240., true, 800.), Resize::Workspace(240));
        assert_eq!(sidebar.resize(240., true, 800.), Resize::Unchanged);

        sidebar.begin_resize(handle, 200.);
        assert_eq!(sidebar.resize(200.4, true, 800.), Resize::Redraw);
        assert!(!sidebar.dragging());
        sidebar.begin_resize(handle, 200.);
        assert_eq!(sidebar.resize(60., true, 300.), Resize::Workspace(128));
    }

    #[test]
    fn changing_side_or_hiding_cancels_the_workspace_drag() {
        let mut prefs = preferences(ToolbarLayout::Right);
        let mut sidebar = Sidebar::default();
        let now = Instant::now();
        sidebar.update(&prefs, false, 800., 0., now);
        let handle = sidebar
            .geometry(&prefs, 800., 0., false, || false)
            .handle
            .unwrap();
        sidebar.begin_resize(handle, 600.);
        assert_eq!(sidebar.resize(560., false, 800.), Resize::Redraw);
        assert_eq!(
            sidebar.geometry(&prefs, 800., 0., false, || false).width,
            240.
        );
        prefs.toolbar_layout = ToolbarLayout::Left;
        assert_eq!(sidebar.update(&prefs, false, 800., 0., now), None);
        assert_eq!(sidebar.resize(560., true, 800.), Resize::Unchanged);

        let handle = sidebar
            .geometry(&prefs, 800., 0., false, || false)
            .handle
            .unwrap();
        sidebar.begin_resize(handle, 200.);
        prefs.sidebar_visible = false;
        assert_eq!(sidebar.update(&prefs, false, 400., 0., now), Some(320.));
        assert!(!sidebar.dragging() && !sidebar.animating());
    }

    #[test]
    fn plugin_resize_reserves_space_for_the_workspace_and_toolbar() {
        let prefs = preferences(ToolbarLayout::Right);
        let mut sidebar = Sidebar::default();
        sidebar.update(&prefs, false, 800., 0., Instant::now());
        let layout = sidebar.geometry(&prefs, 800., 36., false, || true);
        assert_eq!(layout.plugin_width, 240.);
        let plugin = layout.plugin_handle.unwrap();
        sidebar.begin_resize(plugin, 560.);
        assert!(!sidebar.resizing(layout.handle.unwrap()));
        assert_eq!(sidebar.resize(400., true, 800.), Resize::Plugin(320));
        sidebar.begin_resize(plugin, 560.);
        sidebar.cancel_plugin_drag();
        assert_eq!(sidebar.resize(400., true, 800.), Resize::Unchanged);

        assert_eq!(
            sidebar
                .geometry(&prefs, 590., 36., false, || true)
                .plugin_width,
            110.
        );
        let unexpected_query = || -> bool { panic!("hidden docks should skip plugin discovery") };
        let narrow = sidebar.geometry(&prefs, 589., 36., false, unexpected_query);
        assert!(narrow.plugin_handle.is_none());
        let quick = sidebar.geometry(&prefs, 800., 36., true, unexpected_query);
        assert!(quick.handle.is_none() && quick.plugin_handle.is_none());
    }
}
