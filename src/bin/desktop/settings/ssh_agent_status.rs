use super::*;
use anyhow::{Context as _, ensure};
use std::{path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

impl Settings {
    pub(super) fn refresh_agent_status(&mut self, cx: &mut Context<Self>) {
        let prefs = cx.global::<Preferences>().clone();
        self.agent_status = "Checking…".into();
        let probe = cx.background_spawn(async move {
            let socket = crate::workspace::hosts::ssh_agent(&prefs)?
                .or_else(|| std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from))
                .context("No SSH agent socket is configured")?;
            crate::workspace::workspace_ui::run_file_task(async {
                tokio::time::timeout(Duration::from_secs(3), identity_count(socket))
                    .await
                    .context("The SSH agent did not respond")?
            })
        });
        self.agent_check = Some(cx.spawn(async move |view, cx| {
            let result = probe.await;
            let _ = view.update(cx, |view, cx| {
                view.agent_status = match result {
                    Ok(0) => "Connected · no keys".into(),
                    Ok(1) => "Connected · 1 key".into(),
                    Ok(n) => format!("Connected · {n} keys"),
                    Err(error) => format!("Unavailable · {error}"),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn agent_status_row(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        Self::group(c)
            .child(Self::heading("SSH Agent Status"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(self.agent_status.clone())
                    .child(Self::button(
                        "check-agent",
                        "Check Again",
                        false,
                        c,
                        cx,
                        Self::refresh_agent_status,
                    )),
            )
    }
}

async fn identity_count(path: PathBuf) -> Result<u32> {
    let mut socket = UnixStream::connect(path)
        .await
        .context("Could not connect to the agent socket")?;
    // RFC 9987 section 3.5. The identities reply carries a count before the
    // public keys and comments. Status only needs that count.
    socket.write_all(&[0, 0, 0, 1, 11]).await?;
    let length = socket.read_u32().await?;
    ensure!(
        length >= 1 && socket.read_u8().await? == 12,
        "The agent refused the key list"
    );
    ensure!(length >= 5, "The agent returned an incomplete key list");
    let keys = socket.read_u32().await?;
    ensure!(
        keys <= (length - 5) / 8,
        "The agent returned an invalid key count"
    );
    Ok(keys)
}
