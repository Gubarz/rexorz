use super::{Command, WorkspaceUpdate};
use crate::config::custom_actions::{
    self, Capture, Cwd, Failure, PasteMode, Placement, Side, Spec, Target,
};
use anyhow::{Context, Result, ensure};
use rex_api::{
    files::download_limited,
    workspace::{
        ActionPane, ActionPlacement, SHELL_FLAVOR, SessionView, TerminalExit, Workspace,
        WorkspaceState,
    },
};
use serde_json::json;
use std::{
    collections::HashMap,
    fs::OpenOptions,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::{NamedTempFile, TempDir};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::JoinSet,
};

const MAX_RUNNING_ACTIONS: usize = 32;
const REMOTE_RUN: &str = r#"dir=$1
shift
umask 077
mkdir -m 700 -- "$dir" || exit $?
: > "$dir/output" || { rmdir -- "$dir"; exit 1; }
trap 'rm -f -- "$dir/output"; rmdir -- "$dir"; exit 130' HUP INT TERM
"$@"
status=$?
trap '' HUP
( n=0; while [ -d "$dir" ] && [ "$n" -lt 120 ]; do sleep 1; n=$((n + 1)); done
  if [ -d "$dir" ]; then rm -f -- "$dir/output"; rmdir -- "$dir"; fi ) </dev/null >/dev/null 2>&1 &
exit "$status"
"#;
const REMOTE_CLEANUP: &str = "rm -f -- \"$1/output\" && { rmdir -- \"$1\" || [ ! -e \"$1\" ]; }";

pub(crate) struct Run {
    pub spec: Spec,
    pub session: String,
    pub window: String,
    pub prior: String,
    pub host: String,
    pub remote: bool,
}

enum Output {
    None,
    Local { file: NamedTempFile, _dir: TempDir },
    Remote(String),
}

impl Output {
    fn prepare(run: &Run) -> Result<Self> {
        if run.spec.capture != Capture::OutputFile {
            return Ok(Self::None);
        }
        if run.remote {
            return Ok(Self::Remote(format!(
                "/tmp/rexorz-out-{}",
                uuid::Uuid::new_v4()
            )));
        }
        let root = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        let dir = tempfile::Builder::new()
            .prefix("rexorz-action-")
            .tempdir_in(root)?;
        Ok(Self::Local {
            file: NamedTempFile::new_in(&dir)?,
            _dir: dir,
        })
    }

    fn command(&self, command: &[String], cwd: &str) -> Result<Vec<String>> {
        Ok(match self {
            Self::None => custom_actions::env_command(command, None, cwd),
            Self::Local { file, .. } => custom_actions::env_command(
                command,
                Some(file.path().to_str().context("Non-UTF-8 action file path")?),
                cwd,
            ),
            Self::Remote(dir) => [
                "/bin/sh".into(),
                "-c".into(),
                REMOTE_RUN.into(),
                "rexorz-action".into(),
                dir.clone(),
            ]
            .into_iter()
            .chain(custom_actions::env_command(
                command,
                Some(&format!("{dir}/output")),
                cwd,
            ))
            .collect(),
        })
    }

    async fn read(&self, socket: &Path, pane: &ActionPane) -> Result<String> {
        let data = match self {
            Self::None => return Ok(String::new()),
            Self::Local { file, .. } => {
                let path = file.path().to_owned();
                tokio::task::spawn_blocking(move || {
                    let mut options = OpenOptions::new();
                    options.read(true);
                    #[cfg(unix)]
                    {
                        use rustix::fs::OFlags;
                        use std::os::unix::fs::OpenOptionsExt;
                        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
                    }
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::OpenOptionsExt;
                        options.custom_flags(
                            windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
                        );
                    }
                    let file = options.open(path)?;
                    ensure!(
                        file.metadata()?.is_file(),
                        "Action output is not a regular file"
                    );
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::MetadataExt;
                        let flags =
                            windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                        ensure!(
                            file.metadata()?.file_attributes() & flags == 0,
                            "Action output must not be a reparse point"
                        );
                    }
                    read_limited(file)
                })
                .await??
            }
            Self::Remote(dir) => {
                let temporary = tempfile::tempdir()?;
                let local = temporary.path().join("output");
                download_limited(
                    socket,
                    &pane.session,
                    &pane.block,
                    &format!("{dir}/output"),
                    &local,
                    custom_actions::MAX_OUTPUT as u64,
                )
                .await?;
                read_limited(std::fs::File::open(local)?)?
            }
        };
        Ok(String::from_utf8_lossy(&data).into_owned())
    }

    fn cleanup(
        self,
        workspace: &mut Workspace,
        pane: &ActionPane,
        source_window: &str,
        view: Option<&SessionView>,
    ) {
        if let Self::Remote(dir) = self {
            let window = view
                .or_else(|| workspace.state().session_view(&pane.session))
                .and_then(|view| cleanup_window(view, &pane.window, source_window))
                .map(str::to_owned);
            if let Some(window) = window {
                let _ = workspace.queue_action_cleanup(
                    &pane.session,
                    &window,
                    &["/bin/sh", "-c", REMOTE_CLEANUP, "cleanup", &dir],
                );
            }
        }
    }
}

