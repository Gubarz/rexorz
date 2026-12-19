use super::inspector::{details_chevron, status_ink, status_text};
use super::*;
use crate::plugins::{
    Plugins,
    config::{install, set_enabled, set_plugin_config, step_plugin_config, write_bars},
    manifest::{BarSpec, BarsConfig, SettingKind, SettingSpec, config_dir},
    supervisor::{PluginRuntimeState, PluginStatus},
};
use anyhow::Context as _;
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct PluginEdit {
    id: String,
    pub(super) spec: Arc<SettingSpec>,
    value: Value,
}

impl PluginEdit {
    pub(super) fn entries(plugin: &PluginRuntimeState) -> impl Iterator<Item = Self> + '_ {
        plugin.manifest.settings.iter().map(|spec| Self {
            id: plugin.manifest.id.clone(),
            spec: Arc::new(spec.clone()),
            value: plugin.config[&spec.key].clone(),
        })
    }

    pub(super) fn row_id(&self) -> SharedString {
        format!("plugin-setting-{}:{}", self.id, self.spec.key).into()
    }

    pub(super) fn value(&self) -> &Value {
        &self.value
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BarPreset {
    Default,
    Status,
    Compact,
}

impl BarPreset {
    pub(crate) const ALL: [Self; 3] = [Self::Default, Self::Status, Self::Compact];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Status => "Status Bar (Bottom)",
            Self::Compact => "Compact Workspace",
        }
    }

    pub(super) fn current(cx: &App) -> Option<Self> {
        let snapshot = cx.global::<Plugins>().snapshot();
        snapshot
            .bars_error
            .is_none()
            .then(|| Self::matching(&snapshot.bars))
            .flatten()
    }

    fn matching(config: &BarsConfig) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.config() == *config)
    }

    pub(crate) fn config(self) -> BarsConfig {
        if self == Self::Default {
            return BarsConfig::default();
        }
        let compact = self == Self::Compact;
        let status = ["activity_summary", "ports_pill", "clock"];
        let top_bar = compact
            .then(|| {
                bar(
                    "workspace",
                    30.,
                    &[
                        "sidebar_toggle",
                        "palette_button",
                        "session_name",
                        "tabs_compact",
                    ],
                    &["window_controls"],
                )
            })
            .into_iter()
            .collect();
        let bottom_bar = vec![bar(
            "status",
            26.,
            if compact {
                &["mode_badge", "cwd_short"]
            } else {
                &["mode_badge", "host_pill", "cwd_short"]
            },
            &status,
        )];
        BarsConfig {
            hide_default_toolbar: compact,
            top_bar,
            bottom_bar,
        }
    }
}

fn bar(id: &str, height: f32, left: &[&str], right: &[&str]) -> BarSpec {
    BarSpec {
        id: id.into(),
        height,
        left: left.iter().map(|name| (*name).to_owned()).collect(),
        right: right.iter().map(|name| (*name).to_owned()).collect(),
        center: Vec::new(),
    }
}

impl Settings {
    pub(super) fn plugins_panel(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        let snapshot = cx.global::<Plugins>().snapshot();
        let mut presets = Self::list_group(c).child(self.preference_row(
            Edit::BarsPreset,
            &self.preferences,
            c,
            cx,
        ));
        if let Some(error) = &snapshot.bars_error {
            presets = presets.child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .text_color(rgb(status_ink(PluginStatus::Failed, c)))
                    .child(error.clone()),
            );
        }

