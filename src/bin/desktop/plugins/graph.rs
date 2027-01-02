use crate::settings::text_field::FieldEvent;
use anyhow::{Result, ensure};
use gpui::{
    App, Bounds, Context, IntoElement, MouseButton, Pixels, Point, Render, RenderOnce,
    SharedString, Window, canvas, div, point, prelude::*, px, rgb,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::Instant,
};

mod paint;
use paint::{GraphFrame, Palette};
const INSET: f32 = 30.;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct GraphData {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    #[serde(default)]
    regions: Vec<Region>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Node {
    id: String,
    label: String,
    x: f32,
    y: f32,
    color: String,
    #[serde(default = "default_radius")]
    radius: f32,
    #[serde(default)]
    prominence: u8,
    subtitle: Option<String>,
    badge: Option<String>,
    ring_color: Option<String>,
    #[serde(default)]
    dimmed: bool,
}

fn default_radius() -> f32 {
    4.
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Edge {
    from: String,
    to: String,
    color: Option<String>,
    #[serde(default = "default_weight")]
    weight: f32,
    #[serde(default)]
    directed: bool,
    #[serde(default)]
    dimmed: bool,
}

fn default_weight() -> f32 {
    1.
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Region {
    label: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: String,
}

fn color_value(value: &str) -> Option<u32> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    (hex.len() == 6 && hex.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

fn plain(text: &str, limit: usize) -> bool {
    text.len() <= limit && !text.chars().any(char::is_control)
}

impl GraphData {
    pub(super) fn item_count(&self) -> usize {
        self.nodes.len() + self.edges.len() + self.regions.len()
    }

    pub(super) fn validate(&self, selected: Option<&str>) -> Result<()> {
        ensure!(
            self.nodes.len() <= 512 && self.edges.len() <= 1536 && self.regions.len() <= 24,
            "graph exceeds size limits"
        );
        let mut ids = std::collections::HashSet::new();
        for node in &self.nodes {
            ensure!(
                !node.id.is_empty() && plain(&node.id, 1024) && ids.insert(node.id.as_str()),
                "invalid or duplicate graph node id"
            );
            ensure!(
                plain(&node.label, 256)
                    && node.subtitle.as_deref().is_none_or(|s| plain(s, 512))
                    && node
                        .badge
                        .as_deref()
                        .is_none_or(|s| plain(s, 16) && s.chars().count() <= 4),
                "invalid graph label"
            );
            ensure!(
                (0.0..=1.0).contains(&node.x)
                    && (0.0..=1.0).contains(&node.y)
                    && (2.0..=12.0).contains(&node.radius)
                    && node.prominence <= 3,
                "invalid graph node geometry"
            );
            ensure!(
                color_value(&node.color).is_some()
                    && node
                        .ring_color
                        .as_deref()
                        .is_none_or(|c| color_value(c).is_some()),
                "invalid graph node color"
            );
        }
        for edge in &self.edges {
            ensure!(
                ids.contains(edge.from.as_str()) && ids.contains(edge.to.as_str()),
                "graph edge refers to a missing node"
            );
            ensure!(
                edge.weight.is_finite()
                    && edge
                        .color
                        .as_deref()
                        .is_none_or(|c| color_value(c).is_some()),
                "invalid graph edge style"
            );
        }
        for region in &self.regions {
            ensure!(
                !region.label.is_empty()
                    && plain(&region.label, 128)
                    && color_value(&region.color).is_some()
                    && (0.0..=1.0).contains(&region.x)
                    && (0.0..=1.0).contains(&region.y)
                    && region.w > 0.
                    && region.h > 0.
                    && region.x + region.w <= 1.00001
                    && region.y + region.h <= 1.00001,
                "invalid graph region"
            );
        }
        ensure!(
            selected.is_none_or(|id| ids.contains(id)),
            "selected graph node is missing"
        );
        Ok(())
    }
}

struct Link {
    from: usize,
    to: usize,
    color: Option<u32>,
    weight: f32,
    directed: bool,
    dimmed: bool,
}

struct Vertex {
    color: u32,
    ring: Option<u32>,
    label: SharedString,
    badge: Option<SharedString>,
    incoming: usize,
    outgoing: usize,
    neighbors: Vec<usize>,
}

struct Mesh {
    data: Arc<GraphData>,
    edges: Vec<Link>,
    vertices: Vec<Vertex>,
}

impl Mesh {
    fn new(data: Arc<GraphData>) -> Self {
        let indices: HashMap<_, _> = data
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.as_str(), i))
            .collect();
        let mut vertices: Vec<_> = data
            .nodes
            .iter()
            .map(|n| Vertex {
                color: color_value(&n.color).unwrap_or_default(),
                ring: n.ring_color.as_deref().and_then(color_value),
                label: n.label.clone().into(),
                badge: n
                    .badge
                    .as_ref()
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .map(Into::into),
                incoming: 0,
                outgoing: 0,
                neighbors: Vec::new(),
            })
            .collect();
        let mut edges = Vec::with_capacity(data.edges.len());
        for edge in &data.edges {
            let (Some(&from), Some(&to)) = (
                indices.get(edge.from.as_str()),
                indices.get(edge.to.as_str()),
            ) else {
                continue;
            };
            vertices[from].outgoing += 1;
            vertices[to].incoming += 1;
            vertices[from].neighbors.push(to);
            vertices[to].neighbors.push(from);
            edges.push(Link {
                from,
                to,
                directed: edge.directed,
                dimmed: edge.dimmed,
                weight: edge.weight.clamp(0.5, 3.5),
                color: edge.color.as_deref().and_then(color_value),
            });
        }
        for vertex in &mut vertices {
            vertex.neighbors.sort_unstable();
            vertex.neighbors.dedup();
        }
        Self {
            data,
            edges,
            vertices,
        }
    }

    fn frame(&self, i: usize, bounds: Bounds<Pixels>) -> Camera {
        let n = &self.data.nodes[i];
        let (mut left, mut right, mut top, mut bottom) = (n.x, n.x, n.y, n.y);
        for &neighbor in &self.vertices[i].neighbors {
            let n = &self.data.nodes[neighbor];
            left = left.min(n.x);
            right = right.max(n.x);
            top = top.min(n.y);
            bottom = bottom.max(n.y);
        }
        let zoom = (0.83 / (right - left).max(bottom - top).max(0.18)).clamp(0.35, 4.5);
        Camera::centered(bounds, (left + right) * 0.5, (top + bottom) * 0.5, zoom)
    }
}

#[derive(Clone, Copy)]
struct Camera {
    zoom: f32,
    pan: Point<Pixels>,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            zoom: 1.,
            pan: Point::default(),
        }
    }
}

