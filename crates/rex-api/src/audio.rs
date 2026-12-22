//! Server audio devices and their real-time PCM streams.

use crate::{Result, connection::call_block_method, rpc::request_value};
use crate::{
    connection::{
        Socket, control_socket_with_revision, data_handshake, next_message, ownership_args,
        request_with_events, ticket_hello,
    },
    error::{Context, bail, ensure},
};
use futures_util::SinkExt;
use serde::Deserialize;
use serde_json::json;
use std::path::Path;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;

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

async fn connect_audio(
    path: &Path,
    session: &str,
    block: &str,
    protocol: &'static str,
) -> Result<(Socket, Socket)> {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let (mut control, _) = control_socket_with_revision(path, "cli", "rexorz-audio").await?;
        request_with_events(
            &mut control,
            "attach",
            "session.attach",
            json!({"session_id":session}),
            |_| {},
        )
        .await?;
        request_with_events(
            &mut control,
            "own",
            "session.own_block",
            ownership_args(session, block),
            |_| {},
        )
        .await?;
        let (_, reply) = request_with_events(
            &mut control,
            "audio",
            "data.connect",
            json!({
                "session_id":session,"block_id":block,"data_ref_id":"audio","subprotocol":protocol
            }),
            |_| {},
        )
        .await?;
        let (data, _) = data_handshake(path, protocol, ticket_hello(&reply["ticket"])?).await?;
        Ok((control, data))
    })
    .await
    .context("Timed out connecting to the Rex audio device")?
}

/// Forward signed little-endian 16 kHz mono PCM until disconnected or cancelled.
pub async fn send_microphone(
    path: &Path,
    session: &str,
    block: &str,
    mut input: impl AsyncRead + Unpin,
) -> Result<()> {
    let (mut control, mut data) =
        connect_audio(path, session, block, "rex.data.audio.microphone.pcm16k.v1").await?;
    // Each packet carries 20 ms. Retain partial reads across control events.
    let mut frame = [0u8; 640];
    let mut filled = 0;
    loop {
        tokio::select! {
            message = next_message(&mut control) => ensure!(message?.is_some(), "Rex audio session ended"),
            message = next_message(&mut data) => ensure!(message?.is_some(), "Rex microphone disconnected"),
            count = input.read(&mut frame[filled..]) => {
                let count = count?;
                ensure!(count > 0, "Local microphone stopped");
                filled += count;
                if filled == frame.len() {
                    data.send(Message::Binary(frame.to_vec().into())).await?;
                    filled = 0;
                }
            }
        }
    }
}

/// Write Rex Speaker audio as signed little-endian 48 kHz stereo PCM.
pub async fn receive_speaker(
    path: &Path,
    session: &str,
    block: &str,
    mut output: impl AsyncWrite + Unpin,
) -> Result<()> {
    let (mut control, mut data) = connect_audio(
        path,
        session,
        block,
        "rex.data.audio.speaker.pcm48k.stereo.v1",
    )
    .await?;
    loop {
        tokio::select! {
            message = next_message(&mut control) => ensure!(message?.is_some(), "Rex audio session ended"),
            message = next_message(&mut data) => {
                let Some(Message::Binary(samples)) = message? else {
                    bail!("Rex speaker disconnected");
                };
                ensure!(samples.len().is_multiple_of(4), "Incomplete Rex stereo sample");
                output.write_all(&samples).await?;
            }
        }
    }
}
