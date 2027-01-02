//! Layout, scrolling and selection animation for the toolbar and sidebar tab strips.
use super::{
    ACTION_HEIGHT, ACTION_INSET, ACTION_WIDTH, INACTIVE_CHROME_OPACITY, TAB_HEIGHT, TAB_RADIUS,
    chrome_glyph, progress_bar, sidebar_text_size,
};
use crate::config::preferences::Preferences;
use crate::presentation::{Chrome, hint};
use crate::workspace::workspace_keys::WorkspaceKeymap;
use crate::workspace::workspace_ui::{
    activity::ACTIVITY_DOT_SIZE,
    appearance::duration,
    appearance_motion::{TabMeasure, TabMotion, measure_tab_pill, tab_pill_background},
    tab_order::{Hints, Scope, TabOrder},
};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, InteractiveElement, IntoElement, Modifiers,
    MouseButton, ParentElement, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement,
    Styled, StyledText, Task, Window, div, prelude::FluentBuilder, px, rgb,
};
use rex_config::options::{activity, appearance};
use rex_terminal_model::TerminalProgress;
use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

#[derive(Default)]
pub(in crate::workspace::workspace_ui) struct TabStrip {
    scroll: ScrollHandle,
    last: RefCell<Option<String>>,
    indicators: [TabMotion; 2],
    shortcuts: Option<HeldShortcuts>,
}

struct HeldShortcuts {
    visible: Rc<OnceCell<HashMap<i64, String>>>,
    _timer: Task<()>,
}

pub(super) struct Tab<'a> {
    pub(super) id: &'a str,
    pub(super) session: &'a str,
    pub(super) title: &'a str,
    pub(super) cwd: Option<&'a str>,
    pub(super) selected: bool,
    pub(super) grouped: bool,
    pub(super) can_close: bool,
    pub(super) shortcut: Option<&'a String>,
    pub(super) icons: Option<AnyElement>,
    pub(super) progress: Option<TerminalProgress>,
    pub(super) activity: Option<(AnyElement, Option<AnyElement>)>,
}

pub(super) struct View<'a> {
    strip: &'a TabStrip,
    colors: Chrome,
    vertical: bool,
    fill: bool,
    pub(super) narrow: bool,
    reserve_status: bool,
    text_size: f32,
    background: bool,
    duration: f32,
    measure: Option<TabMeasure>,
}

impl TabStrip {
    pub(in crate::workspace::workspace_ui) fn dismiss_hints(&mut self) -> bool {
        self.shortcuts
            .take()
            .is_some_and(|held| held.visible.get().is_some())
    }

    pub(in crate::workspace::workspace_ui) fn modifiers_changed<V: 'static>(
        &mut self,
        held: Modifiers,
        keys: &WorkspaceKeymap,
        cx: &mut Context<V>,
    ) {
        if self.dismiss_hints() {
            cx.notify();
        }
        let prefs = cx.global::<Preferences>();
        if held == Modifiers::default() || !prefs.flag(appearance::TAB_HINTS) {
            return;
        }
        let labels = keys.tab_shortcuts(held);
        if labels.is_empty() {
            return;
        }
        let delay = Duration::from_millis(prefs.integer(appearance::TAB_HINT_DELAY) as u64);
        // A delayed task can only reveal labels for this modifier press.
        let visible = Rc::new(OnceCell::new());
        let ready = visible.clone();
        self.shortcuts = Some(HeldShortcuts {
            visible,
            _timer: cx.spawn(async move |view, cx| {
                cx.background_executor().timer(delay).await;
                let _ = ready.set(labels);
                let _ = view.update(cx, |_, cx| cx.notify());
            }),
        });
    }

    pub(in crate::workspace::workspace_ui) fn hints<'a>(
        &'a self,
        navigation: Scope,
        sidebar: bool,
        hide_single: bool,
        order: impl Fn(Scope) -> TabOrder<'a>,
    ) -> Option<Hints<'a>> {
        let display = if sidebar {
            Scope::Sidebar
        } else {
            Scope::Session
        };
        let labels = self.shortcuts.as_ref().and_then(|held| held.visible.get());
        navigation.hints(display, hide_single, labels, order)
    }

    pub(super) fn view(
        &self,
        colors: Chrome,
        prefs: &Preferences,
        vertical: bool,
        current_session: bool,
        count: usize,
    ) -> View<'_> {
        let fill = !vertical && prefs.flag(appearance::FILL);
        let background = !fill || count > 1;
        let duration = duration(prefs);
        let measure = (current_session && background && duration > 0.).then(TabMeasure::default);
        if measure.is_none() && (current_session || !vertical) {
            *self.indicators[usize::from(vertical)].borrow_mut() = Default::default();
        }
        View {
            strip: self,
            colors,
            vertical,
            fill,
            narrow: vertical && prefs.window.sidebar_width < 160,
            reserve_status: vertical && prefs.flag(activity::TABS),
            text_size: if vertical {
                sidebar_text_size(prefs)
            } else {
                13.
            },
            background,
            duration,
            measure,
        }
    }

    fn reveal_index(&self, id: &str, visible_index: usize, animated: bool) -> Option<usize> {
        let mut last = self.last.borrow_mut();
        if last.as_deref() == Some(id) {
            return None;
        }
        *last = Some(id.to_owned());
        // The animated background occupies the first child of the scroll container.
        Some(visible_index + usize::from(animated))
    }
}