fn cleanup_window<'a>(view: &'a SessionView, pane: &str, source: &str) -> Option<&'a str> {
    [pane, source]
        .into_iter()
        .find_map(|id| view.windows.iter().find(|tab| tab.window_id == id))
        .or_else(|| view.windows.first())
        .map(|tab| tab.window_id.as_str())
}

fn read_limited(input: impl Read) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    input
        .take(custom_actions::MAX_OUTPUT as u64 + 1)
        .read_to_end(&mut output)?;
    ensure!(
        output.len() <= custom_actions::MAX_OUTPUT,
        "Action output exceeds 256 KiB"
    );
    Ok(output)
}

struct Pending {
    run: Run,
    pane: ActionPane,
    cwd: String,
    session_label: String,
    output: Output,
    spawn_revision: u64,
    slot: OwnedSemaphorePermit,
}

pub(crate) struct Running {
    pending: HashMap<(String, String), Pending>,
    pub(super) captures: JoinSet<()>,
    slots: Arc<Semaphore>,
}

impl Default for Running {
    fn default() -> Self {
        Self {
            pending: HashMap::new(),
            captures: JoinSet::new(),
            slots: Arc::new(Semaphore::new(MAX_RUNNING_ACTIONS)),
        }
    }
}

impl Running {
    fn reserve_slot(&self) -> Result<OwnedSemaphorePermit> {
        self.slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| anyhow::anyhow!("Too many custom actions running"))
    }

    pub async fn start(&mut self, workspace: &mut Workspace, run: Run) -> Result<ActionPane> {
        let slot = self.reserve_slot()?;
        run.spec.validate()?;
        let state = workspace.state();
        ensure!(
            run.spec.capture != Capture::VisibleScreen
                || state.server.supports_visible_screen_capture(),
            "Visible screen capture requires Rex API revision 37"
        );
        let view = state
            .view
            .as_ref()
            .filter(|view| view.session_id == run.session)
            .context("The source session is no longer active")?;
        let terminal = view
            .windows
            .iter()
            .find(|tab| tab.window_id == run.window)
            .into_iter()
            .flat_map(|tab| &tab.layers)
            .flat_map(|layer| &layer.blocks)
            .find(|block| {
                block.block_id == run.prior && block.creator_name == "com.superlogical.terminal"
            })
            .context("The source terminal was closed")?;
        let prior_cwd = state.pane_cwd(terminal).unwrap_or_default();
        let cwd = match &run.spec.cwd {
            Cwd::Inherit => prior_cwd,
            Cwd::Home => state.pane_home(terminal).unwrap_or_default(),
            Cwd::Path(path) => path,
        }
        .to_owned();
        let prior_cwd = prior_cwd.to_owned();
        let session_label = view.label.clone();
        let spawn_revision = view.revision;
        let output = Output::prepare(&run)?;
        let command = output.command(&run.spec.command, &prior_cwd)?;
        let mut options =
            json!({"command":command, "exit":{"on_completion":false,"quick_exit_threshold_ms":0}});
        if !run.spec.env.is_empty() {
            ensure!(
                state.supports_terminal_env,
                "This Rex server does not support terminal environment overrides"
            );
            options["env"] = json!(&run.spec.env);
        }
        if !run.spec.shell.value().is_empty() {
            options["shell"] = json!(run.spec.shell.value());
        }
        if !cwd.is_empty() {
            options["cwd"] = json!(cwd);
        }
        let mut block = json!({"flavor":SHELL_FLAVOR,"options":options});
        if let Some(label) = &run.spec.label {
            block["label"] = json!(label);
        }
        let placement = match run.spec.placement {
            Placement::Floating { bounds } => ActionPlacement::Floating(bounds),
            Placement::Split {
                direction,
                side,
                ratio,
            } => ActionPlacement::Split {
                anchor: run.prior.clone(),
                direction,
                before: matches!(side, Side::Before),
                ratio,
            },
            Placement::Tab => ActionPlacement::Tab,
        };
        let pane = workspace
            .spawn_action_pane(run.session.clone(), run.window.clone(), placement, block)
            .await?;
        self.pending.insert(
            (pane.session.clone(), pane.block.clone()),
            Pending {
                run,
                pane: pane.clone(),
                cwd,
                session_label,
                output,
                spawn_revision,
                slot,
            },
        );
        Ok(pane)
    }

    fn finished(&mut self, event: TerminalExit) -> Option<Completion> {
        let pending = self.pending.remove(&(event.session, event.block))?;
        Some(Completion {
            pending,
            code: event.code.unwrap_or(1),
        })
    }

    fn capture(
        &mut self,
        socket: PathBuf,
        completion: Completion,
        actor: mpsc::WeakUnboundedSender<Command>,
    ) {
        self.captures.spawn(async move {
            let pending = &completion.pending;
            let text = pending.output.read(&socket, &pending.pane).await;
            if let Some(actor) = actor.upgrade() {
                let captured = Captured { completion, text };
                let _ = actor.send(Command::CustomActionCaptured(Box::new(captured)));
            }
        });
    }

    pub(super) async fn reconcile(
        &mut self,
        workspace: &mut Workspace,
        draining: bool,
        socket: &Path,
        actor: &mpsc::WeakUnboundedSender<Command>,
        updates: &async_channel::Sender<WorkspaceUpdate>,
    ) -> Result<()> {
        let mut refresh = false;
        for exit in workspace.take_terminal_exits() {
            let Some(completion) = self.finished(exit) else {
                continue;
            };
            if draining {
                completion.discard(workspace);
            } else if completion.needs_file(workspace.state()) {
                self.capture(socket.to_owned(), completion, actor.clone());
            } else {
                let result = completion.finish(workspace, None).await;
                report_custom_completion(result, updates).await;
                refresh = true;
            }
        }
        if refresh {
            workspace.refresh().await?;
        }
        let state = workspace.state();
        let closed: Vec<_> = self
            .pending
            .extract_if(|_, pending| pending.closed_in(state))
            .map(|(_, pending)| pending)
            .collect();
        for pending in closed {
            pending.cleanup(workspace, None);
        }
        Ok(())
    }
}

