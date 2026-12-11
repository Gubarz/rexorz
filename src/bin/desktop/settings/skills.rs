use super::*;
use crate::config::agent_integrations::{self, Agent, Operation as Integration};
use crate::config::agent_skills::Operation;

#[derive(Default)]
pub(super) struct State {
    pub(super) report: Option<serde_json::Value>,
    pub(super) busy: bool,
    pub(super) agents: Vec<Agent>,
    pub(super) integrating: bool,
    pub(super) integration_error: Option<String>,
}

impl State {
    pub(super) fn shared_notice(&self) -> Option<String> {
        let names: Vec<_> = self
            .agents
            .iter()
            .filter(|a| a.shared())
            .map(Agent::name)
            .collect();
        (names.len() > 1).then(|| format!(
            "{} share a skill. Installing or removing it and changing automatic session naming affect all of them.",
            names.join(", ")
        ))
    }

    pub(super) fn summary(&self) -> (bool, bool, &'static str) {
        let Some(report) = &self.report else {
            return (
                false,
                false,
                if self.busy {
                    "Checking…"
                } else {
                    "Unavailable"
                },
            );
        };
        let states: Vec<_> = report["skills"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|skill| skill["state"].as_str())
            .collect();
        let enabled = states
            .iter()
            .any(|state| matches!(*state, "current" | "modified"));
        let status = if self.busy {
            "Working…"
        } else if report["rex_skill_installed"] == false {
            "Rex skill required"
        } else if states.contains(&"modified") {
            "Out of date"
        } else if states.contains(&"missing") || (enabled && states.contains(&"disabled")) {
            "Missing"
        } else if enabled {
            "Current"
        } else {
            "Disabled"
        };
        let available = !self.busy && report["rex_skill_installed"] == true;
        (enabled, available, status)
    }
}

pub(super) fn integration_label(agent: &Agent) -> String {
    let detection = if agent.detected {
        ""
    } else {
        " (not detected)"
    };
    format!("{} — {}{detection}", agent.name(), agent.status())
}

pub(super) fn integration_controls(
    agent: &Agent,
) -> Vec<(&'static str, Option<bool>, Integration)> {
    let mut controls = Vec::new();
    let setup = |session_naming| Integration::Setup {
        id: agent.id.clone(),
        session_naming,
    };
    if agent.can_setup() && agent.detected {
        if !agent.current() {
            let label = if agent.installed() {
                "Update"
            } else {
                "Install"
            };
            controls.push((label, None, setup(None)));
        } else if let Some(enabled) = agent.session_naming {
            controls.push((
                "Automatic Session Naming",
                Some(enabled),
                setup(Some(!enabled)),
            ));
        }
    }
    if agent.installed() && (agent.detected || !agent.shared()) {
        controls.push((
            "Remove",
            None,
            Integration::Remove {
                id: agent.id.clone(),
            },
        ));
    }
    controls
}

