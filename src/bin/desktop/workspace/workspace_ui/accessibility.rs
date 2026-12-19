use super::*;
use crate::platform::accessibility::{Event, ROOT, node_id};
use crate::settings::confirmation;
use accesskit::{Action, Node, NodeId, Rect, Role, TextPosition, TextSelection};

impl WorkspaceUi {
    pub(super) fn accessibility_event(
        &mut self,
        event: Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            Event::Activate | Event::Deactivate => {
                self.accessibility
                    .set_active(matches!(event, Event::Activate));
                cx.notify();
            }
            Event::Action(request) => {
                if !self.accessibility.active()
                    || !matches!(request.action, Action::Focus | Action::Click)
                {
                    return;
                }
                if let Some((confirm, _)) = self.close_confirmation() {
                    let choice = confirm
                        .buttons()
                        .into_iter()
                        .enumerate()
                        .find(|(index, _)| {
                            node_id("close-confirmation-button", "", *index) == request.target_node
                        })
                        .map(|(index, _)| index)
                        .or_else(|| {
                            (request.target_node == node_id("close-opt-out", "", 0))
                                .then_some(confirmation::CHECKBOX)
                        });
                    if let Some(index) = choice {
                        match request.action {
                            Action::Click if index == confirmation::CHECKBOX => {
                                self.toggle_close_opt_out(cx)
                            }
                            Action::Click => self.answer_bulk_close(index == 1, window, cx),
                            Action::Focus => {
                                if let Some(picker) = &mut self.picker {
                                    picker.chosen = index;
                                    cx.notify();
                                }
                            }
                            _ => (),
                        }
                    }
                    return;
                }
                let tab = self
                    .active_accessible_tabs()
                    .find(|tab| node_id("tab", &tab.window_id, 0) == request.target_node)
                    .map(|tab| tab.window_id.clone());
                if let Some(tab) = tab {
                    self.choose_tab_from_input(tab, window, cx);
                } else if let Some(pane) = self
                    .tab()
                    .into_iter()
                    .flat_map(Self::blocks)
                    .find(|(block, _)| node_id("pane", &block.block_id, 0) == request.target_node)
                    .map(|(block, _)| block.block_id.clone())
                {
                    self.choose_pane(pane, window, cx);
                }
            }
        }
    }

    pub(super) fn active_accessible_tabs(&self) -> impl Iterator<Item = &WorkspaceWindow> {
        self.connection
            .session
            .state
            .iter()
            .filter_map(|state| state.view.as_ref())
            .flat_map(|view| &view.windows)
            .filter(|tab| {
                self.pinned_tab
                    .as_ref()
                    .is_none_or(|id| id == &tab.window_id)
                    && !self
                        .connection
                        .pane_registry
                        .detached
                        .contains_key(&tab.window_id)
            })
    }

    pub(super) fn publish_accessibility(&mut self, window: &Window, cx: &Context<Self>) {
        if !self.accessibility.active() {
            return;
        }
        if let Some((confirm, chosen)) = self.close_confirmation() {
            let mut root = Node::new(Role::Window);
            root.set_label(window.window_title());
            root.set_modal();
            let mut heading = Node::new(Role::Heading);
            heading.set_label(confirm.question);
            let mut detail = Node::new(Role::Label);
            detail.set_label(confirm.detail.clone());
            let mut nodes = vec![
                (node_id("close-confirmation-title", "", 0), heading),
                (node_id("close-confirmation-detail", "", 0), detail),
            ];
            for (index, label) in confirm.buttons().into_iter().enumerate() {
                let mut button = Node::new(Role::Button);
                button.set_label(label);
                button.add_action(Action::Focus);
                button.add_action(Action::Click);
                nodes.push((node_id("close-confirmation-button", "", index), button));
            }
            let mut checkbox = Node::new(Role::CheckBox);
            checkbox.set_label(confirmation::OPT_OUT);
            checkbox.set_toggled(if confirm.opt_out {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            });
            checkbox.add_action(Action::Focus);
            checkbox.add_action(Action::Click);
            let checkbox_id = node_id("close-opt-out", "", 0);
            nodes.push((checkbox_id, checkbox));
            root.set_children(nodes.iter().map(|(id, _)| *id).collect::<Vec<_>>());
            nodes.push((ROOT, root));
            self.accessibility.publish(
                nodes,
                if chosen == confirmation::CHECKBOX {
                    checkbox_id
                } else {
                    node_id("close-confirmation-button", "", chosen)
                },
                window,
            );
            return;
        }
        let mut nodes = Vec::new();
        let mut children = Vec::new();
        let mut focus = ROOT;
        if let Some(state) = self.connection.session.state.as_ref()
            && let Some(tab) = self.tab()
        {
            let prefer_generated = cx
                .global::<Preferences>()
                .flag(crate::settings::options::terminal::PREFER_GENERATED);
            let tab_list_id = node_id("tabs", "", 0);
            let mut tab_list = Node::new(Role::TabList);
            let tab_nodes: Vec<_> = self
                .active_accessible_tabs()
                .map(|candidate| {
                    let id = node_id("tab", &candidate.window_id, 0);
                    let mut item = Node::new(Role::Tab);
                    item.set_label(label(
                        &self
                            .connection
                            .tab_display_title(state, candidate, prefer_generated),
                        "Tab",
                    ));
                    item.set_selected(candidate.window_id == tab.window_id);
                    item.add_action(Action::Click);
                    item.add_action(Action::Focus);
                    nodes.push((id, item));
                    id
                })
                .collect();
            tab_list.set_children(tab_nodes);
            nodes.push((tab_list_id, tab_list));
            children.push(tab_list_id);

            for (block, _) in Self::blocks(tab) {
                let id = node_id("pane", &block.block_id, 0);
                let terminal = self
                    .connection
                    .pane_registry
                    .terminals
                    .get(&block.block_id)
                    .map(|pane| pane.read(cx));
                let mut node = Node::new(if terminal.is_some() {
                    Role::Terminal
                } else {
                    Role::Pane
                });
                let title = self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .map(|state| state.pane_title(block))
                    .unwrap_or_default();
                node.set_label(if title.is_empty() {
                    "Terminal".to_owned()
                } else {
                    title
                });
                node.add_action(Action::Focus);
                if let Some(pane) = terminal {
                    terminal_text(&block.block_id, pane, &mut node, &mut nodes);
                }
                if Some(block.block_id.as_str()) == self.active_id()
                    && self.picker.is_none()
                    && self.prompt.is_none()
                {
                    focus = id;
                }
                nodes.push((id, node));
                children.push(id);
            }
        }
        let mut root = Node::new(Role::Window);
        root.set_label(window.window_title());
        root.set_children(children);
        nodes.push((ROOT, root));
        self.accessibility.publish(nodes, focus, window);
    }
}