impl View<'_> {
    pub(super) fn bar(&self, session: Option<&str>) -> Stateful<Div> {
        let vertical = self.vertical;
        let c = self.colors;
        div()
            .id(SharedString::from(
                if let Some(id) = session.filter(|_| vertical) {
                    format!("sidebar-tabs:{id}")
                } else {
                    "tabs".to_owned()
                },
            ))
            .relative()
            .when(self.fill, |s| s.flex_1())
            .min_w_0()
            .flex()
            .items_center()
            .when(vertical, |s| {
                s.flex_col().w_full().flex_shrink_0().gap(px(4.))
            })
            .when(vertical && !c.active_window, |s| {
                s.opacity(INACTIVE_CHROME_OPACITY)
            })
            .when(!vertical, |s| {
                s.overflow_x_scroll()
                    .track_scroll(&self.strip.scroll)
                    .rounded_full()
                    .when(self.background, |s| s.bg(rgb(c.tab_well)))
                    .p(px(2.))
            })
            .children(
                self.measure
                    .clone()
                    .map(|measure| tab_pill_background(measure, c, vertical)),
            )
    }

    pub(super) fn pill(&self, index: usize, tab: Tab<'_>) -> Stateful<Div> {
        let c = self.colors;
        let vertical = self.vertical;
        let fill = self.fill;
        let Tab {
            id,
            session,
            title,
            cwd,
            selected,
            grouped,
            can_close,
            shortcut,
            icons,
            progress,
            activity,
        } = tab;
        if selected
            && !vertical
            && let Some(item) = self.strip.reveal_index(id, index, self.measure.is_some())
        {
            self.strip.scroll.scroll_to_item(item);
        }
        let (activity, message) = activity
            .map(|(dot, msg)| (Some(dot), msg))
            .unwrap_or_default();
        let activity = activity.or_else(|| {
            self.reserve_status.then(|| {
                div()
                    .size(px(ACTIVITY_DOT_SIZE))
                    .flex_shrink_0()
                    .into_any_element()
            })
        });
        div()
            .id(SharedString::from(id.to_owned()))
            .h(px(TAB_HEIGHT))
            .flex_shrink_0()
            .when(!vertical && !fill, |s| {
                s.max_w(px(264.)).when(message.is_some(), |s| s.w(px(264.)))
            })
            .when(fill, |s| s.flex_1().min_w_0())
            .when(fill && can_close, |s| s.min_w(px(112.)))
            .px(px(if self.narrow { 6. } else { 11. }))
            .when(can_close || vertical, |s| s.pr(px(ACTION_INSET)))
            .gap(px(9.))
            .flex()
            .items_center()
            .rounded(px(TAB_RADIUS))
            .when_some(progress, |pill, progress| {
                pill.relative()
                    .overflow_hidden()
                    .child(progress_bar(progress, c, false, px(8.)))
            })
            .when(vertical, |s| s.w_full())
            .cursor_pointer()
            .when(selected && self.background, |tab| {
                if let Some(measure) = &self.measure {
                    tab.relative().child(measure_tab_pill(
                        measure.clone(),
                        self.strip.indicators[usize::from(vertical)].clone(),
                        (session.to_owned(), vertical),
                        id.to_owned(),
                        self.duration,
                    ))
                } else {
                    tab.bg(rgb(c.selected)).shadow_sm()
                }
            })
            .when(grouped && !selected, |tab| tab.bg(rgb(c.selected)))
            .text_color(rgb(if selected || grouped { c.text } else { c.muted }))
            .when(!selected && !grouped, |s| {
                s.hover(move |h| h.bg(rgb(c.hover)))
            })
            .when_some(shortcut, |pill, key| {
                pill.child(
                    div()
                        .rounded_sm()
                        .px_1()
                        .bg(rgb(c.panel))
                        .text_size(px(11.))
                        .child(key.clone()),
                )
            })
            .children(icons)
            .child(message.unwrap_or_else(|| {
                let tab_text = match cwd {
                    Some(path) => {
                        let text = format!("{title} {path}");
                        let suffix = title.len()..text.len();
                        StyledText::new(text).with_highlights([(suffix, rgb(c.muted).into())])
                    }
                    None => StyledText::new(title.to_owned()),
                };
                div()
                    .min_w_0()
                    .when(vertical || fill, |s| s.flex_grow())
                    .line_clamp(1)
                    .text_ellipsis()
                    .text_size(px(self.text_size))
                    .child(tab_text)
                    .into_any_element()
            }))
            .children(activity)
    }

    pub(super) fn close_slot(
        &self,
        on_close: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    ) -> Option<AnyElement> {
        let (width, height) = close_size(self.vertical, on_close.is_some())?;
        let slot = div().w(px(width)).h(px(height)).flex_shrink_0();
        let Some(on_close) = on_close else {
            return Some(slot.into_any_element());
        };
        let c = self.colors;
        Some(
            slot.id("close-tab")
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(c.line)))
                .tooltip(|window, cx| hint("Close Tab and All Panes", window, cx))
                .child(chrome_glyph("ui-close", c))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(on_close)
                .into_any_element(),
        )
    }

    pub(super) fn finish(
        self,
        bar: Stateful<Div>,
        floating_region: Option<AnyElement>,
    ) -> AnyElement {
        if self.vertical {
            bar.into_any_element()
        } else {
            div()
                .relative()
                .flex()
                .min_w_0()
                .when(self.fill, |rail| rail.flex_1())
                .child(bar.flex_1())
                .children(floating_region)
                .into_any_element()
        }
    }
}