impl Camera {
    fn project(self, bounds: Bounds<Pixels>, n: &Node) -> Point<Pixels> {
        self.position(bounds, n.x, n.y)
    }

    fn position(self, bounds: Bounds<Pixels>, x: f32, y: f32) -> Point<Pixels> {
        let span = |length: Pixels| (length - px(2. * INSET)).max(px(1.)) * self.zoom;
        bounds.center()
            + self.pan
            + point(
                span(bounds.size.width) * (x - 0.5),
                span(bounds.size.height) * (y - 0.5),
            )
    }

    fn centered(bounds: Bounds<Pixels>, x: f32, y: f32, zoom: f32) -> Self {
        let mut camera = Self {
            zoom,
            ..Self::default()
        };
        camera.pan = bounds.center() - camera.position(bounds, x, y);
        camera
    }

    fn zoom_at(&mut self, bounds: Bounds<Pixels>, anchor: Point<Pixels>, factor: f32) {
        let zoom = (self.zoom * factor).clamp(0.35, 12.);
        let offset = anchor - bounds.center();
        self.pan = offset - (offset - self.pan) * (zoom / self.zoom);
        self.zoom = zoom;
    }
}

#[derive(IntoElement)]
pub(super) struct GraphWidget {
    pub(super) key: SharedString,
    pub(super) height: f32,
    pub(super) fill: bool,
    pub(super) data: Arc<GraphData>,
    pub(super) selected: Option<String>,
    pub(super) select: Option<FieldEvent>,
}

impl RenderOnce for GraphWidget {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let view = window.use_keyed_state(self.key, cx, |_, cx| GraphView {
            focus: cx.focus_handle().tab_stop(true),
            mesh: Rc::new(Mesh::new(self.data.clone())),
            selected: None,
            select: None,
            height: px(self.height),
            fill: self.fill,
            camera: Camera::default(),
            motion: None,
            bounds: Rc::default(),
            labels: Rc::default(),
            press: None,
            hovered: None,
        });
        view.update(cx, |view, _| {
            if !Arc::ptr_eq(&self.data, &view.mesh.data) {
                view.labels.borrow_mut().clear();
                view.mesh = Rc::new(Mesh::new(self.data));
                if view.hovered.is_some() {
                    view.hovered = view.hit(window.mouse_position());
                }
            }
            view.selected = self
                .selected
                .as_ref()
                .and_then(|id| view.mesh.data.nodes.iter().position(|n| n.id == *id));
            view.select = self.select;
            view.height = px(self.height);
            view.fill = self.fill;
        });
        view
    }
}

