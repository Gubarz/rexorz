use super::*;
use gpui::{Bounds, Pixels, Point};
use rex_client::workspace::{FloatTemplate, PaneTemplate, TabTemplate};
use std::cell::Cell;

type Rect = [f32; 4];

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(in crate::settings) struct PanePath {
    pub layer: Option<usize>,
    pub branches: Vec<bool>,
}

impl PanePath {
    pub fn child(&self, after: bool) -> Self {
        let mut path = self.clone();
        path.branches.push(after);
        path
    }

    fn node<'a>(&self, tab: &'a TabTemplate) -> Option<&'a LayoutNodeTemplate> {
        let mut node = match self.layer {
            Some(layer) => &tab.floats.get(layer)?.root,
            None => &tab.root,
        };
        for &side in &self.branches {
            let LayoutNodeTemplate::Split { before, after, .. } = node else {
                return None;
            };
            node = if side { after } else { before };
        }
        Some(node)
    }

    fn node_mut<'a>(&self, tab: &'a mut TabTemplate) -> Option<&'a mut LayoutNodeTemplate> {
        let mut node = match self.layer {
            Some(layer) => &mut tab.floats.get_mut(layer)?.root,
            None => &mut tab.root,
        };
        for &side in &self.branches {
            let LayoutNodeTemplate::Split { before, after, .. } = node else {
                return None;
            };
            node = if side { after } else { before };
        }
        Some(node)
    }

    pub fn id(&self) -> String {
        let mut id = self
            .layer
            .map_or_else(|| "tiled".into(), |i| format!("float-{i}"));
        for &side in &self.branches {
            id.push(if side { 'r' } else { 'l' });
        }
        id
    }
}

#[derive(Clone)]
pub(in crate::settings) enum EditLayout {
    Tab(usize),
    AddTab,
    MoveTab(bool),
    RemoveTab,
    Startup,
    SelectPane(PanePath),
    Split(SplitDirection),
    RemovePane,
    AddFloat,
    MinimizeFloat,
    Ratio(f32),
    FloatGeometry(usize, f32),
}

#[derive(Clone)]
pub(super) enum Handle {
    Split(PanePath, Rect, SplitDirection),
    Move(usize),
    Resize(usize),
}

pub(super) struct DiagramDrag {
    handle: Handle,
    origin: Point<Pixels>,
    frame: Bounds<Pixels>,
    original: Rect,
}

#[derive(Default)]
pub(super) struct Diagram {
    pub tab: usize,
    pub pane: PanePath,
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
    pub drag: Option<DiagramDrag>,
    pub tabs_scroll: ScrollHandle,
}

impl LayoutEditor {
    pub fn tab(&self) -> &TabTemplate {
        &self.template.tabs[self.diagram.tab]
    }

    pub fn pane(&self) -> Option<&PaneTemplate> {
        match self.diagram.pane.node(self.tab())? {
            LayoutNodeTemplate::Pane(pane) => Some(pane),
            _ => None,
        }
    }

    pub fn parent_split(&self) -> Option<(SplitDirection, f32)> {
        let mut parent = self.diagram.pane.clone();
        parent.branches.pop()?;
        match parent.node(self.tab())? {
            LayoutNodeTemplate::Split {
                direction, ratio, ..
            } => Some((*direction, *ratio)),
            _ => None,
        }
    }

    pub fn pane_name(&self, path: &PanePath, pane: &PaneTemplate) -> String {
        pane.label.clone().unwrap_or_else(|| {
            if pane.flavor == rex_client::workspace::SHELL_FLAVOR {
                if path.layer.is_some() {
                    "Floating shell"
                } else {
                    "Shell"
                }
                .to_owned()
            } else {
                pane.flavor.rsplit('.').next().unwrap_or("Pane").to_owned()
            }
        })
    }

