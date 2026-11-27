use super::{Content, PREVIEW_LIMIT, Source, tokens::file_position};
use anyhow::{Context as _, Result, ensure};
use gpui::{App, Entity, Window};
use rex_client::files;
use std::path::Path;

pub(crate) fn is_file_link(link: &str) -> bool {
    Path::new(link).is_absolute() || super::url(link).is_none_or(|url| url.scheme() == "file")
}

pub(super) fn read(source: &Source, links: &[String]) -> Result<Content> {
    let operands = links
        .iter()
        .map(|link| {
            let (path, line) = file_position(link);
            let path = if let Some(url) = super::url(path).filter(|url| url.scheme() == "file") {
                url.to_file_path()
                    .ok()
                    .and_then(|path| path.into_os_string().into_string().ok())
                    .context("Invalid file URL")?
            } else {
                path.to_owned()
            };
            ensure!(
                !path.is_empty() && !path.chars().any(char::is_control),
                "Invalid terminal file path"
            );
            Ok((path, line))
        })
        .collect::<Result<Vec<_>>>()?;
    let paths: Vec<_> = operands.iter().map(|(path, _)| path.as_str()).collect();
    let entry = crate::workspace_ui::run_file_task(files::resolve_terminal_path(
        &source.socket,
        &source.session,
        &source.block,
        &paths,
        |_| Ok(()),
    ))?;
    if entry.directory {
        let directory = crate::workspace_ui::run_file_task(files::list(
            &source.socket,
            &source.session,
            &source.block,
            &entry.path,
            "",
            true,
        ))?;
        return Ok(Content::Directory(directory));
    }
    let directory = tempfile::tempdir()?;
    let copy = directory.path().join("preview");
    crate::workspace_ui::run_file_task(files::download_limited(
        &source.socket,
        &source.session,
        &source.block,
        &entry.path,
        &copy,
        PREVIEW_LIMIT,
    ))?;
    super::file_content(&copy, operands[entry.index].1)
}

pub(crate) fn open(
    source: Source,
    links: Vec<String>,
    forwards: Option<Entity<crate::forwards::Forwards>>,
    window: &mut Window,
    cx: &mut App,
) {
    if let Err(error) = super::open(source, links, 0, forwards, cx) {
        super::show_file_error(&error, window, cx);
    }
}
