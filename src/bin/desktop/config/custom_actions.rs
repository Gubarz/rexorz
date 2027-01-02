use anyhow::{Context, Result, ensure};
use gpui::{App, AppContext, Global};
use rex_client::workflow;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub(crate) const ACTION: &str = rex_commands::Builtin::CustomActionRun.id();
pub(crate) const MAX_OUTPUT: usize = 256 * 1024;
pub(crate) const CENTERED: [f32; 4] = [0.15, 0.12, 0.70, 0.74];

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Catalog {
    pub actions: Vec<Spec>,
}
impl Global for Catalog {}

impl Catalog {
    pub fn load() -> Result<Self> {
        let catalog: Self = crate::config::config_file::read(&workflow::catalog_path()?)?;
        let mut ids = std::collections::HashSet::new();
        for spec in &catalog.actions {
            spec.validate()?;
            ensure!(ids.insert(&spec.id), "Duplicate action ID {}", spec.id);
        }
        Ok(catalog)
    }

    pub fn resolve(&self, args: &Value) -> Result<Spec> {
        if args.as_object().is_some_and(|object| object.len() == 1) {
            return self.resolve_id(args["id"].as_str().context("Choose a custom action")?);
        }
        let spec: Spec = serde_json::from_value(args.clone()).context("Invalid custom action")?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn resolve_id(&self, id: &str) -> Result<Spec> {
        let spec = self
            .actions
            .iter()
            .find(|spec| spec.id == id)
            .cloned()
            .with_context(|| format!("Unknown custom action {id}"))?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn save_background(
        source: Option<String>,
        replacement: Option<Spec>,
        cx: &mut App,
    ) -> gpui::Task<Result<Self>> {
        let orphan = source
            .as_ref()
            .filter(|id| replacement.as_ref().is_none_or(|spec| spec.id != **id))
            .cloned();
        let save = cx.background_spawn(async move { Self::edit(source.as_deref(), replacement) });
        cx.spawn(async move |cx| {
            let catalog = save.await?;
            let reset = cx.update(|cx| {
                cx.set_global(catalog.clone());
                orphan.map(|id| {
                    crate::config::shortcuts::save_background(
                        ACTION.into(),
                        serde_json::json!({"id": id}),
                        crate::config::shortcuts::Edit::Reset,
                        cx,
                    )
                })
            })?;
            if let Some(reset) = reset {
                reset.await?;
            }
            Ok(catalog)
        })
    }

    fn edit(old: Option<&str>, replacement: Option<Spec>) -> Result<Self> {
        if let Some(lua) = replacement.as_ref().and_then(|spec| spec.lua.as_deref()) {
            workflow::check(lua)?;
        }
        let path = workflow::catalog_path()?;
        let (catalog, ()) = crate::config::config_file::edit(&path, |catalog: &mut Self| {
            if let Some(spec) = &replacement {
                spec.validate()?;
                ensure!(
                    !catalog
                        .actions
                        .iter()
                        .any(|s| s.id == spec.id && old != Some(s.id.as_str())),
                    "An action with ID {} already exists",
                    spec.id
                );
            }
            let index = old
                .map(|old| {
                    catalog
                        .actions
                        .iter()
                        .position(|s| s.id == *old)
                        .context("This action was removed in another window")
                })
                .transpose()?;
            match (index, replacement) {
                (Some(i), Some(spec)) => catalog.actions[i] = spec,
                (Some(i), None) => {
                    catalog.actions.remove(i);
                }
                (None, Some(spec)) => catalog.actions.push(spec),
                (None, None) => (),
            }
            Ok(crate::config::config_file::Edit::Write(()))
        })?;
        Ok(catalog)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Spec {
    pub id: String,
    pub title: String,
    pub label: Option<String>,
    pub placement: Placement,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub env: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lua: Option<String>,
    pub shell: Shell,
    pub cwd: Cwd,
    pub capture: Capture,
    pub template: Option<String>,
    pub target: Target,
    pub paste_mode: PasteMode,
    pub submit: bool,
    pub trim_trailing_newline: bool,
    pub on_nonzero_exit: Failure,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            label: None,
            placement: Placement::Floating { bounds: CENTERED },
            command: Vec::new(),
            env: Map::new(),
            lua: None,
            shell: Shell::Default,
            cwd: Cwd::default(),
            capture: Capture::default(),
            template: None,
            target: Target::default(),
            paste_mode: PasteMode::default(),
            submit: false,
            trim_trailing_newline: true,
            on_nonzero_exit: Failure::default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Placement {
    Floating {
        bounds: [f32; 4],
    },
    Split {
        direction: rex_api::workspace::SplitDirection,
        side: Side,
        ratio: f32,
    },
    Tab,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Side {
    Before,
    After,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Shell {
    Default,
    None,
    Custom(String),
}

impl Shell {
    pub fn value(&self) -> &str {
        match self {
            Self::Default => "",
            Self::None => "none",
            Self::Custom(value) => value,
        }
    }
}
impl Serialize for Shell {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.value())
    }
}
impl<'de> Deserialize<'de> for Shell {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(deserializer)?.as_str() {
            "" => Self::Default,
            "none" => Self::None,
            value => Self::Custom(value.to_owned()),
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Cwd {
    #[default]
    Inherit,
    Home,
    Path(String),
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Capture {
    OutputFile,
    ScreenOutput,
    VisibleScreen,
    StaticTemplate,
    #[default]
    None,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Target {
    #[default]
    Prior,
    Active,
    PaneLabel(String),
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PasteMode {
    #[default]
    Bracketed,
    Raw,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Failure {
    #[default]
    Ignore,
    KeepOpen,
    Send,
}

impl Spec {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.trim().is_empty() && self.id.len() <= 100 && self.id == self.id.trim(),
            "Enter an action ID up to 100 bytes with no surrounding spaces"
        );
        ensure!(!self.title.trim().is_empty(), "Enter an action title");
        if let Some(lua) = &self.lua {
            ensure!(
                self.id.as_bytes()[0].is_ascii_alphanumeric()
                    && self
                        .id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
                "Start the workflow ID with a letter or number. Use letters, numbers, hyphens or underscores"
            );
            ensure!(
                self.command.is_empty(),
                "Set either a command or a Lua workflow"
            );
            ensure!(
                self.env.is_empty(),
                "Environment overrides require a terminal command"
            );
            return workflow::validate_source(lua);
        }
        ensure!(
            self.command
                .first()
                .is_some_and(|part| !part.trim().is_empty())
                && self.command.iter().all(|part| !part.contains('\0')),
            "Enter a command and its arguments"
        );
        rex_api::workspace::validate_terminal_env(&self.env)?;
        ensure!(!self.shell.value().contains('\0'), "Invalid shell");
        if let Cwd::Path(path) = &self.cwd {
            ensure!(
                !path.trim().is_empty() && !path.contains('\0'),
                "Enter a working directory"
            );
        }
        if let Target::PaneLabel(label) = &self.target {
            ensure!(!label.trim().is_empty(), "Enter a target pane label");
        }
        match self.placement {
            Placement::Floating {
                bounds: [x, y, w, h],
            } => {
                ensure!(
                    [x, y, w, h].into_iter().all(|v| (0.0..=1.0).contains(&v))
                        && w >= 0.001
                        && h >= 0.001
                        && x + w <= 1.0
                        && y + h <= 1.0,
                    "Floating pane must fit within the workspace"
                );
            }
            Placement::Split { ratio, .. } => ensure!(
                (0.05..=0.95).contains(&ratio),
                "Split ratio must be between 0.05 and 0.95"
            ),
            Placement::Tab => (),
        }
        ensure!(
            self.template
                .as_ref()
                .is_none_or(|text| text.len() <= MAX_OUTPUT),
            "Template exceeds 256 KiB"
        );
        Ok(())
    }

    pub fn render(
        &self,
        output: &str,
        cwd: &str,
        code: i64,
        host: &str,
        session: &str,
    ) -> Result<String> {
        let mut template = self.template.as_deref().unwrap_or("{output}");
        let output = if self.trim_trailing_newline {
            output.trim_end_matches(['\r', '\n'])
        } else {
            output
        };
        let code = code.to_string();
        let mut result = String::new();
        while let Some(start) = template.find('{') {
            result.push_str(&template[..start]);
            template = &template[start + 1..];
            let Some(end) = template.find('}') else {
                result.push('{');
                break;
            };
            let value = match &template[..end] {
                "output" => output,
                "cwd" => cwd,
                "exit_code" => &code,
                "host" => host,
                "session" => session,
                _ => {
                    result.push('{');
                    continue;
                }
            };
            ensure!(
                result.len() + value.len() <= MAX_OUTPUT,
                "Rendered action exceeds 256 KiB"
            );
            result.push_str(value);
            template = &template[end + 1..];
        }
        result.push_str(template);
        ensure!(
            result.len() <= MAX_OUTPUT,
            "Rendered action exceeds 256 KiB"
        );
        Ok(result)
    }
}

pub(crate) fn env_command(command: &[String], path: Option<&str>, cwd: &str) -> Vec<String> {
    if path.is_none() && cwd.is_empty() {
        return command.to_vec();
    }
    ["env".into(), "--".into()]
        .into_iter()
        .chain(path.map(|path| format!("REXORZ_OUTPUT_FILE={path}")))
        .chain((!cwd.is_empty()).then(|| format!("REXORZ_TARGET_CWD={cwd}")))
        .chain(command.iter().cloned())
        .collect()
}

pub(crate) fn safe_paste(mut text: String) -> String {
    let mut clean = String::with_capacity(text.len());
    for ch in text.chars().filter(|&ch| ch != '\0') {
        clean.push(ch);
        if ch == '~' {
            for delimiter in ["\x1b[201~", "\u{009b}201~"] {
                if clean.ends_with(delimiter) {
                    clean.truncate(clean.len() - delimiter.len());
                    break;
                }
            }
        }
    }
    // Rex converts line breaks to Enter when the terminal has disabled bracketed paste.
    text.clear();
    text.extend(clean.chars().filter_map(|ch| match ch {
        '\n' | '\r' | '\t' => Some(' '),
        ch if ch.is_control() => None,
        ch => Some(ch),
    }));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitutes_once_and_preserves_unknown_fields() -> Result<()> {
        let spec = Spec {
            template: Some("{output} · {cwd} · {exit_code} · {host} · {session} · {x} · {".into()),
            ..Spec::default()
        };
        assert_eq!(
            spec.render("{cwd}\n", "/work", 130, "oracle", "My session")?,
            "{cwd} · /work · 130 · oracle · My session · {x} · {"
        );
        Ok(())
    }

    #[test]
    fn validates_commands_and_placement() {
        let mut spec = Spec {
            id: "pick-file".into(),
            title: "Pick a file".into(),
            command: vec!["fzf".into()],
            ..Spec::default()
        };
        assert!(spec.validate().is_ok());
        spec.placement = Placement::Floating {
            bounds: [0.5, 0., 0.75, 1.],
        };
        assert!(spec.validate().is_err());
        spec.placement = Placement::Tab;
        spec.command.clear();
        assert!(spec.validate().is_err());
    }

    #[test]
    fn keeps_env_arguments_literal_and_removes_paste_breakout_after_nul_removal() {
        assert_eq!(
            env_command(
                &["/bin/sh".into(), "example script".into()],
                Some("/tmp/1 2"),
                "$a"
            ),
            [
                "env",
                "--",
                "REXORZ_OUTPUT_FILE=/tmp/1 2",
                "REXORZ_TARGET_CWD=$a",
                "/bin/sh",
                "example script"
            ]
        );
        assert_eq!(
            safe_paste("a\0\x1b[2\x1b[201~01~b\u{009b}201~".into()),
            "ab"
        );
    }
}