    pub fn selection_fields(&self) -> [String; 3] {
        [
            self.tab().label.clone().unwrap_or_default(),
            self.pane()
                .and_then(|pane| pane.label.clone())
                .unwrap_or_default(),
            self.pane()
                .and_then(|pane| pane.cwd.clone())
                .unwrap_or_default(),
        ]
    }

    pub fn update_selection_field(&mut self, field: Field, value: Option<String>) {
        if field == Field::TabName {
            self.template.tabs[self.diagram.tab].label = value;
        } else if let Some(LayoutNodeTemplate::Pane(pane)) = self
            .diagram
            .pane
            .node_mut(&mut self.template.tabs[self.diagram.tab])
        {
            match field {
                Field::PaneName => pane.label = value,
                Field::Directory => pane.cwd = value,
                _ => {}
            }
        }
    }

    pub fn select_first_pane(&mut self, layer: Option<usize>) {
        let mut path = PanePath {
            layer,
            branches: Vec::new(),
        };
        while matches!(
            path.node(self.tab()),
            Some(LayoutNodeTemplate::Split { .. })
        ) {
            path.branches.push(false);
        }
        self.diagram.pane = path;
    }

    pub fn tab_name(&self, index: usize) -> String {
        self.template.tabs[index]
            .label
            .clone()
            .unwrap_or_else(|| format!("Tab {}", index + 1))
    }

    pub fn can_add_pane(&self) -> bool {
        self.template.counts().1 < 32
    }

    pub fn can_remove_pane(&self) -> bool {
        self.diagram.pane.layer.is_some() || !self.diagram.pane.branches.is_empty()
    }

    pub fn can_edit(&self, action: &EditLayout) -> bool {
        match action {
            EditLayout::AddTab | EditLayout::Split(_) | EditLayout::AddFloat => self.can_add_pane(),
            EditLayout::RemoveTab => self.template.tabs.len() > 1,
            EditLayout::RemovePane => self.can_remove_pane(),
            EditLayout::MoveTab(true) => self.diagram.tab + 1 < self.template.tabs.len(),
            EditLayout::MoveTab(false) => self.diagram.tab > 0,
            EditLayout::Startup => self.diagram.tab != self.template.active_tab.unwrap_or_default(),
            _ => true,
        }
    }

