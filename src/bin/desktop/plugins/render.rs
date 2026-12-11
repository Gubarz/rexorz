use super::{
    Plugins, PluginsChanged,
    controls::{InputWidget, SelectWidget, value_event},
    images::ImageWidget,
    protocol::{Align, DrawOp, Justify, TextWeight, Tone, UiAction, UiNode},
};
use crate::workspace::workspace_ui::{
    Chrome, blend, hint, window_controls, window_corner_radius, window_resize_handles,
};
use gpui::{
    AnyElement, App, Bounds, Context, Decorations, FontWeight, MouseButton, PathBuilder, Render,
    SharedString, Window, WindowBounds, WindowControlArea, WindowHandle, WindowOptions, canvas,
    div, point, prelude::*, px, rgb, size,
};
use std::rc::Rc;

pub(crate) type ActionDispatch = Rc<dyn Fn(UiAction, &mut Window, &mut App)>;

pub(crate) fn tone_color(tone: Tone, custom: Option<&str>, c: Chrome) -> u32 {
    if let Some(parsed) = custom.and_then(parse_hex) {
        return parsed;
    }
    match tone {
        Tone::Neutral => c.text,
        Tone::Muted => c.muted,
        Tone::Accent => c.accent,
        Tone::Ok => 0x4fb87a,
        Tone::Warn => 0xe0a848,
        Tone::Danger => 0xd95555,
        Tone::Info => 0x5aa7e6,
    }
}

fn tone_pill_bg(tone: Tone, custom: Option<&str>, c: Chrome) -> u32 {
    let base = tone_color(tone, custom, c);
    match tone {
        Tone::Neutral | Tone::Muted if custom.is_none() => c.tab_well,
        _ => blend(c.panel, base, 0.22),
    }
}

fn parse_hex(raw: &str) -> Option<u32> {
    let trimmed = raw.trim().trim_start_matches('#');
    (trimmed.len() == 6)
        .then(|| u32::from_str_radix(trimmed, 16).ok())
        .flatten()
}

fn font_weight(weight: TextWeight) -> FontWeight {
    match weight {
        TextWeight::Normal => FontWeight::NORMAL,
        TextWeight::Medium => FontWeight::MEDIUM,
        TextWeight::Semibold => FontWeight::SEMIBOLD,
        TextWeight::Bold => FontWeight::BOLD,
    }
}

