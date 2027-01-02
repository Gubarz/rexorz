#![cfg(unix)]

#[path = "common/control.rs"]
mod control;

use anyhow::{Context, Result, bail, ensure};
use control::Message;
use futures_util::{SinkExt, StreamExt};
use rex_api::workspace::{
    Workspace,
    keymap::{ActionDecl, KeyBinding, KeymapLayer, KeymapRequest},
};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::{net::UnixListener, task::JoinHandle, time::timeout};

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

    async fn finish(self, workspace: Option<Workspace>) -> Result<Vec<Value>> {
        if let Some(mut workspace) = workspace {
            timeout(Duration::from_secs(3), workspace.close()).await??;
        }
        let calls = timeout(Duration::from_secs(3), self.task).await???;
        Ok(calls
            .into_iter()
            .filter(|call| call["method"] == "client.keymap")
            .map(|mut call| call["payload"].take())
            .collect())
    }
}

async fn serve(listener: UnixListener, rejection: Option<&str>) -> Result<Vec<Value>> {
    let (stream, _) = listener.accept().await?;
    let mut socket = control::accept(stream, 24).await?;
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
                None if request["payload"] == json!({}) => {
                    reply["payload"] = json!({"actions": [], "bindings": []});
                }
                None => {
                    reply["payload"] = json!({
                        "actions": request["payload"]["actions"],
                        "bindings": [{"keys":["ctrl+f7"], "action":"client.fixture", "source":"user"}],
                        "config": {"path":"fixture.lua", "generation":3}
                    });
                }
            },
            other => bail!("unexpected request: {other:?}"),
        }
        calls.push(request);
        socket.send(Message::text(reply.to_string())).await?;
    }
    Ok(calls)
}

fn defaults() -> KeymapRequest {
    let mut action = ActionDecl::client("client.fixture", "Fixture");
    action.args = json!({"type":"object", "description":"x".repeat(70_000)});
    KeymapRequest {
        actions: vec![action],
        defaults: vec![KeymapLayer {
            name: "default".into(),
            bindings: vec![KeyBinding::new("client.fixture", ["ctrl+k"])],
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn unsupported_keymaps_keep_full_local_actions_and_bindings() -> Result<()> {
    let server = Server::start(Some("method_not_found"))?;
    let declarations = defaults();
    let (mut workspace, _) =
        Workspace::bootstrap(&server.path, None, Some(declarations.clone())).await?;
    assert_eq!(workspace.state().server.api_revision, 24);
    let keymap = workspace
        .state()
        .keymap
        .as_deref()
        .context("local keymap")?;
    assert_eq!(keymap.actions, declarations.actions);
    let mut expected = KeyBinding::new("client.fixture", ["ctrl+k"]);
    expected.source = Some("default".into());
    assert_eq!(keymap.bindings, std::slice::from_ref(&expected));

    let mut updated = declarations;
    updated.defaults[0].bindings[0].keys = vec!["ctrl+x".into()];
    workspace.configure_keys(updated.clone()).await?;
    let keymap = workspace
        .state()
        .keymap
        .as_deref()
        .context("updated keymap")?;
    assert_eq!(keymap.actions, updated.actions);
    expected.keys = vec!["ctrl+x".into()];
    assert_eq!(keymap.bindings, [expected]);
    assert_eq!(server.finish(Some(workspace)).await?, [json!({})]);
    Ok(())
}

#[tokio::test]
async fn supporting_servers_receive_the_complete_catalog_after_the_probe() -> Result<()> {
    let server = Server::start(None)?;
    let declarations = defaults();
    let (mut workspace, _) =
        Workspace::bootstrap(&server.path, None, Some(declarations.clone())).await?;
    let merged = workspace.state().keymap.clone().context("server keymap")?;
    assert_eq!(merged.actions, declarations.actions);
    assert_eq!(merged.bindings[0].keys, ["ctrl+f7"]);
    assert_eq!(merged.bindings[0].action, "client.fixture");
    assert_eq!(merged.config.as_ref().and_then(|c| c.generation), Some(3));
    workspace.configure_keys(declarations).await?;
    assert_eq!(workspace.state().keymap.as_ref(), Some(&merged));
    let payloads = server.finish(Some(workspace)).await?;
    let catalog = json!({
        "actions":[{"name":"client.fixture", "kind":"client", "title":"Fixture",
            "args":{"type":"object", "description":"x".repeat(70_000)}}],
        "defaults":[{"name":"default", "bindings":[{"keys":["ctrl+k"], "action":"client.fixture"}]}]
    });
    assert_eq!(payloads, [json!({}), catalog.clone(), catalog]);
    Ok(())
}

#[tokio::test]
async fn connections_without_initial_defaults_probe_once_when_configured() -> Result<()> {
    let server = Server::start(Some("method_not_found"))?;
    let (mut workspace, _) = Workspace::bootstrap(&server.path, None, None).await?;
    assert!(workspace.state().keymap.is_none());
    let declarations = defaults();
    workspace.configure_keys(declarations.clone()).await?;
    workspace.configure_keys(declarations.clone()).await?;
    let keymap = workspace
        .state()
        .keymap
        .as_deref()
        .context("local keymap")?;
    assert_eq!(keymap.actions, declarations.actions);
    assert_eq!(keymap.bindings[0].keys, ["ctrl+k"]);
    assert_eq!(server.finish(Some(workspace)).await?, [json!({})]);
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
    assert!(error.rejection().is_some());
    assert!(error.to_string().contains("forbidden"));
    assert_eq!(server.finish(None).await?, [json!({})]);
    Ok(())
}