struct Press {
    start: Point<Pixels>,
    original_pan: Point<Pixels>,
    dragged: bool,
}

type GraphLabels = Vec<(usize, Bounds<Pixels>)>;

struct GraphView {
    focus: gpui::FocusHandle,
    mesh: Rc<Mesh>,
    selected: Option<usize>,
    hovered: Option<usize>,
    select: Option<FieldEvent>,
    height: Pixels,
    fill: bool,
    camera: Camera,
    motion: Option<(Instant, Camera, Camera)>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    labels: Rc<RefCell<GraphLabels>>,
    press: Option<Press>,
}

impl GraphView {
    fn animate(&mut self, target: Camera) {
        self.motion = Some((Instant::now(), self.camera, target));
    }

    fn update_camera(&mut self, window: &Window) {
        if let Some((start, from, to)) = self.motion {
            let t = (start.elapsed().as_secs_f32() / 0.19).min(1.);
            let ease = 1. - (1. - t).powi(3);
            self.camera.zoom = from.zoom + (to.zoom - from.zoom) * ease;
            self.camera.pan = from.pan + (to.pan - from.pan) * ease;
            if t >= 1. {
                self.motion = None;
            } else {
                window.request_animation_frame();
            }
        }
    }

    fn hit(&self, cursor: Point<Pixels>) -> Option<usize> {
        let bounds = self.bounds.get()?;
        if !bounds.contains(&cursor) {
            return None;
        }
        let mut best = None;
        for (index, node) in self.mesh.data.nodes.iter().enumerate() {
            let delta = cursor - self.camera.project(bounds, node);
            let d = f32::from(delta.x).hypot(f32::from(delta.y));
            if d <= node.radius.max(7.) && best.is_none_or(|(_, dist)| d < dist) {
                best = Some((index, d));
            }
        }
        best.map(|(i, _)| i).or_else(|| {
            self.labels
                .borrow()
                .iter()
                .find(|(_, b)| b.contains(&cursor))
                .map(|(i, _)| *i)
        })
    }

    fn key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.control
            || event.keystroke.modifiers.platform
            || event.keystroke.modifiers.alt
        {
            return;
        }
        let Some(bounds) = self.bounds.get() else {
            return;
        };
        match event.keystroke.key.as_str() {
            "+" | "=" => self.camera.zoom_at(bounds, bounds.center(), 1.3),
            "-" => self.camera.zoom_at(bounds, bounds.center(), 1. / 1.3),
            "0" | "home" => self.camera = Camera::default(),
            "f" if let Some(i) = self.selected.or(self.hovered) => {
                self.animate(self.mesh.frame(i, bounds));
                cx.stop_propagation();
                cx.notify();
                return;
            }
            "up" => self.camera.pan.y += px(40.),
            "down" => self.camera.pan.y -= px(40.),
            "left" => self.camera.pan.x += px(40.),
            "right" => self.camera.pan.x -= px(40.),
            "[" | "]" if !self.mesh.data.nodes.is_empty() => {
                let n = self.mesh.data.nodes.len();
                let next = if event.keystroke.key == "[" {
                    self.selected.map_or(n - 1, |i| (i + n - 1) % n)
                } else {
                    self.selected.map_or(0, |i| (i + 1) % n)
                };
                if let Some(select) = &self.select {
                    select(&self.mesh.data.nodes[next].id, window, cx);
                }
            }
            _ => return,
        }
        self.motion = None;
        cx.stop_propagation();
        cx.notify();
    }

    fn control(
        &self,
        label: &'static str,
        palette: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .id(label)
            .tooltip(move |window, cx| {
                crate::workspace::workspace_ui::hint(
                    match label {
                        "+" => "Zoom in (+)",
                        "−" => "Zoom out (−)",
                        "Focus" => "Frame selected node and neighbors (F)",
                        _ => "Fit graph (0)",
                    },
                    window,
                    cx,
                )
            })
            .px_2()
            .py_1()
            .cursor_pointer()
            .rounded(px(3.))
            .hover(move |s| s.bg(rgb(palette.highlight)))
            .child(label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(bounds) = this.bounds.get() {
                    this.motion = None;
                    match label {
                        "Focus" => {
                            if let Some(i) = this.selected.or(this.hovered) {
                                this.animate(this.mesh.frame(i, bounds));
                            }
                        }
                        "+" => this.camera.zoom_at(bounds, bounds.center(), 1.3),
                        "−" => this.camera.zoom_at(bounds, bounds.center(), 1. / 1.3),
                        _ => this.camera = Camera::default(),
                    }
                    cx.notify();
                }
                cx.stop_propagation();
            }))
    }
}

