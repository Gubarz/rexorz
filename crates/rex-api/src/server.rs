//! Server status and Tailscale control.

use crate::Result;
use crate::error::{Context, ensure};
use crate::{connection::revision, rpc::request_value};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

mod device_policy;
pub use device_policy::{DevicePolicy, PolicyDecision, PolicyItem, PolicyStore, WebsocketOrigins};

#[derive(Default)]
enum ReportedRevision {
    #[default]
    Unknown,
    Unversioned,
    Advertised(u64),
}

#[derive(Default)]
pub struct ServerStatus {
    revision: ReportedRevision,
    pub pid: Option<u64>,
    pub started_at: Option<String>,
    pub pairing_available: bool,
    pub plugins: Vec<ServerPlugin>,
    pub network_plugins: Vec<NetworkPlugin>,
    pub tailscale: TailscaleStatus,
    pub device_policy: Option<DevicePolicy>,
}

#[derive(Deserialize)]
pub struct ServerPlugin {
    pub name: String,
    pub version: Option<String>,
    pub pid: Option<u64>,
    #[serde(default)]
    pub restarts: u64,
    #[serde(default)]
    pub update_pending: bool,
    pub creators: Option<Vec<String>>,
    pub availability: Option<PluginAvailability>,
    pub last_error: Option<PluginError>,
}

#[derive(Deserialize)]
pub struct PluginAvailability {
    pub state: String,
    pub reason: String,
    pub message: Option<String>,
    pub retry_at: Option<String>,
}

#[derive(Deserialize)]
pub struct PluginError {
    pub message: String,
    pub plugin_message: Option<String>,
    pub at: Option<String>,
}

#[derive(Deserialize)]
pub struct NetworkPlugin {
    pub network: String,
    pub state: String,
    pub address: Option<String>,
    pub auth_url: Option<String>,
    pub error: Option<String>,
}

impl ServerStatus {
    fn from_json(status: &Value) -> Self {
        let revision = match status.as_object().map(|object| object.get("api_revision")) {
            Some(Some(value)) => value
                .as_u64()
                .map_or(ReportedRevision::Unknown, ReportedRevision::Advertised),
            Some(None) => ReportedRevision::Unversioned,
            None => ReportedRevision::Unknown,
        };
        Self {
            revision,
            pid: status["pid"].as_u64(),
            started_at: text(&status["started_at"]),
            plugins: status["plugins"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| ServerPlugin::deserialize(item).ok())
                .collect(),
            network_plugins: status["network_plugins"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| NetworkPlugin::deserialize(item).ok())
                .collect(),
            pairing_available: status.get("pairing").is_some(),
            tailscale: TailscaleStatus::from_json(&status["tailscale"]),
            device_policy: status
                .get("device_policy")
                .and_then(|report| DevicePolicy::deserialize(report).ok()),
        }
    }

    pub fn api_revision(&self) -> Option<u64> {
        match self.revision {
            ReportedRevision::Advertised(revision) => Some(revision),
            ReportedRevision::Unknown | ReportedRevision::Unversioned => None,
        }
    }

    pub fn resume_rules_support(&self) -> Option<bool> {
        match self.revision {
            ReportedRevision::Advertised(rev) => Some(rev >= revision::PROGRAM_RESUME),
            ReportedRevision::Unversioned => Some(false),
            ReportedRevision::Unknown => None,
        }
    }

    pub fn supports_resume_rules(&self) -> bool {
        self.resume_rules_support() == Some(true)
    }

