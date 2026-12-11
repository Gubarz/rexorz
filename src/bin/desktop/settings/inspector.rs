use super::*;
use crate::{
    plugins::{
        Plugins,
        config::InvalidPlugin,
        supervisor::{PluginRuntimeState, PluginSnapshot, PluginStatus},
    },
    workspace::workspace_ui::line_icon,
};
use gpui::ClipboardItem;
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Selection {
    Plugin(String),
    Invalid(PathBuf),
}

#[derive(Clone, Copy)]
pub(super) enum Entry<'a> {
    Plugin(&'a PluginRuntimeState),
    Invalid(&'a InvalidPlugin),
}

impl<'a> Entry<'a> {
    fn matches(self, selection: &Selection) -> bool {
        match (self, selection) {
            (Self::Plugin(plugin), Selection::Plugin(id)) => *id == plugin.manifest.id,
            (Self::Invalid(plugin), Selection::Invalid(path)) => *path == plugin.path,
            _ => false,
        }
    }

    pub(super) fn selection(self) -> Selection {
        match self {
            Self::Plugin(plugin) => Selection::Plugin(plugin.manifest.id.clone()),
            Self::Invalid(plugin) => Selection::Invalid(plugin.path.clone()),
        }
    }

    pub(super) fn key(self) -> String {
        match self {
            Self::Plugin(plugin) => format!("plugin-{}", plugin.manifest.id),
            Self::Invalid(plugin) => format!("invalid-{}", plugin.path.display()),
        }
    }

    pub(super) fn name(self) -> String {
        match self {
            Self::Plugin(plugin) => plugin.manifest.name.clone(),
            Self::Invalid(plugin) => plugin
                .path
                .parent()
                .and_then(|folder| folder.file_name())
                .map_or_else(
                    || "Invalid plugin".to_owned(),
                    |name| name.to_string_lossy().into_owned(),
                ),
        }
    }

    pub(super) fn status(self) -> (&'static str, PluginStatus) {
        match self {
            Self::Plugin(plugin) => (status_text(plugin.status), plugin.status),
            Self::Invalid(_) => ("Invalid manifest", PluginStatus::Failed),
        }
    }

    fn has_problem(self) -> bool {
        match self {
            Self::Plugin(plugin) => {
                matches!(
                    plugin.status,
                    PluginStatus::Failed | PluginStatus::BackingOff
                ) || plugin.config_error.is_some()
            }
            Self::Invalid(_) => true,
        }
    }

    pub(super) fn diagnostics(self) -> impl Iterator<Item = (&'static str, &'a str)> {
        match self {
            Self::Plugin(plugin) => [
                ("Runtime error", plugin.last_error.as_deref()),
                ("Configuration error", plugin.config_error.as_deref()),
                (
                    "Standard error",
                    (!plugin.stderr_tail.is_empty()).then_some(plugin.stderr_tail.as_str()),
                ),
            ],
            Self::Invalid(plugin) => [
                ("Manifest error", Some(plugin.error.as_str())),
                ("", None),
                ("", None),
            ],
        }
        .into_iter()
        .filter_map(|(label, message)| message.map(|message| (label, message)))
    }
}

pub(super) fn inspector_entries(snapshot: &PluginSnapshot) -> Vec<Entry<'_>> {
    let mut entries: Vec<_> = snapshot
        .plugins
        .iter()
        .map(Entry::Plugin)
        .chain(snapshot.invalid_plugins.iter().map(Entry::Invalid))
        .collect();
    entries.sort_by_key(|entry| !entry.has_problem());
    entries
}

pub(super) fn status_text(status: PluginStatus) -> &'static str {
    match status {
        PluginStatus::Disabled => "Disabled",
        PluginStatus::Starting => "Starting",
        PluginStatus::Running => "Running",
        PluginStatus::BackingOff => "Restarting",
        PluginStatus::Failed => "Failed",
    }
}

pub(super) fn status_ink(status: PluginStatus, c: Colors) -> u32 {
    let dark = c.background < 0x808080;
    match status {
        PluginStatus::Running if dark => 0x8bceaa,
        PluginStatus::Running => 0x216342,
        PluginStatus::BackingOff if dark => 0xf2cb88,
        PluginStatus::BackingOff => 0x845114,
        PluginStatus::Failed if dark => 0xffb4aa,
        PluginStatus::Failed => 0xa43026,
        _ => c.muted,
    }
}

impl Settings {
    pub(super) fn inspect_plugin(&mut self, selection: Selection, cx: &mut Context<Self>) {
        let snapshot = cx.global::<Plugins>().snapshot();
        if let Some(index) = inspector_entries(&snapshot)
            .iter()
            .position(|entry| entry.matches(&selection))
        {
            self.inspector_scroll.scroll_to_item(index * 2);
        }
        self.plugin_inspector = Some(selection);
        self.scroll.set_offset(Default::default());
        cx.notify();
    }

