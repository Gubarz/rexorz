//! Prompts and action requests raised by Rex.
use crate::Result;
use crate::error::Context;
use serde::Deserialize;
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

#[derive(Clone, Debug, Deserialize)]
pub struct Requester {
    pub principal: Value,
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
