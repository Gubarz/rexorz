use super::{SshPromptMode, SshTunnel, network_path};
use anyhow::{Context, Result};
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    },
    thread,
    time::Duration,
};

/// A stable Unix socket path for a desktop workspace. When the SSH process
/// exits, the workspace can bootstrap a new control connection at the same
/// address and get fresh snapshots for the same remote blocks.
pub struct WorkspaceTunnel {
    socket: PathBuf,
    endpoint: String,
    _shutdown: Shutdown,
}

#[cfg(feature = "desktop")]
pub use super::{SshStartup, SshStartupState, wait_ssh_start};

enum Shutdown {
    Ssh(SshWorker),
    #[cfg(feature = "desktop")]
    Web(Mutex<Option<tokio::sync::oneshot::Sender<()>>>),
}

static SSH_WORKERS: Mutex<Option<Vec<Weak<SshWorkerInner>>>> = Mutex::new(Some(Vec::new()));

struct SshWorker(Arc<SshWorkerInner>);

struct SshWorkerInner {
    stop: Mutex<Option<mpsc::Sender<()>>>,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|error| error.into_inner())
}

impl SshWorker {
    fn start(serve: impl FnOnce(Receiver<()>) + Send + 'static) -> Result<Self> {
        let mut registry = lock(&SSH_WORKERS);
        let workers = registry.as_mut().context("Rexorz is shutting down")?;
        let (stop, stopping) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("rex-start-ssh".into())
            .spawn(move || serve(stopping))?;
        let worker = Arc::new(SshWorkerInner {
            stop: Mutex::new(Some(stop)),
            thread: Mutex::new(Some(thread)),
        });
        workers.retain(|worker| worker.strong_count() != 0);
        workers.push(Arc::downgrade(&worker));
        Ok(Self(worker))
    }
}

impl SshWorkerInner {
    fn stop(&self) {
        lock(&self.stop).take();
    }

    fn join(&self) {
        let mut thread = lock(&self.thread);
        if let Some(thread) = thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for SshWorker {
    fn drop(&mut self) {
        self.0.stop();
        self.0.join();
    }
}

pub fn shutdown_all() {
    static SHUTDOWN: Mutex<()> = Mutex::new(());
    let _shutdown = lock(&SHUTDOWN);
    let workers: Vec<_> = lock(&SSH_WORKERS)
        .take()
        .into_iter()
        .flatten()
        .filter_map(|worker| worker.upgrade())
        .collect();
    super::operations::shutdown_helpers();
    for worker in &workers {
        worker.stop();
    }
    for worker in workers {
        worker.join();
    }
}

pub fn install_signal_handlers() -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut hup = signal(SignalKind::hangup())?;
    let mut int = signal(SignalKind::interrupt())?;
    let mut term = signal(SignalKind::terminate())?;
    tokio::spawn(async move {
        let number = tokio::select! {
            _ = hup.recv() => 1,
            _ = int.recv() => 2,
            _ = term.recv() => 15,
        };
        shutdown_all();
        std::process::exit(128 + number);
    });
    Ok(())
}

impl WorkspaceTunnel {
    #[cfg(feature = "desktop")]
    pub fn start_ssh(address: String, agent: Option<PathBuf>) -> Result<(Self, SshStartup)> {
        let (ready, waiting) = tokio::sync::watch::channel(SshStartupState::default());
        let progress = ready.clone();
        let tunnel = Self::spawn_ssh(
            address,
            agent,
            SshPromptMode::Graphical,
            move |detail| progress.send_modify(|state| state.detail = detail.to_owned()),
            move |result| {
                ready.send_modify(|state| {
                    state.result = Some(result.map_err(|error| format!("{error:#}")));
                });
            },
        )?;
        Ok((tunnel, waiting))
    }

    fn spawn_ssh(
        address: String,
        agent: Option<PathBuf>,
        prompt_mode: SshPromptMode,
        progress: impl Fn(&str) + Send + Sync + 'static,
        ready: impl FnOnce(Result<()>) + Send + 'static,
    ) -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("rex-relay-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let socket = dir.path().join("server.sock");
        let endpoint = super::ssh_address(&address)?;
        let worker = SshWorker::start(move |stop| {
            let connected = SshTunnel::start(
                &address,
                agent.as_deref(),
                move |prompt| super::system_prompt(prompt, prompt_mode),
                progress,
                || stop.try_recv() != Err(TryRecvError::Empty),
            )
            .and_then(|tunnel| {
                point_socket(dir.path(), tunnel.socket())?;
                Ok(tunnel)
            });
            match connected {
                Ok(tunnel) => {
                    ready(Ok(()));
                    supervise(&address, agent.as_deref(), dir.path(), tunnel, &stop);
                }
                Err(error) => ready(Err(error)),
            }
        })?;
        Ok(Self {
            socket,
            endpoint,
            _shutdown: Shutdown::Ssh(worker),
        })
    }

