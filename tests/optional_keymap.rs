#![cfg(unix)]

use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use rex_client::{connection::RequestRejected, workspace::Workspace};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::{net::UnixListener, task::JoinHandle, time::timeout};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
        http::{HeaderValue, header::SEC_WEBSOCKET_PROTOCOL},
    },
};

struct Server {
    _directory: tempfile::TempDir,
    path: PathBuf,
    task: JoinHandle<Result<Vec<Value>>>,
}

impl Server {
    fn start(rejection: Option<&'static str>) -> Result<Self> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("keymap.sock");
        let listener = UnixListener::bind(&path)?;
        let task = tokio::spawn(serve(listener, rejection));
        Ok(Self {
            _directory: directory,
            path,
            task,
        })
    }
}

async fn serve(listener: UnixListener, rejection: Option<&str>) -> Result<Vec<Value>> {
    let (stream, _) = listener.accept().await?;
    let mut socket = accept_hdr_async(stream, |request: &Request, mut response: Response| {
        assert_eq!(request.uri().path(), "/api/control");
        response.headers_mut().insert(
            SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static("rex.control.v1"),
        );
        Ok(response)
    })
    .await?;
    let hello = socket.next().await.context("client hello")??;
    assert_eq!(
        serde_json::from_slice::<Value>(&hello.into_data())?["type"],
        "hello"
    );
    socket
        .send(Message::text(
            json!({
                "type":"welcome", "protocol":"rex.control.v1", "api_revision":24
            })
            .to_string(),
        ))
        .await?;
    let mut calls = Vec::new();
    while let Some(frame) = socket.next().await {
        let text = match frame {
            Ok(Message::Text(text)) => text,
            Ok(Message::Close(_)) => {
                socket.flush().await?;
                break;
            }
            Err(_) => break,
            other => bail!("unexpected client frame: {other:?}"),
        };
        if rejection.is_some() {
            ensure!(
                text.len() < 65_536,
                "restricted server received the full catalog"
            );
        }
        let request: Value = serde_json::from_str(&text)?;
        let mut reply = json!({"type":"response", "id":request["id"], "seq":calls.len() + 1});
        match request["method"].as_str() {
            Some("session.bootstrap") => {
                reply["payload"] = json!({
                    "client_id":"client:fixture", "server_status":{},
                    "attach_all":{"sessions":[]}, "selected_session":null
                })
            }
            Some("client.keymap") => match rejection {
                Some(code) => {
                    reply["error"] = json!({
                        "status":404, "code":code, "message":"keymap unavailable"
                    })
                }
                None => reply["payload"] = request["payload"].clone(),
            },
            other => bail!("unexpected request: {other:?}"),
        }
        calls.push(request);
        socket.send(Message::text(reply.to_string())).await?;
    }
    Ok(calls)
}

fn defaults() -> Value {
    json!({
        "actions":[{"name":"client.fixture", "kind":"client", "title":"Fixture",
            "args":{"type":"object", "description":"x".repeat(70_000)}}],
        "defaults":[{"name":"default", "bindings":[{
            "keys":["ctrl+k"], "action":"client.fixture"
        }]}]
    })
}

#[tokio::test]
async fn unsupported_keymaps_keep_full_local_actions_and_bindings() -> Result<()> {
    let server = Server::start(Some("method_not_found"))?;
    let declarations = defaults();
    let (mut workspace, _) =
        Workspace::bootstrap(&server.path, None, Some(declarations.clone())).await?;
    let unavailable = workspace
        .configure_keys(declarations.clone())
        .await
        .unwrap_err();
    assert!(unavailable.to_string().contains("local keymap resolver"));
    workspace.set_local_keymap_resolver(|request| {
        json!({
            "actions":request["actions"], "bindings":request["defaults"][0]["bindings"]
        })
    });
    assert_eq!(workspace.state().server.api_revision, 24);
    assert_eq!(workspace.state().keymap["actions"], declarations["actions"]);
    assert_eq!(
        workspace.state().keymap["bindings"],
        declarations["defaults"][0]["bindings"]
    );
    let mut updated = declarations.clone();
    updated["defaults"][0]["bindings"][0]["keys"] = json!(["ctrl+x"]);
    workspace.configure_keys(updated.clone()).await?;
    assert_eq!(
        workspace.state().keymap["bindings"],
        updated["defaults"][0]["bindings"]
    );
    timeout(Duration::from_secs(3), workspace.close()).await??;
    let calls = timeout(Duration::from_secs(3), server.task).await???;
    let keymaps: Vec<_> = calls
        .iter()
        .filter(|call| call["method"] == "client.keymap")
        .collect();
    assert_eq!(keymaps.len(), 1);
    assert_eq!(keymaps[0]["payload"], json!({}));
    Ok(())
}

#[tokio::test]
async fn supporting_servers_receive_the_complete_catalog_after_the_probe() -> Result<()> {
    let server = Server::start(None)?;
    let declarations = defaults();
    let (mut workspace, _) =
        Workspace::bootstrap(&server.path, None, Some(declarations.clone())).await?;
    assert_eq!(workspace.state().keymap, declarations);
    workspace.set_local_keymap_resolver(|_| json!({"unexpected":"local resolver"}));
    workspace.configure_keys(declarations.clone()).await?;
    assert_eq!(workspace.state().keymap, declarations);
    timeout(Duration::from_secs(3), workspace.close()).await??;
    let calls = timeout(Duration::from_secs(3), server.task).await???;
    let payloads: Vec<_> = calls
        .iter()
        .filter(|call| call["method"] == "client.keymap")
        .map(|call| &call["payload"])
        .collect();
    assert_eq!(payloads, [&json!({}), &declarations, &declarations]);
    Ok(())
}

#[tokio::test]
async fn connections_without_initial_defaults_probe_once_when_configured() -> Result<()> {
    let server = Server::start(Some("method_not_found"))?;
    let (mut workspace, _) = Workspace::bootstrap(&server.path, None, None).await?;
    workspace.set_local_keymap_resolver(|request| request.clone());
    let declarations = defaults();
    workspace.configure_keys(declarations.clone()).await?;
    workspace.configure_keys(declarations.clone()).await?;
    assert_eq!(workspace.state().keymap, declarations);
    timeout(Duration::from_secs(3), workspace.close()).await??;
    let calls = timeout(Duration::from_secs(3), server.task).await???;
    assert_eq!(
        calls
            .iter()
            .filter(|call| call["method"] == "client.keymap")
            .count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn other_keymap_rejections_remain_errors() -> Result<()> {
    let server = Server::start(Some("forbidden"))?;
    let outcome = Workspace::bootstrap(&server.path, None, Some(defaults())).await;
    let error = match outcome {
        Err(error) => error,
        Ok(_) => bail!("forbidden keymap was accepted"),
    };
    assert!(error.is::<RequestRejected>());
    assert!(error.to_string().contains("forbidden"));
    let calls = timeout(Duration::from_secs(3), server.task).await???;
    assert_eq!(
        calls
            .iter()
            .filter(|call| call["method"] == "client.keymap")
            .count(),
        1
    );
    Ok(())
}