pub(crate) fn render_node(
    node: &UiNode,
    c: Chrome,
    dispatch: &ActionDispatch,
    id_prefix: &str,
    index: usize,
) -> AnyElement {
    let key = SharedString::from(format!("{id_prefix}-{index}"));
    match node {
        UiNode::Graph {
            id,
            height,
            fill,
            data,
            selected,
            on_select,
        } => super::graph::GraphWidget {
            key: format!("{key}-graph-{id}").into(),
            height: *height,
            fill: *fill,
            data: data.clone(),
            selected: selected.clone(),
            select: value_event(id, on_select.as_ref(), dispatch),
        }
        .into_any_element(),
        UiNode::Image {
            png_base64,
            width,
            height,
            radius,
        } => ImageWidget::new(png_base64, *width, *height, *radius).into_any_element(),
        UiNode::Row {
            gap,
            pad,
            align,
            children,
            ..
        }
        | UiNode::Col {
            gap,
            pad,
            align,
            children,
        } => {
            let mut el = div()
                .flex()
                .min_w_0()
                .gap(px(gap.clamp(0., 64.)))
                .p(px(pad.clamp(0., 64.)));
            el = match align {
                Align::Start => el.items_start(),
                Align::Center => el.items_center(),
                Align::End => el.items_end(),
                Align::Stretch => el,
            };
            if let UiNode::Row { justify, wrap, .. } = node {
                el = match justify {
                    Justify::Start => el.justify_start(),
                    Justify::Center => el.justify_center(),
                    Justify::End => el.justify_end(),
                    Justify::Between => el.justify_between(),
                };
                el = el.when(*wrap, |el| el.flex_wrap());
            } else {
                el = el.flex_col().when(
                    children.iter().any(|child| {
                        matches!(child, UiNode::Split(split) if split.fill)
                            || matches!(child, UiNode::Graph { fill: true, .. })
                    }),
                    |el| el.h_full().min_h_0(),
                );
            }
            el.children(
                children
                    .iter()
                    .enumerate()
                    .map(|(i, child)| render_node(child, c, dispatch, &key, i)),
            )
            .into_any_element()
        }
        UiNode::Scroll {
            max_height,
            gap,
            children,
        } => {
            let mut el = div()
                .id(key.clone())
                .flex()
                .flex_col()
                .min_h_0()
                .flex_1()
                .overflow_y_scroll()
                .gap(px(gap.clamp(0., 64.)));
            if let Some(max_h) = max_height {
                el = el.max_h(px(max_h.clamp(40., 2000.)));
            }
            for (i, child) in children.iter().enumerate() {
                el = el.child(render_node(child, c, dispatch, &key, i));
            }
            el.into_any_element()
        }
        UiNode::Grid {
            columns,
            gap,
            children,
        } => {
            let cols = (*columns).clamp(1, 8);
            let mut grid = div().flex().flex_col().w_full().gap(px(gap.clamp(0., 64.)));
            for (row_idx, chunk) in children.chunks(cols).enumerate() {
                let mut row = div().flex().flex_row().w_full().gap(px(gap.clamp(0., 64.)));
                for (col_idx, child) in chunk.iter().enumerate() {
                    row = row.child(div().flex_1().min_w_0().child(render_node(
                        child,
                        c,
                        dispatch,
                        &key,
                        row_idx * cols + col_idx,
                    )));
                }
                grid = grid.child(row);
            }
            grid.into_any_element()
        }
        UiNode::Card {
            title,
            tone,
            pad,
            gap,
            on_click,
            children,
        } => {
            let border = match tone {
                Tone::Neutral | Tone::Muted => c.line,
                _ => blend(c.line, tone_color(*tone, None, c), 0.55),
            };
            let mut card = div()
                .id(key.clone())
                .flex()
                .flex_col()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(border))
                .bg(rgb(c.panel))
                .p(px(pad.clamp(4., 32.)))
                .gap(px(gap.clamp(0., 32.)));
            if let Some(title) = title {
                card = card.child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(c.muted))
                        .truncate()
                        .child(title.clone()),
                );
            }
            for (i, child) in children.iter().enumerate() {
                card = card.child(render_node(child, c, dispatch, &key, i));
            }
            if let Some(action) = on_click.clone() {
                let dispatch = dispatch.clone();
                card = card
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| dispatch(action.clone(), window, cx));
            }
            card.into_any_element()
        }
        UiNode::Code(excerpt) => excerpt.view(key, c).into_any_element(),
        UiNode::Spacer => div().flex_1().into_any_element(),
        UiNode::Divider { vertical } => {
            if *vertical {
                div()
                    .w(px(1.))
                    .h(px(14.))
                    .mx(px(2.))
                    .bg(rgb(c.line))
                    .flex_shrink_0()
                    .into_any_element()
            } else {
                div()
                    .h(px(1.))
                    .w_full()
                    .my(px(2.))
                    .bg(rgb(c.line))
                    .flex_shrink_0()
                    .into_any_element()
            }
        }
        UiNode::Text {
            value,
            size: text_size,
            weight,
            mono,
            tone,
            color,
            truncate,
        } => {
            let mut el = div()
                .text_color(rgb(tone_color(*tone, color.as_deref(), c)))
                .font_weight(font_weight(*weight))
                .text_size(px(text_size.unwrap_or(12.).clamp(9., 36.)));
            if *mono {
                el = el.font_family("monospace");
            }
            if *truncate {
                el = el.min_w_0().truncate();
            }
            el.child(value.clone()).into_any_element()
        }
        UiNode::Pill {
            text,
            subtext,
            tone,
            color,
            dot,
            tooltip,
            on_click,
        } => {
            let fg = tone_color(*tone, color.as_deref(), c);
            let bg = tone_pill_bg(*tone, color.as_deref(), c);
            let mut pill = div()
                .id(key)
                .flex()
                .items_center()
                .flex_shrink_0()
                .gap(px(5.))
                .px(px(7.))
                .py(px(2.))
                .rounded_full()
                .bg(rgb(bg))
                .text_size(px(11.));
            if *dot {
                pill = pill.child(div().size(px(6.)).rounded_full().bg(rgb(fg)));
            }
            pill = pill.child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if matches!(tone, Tone::Neutral) && color.is_none() {
                        c.text
                    } else {
                        fg
                    }))
                    .child(text.clone()),
            );
            if let Some(sub) = subtext {
                pill = pill.child(div().text_color(rgb(c.muted)).child(sub.clone()));
            }
            if let Some(tip) = tooltip.clone() {
                pill = pill.tooltip(move |window, cx| hint(tip.clone(), window, cx));
            }
            if let Some(action) = on_click.clone() {
                let dispatch = dispatch.clone();
                pill = pill
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| dispatch(action.clone(), window, cx));
            }
            pill.into_any_element()
        }
        UiNode::Dot {
            tone,
            color,
            size: dot_size,
        } => div()
            .size(px(dot_size.clamp(4., 18.)))
            .rounded_full()
            .flex_shrink_0()
            .bg(rgb(tone_color(*tone, color.as_deref(), c)))
            .into_any_element(),
        UiNode::Progress {
            value,
            width,
            height,
            tone,
            color,
            label,
        } => {
            let ratio = value.clamp(0., 1.);
            let fill_color = tone_color(*tone, color.as_deref(), c);
            let mut track = div()
                .h(px(height.clamp(3., 18.)))
                .rounded_full()
                .bg(rgb(c.tab_well))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(ratio))
                        .rounded_full()
                        .bg(rgb(fill_color)),
                );
            track = if let Some(w) = width {
                track.w(px(w.clamp(24., 600.))).flex_shrink_0()
            } else {
                track.flex_1().min_w(px(40.))
            };
            let mut row = div().flex().items_center().gap(px(6.)).child(track);
            if let Some(text) = label {
                row = row.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(c.muted))
                        .flex_shrink_0()
                        .child(text.clone()),
                );
            }
            row.into_any_element()
        }
        UiNode::Sparkline {
            values,
            width,
            height,
            tone,
            color,
        } => {
            let stroke_color = tone_color(*tone, color.as_deref(), c);
            let points = values.clone();
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    if points.len() < 2 {
                        return;
                    }
                    let mut min = f32::INFINITY;
                    let mut max = f32::NEG_INFINITY;
                    for &v in &points {
                        if v.is_finite() {
                            min = min.min(v);
                            max = max.max(v);
                        }
                    }
                    if !min.is_finite() || !max.is_finite() {
                        return;
                    }
                    let span = (max - min).max(1e-6);
                    let mut path = PathBuilder::stroke(px(1.5));
                    let count = (points.len() - 1) as f32;
                    let mut started = false;
                    for (i, &v) in points.iter().enumerate() {
                        if !v.is_finite() {
                            continue;
                        }
                        let x = bounds.left() + bounds.size.width * (i as f32 / count);
                        let norm = (v - min) / span;
                        let y = bounds.bottom() - bounds.size.height * norm;
                        let pt = point(x, y);
                        if !started {
                            path.move_to(pt);
                            started = true;
                        } else {
                            path.line_to(pt);
                        }
                    }
                    if let Ok(built) = path.build() {
                        window.paint_path(built, rgb(stroke_color));
                    }
                },
            )
            .w(px(width.clamp(16., 400.)))
            .h(px(height.clamp(8., 120.)))
            .flex_shrink_0()
            .into_any_element()
        }
        UiNode::Button {
            label,
            tone,
            compact,
            on_click,
            ..
        } => {
            let bg = match tone {
                Tone::Neutral | Tone::Muted => c.selected,
                _ => tone_pill_bg(*tone, None, c),
            };
            let fg = match tone {
                Tone::Neutral | Tone::Muted => c.text,
                _ => tone_color(*tone, None, c),
            };
            let mut btn = div()
                .id(key)
                .flex_shrink_0()
                .rounded(px(5.))
                .bg(rgb(bg))
                .text_color(rgb(fg))
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(if *compact { 11. } else { 12. }))
                .px(px(if *compact { 6. } else { 10. }))
                .py(px(if *compact { 2. } else { 5. }))
                .child(label.clone());
            if let Some(action) = on_click.clone() {
                let dispatch = dispatch.clone();
                btn = btn
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| dispatch(action.clone(), window, cx));
            }
            btn.into_any_element()
        }
        UiNode::Toggle {
            label,
            checked,
            on_toggle,
        } => {
            let track_bg = if *checked { c.accent } else { c.tab_well };
            let mut row = div()
                .id(key)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .px(px(4.))
                .py(px(2.))
                .rounded(px(5.))
                .child(div().text_color(rgb(c.text)).child(label.clone()))
                .child(
                    div()
                        .w(px(28.))
                        .h(px(16.))
                        .rounded_full()
                        .bg(rgb(track_bg))
                        .p(px(2.))
                        .flex()
                        .items_center()
                        .when(*checked, |s| s.justify_end())
                        .child(div().size(px(12.)).rounded_full().bg(rgb(0xffffff))),
                );
            if let Some(action) = on_toggle.clone() {
                let dispatch = dispatch.clone();
                row = row
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(c.hover)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| dispatch(action.clone(), window, cx));
            }
            row.into_any_element()
        }
        UiNode::Input {
            id,
            value,
            placeholder,
            on_change,
            on_submit,
        } => InputWidget {
            key: format!("{key}-input-{id}").into(),
            value: value.clone(),
            placeholder: placeholder.clone(),
            change: value_event(id, on_change.as_ref(), dispatch),
            submit: value_event(id, on_submit.as_ref(), dispatch),
        }
        .into_any_element(),
        UiNode::Select {
            id,
            options,
            selected,
            on_select,
        } => SelectWidget {
            key: format!("{key}-select-{id}").into(),
            options: options.clone(),
            selected: selected.clone(),
            change: value_event(id, on_select.as_ref(), dispatch),
        }
        .into_any_element(),
        UiNode::Split(split) => split.render(c, dispatch, key),
        UiNode::Ledger(ledger) => ledger.render(c, dispatch, &key),
        UiNode::Table {
            columns,
            rows,
            empty,
        } => {
            let line = |cells: &[String]| {
                div()
                    .flex()
                    .gap_1()
                    .min_w_0()
                    .children(cells.iter().map(|cell| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .px_2()
                            .py_1()
                            .child(cell.clone())
                    }))
            };
            let mut table = div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .rounded(px(5.))
                .overflow_hidden()
                .border_1()
                .border_color(rgb(c.line))
                .child(
                    line(columns)
                        .bg(rgb(c.tab_well))
                        .font_weight(FontWeight::SEMIBOLD),
                );
            if rows.is_empty() {
                table = table.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_color(rgb(c.muted))
                        .child(empty.as_deref().unwrap_or("No rows").to_owned()),
                );
            } else {
                table = table.children(
                    rows.iter()
                        .map(|row| line(row).border_t_1().border_color(rgb(c.line))),
                );
            }
            table.into_any_element()
        }
        UiNode::List { items, empty } => {
            if items.is_empty() {
                return div()
                    .px_2()
                    .py_1()
                    .text_color(rgb(c.muted))
                    .child(empty.clone().unwrap_or_else(|| "Nothing to show".into()))
                    .into_any_element();
            }
            let mut col = div().flex().flex_col().gap(px(2.)).w_full();
            for (i, item) in items.iter().enumerate() {
                let row_id = SharedString::from(format!("{key}-item-{i}"));
                let mut row = div()
                    .id(row_id)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .px_2()
                    .py_1()
                    .rounded(px(5.))
                    .when(item.active, |s| s.bg(rgb(c.selected)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .flex_1()
                            .child(div().truncate().child(item.title.clone()))
                            .when_some(item.subtitle.clone(), |el, sub| {
                                el.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(c.muted))
                                        .truncate()
                                        .child(sub),
                                )
                            }),
                    );
                if let Some(badge) = &item.badge {
                    let badge_fg = tone_color(item.tone, None, c);
                    let badge_bg = tone_pill_bg(item.tone, None, c);
                    row = row.child(
                        div()
                            .flex_shrink_0()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded_full()
                            .bg(rgb(badge_bg))
                            .text_size(px(10.))
                            .text_color(rgb(badge_fg))
                            .child(badge.clone()),
                    );
                }
                if let Some(action) = item.on_click.clone() {
                    let dispatch = dispatch.clone();
                    row = row
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgb(c.hover)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| dispatch(action.clone(), window, cx));
                }
                col = col.child(row);
            }
            col.into_any_element()
        }
        UiNode::Tabs { items } => {
            let mut row = div()
                .flex()
                .items_center()
                .gap(px(4.))
                .p(px(2.))
                .rounded(px(6.))
                .bg(rgb(c.tab_well));
            for (i, item) in items.iter().enumerate() {
                let tab_id = SharedString::from(format!("{key}-tab-{i}"));
                let mut tab = div()
                    .id(tab_id)
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .text_size(px(11.))
                    .when(item.active, |s| {
                        s.bg(rgb(c.selected)).font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(item.label.clone());
                if let Some(badge) = &item.badge {
                    tab = tab.child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(tone_color(item.tone, None, c)))
                            .child(badge.clone()),
                    );
                }
                if let Some(action) = item.on_click.clone() {
                    let dispatch = dispatch.clone();
                    tab = tab
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgb(c.hover)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| dispatch(action.clone(), window, cx));
                }
                row = row.child(tab);
            }
            row.into_any_element()
        }
        UiNode::Canvas { width, height, ops } => {
            let ops = ops.clone();
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    for op in &ops {
                        match op {
                            DrawOp::Rect {
                                x,
                                y,
                                w,
                                h,
                                tone,
                                color,
                                radius,
                            } => {
                                let rect = Bounds::new(
                                    point(bounds.left() + px(*x), bounds.top() + px(*y)),
                                    size(px(w.max(0.)), px(h.max(0.))),
                                );
                                let mut quad =
                                    gpui::fill(rect, rgb(tone_color(*tone, color.as_deref(), c)));
                                if *radius > 0. {
                                    quad.corner_radii = gpui::Corners::all(px(*radius));
                                }
                                window.paint_quad(quad);
                            }
                            DrawOp::Line {
                                x1,
                                y1,
                                x2,
                                y2,
                                width,
                                tone,
                                color,
                            } => {
                                let mut path = PathBuilder::stroke(px(width.clamp(0.5, 24.)));
                                path.move_to(point(
                                    bounds.left() + px(*x1),
                                    bounds.top() + px(*y1),
                                ));
                                path.line_to(point(
                                    bounds.left() + px(*x2),
                                    bounds.top() + px(*y2),
                                ));
                                if let Ok(built) = path.build() {
                                    window.paint_path(
                                        built,
                                        rgb(tone_color(*tone, color.as_deref(), c)),
                                    );
                                }
                            }
                            DrawOp::Circle {
                                cx: circle_x,
                                cy: circle_y,
                                r,
                                tone,
                                color,
                            } => {
                                let r = r.max(0.);
                                let rect = Bounds::new(
                                    point(
                                        bounds.left() + px(*circle_x - r),
                                        bounds.top() + px(*circle_y - r),
                                    ),
                                    size(px(r * 2.), px(r * 2.)),
                                );
                                let mut quad =
                                    gpui::fill(rect, rgb(tone_color(*tone, color.as_deref(), c)));
                                quad.corner_radii = gpui::Corners::all(px(r));
                                window.paint_quad(quad);
                            }
                        }
                    }
                },
            )
            .w(px(width.clamp(0., 2048.)))
            .h(px(height.clamp(0., 2048.)))
            .flex_shrink_0()
            .into_any_element()
        }
    }
}

