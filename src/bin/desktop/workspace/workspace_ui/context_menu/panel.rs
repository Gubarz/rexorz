//! A menu's navigation and rendering live as long as its GPUI entity.
use super::{Command, Item};
use crate::workspace::workspace_ui::{Chrome, hint, line_icon};
use gpui::{
    Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Pixels, Point, Render,
    ScrollHandle, StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder,
    px, rgb,
};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum Event {
    Dismiss,
    Activate(Command),
}

impl EventEmitter<Event> for Panel {}

#[derive(Default)]
struct Level {
    parent: Option<usize>,
    scroll: ScrollHandle,
}

pub(in crate::workspace::workspace_ui) struct Panel {
    position: Point<Pixels>,
    root: Vec<Item>,
    submenus: Vec<Vec<Item>>,
    levels: Vec<Level>,
    selected: Option<Command>,
    hover: Option<(Command, Task<()>)>,
    pub(super) loading: bool,
}

impl Panel {
    pub(super) fn new(position: Point<Pixels>, root: Vec<Item>) -> Self {
        Self {
            position,
            root,
            submenus: Vec::new(),
            levels: vec![Level::default()],
            selected: None,
            hover: None,
            loading: false,
        }
    }

    pub(super) fn refresh(&mut self, mut items: Vec<Item>) {
        if let Some(first) = self.root.iter().position(|i| i.command.is_block()) {
            items.extend(self.root.drain(first..));
        }
        self.root = items;
    }

    pub(super) fn loaded(&mut self, items: Vec<Item>, submenus: Vec<Vec<Item>>) {
        self.root.extend(items);
        self.submenus = submenus;
        self.loading = false;
    }

    fn items(&self, depth: usize) -> Option<&[Item]> {
        match self.levels.get(depth)?.parent {
            Some(parent) => self.submenus.get(parent).map(Vec::as_slice),
            None => Some(&self.root),
        }
    }

    fn open_branch(&mut self, depth: usize, parent: Option<usize>) {
        self.levels.truncate(depth + 1);
        if let Some(index) = parent {
            self.levels.push(Level {
                parent: Some(index),
                ..Default::default()
            });
        }
        self.selected = None;
    }

    fn activate(&mut self, depth: usize, command: Command) -> Option<Event> {
        self.hover = None;
        if !self
            .items(depth)?
            .iter()
            .any(|item| item.enabled && item.command == command)
        {
            return None;
        }
        if let Command::Submenu(index) = command {
            self.open_branch(depth, Some(index));
            self.selected = self
                .items(depth + 1)?
                .iter()
                .find(|i| i.enabled)
                .map(|i| i.command);
            None
        } else {
            Some(Event::Activate(command))
        }
    }

    fn key(&mut self, key: &str) -> Option<Event> {
        self.hover = None;
        if self.loading {
            return (key == "escape").then_some(Event::Dismiss);
        }
        let depth = self.levels.len() - 1;
        let items = self.items(depth)?;
        match key {
            "left" | "escape" if depth > 0 => {
                self.selected = self
                    .levels
                    .pop()
                    .and_then(|level| level.parent)
                    .map(Command::Submenu);
            }
            "escape" => return Some(Event::Dismiss),
            "enter" | "right" => {
                let command = self
                    .selected
                    .or_else(|| items.iter().find(|i| i.enabled).map(|i| i.command))?;
                if key == "enter" || matches!(command, Command::Submenu(_)) {
                    return self.activate(depth, command);
                }
            }
            "up" | "down" => {
                let up = key == "up";
                let len = items.len();
                let start = items
                    .iter()
                    .position(|item| item.enabled && Some(item.command) == self.selected)
                    .unwrap_or(if up { 0 } else { len.saturating_sub(1) });
                if let Some(index) = (1..=len)
                    .map(|step| (start + if up { len - step } else { step }) % len)
                    .find(|&index| items[index].enabled)
                {
                    self.selected = Some(items[index].command);
                    self.levels[depth].scroll.scroll_to_item(index);
                }
            }
            _ => {}
        }
        None
    }

