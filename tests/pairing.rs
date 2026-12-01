#![cfg(unix)]

#[path = "common/control.rs"]
mod control;

use anyhow::{Context, Result};
use control::Message;
use futures_util::{SinkExt, StreamExt};
use rex_client::{
    connection::RequestRejected,
    workspace::pairing::{self, PairingAction, PairingState},
};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::{net::UnixListener, task::JoinHandle, time::timeout};

struct Reply {
    method: &'static str,
    args: Value,
    response: Value,
    delay: Duration,
}

struct Server {
    _directory: tempfile::TempDir,
    socket: PathBuf,
    task: JoinHandle<Result<()>>,
}

impl Server {
    fn start(replies: Vec<Reply>) -> Result<Self> {
        let directory = tempfile::tempdir()?;
        let socket = directory.path().join("pairing.sock");
        let listener = UnixListener::bind(&socket)?;
        let task = tokio::spawn(async move {
            for reply in replies {
                let (stream, _) = listener.accept().await?;
                let mut socket = control::accept(stream, 31).await?;
                let request = socket.next().await.context("pairing request")??;
                let request: Value = serde_json::from_slice(&request.into_data())?;
                assert_eq!(request["method"], reply.method);
                assert_eq!(request["payload"], reply.args);
                tokio::time::sleep(reply.delay).await;
                let mut response = reply.response;
                response["type"] = json!("response");
                response["id"] = request["id"].clone();
                response["seq"] = json!(1);
                socket.send(Message::text(response.to_string())).await?;
            }
            Ok(())
        });
        Ok(Self {
            _directory: directory,
            socket,
            task,
        })
    }

    async fn finished(self) -> Result<()> {
        timeout(Duration::from_secs(2), self.task).await???;
        Ok(())
    }
}

#[tokio::test]
async fn pairing_lifecycle_uses_explicit_device_choices_and_one_time_link() -> Result<()> {
    let device_id = format!("nodekey:{}", "a".repeat(64));
    let request = json!({"device_id":device_id,"name":"Phone","code":"123456",
        "requested_at":"2026-12-01T22:00:00Z"});
    let available = json!({"state":"on","open_until":"2026-12-01T22:05:00Z",
        "request":request,"devices":null});
    let paired = json!({"state":"on","devices":[{"id":device_id,"name":"Phone",
        "paired_at":"2026-12-01T22:01:00Z","connected":true}]});
    let link = "rex://pair?a=example&n=Studio&t=one-time-token";
    let mut replies = vec![Reply {
        method: "server.status",
        args: json!({}),
        response: json!({"payload":{"pairing":available}}),
        delay: Duration::ZERO,
    }];
    for (method, args, response) in [
        (
            "server.pairing.open",
            json!({"name":"Studio"}),
            json!({"pairing":available,"link":link}),
        ),
        (
            "server.pairing.reject",
            json!({"device_id":device_id}),
            json!({"pairing":{"state":"on"}}),
        ),
        (
            "server.pairing.confirm",
            json!({"device_id":device_id}),
            json!({"pairing":paired}),
        ),
        (
            "server.pairing.remove",
            json!({"device_id":device_id}),
            json!({"pairing":{"state":"starting"}}),
        ),
        (
            "server.pairing.close",
            json!({}),
            json!({"pairing":{"state":"off"}}),
        ),
    ] {
        replies.push(Reply {
            method,
            args,
            response: json!({"payload":response}),
            delay: Duration::ZERO,
        });
    }
    let server = Server::start(replies)?;
    let status = pairing::status(&server.socket)
        .await?
        .context("local pairing")?;
    assert_eq!(status.state, PairingState::On);
    assert!(status.devices.is_empty());
    assert_eq!(status.request.context("pending request")?.code, "123456");
    let opened =
        pairing::perform(&server.socket, PairingAction::Open(Some("Studio".into()))).await?;
    assert_eq!(opened.link.as_deref(), Some(link));
    let rejected =
        pairing::perform(&server.socket, PairingAction::Reject(device_id.clone())).await?;
    assert!(rejected.pairing.request.is_none());
    let confirmed =
        pairing::perform(&server.socket, PairingAction::Confirm(device_id.clone())).await?;
    assert!(confirmed.link.is_none());
    assert!(confirmed.pairing.open_until.is_none());
    assert_eq!(confirmed.pairing.devices[0].id, device_id);
    assert!(confirmed.pairing.devices[0].connected);
    let removed = pairing::perform(&server.socket, PairingAction::Remove(device_id)).await?;
    assert_eq!(removed.pairing.state, PairingState::Starting);
    assert!(removed.pairing.devices.is_empty());
    let closed = pairing::perform(&server.socket, PairingAction::Close).await?;
    assert_eq!(closed.pairing.state, PairingState::Off);
    server.finished().await
}

#[tokio::test]
async fn unavailable_pairing_and_remote_rejections_stay_distinct() -> Result<()> {
    let server = Server::start(vec![
        Reply {
            method: "server.status",
            args: json!({}),
            response: json!({"payload":{"session_count":0}}),
            delay: Duration::ZERO,
        },
        Reply {
            method: "server.status",
            args: json!({}),
            response: json!({"payload":{"pairing":{"state":"future-state"}}}),
            delay: Duration::ZERO,
        },
        Reply {
            method: "server.pairing.open",
            args: json!({}),
            response: json!({"error":{"code":"forbidden","status":403,
                "message":"Pairing requires a local connection"}}),
            delay: Duration::ZERO,
        },
    ])?;
    assert!(pairing::status(&server.socket).await?.is_none());
    assert_eq!(
        pairing::status(&server.socket)
            .await?
            .context("pairing")?
            .state,
        PairingState::Starting
    );
    let result = pairing::perform(&server.socket, PairingAction::Open(None)).await;
    let error = result.err().context("expected local-only rejection")?;
    assert!(error.is::<RequestRejected>());
    assert!(error.to_string().contains("forbidden"));
    server.finished().await
}

#[tokio::test]
async fn opening_waits_for_startup_and_rejects_a_missing_link() -> Result<()> {
    let server = Server::start(vec![
        Reply {
            method: "server.pairing.open",
            args: json!({}),
            response: json!({"payload":{"pairing":{"state":"on"},
                "link":"rex://pair?a=example&t=one-time-token"}}),
            delay: Duration::from_secs(6),
        },
        Reply {
            method: "server.pairing.open",
            args: json!({}),
            response: json!({"payload":{"pairing":{"state":"on"}}}),
            delay: Duration::ZERO,
        },
    ])?;
    let opened = pairing::perform(&server.socket, PairingAction::Open(None)).await?;
    assert!(opened.link.is_some());
    let invalid = pairing::perform(&server.socket, PairingAction::Open(None)).await;
    assert!(invalid.is_err());
    server.finished().await
}