impl Pending {
    fn closed_in(&self, state: &WorkspaceState) -> bool {
        match state.session_view(&self.pane.session) {
            Some(view) => view.revision > self.spawn_revision && !contains(view, &self.pane.block),
            None => !state
                .sessions
                .iter()
                .any(|entry| entry.session_id == self.pane.session),
        }
    }

    fn cleanup(self, workspace: &mut Workspace, view: Option<&SessionView>) {
        self.output
            .cleanup(workspace, &self.pane, &self.run.window, view);
    }
}

struct Completion {
    pending: Pending,
    code: i64,
}

pub(super) struct Captured {
    completion: Completion,
    text: Result<String>,
}

impl Captured {
    pub(super) async fn deliver(
        self,
        workspace: &mut Workspace,
        draining: bool,
        updates: &async_channel::Sender<WorkspaceUpdate>,
    ) -> Result<bool> {
        if draining {
            self.completion.discard(workspace);
            return Ok(false);
        }
        let result = self.completion.finish(workspace, Some(self.text)).await;
        report_custom_completion(result, updates).await;
        workspace.refresh().await?;
        Ok(true)
    }
}

async fn report_custom_completion(
    result: Result<Option<String>>,
    updates: &async_channel::Sender<WorkspaceUpdate>,
) {
    let update = match result {
        Ok(Some(target)) => WorkspaceUpdate::CustomActionDelivered(target),
        Ok(None) => return,
        Err(error) => WorkspaceUpdate::Error(format!("{error:#}")),
    };
    let _ = updates.send(update).await;
}

impl Completion {
    fn sending(&self) -> bool {
        self.code == 0 || self.pending.run.spec.on_nonzero_exit == Failure::Send
    }

    fn needs_file(&self, state: &WorkspaceState) -> bool {
        self.pending.run.spec.capture == Capture::OutputFile
            && self.sending()
            && !self.pending.closed_in(state)
    }

    fn discard(self, workspace: &mut Workspace) {
        self.pending.cleanup(workspace, None);
    }

