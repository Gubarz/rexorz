use crate::config_file;
use anyhow::{Context, Result, ensure};
use rex_client::{
    connection::call_api,
    files,
    workspace::{LayoutNodeTemplate, SHELL_FLAVOR, SessionInfo, SessionLayoutSpec, SessionView},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
    time::Duration,
};

pub(super) const MAX_ROOTS: usize = 8;
const MAX_PINS: usize = 64;
pub(super) const SCAN_LIMIT: usize = 256;
pub(super) const DISCOVERY_LIMIT: usize = 96;

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Catalog {
    hosts: BTreeMap<String, Projects>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Projects {
    pub(super) roots: BTreeSet<String>,
    pub(super) pins: BTreeSet<String>,
    sessions: BTreeMap<String, String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Setting {
    Root,
    Pin,
}

impl Setting {
    pub(super) fn add_label(self) -> &'static str {
        match self {
            Self::Root => "Add Project Root…",
            Self::Pin => "Pin Folder…",
        }
    }

    pub(super) fn prompt(self) -> &'static str {
        match self {
            Self::Root => "Absolute path to the project root",
            Self::Pin => "Absolute path to the project folder",
        }
    }

    fn paths(self, projects: &mut Projects) -> (&mut BTreeSet<String>, usize) {
        match self {
            Self::Root => (&mut projects.roots, MAX_ROOTS),
            Self::Pin => (&mut projects.pins, MAX_PINS),
        }
    }
}

impl Catalog {
    pub(super) fn load() -> Result<Self> {
        config_file::read(&config_file::path("projects.json")?)
    }

    pub(super) fn host(&self, host: &str) -> Option<&Projects> {
        self.hosts.get(host)
    }
}

pub(super) fn normalize(dir: &str) -> Result<String> {
    let source = Path::new(dir);
    ensure!(
        source.is_absolute() && dir.len() <= 4096 && !dir.chars().any(char::is_control),
        "Enter an absolute directory path"
    );
    let mut path = PathBuf::from("/");
    for component in source.components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::ParentDir => {
                path.pop();
            }
            _ => {}
        }
    }
    path.into_os_string()
        .into_string()
        .ok()
        .context("The directory path must be valid UTF-8")
}

fn local_directory(dir: &str) -> Result<String> {
    normalize(dir)?;
    let path = fs::canonicalize(dir).with_context(|| format!("Open directory {dir}"))?;
    ensure!(path.is_dir(), "{dir} is not a directory");
    normalize(
        path.to_str()
            .context("The directory path must be valid UTF-8")?,
    )
}

pub(super) fn local_children(root: &str) -> BTreeSet<String> {
    normalize(root)
        .and_then(|root| Ok(fs::read_dir(root)?))
        .into_iter()
        .flatten()
        .take(SCAN_LIMIT)
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.path().into_os_string().into_string().ok())
        .filter_map(|path| normalize(&path).ok())
        .filter(|path| !basename(path).starts_with('.'))
        .take(DISCOVERY_LIMIT)
        .collect()
}

pub(super) fn basename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}

pub(super) fn edit(host: &str, local: bool, setting: Setting, dir: &str, add: bool) -> Result<()> {
    let dir = if add && local {
        local_directory(dir)?
    } else {
        normalize(dir)?
    };
    config_file::edit(
        &config_file::path("projects.json")?,
        |catalog: &mut Catalog| {
            let (paths, limit) = setting.paths(catalog.hosts.entry(host.into()).or_default());
            let changed = if add {
                ensure!(
                    paths.len() < limit || paths.contains(&dir),
                    "This host is limited to {limit} entries of this kind"
                );
                paths.insert(dir)
            } else {
                paths.remove(&dir)
            };
            Ok(if changed {
                config_file::Edit::Write(())
            } else {
                config_file::Edit::Skip(())
            })
        },
    )?;
    Ok(())
}

