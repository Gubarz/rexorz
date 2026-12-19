use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) enum Operation {
    Status,
    Setup {
        ids: Vec<String>,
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
            "agy" => "Antigravity CLI",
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

    Ok(serde_json::from_slice::<Report>(report)
        .context("Read Rex agent status")?
        .harnesses)
}

pub(crate) struct SkillGroup {
    pub agents: Vec<Agent>,
}

impl SkillGroup {
    fn from_agents(agents: Vec<Agent>) -> Vec<Self> {
        let mut groups: Vec<Self> = Vec::new();
        for agent in agents {
            let existing = agent.skill_path().and_then(|path| {
                groups
                    .iter_mut()
                    .find(|group| group.agents[0].skill_path() == Some(path))
            });
            if let Some(group) = existing {
                group.agents.push(agent);
            } else {
                groups.push(Self {
                    agents: vec![agent],
                });
            }
        }
        groups
    }

    pub fn names(&self) -> String {
        self.agents
            .iter()
            .map(Agent::name)
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn naming_control(&self) -> Option<(bool, Operation)> {
        let mut agents = self
            .agents
            .iter()
            .filter(|agent| {
                agent.detected
                    && agent.current()
                    && agent.can_setup()
                    && agent.session_naming.is_some()
            })
            .peekable();
        let enabled = agents.peek()?.session_naming?;
        let ids = agents.map(|agent| agent.id.clone()).collect();
        Some((
            enabled,
            Operation::Setup {
                ids,
                session_naming: Some(!enabled),
            },
        ))
    }
}

fn invoke(operation: &Operation) -> Result<Vec<u8>> {
    let mut command = rex_client::server_install::command()?;
    command.arg("skill");
    match operation {
        Operation::Status => {
            command.arg("status");
        }
        Operation::Setup {
            ids,
            session_naming,
        } => {
            command.arg("setup");
            for id in ids {
                command.args(["--agent", id]);
            }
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

pub(crate) fn run(operation: &Operation) -> Result<Vec<SkillGroup>> {
    if !matches!(operation, Operation::Status) {
        invoke(operation)?;
    }
    Ok(SkillGroup::from_agents(parse(&status_output()?)?))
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
        let groups = SkillGroup::from_agents(agents);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].names(), "Codex, Pi");
        assert!(groups[0].naming_control().is_none());
        let codex = &groups[0].agents[0];
        assert!(codex.installed() && !codex.current());
        assert_eq!(codex.status(), "Incomplete");
        assert_eq!(codex.session_naming, Some(true));
        let pi = &groups[0].agents[1];
        assert!(pi.current() && !pi.detected);
        let claude = &groups[1].agents[0];
        assert!(!claude.installed() && !claude.can_setup());
        assert_eq!(claude.session_naming, None);
        assert_eq!(claude.status(), "Conflict");
        Ok(())
    }

    #[test]
    fn naming_follows_the_skill_path_and_only_updates_current_integrations() -> Result<()> {
        let agents = parse(br#"{"harnesses":[
            {"id":"codex","detected":true,"session_naming":true,"items":[{"kind":"skill","path":"shared","state":"current"}]},
            {"id":"claude","detected":true,"session_naming":false,"items":[{"kind":"skill","path":"separate","state":"current"}]},
            {"id":"pi","detected":true,"session_naming":true,"items":[{"kind":"skill","path":"shared","state":"current"}]},
            {"id":"opencode","detected":true,"session_naming":true,"items":[{"kind":"skill","path":"shared","state":"current"}]},
            {"id":"agy","detected":true,"session_naming":true,"items":[{"kind":"skill","path":"shared","state":"current"},{"kind":"hook","state":"missing"}]}
        ]}"#)?;
        let groups = SkillGroup::from_agents(agents);
        assert_eq!(groups.len(), 2);
        assert!(matches!(groups[0].naming_control(),
            Some((true, Operation::Setup { ids, session_naming: Some(false) })) if ids == ["codex","pi","opencode"]));
        assert!(matches!(groups[1].naming_control(),
            Some((false, Operation::Setup { ids, session_naming: Some(true) })) if ids == ["claude"]));
        Ok(())
    }
}
