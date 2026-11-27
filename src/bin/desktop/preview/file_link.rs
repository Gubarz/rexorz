use super::{Content, PREVIEW_LIMIT, Source, show_file_error, tokens::file_position};
use anyhow::{Context as _, Result, ensure};
use ashpd::desktop::{ResponseError, open_uri::OpenFileRequest};
use gpui::{App, AppContext, Entity, PromptLevel, Window};
use rex_client::files::{self, TerminalPath};
use ring::digest::{Context, SHA256, digest};
use serde_json::Value;
use std::{
    fs::{self, DirBuilder, File},
    io::{ErrorKind, Read, Seek},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) fn is_file_link(link: &str) -> bool {
    super::url(link).is_none_or(|url| url.scheme() == "file")
}

fn operand(link: &str) -> Result<(String, Option<u32>)> {
    let (path, line) = if let Some(url) = super::url(link).filter(|url| url.scheme() == "file") {
        let line = url.fragment().and_then(|value| value.parse().ok());
        let path = url
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("File URL refers to another host"))?;
        (
            path.into_os_string()
                .into_string()
                .ok()
                .context("Invalid file path")?,
            line,
        )
    } else {
        let (path, line) = file_position(link);
        (path.to_string(), line)
    };
    ensure!(
        !path.is_empty() && !path.chars().any(char::is_control),
        "Invalid terminal file path"
    );
    Ok((path, line))
}

fn process_name_is_proxy(name: &str) -> bool {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let name = name.trim_start_matches('-').to_ascii_lowercase();
    matches!(
        name.trim_end_matches(".exe"),
        "ssh"
            | "mosh"
            | "mosh-client"
            | "telnet"
            | "rlogin"
            | "slogin"
            | "plink"
            | "docker"
            | "docker-compose"
            | "podman"
            | "podman-remote"
            | "kubectl"
            | "oc"
            | "nerdctl"
            | "singularity"
            | "apptainer"
            | "machinectl"
            | "systemd-nspawn"
            | "nsenter"
            | "unshare"
            | "chroot"
            | "tmux"
            | "screen"
    )
}

#[derive(Eq, PartialEq)]
struct Namespace {
    mount: PathBuf,
    root: (u64, u64),
}

impl Namespace {
    fn read(pid: u32) -> Result<Self> {
        let proc = PathBuf::from(format!("/proc/{pid}"));
        let mount = fs::read_link(proc.join("ns/mnt"))?;
        let root = fs::metadata(proc.join("root"))?;
        Ok(Self {
            mount,
            root: (root.dev(), root.ino()),
        })
    }
}

fn verify_source(source: &Source, process: &Value) -> Result<()> {
    let foreground = process
        .get("foreground")
        .filter(|process| process.is_object())
        .unwrap_or(&process["child"]);
    let pid = foreground["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid > 0)
        .context("Rex cannot identify the process running in this terminal")?;
    let ancestry = process["ancestors"].as_array().into_iter().flatten();
    let processes = [foreground, &process["child"]].into_iter().chain(ancestry);
    ensure!(
        !processes
            .flat_map(
                |process| ["name", "path", "invoked_path", "argv0", "script"]
                    .into_iter()
                    .filter_map(|key| process[key].as_str())
            )
            .any(process_name_is_proxy),
        "This terminal is running a separate shell. Connect Rexorz to that host to open its files."
    );
    if source.local {
        let socket = UnixStream::connect(&source.socket)?;
        let server = rustix::net::sockopt::socket_peercred(&socket)?
            .pid
            .as_raw_nonzero()
            .get() as u32;
        let server = Namespace::read(server);
        let shell = Namespace::read(pid);
        let desktop = Namespace::read(std::process::id());
        ensure!(
            server
                .as_ref()
                .ok()
                .zip(shell.as_ref().ok())
                .zip(desktop.as_ref().ok())
                .is_some_and(|((server, shell), desktop)| server == shell && shell == desktop),
            "The terminal’s filesystem differs from the desktop’s filesystem"
        );
    }
    Ok(())
}

struct Resolved {
    entry: TerminalPath,
    line: Option<u32>,
}

fn resolve(source: &Source, links: &[String]) -> Result<Resolved> {
    let operands: Vec<_> = links
        .iter()
        .map(|link| operand(link))
        .collect::<Result<_>>()?;
    let paths: Vec<_> = operands.iter().map(|(path, _)| path.as_str()).collect();
    let entry = crate::workspace_ui::run_file_task(files::resolve_terminal_path(
        &source.socket,
        &source.session,
        &source.block,
        &paths,
        |process| verify_source(source, process),
    ))?;
    if source.local {
        ensure!(
            Path::new(&entry.path).is_absolute(),
            "Rex returned a relative file path"
        );
    }
    let line = operands[entry.index].1;
    Ok(Resolved { entry, line })
}

pub(super) fn read(source: &Source, links: &[String]) -> Result<Content> {
    let Resolved { entry, line } = resolve(source, links)?;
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
    if source.local {
        return super::file_content(Path::new(&entry.path), line);
    }
    let directory = tempfile::tempdir()?;
    let copy = directory.path().join("preview");
    download(source, &entry.path, &copy, PREVIEW_LIMIT)?;
    super::file_content(&copy, line)
}

fn download(source: &Source, remote_path: &str, destination: &Path, limit: u64) -> Result<()> {
    crate::workspace_ui::run_file_task(files::download_limited(
        &source.socket,
        &source.session,
        &source.block,
        remote_path,
        destination,
        limit,
    ))
}

fn open_regular(path: &Path) -> Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "Choose a regular file");
    Ok(file)
}