    async fn finish(
        self,
        workspace: &mut Workspace,
        file: Option<Result<String>>,
    ) -> Result<Option<String>> {
        if self.pending.closed_in(workspace.state()) {
            self.discard(workspace);
            return Ok(None);
        }
        let current = match workspace.action_session(&self.pending.pane.session).await {
            Ok(view) if contains(&view, &self.pending.pane.block) => view,
            result => {
                self.pending.cleanup(workspace, result.as_ref().ok());
                return Ok(result.map(|_| None)?);
            }
        };
        let sending = self.sending();
        let Self { pending, code } = self;
        let Pending {
            pane,
            run,
            output,
            cwd,
            session_label,
            slot: _slot,
            ..
        } = pending;
        let spec = &run.spec;
        let result = if sending {
            match spec.capture {
                Capture::OutputFile => {
                    file.unwrap_or_else(|| Err(anyhow::anyhow!("Action output was not captured")))
                }
                Capture::ScreenOutput | Capture::VisibleScreen => workspace
                    .capture_action_pane(&pane, spec.capture == Capture::VisibleScreen)
                    .await
                    .map_err(Into::into),
                Capture::StaticTemplate | Capture::None => Ok(String::new()),
            }
        } else {
            Ok(String::new())
        };
        output.cleanup(workspace, &pane, &run.window, Some(&current));
        if code == 0 || spec.on_nonzero_exit != Failure::KeepOpen {
            workspace.close_action_pane(&pane).await?;
        }
        let content = result?;
        ensure!(
            content.len() <= custom_actions::MAX_OUTPUT,
            "Action output exceeds 256 KiB"
        );
        if !sending || spec.capture == Capture::None {
            return Ok(None);
        }
        let text = spec.render(&content, &cwd, code, &run.host, &session_label)?;
        let raw = spec.paste_mode == PasteMode::Raw;
        let text = if raw {
            text
        } else {
            custom_actions::safe_paste(text)
        };
        if text.is_empty() {
            return Ok(None);
        }
        let view = workspace
            .action_session(&pane.session)
            .await
            .context("The custom action’s target session was closed")?;
        let target = match &spec.target {
            Target::Prior => run.prior.as_str(),
            Target::Active => view
                .windows
                .iter()
                .find(|tab| Some(&tab.window_id) == view.active_window_id.as_ref())
                .and_then(|tab| tab.focused_block_id.as_deref())
                .filter(|id| *id != pane.block)
                .unwrap_or(&run.prior),
            Target::PaneLabel(label) => {
                let mut matches = view
                    .windows
                    .iter()
                    .flat_map(|tab| &tab.layers)
                    .flat_map(|layer| &layer.blocks)
                    .filter(|block| {
                        block.block_id != pane.block
                            && block.label == *label
                            && block.creator_name == "com.superlogical.terminal"
                    });
                let id = matches
                    .next()
                    .context("The custom action’s target terminal was closed")?;
                ensure!(
                    matches.next().is_none(),
                    "Several terminals share the custom action’s target label"
                );
                &id.block_id
            }
        };
        workspace
            .deliver_custom_action(&pane.session, target, text, raw, spec.submit)
            .await?;
        Ok(Some(target.to_owned()))
    }
}

fn contains(view: &SessionView, id: &str) -> bool {
    view.windows
        .iter()
        .flat_map(|tab| &tab.layers)
        .flat_map(|layer| &layer.blocks)
        .any(|block| block.block_id == id)
}

#[cfg(test)]
mod capture_tests;

#[cfg(test)]
mod tests {
    use super::{
        Captured, Command, Completion, MAX_RUNNING_ACTIONS, Output, Pending, Run, Running,
        cleanup_window, report_custom_completion,
    };
    use crate::config::custom_actions::{Capture, Spec};
    use crate::workspace::workspace_worker::{WorkspaceUpdate, test_server::Server};
    use anyhow::{Context, Result};
    use rex_api::workspace::{ActionPane, SessionView, TerminalExit, Workspace};
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use tempfile::NamedTempFile;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn rejects_symlink_and_fifo_instead_of_reading_or_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let file = NamedTempFile::new_in(&dir).unwrap();
        let path = file.path().to_owned();
        let target = NamedTempFile::new_in(&dir).unwrap();
        std::fs::write(target.path(), "private text").unwrap();
        std::fs::write(&path, "expected output").unwrap();
        let output = Output::Local { file, _dir: dir };
        let pane = ActionPane {
            session: String::new(),
            window: String::new(),
            block: String::new(),
        };
        assert_eq!(
            output.read(Path::new(""), &pane).await.unwrap(),
            "expected output"
        );

        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(target.path(), &path).unwrap();
        assert!(output.read(Path::new(""), &pane).await.is_err());
        std::fs::remove_file(&path).unwrap();

