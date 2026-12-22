use super::{Command, WorkspaceCommands};
use anyhow::{Context, Result};
use rex_api::workspace::Workspace;
use serde_json::Value;
use tokio::sync::{oneshot, watch};

impl WorkspaceCommands {
    pub(crate) fn script_status(&self) -> String {
        self.6.borrow().clone()
    }

    pub(crate) async fn set_client_scripts(&self, files: Vec<(String, String)>) -> Result<()> {
        let (reply, completion) = oneshot::channel();
        self.enqueue(Command::SetClientScripts(files, reply))?;
        completion.await.context("Workspace disconnected")?
    }
}

// Keep accepted source snapshots on the host's worker. Reconnecting must never
// read a changed file or apply another workspace's scripts.
#[derive(Default)]
pub(super) struct Registration {
    files: Vec<(String, String)>,
    pub(super) status: watch::Sender<String>,
}

impl Registration {
    pub(super) async fn restore(&self, workspace: &mut Workspace) -> Result<()> {
        if self.files.is_empty() {
            return Ok(());
        }
        self.status.send_replace("Reload failed".into());
        let report = workspace.set_client_scripts(&self.files).await?;
        self.accept(workspace, report).await
    }

    pub(super) async fn replace(
        &mut self,
        workspace: &mut Workspace,
        files: Vec<(String, String)>,
    ) -> Result<()> {
        let report = workspace.set_client_scripts(&files).await?;
        self.files = files;
        self.accept(workspace, report).await
    }

    async fn accept(&self, workspace: &mut Workspace, report: Value) -> Result<()> {
        let mut lines = Vec::new();
        if !self.files.is_empty() {
            let names = self
                .files
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>();
            lines.push(format!("Loaded: {}", names.join(", ")));
        }
        for issue in report["diagnostics"].as_array().into_iter().flatten() {
            let severity = if issue["severity"] == "error" {
                "Error"
            } else {
                "Warning"
            };
            let source = issue["source"].as_str().unwrap_or("script");
            let message = issue["message"].as_str().unwrap_or("Unknown issue");
            lines.push(format!("{severity} · {source} · {message}"));
        }
        self.status.send_replace(lines.join("\n"));
        // client.set_script deliberately emits no keymap_changed event.
        workspace
            .refresh_client_keymap()
            .await
            .context("Scripts changed but the keymap could not be refreshed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{
        workspace_keys::default_keymap_request, workspace_worker::test_server::Server,
    };

    fn has_binding(workspace: &Workspace) -> bool {
        workspace.state().keymap["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["action"] == "client.key.forward"
                    && item["keys"] == serde_json::json!(["ctrl+g"])
            })
    }

    #[tokio::test]
    async fn client_scripts_stay_on_one_connection_and_restore_only_accepted_sources() -> Result<()>
    {
        let server = Server::start()?;
        let mut first = Workspace::open(&server.socket, None).await?;
        first.configure_keys(default_keymap_request()).await?;
        let mut second = Workspace::open(&server.socket, None).await?;
        second.configure_keys(default_keymap_request()).await?;
        let mut scripts = Registration::default();
        let source = r#"rex.bind("ctrl+g", function() return true end)
rex.bind("ctrl+hoem", "pane.zoom")"#;
        scripts
            .replace(&mut first, vec![("init.lua".into(), source.into())])
            .await?;
        assert!(scripts.status.borrow().contains("init.lua:2"));
        assert!(has_binding(&first));
        second.refresh_client_keymap().await?;
        assert!(!has_binding(&second));
        assert!(
            scripts
                .replace(&mut first, vec![("bad.lua".into(), "bad syntax".into())])
                .await
                .is_err()
        );
        first.refresh_client_keymap().await?;
        assert!(has_binding(&first));
        first.close().await?;
        let mut reconnect = Workspace::open(&server.socket, None).await?;
        reconnect.configure_keys(default_keymap_request()).await?;
        scripts.restore(&mut reconnect).await?;
        assert!(has_binding(&reconnect));
        scripts.replace(&mut reconnect, Vec::new()).await?;
        scripts.restore(&mut reconnect).await?;
        assert!(!has_binding(&reconnect));
        assert!(scripts.status.borrow().is_empty());
        Ok(())
    }
}
