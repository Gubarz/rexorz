use super::{Colors, Settings, SettingsRows};
use anyhow::{Context, Result, bail};
use gpui::{ParentElement, Styled, div, px, relative, rgb};
use serde::Deserialize;
use std::process::Stdio;

#[derive(Deserialize)]
pub(super) struct DevicePolicy {
    managed: bool,
    managed_by: Option<String>,
    remote_access: Decision,
    tailscale: Decision,
    anonymous: Decision,
    pairing: Decision,
    websocket_origins: WebsocketOrigins,
    warnings: Vec<String>,
    #[serde(skip)]
    untrusted: bool,
}

#[derive(Deserialize)]
struct Decision {
    allowed: bool,
    reason: Option<String>,
}

#[derive(Deserialize)]
struct WebsocketOrigins {
    any: bool,
    #[serde(default)]
    patterns: Vec<String>,
    reason: Option<String>,
}

impl DevicePolicy {
    pub(super) fn read() -> Result<Option<Self>> {
        let output = rex_client::server_install::command()?
            .args(["--autostart=false", "server", "device-policy", "--json"])
            .stdin(Stdio::null())
            .output()
            .context("Run the Rex CLI to read the device policy")?;
        Self::from_output(output.status.code(), &output.stdout, &output.stderr)
    }

    fn from_output(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Result<Option<Self>> {
        let stderr = String::from_utf8_lossy(stderr);
        let diagnostic = stderr.lines().next().unwrap_or_default();
        match code {
            Some(0 | 1) if !stdout.is_empty() => {
                let mut policy: Self =
                    serde_json::from_slice(stdout).context("Read the Rex device policy report")?;
                policy.untrusted = code == Some(1);
                Ok(Some(policy))
            }
            Some(2)
                if diagnostic.contains("unknown flag: --json")
                    || diagnostic.contains("unknown command \"device-policy\"") =>
            {
                Ok(None)
            }
            _ if diagnostic.is_empty() => {
                bail!("The Rex CLI did not return a device policy report")
            }
            _ => bail!("Could not read the Rex device policy. {diagnostic}"),
        }
    }

    pub(super) fn rows(&self, c: Colors) -> SettingsRows {
        let summary = match (self.untrusted, self.managed, self.managed_by.as_deref()) {
            (true, _, _) => "Untrusted policy".to_owned(),
            (_, false, _) => "No policy configured".to_owned(),
            (_, true, Some(owner)) => format!("Managed by {owner}"),
            (_, true, None) => "Managed".to_owned(),
        };
        let mut rows = Settings::list_group(c).child(Settings::value_row(
            "Policy Status",
            div()
                .max_w(relative(0.60))
                .text_color(rgb(c.muted))
                .child(summary),
        ));
        if !self.managed && !self.untrusted {
            return rows;
        }

        let decisions = [
            ("Remote Access", &self.remote_access),
            ("Tailscale", &self.tailscale),
            ("Plain TCP Listeners", &self.anonymous),
            ("Device Pairing", &self.pairing),
        ];
        for (label, decision) in decisions {
            let value = if decision.allowed {
                "Allowed"
            } else {
                "Locked"
            };
            rows = rows.child(Settings::value_row(label, Settings::muted(value, c)));
        }
        let origins = if self.websocket_origins.any {
            "Any Origin".to_owned()
        } else if self.websocket_origins.patterns.is_empty() {
            "None".to_owned()
        } else {
            self.websocket_origins.patterns.join(", ")
        };
        rows = rows.child(Settings::value_row(
            "WebSocket Origins",
            div()
                .max_w(relative(0.60))
                .text_color(rgb(c.muted))
                .child(origins),
        ));
        let mut details = Vec::new();
        for reason in decisions
            .iter()
            .filter_map(|(_, decision)| decision.reason.as_deref())
            .chain(self.websocket_origins.reason.as_deref())
            .chain(self.warnings.iter().map(String::as_str))
        {
            if !details.contains(&reason) {
                details.push(reason);
            }
        }
        if !details.is_empty() {
            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(14.))
                    .text_color(rgb(c.muted))
                    .children(
                        details
                            .into_iter()
                            .map(|reason| div().child(reason.to_owned())),
                    ),
            );
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_untrusted_policy_is_a_report_even_when_rex_exits_with_status_one() -> Result<()> {
        let report = br#"{
            "managed": true,
            "remote_access": {"allowed": false, "reason": "the policy file is untrusted"},
            "tailscale": {"allowed": false},
            "anonymous": {"allowed": false},
            "pairing": {"allowed": false},
            "websocket_origins": {"any": false, "patterns": []},
            "warnings": []
        }"#;
        let policy = DevicePolicy::from_output(Some(1), report, b"the policy file is untrusted")?
            .context("expected the policy report")?;
        assert!(policy.untrusted);
        assert!(!policy.tailscale.allowed);
        assert!(!policy.pairing.allowed);
        assert!(policy.remote_access.reason.is_some());
        Ok(())
    }

    #[test]
    fn older_clis_and_failed_policy_reads_are_distinct() -> Result<()> {
        assert!(DevicePolicy::from_output(Some(2), b"", b"Error: unknown flag: --json")?.is_none());
        assert!(DevicePolicy::from_output(Some(1), b"", b"some other error").is_err());
        Ok(())
    }
}