    pub(super) fn selected_plugin<'a>(&self, entries: &[Entry<'a>]) -> Option<Entry<'a>> {
        entries
            .iter()
            .copied()
            .find(|entry| {
                self.plugin_inspector
                    .as_ref()
                    .is_some_and(|id| entry.matches(id))
            })
            .or_else(|| entries.first().copied())
    }

    pub(super) fn copy_plugin_log(&self, cx: &mut App) {
        let snapshot = cx.global::<Plugins>().snapshot();
        if let Some(Entry::Plugin(plugin)) = self.selected_plugin(&inspector_entries(&snapshot))
            && !plugin.stderr_tail.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(plugin.stderr_tail.clone()));
        }
    }

    pub(super) fn plugin_inspector_panel(
        &self,
        width: gpui::Pixels,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let snapshot = cx.global::<Plugins>().snapshot();
        let entries = inspector_entries(&snapshot);
        let selected = self.selected_plugin(&entries);
        let header =
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(div().text_size(px(13.)).text_color(rgb(c.muted)).child(
                    match entries.len() {
                        1 => "1 visual plugin".to_owned(),
                        count => format!("{count} visual plugins"),
                    },
                ))
                .child(Self::button(
                    "inspector-reload",
                    "Reload All",
                    false,
                    c,
                    cx,
                    |_, cx| {
                        cx.global::<Plugins>().reload();
                    },
                ));
        let mut page = div().flex().flex_col().gap(px(20.)).child(header);
        if let Some(error) = &snapshot.bars_error {
            page = page.child(Self::section("Bars configuration").child(diagnostic(error, c)));
        }
        if let Some(error) = &snapshot.watcher_error {
            page = page.child(Self::section("Automatic reload failed").child(diagnostic(error, c)));
        }
        let Some(selected) = selected else {
            return page.child(
                Self::group(c)
                    .items_start()
                    .child(Self::heading("No visual plugins installed"))
                    .child(
                        div()
                            .text_color(rgb(c.muted))
                            .child("Choose a plugin folder containing a plugin.json manifest."),
                    )
                    .child(Self::button(
                        "inspector-install",
                        "Install Plugin…",
                        false,
                        c,
                        cx,
                        |_, cx| {
                            Self::choose_plugin_folder(cx);
                        },
                    )),
            );
        };
        let selected_key = selected.key();
        let wide = width >= px(680.);
        let roster = entries
            .iter()
            .copied()
            .fold(Self::list_group(c), |rows, entry| {
                let (status, tone) = entry.status();
                let key = entry.key();
                let selection = entry.selection();
                let active = key == selected_key;
                let label = div()
                    .min_w_0()
                    .flex_1()
                    .py(px(3.))
                    .child(
                        div()
                            .truncate()
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .child(entry.name()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(status_ink(tone, c)))
                            .child(status),
                    );
                rows.child(
                    Self::list_button(
                        SharedString::from(format!("inspector-{key}")),
                        label,
                        c,
                        cx,
                        move |view, cx| view.inspect_plugin(selection.clone(), cx),
                    )
                    .when(active, |row| {
                        row.bg(rgb(c.selected)).border_color(rgb(c.accent))
                    }),
                )
            });
        let sidebar = Self::section("Plugins")
            .w_full()
            .when(wide, |list| list.w(px(226.)).flex_shrink_0())
            .child(
                roster
                    .into_element()
                    .id("inspector-plugin-list")
                    .max_h(px(if wide { 488. } else { 194. }))
                    .overflow_y_scroll()
                    .track_scroll(&self.inspector_scroll),
            );
        page.child(
            div()
                .flex()
                .items_start()
                .gap(px(20.))
                .when(!wide, |body| body.flex_col())
                .child(sidebar)
                .child(self.plugin_details(selected, c, cx)),
        )
    }

    fn plugin_details(&self, entry: Entry<'_>, c: Colors, cx: &mut Context<Self>) -> Div {
        let (status, tone) = entry.status();
        let detail = div()
            .w_full()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(entry.name()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(6.))
                            .bg(rgb(c.field))
                            .text_size(px(12.))
                            .text_color(rgb(status_ink(tone, c)))
                            .child(status),
                    ),
            );
        match entry {
            Entry::Invalid(plugin) => detail.child(
                Self::section("Manifest").child(
                    Self::group(c)
                        .child(
                            div()
                                .text_color(rgb(c.muted))
                                .child(plugin.path.display().to_string()),
                        )
                        .child(
                            div()
                                .text_color(rgb(status_ink(PluginStatus::Failed, c)))
                                .child(plugin.error.clone()),
                        ),
                ),
            ),
            Entry::Plugin(plugin) => self.plugin_runtime(detail, plugin, c, cx),
        }
    }

    fn plugin_runtime(
        &self,
        detail: Div,
        plugin: &PluginRuntimeState,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let runtime = Self::list_group(c)
            .child(detail_row("Plugin ID", plugin.manifest.id.clone(), c))
            .when(!plugin.manifest.version.is_empty(), |rows| {
                rows.child(detail_row("Version", plugin.manifest.version.clone(), c))
            })
            .child(detail_row("Restarts", plugin.restarts.to_string(), c));
        let surfaces = active_surfaces(plugin);
        let surfaces = if surfaces.is_empty() {
            Self::list_group(c).child(
                div()
                    .p(px(14.))
                    .text_color(rgb(c.muted))
                    .child("No active surfaces"),
            )
        } else {
            surfaces
                .into_iter()
                .fold(Self::list_group(c), |rows, (id, blocks)| {
                    rows.child(detail_row(
                        id.to_owned(),
                        match blocks {
                            0 => "Ready".into(),
                            1 => "1 pane".into(),
                            count => format!("{count} panes"),
                        },
                        c,
                    ))
                })
        };
        detail
            .children(
                plugin
                    .last_error
                    .as_ref()
                    .map(|error| Self::section("Runtime error").child(diagnostic(error, c))),
            )
            .children(
                plugin
                    .config_error
                    .as_ref()
                    .map(|error| Self::section("Configuration error").child(diagnostic(error, c))),
            )
            .child(Self::section("Runtime").child(runtime))
            .child(Self::section("Active surfaces").child(surfaces))
            .when(!plugin.stderr_tail.is_empty(), |detail| {
                detail.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .items_center()
                                .child(Self::heading("Standard error"))
                                .child(Self::button(
                                    "inspector-copy-log",
                                    "Copy Log",
                                    false,
                                    c,
                                    cx,
                                    |view, cx| view.copy_plugin_log(cx),
                                )),
                        )
                        .child(
                            div()
                                .id("inspector-stderr")
                                .max_h(px(184.))
                                .min_w_0()
                                .overflow_scroll()
                                .rounded(px(10.))
                                .bg(rgb(c.field))
                                .p(px(12.))
                                .font_family("monospace")
                                .text_size(px(12.))
                                .whitespace_nowrap()
                                .children(
                                    plugin
                                        .stderr_tail
                                        .lines()
                                        .map(|line| div().child(line.to_owned())),
                                ),
                        ),
                )
            })
    }
}