    #[cfg(feature = "desktop")]
    pub fn connect_endpoint(
        address: &str,
        agent: Option<&Path>,
        progress: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<Self> {
        if super::hosts::is_web_address(address) || super::hosts::is_plugin_address(address) {
            let endpoint = super::https::NetworkEndpoint::new(address)?;
            let address = endpoint.address().to_owned();
            let directory = tempfile::Builder::new()
                .prefix("rex-web-")
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir_in("/tmp")?;
            let socket = directory.path().join("server.sock");
            let path = socket.clone();
            let (close, stop) = tokio::sync::oneshot::channel();
            let (ready, connected) = mpsc::sync_channel(1);
            thread::Builder::new()
                .name("rex-web-relay".into())
                .spawn(move || {
                    let _directory = directory;
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build();
                    let runtime = match runtime {
                        Ok(runtime) => runtime,
                        Err(error) => {
                            let _ = ready.send(Err(error.into()));
                            return;
                        }
                    };
                    runtime.block_on(async {
                        match endpoint.listen(&path).await {
                            Ok(listener) if ready.send(Ok(())).is_ok() => {
                                let _ = endpoint.serve(listener, stop).await;
                            }
                            Ok(_) => {}
                            Err(error) => {
                                let _ = ready.send(Err(error));
                            }
                        }
                    });
                })?;
            connected.recv()??;
            return Ok(Self {
                socket,
                endpoint: address,
                _shutdown: Shutdown::Web(Mutex::new(Some(close))),
            });
        }
        Self::connect_with_agent(address, agent, SshPromptMode::Graphical, progress)
    }

    pub fn connect_with_agent(
        address: &str,
        agent: Option<&Path>,
        prompt_mode: SshPromptMode,
        progress: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<Self> {
        let (ready, connected) = mpsc::sync_channel(1);
        let tunnel = Self::spawn_ssh(
            address.to_owned(),
            agent.map(Path::to_owned),
            prompt_mode,
            progress,
            move |result| {
                let _ = ready.send(result);
            },
        )?;
        connected.recv()??;
        Ok(tunnel)
    }

    pub fn shutdown(&self) {
        super::operations::close_workspace_helpers(&self.socket);
        match &self._shutdown {
            Shutdown::Ssh(worker) => {
                worker.0.stop();
                worker.0.join();
            }
            #[cfg(feature = "desktop")]
            Shutdown::Web(close) => {
                lock(close).take();
            }
        }
        super::operations::close_workspace_helpers(&self.socket);
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The endpoint that succeeded, including when selected from a saved host.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

fn point_socket(directory: &Path, target: &Path) -> std::io::Result<()> {
    let pending = directory.join("next.sock");
    symlink(target, &pending)?;
    let result = std::fs::rename(&pending, directory.join("server.sock"));
    if result.is_err() {
        let _ = std::fs::remove_file(pending);
    }
    result
}

fn supervise(
    address: &str,
    agent: Option<&Path>,
    directory: &Path,
    mut tunnel: SshTunnel,
    stop: &Receiver<()>,
) {
    let poll = Duration::from_millis(500);
    let network = network_path::monitor().ok();
    loop {
        if stop.recv_timeout(poll) != Err(RecvTimeoutError::Timeout) {
            return;
        }
        let alive = tunnel
            .process
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
            && tunnel.socket().exists();
        let path_changed = network.as_ref().is_some_and(network_path::changed);
        if alive && !path_changed {
            continue;
        }
        let mut delay = poll;
        loop {
            // An unattended retry can reuse a key or agent. A password or a
            // changed host key requires an explicit connection from the picker.
            let connect = SshTunnel::start(
                address,
                agent,
                |_| Ok(None),
                |_| {},
                || stop.try_recv() != Err(TryRecvError::Empty),
            );
            if let Ok(next) = connect
                && point_socket(directory, next.socket()).is_ok()
            {
                tunnel = next;
                break;
            }
            if alive
                && tunnel
                    .process
                    .as_mut()
                    .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
            {
                break;
            }
            let mut remaining = delay;
            let mut route_available = false;
            while !remaining.is_zero() {
                let wait = remaining.min(poll);
                if stop.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
                remaining -= wait;
                route_available = network.as_ref().is_some_and(network_path::changed);
                if route_available {
                    break;
                }
            }
            delay = if route_available {
                poll
            } else {
                (delay * 2).min(Duration::from_secs(15))
            };
        }
    }
}
