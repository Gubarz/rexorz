//! Interactive custom theme editor with a live HSV/RGB color picker, contrast
//! feedback, clickable terminal preview, and visual 16/256-color palette browser.
mod color_math;
mod picker;

use super::*;
use crate::workspace::workspace_ui::hint;
use anyhow::ensure;
use color_math::{
    ANSI_NAMES, ANSI_SHORT, TERMINAL_COLORS, contrast_badge, contrast_ratio, is_light_color,
    parse_hex, relative_luminance, rgb_channels, rgb_to_hsl, rgb_to_hsv, slot_info,
};
use gpui::{ClipboardItem, Entity, Subscription};
use picker::PickerDrag;
use rex_config::options::appearance;
use rex_config::theme::appearance::{AppColor, Colors as AppColors, Interface};
use rex_config::theme::{ColorSlot, Theme};
use std::time::Instant;

struct ColorTip {
    swatch: u32,
    text: SharedString,
}

fn application_colors(theme: &Theme, cx: &App) -> AppColors {
    let prefs = cx.global::<Preferences>();
    let interface = theme.interface.as_ref();
    let tint = interface
        .and_then(|ui| ui.tint)
        .unwrap_or_else(|| prefs.flag(appearance::TINT));
    let style = interface
        .and_then(|ui| ui.style.as_deref())
        .unwrap_or_else(|| prefs.text(appearance::STYLE));
    AppColors::resolve(theme, tint, style)
}

fn theme_color(theme: &Theme, slot: ColorSlot, cx: &App) -> u32 {
    match slot {
        ColorSlot::Application(color) => application_colors(theme, cx).color_at(color),
        _ => theme.color_at(slot),
    }
}

impl Render for ColorTip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::appearance(window, cx);
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(c.line))
            .bg(rgb(c.field))
            .px(px(8.))
            .py(px(4.))
            .shadow_sm()
            .text_size(px(12.))
            .text_color(rgb(c.text))
            .child(
                div()
                    .size(px(11.))
                    .flex_shrink_0()
                    .rounded(px(3.))
                    .border_1()
                    .border_color(rgb(c.line))
                    .bg(rgb(self.swatch)),
            )
            .child(self.text.clone())
    }
}

fn color_tip(swatch: u32, text: impl Into<SharedString>, cx: &mut App) -> gpui::AnyView {
    let text = text.into();
    cx.new(|_| ColorTip { swatch, text }).into()
}

pub(super) struct ThemeEditor {
    original: Theme,
    draft: Theme,
    slot: ColorSlot,
    hsv: (f32, f32, f32),
    last_hex_synced: String,
    last_index_synced: String,
    copied_hex: Option<String>,
    drag: Option<PickerDrag>,
    last_present: Option<Instant>,
    show_extended_grid: bool,
    saving: bool,
    name: Entity<OptionField>,
    color: Entity<OptionField>,
    index: Entity<OptionField>,
    _color_input: Subscription,
    _index_input: Subscription,
}

impl ThemeEditor {
    pub(super) fn active_rgb(&self, cx: &App) -> u32 {
        parse_hex(self.color.read(cx).value())
            .unwrap_or_else(|_| theme_color(&self.draft, self.slot, cx))
    }

    fn preview_color(&self, slot: ColorSlot, cx: &App) -> u32 {
        if slot == self.slot {
            self.active_rgb(cx)
        } else {
            theme_color(&self.draft, slot, cx)
        }
    }

    fn is_modified(&self, slot: ColorSlot, cx: &App) -> bool {
        self.preview_color(slot, cx) != theme_color(&self.original, slot, cx)
    }

    fn set_color(&mut self, slot: ColorSlot, rgb: u32, cx: &App) {
        let colors = application_colors(&self.draft, cx);
        self.draft.set_color(slot, rgb, colors);
    }

    fn modified_count(&self, cx: &App) -> usize {
        let mut count = TERMINAL_COLORS
            .iter()
            .filter(|(slot, _)| self.is_modified(*slot, cx))
            .count();
        count += (0..=255u8)
            .filter(|i| self.is_modified(ColorSlot::Indexed(*i), cx))
            .count();
        count += AppColor::ALL
            .into_iter()
            .filter(|slot| self.is_modified(ColorSlot::Application(*slot), cx))
            .count();
        if let (Some(current), Some(original)) = (&self.draft.interface, &self.original.interface) {
            count += [
                current.tint != original.tint,
                current.active_pane_border != original.active_pane_border,
                current.style != original.style,
                current.blur != original.blur,
                current.window_opacity != original.window_opacity,
                current.pane_opacity != original.pane_opacity,
                current.colors.is_some() != original.colors.is_some(),
            ]
            .into_iter()
            .filter(|changed| *changed)
            .count();
        }
        if self.draft.dark != self.original.dark {
            count += 1;
        }
        count
    }
}

