use super::*;
use crate::config::agent_skills::Operation;

#[derive(Default)]
pub(super) struct State {
    pub(super) report: Option<serde_json::Value>,
    pub(super) busy: bool,
}

impl State {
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

impl Settings {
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
                busy: false,
            };
            assert_eq!(state.summary(), expected);
        }
    }
}
