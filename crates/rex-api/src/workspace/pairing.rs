use crate::Result;
use crate::error::{Context, ensure};
use crate::rpc::request_value;
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PairingState {
    Off,
    On,
    #[serde(other)]
    Starting,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct PairingStatus {
    pub state: PairingState,
    pub error: Option<String>,
    pub open_until: Option<String>,
    pub request: Option<PairingRequest>,
    #[serde(default, deserialize_with = "super::null_vec")]
    pub devices: Vec<PairedDevice>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct PairingRequest {
    pub device_id: String,
    pub name: Option<String>,
    pub code: String,
    pub requested_at: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct PairedDevice {
    pub id: String,
    pub name: Option<String>,
    pub paired_at: Option<String>,
    #[serde(default)]
    pub connected: bool,
}

pub enum PairingAction {
    Open(Option<String>),
    Close,
    Confirm(String),
    Reject(String),
    Remove(String),
}

// Pairing links contain one-time tokens and must not be logged or persisted.
#[derive(Deserialize)]
pub struct PairingUpdate {
    pub pairing: PairingStatus,
    pub link: Option<String>,
}

pub async fn status(socket: &Path) -> Result<Option<PairingStatus>> {
    #[derive(Deserialize)]
    struct Status {
        pairing: Option<PairingStatus>,
    }
    let response = request_value(socket, "rex-api", "server.status", None, json!({})).await?;
    let status: Status = serde_json::from_value(response).context("invalid Rex pairing status")?;
    Ok(status.pairing)
}

pub async fn perform(socket: &Path, action: PairingAction) -> Result<PairingUpdate> {
    let (method, args) = match action {
        PairingAction::Open(name) => (
            "server.pairing.open",
            name.map_or_else(|| json!({}), |name| json!({"name": name})),
        ),
        PairingAction::Close => ("server.pairing.close", json!({})),
        PairingAction::Confirm(id) => ("server.pairing.confirm", json!({"device_id": id})),
        PairingAction::Reject(id) => ("server.pairing.reject", json!({"device_id": id})),
        PairingAction::Remove(id) => ("server.pairing.remove", json!({"device_id": id})),
    };
    let response = request_value(socket, "rex-api", method, None, args).await?;
    let update: PairingUpdate =
        serde_json::from_value(response).context("invalid Rex pairing response")?;
    if method == "server.pairing.open" {
        ensure!(
            update.link.as_ref().is_some_and(|link| !link.is_empty()),
            "Rex did not return a pairing link"
        );
    }
    Ok(update)
}