fn layout(dir: &str) -> SessionLayoutSpec {
    let mut template = crate::layouts::blank();
    let name = basename(dir).trim();
    template.session_label = Some(if name.is_empty() {
        "Project".into()
    } else {
        name.chars().take(128).collect()
    });
    if let LayoutNodeTemplate::Pane(pane) = &mut template.tabs[0].root {
        pane.cwd = Some(dir.into());
    }
    SessionLayoutSpec {
        template,
        inherited_cwd: None,
    }
}

fn has_session(sessions: &[SessionInfo], id: &str) -> bool {
    sessions.iter().any(|session| session.session_id == id)
}

fn open(
    path: &Path,
    host: &str,
    dir: &str,
    list: impl FnOnce() -> Result<Vec<SessionInfo>>,
    create: impl FnOnce() -> Result<String>,
) -> Result<String> {
    let (_, id) = config_file::edit(path, |catalog: &mut Catalog| {
        let projects = catalog.hosts.entry(host.into()).or_default();
        if let Some(id) = projects.sessions.get(dir)
            && has_session(&list()?, id)
        {
            return Ok(config_file::Edit::Skip(id.clone()));
        }
        let id = create()?;
        projects.sessions.insert(dir.into(), id.clone());
        Ok(config_file::Edit::Write(id))
    })?;
    Ok(id)
}

pub(super) fn first_terminal(view: &SessionView) -> Option<&str> {
    view.windows
        .iter()
        .flat_map(|window| &window.layers)
        .flat_map(|layer| &layer.blocks)
        .find(|pane| pane.flavor == SHELL_FLAVOR)
        .map(|pane| pane.block_id.as_str())
}

pub(super) async fn validate_remote_directory(
    socket: &Path,
    session: &str,
    block: &str,
    dir: &str,
) -> Result<()> {
    tokio::time::timeout(
        Duration::from_secs(3),
        files::list_directories(socket, session, block, dir, 1),
    )
    .await
    .with_context(|| format!("Timed out checking {dir} on Rex"))??;
    Ok(())
}

async fn validate_new_terminal(socket: &Path, session: &str, dir: &str) -> Result<()> {
    let view = call_api(socket, "session.view", Some(session), json!({})).await?;
    let view: SessionView = serde_json::from_value(view).context("Read the new project session")?;
    let block = first_terminal(&view).context("The new project session has no terminal")?;
    validate_remote_directory(socket, session, block, dir).await
}

async fn create_session(
    socket: &Path,
    local: bool,
    terminal: Option<(&str, &str)>,
    dir: &str,
    startup: Option<&[String]>,
    local_default: Option<&[String]>,
) -> Result<String> {
    if !local && let Some((session, block)) = terminal {
        validate_remote_directory(socket, session, block, dir).await?;
    }
    let id = rex_client::workspace::create_host_session(
        socket,
        startup,
        local_default,
        Some(&layout(dir)),
    )
    .await?;
    if !local
        && terminal.is_none()
        && let Err(error) = validate_new_terminal(socket, &id, dir).await
    {
        match call_api(socket, "session.destroy", Some(&id), json!({})).await {
            Ok(_) => return Err(error),
            Err(cleanup) => {
                return Err(
                    error.context(format!("Could not close the new session {id}: {cleanup:#}"))
                );
            }
        }
    }
    Ok(id)
}

