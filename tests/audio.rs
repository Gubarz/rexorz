#![cfg(unix)]

#[path = "common/control.rs"]
mod control;

use anyhow::{Context, Result};
use control::Message;
use futures_util::{SinkExt, StreamExt};
use rex_api::audio;
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, net::UnixListener};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        handshake::server::{Request, Response},
        http::header::SEC_WEBSOCKET_PROTOCOL,
    },
};

async fn exchange(listener: UnixListener, microphone: bool) -> Result<()> {
    let mut control = control::accept(listener.accept().await?.0, 64).await?;
    let protocol = if microphone {
        "rex.data.audio.microphone.pcm16k.v1"
    } else {
        "rex.data.audio.speaker.pcm48k.stereo.v1"
    };
    for (index, method) in ["session.attach", "session.own_block", "data.connect"]
        .iter()
        .enumerate()
    {
        let packet = control.next().await.context("request")??;
        let request: Value = serde_json::from_slice(&packet.into_data())?;
        assert_eq!(request["method"], *method);
        let args = &request["payload"];
        assert_eq!(args["session_id"], "session");
        let payload = match *method {
            "session.own_block" => {
                assert_eq!(args["block_ids"], json!(["block"]));
                json!({})
            }
            "data.connect" => {
                assert_eq!(args["block_id"], "block");
                assert_eq!(args["data_ref_id"], "audio");
                assert_eq!(args["subprotocol"], protocol);
                json!({"ticket":"AAAAAAAAAAAAAAAAAAAAAA"})
            }
            _ => json!({}),
        };
        control
            .send(Message::text(
                json!({"type":"response","seq":index+1,"id":request["id"],"payload":payload})
                    .to_string(),
            ))
            .await?;
    }
    #[expect(clippy::result_large_err, reason = "Tungstenite handshake callback")]
    let mut data = accept_hdr_async(
        listener.accept().await?.0,
        move |req: &Request, mut res: Response| {
            assert_eq!(req.uri().path(), "/api/data");
            assert_eq!(req.headers()[SEC_WEBSOCKET_PROTOCOL], protocol);
            res.headers_mut().insert(
                SEC_WEBSOCKET_PROTOCOL,
                req.headers()[SEC_WEBSOCKET_PROTOCOL].clone(),
            );
            Ok(res)
        },
    )
    .await?;
    let mut hello = vec![0; 17];
    hello[0] = 1;
    assert_eq!(
        data.next().await.context("ticket")??,
        Message::Binary(hello.into())
    );
    let mut welcome = vec![0; 32];
    welcome[0] = 0x81;
    data.send(Message::Binary(welcome.into())).await?;
    if microphone {
        assert_eq!(
            data.next().await.context("mic")??,
            Message::Binary(vec![42; 640].into())
        );
    } else {
        for len in [3840, 512] {
            data.send(Message::Binary(vec![53; len].into())).await?;
        }
    }
    data.close(None).await?;
    let _ = data.next().await;
    Ok(())
}

#[tokio::test]
async fn audio_streams_pass_raw_pcm_and_stop_on_disconnect() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("audio.sock");
    for microphone in [true, false] {
        let listener = UnixListener::bind(&socket)?;
        let stream = async {
            if microphone {
                let (mut tx, rx) = tokio::io::duplex(87);
                let input = async { tx.write_all(&[42; 640]).await };
                let (result, written) = tokio::join!(
                    audio::send_microphone(&socket, "session", "block", rx),
                    input
                );
                written?;
                assert!(result.is_err());
            } else {
                let mut output = Vec::new();
                let result = audio::receive_speaker(&socket, "session", "block", &mut output).await;
                assert!(result.is_err());
                assert_eq!(output, vec![53; 4352]);
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::try_join!(exchange(listener, microphone), stream)
        })
        .await??;
        std::fs::remove_file(&socket)?;
    }
    Ok(())
}
