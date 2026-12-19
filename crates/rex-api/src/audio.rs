//! Status of server-side microphone and speaker blocks.

use crate::{Result, connection::call_block_method, rpc::request_value};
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

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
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

impl AudioFlavor {
    pub fn name(self) -> Option<&'static str> {
        match self {
            Self::Microphone => Some("com.superlogical.audio.microphone"),
            Self::Speaker => Some("com.superlogical.audio.speaker"),
            Self::Unknown => None,
        }
    }
}

pub struct SessionAudioDevice {
    pub block_id: String,
    pub flavor: AudioFlavor,
    pub status: Result<AudioStatus>,
}

pub async fn session_devices(path: &Path, session: &str) -> Result<Vec<SessionAudioDevice>> {
    #[derive(Deserialize)]
    struct ListedBlock {
        block_id: String,
        flavor: Option<String>,
        host: Option<String>,
    }
    #[derive(Deserialize)]
    struct BlockList {
        blocks: Option<Vec<ListedBlock>>,
    }
    let list = request_value(
        path,
        "rexorz-audio",
        "session.list_blocks",
        Some(session),
        json!({}),
    )
    .await?;
    let list: BlockList = serde_json::from_value(list)?;
    let mut devices = Vec::new();
    for block in list
        .blocks
        .into_iter()
        .flatten()
        .filter(|block| block.host.is_none())
    {
        let Some(flavor) = [AudioFlavor::Microphone, AudioFlavor::Speaker]
            .into_iter()
            .find(|flavor| flavor.name() == block.flavor.as_deref())
        else {
            continue;
        };
        devices.push(SessionAudioDevice {
            status: audio_status(path, session, &block.block_id).await,
            block_id: block.block_id,
            flavor,
        });
    }
    Ok(devices)
}

pub async fn add_device(path: &Path, session: &str, flavor: AudioFlavor) -> Result<()> {
    let name = flavor
        .name()
        .ok_or_else(|| crate::ApiError::Protocol("Unknown Rex audio flavor".into()))?;
    request_value(
        path,
        "rexorz-audio",
        "session.new_block",
        Some(session),
        json!({"flavor":name}),
    )
    .await?;
    Ok(())
}

pub async fn remove_device(path: &Path, session: &str, block: &str) -> Result<()> {
    request_value(
        path,
        "rexorz-audio",
        "block.close",
        Some(session),
        json!({"block_id":block}),
    )
    .await?;
    Ok(())
}
