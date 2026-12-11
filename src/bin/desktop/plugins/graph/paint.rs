use super::{Camera, GraphLabels, Link, Mesh, color_value};
use crate::workspace::workspace_ui::blend;
use gpui::{
    App, Bounds, Corners, PathBuilder, Pixels, Point, ShapedLine, SharedString, TextRun, Window,
    fill, point, px, rgb, size,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub(super) paper: u32,
    pub(super) panel: u32,
    pub(super) highlight: u32,
    pub(super) text: u32,
    pub(super) muted: u32,
    edge: u32,
    accent: u32,
    dark: bool,
}

impl Palette {
    pub(super) fn new(dark: bool) -> Self {
        if dark {
            Self {
                paper: 0x0d131a,
                panel: 0x1d2b38,
                highlight: 0x344d60,
                text: 0xe8f1f6,
                muted: 0xb1c4d1,
                edge: 0x5a768b,
                accent: 0x76d3ea,
                dark,
            }
        } else {
            Self {
                paper: 0xf5f7fa,
                panel: 0xe2e9ee,
                highlight: 0xb6cbd8,
                text: 0x172837,
                muted: 0x425c6e,
                edge: 0x647e94,
                accent: 0x176482,
                dark,
            }
        }
    }

    fn ink(self, color: u32) -> u32 {
        if self.dark {
            color
        } else {
            blend(color, 0x071c2a, 0.29)
        }
    }
}

pub(super) struct GraphFrame<'a> {
    pub(super) mesh: &'a Mesh,
    pub(super) camera: Camera,
    pub(super) bounds: Bounds<Pixels>,
    pub(super) selected: Option<usize>,
    pub(super) hover: Option<usize>,
    pub(super) palette: Palette,
}

fn rounded(bounds: Bounds<Pixels>, radius: Pixels, color: u32, window: &mut Window) {
    let mut quad = fill(bounds, rgb(color));
    quad.corner_radii = Corners::all(radius);
    window.paint_quad(quad);
}

fn dot(center: Point<Pixels>, radius: f32, color: u32, window: &mut Window) {
    let r = px(radius);
    rounded(
        Bounds::new(center - point(r, r), size(r * 2., r * 2.)),
        r,
        color,
        window,
    );
}

fn line(text: SharedString, font_size: f32, color: u32, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color: rgb(color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text, px(font_size), &[run], None)
}

fn arrow(path: &mut PathBuilder, tip: Point<Pixels>, direction: Point<Pixels>, length: f32) {
    let tail = tip - direction * length;
    let cross = point(-direction.y, direction.x) * (length * 0.46);
    path.move_to(tail + cross);
    path.line_to(tip);
    path.line_to(tail - cross);
}

fn trace(path: &mut PathBuilder, link: &Link, from: Point<Pixels>, to: Point<Pixels>, radius: f32) {
    if link.from == link.to {
        let r = px(radius + 2.);
        path.move_to(from - point(r, px(0.)));
        let tip = from - point(px(0.), r);
        let control = from - point(r, r * 4.);
        path.cubic_bezier_to(tip, from - point(r * 4., r), control);
        if link.directed {
            let d = tip - control;
            arrow(
                path,
                tip,
                d * (1. / f32::from(d.x).hypot(f32::from(d.y))),
                5.,
            );
        }
        return;
    }
    let delta = to - from;
    let distance = f32::from(delta.x).hypot(f32::from(delta.y));
    if distance <= radius + 2. {
        return;
    }
    let direction = delta * (1. / distance);
    let tip = to - direction * (radius + 4.5);
    path.move_to(from);
    path.line_to(tip);
    let length = (5.6 + link.weight * 1.35).min(distance * 0.30);
    if link.directed && length >= 3. {
        arrow(path, tip, direction, length);
    }
}