fn sensitive_name(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "app"
                    | "appimage"
                    | "apk"
                    | "bat"
                    | "cmd"
                    | "com"
                    | "deb"
                    | "desktop"
                    | "dll"
                    | "dmg"
                    | "exe"
                    | "flatpak"
                    | "flatpakref"
                    | "jar"
                    | "js"
                    | "lnk"
                    | "mobileconfig"
                    | "msi"
                    | "msp"
                    | "pkg"
                    | "ps1"
                    | "py"
                    | "reg"
                    | "rpm"
                    | "scr"
                    | "sh"
                    | "snap"
                    | "url"
                    | "vbs"
                    | "webloc"
                    | "xpi"
                    | "zsh"
            )
        })
}

fn needs_confirmation(path: &Path, file: &mut File) -> Result<bool> {
    if sensitive_name(path) || file.metadata()?.mode() & 0o111 != 0 {
        return Ok(true);
    }
    let mut header = [0; 8];
    let size = file.read(&mut header)?;
    file.rewind()?;
    let header = &header[..size];
    Ok([
        &b"#!"[..],
        b"\x7fELF",
        b"MZ",
        b"\xca\xfe\xba\xbe",
        b"\xcf\xfa\xed\xfe",
        b"\xfe\xed\xfa\xcf",
        b"\xed\xab\xee\xdb",
    ]
    .iter()
    .any(|magic| header.starts_with(magic)))
}

fn sha256(bytes: &[u8]) -> String {
    hexadecimal(digest(&SHA256, bytes).as_ref())
}

fn hexadecimal(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn file_digest(mut file: File) -> Result<String> {
    let mut state = Context::new(&SHA256);
    let mut buffer = [0; 32768];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(hexadecimal(state.finish().as_ref()));
        }
        state.update(&buffer[..count]);
    }
}

fn private_dir(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            let metadata = path.symlink_metadata()?;
            ensure!(
                metadata.is_dir()
                    && metadata.uid() == rustix::process::geteuid().as_raw()
                    && metadata.mode() & 0o077 == 0,
                "Downloads folder is not private: {}",
                path.display()
            );
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

fn downloads(source: &Source) -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("Home folder is unavailable")?;
    let download_dir = Command::new("xdg-user-dir")
        .arg("DOWNLOAD")
        .output()
        .ok()
        .filter(|result| result.status.success())
        .and_then(|result| String::from_utf8(result.stdout).ok())
        .map(|path| PathBuf::from(path.trim_end_matches('\n')))
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| Path::new(&home).join("Downloads"));
    fs::create_dir_all(&download_dir)?;
    let root = download_dir.join("Rexorz");
    private_dir(&root)?;
    let host = &source.host;
    let label: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .take(50)
        .collect();
    let folder = root.join(format!("{label}-{}", &sha256(host.as_bytes())[..12]));
    private_dir(&folder)?;
    Ok(folder)
}

