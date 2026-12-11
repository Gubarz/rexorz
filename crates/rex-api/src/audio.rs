//! Status of server-side microphone and speaker blocks.

use crate::{Result, connection::call_block_method};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

#[derive(Debug, Deserialize)]
pub struct AudioStatus {
    pub flavor: AudioFlavor,
    pub ready: bool,
    pub backend: String,
    pub device: Option<String>,
    pub listening: bool,
    #[serde(default)]
    pub playing: bool,
    pub source: Option<AudioSource>,
    pub problems: Option<Vec<AudioProblem>>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioFlavor {
    Microphone,
    Speaker,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Deserialize)]
pub struct AudioSource {
    pub client_id: String,
    pub streaming: bool,
}

#[derive(Debug, Deserialize)]
pub struct AudioProblem {
    pub code: String,
    pub message: String,
}

pub async fn audio_status(path: &Path, session: &str, block: &str) -> Result<AudioStatus> {
    call_block_method(
        path,
        session,
        block,
        "com.superlogical.audio.status",
        json!({}),
    )
    .await
}
