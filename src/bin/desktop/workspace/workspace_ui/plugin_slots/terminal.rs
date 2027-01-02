use super::WorkspaceUi;
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, Window};
use rex_api::{
    connection::Input,
    workspace::{Direction, WorkspaceAction},
};
use serde_json::Value;
use std::path::Path;

const MAX_PASTE: usize = 32 * 1024;

fn editable_text(args: &Value) -> Result<String> {
    let text = args["text"].as_str().context("Expected text to paste")?;
    ensure!(text.len() <= MAX_PASTE, "Brief exceeds 32 KiB");
    ensure!(
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t')),
        "Brief contains a terminal control character"
    );
    // Rex turns each newline into an Enter key when bracketed paste is disabled.
    let mut draft = String::with_capacity(text.len());
    for line in text
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if !draft.is_empty() {
            draft.push_str(" · ");
        }
        draft.extend(line.chars().map(|c| if c == '\t' { ' ' } else { c }));
    }
    ensure!(!draft.is_empty(), "Brief is empty");
    ensure!(draft.len() <= MAX_PASTE, "Brief exceeds 32 KiB");
    Ok(draft)
}

fn source_split(block_id: String, args: &Value) -> Result<WorkspaceAction> {
    let path = args["path"]
        .as_str()
        .context("Expected a source file path")?;
    let line = args["line"]
        .as_u64()
        .filter(|n| (1..=u64::from(u32::MAX)).contains(n))
        .context("Expected a positive source line")?;
    ensure!(
        path.len() < 4096 && Path::new(path).is_absolute() && !path.chars().any(char::is_control),
        "Expected an absolute source file path"
    );
    let directory = Path::new(path)
        .parent()
        .and_then(Path::to_str)
        .context("Expected a file beneath a source directory")?;
    let command = vec![
        "env".into(),
        "-C".into(),
        directory.to_owned(),
        "LESSSECURE=1".into(),
        "LESSSECURE_ALLOW=".into(),
        "LESS=".into(),
        "LESSOPEN=".into(),
        "LESSHISTFILE=-".into(),
        "less".into(),
        "-N".into(),
        format!("+{line}g"),
        "--".into(),
        path.to_owned(),
    ];
    Ok(WorkspaceAction::WithStartupCommand(
        Box::new(WorkspaceAction::Split {
            block_id,
            direction: Direction::Right,
        }),
        command,
    ))
}

impl WorkspaceUi {
    pub(super) fn paste_from_plugin(
        &mut self,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.activate_window();
        let result = (|| {
            ensure!(
                !self.connection.identity.read_only,
                "Open a writable workspace to send"
            );
            ensure!(self.copy_input.is_none(), "Exit copy mode to send");
            let target = self.active_id();
            if let Some(expected) = args.get("expected_block_id") {
                ensure!(
                    expected.as_str().is_some_and(|id| Some(id) == target),
                    "Focused pane changed; send the brief again"
                );
            }
            let pane = target
                .and_then(|id| self.connection.pane_registry.terminals.get(id))
                .context("Focus a terminal pane to send")?;
            let draft = editable_text(args)?;
            pane.update(cx, |pane, cx| {
                pane.acknowledged_input(Input::Paste(draft), cx)
            })
        })();
        let accepted = match result {
            Ok(accepted) => accepted,
            Err(error) => {
                self.connection_notice(Some(error.to_string()), cx);
                return;
            }
        };
        self.dismiss_plugin_overlay(window, cx);
        self.focus_terminal(window, cx);
        cx.spawn(async move |workspace, cx| {
            let message = accepted.await.map_or_else(
                |error| format!("Could not send to terminal: {error}"),
                |()| "Sent to active terminal pane".to_owned(),
            );
            let _ = workspace.update(cx, |ui, cx| ui.connection_notice(Some(message), cx));
        })
        .detach();
    }