fn terminal_text(
    block: &str,
    pane: &TerminalPane,
    node: &mut Node,
    nodes: &mut Vec<(NodeId, Node)>,
) {
    node.set_read_only();
    let bounds = pane.grid_bounds();
    let left = f64::from(f32::from(bounds.left()));
    let top = f64::from(f32::from(bounds.top()));
    let width = f64::from(f32::from(bounds.size.width));
    let height = f64::from(f32::from(bounds.size.height));
    node.set_bounds(Rect::new(left, top, left + width, top + height));
    let Some(frame) = pane.displayed_frame() else {
        // Keep the terminal's Text interface stable while the first frame loads.
        let id = node_id("line", block, 0);
        let mut line = Node::new(Role::TextRun);
        line.set_value("\n");
        line.set_character_lengths([1]);
        node.set_children([id]);
        nodes.push((id, line));
        return;
    };
    let line_height = f64::from(f32::from(pane.metrics.height));
    let cell_width = f32::from(pane.metrics.width);

    let mut children = Vec::new();
    let mut anchor = None;
    let mut focus = None;
    let selection = pane
        .selection
        .or_else(|| frame.cursor.map(|cursor| (cursor, cursor)));
    for (row, line) in frame.accessibility_rows(pane.selection).enumerate() {
        let id = node_id("line", block, row);
        let mut child = Node::new(Role::TextRun);
        let y = top + row as f64 * line_height;
        child.set_bounds(Rect::new(left, y, left + width, y + line_height));
        child.set_character_positions(
            line.columns
                .iter()
                .map(|&column| f32::from(column) * cell_width)
                .collect::<Vec<_>>(),
        );
        child.set_character_widths(
            line.columns
                .iter()
                .enumerate()
                .map(|(index, &column)| {
                    let cells = line.columns.get(index + 1).map_or_else(
                        || u16::from(!line.text.ends_with('\n')),
                        |&next| next - column,
                    );
                    f32::from(cells) * cell_width
                })
                .collect::<Vec<_>>(),
        );
        if let Some((start, end)) = selection {
            let reversed = (start.row, start.col) > (end.row, end.col);
            let position = |column| TextPosition {
                node: id,
                character_index: line.columns.partition_point(|&current| current < column),
            };
            if usize::from(start.row) == row {
                anchor = Some(position(start.col.saturating_add(u16::from(reversed))));
            }
            if usize::from(end.row) == row {
                let column = end
                    .col
                    .saturating_add(u16::from(pane.selection.is_some() && !reversed));
                focus = Some(position(column));
            }
        }
        child.set_character_lengths(line.lengths);
        child.set_value(line.text);
        nodes.push((id, child));
        children.push(id);
    }
    if let (Some(anchor), Some(focus)) = (anchor, focus) {
        node.set_text_selection(TextSelection { anchor, focus });
    }
    node.set_children(children);
}
