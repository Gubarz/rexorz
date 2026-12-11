use crate::Result;
use crate::connection::{control_socket_with_revision, request_with_events, revision};
use crate::error::{Context, ensure};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::time::timeout;

pub async fn request_value(
    path: &Path,
    client_name: &str,
    method: &str,
    session: Option<&str>,
    mut args: Value,
) -> Result<Value> {
    ensure!(args.is_object(), "Rex API call requires an object payload");
    let limit = match method {
        "server.pairing.open" => 35,
        method if method.starts_with("server.tailscale.") => 15,
        _ => 5,
    };
    timeout(Duration::from_secs(limit), async {
        let (mut socket, revision) = control_socket_with_revision(path, "cli", client_name).await?;
        if let Some(session_id) = session {
            args["session_id"] = json!(session_id);
        }
        revision::prepare(revision, method, &mut args)?;
        if let Some(session_id) = session {
            request_with_events(
                &mut socket,
                "attach",
                "session.attach",
                json!({"session_id": session_id}),
                |_| {},
            )
            .await?;
        }
        let (_, value) = request_with_events(&mut socket, "1", method, args, |_| {}).await?;
        Ok(value)
    })
    .await
    .with_context(|| format!("timed out waiting for {method}"))?
}
