use super::{Content, PREVIEW_LIMIT, Source, file_operand};
use anyhow::{Context as _, Result, ensure};
use gpui::{App, AppContext, Entity, PromptLevel, Task, Window};
use rex_api::files;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) fn read(source: &Source, links: &[String]) -> Result<Content> {
    let operands = links
        .iter()
        .map(|link| file_operand(link, source.local))
        .collect::<Result<Vec<_>>>()?;
    let paths: Vec<_> = operands.iter().map(|(path, _)| path.as_str()).collect();
    let entry = crate::workspace::workspace_ui::run_file_task(files::resolve_terminal_path(
        &source.socket,
        &source.session,
        &source.block,
        &paths,
        |_| Ok(()),
    ))?;
    if entry.directory {
        let directory = crate::workspace::workspace_ui::run_file_task(files::list(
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
    crate::workspace::workspace_ui::run_file_task(files::download_limited(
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
    links: &[String],
    forwards: Option<Entity<crate::workspace::forwards::Forwards>>,
    window: &mut Window,
    cx: &mut App,
) {
    if let Err(error) = super::open(source, links.to_vec(), 0, forwards, cx) {
        super::show_file_error(&error, window, cx);
    }
}

pub(crate) fn open_requested_file(
    source: Source,
    url: &url::Url,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<()>> {
    let operand = super::file_url_operand(url, source.local);
    let host = source.host.clone();
    let prepare = cx.background_spawn(async move { download_for_open(&source, &operand?) });
    window.spawn(cx, async move |cx| {
        let (directory, path, confirm) = prepare.await?;
        if confirm {
            let answer = cx.update(|window, cx| {
                window.prompt(
                    PromptLevel::Warning,
                    "Open executable or installer?",
                    Some(&format!("{}\n{}", host, path.display())),
                    &["Cancel", "Open"],
                    cx,
                )
            })?;
            if answer.await != Ok(1) {
                return Err(rex_api::ApiError::DownloadCancelled.into());
            }
        }
        crate::platform::runtime::shared()?
            .spawn_blocking(move || {
                launch(&path)?;
                let _ = directory.keep();
                Ok(())
            })
            .await?
    })
}

fn download_for_open(source: &Source, remote: &str) -> Result<(tempfile::TempDir, PathBuf, bool)> {
    let entry = crate::workspace::workspace_ui::run_file_task(files::resolve_terminal_path(
        &source.socket,
        &source.session,
        &source.block,
        &[remote],
        |_| Ok(()),
    ))?;
    ensure!(!entry.directory, "Choose a regular file");
    let name = entry
        .path
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !matches!(*name, "" | "." | "..") && !name.chars().any(char::is_control))
        .context("Invalid file name")?;
    let name = download_name(name);
    let root = std::env::home_dir()
        .context("Home directory is unavailable")?
        .join("Downloads")
        .join("Rexorz");
    std::fs::create_dir_all(&root)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix("open-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let directory = builder.tempdir_in(root)?;
    let path = directory.path().join(name);
    crate::workspace::workspace_ui::run_file_task(files::download(
        &source.socket,
        &source.session,
        &source.block,
        &entry.path,
        &path,
    ))?;
    let mut header = [0; 8];
    let length = File::open(&path)?.read(&mut header)?;
    let confirm = super::sensitive_name(&path) || super::sensitive_header(&header[..length]);
    Ok((directory, path, confirm))
}

#[cfg(windows)]
fn download_name(name: &str) -> String {
    let name = name
        .trim_end_matches([' ', '.'])
        .replace(['<', '>', ':', '"', '|', '?', '*'], "_");
    // Win32 resolves reserved device names even when they have an extension.
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let numbered_device = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    if name.is_empty()
        || numbered_device
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
        )
    {
        format!("rex-{name}")
    } else {
        name
    }
}

#[cfg(not(windows))]
fn download_name(name: &str) -> String {
    name.to_owned()
}

#[cfg(target_os = "macos")]
fn launch(path: &Path) -> Result<()> {
    let result = std::process::Command::new("/usr/bin/open")
        .arg(path)
        .output()?;
    ensure!(
        result.status.success(),
        "Opening {}: {}",
        path.display(),
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(())
}

#[cfg(windows)]
fn launch(path: &Path) -> Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let path_wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // The path is a single, NUL-terminated filename. No parameters or shell command are passed.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            windows_sys::w!("open"),
            path_wide.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    ensure!(
        result > 32,
        "Opening {} failed (ShellExecute error {result})",
        path.display()
    );
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::download_name;

    #[test]
    fn keeps_regular_names_and_neutralizes_device_names_and_streams() {
        assert_eq!(download_name("Annual report.pdf"), "Annual report.pdf");
        assert_eq!(download_name("a:b.txt"), "a_b.txt");
        assert_eq!(download_name("NUL .pdf"), "rex-NUL .pdf");
        assert_eq!(download_name("coM¹.cmd"), "rex-coM¹.cmd");
        assert_eq!(download_name("readme.txt. "), "readme.txt");
    }
}
