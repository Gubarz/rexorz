//! Bridge the platform accessibility thread to the GPUI window that owns the UI.
use accesskit::{
    ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Node, NodeId, TreeId,
    TreeInfo, TreeUpdate,
};
use gpui::{Context, Window};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

pub(crate) const ROOT: NodeId = NodeId(0);

pub(crate) fn node_id(kind: &str, key: &str, index: usize) -> NodeId {
    let mut generator = DefaultHasher::new();
    (kind, key, index).hash(&mut generator);
    NodeId(generator.finish().max(1))
}

pub(crate) enum Event {
    Activate,
    Deactivate,
    Action(ActionRequest),
}

#[derive(Clone)]
struct Bus(async_channel::Sender<Event>);

impl ActivationHandler for Bus {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        let _ = self.0.try_send(Event::Activate);
        None
    }
}
impl DeactivationHandler for Bus {
    fn deactivate_accessibility(&mut self) {
        let _ = self.0.try_send(Event::Deactivate);
    }
}
impl ActionHandler for Bus {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.0.try_send(Event::Action(request));
    }
}

pub(crate) struct Bridge {
    adapter: accesskit_unix::Adapter,
    active: bool,
    focused: NodeId,
    window_focused: bool,
    previous: HashMap<NodeId, Node>,
}

impl Bridge {
    pub(crate) fn new<T: 'static>(
        window: &mut Window,
        cx: &mut Context<T>,
        on_event: impl Fn(&mut T, Event, &mut Window, &mut Context<T>) + 'static,
    ) -> Self {
        let (tx, rx) = async_channel::unbounded();
        let bus = Bus(tx);
        cx.spawn_in(window, async move |view, cx| {
            while let Ok(event) = rx.recv().await {
                if view
                    .update_in(cx, |view, window, cx| on_event(view, event, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            adapter: accesskit_unix::Adapter::new(bus.clone(), bus.clone(), bus),
            active: false,
            focused: ROOT,
            window_focused: false,
            previous: HashMap::new(),
        }
    }

    pub(crate) fn set_active(&mut self, value: bool) {
        self.previous.clear();
        self.active = value;
    }

    pub(crate) fn active(&self) -> bool {
        self.active
    }

    pub(crate) fn publish(&mut self, nodes: Vec<(NodeId, Node)>, focus: NodeId, window: &Window) {
        let focused = window.is_window_active();
        if focused != self.window_focused {
            self.adapter.update_window_focus_state(focused);
            self.window_focused = focused;
        }
        let mut previous = std::mem::take(&mut self.previous);
        let first = previous.is_empty();
        let mut changed = Vec::new();
        for (id, node) in nodes {
            if previous.remove(&id).as_ref() != Some(&node) {
                changed.push((id, node.clone()));
            }
            self.previous.insert(id, node);
        }
        if !changed.is_empty() || focus != self.focused || !previous.is_empty() {
            self.focused = focus;
            self.adapter.update_if_active(|| TreeUpdate {
                nodes: changed,
                tree: first.then(|| {
                    let mut tree = TreeInfo::new(ROOT);
                    tree.toolkit_name = Some("GPUI".into());
                    tree
                }),
                tree_id: TreeId::ROOT,
                focus,
            });
        }
    }
}