impl Render for GraphView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_camera(window);
        let palette = Palette::new(
            cx.global::<crate::config::preferences::Preferences>()
                .themes
                .appearance
                .is_dark(crate::config::theme::system_dark(window.appearance())),
        );
        let bounds = self.bounds.clone();
        let labels = self.labels.clone();
        let mesh = self.mesh.clone();
        let camera = self.camera;
        let selected = self.selected;
        let hover = self.hovered;
        let plot = canvas(
            move |b, _, _| bounds.set(Some(b)),
            move |b, (), window, cx| {
                let mut labels = labels.borrow_mut();
                GraphFrame {
                    mesh: &mesh,
                    camera,
                    bounds: b,
                    selected,
                    hover,
                    palette,
                }
                .paint(window, cx, &mut labels);
            },
        )
        .size_full();
        let surface = div()
            .id("graph-plot")
            .track_focus(&self.focus)
            .border_1()
            .border_color(rgb(palette.paper))
            .focus(|s| s.border_color(rgb(0x68bacd)))
            .on_key_down(cx.listener(Self::key))
            .absolute()
            .inset_0()
            .overflow_hidden()
            .cursor(gpui::CursorStyle::Crosshair)
            .child(plot)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
                    this.motion = None;
                    this.focus.focus(window);
                    this.press = Some(Press {
                        start: e.position,
                        original_pan: this.camera.pan,
                        dragged: false,
                    });
                    cx.stop_propagation();
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                if let Some(press) = &mut this.press
                    && e.pressed_button == Some(MouseButton::Left)
                {
                    let d = e.position - press.start;
                    if !press.dragged && d.x.abs().max(d.y.abs()) <= px(3.) {
                        return;
                    }
                    press.dragged = true;
                    this.camera.pan = press.original_pan + d;
                    this.hovered = None;
                    cx.notify();
                } else {
                    this.press = None;
                    let hit = this.hit(e.position);
                    if hit != this.hovered {
                        this.hovered = hit;
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseUpEvent, window, cx| {
                    if this.press.take().is_some_and(|p| !p.dragged)
                        && let Some(i) = this.hit(e.position)
                    {
                        if e.click_count == 2
                            && let Some(bounds) = this.bounds.get()
                        {
                            let node = &this.mesh.data.nodes[i];
                            this.animate(Camera::centered(
                                bounds,
                                node.x,
                                node.y,
                                (this.camera.zoom * 1.8).clamp(2., 12.),
                            ));
                            cx.notify();
                        } else if let Some(select) = &this.select {
                            select(&this.mesh.data.nodes[i].id, window, cx);
                        }
                    }
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.press = None;
                }),
            )
            .on_hover(cx.listener(|this, inside, _, cx| {
                if !inside && this.hovered.take().is_some() {
                    cx.notify();
                }
            }))
            .on_scroll_wheel(cx.listener(|this, e: &gpui::ScrollWheelEvent, _, cx| {
                if let Some(b) = this.bounds.get() {
                    this.motion = None;
                    let amount = f32::from(e.delta.pixel_delta(px(28.)).y);
                    this.camera
                        .zoom_at(b, e.position, (amount.clamp(-170., 170.) * 0.008).exp());
                    cx.notify();
                }
                cx.stop_propagation();
            }));
        div()
            .relative()
            .w_full()
            .min_w_0()
            .when_else(
                self.fill,
                |el| el.flex_1().min_h(self.height),
                |el| el.h(self.height).flex_shrink_0(),
            )
            .overflow_hidden()
            .rounded(px(5.))
            .bg(rgb(palette.paper))
            .child(surface)
            .child(
                div()
                    .id("graph-camera-controls")
                    .occlude()
                    .absolute()
                    .bottom_2()
                    .right_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .bg(rgb(palette.panel))
                    .rounded(px(4.))
                    .p(px(2.))
                    .text_size(px(11.))
                    .text_color(rgb(palette.text))
                    .child(self.control("−", palette, cx))
                    .child(
                        div()
                            .min_w(px(32.))
                            .text_center()
                            .child(format!("{:.0}%", self.camera.zoom * 100.)),
                    )
                    .child(self.control("+", palette, cx))
                    .when(self.selected.is_some(), |el| {
                        el.child(self.control("Focus", palette, cx))
                    })
                    .child(self.control("Fit", palette, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::protocol::UiNode;
    use gpui::size;

    #[test]
    fn graph_rejects_dangling_edges_duplicate_ids_and_invalid_geometry() -> Result<()> {
        let graph = serde_json::json!({"type":"graph","id":"map","height":260,
            "nodes":[{"id":"a","label":"symbol","x":0.2,"y":0.6,"color":"#77ccde"}],
            "edges":[],"selected":"a"});
        let validate =
            |value| -> Result<usize> { serde_json::from_value::<UiNode>(value)?.validate() };
        assert_eq!(validate(graph.clone())?, 2);
        let mut dangling = graph.clone();
        dangling["edges"] = serde_json::json!([{"from":"a","to":"b"}]);
        assert!(validate(dangling).is_err());
        let mut duplicate = graph.clone();
        let repeated = duplicate["nodes"][0].clone();
        duplicate["nodes"]
            .as_array_mut()
            .expect("nodes")
            .push(repeated);
        assert!(validate(duplicate).is_err());
        let mut outside = graph;
        outside["nodes"][0]["x"] = serde_json::json!(1.4);
        assert!(validate(outside).is_err());
        Ok(())
    }

    #[test]
    fn mesh_counts_direction_and_frames_only_the_immediate_neighborhood() -> Result<()> {
        let mut data: GraphData = serde_json::from_value(serde_json::json!({
            "nodes":[
                {"id":"a","label":"A","x":0.1,"y":0.2,"color":"00aaee","subtitle":"src/ui.rs:12","badge":"P0","ring_color":"#ff5566"},
                {"id":"b","label":"B","x":0.15,"y":0.35,"color":"bbcc44"},
                {"id":"c","label":"C","x":1.0,"y":1.0,"color":"664488","dimmed":true}
            ],
            "edges":[{"from":"a","to":"b","directed":true,"color":"#abcdef","weight":8.0},
                     {"from":"a","to":"a","directed":true,"weight":0.1}, {"from":"b","to":"c","dimmed":true}],
            "regions":[{"label":"Ready","x":0.0,"y":0.0,"w":0.2,"h":1.0,"color":"bbcc44"}]
        }))?;
        data.validate(Some("a"))?;
        assert_eq!(data.item_count(), 7);
        let mesh = Mesh::new(Arc::new(data.clone()));
        assert_eq!(
            (mesh.vertices[0].incoming, mesh.vertices[0].outgoing),
            (1, 2)
        );
        assert_eq!(mesh.vertices[0].neighbors, [0, 1]);
        assert_eq!((mesh.edges[0].weight, mesh.edges[1].weight), (3.5, 0.5));
        let b = Bounds::new(point(px(30.), px(24.)), size(px(800.), px(300.)));
        let frame = mesh.frame(0, b);
        for i in 0..2 {
            assert!(b.contains(&frame.project(b, &data.nodes[i])));
        }
        assert!(!b.contains(&frame.project(b, &data.nodes[2])));
        data.nodes[0].ring_color = Some("xyz".into());
        assert!(data.validate(None).is_err());
        data.nodes[0].ring_color = None;
        data.nodes[0].badge = Some("12345".into());
        assert!(data.validate(None).is_err());
        data.nodes[0].badge = None;
        data.regions[0].x = 0.85;
        assert!(data.validate(None).is_err());
        data.regions[0].x = 0.;
        data.regions.resize(25, data.regions[0].clone());
        assert!(data.validate(None).is_err());
        Ok(())
    }

    #[test]
    fn zoom_preserves_pointer_anchor_and_stops_at_maximum() {
        let rect = Bounds::new(point(px(40.), px(60.)), size(px(480.), px(300.)));
        let n = Node {
            id: "a".into(),
            label: "A".into(),
            x: 0.12,
            y: 0.83,
            color: "ffffff".into(),
            radius: 4.,
            prominence: 1,
            subtitle: None,
            badge: None,
            ring_color: None,
            dimmed: false,
        };
        let mut camera = Camera {
            pan: point(px(8.), px(-22.)),
            ..Camera::default()
        };
        let anchor = camera.project(rect, &n);
        camera.zoom_at(rect, anchor, 3.5);
        let projected = camera.project(rect, &n);
        assert!(
            (anchor.x - projected.x).abs() < px(0.001)
                && (anchor.y - projected.y).abs() < px(0.001)
        );
        camera.zoom_at(rect, anchor, 100.);
        assert_eq!(camera.zoom, 12.);
    }
}