        let mut installed = Self::section("Installed Visual Plugins");
        for plugin in &snapshot.plugins {
            let id = plugin.manifest.id.clone();
            let enabled = plugin.manifest.enabled;
            let status = plugin.status;
            let details = if plugin.manifest.version.is_empty() {
                id.clone()
            } else {
                format!("{} · v{}", id, plugin.manifest.version)
            };
            let count = plugin.surfaces.len() + plugin.block_surfaces.len();
            let surfaces = if count == 1 { "surface" } else { "surfaces" };
            let label = div()
                .flex_1()
                .min_w_0()
                .py(px(6.))
                .child(plugin.manifest.name.clone())
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(c.muted))
                        .child(format!("{details} · {count} active {surfaces}")),
                );
            let toggle = Self::list_button(
                format!("toggle-plugin-{id}"),
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(label)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .text_color(rgb(status_ink(status, c)))
                            .child(status_text(status)),
                    )
                    .child(Self::switch(enabled, c)),
                c,
                cx,
                move |view, cx| {
                    view.set_visual_plugin_enabled(id.clone(), !enabled, cx);
                },
            );
            let mut rows = Self::list_group(c).child(toggle);
            for error in [&plugin.last_error, &plugin.config_error]
                .into_iter()
                .flatten()
            {
                rows = rows.child(
                    div()
                        .px(px(14.))
                        .py(px(8.))
                        .text_color(rgb(status_ink(PluginStatus::Failed, c)))
                        .child(error.clone()),
                );
            }
            for setting in PluginEdit::entries(plugin) {
                rows = rows.child(self.plugin_setting(setting, &self.preferences, c, cx));
            }
            installed = installed.child(rows);
        }
        for plugin in &snapshot.invalid_plugins {
            installed = installed.child(
                Self::list_group(c).child(
                    div()
                        .px(px(14.))
                        .py(px(10.))
                        .text_color(rgb(status_ink(PluginStatus::Failed, c)))
                        .child(plugin.path.display().to_string())
                        .child(div().child(plugin.error.clone())),
                ),
            );
        }
        if snapshot.plugins.is_empty() && snapshot.invalid_plugins.is_empty() {
            installed = installed.child(
                Self::list_group(c).child(
                    div()
                        .px(px(14.))
                        .py(px(10.))
                        .text_color(rgb(c.muted))
                        .child("No visual plugins installed"),
                ),
            );
        }

        let management = Self::list_group(c)
            .child(Self::list_button(
                "install-plugin",
                "Install Plugin…",
                c,
                cx,
                |_, cx| Self::choose_plugin_folder(cx),
            ))
            .child(Self::list_button(
                "plugin-inspector",
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .py(px(6.))
                    .child(
                        div().child("Plugin Inspector").child(
                            div()
                                .text_sm()
                                .text_color(rgb(c.muted))
                                .child("Runtime status, restarts, and logs"),
                        ),
                    )
                    .child(details_chevron(c)),
                c,
                cx,
                |view, cx| view.show(Page::PluginInspector, cx),
            ))
            .child(Self::list_button(
                "reload-plugins",
                "Reload All",
                c,
                cx,
                |_, cx| cx.global::<Plugins>().reload(),
            ));
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(Self::section("Bars").child(presets))
            .child(Self::section("Plugin Management").child(management))
            .child(installed)
    }

    pub(super) fn choose_plugin_folder(cx: &mut Context<Self>) {
        let chooser = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Install Plugin".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = chooser
                .await
                .context("Select plugin folder")
                .and_then(|paths| paths);
            let _ = view.update(cx, |settings, cx| match result {
                Ok(Some(mut paths)) => {
                    if let Some(path) = paths.pop() {
                        settings.write_plugin_config(cx, move |dir| {
                            install(dir, &path, false).map(|_| ())
                        });
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    settings.error = Some(format!("Couldn’t select plugin folder. {error:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn plugin_setting(
        &self,
        setting: PluginEdit,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let id = setting.row_id();
        let mut label = div().child(setting.spec.title.clone());
        if let Some(description) = &setting.spec.description {
            label = label.child(
                div()
                    .text_sm()
                    .text_color(rgb(c.muted))
                    .child(description.clone()),
            );
        }
        match &setting.spec.kind {
            SettingKind::Bool { default } => {
                let enabled = setting.value.as_bool().unwrap_or(*default);
                let row = div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap(px(12.))
                    .child(label.flex_1().min_w_0())
                    .child(Self::switch(enabled, c));
                Self::list_button(id, row, c, cx, move |view, cx| {
                    view.set_plugin_value(setting.clone(), (!enabled).to_string(), cx);
                })
            }
            SettingKind::Integer { default, min, max } => {
                let number = setting.value.as_i64().unwrap_or(*default);
                let controls = Self::stepper_controls(
                    id.as_ref(),
                    number.to_string(),
                    [number > *min, number < *max],
                    c,
                    cx,
                    move |view, cx, increase| view.step_plugin_value(setting.clone(), increase, cx),
                );
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .w_full()
                    .px(px(14.))
                    .py(px(6.))
                    .min_h(px(48.))
                    .child(label.flex_1().min_w_0())
                    .child(controls)
            }
            SettingKind::Choice { .. } | SettingKind::String { .. } => {
                self.preference_row(Edit::Plugin(setting), prefs, c, cx)
            }
        }
    }

    pub(super) fn set_plugin_value(
        &mut self,
        setting: PluginEdit,
        value: String,
        cx: &mut Context<Self>,
    ) {
        self.write_plugin_config(cx, move |dir| {
            set_plugin_config(dir, &setting.id, &setting.spec.key, &value)
        });
    }

    pub(super) fn set_visual_plugin_enabled(
        &mut self,
        id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.write_plugin_config(cx, move |dir| set_enabled(dir, &id, enabled));
    }

    pub(super) fn step_plugin_value(
        &mut self,
        setting: PluginEdit,
        increase: bool,
        cx: &mut Context<Self>,
    ) {
        self.write_plugin_config(cx, move |dir| {
            step_plugin_config(dir, &setting.id, &setting.spec.key, increase)
        });
    }

    pub(super) fn apply_bar_preset(&mut self, preset: BarPreset, cx: &mut Context<Self>) {
        self.write_plugin_config(cx, move |dir| write_bars(dir, &preset.config()));
    }

    fn write_plugin_config(
        &mut self,
        cx: &mut Context<Self>,
        operation: impl FnOnce(&std::path::Path) -> Result<()> + Send + 'static,
    ) {
        let job = cx.background_spawn(async move {
            let dir = config_dir().context("Set XDG_CONFIG_HOME or HOME")?;
            operation(&dir)
        });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |view, cx| {
                match result {
                    Ok(()) => {
                        view.error = None;
                        cx.global::<Plugins>().refresh_configs();
                    }
                    Err(error) => view.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_presets_and_custom_bar_layouts() {
        for preset in BarPreset::ALL {
            let config = preset.config();
            let roundtrip = BarsConfig::parse(&serde_json::to_string(&config).unwrap()).unwrap();
            assert_eq!(BarPreset::matching(&roundtrip), Some(preset));
        }
        let mut custom = BarPreset::Compact.config();
        custom.top_bar[0].right.push("clock".into());
        assert_eq!(BarPreset::matching(&custom), None);
    }
}