fn publish_download(staged: &Path, folder: &Path, name: &str) -> Result<PathBuf> {
    let version = file_digest(open_regular(staged)?)?;
    let root = folder.join(version);
    private_dir(&root)?;
    for number in 1..1000 {
        let path = if number == 1 {
            root.join(name)
        } else {
            let revision = root.join(number.to_string());
            private_dir(&revision)?;
            revision.join(name)
        };
        match fs::hard_link(staged, &path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if open_regular(&path)
                    .and_then(file_digest)
                    .is_ok_and(|existing| root.ends_with(existing))
                {
                    return Ok(path);
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::bail!("Too many previously opened copies in {}", root.display())
}

enum Prepared {
    RemoteFolder(String),
    File {
        path: PathBuf,
        file: File,
        confirm: bool,
    },
}

fn prepare(source: &Source, links: &[String]) -> Result<Prepared> {
    let Resolved { entry, .. } = resolve(source, links)?;
    if source.local && entry.directory {
        let path = PathBuf::from(entry.path);
        let file = File::options()
            .read(true)
            .custom_flags(rustix::fs::OFlags::DIRECTORY.bits() as i32)
            .open(&path)?;
        return Ok(Prepared::File {
            path,
            file,
            confirm: false,
        });
    }
    if entry.directory {
        return Ok(Prepared::RemoteFolder(entry.path));
    }
    let (path, hint) = if source.local {
        let path = PathBuf::from(entry.path);
        let hint = sensitive_name(&path);
        (path.canonicalize()?, hint)
    } else {
        let name = entry
            .path
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !matches!(*name, "" | "." | ".."))
            .context("Rex did not supply a file name")?;
        let folder = downloads(source)?.join(sha256(entry.path.as_bytes()));
        private_dir(&folder)?;
        let staging = tempfile::tempdir_in(&folder)?;
        let file = staging.path().join("download");
        download(source, &entry.path, &file, u64::MAX)?;
        let path = publish_download(&file, &folder, name)?;
        (path, sensitive_name(Path::new(name)))
    };
    let mut file = open_regular(&path)?;
    let confirm = hint || needs_confirmation(&path, &mut file)?;
    Ok(Prepared::File {
        path,
        file,
        confirm,
    })
}

pub(crate) fn open(
    source: Source,
    links: Vec<String>,
    forwards: Option<Entity<crate::forwards::Forwards>>,
    window: &mut Window,
    cx: &mut App,
) {
    let prepared = {
        let source = source.clone();
        cx.background_spawn(async move { prepare(&source, &links) })
    };
    window
        .spawn(cx, async move |cx| match prepared.await {
            Ok(Prepared::RemoteFolder(path)) => {
                let _ = cx.update(|window, cx| {
                    if let Err(error) = super::open(source, vec![path], 0, forwards, cx) {
                        show_file_error(&error, window, cx);
                    }
                });
            }
            Ok(Prepared::File {
                path,
                file,
                confirm,
            }) => {
                if confirm {
                    let Ok(answer) = cx.update(|window, cx| {
                        window.prompt(
                            PromptLevel::Warning,
                            "Open executable or installer?",
                            path.to_str(),
                            &["Cancel", "Open"],
                            cx,
                        )
                    }) else {
                        return;
                    };
                    if answer.await != Ok(1) {
                        return;
                    }
                }
                let opened = launch(path, file).await;
                if let Err(error) = opened {
                    let _ = cx.update(|window, cx| show_file_error(&error, window, cx));
                }
            }
            Err(error) => {
                let _ = cx.update(|window, cx| show_file_error(&error, window, cx));
            }
        })
        .detach();
}

async fn launch(path: PathBuf, file: File) -> Result<()> {
    match OpenFileRequest::default()
        .writable(true)
        .send_file(&file)
        .await
    {
        Ok(request) => match request.response() {
            Ok(()) | Err(ashpd::Error::Response(ResponseError::Cancelled)) => return Ok(()),
            Err(error) => return Err(error.into()),
        },
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => return Ok(()),
        Err(error @ ashpd::Error::Response(_)) => return Err(error.into()),
        Err(_) => {}
    }
    let result = crate::runtime::shared()?
        .spawn_blocking(move || Command::new("xdg-open").arg(path).output())
        .await??;
    ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirms_scripts_executables_and_installers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for (name, contents, confirm) in [
            ("run", &b"#!/bin/bash\necho hi"[..], true),
            ("installer.DEB", b"ordinary bytes", true),
            ("entry.desktop", b"[Desktop Entry]", true),
            ("download", b"\x7fELF", true),
            ("document.txt", b"an editable document", false),
        ] {
            let path = dir.path().join(name);
            fs::write(&path, contents)?;
            assert_eq!(
                needs_confirmation(&path, &mut open_regular(&path)?)?,
                confirm
            );
        }
        Ok(())
    }

    #[test]
    fn edited_downloads_remain_in_place_and_fresh_copies_are_reused() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let staged = folder.path().join("stage");
        fs::write(&staged, b"host content")?;
        let original = publish_download(&staged, folder.path(), "notes.md")?;
        assert_eq!(
            original,
            publish_download(&staged, folder.path(), "notes.md")?
        );
        fs::remove_file(&staged)?;
        fs::write(&staged, b"host content")?;
        fs::write(&original, b"desktop edit")?;
        let next = publish_download(&staged, folder.path(), "notes.md")?;
        assert_ne!(original, next);
        assert_eq!(fs::read(&original)?, b"desktop edit");
        assert_eq!(next, publish_download(&staged, folder.path(), "notes.md")?);
        fs::remove_file(&staged)?;
        fs::write(&staged, b"new host version")?;
        let latest = publish_download(&staged, folder.path(), "notes.md")?;
        assert_ne!(latest, next);
        assert_eq!(fs::read(latest)?, b"new host version");
        Ok(())
    }

    #[test]
    fn recognizes_processes_that_proxy_a_different_filesystem() {
        for name in [
            "/usr/bin/ssh",
            "/usr/bin/docker",
            "C:\\tools\\kubectl.exe",
            "tmux",
        ] {
            assert!(process_name_is_proxy(name));
        }
        assert!(!process_name_is_proxy("ssh-agent"));
        assert!(!process_name_is_proxy("/bin/bash"));
    }
}