pub(crate) struct PluginWindow {
    plugin_id: String,
    surface_id: String,
    title: String,
}

impl PluginWindow {
    pub(crate) fn open(
        plugin_id: String,
        surface_id: String,
        title: String,
        default_size: [f32; 2],
        cx: &mut App,
    ) -> anyhow::Result<WindowHandle<Self>> {
        let options = surface_window_options(default_size, cx);
        let window_title = title.clone();
        let handle = cx.open_window(options, move |window, cx| {
            crate::platform::desktop_presence::window_opened(window, cx);
            window.set_window_title(&window_title);
            cx.new(|cx| {
                cx.observe_global::<PluginsChanged>(|_, cx| cx.notify())
                    .detach();
                Self {
                    plugin_id,
                    surface_id,
                    title,
                }
            })
        })?;
        Ok(handle)
    }
}

impl Render for PluginWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        let snapshot = cx.global::<Plugins>().snapshot();
        let plugin = snapshot
            .plugins
            .iter()
            .find(|p| p.manifest.id == self.plugin_id);
        let title = plugin
            .and_then(|p| {
                p.manifest
                    .surface(&self.surface_id)
                    .map(|spec| p.title(spec))
            })
            .unwrap_or(&self.title);
        if title != self.title {
            self.title = title.to_owned();
            window.set_window_title(&self.title);
        }
        let title = self.title.clone();
        let surface = plugin.and_then(|p| p.surfaces.get(&self.surface_id));

        let plugin_id = self.plugin_id.clone();
        let surface_id = self.surface_id.clone();
        let dispatch: ActionDispatch = Rc::new(move |action, window, cx| match action {
            UiAction::PluginEvent { event, payload } => {
                cx.global::<Plugins>()
                    .send_ui_event(&plugin_id, &surface_id, None, event, payload);
            }
            UiAction::CloseSurface { surface } => {
                if surface == surface_id {
                    window.remove_window();
                } else {
                    Plugins::close_window(&plugin_id, &surface, cx);
                }
            }
            UiAction::RexAction { action, args } => {
                Plugins::run_workspace_action(&plugin_id, &action, &args, cx);
            }
            UiAction::OpenWindow { surface } => {
                Plugins::open_window(&plugin_id, &surface, cx);
            }
            UiAction::OpenPopover { .. } | UiAction::OpenHud { .. } => {}
        });

        let body = if let Some(surface) = surface {
            render_node(surface, c, &dispatch, "plugin-win", 0)
        } else {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(c.muted))
                .child(
                    plugin
                        .map_or("Plugin unavailable", |plugin| {
                            plugin
                                .last_error
                                .as_deref()
                                .unwrap_or("Waiting for plugin surface…")
                        })
                        .to_owned(),
                )
                .into_any_element()
        };

        surface_window(title, body, c.into(), window)
    }
}

