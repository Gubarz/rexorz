mod common;
use anyhow::{Context, Result};
use common::Server;
use rex_api::{
    prompt::{PromptAnswer, PromptEvent, PromptKind, PromptRequest},
    workspace::{Workspace, WorkspaceAction, action::ActionOrigin},
};
use serde_json::Value;
use std::{fs, time::Duration};
use tokio::time::timeout;

#[tokio::test(flavor = "current_thread")]
async fn local_lua_actions_call_only_the_advertised_server() -> Result<()> {
    let source = Server::start()?;
    let target = Server::start()?;
    target.rex(&["new", "destination", "--", "/bin/cat"])?;
    fs::write(
        source.socket.parent().unwrap().join("empty.lua"),
        r#"
rex.action{ name="routed", title="Route", run=function()
  local target = rex.server("Lab")
  local result = target.call("server.status")
  assert(not pcall(rex.server, "Unlisted"), "an unlisted server was available")
  local current = target.call("session.list").sessions[1]
  target.call("session.set_label", {session_id=current.session_id, label="routed-target"})
  return result
end }
"#,
    )?;
    source.rex(&["config", "reload"])?;
    let mut workspace = Workspace::open(&source.socket, None).await?;
    let target_workspace = Workspace::open(&target.socket, None).await?;
    assert!(workspace.state().server.same_account_server_peer);
    let host = rex_api::connection::ScriptHost {
        label: "Lab".into(),
        socket: target.socket.clone(),
    };
    let call = |workspace: &mut Workspace, origin: ActionOrigin| {
        workspace.begin_routed_action("routed", &Value::Null, origin, None, vec![host.clone()])
    };
    let (_, result) = call(&mut workspace, ActionOrigin::Palette)?;
    let reply = timeout(Duration::from_secs(6), result).await??;
    assert!(reply.client_actions.is_empty());
    let pid = reply.result["pid"].as_u64();
    assert_eq!(pid, target_workspace.state().server.pid);
    assert_ne!(pid, workspace.state().server.pid);
    assert!(target.rex(&["ls", "--json"])?.contains("routed-target"));
    let (_, result) = call(&mut workspace, ActionOrigin::Api)?;
    assert!(timeout(Duration::from_secs(3), result).await?.is_err());
    Ok(())
}

/// Rex can announce the next Lua prompt before the previous reply is acknowledged.
async fn next_prompt(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<PromptEvent>,
    previous: &str,
) -> Result<PromptRequest> {
    let first = events.recv().await.context("prompt closed")?;
    let second = events.recv().await.context("prompt closed")?;
    match (first, second) {
        (PromptEvent::Ended { call_id, .. }, PromptEvent::Requested(next))
        | (PromptEvent::Requested(next), PromptEvent::Ended { call_id, .. })
            if call_id == previous && next.call_id != previous =>
        {
            Ok(next)
        }
        pair => anyhow::bail!(
            "expected completion of {previous} and the next prompt, received {pair:?}"
        ),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn real_lua_prompts_on_the_initiating_and_observing_connections() -> Result<()> {
    let server = Server::start()?;
    let config = server.socket.parent().unwrap().join("empty.lua");
    fs::write(
        config,
        r#"
rex.action{ name="ask", title="Ask", run=function()
  local line = rex.ui.input{ title="Name", value="seed", placeholder="name", confirm="Set" }
  assert(line == "  hello  ", "wrong input answer")
  local ids = rex.ui.pick{ title="Letters", multiple=true, items={{id="a", title="Alpha", selected=true},{id="b",title="Beta"}} }
  assert(ids[1] == "b" and #ids == 1, "wrong list answer")
  local cancelled = rex.ui.input{ title="Cancel me" }
  assert(cancelled == nil, "expected cancel")
  local expired, why = rex.ui.input{ title="Waiting", timeout=1 }
  assert(expired == nil and why == "timeout", "expected timeout")
end }
"#,
    )?;
    server.rex(&["config", "reload"])?;
    let mut initiating = Workspace::open(&server.socket, None).await?;
    let (replies, mut events) = initiating.enable_prompts()?;
    let mut other = Workspace::open(&server.socket, None).await?;
    let (other_replies, mut elsewhere) = other.enable_prompts()?;
    let run = async {
        initiating
            .apply(WorkspaceAction::PerformServer {
                action: "ask".into(),
                args: Value::Null,
                origin: ActionOrigin::Palette,
                block_id: None,
            })
            .await?;
        anyhow::Ok(())
    };
    let answer = async {
        let request =
            async |events: &mut tokio::sync::mpsc::UnboundedReceiver<PromptEvent>| -> Result<_> {
                match events.recv().await.context("prompt closed")? {
                    PromptEvent::Requested(p) => Ok(p),
                    other => anyhow::bail!("expected prompt, received {other:?}"),
                }
            };
        let ended = async |events: &mut tokio::sync::mpsc::UnboundedReceiver<PromptEvent>,
                           id: &str|
               -> Result<()> {
            match events.recv().await.context("prompt closed")? {
                PromptEvent::Ended { call_id, .. } if call_id == id => Ok(()),
                other => anyhow::bail!("expected ended for {id}, received {other:?}"),
            }
        };
        let one = request(&mut events).await?;
        let observer = request(&mut elsewhere).await?;
        assert_eq!(one.title, "Name");
        assert_eq!(one.action, "ask");
        assert_eq!(one.confirm.as_deref(), Some("Set"));
        assert!(matches!(one.kind,PromptKind::Input{value} if value=="seed"));
        other_replies.reply(
            observer.call_id.clone(),
            PromptAnswer::Text("  hello  ".into()),
        )?;
        let pick = next_prompt(&mut events, &one.call_id).await?;
        let observer = next_prompt(&mut elsewhere, &observer.call_id).await?;
        assert!(
            matches!(pick.kind,PromptKind::Pick{multiple:true, items,..} if items.len()==2 && items[0].selected)
        );
        replies.reply(
            pick.call_id.clone(),
            PromptAnswer::Ids(vec!["missing".into()]),
        )?;
        assert!(
            matches!(events.recv().await,Some(PromptEvent::Error{call_id,..}) if call_id==pick.call_id)
        );
        replies.reply(pick.call_id.clone(), PromptAnswer::Ids(vec!["b".into()]))?;
        let last = next_prompt(&mut events, &pick.call_id).await?;
        let observer = next_prompt(&mut elsewhere, &observer.call_id).await?;
        replies.reply(last.call_id.clone(), PromptAnswer::Cancel)?;
        let expired = next_prompt(&mut events, &last.call_id).await?;
        let other_expired = next_prompt(&mut elsewhere, &observer.call_id).await?;
        assert_eq!(expired.timeout_ms, 1000);
        ended(&mut events, &expired.call_id).await?;
        ended(&mut elsewhere, &other_expired.call_id).await?;
        Ok(())
    };
    timeout(Duration::from_secs(15), async {
        tokio::try_join!(run, answer)
    })
    .await??;
    other.close().await?;
    initiating.close().await?;
    Ok(())
}
