use super::{Colors, Settings, SettingsRows};
use anyhow::{Context, Result, bail};
use gpui::{ParentElement, Styled, div, px, relative, rgb};
use rex_api::server::DevicePolicy;
use std::process::Stdio;

pub(super) fn read(socket: &std::path::Path) -> Result<Option<DevicePolicy>> {
    let output = rex_client::server_install::command()?
        .args(["--autostart=false", "-S"])
        .arg(socket)
        .args(["server", "device-policy", "--check", "--json"])
        .stdin(Stdio::null())
        .output()
        .context("Run the Rex CLI to read the device policy")?;
    from_output(output.status.code(), &output.stdout, &output.stderr)
}

fn from_output(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Result<Option<DevicePolicy>> {
    let stderr = String::from_utf8_lossy(stderr);
    let diagnostic = stderr.lines().next().unwrap_or_default();
    match code {
        Some(0 | 1) if !stdout.is_empty() => {
            let mut policy: DevicePolicy =
                serde_json::from_slice(stdout).context("Read the Rex device policy report")?;
            policy.untrusted |= code == Some(1) && policy.server.is_none();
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

pub(super) fn rows(policy: &DevicePolicy, c: Colors) -> SettingsRows {
    let summary = match (
        policy.untrusted,
        policy.managed,
        policy.managed_by.as_deref(),
    ) {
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
    if let Some(server) = &policy.server {
        let status = if !server.running {
            "Server offline"
        } else if server.applies_policy == Some(true) {
            "Applied"
        } else {
            "Needs attention"
        };
        rows = rows.child(Settings::value_row(
            "Running Server",
            Settings::muted(status, c),
        ));
        for problem in server.problems.iter().flatten() {
            rows = rows.child(Settings::value_row(
                "Server Problem",
                Settings::muted(problem, c),
            ));
        }
    }
    if let Some(version) = &policy.minimum_version {
        rows = rows.child(Settings::value_row(
            "Minimum Rex Version",
            Settings::muted(version, c),
        ));
    }
    if !policy.managed
        && !policy.untrusted
        && policy.disabled.as_deref().unwrap_or_default().is_empty()
    {
        return rows;
    }

    let mut decisions = vec![
        ("Remote Access", &policy.remote_access),
        ("Tailscale", &policy.tailscale),
        ("Plain TCP Listeners", &policy.anonymous),
        ("Device Pairing", &policy.pairing),
    ];
    if let Some(decision) = &policy.network_plugins {
        decisions.push(("Network Plugins", decision));
    }
    for &(label, decision) in &decisions {
        let value = if decision.allowed {
            "Allowed"
        } else if label == "Network Plugins" && decision.reason.as_deref().is_none_or(str::is_empty)
        {
            "Unknown"
        } else {
            "Locked"
        };
        rows = rows.child(Settings::value_row(label, Settings::muted(value, c)));
    }
    let patterns = policy
        .websocket_origins
        .patterns
        .as_deref()
        .unwrap_or_default();
    let origins = if policy.websocket_origins.any {
        "Any Origin".to_owned()
    } else if patterns.is_empty() {
        "None".to_owned()
    } else {
        patterns.join(", ")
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
        .chain(policy.websocket_origins.reason.as_deref())
        .chain(policy.warnings.iter().flatten().map(String::as_str))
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
    for (label, items) in [
        ("Disabled at Startup", &policy.disabled),
        ("Server Restart Required", &policy.restart_required),
    ] {
        for item in items.iter().flatten() {
            let value = item.reason.as_ref().map_or_else(
                || item.name.clone(),
                |reason| format!("{} · {reason}", item.name),
            );
            rows = rows.child(Settings::value_row(label, Settings::muted(&value, c)));
        }
    }
    rows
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
        let policy = from_output(Some(1), report, b"the policy file is untrusted")?
            .context("expected the policy report")?;
        assert!(policy.untrusted);
        assert!(!policy.tailscale.allowed);
        assert!(!policy.pairing.allowed);
        assert!(policy.remote_access.reason.is_some());
        Ok(())
    }

    #[test]
    fn older_clis_and_failed_policy_reads_are_distinct() -> Result<()> {
        assert!(from_output(Some(2), b"", b"Error: unknown flag: --json")?.is_none());
        assert!(from_output(Some(1), b"", b"some other error").is_err());
        Ok(())
    }
}