pub(super) fn surface_window_options(default_size: [f32; 2], cx: &App) -> WindowOptions {
    let width = default_size[0].clamp(300., 2400.);
    let height = default_size[1].clamp(220., 1600.);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(width), px(height)),
            cx,
        ))),
        window_decorations: Some(gpui::WindowDecorations::Client),
        app_id: Some("rexorz".into()),
        ..Default::default()
    }
}

#[derive(Clone, Copy)]
pub(super) struct SurfaceWindowColors {
    pub(super) background: u32,
    pub(super) header: u32,
    pub(super) line: u32,
    pub(super) text: u32,
    pub(super) hover: u32,
}

impl From<Chrome> for SurfaceWindowColors {
    fn from(c: Chrome) -> Self {
        Self {
            background: c.background,
            header: c.panel,
            line: c.line,
            text: c.text,
            hover: c.hover,
        }
    }
}

pub(super) fn surface_window(
    title: String,
    body: AnyElement,
    c: SurfaceWindowColors,
    window: &Window,
) -> impl IntoElement + use<> {
    let corner_radius = window_corner_radius(window);
    div()
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(corner_radius)
        .bg(rgb(c.background))
        .text_color(rgb(c.text))
        .text_size(px(12.))
        .child(
            div()
                .h(px(36.))
                .px_3()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(rgb(c.line))
                .bg(rgb(c.header))
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .flex()
                        .items_center()
                        .window_control_area(WindowControlArea::Drag)
                        .on_mouse_down(MouseButton::Left, |event, window, _| {
                            if event.click_count == 2 {
                                window.zoom_window();
                            } else {
                                window.start_window_move();
                            }
                        })
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(title),
                        ),
                )
                .when(
                    matches!(window.window_decorations(), Decorations::Client { .. })
                        && !window.is_fullscreen(),
                    |header| header.child(window_controls(window, c.text, c.hover)),
                ),
        )
        .child(
            div()
                .id("plugin-window-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .child(body),
        )
        .children(window_resize_handles(window))
}
