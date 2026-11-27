use super::{
    LayoutNodeTemplate, PaneTemplate, SessionLayoutSpec, SessionLayoutTemplate, TabTemplate,
    same_account_rex_server, session_layout,
};
use crate::{
    connection::{control_socket_with_revision, local_peer, request_with_events},
    endpoint::start_personal_server,
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{task::spawn_blocking, time::timeout};

fn folder_layout(folders: Vec<PathBuf>) -> Result<SessionLayoutSpec> {
    let tabs = folders
        .into_iter()
        .map(|folder| {
            let directory = folder
                .canonicalize()
                .with_context(|| format!("Opening {}", folder.display()))?;
            ensure!(directory.is_dir(), "{} is not a folder", folder.display());
            let cwd = directory
                .to_str()
                .context("Rex requires UTF-8 folder paths")?;
            Ok(TabTemplate {
                label: None,
                root: LayoutNodeTemplate::Pane(PaneTemplate {
                    cwd: Some(cwd.to_owned()),
                    ..PaneTemplate::default()
                }),
                floats: Vec::new(),
            })
        })
        .collect::<Result<_>>()?;
    let template = SessionLayoutTemplate {
        id: "local-folders".into(),
        name: "Local Folders".into(),
        session_label: None,
        active_tab: None,
        tabs,
    };
    template.validate()?;
    Ok(SessionLayoutSpec {
        template,
        inherited_cwd: None,
    })
}

pub async fn open_local_folders(
    path: &Path,
    folders: Vec<PathBuf>,
    autostart: bool,
    startup: Option<&[String]>,
) -> Result<String> {
    let spec = spawn_blocking(move || folder_layout(folders)).await??;
    let connect = || {
        timeout(
            Duration::from_secs(10),
            control_socket_with_revision(path, "cli", "rexorz"),
        )
    };
    let (mut socket, revision) = match connect().await.context("Timed out connecting to Rex")? {
        Err(error)
            if autostart
                && error.downcast_ref::<io::Error>().is_some_and(|error| {
                    matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    )
                }) =>
        {
            let path = path.to_owned();
            spawn_blocking(move || start_personal_server(&path)).await??;
            connect().await.context("Timed out connecting to Rex")??
        }
        outcome => outcome?,
    };
    let (_, status) = timeout(
        Duration::from_secs(10),
        request_with_events(&mut socket, "status", "server.status", json!({}), |_| {}),
    )
    .await
    .context("Timed out verifying the local Rex server")??;
    let peer = local_peer(&socket);
    let pid = status["pid"].as_u64();
    ensure!(
        spawn_blocking(move || same_account_rex_server(peer, pid)).await?,
        "Opening local folders requires a personal Rex server on this machine"
    );
    let mut session = session_layout::RexLayoutSession::setup(socket, revision);
    session_layout::create_session(&mut session, &spec, startup).await
}
