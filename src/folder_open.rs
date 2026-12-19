use crate::server_install::start_personal_server;
use anyhow::{Context, Result, ensure};
use rex_api::workspace::{
    LayoutNodeTemplate, LocalSessionCreator, PaneTemplate, SessionLayoutSpec,
    SessionLayoutTemplate, TabTemplate,
};
use std::{
    io,
    path::{Path, PathBuf},
};
use tokio::task::spawn_blocking;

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
    let creator = connect_session_creator(path, autostart).await?;
    Ok(creator.create(&spec, startup).await?)
}

pub async fn connect_session_creator(path: &Path, autostart: bool) -> Result<LocalSessionCreator> {
    Ok(match LocalSessionCreator::connect(path).await {
        Err(error)
            if autostart
                && matches!(
                    error.io_kind(),
                    Some(io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
                ) =>
        {
            let server = path.to_owned();
            spawn_blocking(move || start_personal_server(&server)).await??;
            LocalSessionCreator::connect(path).await?
        }
        outcome => outcome?,
    })
}