fn close_size(vertical: bool, can_close: bool) -> Option<(f32, f32)> {
    if vertical {
        Some((ACTION_WIDTH, ACTION_HEIGHT))
    } else {
        can_close.then_some((20., 20.))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ACTION_HEIGHT, ACTION_WIDTH, HeldShortcuts, Scope, TabOrder, TabStrip, close_size,
    };
    use crate::workspace::workspace_ui::HostId;
    use gpui::Task;
    use std::{cell::OnceCell, collections::HashMap, rc::Rc};

    #[test]
    fn replacing_a_pending_chord_cannot_reveal_its_labels() {
        let first = Rc::new(OnceCell::new());
        let second = Rc::new(OnceCell::new());
        let mut strip = TabStrip {
            shortcuts: Some(HeldShortcuts {
                visible: first.clone(),
                _timer: Task::ready(()),
            }),
            ..Default::default()
        };
        assert!(!strip.dismiss_hints());
        strip.shortcuts = Some(HeldShortcuts {
            visible: second.clone(),
            _timer: Task::ready(()),
        });
        first.set(HashMap::from([(1, "old".to_owned())])).unwrap();
        assert!(
            strip
                .hints(Scope::Session, false, false, |_| panic!(
                    "pending hints should not enumerate tabs"
                ))
                .unwrap()
                .is_empty()
        );

        let view = serde_json::from_value(serde_json::json!({
            "session_id": "s", "revision": 1,
            "windows": [{"window_id": "a", "layers": []}]
        }))
        .unwrap();
        second.set(HashMap::from([(1, "new".to_owned())])).unwrap();
        let hints = strip
            .hints(Scope::Session, false, false, |_| {
                TabOrder::session(HostId(0), Some(&view), |_, _| true)
            })
            .unwrap();
        assert_eq!(hints[&(HostId(0), "s", "a")], "new");
        assert!(strip.dismiss_hints());
        assert!(!strip.dismiss_hints());
    }

    #[test]
    fn reveal_only_on_selection_change_and_skip_the_animated_background() {
        let strip = TabStrip::default();
        assert_eq!(strip.reveal_index("a", 2, true), Some(3));
        assert_eq!(strip.reveal_index("a", 1, true), None);
        assert_eq!(strip.reveal_index("b", 0, false), Some(0));
        assert_eq!(strip.reveal_index("a", 2, false), Some(2));
    }

    #[test]
    fn read_only_tabs_reserve_close_space_only_in_the_sidebar() {
        assert_eq!(close_size(true, true), Some((ACTION_WIDTH, ACTION_HEIGHT)));
        assert_eq!(close_size(true, false), close_size(true, true));
        assert_eq!(close_size(false, false), None);
        assert_eq!(close_size(false, true), Some((20., 20.)));
    }
}
