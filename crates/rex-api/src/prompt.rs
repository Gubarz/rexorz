//! Prompts and action requests raised by Rex.
use crate::Result;
use crate::error::Context;
use serde::{Deserialize, de::Error};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct PromptRequest {
    pub call_id: String,
    pub action: String,
    pub title: String,
    pub placeholder: Option<String>,
    pub confirm: Option<String>,
    pub kind: PromptKind,
    pub timeout_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PromptKind {
    Input {
        #[serde(default)]
        value: String,
    },
    Pick {
        #[serde(default, deserialize_with = "items_or_empty")]
        items: Vec<PromptItem>,
        #[serde(default)]
        multiple: bool,
        #[serde(default)]
        allow_other: bool,
        #[serde(default)]
        value: String,
    },
}

fn items_or_empty<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<PromptItem>, D::Error> {
    Ok(Option::<Vec<_>>::deserialize(d)?.unwrap_or_default())
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct PromptItem {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub detail: Option<String>,
    pub icon: Option<String>,
    #[serde(default)]
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PromptAnswer {
    Text(String),
    Ids(Vec<String>),
    Cancel,
}

impl PromptAnswer {
    pub(crate) fn payload(self) -> Value {
        match self {
            Self::Text(text) => json!({"text":text}),
            Self::Ids(ids) => json!({"ids":ids}),
            Self::Cancel => json!({"cancelled":true}),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PromptEvent {
    Requested(PromptRequest),
    Ended { call_id: String, reason: String },
    Error { call_id: String, message: String },
}

impl PromptRequest {
    pub(crate) fn parse(payload: &Value, call_id: &str) -> Result<Self> {
        let prompt = &payload["prompt"];
        Ok(Self {
            call_id: call_id.into(),
            action: payload["action"].as_str().unwrap_or_default().into(),
            title: prompt["title"]
                .as_str()
                .context("missing prompt title")?
                .into(),
            placeholder: prompt["placeholder"].as_str().map(str::to_owned),
            confirm: prompt["confirm"].as_str().map(str::to_owned),
            kind: serde_json::from_value(prompt.clone())?,
            timeout_ms: payload["timeout_ms"]
                .as_u64()
                .context("missing prompt timeout")?,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Principal {
    UnixPeer { uid: u64 },
    Other,
}

#[derive(Clone, Debug)]
pub struct Requester {
    pub principal: Principal,
}

impl<'de> Deserialize<'de> for Requester {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let requester = serde_json::Map::deserialize(d)?;
        let principal = requester
            .get("principal")
            .ok_or_else(|| D::Error::missing_field("principal"))?;
        let principal = match (
            principal["kind"].as_str(),
            principal["transport"].as_str(),
            principal["uid"].as_u64(),
        ) {
            (Some("peer"), Some("unix"), Some(uid)) => Principal::UnixPeer { uid },
            _ => Principal::Other,
        };
        Ok(Self { principal })
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct PerformRequest {
    pub requester: Requester,
    pub call_id: String,
    pub action: String,
    #[serde(default)]
    pub args: Value,
    #[serde(default)]
    pub origin: String,
    pub session_id: Option<String>,
    pub block_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{PerformRequest, Principal};
    use serde_json::{from_value, json};

    #[test]
    fn only_named_unix_peer_credentials_identify_the_requester() -> serde_json::Result<()> {
        let decode = |requester| {
            from_value::<PerformRequest>(json!({
                "requester":requester, "call_id":"call", "action":"pane.split", "origin":"key"
            }))
        };
        let peer = json!({"kind":"peer", "transport":"unix", "uid":1000});
        let request = decode(json!({"principal":peer, "label":"untrusted"}))?;
        assert_eq!(
            request.requester.principal,
            Principal::UnixPeer { uid: 1000 }
        );
        for principal in [
            json!(null),
            json!({}),
            json!(["peer", "unix", 1000]),
            json!({"kind":"other","transport":"unix","uid":1000}),
            json!({"kind":"peer","transport":"tcp","uid":1000}),
            json!({"kind":"peer","transport":"unix","uid":"1000"}),
            json!({"kind":"peer","transport":"unix","uid":-1}),
            json!({"kind":"peer","transport":"unix","uid":1000.0}),
            json!({"kind":"peer","transport":"unix","secret":"private"}),
        ] {
            let request = decode(json!({"principal":principal}))?;
            assert_eq!(request.requester.principal, Principal::Other);
            assert!(!format!("{:?}", request.requester).contains("private"));
        }
        assert!(decode(json!([peer])).is_err());
        assert!(decode(json!({})).is_err());
        Ok(())
    }
}