    pub fn edit_diagram(&mut self, action: &EditLayout) -> bool {
        use EditLayout::*;
        if !self.can_edit(action) {
            return false;
        }
        self.diagram.drag = None;
        let index = self.diagram.tab;
        let selected = &self.diagram.pane;
        match action {
            Tab(tab) => {
                if *tab >= self.template.tabs.len() {
                    return false;
                }
                self.diagram.tab = *tab;
                self.select_first_pane(None);
            }
            AddTab => {
                self.diagram.tab = self.template.tabs.len();
                self.template.tabs.push(TabTemplate {
                    label: None,
                    root: blank_pane(),
                    floats: Vec::new(),
                });
                self.select_first_pane(None);
            }
            MoveTab(forward) => {
                let other = if *forward { index + 1 } else { index - 1 };
                self.template.tabs.swap(index, other);
                let active = self.template.active_tab.unwrap_or_default();
                if active == index || active == other {
                    self.template.active_tab = Some(if active == index { other } else { index });
                }
                self.diagram.tab = other;
            }
            RemoveTab => {
                self.template.tabs.remove(index);
                let active = self.template.active_tab.unwrap_or_default();
                self.diagram.tab = index.min(self.template.tabs.len() - 1);
                self.template.active_tab = Some(if index == active {
                    self.diagram.tab
                } else {
                    active - usize::from(index < active)
                });
                self.select_first_pane(None);
            }
            Startup => self.template.select_tab(index),
            SelectPane(path) => {
                if path.node(self.tab()).is_none() {
                    return false;
                }
                self.diagram.pane = path.clone();
                if matches!(
                    self.diagram.pane.node(self.tab()),
                    Some(LayoutNodeTemplate::Split { .. })
                ) {
                    self.select_first_pane(path.layer);
                }
            }
            Split(direction) => {
                let Some(node @ LayoutNodeTemplate::Pane(_)) =
                    selected.node_mut(&mut self.template.tabs[index])
                else {
                    return false;
                };
                let before = Box::new(std::mem::replace(node, blank_pane()));
                *node = LayoutNodeTemplate::Split {
                    direction: *direction,
                    ratio: 0.5,
                    before,
                    after: Box::new(blank_pane()),
                };
                self.diagram.pane.branches.push(true);
            }
            RemovePane => {
                let mut parent = selected.clone();
                if let Some(side) = parent.branches.pop() {
                    let Some(node @ LayoutNodeTemplate::Split { .. }) =
                        parent.node_mut(&mut self.template.tabs[index])
                    else {
                        return false;
                    };
                    if let LayoutNodeTemplate::Split { before, after, .. } =
                        std::mem::replace(node, blank_pane())
                    {
                        *node = if side { *before } else { *after };
                    }
                    while matches!(
                        parent.node(self.tab()),
                        Some(LayoutNodeTemplate::Split { .. })
                    ) {
                        parent.branches.push(false);
                    }
                    self.diagram.pane = parent;
                } else if let Some(layer) = selected.layer {
                    self.template.tabs[index].floats.remove(layer);
                    self.select_first_pane(None);
                }
            }
            AddFloat => {
                let tab = &mut self.template.tabs[index];
                let layer = tab.floats.len();
                let inset = 0.14 + 0.04 * (layer % 4) as f32;
                tab.floats.push(FloatTemplate {
                    bounds: [inset, inset, 0.48, 0.47],
                    minimized: false,
                    root: blank_pane(),
                });
                self.select_first_pane(Some(layer));
            }
            MinimizeFloat => {
                if let Some(layer) = selected.layer {
                    let layer = &mut self.template.tabs[index].floats[layer];
                    layer.minimized = !layer.minimized;
                    if layer.minimized {
                        clear_focus(&mut layer.root);
                    }
                }
            }
            Ratio(delta) => {
                let mut parent = selected.clone();
                if parent.branches.pop().is_some()
                    && let Some(LayoutNodeTemplate::Split { ratio, .. }) =
                        parent.node_mut(&mut self.template.tabs[index])
                {
                    *ratio = rounded(*ratio + delta).clamp(0.05, 0.95);
                }
            }
            FloatGeometry(axis, delta) => {
                if let Some(layer) = selected.layer {
                    let bounds = &mut self.template.tabs[index].floats[layer].bounds;
                    let limit = 1. - bounds[(axis + 2) % 4];
                    let lower = if *axis < 2 { 0. } else { 0.05_f32.min(limit) };
                    bounds[*axis] = rounded(bounds[*axis] + delta).clamp(lower, limit);
                }
            }
        }
        if matches!(
            action,
            AddTab | MoveTab(_) | RemoveTab | Split(_) | RemovePane | AddFloat
        ) {
            self.include_cwd = None;
        }
        self.error = self
            .template
            .validate()
            .err()
            .map(|error| error.to_string());
        if matches!(action, Tab(_) | AddTab | MoveTab(_) | RemoveTab) {
            self.diagram.tabs_scroll.scroll_to_item(self.diagram.tab);
        }
        true
    }

    pub(super) fn start_drag(&mut self, handle: Handle, origin: Point<Pixels>) {
        let frame = self.diagram.bounds.get();
        if frame.is_empty() {
            return;
        }
        let original = match &handle {
            Handle::Move(layer) | Handle::Resize(layer) => {
                let Some(layer) = self.tab().floats.get(*layer) else {
                    return;
                };
                layer.bounds
            }
            Handle::Split(..) => [0.; 4],
        };
        self.diagram.drag = Some(DiagramDrag {
            handle,
            origin,
            frame,
            original,
        });
    }

