use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct DevicePolicy {
    pub managed: bool,
    pub managed_by: Option<String>,
    pub minimum_version: Option<String>,
    #[serde(default)]
    pub untrusted: bool,
    pub remote_access: PolicyDecision,
    pub tailscale: PolicyDecision,
    pub network_plugins: Option<PolicyDecision>,
    pub server: Option<AppliedPolicy>,
    pub anonymous: PolicyDecision,
    pub pairing: PolicyDecision,
    pub websocket_origins: WebsocketOrigins,
    pub stores: Option<Vec<PolicyStore>>,
    pub warnings: Option<Vec<String>>,
    pub disabled: Option<Vec<PolicyItem>>,
    pub restart_required: Option<Vec<PolicyItem>>,
}

#[derive(Debug, Deserialize)]
pub struct AppliedPolicy {
    pub running: bool,
    pub applies_policy: Option<bool>,
    pub problems: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct PolicyDecision {
    pub allowed: bool,
    pub cause: Option<String>,
    pub key: Option<String>,
    pub store: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct WebsocketOrigins {
    pub any: bool,
    pub patterns: Option<Vec<String>>,
    pub cause: Option<String>,
    pub store: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PolicyStore {
    pub kind: String,
    pub location: Option<String>,
    pub state: String,
    pub scope: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PolicyItem {
    pub setting: String,
    pub name: String,
    pub source: Option<String>,
    pub cause: Option<String>,
    pub key: Option<String>,
    pub store: Option<String>,
    pub reason: Option<String>,
}