impl Settings {
    pub(super) fn run_integration(&mut self, operation: Integration, cx: &mut Context<Self>) {
        if self.skills.integrating {
            return;
        }
        self.skills.integrating = true;
        self.skills.integration_error = None;
        let task = cx.background_spawn(async move {
            let changing = !matches!(operation, Integration::Status);
            match agent_integrations::run(&operation) {
                Ok(agents) => (agents, None),
                Err(error) => {
                    // A CLI operation can write the skill before a hook fails.
                    let agents = if changing {
                        agent_integrations::run(&Integration::Status).unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    (agents, Some(format!("{error:#}")))
                }
            }
        });
        cx.spawn(async move |view, cx| {
            let (agents, error) = task.await;
            let _ = view.update(cx, |view, cx| {
                view.skills.agents = agents;
                view.skills.integration_error = error;
                view.skills.integrating = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn integrations_panel(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        let mut page = div().flex().flex_col().gap(px(14.));
        let mut heading = div()
            .flex()
            .items_center()
            .justify_between()
            .child(Self::heading("Coding Agents"));
        if self.skills.integrating {
            heading = heading.child(div().text_color(rgb(c.muted)).child("Working…"));
        } else {
            heading = heading.child(Self::button(
                "refresh-integrations",
                "Refresh Integrations",
                false,
                c,
                cx,
                |view, cx| view.run_integration(Integration::Status, cx),
            ));
        }
        page = page
            .child(heading)
            .children(self.skills.integration_error.clone())
            .when_some(self.skills.shared_notice(), |page, notice| {
                page.child(div().text_color(rgb(c.muted)).text_sm().child(notice))
            });
        for agent in &self.skills.agents {
            let mut buttons = div().flex().items_center().gap(px(6.));
            let mut naming = None;
            for (label, checked, operation) in integration_controls(agent) {
                let id = format!("{}-{label}", agent.id);
                let activate = move |view: &mut Self, cx: &mut Context<Self>| {
                    view.run_integration(operation.clone(), cx)
                };
                if let Some(enabled) = checked {
                    naming = Some(Self::list_button(
                        id,
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(label)
                            .child(Self::switch(enabled, c)),
                        c,
                        cx,
                        activate,
                    ));
                } else {
                    buttons = buttons.child(Self::button(id, label, false, c, cx, activate));
                }
            }
            let mut rows =
                Self::list_group(c).child(Self::value_row(integration_label(agent), buttons));
            if let Some(naming) = naming {
                rows = rows.child(naming);
            }
            page = page.child(
                div()
                    .when(self.skills.integrating, |row| row.opacity(0.5))
                    .child(rows),
            );
        }
        page
    }

    pub(super) fn run_skill_operation(&mut self, operation: Operation, cx: &mut Context<Self>) {
        if self.skills.busy {
            return;
        }
        self.skills.busy = true;
        self.error = None;
        let task = crate::config::agent_skills::run_background(operation, cx);
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.skills.busy = false;
                match result {
                    Ok(report) => view.skills.report = Some(report),
                    Err(error) => {
                        view.skills.report = None;
                        view.error = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn skills_panel(
        &self,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        #[expect(
            clippy::expect_used,
            reason = "The general settings catalog defines this ID"
        )]
        let spec =
            crate::settings::options::find(crate::settings::options::general::AGENT_SKILL_ENABLED)
                .expect("agent skill maintenance setting");
        let (enabled, available, status) = self.skills.summary();
        let operation = if enabled {
            Operation::Remove
        } else {
            Operation::Setup
        };
        let toggle = if available {
            Self::list_button(
                "Enable Rexorz Skill",
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().child("Enable Rexorz Skill"))
                    .child(Self::switch(enabled, c)),
                c,
                cx,
                move |view, cx| {
                    view.run_skill_operation(operation, cx);
                },
            )
        } else {
            Self::value_row("Enable Rexorz Skill", Self::switch(enabled, c))
                .id("Enable Rexorz Skill")
                .opacity(0.45)
        };
        let mut rows = Self::list_group(c)
            .child(toggle)
            .child(Self::value_row(
                "Status",
                div().text_color(rgb(c.muted)).child(status),
            ))
            .child(self.option_row(spec, prefs, c, cx));
        if let Some(message) = self
            .skills
            .report
            .as_ref()
            .and_then(|report| report["message"].as_str())
        {
            rows = rows.child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .text_size(px(12.))
                    .text_color(rgb(c.muted))
                    .child(message.to_owned()),
            );
        }
        div().flex().flex_col().gap(px(26.)).child(
            self.position_preference_row(
                "Skills",
                div()
                    .id("skills-section")
                    .child(Self::section("Skills").child(rows)),
                cx,
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn enabled_and_status_follow_installed_guidance() {
        for (states, expected) in [
            (vec!["current"], (true, true, "Current")),
            (vec!["modified"], (true, true, "Out of date")),
            (vec!["current", "disabled"], (true, true, "Missing")),
            (vec!["disabled"], (false, true, "Disabled")),
            (vec!["missing"], (false, true, "Missing")),
        ] {
            let skills: Vec<_> = states.iter().map(|state| json!({"state":state})).collect();
            let state = State {
                report: Some(json!({"rex_skill_installed":true,"skills":skills})),
                ..Default::default()
            };
            assert_eq!(state.summary(), expected);
        }
    }
}
