use accesskit::{ActionRequest, Node, NodeId};
use gpui::{Context, Window};
use std::hash::{DefaultHasher, Hash, Hasher};

pub(super) const ROOT: NodeId = NodeId(0);

pub(super) fn node_id(kind: &str, key: &str, index: usize) -> NodeId {
    let mut hash = DefaultHasher::new();
    (kind, key, index).hash(&mut hash);
    NodeId(hash.finish().max(1))
}

#[allow(dead_code)]
pub(super) enum Event {
    Activate,
    Deactivate,
    Action(ActionRequest),
}

pub(super) struct Bridge;

impl Bridge {
    pub(super) fn new<T: 'static>(
        _: &mut Window,
        _: &mut Context<T>,
        _: impl Fn(&mut T, Event, &mut Window, &mut Context<T>) + 'static,
    ) -> Self {
        Self
    }

    pub(super) fn set_active(&mut self, _: bool) {}
    pub(super) fn active(&self) -> bool {
        false
    }
    pub(super) fn publish(&mut self, _: Vec<(NodeId, Node)>, _: NodeId, _: &Window) {}
}