    pub(in crate::workspace::workspace_ui) fn key_down(
        &mut self,
        key: &str,
        cx: &mut Context<Self>,
    ) {
        let before = (self.selected, self.levels.len());
        if let Some(event) = self.key(key) {
            cx.emit(event);
        } else if before != (self.selected, self.levels.len()) {
            cx.notify();
        }
    }

    fn leave(&mut self, command: Command) -> bool {
        if self
            .hover
            .as_ref()
            .is_some_and(|(pending, _)| *pending == command)
        {
            self.hover = None;
        }
        if self.selected == Some(command) {
            self.selected = None;
            return true;
        }
        false
    }

    fn hover_menu_item(
        &mut self,
        depth: usize,
        command: Command,
        enabled: bool,
        inside: bool,
        cx: &mut Context<Self>,
    ) {
        if !inside {
            if self.leave(command) {
                cx.notify();
            }
            return;
        }
        self.hover = None;
        if self.selected.take().is_some() {
            cx.notify();
        }
        let child = self.levels.get(depth + 1).and_then(|l| l.parent);
        let next = match command {
            Command::Submenu(i) if enabled => Some(i),
            _ => None,
        };
        if child == next {
            return;
        }
        if child.is_none() {
            self.open_branch(depth, next);
            cx.notify();
            return;
        }
        // Don't close an open child while the pointer crosses siblings diagonally.
        let delay = cx.spawn(async move |panel, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = panel.update(cx, |panel, cx| {
                panel.hover = None;
                panel.open_branch(depth, next);
                cx.notify();
            });
        });
        self.hover = Some((command, delay));
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chrome = Chrome::appearance(window, cx);
        let viewport = window.viewport_size();
        let has_blocks = self.root.last().is_some_and(|i| i.command.is_block());
        let width =
            px(if has_blocks { 248. } else { 172. }).min((viewport.width - px(8.)).max(px(1.)));
        let row_height = px(29.);
        let mut x = self
            .position
            .x
            .min(viewport.width - width - px(4.))
            .max(px(4.));
        let mut y = self.position.y;
        // Continue in the same direction until the next panel would be clipped.
        let mut open_left = false;
        let mut overlay = div()
            .absolute()
            .inset_0()
            .id("context-menu-dismiss")
            .occlude()
            .on_any_mouse_down(cx.listener(|_, _, _, cx| {
                cx.emit(Event::Dismiss);
                cx.stop_propagation();
            }));
        if self.loading {
            return overlay;
        }
        for (depth, level) in self.levels.iter().enumerate() {
            let Some(items) = self.items(depth) else {
                break;
            };
            let height = row_height * items.len() + px(10.);
            y = y.min(viewport.height - height - px(4.)).max(px(4.));
            let child = self
                .levels
                .get(depth + 1)
                .and_then(|l| l.parent)
                .map(Command::Submenu);
            let active = child.or(self.selected);
            let anchor = child.and_then(|cmd| items.iter().position(|i| i.command == cmd));
            let right_edge = viewport.width - px(4.);
            open_left = (open_left && x - width >= px(4.)) || x + width * 2. > right_edge;
            overlay = overlay.child(
                div()
                    .absolute()
                    .left(x)
                    .top(y)
                    .w(width)
                    .id(("context-menu", depth))
                    .max_h((viewport.height - px(8.)).max(px(1.)))
                    .track_scroll(&level.scroll)
                    .overflow_y_scroll()
                    .occlude()
                    .bg(rgb(chrome.panel))
                    .border_1()
                    .border_color(rgb(chrome.line))
                    .rounded(px(7.))
                    .shadow_md()
                    .p(px(4.))
                    .text_size(px(13.))
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .children(items.iter().enumerate().map(|(index, item)| {
                        let command = item.command;
                        let enabled = item.enabled;
                        let submenu = matches!(command, Command::Submenu(_));
                        div()
                            .id(("context-menu-item", index))
                            .h(row_height)
                            .px_2()
                            .flex()
                            .items_center()
                            .rounded(px(4.))
                            .when(item.divider, |row| {
                                row.border_t_1().border_color(rgb(chrome.line))
                            })
                            .text_color(rgb(if !item.enabled {
                                chrome.muted
                            } else if item.destructive {
                                if chrome.dark { 0xff9189 } else { 0xb42318 }
                            } else {
                                chrome.text
                            }))
                            .when(item.enabled && active == Some(item.command), |row| {
                                row.bg(rgb(chrome.selected))
                            })
                            .when_some(item.disabled_reason.clone(), |row, reason| {
                                row.tooltip(move |window, cx| hint(reason.clone(), window, cx))
                            })
                            .on_hover(cx.listener(move |panel, inside, _, cx| {
                                panel.hover_menu_item(depth, command, enabled, *inside, cx);
                            }))
                            .when(enabled, |row| {
                                row.cursor_pointer()
                                    .hover(move |row| row.bg(rgb(chrome.hover)))
                                    .on_click(cx.listener(move |panel, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(event) = panel.activate(depth, command) {
                                            cx.emit(event);
                                        } else {
                                            cx.notify();
                                        }
                                    }))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(item.label.clone()),
                            )
                            .when(submenu, |row| {
                                row.child(if open_left {
                                    line_icon(&[&[(10, 3), (5, 8), (10, 13)]])
                                } else {
                                    line_icon(&[&[(6, 3), (11, 8), (6, 13)]])
                                })
                            })
                    })),
            );
            let Some(index) = anchor else { break };
            y += row_height * index + level.scroll.offset().y;
            x = if open_left {
                (x - width).max(px(4.))
            } else {
                x + width
            };
        }
        overlay
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, Event, Item, Panel};
    use gpui::{Point, Task};

    #[test]
    fn keyboard_selection_survives_reordering_and_ignores_removed_commands() {
        let rename = || Item::new("Rename", Command::Rename);
        let transfer = || Item::new("Move Tab", Command::TransferTab);
        let mut panel = Panel::new(Point::default(), vec![rename(), transfer()]);
        panel.key("up");
        panel.refresh(vec![transfer(), rename()]);
        assert!(matches!(
            panel.key("enter"),
            Some(Event::Activate(Command::TransferTab))
        ));
        panel.refresh(vec![rename()]);
        assert!(panel.key("enter").is_none());
        panel.refresh(vec![
            rename(),
            Item {
                enabled: false,
                ..transfer()
            },
        ]);
        assert!(panel.key("enter").is_none());
        panel.key("down");
        assert!(matches!(
            panel.key("enter"),
            Some(Event::Activate(Command::Rename))
        ));
    }

    #[test]
    fn nested_keyboard_navigation_survives_root_refresh() {
        let mut panel = Panel::new(Point::default(), Vec::new());
        panel.loaded(
            vec![Item::new("View", Command::Submenu(0))],
            vec![
                vec![Item::new("Text", Command::Submenu(1))],
                vec![Item::new("Wrap", Command::Block(0))],
            ],
        );
        panel.key("right");
        panel.key("right");
        panel.refresh(vec![Item::new("Close", Command::Close)]);
        assert!(matches!(
            panel.key("enter"),
            Some(Event::Activate(Command::Block(0)))
        ));
        panel.key("left");
        assert!(panel.selected == Some(Command::Submenu(1)));
        panel.key("escape");
        assert!(panel.selected == Some(Command::Submenu(0)));
        assert!(matches!(panel.key("escape"), Some(Event::Dismiss)));
    }

    #[test]
    fn crossing_a_sibling_or_using_the_keyboard_cancels_delayed_hover() {
        let mut panel = Panel::new(Point::default(), vec![Item::new("Close", Command::Close)]);
        panel.hover = Some((Command::Close, Task::ready(())));
        panel.leave(Command::Rename);
        assert!(panel.hover.is_some());
        panel.leave(Command::Close);
        assert!(panel.hover.is_none());
        panel.hover = Some((Command::Close, Task::ready(())));
        panel.key("down");
        assert!(panel.hover.is_none());
        assert!(panel.selected == Some(Command::Close));
    }
}
