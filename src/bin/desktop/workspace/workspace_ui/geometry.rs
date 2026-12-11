use gpui::{App, Bounds, Pixels, Window, WindowBounds};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Geometry {
    normal: Bounds<Pixels>,
    maximized: bool,
    fullscreen: bool,
}

impl Geometry {
    pub(super) fn capture(window: &Window, previous: Option<&Self>) -> Self {
        let fullscreen = window.is_fullscreen();
        let maximized = !fullscreen && window.is_maximized();
        let bounds = window.window_bounds().get_bounds();
        // X11 reports the expanded rectangle even when asked for the restore bounds.
        let normal = match previous {
            Some(old) if fullscreen || maximized || bounds.is_empty() => old.normal,
            _ => bounds,
        };
        Self {
            normal,
            maximized,
            fullscreen,
        }
    }

    pub(super) fn bounds(&self, cx: &App) -> Option<WindowBounds> {
        let mut bounds = self.normal;
        if bounds.is_empty() {
            return None;
        }
        let screen = cx
            .displays()
            .into_iter()
            .find(|display| display.bounds().contains(&bounds.center()))
            .or_else(|| cx.primary_display())?
            .bounds();
        if !bounds.is_contained_within(&screen) {
            bounds = Bounds::centered_at(screen.center(), bounds.size.min(&screen.size));
        }
        Some(if self.fullscreen {
            WindowBounds::Fullscreen(bounds)
        } else if self.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        })
    }
}
