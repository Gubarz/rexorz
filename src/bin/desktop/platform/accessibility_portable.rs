use accesskit::{ActionRequest, Node, NodeId};
use gpui::{Context, Window};
use std::hash::{DefaultHasher, Hash, Hasher};

pub(crate) const ROOT: NodeId = NodeId(0);

pub(crate) fn node_id(kind: &str, key: &str, index: usize) -> NodeId {
    let mut hash = DefaultHasher::new();
    (kind, key, index).hash(&mut hash);
    NodeId(hash.finish().max(1))
}

#[allow(dead_code)]
pub(crate) enum Event {
    Activate,
    Deactivate,
    Action(ActionRequest),
}

pub(crate) struct Bridge;

impl Bridge {
    pub(crate) fn new<T: 'static>(
        _: &mut Window,
        _: &mut Context<T>,
        _: impl Fn(&mut T, Event, &mut Window, &mut Context<T>) + 'static,
    ) -> Self {
        Self
    }

    pub(crate) fn set_active(&mut self, _: bool) {}
    pub(crate) fn active(&self) -> bool {
        false
    }
    pub(crate) fn publish(&mut self, _: Vec<(NodeId, Node)>, _: NodeId, _: &Window) {}
}
