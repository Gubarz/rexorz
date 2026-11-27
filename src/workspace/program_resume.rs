use serde::{Deserialize, Serialize};

pub(crate) const METHOD: &str = "com.superlogical.terminal.program_resume_records";
pub(crate) const EVENT: &str = "program_resume_changed";

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Rejection {
    NoRule,
    ProgramDiffers,
    Wrapped,
    FlagNotListed,
    FlagValue,
    FlagsDiffer,
    DirNotAllowed,
    LaunchUnreadable,
    ConfigIncomplete,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProgramResumeEvent {
    Report,
    Clear,
    Rejected,
    OwnerExited,
    RulesChanged,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Deserialize, Serialize)]
struct ResumeRecord {
    program: Option<String>,
    #[serde(default)]
    chosen: bool,
    #[serde(default)]
    trusted: bool,
    #[serde(default)]
    untrusted_reason: Option<Rejection>,
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct ResumeRecords {
    #[serde(default, deserialize_with = "super::null_vec")]
    records: Vec<ResumeRecord>,
}

#[derive(Deserialize)]
pub(crate) struct ResumeChange {
    #[serde(flatten)]
    records: ResumeRecords,
    reason: Option<ProgramResumeEvent>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProgramResumeSummary {
    pub program: Option<String>,
    pub ready: bool,
    pub trusted: bool,
    pub record_count: usize,
    pub last_event: Option<ProgramResumeEvent>,
    rejection: Option<Rejection>,
}

impl ProgramResumeSummary {
    pub fn status_label(&self) -> &'static str {
        if self.ready {
            return "Ready to resume";
        }
        if self.trusted {
            return "Not eligible: another process was selected";
        }
        match self.rejection {
            Some(Rejection::NoRule) => "Not eligible: no matching trust rule",
            Some(Rejection::ProgramDiffers) => "Not eligible: running program differs",
            Some(Rejection::Wrapped) => "Not eligible: running under a wrapper",
            Some(Rejection::FlagNotListed) => "Not eligible: flag is missing from the trust rule",
            Some(Rejection::FlagValue) => "Not eligible: flag value is outside the trust rule",
            Some(Rejection::FlagsDiffer) => "Not eligible: launch flags differ",
            Some(Rejection::DirNotAllowed) => "Not eligible: directory is outside the trust rule",
            Some(Rejection::LaunchUnreadable) => "Not eligible: launch command is unavailable",
            Some(Rejection::ConfigIncomplete) => "Not eligible: server configuration is incomplete",
            None if self.last_event == Some(ProgramResumeEvent::Rejected) => {
                "Not eligible: server rejected the resume report"
            }
            _ => "Not eligible: server did not trust the record",
        }
    }
}

impl ResumeRecords {
    pub(crate) fn summary(self, event: Option<ProgramResumeEvent>) -> Option<ProgramResumeSummary> {
        let record_count = self.records.len();
        if record_count == 0 && event != Some(ProgramResumeEvent::Rejected) {
            return None;
        }
        let record = self
            .records
            .iter()
            .find(|record| record.chosen)
            .or_else(|| self.records.first());
        Some(ProgramResumeSummary {
            program: record
                .and_then(|record| record.program.as_ref())
                .filter(|name| {
                    !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
                })
                .cloned(),
            ready: record.is_some_and(|record| record.chosen && record.trusted),
            trusted: record.is_some_and(|record| record.trusted),
            record_count,
            last_event: event,
            rejection: record.and_then(|record| record.untrusted_reason),
        })
    }
}

impl ResumeChange {
    pub(crate) fn summary(self) -> Option<ProgramResumeSummary> {
        self.records.summary(Some(self.reason.unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use serde_json::json;

    #[test]
    fn resume_status_explains_each_trust_rule_rejection() -> anyhow::Result<()> {
        for (reason, message) in [
            ("no_rule", "no matching trust rule"),
            ("program_differs", "running program differs"),
            ("wrapped", "running under a wrapper"),
            ("flag_not_listed", "flag is missing from the trust rule"),
            ("flag_value", "flag value is outside the trust rule"),
            ("flags_differ", "launch flags differ"),
            ("dir_not_allowed", "directory is outside the trust rule"),
            ("launch_unreadable", "launch command is unavailable"),
            ("config_incomplete", "server configuration is incomplete"),
            ("unknown_reason", "server did not trust the record"),
        ] {
            let records: ResumeRecords = serde_json::from_value(json!({
                "records": [{"chosen":true,"untrusted_reason":reason}]
            }))?;
            let summary = records.summary(None).context("untrusted resume status")?;
            assert_eq!(
                summary.status_label(),
                format!("Not eligible: {message}"),
                "{reason}"
            );
        }
        Ok(())
    }

    #[test]
    fn resume_status_distinguishes_rejected_reports_from_untrusted_records() -> anyhow::Result<()> {
        for (event, message) in [
            (
                json!({"reason":"rejected"}),
                "Not eligible: server rejected the resume report",
            ),
            (
                json!({"reason":"report","records":[{"chosen":true}]}),
                "Not eligible: server did not trust the record",
            ),
        ] {
            let change: ResumeChange = serde_json::from_value(event)?;
            let summary = change.summary().context("resume report status")?;
            assert_eq!(summary.status_label(), message);
        }
        Ok(())
    }

    #[test]
    fn resume_summary_only_displays_valid_program_names() -> serde_json::Result<()> {
        let max_length = "a".repeat(128);
        let too_long = "a".repeat(129);
        for (name, expected) in [
            ("", None),
            ("agent\x1b[31m", None),
            (too_long.as_str(), None),
            (max_length.as_str(), Some(max_length.as_str())),
        ] {
            let records: ResumeRecords = serde_json::from_value(json!({
                "records": [{"program":name,"chosen":true,"trusted":true}]
            }))?;
            let displayed = records.summary(None).and_then(|summary| summary.program);
            assert_eq!(displayed.as_deref(), expected);
        }
        Ok(())
    }

    #[test]
    fn null_and_absent_resume_fields_update_status() -> serde_json::Result<()> {
        for value in [json!({}), json!({"records":null,"reason":null})] {
            assert!(
                serde_json::from_value::<ResumeChange>(value)?
                    .summary()
                    .is_none()
            );
        }
        let report: ResumeChange = serde_json::from_value(json!({
            "records": [{"program":null,"chosen":true,"trusted":true}]
        }))?;
        let summary = report.summary().expect("resume status");
        assert!(summary.ready);
        assert_eq!(summary.program, None);
        assert_eq!(summary.last_event, Some(ProgramResumeEvent::Other));
        Ok(())
    }
}