    pub fn drag_to(&mut self, point: Point<Pixels>) {
        let Some(drag) = &self.diagram.drag else {
            return;
        };
        let tab = &mut self.template.tabs[self.diagram.tab];
        let frame = drag.frame;
        match &drag.handle {
            Handle::Split(path, [x, y, w, h], direction) => {
                if let Some(LayoutNodeTemplate::Split { ratio, .. }) = path.node_mut(tab) {
                    let position = match direction {
                        SplitDirection::Horizontal => (point.x - frame.left()) / frame.size.width,
                        SplitDirection::Vertical => (point.y - frame.top()) / frame.size.height,
                    };
                    let t = match direction {
                        SplitDirection::Horizontal => (position - x) / w,
                        SplitDirection::Vertical => (position - y) / h,
                    };
                    *ratio = rounded(t).clamp(0.05, 0.95);
                }
            }
            Handle::Move(index) => {
                let [x, y, w, h] = drag.original;
                let dx = (point.x - drag.origin.x) / frame.size.width;
                let dy = (point.y - drag.origin.y) / frame.size.height;
                let Some(layer) = tab.floats.get_mut(*index) else {
                    return;
                };
                layer.bounds = [
                    rounded(x + dx).clamp(0., 1. - w),
                    rounded(y + dy).clamp(0., 1. - h),
                    w,
                    h,
                ];
            }
            Handle::Resize(index) => {
                let [x, y, w, h] = drag.original;
                let dx = (point.x - drag.origin.x) / frame.size.width;
                let dy = (point.y - drag.origin.y) / frame.size.height;
                let max_w = 1. - x;
                let max_h = 1. - y;
                let Some(layer) = tab.floats.get_mut(*index) else {
                    return;
                };
                layer.bounds = [
                    x,
                    y,
                    rounded(w + dx).clamp(0.05_f32.min(max_w), max_w),
                    rounded(h + dy).clamp(0.05_f32.min(max_h), max_h),
                ];
            }
        }
    }

    pub fn update_captured_directories(&mut self, captured: &SessionLayoutTemplate, include: bool) {
        for (tab, snapshot) in self.template.tabs.iter_mut().zip(&captured.tabs) {
            copy_directories(&mut tab.root, &snapshot.root, include);
            for (float, original) in tab.floats.iter_mut().zip(&snapshot.floats) {
                copy_directories(&mut float.root, &original.root, include);
            }
        }
    }
}

pub(super) fn split_rect([x, y, w, h]: Rect, direction: SplitDirection, ratio: f32) -> [Rect; 2] {
    match direction {
        SplitDirection::Horizontal => [
            [x, y, w * ratio, h],
            [x + w * ratio, y, w * (1. - ratio), h],
        ],
        SplitDirection::Vertical => [
            [x, y, w, h * ratio],
            [x, y + h * ratio, w, h * (1. - ratio)],
        ],
    }
}

fn blank_pane() -> LayoutNodeTemplate {
    LayoutNodeTemplate::Pane(PaneTemplate::default())
}

fn rounded(value: f32) -> f32 {
    (value * 1000.).round() / 1000.
}

fn clear_focus(node: &mut LayoutNodeTemplate) {
    match node {
        LayoutNodeTemplate::Pane(pane) => pane.focus = false,
        LayoutNodeTemplate::Split { before, after, .. } => {
            clear_focus(before);
            clear_focus(after);
        }
    }
}

fn copy_directories(node: &mut LayoutNodeTemplate, snapshot: &LayoutNodeTemplate, include: bool) {
    match (node, snapshot) {
        (LayoutNodeTemplate::Pane(pane), LayoutNodeTemplate::Pane(original)) => {
            if include && pane.cwd.is_none() {
                pane.cwd.clone_from(&original.cwd);
            } else if !include && pane.cwd == original.cwd {
                pane.cwd = None;
            }
        }
        (
            LayoutNodeTemplate::Split { before, after, .. },
            LayoutNodeTemplate::Split {
                before: left,
                after: right,
                ..
            },
        ) => {
            copy_directories(before, left, include);
            copy_directories(after, right, include);
        }
        _ => {}
    }
}