pub(super) fn active_surfaces(plugin: &PluginRuntimeState) -> BTreeMap<&str, usize> {
    let mut surfaces: BTreeMap<_, _> = plugin.surfaces.keys().map(|id| (id.as_str(), 0)).collect();
    for block in plugin.block_surfaces.values() {
        *surfaces.entry(&block.surface).or_default() += 1;
    }
    surfaces
}

fn detail_row(label: impl Into<SharedString>, value: String, c: Colors) -> Div {
    Settings::value_row(
        label,
        div()
            .min_w_0()
            .w(gpui::relative(0.58))
            .text_right()
            .text_color(rgb(c.muted))
            .child(value),
    )
    .min_h(px(41.))
}

fn diagnostic(error: &str, c: Colors) -> Div {
    Settings::group(c)
        .text_color(rgb(status_ink(PluginStatus::Failed, c)))
        .child(error.to_owned())
}

pub(super) fn details_chevron(c: Colors) -> Div {
    div()
        .text_color(rgb(c.muted))
        .child(line_icon(&[&[(6, 4), (10, 8), (6, 12)]]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{
        protocol::{BlockTarget, UiNode},
        supervisor::RenderedBlock,
    };
    use std::{collections::HashMap, sync::Arc};

    #[test]
    fn inspector_prioritizes_manifest_errors_and_counts_rendered_panes() {
        let manifest = serde_json::from_str(
            r#"{"id":"fixture","name":"Fixture","enabled":false,"command":["true"]}"#,
        )
        .unwrap();
        let mut plugin = PluginRuntimeState {
            manifest,
            config: serde_json::json!({}),
            config_error: None,
            status: PluginStatus::Disabled,
            restarts: 0,
            last_error: None,
            stderr_tail: String::new(),
            surfaces: HashMap::new(),
            titles: HashMap::new(),
            block_surfaces: HashMap::new(),
        };
        assert_eq!(Entry::Plugin(&plugin).status().0, "Disabled");
        assert!(active_surfaces(&plugin).is_empty());
        let tree = Arc::new(UiNode::Spacer);
        plugin.surfaces.insert("zulu".into(), tree.clone());
        for block_id in ["one", "two"] {
            plugin.block_surfaces.insert(
                BlockTarget {
                    session_id: "session".into(),
                    block_id: block_id.into(),
                },
                RenderedBlock {
                    surface: "alpha".into(),
                    tree: tree.clone(),
                },
            );
        }
        assert_eq!(
            active_surfaces(&plugin).into_iter().collect::<Vec<_>>(),
            [("alpha", 2), ("zulu", 0)]
        );
        let snapshot = PluginSnapshot {
            plugins: vec![plugin],
            invalid_plugins: vec![InvalidPlugin {
                path: "/plugins/broken/plugin.json".into(),
                error: "Missing id".into(),
            }],
            ..PluginSnapshot::default()
        };
        let entries = inspector_entries(&snapshot);
        assert_eq!(entries[0].name(), "broken");
        assert_eq!(
            entries[0].diagnostics().collect::<Vec<_>>(),
            [("Manifest error", "Missing id")]
        );
        assert_eq!(entries[1].name(), "Fixture");
    }
}