        use rustix::fs::{CWD, FileType, Mode, mknodat};
        mknodat(CWD, &path, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            output.read(Path::new(""), &pane),
        )
        .await
        .expect("Opening the FIFO blocked");
        assert_eq!(
            result.unwrap_err().to_string(),
            "Action output is not a regular file"
        );
    }

    fn finished_file(running: &mut Running) -> Result<(Completion, PathBuf)> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().to_owned();
        let file = NamedTempFile::new_in(&dir)?;
        let pane = ActionPane {
            session: "session".into(),
            window: "window".into(),
            block: "action".into(),
        };
        let slot = running.reserve_slot()?;
        running.pending.insert(
            (pane.session.clone(), pane.block.clone()),
            Pending {
                run: Run {
                    spec: Spec {
                        capture: Capture::OutputFile,
                        ..Spec::default()
                    },
                    session: pane.session.clone(),
                    window: pane.window.clone(),
                    prior: "source".into(),
                    host: "local".into(),
                    remote: false,
                },
                pane: pane.clone(),
                cwd: String::new(),
                session_label: String::new(),
                spawn_revision: 0,
                output: Output::Local { file, _dir: dir },
                slot,
            },
        );
        let exit = TerminalExit {
            session: pane.session,
            block: pane.block,
            code: Some(0),
            error: None,
        };
        let completion = running
            .finished(exit.clone())
            .context("action completion")?;
        assert!(running.finished(exit).is_none());
        Ok((completion, path))
    }

    #[tokio::test]
    async fn an_action_exit_consumes_its_completion_and_releases_local_output() -> Result<()> {
        let mut running = Running::default();
        let (completion, path) = finished_file(&mut running)?;
        let _other_slots = (1..MAX_RUNNING_ACTIONS)
            .map(|_| running.reserve_slot())
            .collect::<Result<Vec<_>>>()?;
        let (actor, mut commands) = mpsc::unbounded_channel();
        running.capture(PathBuf::new(), completion, actor.downgrade());
        running
            .captures
            .join_next()
            .await
            .context("capture task")??;
        assert!(running.reserve_slot().is_err());
        let queued = commands.try_recv()?;
        assert!(matches!(&queued, Command::CustomActionCaptured(_)));
        assert!(path.exists());
        drop(queued);
        assert!(running.reserve_slot().is_ok());
        assert!(!path.exists());
        Ok(())
    }

    #[tokio::test]
    async fn draining_discards_captured_output_without_a_refresh_or_notification() -> Result<()> {
        let server = Server::start()?;
        let mut workspace = Workspace::open(&server.socket, None).await?;
        let mut running = Running::default();
        let (completion, path) = finished_file(&mut running)?;
        let captured = Captured {
            completion,
            text: Ok("late output".into()),
        };
        let (updates, received) = async_channel::bounded(1);
        assert!(!captured.deliver(&mut workspace, true, &updates).await?);
        assert!(received.is_empty());
        assert!(!path.exists());
        assert_eq!(running.slots.available_permits(), MAX_RUNNING_ACTIONS);
        workspace.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn only_deliveries_and_errors_notify_the_window() -> Result<()> {
        let (updates, received) = async_channel::bounded(3);
        report_custom_completion(Ok(None), &updates).await;
        report_custom_completion(Ok(Some("prior".into())), &updates).await;
        report_custom_completion(Err(anyhow::anyhow!("capture failed")), &updates).await;
        assert!(matches!(
            received.try_recv()?,
            WorkspaceUpdate::CustomActionDelivered(target) if target == "prior"
        ));
        assert!(matches!(
            received.try_recv()?,
            WorkspaceUpdate::Error(message) if message == "capture failed"
        ));
        assert!(received.is_empty());
        Ok(())
    }

    #[test]
    fn cleanup_prefers_the_live_action_tab_then_the_source_then_another_tab() {
        let mut view: SessionView = serde_json::from_value(json!({
            "session_id":"session", "revision":3, "windows":[
                {"window_id":"first","layers":[]},
                {"window_id":"source","layers":[]},
                {"window_id":"action","layers":[]}
            ]
        }))
        .unwrap();
        assert_eq!(cleanup_window(&view, "action", "source"), Some("action"));
        view.windows.pop();
        assert_eq!(cleanup_window(&view, "action", "source"), Some("source"));
        view.windows.pop();
        assert_eq!(cleanup_window(&view, "action", "source"), Some("first"));
        view.windows.clear();
        assert_eq!(cleanup_window(&view, "action", "source"), None);
    }

    #[test]
    fn actions_without_an_output_file_still_get_the_target_directory() {
        assert_eq!(
            Output::None
                .command(&["/bin/true".into()], "/one two")
                .unwrap(),
            ["env", "--", "REXORZ_TARGET_CWD=/one two", "/bin/true"]
        );
    }
}