pub(super) fn open_session(
    socket: &Path,
    host: &str,
    local: bool,
    terminal: Option<(&str, &str)>,
    dir: &str,
    startup: Option<&[String]>,
) -> Result<String> {
    let dir = normalize(dir)?;
    let runtime = crate::runtime::shared()?;
    open(
        &config_file::path("projects.json")?,
        host,
        &dir,
        || {
            runtime.block_on(async {
                let mut response = call_api(socket, "session.list", None, json!({})).await?;
                let list = response
                    .get_mut("sessions")
                    .context("Rex omitted the session list")?
                    .take();
                let sessions: Option<Vec<_>> =
                    serde_json::from_value(list).context("Read Rex sessions for the project")?;
                Ok(sessions.unwrap_or_default())
            })
        },
        || {
            if local {
                local_directory(&dir)?;
            }
            let default = if local && startup.is_none() {
                crate::shell_integration::prepare();
                crate::shell_integration::command()
            } else {
                None
            };
            runtime.block_on(create_session(
                socket,
                local,
                terminal,
                &dir,
                startup,
                default.as_deref(),
            ))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_without_expanding_shell_syntax() -> Result<()> {
        assert_eq!(
            normalize("/work//team/.././a `b` $HOME/")?,
            "/work/a `b` $HOME"
        );
        assert_eq!(normalize("/../../")?, "/");
        assert!(normalize("~/project").is_err());
        assert!(normalize("/bad\npath").is_err());
        Ok(())
    }

    #[test]
    fn local_discovery_has_one_level_and_excludes_symlinks_and_files() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().to_str().context("test root is UTF-8")?;
        let project = workspace.path().join("project");
        fs::create_dir_all(project.join("nested"))?;
        fs::create_dir(workspace.path().join(".hidden"))?;
        fs::write(workspace.path().join("file"), "")?;
        std::os::unix::fs::symlink(&project, workspace.path().join("alias"))?;
        assert_eq!(
            local_children(root),
            BTreeSet::from([normalize(project.to_str().context("project path")?)?])
        );
        assert_eq!(
            local_directory(
                workspace
                    .path()
                    .join("alias")
                    .to_str()
                    .context("alias path")?
            )?,
            local_directory(project.to_str().context("project path")?)?
        );
        Ok(())
    }

    #[test]
    fn project_identity_survives_session_rename_and_isolates_hosts_and_directories() -> Result<()> {
        let private = tempfile::tempdir()?;
        let path = private.path().join("projects.json");
        let first = "/work/a/repo";
        let same_basename = "/work/b/repo";
        assert_eq!(basename(first), basename(same_basename));
        let not_listed = || Ok(Vec::new());
        assert_eq!(
            open(&path, "ssh://a", first, not_listed, || Ok("a".into()))?,
            "a"
        );
        assert_eq!(
            open(&path, "ssh://a", same_basename, not_listed, || Ok(
                "b".into()
            ))?,
            "b"
        );
        assert_eq!(
            open(&path, "ssh://b", first, not_listed, || Ok("c".into()))?,
            "c"
        );
        let renamed = || {
            Ok(vec![SessionInfo {
                session_id: "a".into(),
                label: "Unrelated session title".into(),
            }])
        };
        assert_eq!(
            open(&path, "ssh://a", first, renamed, || anyhow::bail!(
                "should reuse"
            ))?,
            "a"
        );
        assert!(
            open(
                &path,
                "ssh://a",
                first,
                || anyhow::bail!("server unavailable"),
                || Ok("duplicate".into())
            )
            .is_err()
        );
        assert_eq!(
            open(&path, "ssh://a", first, not_listed, || Ok(
                "replacement".into()
            ))?,
            "replacement"
        );
        let catalog: Catalog = config_file::read(&path)?;
        assert_eq!(
            catalog.host("ssh://a").context("first host")?.sessions[first],
            "replacement"
        );
        assert_eq!(
            catalog.host("ssh://b").context("second host")?.sessions[first],
            "c"
        );
        Ok(())
    }

    #[test]
    fn first_shell_uses_the_literal_project_path() -> Result<()> {
        let dir = "/projects/space and $HOME";
        let spec = layout(dir);
        spec.template.validate()?;
        let LayoutNodeTemplate::Pane(pane) = &spec.template.tabs[0].root else {
            anyhow::bail!("expected a shell");
        };
        assert_eq!(pane.cwd.as_deref(), Some(dir));
        assert!(pane.command.is_none());
        assert!(pane.initial_input.is_none());
        Ok(())
    }
}
