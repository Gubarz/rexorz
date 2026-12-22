//! Browse the terminal's filesystem and upload desktop files to its host.
mod composer;
use super::picker::Choice;
use super::*;
use crate::settings::options::desktop::RECENTS;
use anyhow::{Context as _, Result, ensure};
use rex_api::files;
use std::{future::Future, path::Path};
use tokio::sync::{oneshot, watch};

pub(crate) fn run_file_task<T, E>(task: impl Future<Output = Result<T, E>>) -> Result<T>
where
    E: Into<anyhow::Error>,
{
    crate::platform::runtime::shared()?
        .block_on(task)
        .map_err(Into::into)
}

#[derive(Clone)]
struct Target {
    origin: HostId,
    socket: PathBuf,
    session: String,
    block: String,
    host: String,
}

struct Completion(Option<(WorkspaceCommands, String)>);
impl Completion {
    fn take(ui: &mut WorkspaceUi) -> Self {
        Self(
            ui.external_call
                .take()
                .zip(ui.connection.session.commands.clone())
                .map(|(r, c)| (c, r.call_id)),
        )
    }
    fn finish(self, result: Result<()>) -> Option<String> {
        self.finish_with_code("failed", result)
    }

    fn finish_with_code(mut self, code: &str, result: Result<()>) -> Option<String> {
        let error = result.err().map(|e| format!("{e:#}"));
        if let Some((c, id)) = self.0.take() {
            let outcome = match &error {
                Some(message) => Err((code, message.as_str())),
                None => Ok(Value::Null),
            };
            let _ = c.reply_perform(id, outcome);
        }
        error
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        if let Some((c, id)) = self.0.take() {
            let _ = c.reply_perform(id, Err(("cancelled", "File selection cancelled")));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileOperation {
    InsertPath,
    ChangeDirectory,
    Download,
}

impl FileOperation {
    fn chooser_label(self) -> &'static str {
        match self {
            Self::InsertPath => "Insert",
            Self::ChangeDirectory => "Go to",
            Self::Download => "Download",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DownloadId {
    host: HostId,
    id: uuid::Uuid,
}

struct DownloadChoice {
    id: DownloadId,
    picker: Option<uuid::Uuid>,
}

impl DownloadChoice {
    fn can_start(&self, foreground: HostId, picker: Option<uuid::Uuid>) -> bool {
        self.id.host == foreground && (picker.is_none() || picker == self.picker)
    }
}

struct DownloadRequest {
    id: DownloadId,
    target: Target,
    path: String,
}

#[derive(Default)]
pub(super) struct PendingDownloads {
    choosers: HashMap<HostId, uuid::Uuid>,
    transfers: HashMap<HostId, uuid::Uuid>,
}

#[derive(Debug, PartialEq, Eq)]
struct DownloadPresentation {
    host: HostId,
    close_progress: bool,
}

impl PendingDownloads {
    fn begin_choice(&mut self, host: HostId, picker: Option<uuid::Uuid>) -> DownloadChoice {
        let id = DownloadId {
            host,
            id: uuid::Uuid::new_v4(),
        };
        self.choosers.insert(host, id.id);
        DownloadChoice { id, picker }
    }

    fn finish_choice(&mut self, download: DownloadId) -> bool {
        if self.choosers.get(&download.host) != Some(&download.id) {
            return false;
        }
        self.choosers.remove(&download.host);
        true
    }

    fn start_transfer(&mut self, download: DownloadId) {
        self.transfers.insert(download.host, download.id);
    }

    fn finish(
        &mut self,
        download: DownloadId,
        foreground: HostId,
        picker: Option<DownloadId>,
    ) -> Option<DownloadPresentation> {
        if self.transfers.get(&download.host) != Some(&download.id) {
            return None;
        }
        self.transfers.remove(&download.host);
        Some(DownloadPresentation {
            host: download.host,
            close_progress: foreground == download.host && picker == Some(download),
        })
    }
}

pub(super) struct Download {
    id: DownloadId,
    pub(super) name: String,
    progress: watch::Receiver<files::DownloadProgress>,
    _cancel: oneshot::Sender<()>,
    _refresh: gpui::Task<()>,
}

impl Download {
    pub(super) fn description(&self) -> String {
        let progress = *self.progress.borrow();
        let measured = |bytes: u64| format!("{:.1} MiB", bytes as f64 / (1024. * 1024.));
        if let Some(size) = progress.expected.filter(|&size| size >= progress.received) {
            format!("{} of {}", measured(progress.received), measured(size))
        } else if progress.received == 0 {
            "Connecting…".into()
        } else {
            format!("{} received", measured(progress.received))
        }
    }
}

fn completion_suffix<'a>(query: &str, title: &'a str, path: &str) -> Option<&'a str> {
    if query.is_empty() || Path::new(path).file_name()? != title.trim_end_matches('/') {
        return None;
    }
    title
        .strip_prefix(query)
        .filter(|suffix| !suffix.is_empty())
}

#[test]
fn path_completion_only_suggests_the_remaining_entry_name() {
    let name = "test space 界日.txt";
    let path = "/tmp/test space 界日.txt";
    assert_eq!(
        completion_suffix("test space 界", name, path),
        Some("日.txt")
    );
    assert_eq!(
        completion_suffix("test ", name, path),
        Some("space 界日.txt")
    );
    assert_eq!(
        completion_suffix("dir", "directory/", "/tmp/directory"),
        Some("ectory/")
    );
    for query in ["", "space", name] {
        assert_eq!(completion_suffix(query, name, path), None);
    }
    assert_eq!(completion_suffix("Ins", "Insert /tmp", "/tmp"), None);
}

pub(super) struct Browser {
    target: Target,
    operation: FileOperation,
    directory: Option<files::Directory>,
    current: String,
    generation: u64,
    pending: Completion,
    loading: bool,
}
impl Browser {
    pub(super) fn path_completion(&self, query: &str, row: &Choice) -> Option<String> {
        if self.operation != FileOperation::InsertPath || self.loading {
            return None;
        }
        completion_suffix(query, &row.title, row.args.get("path")?.as_str()?).map(str::to_owned)
    }

    pub(super) fn block(&self) -> &str {
        &self.target.block
    }
    pub(super) fn session(&self) -> &str {
        &self.target.session
    }
    pub(super) fn title(&self) -> &str {
        match self.operation {
            FileOperation::ChangeDirectory => "Go to Directory…",
            FileOperation::InsertPath => "Insert Path…",
            FileOperation::Download => "Choose a file on the terminal’s host",
        }
    }
}

impl WorkspaceUi {
    fn file_target(&self, cx: &gpui::App) -> Option<Target> {
        let state = self.connection.session.state.as_ref()?.view.as_ref()?;
        let block = self.active_id()?;
        self.connection
            .pane_registry
            .terminals
            .contains_key(block)
            .then(|| Target {
                origin: self.connection.identity.id,
                socket: self.connection.identity.socket.clone(),
                session: state.session_id.clone(),
                block: block.to_owned(),
                host: cx
                    .global::<crate::workspace::hosts::RemoteHosts>()
                    .lease(&self.connection.identity.socket)
                    .map_or_else(
                        || {
                            self.connection
                                .identity
                                .socket
                                .to_string_lossy()
                                .into_owned()
                        },
                        |h| h.endpoint().to_owned(),
                    ),
            })
    }

    pub(super) fn can_file_action(&self, action: &str) -> Option<bool> {
        let terminal = self
            .active_id()
            .is_some_and(|b| self.connection.pane_registry.terminals.contains_key(b));
        match action {
            "client.quick_look" => Some(terminal),
            "client.composer.open"
            | "pane.insert_file"
            | "pane.insert_photo"
            | "pane.insert_path"
            | "pane.download"
            | "pane.go_to_directory" => Some(
                terminal
                    && self.connection.session.commands.is_some()
                    && !self.connection.identity.read_only
                    && self.copy_input.is_none(),
            ),
            _ => None,
        }
    }

    pub(super) fn perform_file_action(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.can_file_action(action).is_none() {
            return false;
        }
        let Some(target) = self.file_target(cx) else {
            return true;
        };
        let pending = Completion::take(self);
        if action == "client.composer.open" {
            let error = pending.finish(composer::open(target, cx));
            self.connection_notice(error, cx);
            return true;
        }
        let cwd = self
            .tab()
            .and_then(|t| {
                Self::blocks(t)
                    .into_iter()
                    .find(|(b, _)| b.block_id == target.block)
            })
            .and_then(|(b, _)| self.connection.session.state.as_ref()?.pane_cwd(b))
            .map(str::to_string);
        if action == "client.quick_look" {
            let outcome = (|| {
                let pane = self
                    .connection
                    .pane_registry
                    .terminals
                    .get(&target.block)
                    .context("No terminal selected")?
                    .read(cx);
                let source = pane
                    .preview_source(cx)
                    .context("Wait for the terminal to connect")?;
                let forwards = pane.endpoint.remote_forwards.clone();
                let mut links = pane
                    .frame
                    .as_ref()
                    .map_or_else(Vec::new, |frame| frame.visible_links());
                let mut pointer = pane.links_at_pointer(window.mouse_position()).into_iter();
                let selected = pointer.next().map_or(0, |link| {
                    links
                        .iter()
                        .position(|item| item == &link)
                        .unwrap_or_else(|| {
                            links.insert(0, link);
                            0
                        })
                });
                crate::terminal::preview::open_with_pointer(
                    source,
                    links,
                    selected,
                    pointer.collect(),
                    forwards,
                    cx,
                )
            })();
            let error = pending.finish(outcome);
            self.connection_notice(error, cx);
            return true;
        }
        if let Some(operation) = match action {
            "pane.insert_path" => Some(FileOperation::InsertPath),
            "pane.go_to_directory" => Some(FileOperation::ChangeDirectory),
            "pane.download" => Some(FileOperation::Download),
            _ => None,
        } {
            if let Some(path) = args.get("path") {
                if let Some(path) = path.as_str().filter(|p| !p.is_empty()) {
                    self.use_terminal_path(target, path.into(), operation, pending, window, cx);
                } else {
                    self.connection_notice(
                        pending.finish(Err(anyhow::anyhow!("Expected a nonempty path"))),
                        cx,
                    );
                }
                return true;
            }
            self.open_sheet(Sheet::Browser, String::new(), window, cx);
            if let Some(p) = self.picker.as_mut().filter(|p| p.kind == Sheet::Browser) {
                p.browser = Some(Browser {
                    target,
                    operation,
                    current: String::new(),
                    directory: None,
                    generation: 0,
                    pending,
                    loading: true,
                });
                self.load_directory(cwd.unwrap_or_else(|| ".".into()), String::new(), window, cx);
            }
            return true;
        }
        let photos = action == "pane.insert_photo";
        if args.get("paths").is_some() {
            match explicit_paths(&args["paths"]) {
                Ok(paths) => self.upload_selected(target, paths, photos, pending, window, cx),
                Err(e) => self.connection_notice(pending.finish(Err(e)), cx),
            }
        } else {
            // The portal supplies host-accessible paths, including document-portal grants.
            #[cfg(target_os = "linux")]
            let choice = cx.background_spawn(async move { choose_files(photos).await });
            #[cfg(not(target_os = "linux"))]
            let choice = cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some(
                    if photos {
                        "Insert Photo"
                    } else {
                        "Insert File"
                    }
                    .into(),
                ),
            });
            cx.spawn_in(window, async move |view, cx| {
                #[cfg(target_os = "linux")]
                let result = choice.await;
                #[cfg(not(target_os = "linux"))]
                let result = choice
                    .await
                    .context("Select files")
                    .and_then(|paths| paths)
                    .map(Option::unwrap_or_default);
                let _ = view.update_in(cx, |ui, window, cx| match result {
                    Ok(paths)
                        if !paths.is_empty()
                            && ui.file_target(cx).is_some_and(|t| {
                                t.session == target.session && t.block == target.block
                            })
                            && !ui.connection.identity.read_only =>
                    {
                        ui.upload_selected(target, paths, photos, pending, window, cx)
                    }
                    Ok(_) => drop(pending),
                    Err(e) => ui.connection_notice(pending.finish(Err(e)), cx),
                });
            })
            .detach();
        }
        true
    }

    fn upload_selected(
        &mut self,
        target: Target,
        paths: Vec<PathBuf>,
        photos: bool,
        pending: Completion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let validate = cx.background_spawn(async move {
            if photos {
                for path in &paths {
                    ensure!(photo(path)?, "Select an image file: {}", path.display());
                }
            }
            Ok::<_, anyhow::Error>(paths)
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = async {
                let paths = validate.await?;
                let upload = view.update_in(cx, |ui, window, cx| {
                    let host = ui
                        .host_connection_mut(target.origin)
                        .context("Host disconnected")?;
                    ensure!(!host.identity.read_only, "This host is read-only");
                    let pane = host
                        .pane_registry
                        .terminals
                        .get(&target.block)
                        .context("Terminal closed")?;
                    Ok::<_, anyhow::Error>(
                        pane.update(cx, |pane, cx| pane.upload_paths(paths, window, cx)),
                    )
                })??;
                upload.await
            }
            .await;
            let error = pending.finish(result);
            let _ = view.update_in(cx, |ui, _, cx| ui.connection_notice(error, cx));
        })
        .detach();
    }

    fn use_terminal_path(
        &mut self,
        target: Target,
        path: String,
        operation: FileOperation,
        pending: Completion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if operation == FileOperation::Download {
            self.choose_download_path(target, path, pending, window, cx);
            return;
        }
        let cd = operation == FileOperation::ChangeDirectory;
        let remember = !cd && cx.global::<Preferences>().flag(RECENTS);
        let name = path.clone();
        let host = target.host.clone();
        let work = cx.background_spawn(async move {
            run_file_task(async {
                if cd {
                    files::change_directory(&target.socket, &target.session, &target.block, &path)
                        .await
                } else {
                    files::insert_path(&target.socket, &target.session, &target.block, &path).await
                }
            })
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = work.await;
            let _ = view.update_in(cx, |ui, _, cx| {
                let result = result.and_then(|()| {
                    if remember {
                        cx.global::<Preferences>()
                            .set(Change::RecentPath { host, path: name })
                    } else {
                        Ok(())
                    }
                });
                ui.connection_notice(pending.finish(result), cx);
            });
        })
        .detach();
    }

    fn choose_download_path(
        &mut self,
        target: Target,
        path: String,
        pending: Completion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name: String = Path::new(&path)
            .file_name()
            .and_then(|part| part.to_str())
            .unwrap_or("download")
            .chars()
            .filter(|character| !character.is_control())
            .collect();
        let name = if name.is_empty() { "download" } else { &name };
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let downloads = home.join("Downloads");
        let folder = if downloads.is_dir() {
            &downloads
        } else {
            &home
        };
        let chooser = cx.prompt_for_new_path(folder, Some(name));
        let choice = self
            .downloads
            .begin_choice(target.origin, self.picker.as_ref().map(|picker| picker.id));
        cx.spawn_in(window, async move |view, cx| {
            let result = chooser
                .await
                .map_err(anyhow::Error::from)
                .and_then(|value| value);
            let _ = view.update_in(cx, |ui, window, cx| {
                let current = ui.downloads.finish_choice(choice.id);
                match result {
                    Ok(Some(destination))
                        if current
                            && choice.can_start(
                                ui.connection.identity.id,
                                ui.picker.as_ref().map(|picker| picker.id),
                            ) =>
                    {
                        let request = DownloadRequest {
                            id: choice.id,
                            target,
                            path,
                        };
                        ui.start_download(request, destination, pending, window, cx);
                    }
                    Ok(_) => drop(pending),
                    Err(error) => {
                        let message = pending.finish(Err(error));
                        if current && let Some(message) = message {
                            ui.download_notice(choice.id.host, message, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn start_download(
        &mut self,
        request: DownloadRequest,
        destination: PathBuf,
        pending: Completion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let DownloadRequest { id, target, path } = request;
        let name = destination
            .file_name()
            .unwrap_or(destination.as_os_str())
            .to_string_lossy()
            .into_owned();
        let (cancel, cancelled) = oneshot::channel();
        let (update, progress) = watch::channel(files::DownloadProgress::default());
        let previous_picker = self.picker.as_ref().map(|picker| picker.id);
        self.open_sheet(Sheet::DownloadProgress, String::new(), window, cx);
        let Some(picker) = self.picker.as_mut().filter(|picker| {
            picker.kind == Sheet::DownloadProgress && Some(picker.id) != previous_picker
        }) else {
            return;
        };
        self.downloads.start_transfer(id);
        let refresh = cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(160))
                    .await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        picker.download = Some(Download {
            id,
            name,
            progress,
            _cancel: cancel,
            _refresh: refresh,
        });
        let saved = destination.display().to_string();
        let task = cx.background_spawn(async move {
            let runtime = crate::platform::runtime::shared()?;
            Ok::<_, anyhow::Error>(runtime.block_on(files::download_new_file(
                &target.socket,
                &target.session,
                &target.block,
                &path,
                &destination,
                cancelled,
                |progress| {
                    update.send_replace(progress);
                },
            )))
        });
        cx.spawn_in(window, async move |view, cx| {
            let outcome = task.await;
            let code = if matches!(&outcome, Ok(Err(error)) if matches!(
                error.without_context(), rex_api::ApiError::DownloadCancelled
            )) {
                "cancelled"
            } else {
                "failed"
            };
            let message = pending
                .finish_with_code(code, outcome.and_then(|result| result.map_err(Into::into)))
                .unwrap_or_else(|| format!("Saved {saved}"));
            let _ = view.update_in(cx, |ui, window, cx| {
                ui.finish_download(id, message, window, cx);
            });
        })
        .detach();
    }

    fn finish_download(
        &mut self,
        id: DownloadId,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picker = self
            .picker
            .as_ref()
            .and_then(|picker| picker.download.as_ref())
            .map(|download| download.id);
        let Some(presentation) = self
            .downloads
            .finish(id, self.connection.identity.id, picker)
        else {
            return;
        };
        self.download_notice(presentation.host, message, cx);
        if presentation.close_progress {
            self.close_sheet(window, cx);
        }
    }

    fn download_notice(&mut self, origin: HostId, message: String, cx: &mut Context<Self>) {
        if let Some(host) = self.host_connection_mut(origin) {
            host.session.notice = Some(message);
            cx.notify();
        }
    }

    fn load_directory(
        &mut self,
        path: String,
        prefix: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        let Some(b) = p.browser.as_mut() else { return };
        b.generation += 1;
        b.current = path.clone();
        b.loading = true;
        b.directory = None;
        p.query = prefix.clone();
        p.selection = p.query.encode_utf16().count()..p.query.encode_utf16().count();
        p.chosen = 0;
        p.key_error = None;
        let (target, generation, files_allowed) = (
            b.target.clone(),
            b.generation,
            b.operation != FileOperation::ChangeDirectory,
        );
        let block = target.block.clone();
        let requested_path = path.clone();
        let task = cx.background_spawn(async move {
            run_file_task(files::list(
                &target.socket,
                &target.session,
                &target.block,
                &path,
                &prefix,
                files_allowed,
            ))
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |ui, _, cx| {
                if let Some(p) = ui.picker.as_mut()
                    && let Some(b) = p.browser.as_mut()
                    && b.target.block == block
                    && b.generation == generation
                    && b.current == requested_path
                {
                    b.loading = false;
                    match result {
                        Ok(d) => {
                            b.current = d.path.clone();
                            b.directory = Some(d);
                        }
                        Err(e) => p.key_error = Some(format!("{e:#}")),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn file_rows(&self, cx: &gpui::App) -> Vec<Choice> {
        let Some(p) = &self.picker else { return vec![] };
        let Some(b) = &p.browser else { return vec![] };
        let row = |title: String, action: &str, path: &str| Choice {
            title,
            action: action.into(),
            args: json!({"path":path}),
        };
        let mut rows = Vec::new();
        let prefs = cx.global::<Preferences>();
        if b.operation == FileOperation::InsertPath
            && prefs.flag(RECENTS)
            && let Some(recent) = prefs.recent_paths.get(&b.target.host)
        {
            for path in recent {
                rows.push(row(format!("Recent · {path}"), "choose", path));
            }
        }
        if let Some(d) = &b.directory {
            if b.operation != FileOperation::Download {
                rows.push(row(
                    format!("{} {}", b.operation.chooser_label(), d.path),
                    "choose",
                    &d.path,
                ));
            }
            if let Some(parent) = Path::new(&d.path).parent().and_then(Path::to_str) {
                rows.push(row(format!("↑  {parent}"), "browse", parent));
            }
            if d.home != d.path {
                rows.push(row(format!("Home · {}", d.home), "browse", &d.home));
            }
            for e in &d.entries {
                rows.push(row(
                    if e.directory {
                        format!("{}/", e.name)
                    } else {
                        e.name.clone()
                    },
                    if e.directory { "browse" } else { "choose" },
                    &e.path,
                ));
            }
            if d.truncated && !p.query.is_empty() {
                rows.push(row(
                    format!("Search this folder for {}", p.query),
                    "search",
                    &d.path,
                ));
            }
        }
        if !b.loading && !p.query.is_empty() && (p.query.contains('/') || p.query == "~") {
            rows.push(row(format!("Browse {}", p.query), "browse", &p.query));
            rows.push(row(
                format!("{} {}", b.operation.chooser_label(), p.query),
                "choose",
                &p.query,
            ));
        }
        rows
    }

    pub(super) fn choose_file_row(
        &mut self,
        row: &Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        let Some(b) = p.browser.as_mut() else { return };
        let Some(raw) = row.args["path"].as_str() else {
            return;
        };
        let path = if !raw.starts_with(['/', '~']) {
            Path::new(&b.current)
                .join(raw)
                .to_string_lossy()
                .into_owned()
        } else {
            raw.to_string()
        };
        match row.action.as_str() {
            "browse" => self.load_directory(path, String::new(), window, cx),
            "search" => {
                let query = p.query.clone();
                self.load_directory(path, query, window, cx);
            }
            "choose" => {
                let Some(browser) = p.browser.take() else {
                    return;
                };
                self.close_sheet(window, cx);
                self.use_terminal_path(
                    browser.target,
                    path,
                    browser.operation,
                    browser.pending,
                    window,
                    cx,
                );
            }
            _ => (),
        }
    }
}

fn explicit_paths(value: &Value) -> Result<Vec<PathBuf>> {
    let list = value
        .as_array()
        .context("paths must be a list of local file paths")?;
    ensure!(!list.is_empty(), "Choose at least one file");
    list.iter()
        .map(|p| {
            p.as_str()
                .filter(|s| Path::new(s).is_absolute())
                .map(PathBuf::from)
                .context("Expected an absolute local file path")
        })
        .collect()
}

#[cfg(target_os = "linux")]
async fn choose_files(photos: bool) -> Result<Vec<PathBuf>> {
    use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
    let mut dialog = SelectedFiles::open_file()
        .title(if photos {
            "Insert Photo"
        } else {
            "Insert File"
        })
        .multiple(true)
        .modal(true);
    if photos {
        dialog = dialog.filter(FileFilter::new("Photos").mimetype("image/*"));
    }
    let request = dialog.send().await?;
    match request.response() {
        Ok(response) => response
            .uris()
            .iter()
            .map(|uri| {
                url::Url::parse(uri.as_str())?
                    .to_file_path()
                    .map_err(|_| anyhow::anyhow!("The file chooser did not return a local path"))
            })
            .collect(),
        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn photo(path: &Path) -> Result<bool> {
    use std::{fs::File, io::Read};
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    #[cfg(windows)]
    if !path.metadata()?.is_file() {
        return Ok(false);
    }
    let file = options
        .open(path)
        .with_context(|| format!("Opening {}", path.display()))?;
    if !file.metadata()?.is_file() {
        return Ok(false);
    }
    let mut header = Vec::new();
    file.take(512).read_to_end(&mut header)?;
    if image::guess_format(&header).is_ok() {
        return Ok(true);
    }
    // Keep formats outside the image crate's signature table selectable.
    Ok(path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "heic" | "heif" | "avif" | "svg" | "jxl" | "dng"
        )
    }))
}

#[cfg(test)]
mod download_tests {
    use super::*;

    #[test]
    fn result_after_switching_hosts_only_notifies_the_original_host() {
        let mut downloads = PendingDownloads::default();
        let previous = downloads.begin_choice(HostId(1), None).id;
        let current = downloads.begin_choice(HostId(2), None).id;
        for id in [previous, current] {
            assert!(downloads.finish_choice(id));
            downloads.start_transfer(id);
        }
        assert_eq!(
            downloads.finish(previous, current.host, Some(current)),
            Some(DownloadPresentation {
                host: previous.host,
                close_progress: false,
            })
        );
        assert!(
            downloads
                .finish(current, current.host, Some(current))
                .is_some()
        );
    }

    #[test]
    fn result_after_replacing_a_picker_leaves_the_new_picker_open() {
        let mut downloads = PendingDownloads::default();
        let host = HostId(1);
        let previous = downloads.begin_choice(host, None).id;
        assert!(downloads.finish_choice(previous));
        downloads.start_transfer(previous);
        assert_eq!(
            downloads.finish(previous, host, None),
            Some(DownloadPresentation {
                host,
                close_progress: false,
            })
        );

        let old = downloads.begin_choice(host, None).id;
        assert!(downloads.finish_choice(old));
        downloads.start_transfer(old);
        let current = downloads.begin_choice(host, None).id;
        assert!(downloads.finish_choice(current));
        downloads.start_transfer(current);
        assert_eq!(downloads.finish(old, host, Some(current)), None);
        assert_eq!(
            downloads.finish(current, host, Some(current)),
            Some(DownloadPresentation {
                host,
                close_progress: true,
            })
        );
        assert_eq!(downloads.finish(current, host, Some(current)), None);
    }

    #[test]
    fn pending_or_cancelled_chooser_leaves_an_existing_transfer_tracked() {
        let host = HostId(1);
        for cancel_first in [false, true] {
            let mut downloads = PendingDownloads::default();
            let running = downloads.begin_choice(host, None).id;
            assert!(downloads.finish_choice(running));
            downloads.start_transfer(running);
            let superseded = downloads.begin_choice(host, None).id;
            let chooser = downloads.begin_choice(host, None).id;
            assert!(!downloads.finish_choice(superseded));
            if cancel_first {
                assert!(downloads.finish_choice(chooser));
            }
            assert_eq!(
                downloads.finish(running, host, Some(running)),
                Some(DownloadPresentation {
                    host,
                    close_progress: true,
                })
            );
            if !cancel_first {
                assert!(downloads.finish_choice(chooser));
            }
        }
    }

    #[test]
    fn save_chooser_accepts_only_its_own_picker_or_an_empty_window() {
        let host = HostId(1);
        let picker = uuid::Uuid::new_v4();
        let mut downloads = PendingDownloads::default();
        let chooser = downloads.begin_choice(host, Some(picker));
        assert!(chooser.can_start(host, Some(picker)));
        assert!(chooser.can_start(host, None));
        assert!(!chooser.can_start(host, Some(uuid::Uuid::new_v4())));
        assert!(!chooser.can_start(HostId(2), None));
        let chooser = downloads.begin_choice(host, None);
        assert!(!chooser.can_start(host, Some(picker)));
    }
}