    pub fn supports_tailscale_outbound(&self) -> bool {
        self.api_revision().unwrap_or_default() >= revision::TAILSCALE_OUTBOUND
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TailscaleState {
    #[default]
    Unavailable,
    Disabled,
    NeedsLogin,
    NeedsMachineApproval,
    Running,
    Starting,
}

#[derive(Default)]
pub struct TailscaleStatus {
    pub state: TailscaleState,
    pub allow_tailnet_members: bool,
    pub outbound: bool,
    pub dns_name: Option<String>,
    pub tags: Vec<String>,
    pub control_url: Option<String>,
    pub auth_url: Option<String>,
    pub error: Option<String>,
    https_available: bool,
    https_url: Option<String>,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

impl TailscaleStatus {
    fn from_json(status: &Value) -> Self {
        let state = match status["state"].as_str() {
            None | Some("") => TailscaleState::Unavailable,
            Some("disabled") => TailscaleState::Disabled,
            Some("needs_login") => TailscaleState::NeedsLogin,
            Some("needs_machine_approval") => TailscaleState::NeedsMachineApproval,
            Some("running") => TailscaleState::Running,
            Some(_) => TailscaleState::Starting,
        };
        Self {
            state,
            allow_tailnet_members: status["allow_tailnet_members"].as_bool().unwrap_or(false),
            outbound: status["outbound"].as_bool().unwrap_or(false),
            dns_name: text(&status["dns_name"]),
            tags: status["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(text)
                .collect(),
            control_url: text(&status["control_url"]),
            auth_url: text(&status["auth_url"]),
            error: text(&status["error"]),
            https_available: status["https"]["state"] == "available",
            https_url: text(&status["https"]["url"]),
        }
    }

    /// The sign-in URL authenticates the server itself and must never be shared as a remote address.
    pub fn address(&self) -> Result<&str> {
        ensure!(
            self.state == TailscaleState::Running,
            "Enable Tailscale on this Rex server and finish signing in to get its remote address."
        );
        ensure!(
            self.https_available,
            "Waiting for the Rex server's HTTPS certificate."
        );
        let url = self
            .https_url
            .as_deref()
            .context("The Rex server has no HTTPS address yet.")?;
        let authority = url
            .strip_prefix("https://")
            .context("Invalid Rex Tailscale address")?
            .trim_end_matches('/');
        ensure!(
            !authority.is_empty()
                && authority
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-:[]".contains(&c)),
            "Invalid Rex Tailscale address"
        );
        Ok(url)
    }
}

#[derive(Default, Serialize)]
pub struct TailscaleOptions {
    pub allow_tailnet_members: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outbound: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hostname: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub advertise_tags: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub control_url: String,
}

pub enum TailscaleAction {
    Enable(TailscaleOptions),
    Disable,
    Rename { hostname: String },
    Login,
    Logout,
}

pub async fn server_status(socket: &Path) -> Result<ServerStatus> {
    let reply = request_value(socket, "rex-api", "server.status", None, json!({})).await?;
    Ok(ServerStatus::from_json(&reply))
}

pub async fn restart_plugin(socket: &Path, name: &str) -> Result<()> {
    request_value(
        socket,
        "rex-api",
        "server.plugin_restart",
        None,
        json!({"name": name}),
    )
    .await?;
    Ok(())
}

pub async fn tailscale_action(socket: &Path, action: TailscaleAction) -> Result<TailscaleStatus> {
    let (method, args) = match action {
        TailscaleAction::Enable(options) => {
            ("server.tailscale.enable", serde_json::to_value(options)?)
        }
        TailscaleAction::Disable => ("server.tailscale.disable", json!({})),
        TailscaleAction::Rename { hostname } => {
            ("server.tailscale.rename", json!({ "hostname": hostname }))
        }
        TailscaleAction::Logout => ("server.tailscale.logout", json!({})),
        TailscaleAction::Login => ("server.tailscale.login", json!({})),
    };
    let reply = request_value(socket, "rex-api", method, None, args).await?;
    Ok(TailscaleStatus::from_json(&reply["tailscale"]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_plugins_report_runtime_and_failures_separately_from_networks() {
        assert!(ServerStatus::from_json(&json!({})).plugins.is_empty());
        let status = ServerStatus::from_json(&json!({"plugins":[
            {"name":"notes","version":"1.2","pid":43,"creators":["note"],"update_pending":true},
            {"name":"fixture","availability":{"state":"unavailable","reason":"plugin_crashed",
                "retry_at":"2026-12-22T03:42:19Z"},"restarts":1,"creators":null,
                "last_error":{"message":"the plugin crashed (exit status 1)","plugin_message":"bad config"}}
        ]}));
        assert!(status.network_plugins.is_empty());
        let running = &status.plugins[0];
        assert_eq!(running.pid, Some(43));
        assert!(running.update_pending);
        assert_eq!(running.restarts, 0);
        assert!(running.availability.is_none());
        let failed = &status.plugins[1];
        assert_eq!(failed.restarts, 1);
        assert_eq!(
            failed.availability.as_ref().unwrap().retry_at.as_deref(),
            Some("2026-12-22T03:42:19Z")
        );
        assert_eq!(
            failed
                .last_error
                .as_ref()
                .unwrap()
                .plugin_message
                .as_deref(),
            Some("bad config")
        );
    }

    #[test]
    fn server_status_preserves_missing_and_invalid_revisions() {
        let unversioned = ServerStatus::from_json(&json!({}));
        assert_eq!(unversioned.api_revision(), None);
        assert_eq!(unversioned.resume_rules_support(), Some(false));
        assert!(!unversioned.supports_tailscale_outbound());
        assert_eq!(
            ServerStatus::from_json(&Value::Null).resume_rules_support(),
            None
        );
        for invalid in [json!(null), json!("24"), json!(-1), json!(24.5)] {
            let status = ServerStatus::from_json(&json!({"api_revision": invalid}));
            assert_eq!(status.api_revision(), None);
            assert_eq!(status.resume_rules_support(), None);
            assert!(!status.supports_tailscale_outbound());
        }
        for (revision, resume, outbound) in [
            (23, false, false),
            (24, true, false),
            (31, true, false),
            (32, true, true),
            (41, true, true),
        ] {
            let status = ServerStatus::from_json(&json!({"api_revision": revision}));
            assert_eq!(status.api_revision(), Some(revision));
            assert_eq!(status.supports_resume_rules(), resume);
            assert_eq!(status.supports_tailscale_outbound(), outbound);
        }
    }

    #[test]
    fn reads_the_running_servers_device_policy() -> Result<()> {
        let status = ServerStatus::from_json(&json!({
            "api_revision": 41,
            "device_policy": {
                "managed": true,
                "managed_by": "Example IT",
                "remote_access": {"allowed": true},
                "tailscale": {"allowed": false, "cause": "key", "key": "allow_tailscale"},
                "anonymous": {"allowed": true},
                "pairing": {"allowed": true},
                "websocket_origins": {"any": false, "patterns": null},
                "warnings": null,
                "disabled": null,
                "restart_required": [
                    {"setting": "allow_tailscale", "name": "--tailscale"}
                ]
            }
        }));
        let policy = status.device_policy.context("device policy")?;
        assert_eq!(policy.managed_by.as_deref(), Some("Example IT"));
        assert!(!policy.tailscale.allowed);
        assert!(policy.websocket_origins.patterns.is_none());
        assert_eq!(
            policy.restart_required.context("pending policy change")?[0].name,
            "--tailscale"
        );
        assert!(
            ServerStatus::from_json(&json!({"api_revision": 31}))
                .device_policy
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn shares_only_the_ready_servers_https_address() -> Result<()> {
        let mut tailscale = json!({
            "state":"needs_login",
            "auth_url":"https://login.example/secret",
            "https":{"state":"pending"}
        });
        assert!(TailscaleStatus::from_json(&tailscale).address().is_err());
        tailscale["state"] = json!("running");
        assert!(TailscaleStatus::from_json(&tailscale).address().is_err());
        tailscale["https"] = json!({"state":"available","url":"https://rex.example.ts.net"});
        assert_eq!(
            TailscaleStatus::from_json(&tailscale).address()?,
            "https://rex.example.ts.net"
        );
        tailscale["https"]["url"] = json!("https://rex.example/?token=private");
        assert!(TailscaleStatus::from_json(&tailscale).address().is_err());
        Ok(())
    }

    #[test]
    fn tailscale_enable_omits_unset_options_and_sends_explicit_false() -> Result<()> {
        assert_eq!(
            serde_json::to_value(TailscaleOptions::default())?,
            json!({"allow_tailnet_members":false})
        );
        let options = TailscaleOptions {
            allow_tailnet_members: true,
            outbound: Some(false),
            hostname: "rex".into(),
            advertise_tags: vec!["tag:rex".into()],
            control_url: "https://control.example".into(),
        };
        assert_eq!(
            serde_json::to_value(options)?,
            json!({
                "allow_tailnet_members":true,
                "outbound":false,
                "hostname":"rex",
                "advertise_tags":["tag:rex"],
                "control_url":"https://control.example"
            })
        );
        Ok(())
    }
}
