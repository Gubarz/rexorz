use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) enum Operation {
    Status,
    Setup {
        id: String,
        session_naming: Option<bool>,
    },
    Remove {
        id: String,
    },
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Agent {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub detected: bool,
    pub session_naming: Option<bool>,
    pub(super) items: Vec<Item>,
    #[serde(skip)]
    shared: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Item {
    pub kind: String,
    pub state: String,
    pub path: Option<PathBuf>,
}

impl Item {
    pub(super) fn installed(&self) -> bool {
        matches!(self.state.as_str(), "current" | "outdated")
    }
}

impl Agent {
    pub fn name(&self) -> &str {
        match self.id.as_str() {
            "claude" => "Claude Code",
            "codex" => "Codex",
            "opencode" => "OpenCode",
            "pi" => "Pi",
            other => other,
        }
    }

    fn skill_path(&self) -> Option<&Path> {
        self.items
            .iter()
            .find(|item| item.kind == "skill")?
            .path
            .as_deref()
    }

    pub fn shared(&self) -> bool {
        self.shared
    }

    pub fn installed(&self) -> bool {
        self.items.iter().any(Item::installed)
    }

    pub fn current(&self) -> bool {
        self.installed()
            && self
                .items
                .iter()
                .all(|item| matches!(item.state.as_str(), "current" | "unsupported"))
    }

    pub fn can_setup(&self) -> bool {
        !self.id.is_empty()
            && self.items.iter().any(|item| item.state != "unsupported")
            && !self
                .items
                .iter()
                .any(|item| matches!(item.state.as_str(), "foreign" | "unreadable"))
    }

    pub fn status(&self) -> &'static str {
        let has = |state: &str| self.items.iter().any(|item| item.state == state);
        if has("unreadable") {
            "Unreadable"
        } else if has("foreign") {
            "Conflict"
        } else if has("outdated") {
            "Outdated"
        } else if self.current() {
            "Current"
        } else if self.installed() {
            "Incomplete"
        } else if self.can_setup() {
            "Not installed"
        } else {
            "Unsupported"
        }
    }
}

pub(super) fn parse(report: &[u8]) -> Result<Vec<Agent>> {
    #[derive(Deserialize)]
    struct Report {
        harnesses: Vec<Agent>,
    }

    let mut agents = serde_json::from_slice::<Report>(report)
        .context("Read Rex agent status")?
        .harnesses;
    for i in 0..agents.len() {
        let agent = &agents[i];
        agents[i].shared = agent.skill_path().is_some_and(|path| {
            agents
                .iter()
                .any(|other| other.id != agent.id && other.skill_path() == Some(path))
        });
    }
    Ok(agents)
}

fn invoke(operation: &Operation) -> Result<Vec<u8>> {
    let mut command = rex_client::server_install::command()?;
    command.arg("skill");
    match operation {
        Operation::Status => {
            command.arg("status");
        }
        Operation::Setup { id, session_naming } => {
            command.args(["setup", "--agent", id]);
            if let Some(enabled) = session_naming {
                command.arg(format!("--session-naming={enabled}"));
            }
        }
        Operation::Remove { id } => {
            command.args(["remove", "--agent", id]);
        }
    }
    let output = command.arg("--json").output().context("Run rex skill")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "{}",
            stderr.lines().next().unwrap_or("Rex agent command failed")
        );
    }
    Ok(output.stdout)
}

pub(super) fn status_output() -> Result<Vec<u8>> {
    invoke(&Operation::Status)
}

pub(crate) fn run(operation: &Operation) -> Result<Vec<Agent>> {
    if !matches!(operation, Operation::Status) {
        invoke(operation)?;
    }
    parse(&status_output()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_skill_does_not_hide_missing_hooks() -> Result<()> {
        let agents = parse(
            br#"{"harnesses":[
            {"id":"codex","detected":true,"session_naming":true,"items":[
                {"kind":"skill","path":"shared","state":"current"},
                {"kind":"hook","state":"current"},
                {"kind":"hook","state":"missing"}]},
            {"id":"pi","detected":false,"session_naming":true,"items":[
                {"kind":"skill","path":"shared","state":"current"},
                {"kind":"hook","state":"unsupported"}]},
            {"id":"claude","detected":true,"items":[
                {"kind":"skill","path":"other","state":"foreign"},
                {"kind":"hook","state":"missing"}]}
        ]}"#,
        )?;
        let codex = &agents[0];
        assert!(codex.shared() && codex.installed() && !codex.current());
        assert_eq!(codex.status(), "Incomplete");
        assert_eq!(codex.session_naming, Some(true));
        let pi = &agents[1];
        assert!(pi.shared() && pi.current() && !pi.detected);
        let claude = &agents[2];
        assert!(!claude.shared() && !claude.installed() && !claude.can_setup());
        assert_eq!(claude.session_naming, None);
        assert_eq!(claude.status(), "Conflict");
        Ok(())
    }
}