impl Settings {
    pub(super) fn edit_theme(&mut self, source: &Theme, cx: &mut Context<Self>) {
        let prefs = cx.global::<Preferences>();
        let mut draft = theme::editable_copy(source);
        draft.interface = Some(Interface {
            tint: Some(prefs.flag(appearance::TINT)),
            active_pane_border: Some(if prefs.flag(appearance::BORDER) {
                prefs.text(appearance::BORDER_COLOR).to_owned()
            } else {
                "off".to_owned()
            }),
            style: Some(prefs.text(appearance::STYLE).to_owned()),
            blur: Some(prefs.flag(appearance::BLUR)),
            window_opacity: Some(
                if prefs
                    .client
                    .options
                    .contains_key(appearance::WINDOW_OPACITY)
                {
                    prefs.integer(appearance::WINDOW_OPACITY) as u8
                } else {
                    crate::config::theme::appearance::opacity(prefs, false)
                },
            ),
            pane_opacity: Some(
                if prefs.client.options.contains_key(appearance::PANE_OPACITY) {
                    prefs.integer(appearance::PANE_OPACITY) as u8
                } else {
                    crate::config::theme::appearance::opacity(prefs, true)
                },
            ),
            colors: source
                .interface
                .as_ref()
                .and_then(|interface| interface.colors),
        });
        let original = draft.clone();
        let slot = ColorSlot::Foreground;
        let initial_rgb = draft.color_at(slot);
        let initial_hex = format!("#{initial_rgb:06x}");
        let hsv = rgb_to_hsv(initial_rgb, 210.0);
        let name = cx.new(|cx| OptionField::text(draft.name.clone(), cx));
        let color = cx.new(|cx| OptionField::text(initial_hex.clone(), cx));
        let color_input = cx.observe(&color, |settings, field, cx| {
            settings.sync_hex_input(&field, cx);
        });
        let index = cx.new(|cx| OptionField::text("16".into(), cx));
        let index_input = cx.observe(&index, |settings, field, cx| {
            settings.sync_index_input(&field, cx);
        });
        self.theme_editor = Some(ThemeEditor {
            original,
            draft,
            slot,
            hsv,
            last_hex_synced: initial_hex,
            last_index_synced: "16".into(),
            copied_hex: None,
            drag: None,
            last_present: None,
            show_extended_grid: false,
            saving: false,
            name,
            color,
            index,
            _color_input: color_input,
            _index_input: index_input,
        });
        self.show(Page::ThemeEditor, cx);
    }

    fn sync_application_picker(editor: &mut ThemeEditor, cx: &mut Context<Self>) {
        let rgb = theme_color(&editor.draft, editor.slot, cx);
        let hex = format!("#{rgb:06x}");
        editor.hsv = rgb_to_hsv(rgb, editor.hsv.0);
        editor.last_hex_synced = hex.clone();
        editor
            .color
            .update(cx, |field, cx| field.set_value(hex, cx));
    }

    fn set_automatic_application_colors(&mut self, automatic: bool, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else {
            return;
        };
        let colors = application_colors(&editor.draft, cx);
        editor
            .draft
            .interface
            .get_or_insert_with(Interface::default)
            .colors = if automatic { None } else { Some(colors) };
        if matches!(editor.slot, ColorSlot::Application(_)) {
            Self::sync_application_picker(editor, cx);
        }
        self.error = None;
        cx.notify();
    }

    fn sync_hex_input(&mut self, field: &Entity<OptionField>, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else {
            return;
        };
        let raw = field.read(cx).value().trim().to_owned();
        if raw == editor.last_hex_synced {
            return;
        }
        if let Ok(rgb) = parse_hex(&raw) {
            editor.set_color(editor.slot, rgb, cx);
            editor.hsv = rgb_to_hsv(rgb, editor.hsv.0);
            editor.last_hex_synced = raw;
            editor.copied_hex = None;
        }
        cx.notify();
    }