    pub(super) fn open_plugin_source(
        &mut self,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.activate_window();
        let result = (|| {
            ensure!(
                self.connection.identity.is_local()
                    && self
                        .connection
                        .session
                        .state
                        .as_ref()
                        .is_some_and(|s| s.server.same_account_server_peer),
                "Open a local workspace to view this source file"
            );
            ensure!(
                !self.connection.identity.read_only,
                "Open a writable workspace to split a pane"
            );
            let block = self.active_id().context("Focus a pane to open source")?;
            source_split(block.to_owned(), args)
        })();
        match result {
            Ok(split) => {
                self.dismiss_plugin_overlay(window, cx);
                self.send(split, cx);
            }
            Err(error) => self.connection_notice(Some(error.to_string()), cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Direction, Input, MAX_PASTE, WorkspaceAction, editable_text, source_split};
    use anyhow::{Context as _, Result};
    use serde_json::{Value, json};
    use std::time::Duration;

    #[test]
    fn plugin_briefs_cannot_submit_terminal_input() -> Result<()> {
        assert_eq!(
            editable_text(&json!({"text":"## Issue\r\n\n P0\tBug\rDetails\n"}))?,
            "## Issue · P0 Bug · Details"
        );
        assert_eq!(
            editable_text(&json!({"text":"x".repeat(MAX_PASTE)}))?.len(),
            MAX_PASTE
        );
        for text in [
            "",
            "  \r\n",
            "\0",
            "hello\u{1b}[201~",
            "\u{3}",
            "\u{85}",
            "\u{7f}",
        ] {
            assert!(editable_text(&json!({"text":text})).is_err());
        }
        assert!(editable_text(&json!({"text":"é".repeat(MAX_PASTE)})).is_err());
        assert!(editable_text(&json!({"text":"x\n".repeat(MAX_PASTE/2)})).is_err());
        assert!(editable_text(&json!({"text":1})).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn bash_waits_for_enter_in_both_paste_modes() -> Result<()> {
        use crate::workspace::workspace_worker::test_server::Server;
        use rex_api::connection::Attachment;
        use std::fs;

        let server = Server::start()?;
        let output = tempfile::tempdir()?;
        for mode in ["on", "off"] {
            let receipt = output.path().join(mode);
            server.rex(&[
                "new", mode, "--shell=none", "--", "bash", "--noprofile", "--norc", "-ic",
                r#"bind "set enable-bracketed-paste $1"; IFS= read -er -p 'Draft> ' draft && { printf %s "$draft" > "$2"; exec sleep 60; }"#,
                "bash", mode, receipt.to_str().context("invalid receipt path")?,
            ])?;
            let view: Value =
                serde_json::from_str(&server.rex(&["api", "call", "-s", mode, "session.view"])?)?;
            let block = view["windows"][0]["focused_block_id"]
                .as_str()
                .context("missing terminal")?;
            let session = view["session_id"].as_str().context("missing session")?;
            let mut terminal =
                Attachment::open_interactive(&server.socket, Some(session), Some(block)).await?;
            let capture = || server.rex(&["capture", "-s", mode, "-b", block]);
            let wait_for_text = async |text: &str| -> Result<()> {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !capture()?.contains(text) {
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                    anyhow::Ok(())
                })
                .await??;
                anyhow::Ok(())
            };
            wait_for_text("Draft>").await?;
            let draft = editable_text(&json!({"text":"Issue\r\nCheck details\n"}))?;
            terminal.input(Input::Paste(draft.clone())).await?;
            wait_for_text("Check details").await?;
            assert!(!receipt.exists());
            server.rex(&["send-key", "-s", mode, "-b", block, "Enter"])?;
            tokio::time::timeout(Duration::from_secs(5), async {
                while fs::read_to_string(&receipt).as_deref().ok() != Some(draft.as_str()) {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            })
            .await?;
        }
        Ok(())
    }

    #[test]
    fn plugin_source_is_a_literal_pager_argument() -> Result<()> {
        let path = "/tmp/file with $dollar and ; punctuation.rs";
        let args = json!({"path":path, "line":25});
        let WorkspaceAction::WithStartupCommand(split, command) =
            source_split("pane".into(), &args)?
        else {
            anyhow::bail!("missing source viewer");
        };
        assert!(matches!(
            *split,
            WorkspaceAction::Split {
                direction: Direction::Right,
                ..
            }
        ));
        assert_eq!(&command[command.len() - 3..], &["+25g", "--", path]);
        assert_eq!(&command[..3], &["env", "-C", "/tmp"]);
        for args in [
            json!({"path":"relative","line":1}),
            json!({"path":"/tmp/a\n.rs","line":1}),
            json!({"path":"/tmp/a","line":0}),
            json!({"path":"/tmp/a","line":"+!sh"}),
        ] {
            assert!(source_split("pane".into(), &args).is_err());
        }
        Ok(())
    }
}