impl GraphFrame<'_> {
    pub(super) fn paint(&self, window: &mut Window, cx: &mut App, labels: &mut GraphLabels) {
        let points: Vec<_> = self
            .mesh
            .data
            .nodes
            .iter()
            .map(|n| self.camera.project(self.bounds, n))
            .collect();
        self.backdrop(window, cx);
        self.edges(&points, window);
        self.nodes(&points, window, cx, labels);
        if let Some(i) = self.hover {
            self.hud(i, window, cx);
        }
    }

    fn hud(&self, i: usize, window: &mut Window, cx: &mut App) {
        let c = self.palette;
        let vertex = &self.mesh.vertices[i];
        let width = (self.bounds.size.width - px(34.)).min(px(430.));
        if width < px(72.) {
            return;
        }
        let counts = line(
            format!("{} in · {} out", vertex.incoming, vertex.outgoing).into(),
            11.,
            c.muted,
            window,
        );
        let fit = |text: SharedString, color, limit: Pixels| {
            let shaped = line(text, 12., color, window);
            if shaped.width <= limit {
                return shaped;
            }
            let end = shaped
                .index_for_x((limit - px(14.)).max(px(0.)))
                .unwrap_or_default();
            let prefix = shaped.text.get(..end).unwrap_or_default();
            line(format!("{prefix}…").into(), 12., color, window)
        };
        let name = fit(
            vertex.label.clone(),
            c.text,
            (width - counts.width - px(12.)).max(px(0.)),
        );
        let subtitle = self.mesh.data.nodes[i]
            .subtitle
            .as_ref()
            .filter(|s| !s.is_empty())
            .map(|s| fit(s.clone().into(), c.muted, width));
        let origin = self.bounds.origin + point(px(8.), px(8.));
        let header_width = name.width + px(12.) + counts.width;
        let size = size(
            header_width.max(subtitle.as_ref().map_or(px(0.), |l| l.width)) + px(16.),
            px(if subtitle.is_some() { 43. } else { 25. }),
        );
        let mut quad = fill(Bounds::new(origin, size), gpui::rgba((c.panel << 8) | 246));
        quad.corner_radii = Corners::all(px(5.));
        quad.border_widths = px(1.).into();
        quad.border_color = rgb(c.highlight).into();
        window.paint_quad(quad);
        let text_origin = origin + point(px(8.), px(3.));
        let _ = name.paint(text_origin, px(19.), window, cx);
        let _ = counts.paint(
            text_origin + point(name.width + px(12.), px(0.)),
            px(19.),
            window,
            cx,
        );
        if let Some(subtitle) = subtitle {
            let _ = subtitle.paint(text_origin + point(px(0.), px(18.)), px(19.), window, cx);
        }
    }

    fn backdrop(&self, window: &mut Window, cx: &mut App) {
        let b = self.bounds;
        let c = self.palette;
        let mut x = b.left() + px(f32::from(self.camera.pan.x).rem_euclid(48.));
        let grid_ink = rgb(blend(c.paper, c.muted, 0.20));
        while x < b.right() {
            let mut y = b.top() + px(f32::from(self.camera.pan.y).rem_euclid(48.));
            while y < b.bottom() {
                window.paint_quad(fill(
                    Bounds::new(point(x, y), size(px(1.), px(1.))),
                    grid_ink,
                ));
                y += px(48.);
            }
            x += px(48.);
        }
        for region in &self.mesh.data.regions {
            let origin = self.camera.position(b, region.x, region.y);
            let end = self
                .camera
                .position(b, region.x + region.w, region.y + region.h);
            let rect = Bounds::from_corners(origin, end);
            if !rect.intersects(&b) {
                continue;
            }
            let ink = c.ink(color_value(&region.color).unwrap_or(c.muted));
            let mut quad = fill(rect, gpui::rgba((ink << 8) | if c.dark { 22 } else { 16 }));
            quad.corner_radii = Corners::all(px(5.));
            quad.border_widths = px(1.).into();
            quad.border_color = rgb(blend(c.paper, ink, 0.36)).into();
            window.paint_quad(quad);
            let label = line(
                region.label.clone().into(),
                11.,
                blend(c.text, ink, 0.44),
                window,
            );
            let visible = b.intersect(&rect);
            if visible.size.width > label.width + px(14.) && visible.size.height > px(22.) {
                let _ = label.paint(visible.origin + point(px(7.), px(3.)), px(17.), window, cx);
            }
        }
    }

    fn edges(&self, points: &[Point<Pixels>], window: &mut Window) {
        let b = self.bounds;
        let c = self.palette;
        let mut groups = BTreeMap::new();
        for link in &self.mesh.edges {
            let (from, to) = (points[link.from], points[link.to]);
            if from.x.max(to.x) < b.left() - px(48.)
                || from.x.min(to.x) > b.right() + px(48.)
                || from.y.max(to.y) < b.top() - px(48.)
                || from.y.min(to.y) > b.bottom() + px(48.)
            {
                continue;
            }
            let touches = |id| id == Some(link.from) || id == Some(link.to);
            let hovered = touches(self.hover);
            let selected = touches(self.selected);
            let ink = link.color.map_or(
                if hovered || selected {
                    c.accent
                } else {
                    c.edge
                },
                |color| c.ink(color),
            );
            let emphasis = if hovered {
                1.
            } else if link.dimmed {
                0.14
            } else if selected {
                0.88
            } else if self.hover.is_some() {
                0.25
            } else if link.color.is_some() {
                0.75
            } else {
                0.58
            };
            let color = blend(c.paper, ink, emphasis);
            let weight = ((link.weight
                + if hovered {
                    0.85
                } else if selected {
                    0.35
                } else {
                    0.
                })
                * 16.)
                .round() as u8;
            let key = (hovered, !link.dimmed, selected, color, weight);
            let path = groups
                .entry(key)
                .or_insert_with(|| PathBuilder::stroke(px(f32::from(weight) / 16.)));
            trace(path, link, from, to, self.mesh.data.nodes[link.to].radius);
        }
        for ((_, _, _, color, _), builder) in groups {
            if let Ok(path) = builder.build() {
                window.paint_path(path, rgb(color));
            }
        }
    }

    fn nodes(
        &self,
        points: &[Point<Pixels>],
        window: &mut Window,
        cx: &mut App,
        labels: &mut GraphLabels,
    ) {
        let c = self.palette;
        let focus = self.hover.or(self.selected);
        let adjacent = focus.map(|i| &self.mesh.vertices[i].neighbors);
        let mut candidates = Vec::new();
        let mut badges = Vec::new();
        for (i, n) in self.mesh.data.nodes.iter().enumerate() {
            let p = points[i];
            if !self.bounds.contains(&p) {
                continue;
            }
            let primary = self.selected == Some(i);
            let hovered = self.hover == Some(i);
            let connected = adjacent.is_some_and(|neighbors| neighbors.binary_search(&i).is_ok());
            let v = &self.mesh.vertices[i];
            let ink = c.ink(v.color);
            let dim = n.dimmed && !hovered && !primary && !(connected && self.hover.is_some());
            let color = if dim {
                blend(c.paper, ink, 0.19)
            } else if self.hover.is_some() && !hovered && !connected && !primary {
                blend(c.paper, ink, 0.66)
            } else {
                ink
            };
            let ring = v.ring.map(|r| c.ink(r)).or(if hovered || primary {
                Some(c.accent)
            } else {
                None
            });
            if !dim && let Some(ring) = ring {
                dot(p, n.radius + 6., blend(c.paper, ring, 0.14), window);
                dot(p, n.radius + 3., ring, window);
                dot(p, n.radius + 1.35, c.paper, window);
            } else if !dim && (n.prominence == 3 || (connected && self.hover.is_some())) {
                dot(p, n.radius + 3., blend(c.paper, ink, 0.26), window);
            }
            dot(p, n.radius, color, window);
            if !dim && let Some(badge) = &v.badge {
                badges.push((i, badge.clone(), ring.unwrap_or(ink)));
            }
            if !dim
                && !v.label.is_empty()
                && (primary
                    || hovered
                    || connected
                    || v.ring.is_some()
                    || n.prominence >= 1
                    || self.camera.zoom > 1.65
                    || points.len() < 30)
            {
                candidates.push((
                    i,
                    (
                        hovered,
                        primary,
                        v.badge.is_some(),
                        v.ring.is_some(),
                        connected,
                        n.prominence,
                    ),
                ));
            }
        }
        labels.clear();
        for (i, badge, color) in badges {
            let text = line(badge, 10., c.text, window);
            let p = points[i];
            let r = px(self.mesh.data.nodes[i].radius);
            let rect = Bounds::new(
                point(p.x + r, p.y - r.max(px(9.)) - px(16.)),
                size(text.width + px(6.), px(14.)),
            );
            if !self.bounds.contains(&rect.origin) || !self.bounds.contains(&rect.bottom_right()) {
                continue;
            }
            rounded(
                rect,
                px(3.),
                blend(c.panel, color, if c.dark { 0.28 } else { 0.24 }),
                window,
            );
            let _ = text.paint(rect.origin + point(px(3.), px(0.)), px(14.), window, cx);
            labels.push((i, rect));
        }
        candidates.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let max_hits = labels.len() + 72;
        for (i, _) in candidates {
            if labels.len() >= max_hits {
                break;
            }
            let n = &self.mesh.data.nodes[i];
            let text = line(self.mesh.vertices[i].label.clone(), 11., c.text, window);
            let p = points[i];
            let extent = size(text.width + px(8.), px(17.));
            let gap = px(n.radius + 6.);
            let origins = [
                point(p.x + gap, p.y - px(8.5)),
                point(p.x - gap - extent.width, p.y - px(8.5)),
                point(p.x - extent.width * 0.5, p.y + gap),
            ];
            let Some(rect) = origins
                .into_iter()
                .map(|o| Bounds::new(o, extent))
                .find(|rect| {
                    self.bounds.contains(&rect.origin)
                        && self.bounds.contains(&rect.bottom_right())
                        && !labels.iter().any(|(_, b)| b.intersects(rect))
                })
            else {
                continue;
            };
            rounded(
                rect,
                px(3.),
                if self.hover == Some(i) || self.selected == Some(i) {
                    c.highlight
                } else {
                    c.panel
                },
                window,
            );
            let _ = text.paint(rect.origin + point(px(4.), px(0.)), px(17.), window, cx);
            labels.push((i, rect));
        }
    }
}