    fn sync_index_input(&mut self, field: &Entity<OptionField>, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else {
            return;
        };
        let raw = field.read(cx).value().trim().to_owned();
        if raw == editor.last_index_synced {
            return;
        }
        editor.last_index_synced = raw.clone();
        if let Ok(index) = raw.parse::<u8>()
            && index >= 16
        {
            self.select_theme_color_inner(ColorSlot::Indexed(index), false, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn commit_picker_rgb(
        &mut self,
        rgb: u32,
        recompute_hsv: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &mut self.theme_editor else {
            return;
        };
        if recompute_hsv {
            editor.hsv = rgb_to_hsv(rgb, editor.hsv.0);
        }
        editor.set_color(editor.slot, rgb, cx);
        let hex = format!("#{rgb:06x}");
        editor.last_hex_synced = hex.clone();
        editor.copied_hex = None;
        editor
            .color
            .update(cx, |field, cx| field.set_value(hex, cx));
        self.error = None;
        cx.notify();
    }

    fn select_theme_color(&mut self, slot: ColorSlot, cx: &mut Context<Self>) {
        self.select_theme_color_inner(slot, true, cx);
    }

    fn select_theme_color_inner(
        &mut self,
        slot: ColorSlot,
        sync_index_field: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &mut self.theme_editor else {
            return;
        };
        if editor.slot == slot {
            return;
        }
        if let Ok(current) = parse_hex(editor.color.read(cx).value()) {
            editor.set_color(editor.slot, current, cx);
        }
        editor.slot = slot;
        editor.drag = None;
        editor.copied_hex = None;
        let next_rgb = theme_color(&editor.draft, slot, cx);
        editor.hsv = rgb_to_hsv(next_rgb, editor.hsv.0);
        let hex = format!("#{next_rgb:06x}");
        editor.last_hex_synced = hex.clone();
        editor
            .color
            .update(cx, |field, cx| field.set_value(hex, cx));
        if sync_index_field
            && let ColorSlot::Indexed(i) = slot
            && i >= 16
        {
            let text = i.to_string();
            editor.last_index_synced = text.clone();
            editor
                .index
                .update(cx, |field, cx| field.set_value(text, cx));
        }
        self.error = None;
        cx.notify();
    }

    fn copy_current_hex(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else {
            return;
        };
        let hex = format!("#{:06x}", editor.active_rgb(cx));
        cx.write_to_clipboard(ClipboardItem::new_string(hex.clone()));
        editor.copied_hex = Some(hex);
        cx.notify();
    }

    fn revert_current_slot(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.theme_editor else {
            return;
        };
        let original_rgb = theme_color(&editor.original, editor.slot, cx);
        self.commit_picker_rgb(original_rgb, true, cx);
    }

    fn reset_all_theme_colors(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else {
            return;
        };
        editor.draft = editor.original.clone();
        editor.copied_hex = None;
        let next_rgb = theme_color(&editor.draft, editor.slot, cx);
        editor.hsv = rgb_to_hsv(next_rgb, editor.hsv.0);
        let hex = format!("#{next_rgb:06x}");
        editor.last_hex_synced = hex.clone();
        editor
            .color
            .update(cx, |field, cx| field.set_value(hex, cx));
        self.error = None;
        cx.notify();
    }

    fn set_theme_dark(&mut self, dark: bool, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.theme_editor {
            editor.draft.dark = dark;
            if matches!(editor.slot, ColorSlot::Application(_))
                && editor
                    .draft
                    .interface
                    .as_ref()
                    .is_none_or(|ui| ui.colors.is_none())
            {
                Self::sync_application_picker(editor, cx);
            }
            cx.notify();
        }
    }

    fn toggle_extended_grid(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.theme_editor {
            editor.show_extended_grid = !editor.show_extended_grid;
            cx.notify();
        }
    }

    fn save_theme(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.theme_editor.as_mut().filter(|editor| !editor.saving) else {
            return;
        };
        let name = editor.name.read(cx).value().trim().to_owned();
        let result = (|| {
            ensure!(!name.is_empty(), "Enter a name for the theme.");
            ensure!(
                name.chars().count() <= 80,
                "Use up to 80 characters in the theme name."
            );
            editor.set_color(editor.slot, parse_hex(editor.color.read(cx).value())?, cx);
            let mut theme = editor.draft.clone();
            theme.name = name.clone();
            if let Some(interface) = &theme.interface {
                interface.validate()?;
            }
            Ok::<_, anyhow::Error>(theme)
        })();
        let theme = match result {
            Ok(theme) => theme,
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let switched = theme.dark != editor.original.dark;
        let editing = editor.name.entity_id();
        editor.saving = true;
        self.error = None;
        let save = cx.background_spawn(async move { theme::import::save_edited(theme) });
        cx.spawn(async move |view, cx| {
            let result = save.await;
            let _ = view.update(cx, |settings, cx| {
                let Some(editor) = settings
                    .theme_editor
                    .as_mut()
                    .filter(|editor| editor.name.entity_id() == editing)
                else {
                    return;
                };
                editor.saving = false;
                match result {
                    Ok(theme) => {
                        let dark = theme.dark;
                        let name = theme.id.clone();
                        settings.change(
                            if switched {
                                Change::ImportedTheme { dark, name }
                            } else {
                                Change::Theme { dark, name }
                            },
                            cx,
                        );
                    }
                    Err(error) => settings.error = Some(error.to_string()),
                }
                if settings.error.is_none() && settings.page == Page::ThemeEditor {
                    settings.scroll = settings
                        .history
                        .pop_if(|(page, _)| *page == Page::Appearance)
                        .map(|(_, scroll)| scroll)
                        .unwrap_or_default();
                    settings.display(Page::Appearance, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn terminal_preview(&self, editor: &ThemeEditor, c: Colors, cx: &mut Context<Self>) -> Div {
        let active = editor.slot;
        let active_rgb = editor.active_rgb(cx);
        let col = |slot| {
            if slot == active {
                active_rgb
            } else {
                editor.draft.color_at(slot)
            }
        };
        let bg = col(ColorSlot::Background);
        let fg = col(ColorSlot::Foreground);
        let light_bg = is_light_color(bg);
        let token = |id: &'static str,
                     text: &'static str,
                     slot: ColorSlot,
                     bold: bool,
                     cx: &mut Context<Self>| {
            let selected = slot == active;
            let color = col(slot);
            let info = slot_info(slot);
            let tip = format!("{} (#{color:06x}) — {}", info.title, info.description);
            div()
                .id(id)
                .cursor_pointer()
                .rounded(px(3.))
                .px(px(2.))
                .text_color(rgb(color))
                .when(bold, |d| d.font_weight(FontWeight::SEMIBOLD))
                .when(selected, |d| {
                    d.bg(gpui::rgba(if light_bg { 0x00000018 } else { 0xffffff1c }))
                        .border_b_1()
                        .border_color(rgb(c.accent))
                })
                .tooltip(move |_, cx| color_tip(color, tip.clone(), cx))
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.select_theme_color(slot, cx);
                }))
                .child(text)
        };

        let header_bg = if light_bg { 0x0000000d } else { 0xffffff0c };
        let active_info = slot_info(active);
        let bg_tip = format!("Background (#{bg:06x}) — Click to edit main terminal surface");

        let ansi0 = col(ColorSlot::Indexed(0));
        let ansi0_selected = active == ColorSlot::Indexed(0);
        let ansi0_info = slot_info(ColorSlot::Indexed(0));
        let ansi0_tip = format!(
            "{} (#{ansi0:06x}) — {}",
            ansi0_info.title, ansi0_info.description
        );
        let ansi0_chip = div()
            .id("pv-ansi0")
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(3.))
            .px(px(5.))
            .py(px(1.))
            .bg(rgb(ansi0))
            .text_color(rgb(if is_light_color(ansi0) {
                0x111114
            } else {
                0xffffff
            }))
            .border_1()
            .border_color(if ansi0_selected {
                rgb(c.accent)
            } else {
                gpui::rgba(if light_bg { 0x00000024 } else { 0xffffff24 })
            })
            .tooltip(move |_, cx| color_tip(ansi0, ansi0_tip.clone(), cx))
            .on_click(cx.listener(|view, _, _, cx| {
                cx.stop_propagation();
                view.select_theme_color(ColorSlot::Indexed(0), cx);
            }))
            .child("ansi0");

        let sel_bg = col(ColorSlot::SelectionBackground);
        let sel_fg = col(ColorSlot::SelectionForeground);
        let sel_tip = format!(
            "Selection (#{sel_fg:06x} on #{sel_bg:06x}) — Click to toggle Background / Text"
        );

        let cur_bg = col(ColorSlot::Cursor);
        let cur_fg = col(ColorSlot::CursorText);
        let cur_tip = format!(
            "Cursor (#{cur_fg:06x} on #{cur_bg:06x}) — Click to toggle Cursor / Cursor Text"
        );

        let mut body = div()
            .id("preview-background")
            .cursor_pointer()
            .flex()
            .flex_col()
            .gap(px(5.))
            .px(px(16.))
            .py(px(13.))
            .font_family("monospace")
            .text_size(px(12.5))
            .bg(rgb(bg))
            .text_color(rgb(fg))
            .tooltip(move |_, cx| color_tip(bg, bg_tip.clone(), cx))
            .on_click(cx.listener(|view, _, _, cx| {
                view.select_theme_color(ColorSlot::Background, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(token(
                        "pv-ansi2",
                        "dev@rex",
                        ColorSlot::Indexed(2),
                        true,
                        cx,
                    ))
                    .child(token(
                        "pv-ansi4",
                        "~/rexorz",
                        ColorSlot::Indexed(4),
                        true,
                        cx,
                    ))
                    .child(token("pv-ansi5", "main", ColorSlot::Indexed(5), false, cx))
                    .child(token("pv-ansi3", "*3", ColorSlot::Indexed(3), false, cx))
                    .child(token(
                        "pv-fg",
                        "$ cargo test --locked",
                        ColorSlot::Foreground,
                        false,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(token("pv-ansi6", "INFO", ColorSlot::Indexed(6), true, cx))
                    .child(token(
                        "pv-ansi7",
                        "compiling 42 crates",
                        ColorSlot::Indexed(7),
                        false,
                        cx,
                    ))
                    .child(token(
                        "pv-ansi8",
                        "// bright black comment",
                        ColorSlot::Indexed(8),
                        false,
                        cx,
                    ))
                    .child(ansi0_chip),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(token("pv-ansi10", "PASS", ColorSlot::Indexed(10), true, cx))
                    .child(token("pv-ansi11", "WARN", ColorSlot::Indexed(11), true, cx))
                    .child(token("pv-ansi1", "FAIL", ColorSlot::Indexed(1), true, cx))
                    .child(token("pv-ansi9", "ERR!", ColorSlot::Indexed(9), true, cx))
                    .child(token(
                        "pv-ansi12",
                        "docs/",
                        ColorSlot::Indexed(12),
                        false,
                        cx,
                    ))
                    .child(token(
                        "pv-ansi13",
                        "async",
                        ColorSlot::Indexed(13),
                        false,
                        cx,
                    ))
                    .child(token(
                        "pv-ansi14",
                        "Result<T>",
                        ColorSlot::Indexed(14),
                        false,
                        cx,
                    ))
                    .child(token("pv-ansi15", "OK", ColorSlot::Indexed(15), true, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .pt(px(2.))
                    .child(
                        div()
                            .id("pv-selection")
                            .cursor_pointer()
                            .rounded(px(3.))
                            .px(px(6.))
                            .py(px(1.))
                            .bg(rgb(sel_bg))
                            .text_color(rgb(sel_fg))
                            .when(
                                matches!(
                                    active,
                                    ColorSlot::SelectionBackground | ColorSlot::SelectionForeground
                                ),
                                |d| d.border_1().border_color(rgb(c.accent)),
                            )
                            .tooltip(move |_, cx| color_tip(sel_bg, sel_tip.clone(), cx))
                            .on_click(cx.listener(|view, _, _, cx| {
                                cx.stop_propagation();
                                let next = if view
                                    .theme_editor
                                    .as_ref()
                                    .is_some_and(|e| e.slot == ColorSlot::SelectionBackground)
                                {
                                    ColorSlot::SelectionForeground
                                } else {
                                    ColorSlot::SelectionBackground
                                };
                                view.select_theme_color(next, cx);
                            }))
                            .child("selected text"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(div().text_color(rgb(fg)).child("cursor:"))
                            .child(
                                div()
                                    .id("pv-cursor")
                                    .cursor_pointer()
                                    .px(px(4.))
                                    .py(px(1.))
                                    .rounded(px(2.))
                                    .bg(rgb(cur_bg))
                                    .text_color(rgb(cur_fg))
                                    .when(
                                        matches!(active, ColorSlot::Cursor | ColorSlot::CursorText),
                                        |d| d.border_1().border_color(rgb(c.accent)),
                                    )
                                    .tooltip(move |_, cx| color_tip(cur_bg, cur_tip.clone(), cx))
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        cx.stop_propagation();
                                        let next = if view
                                            .theme_editor
                                            .as_ref()
                                            .is_some_and(|e| e.slot == ColorSlot::Cursor)
                                        {
                                            ColorSlot::CursorText
                                        } else {
                                            ColorSlot::Cursor
                                        };
                                        view.select_theme_color(next, cx);
                                    }))
                                    .child("A"),
                            ),
                    ),
            );

        if let ColorSlot::Indexed(i) = active
            && i >= 16
        {
            let ext_rgb = col(active);
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .pt(px(2.))
                    .child(
                        div()
                            .text_color(rgb(ext_rgb))
                            .child(format!("256-color #{i} foreground sample")),
                    )
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .bg(rgb(ext_rgb))
                            .text_color(rgb(if is_light_color(ext_rgb) {
                                0x111114
                            } else {
                                0xffffff
                            }))
                            .child(format!("#{ext_rgb:06x}")),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .overflow_hidden()
            .border_1()
            .border_color(if active == ColorSlot::Background {
                rgb(c.accent)
            } else {
                rgb(c.line)
            })
            .bg(rgb(bg))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .py(px(7.))
                    .bg(gpui::rgba(header_bg))
                    .border_b_1()
                    .border_color(gpui::rgba(if light_bg { 0x00000018 } else { 0xffffff14 }))
                    .child(
                        div().flex().items_center().gap(px(6.)).child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(fg))
                                .opacity(0.75)
                                .child("Live preview — click any sample or background to edit"),
                        ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(fg))
                            .opacity(0.75)
                            .child(active_info.title),
                    ),
            )
            .child(body)
    }

    fn slot_inspector(
        &self,
        editor: &ThemeEditor,
        dark_ui: bool,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let info = slot_info(editor.slot);
        let current_rgb = editor.active_rgb(cx);
        let current_hex = format!("#{current_rgb:06x}");
        let copied = editor.copied_hex.as_deref() == Some(current_hex.as_str());
        let original_rgb = theme_color(&editor.original, editor.slot, cx);
        let modified = current_rgb != original_rgb;
        let (r, g, b) = rgb_channels(current_rgb);
        let (h, s, l) = rgb_to_hsl(current_rgb);
        let hex_error = parse_hex(editor.color.read(cx).value()).err();

        let (partner_slot, partner_name) = info.contrast_against;
        let partner_rgb = editor.preview_color(partner_slot, cx);
        let ratio = contrast_ratio(current_rgb, partner_rgb);
        let (grade, grade_color) = contrast_badge(ratio, dark_ui);
        let contrast_tip = format!(
            "WCAG 2.1 contrast vs {partner_name} (AAA ≥ 7:1, AA ≥ 4.5:1). Click to edit {partner_name}."
        );

        let compare_swatch = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .h(px(40.))
                    .w(px(96.))
                    .flex_shrink_0()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(c.line))
                    .child(
                        div()
                            .id("revert-swatch")
                            .flex_1()
                            .h_full()
                            .bg(rgb(original_rgb))
                            .when(modified, |d| {
                                d.cursor_pointer()
                                    .tooltip(|window, cx| {
                                        hint("Original color — click to revert", window, cx)
                                    })
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.revert_current_slot(cx);
                                    }))
                            }),
                    )
                    .child(div().flex_1().h_full().bg(rgb(current_rgb))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .text_size(px(11.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().text_color(rgb(c.muted)).child("Original → Current"))
                            .when(modified, |row| {
                                row.child(
                                    div()
                                        .id("revert-slot-link")
                                        .cursor_pointer()
                                        .text_color(rgb(c.accent))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.revert_current_slot(cx);
                                        }))
                                        .child("Revert"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .font_family("monospace")
                            .text_color(rgb(c.muted))
                            .child(format!("#{original_rgb:06x} → {current_hex}")),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(info.title),
                            )
                            .child(
                                div()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(rgb(c.hover))
                                    .text_size(px(11.))
                                    .text_color(rgb(c.muted))
                                    .child(info.category),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(rgb(c.muted))
                            .child(info.description),
                    ),
            )
            .child(compare_swatch)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(c.muted))
                                    .child("Hex"),
                            )
                            .child(div().w(px(116.)).child(editor.color.clone()))
                            .child(
                                Self::button(
                                    "copy-theme-hex",
                                    if copied { "Copied" } else { "Copy" },
                                    copied,
                                    c,
                                    cx,
                                    Self::copy_current_hex,
                                )
                                .min_h(px(30.))
                                .px(px(9.))
                                .text_size(px(12.)),
                            ),
                    )
                    .when_some(hex_error, |col, err| {
                        col.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(if dark_ui { 0xffafa5 } else { 0x9e2b20 }))
                                .child(err.to_string()),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(14.))
                    .gap_y(px(4.))
                    .font_family("monospace")
                    .text_size(px(11.5))
                    .text_color(rgb(c.muted))
                    .child(format!("RGB({r}, {g}, {b})"))
                    .child(format!("HSL({h}°, {s}%, {l}%)")),
            )
            .child(
                div()
                    .id("contrast-partner-card")
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(rgb(c.background))
                    .border_1()
                    .border_color(rgb(c.line))
                    .hover(move |s| s.border_color(rgb(c.accent)))
                    .tooltip(move |_, cx| color_tip(partner_rgb, contrast_tip.clone(), cx))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.select_theme_color(partner_slot, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(rgb(c.muted))
                            .child(
                                div()
                                    .size(px(12.))
                                    .rounded(px(3.))
                                    .border_1()
                                    .border_color(rgb(c.line))
                                    .bg(rgb(partner_rgb)),
                            )
                            .child(format!("Contrast vs {partner_name}")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_family("monospace")
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("{ratio:.1}:1")),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .bg(rgb(c.hover))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(grade_color))
                                    .child(grade),
                            ),
                    ),
            )
    }

    fn extended_palette_grid(
        &self,
        editor: &ThemeEditor,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let swatch = |id: &'static str,
                      index: u8,
                      description: std::fmt::Arguments<'_>,
                      cx: &mut Context<Self>| {
            let slot = ColorSlot::Indexed(index);
            let color = editor.preview_color(slot, cx);
            let selected = editor.slot == slot;
            let changed = editor.is_modified(slot, cx);
            let tip = format!("{description} · #{color:06x}");
            div()
                .id((id, usize::from(index)))
                .flex_1()
                .rounded(px(3.))
                .bg(rgb(color))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_color(if selected {
                    rgb(c.accent)
                } else {
                    gpui::rgba(0x00000028)
                })
                .when(selected, |d| d.border_2())
                .when(changed && !selected, |d| {
                    let dot = if is_light_color(color) {
                        0x111114
                    } else {
                        0xffffff
                    };
                    d.child(div().size(px(4.)).rounded_full().bg(rgb(dot)))
                })
                .tooltip(move |_, cx| color_tip(color, tip.clone(), cx))
                .on_click(cx.listener(move |view, _, _, cx| view.select_theme_color(slot, cx)))
        };
        // 6×6×6 RGB color cube (indices 16..=231) arranged as 2 rows × 3 columns of
        // 6×6 green×blue slices (R=0..5), with visual gaps separating the six slices.
        let mut cube = div().flex().flex_col().gap(px(2.));
        for row in 0..12u8 {
            let mut line = div().flex().gap(px(2.)).when(row == 6, |d| d.mt(px(6.)));
            for col in 0..18u8 {
                let r = (row / 6) * 3 + (col / 6);
                let g = row % 6;
                let b = col % 6;
                let index = 16 + r * 36 + g * 6 + b;
                line = line.child(
                    swatch(
                        "ext-color",
                        index,
                        format_args!("Color {index} · Cube ({r},{g},{b})"),
                        cx,
                    )
                    .h(px(18.))
                    .when(col == 6 || col == 12, |d| d.ml(px(6.))),
                );
            }
            cube = cube.child(line);
        }

        let mut gray = div().flex().gap(px(2.));
        for index in 232..=255u8 {
            let step = usize::from(index - 232) + 1;
            gray = gray.child(
                swatch(
                    "ext-gray",
                    index,
                    format_args!("Gray {index} ({step}/24)"),
                    cx,
                )
                .h(px(20.)),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(c.muted))
                    .child("6×6×6 Color Cube (16–231)"),
            )
            .child(cube)
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(c.muted))
                    .child("Grayscale Ramp (232–255)"),
            )
            .child(gray)
    }

    fn application_color_controls(
        &self,
        editor: &ThemeEditor,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let automatic = editor
            .draft
            .interface
            .as_ref()
            .is_none_or(|ui| ui.colors.is_none());
        let mode = Self::list_button(
            "theme-automatic-application-colors",
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child("Automatic Application Colors"),
                )
                .child(Self::switch(automatic, c)),
            c,
            cx,
            move |view, cx| view.set_automatic_application_colors(!automatic, cx),
        );
        let mut grid = div().flex().flex_col().gap(px(8.));
        for colors in AppColor::ALL.chunks(3) {
            let mut row = div().flex().gap(px(8.));
            for color in colors {
                let slot = ColorSlot::Application(*color);
                let color_value = editor.preview_color(slot, cx);
                let info = slot_info(slot);
                row = row.child(
                    Self::button(
                        format!("application-color-{color:?}"),
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .size(px(22.))
                                    .rounded(px(5.))
                                    .border_1()
                                    .border_color(rgb(c.line))
                                    .bg(rgb(color_value)),
                            )
                            .child(
                                div().flex().flex_col().min_w_0().child(info.title).child(
                                    div()
                                        .font_family("monospace")
                                        .text_size(px(10.5))
                                        .text_color(rgb(c.muted))
                                        .child(format!("#{color_value:06x}")),
                                ),
                            ),
                        slot == editor.slot,
                        c,
                        cx,
                        move |view, cx| view.select_theme_color(slot, cx),
                    )
                    .flex_1()
                    .min_w(px(150.))
                    .justify_start()
                    .tooltip(move |_, cx| color_tip(color_value, info.description.clone(), cx)),
                );
            }
            grid = grid.child(row);
        }
        Self::section("Application Colors").child(
            Self::group(c)
                .child(mode)
                .child(
                    div().text_size(px(12.)).text_color(rgb(c.muted))
                        .child(if automatic {
                            "Colors follow the terminal palette. Editing a swatch creates custom interface colors."
                        } else {
                            "Custom colors apply to the workspace, Settings, and dialogs."
                        }),
                )
                .child(grid),
        )
    }

    pub(super) fn theme_editor_panel(
        &self,
        prefs: &Preferences,
        dark_ui: bool,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(editor) = &self.theme_editor else {
            return div();
        };

        let modified_count = editor.modified_count(cx);
        let current_rgb = editor.active_rgb(cx);
        let (hue, sat, val) = editor.hsv;

        let bg_lum = relative_luminance(editor.preview_color(ColorSlot::Background, cx));
        let fg_lum = relative_luminance(editor.preview_color(ColorSlot::Foreground, cx));
        let looks_dark = bg_lum <= fg_lum;
        let mode_mismatch = looks_dark != editor.draft.dark;

        let mode_toggle = div()
            .flex()
            .gap(px(4.))
            .child(Self::button(
                "theme-mode-dark",
                "Dark",
                editor.draft.dark,
                c,
                cx,
                |view, cx| view.set_theme_dark(true, cx),
            ))
            .child(Self::button(
                "theme-mode-light",
                "Light",
                !editor.draft.dark,
                c,
                cx,
                |view, cx| view.set_theme_dark(false, cx),
            ));

        let save_hover = if dark_ui { 0x4c98f5 } else { 0x1d5ca6 };
        let save_button = div()
            .id("save-terminal-theme")
            .flex()
            .items_center()
            .justify_center()
            .px(px(14.))
            .min_h(px(32.))
            .rounded(px(7.))
            .bg(rgb(c.accent))
            .border_2()
            .border_color(rgb(c.accent))
            .text_color(rgb(0xffffff))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .tab_index(0)
            .focus(move |s| s.border_color(rgb(0xffffff)))
            .hover(move |s| s.bg(rgb(save_hover)).border_color(rgb(save_hover)))
            .on_click(cx.listener(|view, _, _, cx| view.save_theme(cx)))
            .child(if editor.saving {
                "Saving…"
            } else {
                "Save Theme"
            });

        let mut header_actions = div().flex().items_center().gap(px(6.));
        if modified_count > 0 {
            header_actions = header_actions.child(Self::button(
                "reset-theme-draft",
                format!("Reset ({modified_count})"),
                false,
                c,
                cx,
                Self::reset_all_theme_colors,
            ));
        }
        header_actions = header_actions.child(save_button);

        let top_card = Self::group(c)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(180.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(c.muted))
                                    .child("Theme name"),
                            )
                            .child(editor.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(c.muted))
                                    .child("Catalog"),
                            )
                            .child(mode_toggle),
                    )
                    .child(header_actions),
            )
            .when(mode_mismatch, |card| {
                let suggested = if looks_dark { "Dark" } else { "Light" };
                card.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .text_color(rgb(c.muted))
                        .child(format!(
                            "Background/foreground luminance looks like a {suggested} theme."
                        ))
                        .child(
                            div()
                                .id("apply-suggested-mode")
                                .cursor_pointer()
                                .text_color(rgb(c.accent))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.set_theme_dark(looks_dark, cx);
                                }))
                                .child(format!("Switch to {suggested}")),
                        ),
                )
            });

        let picker_card = Self::group(c).child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(18.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(230.))
                        .child(self.color_picker_widget(hue, sat, val, current_rgb, c, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(230.))
                        .child(self.slot_inspector(editor, dark_ui, c, cx)),
                ),
        );

        let mut core_grid = div().flex().flex_col().gap(px(8.));
        for row_items in TERMINAL_COLORS.chunks(3) {
            let mut row = div().flex().flex_wrap().gap(px(8.));
            for &(slot, title) in row_items {
                let color = editor.preview_color(slot, cx);
                let selected = slot == editor.slot;
                let changed = editor.is_modified(slot, cx);
                row = row.child(
                    Self::button(
                        title,
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .child(
                                div()
                                    .size(px(24.))
                                    .flex_shrink_0()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(rgb(c.line))
                                    .bg(rgb(color)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(title),
                                            )
                                            .when(changed, |line| {
                                                line.child(
                                                    div()
                                                        .size(px(6.))
                                                        .flex_shrink_0()
                                                        .rounded_full()
                                                        .bg(rgb(c.accent)),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .font_family("monospace")
                                            .text_size(px(11.))
                                            .text_color(rgb(c.muted))
                                            .child(format!("#{color:06x}")),
                                    ),
                            ),
                        selected,
                        c,
                        cx,
                        move |view, cx| view.select_theme_color(slot, cx),
                    )
                    .flex_1()
                    .min_w(px(160.))
                    .px(px(9.))
                    .py(px(7.))
                    .justify_start(),
                );
            }
            core_grid = core_grid.child(row);
        }

        let mut ansi_card = Self::group(c);
        for (row_label, start) in [("Normal (0–7)", 0u8), ("Bright (8–15)", 8u8)] {
            let mut tiles = div().flex().gap(px(6.));
            for offset in 0..8u8 {
                let i = start + offset;
                let slot = ColorSlot::Indexed(i);
                let color = editor.preview_color(slot, cx);
                let selected = slot == editor.slot;
                let changed = editor.is_modified(slot, cx);
                let full_name = ANSI_NAMES[usize::from(i)];
                let tip = format!("ANSI {i} · {full_name} · #{color:06x}");
                tiles = tiles.child(
                    Self::button(
                        format!("ansi-color-{i}"),
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .w_full()
                                    .h(px(22.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(gpui::rgba(0x00000033))
                                    .bg(rgb(color)),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .truncate()
                                    .child(ANSI_SHORT[usize::from(offset)]),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(3.))
                                    .font_family("monospace")
                                    .text_size(px(10.))
                                    .text_color(rgb(c.muted))
                                    .child(i.to_string())
                                    .when(changed, |d| {
                                        d.child(div().size(px(5.)).rounded_full().bg(rgb(c.accent)))
                                    }),
                            ),
                        selected,
                        c,
                        cx,
                        move |view, cx| view.select_theme_color(slot, cx),
                    )
                    .flex_1()
                    .min_w_0()
                    .px(px(4.))
                    .py(px(5.))
                    .tooltip(move |_, cx| color_tip(color, tip.clone(), cx)),
                );
            }
            ansi_card = ansi_card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(c.muted))
                            .child(row_label),
                    )
                    .child(tiles),
            );
        }

        let index_raw = editor.index.read(cx).value().trim();
        let index_valid = index_raw.parse::<u8>().is_ok_and(|n| n >= 16);
        let active_extended = match editor.slot {
            ColorSlot::Indexed(i) if i >= 16 => Some((i, current_rgb)),
            _ => None,
        };
        let mut extended_card = Self::group(c).child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(rgb(c.muted))
                                .child("Jump to index (16–255)"),
                        )
                        .child(div().w(px(74.)).child(editor.index.clone()))
                        .when(!index_valid, |row| {
                            row.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(if dark_ui { 0xffafa5 } else { 0x9e2b20 }))
                                    .child("Enter 16–255"),
                            )
                        })
                        .when_some(active_extended, |row, (i, ext_rgb)| {
                            row.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .px(px(7.))
                                    .py(px(3.))
                                    .rounded(px(5.))
                                    .bg(rgb(c.background))
                                    .border_1()
                                    .border_color(rgb(c.line))
                                    .font_family("monospace")
                                    .text_size(px(11.))
                                    .text_color(rgb(c.muted))
                                    .child(div().size(px(10.)).rounded(px(2.)).bg(rgb(ext_rgb)))
                                    .child(format!("#{i} · #{ext_rgb:06x}")),
                            )
                        }),
                )
                .child(Self::button(
                    "toggle-extended-palette-grid",
                    if editor.show_extended_grid {
                        "Hide 256-Color Grid"
                    } else {
                        "Browse 256-Color Grid"
                    },
                    editor.show_extended_grid,
                    c,
                    cx,
                    Self::toggle_extended_grid,
                )),
        );
        if !prefs.themes.extended_palette(editor.draft.dark) {
            extended_card = extended_card.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(c.muted))
                    .child("Extended palette is currently off for this appearance — enable “Use extended theme palette” in Appearance to apply colors 16–255."),
            );
        }
        if editor.show_extended_grid {
            extended_card = extended_card.child(self.extended_palette_grid(editor, c, cx));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(top_card)
            .child(self.terminal_preview(editor, c, cx))
            .child(picker_card)
            .child(Self::section("Core Terminal Colors").child(Self::group(c).child(core_grid)))
            .child(Self::section("ANSI 16-Color Palette").child(ansi_card))
            .child(Self::section("Extended Palette (16–255)").child(extended_card))
            .child(self.application_color_controls(editor, c, cx))
    }
}
