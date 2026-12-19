use super::{LayoutNode, WorkspaceLayer, WorkspaceState};
use crate::Result;
use crate::error::{Context, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

mod create;
pub(super) use create::{RexLayoutSession, create_session};

pub const SHELL_FLAVOR: &str = "com.superlogical.terminal.shell";
const MAX_PANES: usize = 32;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionLayoutTemplate {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab: Option<usize>,
    pub tabs: Vec<TabTemplate>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabTemplate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub root: LayoutNodeTemplate,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floats: Vec<FloatTemplate>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatTemplate {
    pub bounds: [f32; 4],
    #[serde(default)]
    pub minimized: bool,
    pub root: LayoutNodeTemplate,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayoutNodeTemplate {
    Split {
        direction: SplitDirection,
        ratio: f32,
        before: Box<Self>,
        after: Box<Self>,
    },
    Pane(PaneTemplate),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitDirection {
    Horizontal,
    Vertical,
}

fn shell_flavor() -> String {
    SHELL_FLAVOR.into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaneTemplate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default = "shell_flavor")]
    pub flavor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<Box<Map<String, Value>>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub focus: bool,
}

impl Default for PaneTemplate {
    fn default() -> Self {
        Self {
            label: None,
            flavor: shell_flavor(),
            host: None,
            cwd: None,
            command: None,
            shell: None,
            initial_input: None,
            env: None,
            focus: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionLayoutSpec {
    pub template: SessionLayoutTemplate,
    pub inherited_cwd: Option<String>,
}

fn valid_label(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= 128 && !text.chars().any(char::is_control)
}

impl SessionLayoutTemplate {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.is_empty()
                && self.id.len() <= 64
                && self
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "Use letters, digits, hyphens, or underscores for the template ID"
        );
        ensure!(
            valid_label(&self.name),
            "Enter a layout name up to 128 characters"
        );
        ensure!(
            self.session_label.as_deref().is_none_or(valid_label),
            "Invalid session label"
        );
        ensure!(
            !self.tabs.is_empty() && self.tabs.len() <= MAX_PANES,
            "A layout needs 1 to {MAX_PANES} tabs"
        );
        ensure!(
            self.active_tab.unwrap_or_default() < self.tabs.len(),
            "The active tab is outside the layout"
        );
        let mut panes = 0;
        let mut focused = false;
        for (index, tab) in self.tabs.iter().enumerate() {
            let active = index == self.active_tab.unwrap_or_default();
            ensure!(
                tab.label.as_deref().is_none_or(valid_label),
                "Invalid tab label"
            );
            tab.root.validate(&mut panes, &mut focused, false)?;
            ensure!(
                active || tab.root.focus_index().is_none(),
                "The focused pane must be on the active tab"
            );
            for float in &tab.floats {
                let [x, y, w, h] = float.bounds;
                ensure!(
                    [x, y, w, h]
                        .into_iter()
                        .all(|value| (0. ..=1.).contains(&value))
                        && w > 0.
                        && h > 0.
                        && x + w <= 1.
                        && y + h <= 1.,
                    "Floating bounds must fit inside the window"
                );
                float
                    .root
                    .validate(&mut panes, &mut focused, float.minimized)?;
                ensure!(
                    active || float.root.focus_index().is_none(),
                    "The focused pane must be on the active tab"
                );
            }
        }
        Ok(())
    }

    pub fn select_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.active_tab = Some(index);
        for (index_in_layout, tab) in self.tabs.iter_mut().enumerate() {
            if index_in_layout != index {
                tab.root.clear_focus();
                for layer in &mut tab.floats {
                    layer.root.clear_focus();
                }
            }
        }
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.tabs.len(),
            self.tabs
                .iter()
                .map(|tab| {
                    tab.root.pane_count()
                        + tab
                            .floats
                            .iter()
                            .map(|layer| layer.root.pane_count())
                            .sum::<usize>()
                })
                .sum(),
            self.tabs.iter().map(|tab| tab.floats.len()).sum(),
        )
    }

    pub fn from_view(id: String, state: &WorkspaceState, include_cwd: bool) -> Result<Self> {
        let view = state
            .view
            .as_ref()
            .context("Open a session to save its layout")?;
        let active_tab = view
            .windows
            .iter()
            .position(|tab| Some(&tab.window_id) == view.active_window_id.as_ref())
            .unwrap_or_default();
        let mut tabs = Vec::with_capacity(view.windows.len());
        for (index, tab) in view.windows.iter().enumerate() {
            let focused = if index == active_tab {
                tab.focused_block_id.as_deref()
            } else {
                None
            };
            let tiled = tab
                .layers
                .iter()
                .find(|layer| layer.kind == "tiled")
                .context("A tab has no tiled panes")?;
            let root = snapshot_layer(tiled, state, focused, include_cwd)?;
            let mut floats = Vec::new();
            for layer in tab.layers.iter().filter(|layer| layer.kind == "floating") {
                let minimized = layer.state.as_deref() == Some("minimized");
                let [x, y, w, h] = layer.bounds.map(|value| value.clamp(0., 1.));
                let x = x.min(0.999);
                let y = y.min(0.999);
                floats.push(FloatTemplate {
                    bounds: [x, y, w.max(0.001).min(1. - x), h.max(0.001).min(1. - y)],
                    minimized,
                    root: snapshot_layer(
                        layer,
                        state,
                        focused.filter(|_| !minimized),
                        include_cwd,
                    )?,
                });
            }
            tabs.push(TabTemplate {
                label: tab
                    .custom_label()
                    .filter(|label| valid_label(label))
                    .map(str::to_owned),
                root,
                floats,
            });
        }
        let mut layout = Self {
            id,
            name: view.label.clone(),
            session_label: None,
            active_tab: Some(active_tab),
            tabs,
        };
        if !valid_label(&layout.name) {
            layout.name = "Session layout".into();
        }
        layout.validate()?;
        Ok(layout)
    }
}

fn snapshot_layer(
    layer: &WorkspaceLayer,
    state: &WorkspaceState,
    focused: Option<&str>,
    include_cwd: bool,
) -> Result<LayoutNodeTemplate> {
    fn snapshot(
        node: &LayoutNode,
        layer: &WorkspaceLayer,
        state: &WorkspaceState,
        focused: Option<&str>,
        include_cwd: bool,
    ) -> Result<LayoutNodeTemplate> {
        if let Some(split) = &node.split {
            let direction = match split.direction.as_str() {
                "horizontal" => SplitDirection::Horizontal,
                "vertical" => SplitDirection::Vertical,
                value => crate::error::bail!("Unknown split direction {value}"),
            };
            return Ok(LayoutNodeTemplate::Split {
                direction,
                ratio: split.ratio.clamp(0.05, 0.95),
                before: Box::new(snapshot(&split.before, layer, state, focused, include_cwd)?),
                after: Box::new(snapshot(&split.after, layer, state, focused, include_cwd)?),
            });
        }
        let block = layer
            .blocks
            .iter()
            .find(|block| Some(&block.block_id) == node.block_id.as_ref())
            .context("Missing pane in the layout")?;
        Ok(LayoutNodeTemplate::Pane(PaneTemplate {
            host: block.host.clone(),
            label: (block.has_custom_label() && valid_label(&block.label))
                .then(|| block.label.clone()),
            flavor: if block.flavor.is_empty() {
                shell_flavor()
            } else {
                block.flavor.clone()
            },
            cwd: include_cwd
                .then(|| state.pane_cwd(block).map(str::to_owned))
                .flatten(),
            focus: focused == Some(block.block_id.as_str()),
            ..Default::default()
        }))
    }
    snapshot(
        layer.layout.as_ref().context("A layer has no panes")?,
        layer,
        state,
        focused,
        include_cwd,
    )
}

/// Validate environment changes accepted by the Rex shell block creator.
pub fn validate_terminal_env(environment: &Map<String, Value>) -> Result<()> {
    for (name, value) in environment {
        ensure!(
            !name.is_empty() && !name.contains(['=', '\0']),
            "Invalid environment variable name"
        );
        ensure!(
            matches!(value, Value::Null | Value::Bool(false) | Value::Number(_))
                || value.as_str().is_some_and(|text| !text.contains('\0')),
            "Environment override for {name} must be a string, number, null, or false"
        );
    }
    Ok(())
}

impl LayoutNodeTemplate {
    fn validate(&self, panes: &mut usize, focused: &mut bool, minimized: bool) -> Result<()> {
        match self {
            Self::Split {
                ratio,
                before,
                after,
                ..
            } => {
                ensure!(
                    (0.05..=0.95).contains(ratio),
                    "Split ratio must be between 0.05 and 0.95"
                );
                before.validate(panes, focused, minimized)?;
                after.validate(panes, focused, minimized)
            }
            Self::Pane(pane) => {
                *panes += 1;
                ensure!(
                    *panes <= MAX_PANES,
                    "A layout can contain at most {MAX_PANES} panes"
                );
                ensure!(
                    pane.label.as_deref().is_none_or(valid_label),
                    "Invalid pane label"
                );
                ensure!(
                    !pane.flavor.is_empty()
                        && !pane
                            .flavor
                            .chars()
                            .any(|c| c.is_control() || c.is_whitespace()),
                    "Invalid pane flavor"
                );
                for (name, text) in [
                    ("working directory", &pane.cwd),
                    ("shell", &pane.shell),
                    ("initial input", &pane.initial_input),
                ] {
                    ensure!(
                        text.as_deref().is_none_or(|value| !value.contains('\0')),
                        "Invalid {name}"
                    );
                }
                if let Some(environment) = &pane.env {
                    validate_terminal_env(environment)?;
                }
                if let Some(command) = &pane.command {
                    ensure!(
                        command.first().is_some_and(|program| !program.is_empty())
                            && command.iter().all(|arg| !arg.contains('\0')),
                        "Invalid pane command"
                    );
                }
                if pane.focus {
                    ensure!(!minimized && !*focused, "Choose one visible pane to focus");
                    *focused = true;
                }
                Ok(())
            }
        }
    }

    fn pane_count(&self) -> usize {
        match self {
            Self::Pane(_) => 1,
            Self::Split { before, after, .. } => before.pane_count() + after.pane_count(),
        }
    }

    fn clear_focus(&mut self) {
        match self {
            Self::Pane(pane) => pane.focus = false,
            Self::Split { before, after, .. } => {
                before.clear_focus();
                after.clear_focus();
            }
        }
    }

    fn focus_index(&self) -> Option<usize> {
        match self {
            Self::Pane(pane) => pane.focus.then_some(0),
            Self::Split { before, after, .. } => before
                .focus_index()
                .or_else(|| after.focus_index().map(|index| before.pane_count() + index)),
        }
    }
}

fn block_flavors(value: &Value) -> impl Iterator<Item = &Value> {
    value["creators"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|creator| creator["flavors"].as_array())
        .flatten()
}

pub(super) fn supports_terminal_env(creators: &Value) -> bool {
    block_flavors(creators).any(|flavor| {
        flavor["flavor"] == SHELL_FLAVOR
            && flavor["options_schema"]["properties"]["env"].is_object()
    })
}

pub(super) fn flavor_names(creators: &Value) -> HashSet<String> {
    block_flavors(creators)
        .filter_map(|flavor| flavor["flavor"].as_str().map(str::to_owned))
        .collect()
}

pub(super) fn terminal_plugins(
    creators: &Value,
) -> std::collections::BTreeMap<String, super::state::TerminalPluginFlavor> {
    creators["creators"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|creator| {
            creator["availability"].is_null() && creator["name"] != "com.superlogical.terminal"
        })
        .filter_map(|creator| creator["flavors"].as_array())
        .flatten()
        .filter(|flavor| {
            flavor["ui"]
                .as_array()
                .is_some_and(|ui| ui.iter().any(|entry| entry == "terminal"))
        })
        .filter_map(|flavor| {
            let id = flavor["flavor"].as_str()?;
            Some((
                id.to_owned(),
                super::state::TerminalPluginFlavor {
                    title: flavor["title"].as_str().unwrap_or(id).to_owned(),
                    required_options: flavor["options_schema"]["required"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|entry| entry.as_str().map(str::to_owned))
                        .collect(),
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod plugin_tests {
    use super::terminal_plugins;
    use serde_json::json;

    #[test]
    fn palette_lists_available_terminal_flavors_and_their_required_options() {
        let creators = json!({"creators":[
            {"name":"com.superlogical.terminal","flavors":[{"flavor":"shell","ui":["terminal"]}]},
            {"name":"com.superlogical.fs","flavors":[
                {"flavor":"com.superlogical.fs.fs"},
                {"flavor":"com.superlogical.fs.browser","title":"File Browser","ui":["terminal"]}]},
            {"name":"test.plugin","flavors":[{"flavor":"test.editor","ui":["future","terminal"],
                "options_schema":{"required":["file"]}}]},
            {"name":"test.offline","availability":{"state":"unavailable"},"flavors":[
                {"flavor":"offline.editor","ui":["terminal"]}]}
        ]});
        let plugins = terminal_plugins(&creators);
        assert_eq!(plugins.len(), 2);
        assert_eq!(plugins["com.superlogical.fs.browser"].title, "File Browser");
        assert_eq!(plugins["test.editor"].required_options, ["file"]);
    }
}
