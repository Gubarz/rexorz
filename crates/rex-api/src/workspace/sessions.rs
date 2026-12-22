//! Session creation and one-shot session requests.

use super::{SHELL_FLAVOR, SessionInfo, SessionLayoutSpec, SessionView, session_layout};
use crate::Result;
use crate::error::{Context, ensure};
use crate::{
    connection::{LocalPeer, Socket, control_socket_with_revision, local_peer},
    rpc::request_value,
};
use serde_json::{Value, json};
#[cfg(unix)]
use std::{
    ffi::OsStr,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
};
use std::{path::Path, time::Duration};
use tokio::time::{Instant, timeout, timeout_at};

#[cfg(target_os = "linux")]
fn holds_listener(proc: &Path, path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    let Ok(table) = std::fs::read(proc.join("net/unix")) else {
        return false;
    };
    let mut listeners = table.split(|&b| b == b'\n').filter_map(|line| {
        let mut fields = line.splitn(8, |&b| b == b' ');
        // Only listening stream sockets qualify. Accepted connections share the path.
        if fields.nth(3)? != b"00010000" || fields.next()? != b"0001" || fields.next()? != b"01" {
            return None;
        }
        let inode = fields.next()?;
        if fields.next()? != path.as_os_str().as_bytes() {
            return None;
        }
        std::str::from_utf8(inode).ok()?.parse::<u64>().ok()
    });
    let (Some(inode), None) = (listeners.next(), listeners.next()) else {
        return false;
    };
    std::fs::read_dir(proc.join("fd")).is_ok_and(|mut fds| {
        fds.any(|fd| {
            fd.and_then(|entry| std::fs::metadata(entry.path()))
                .is_ok_and(|m| m.file_type().is_socket() && m.ino() == inode)
        })
    })
}

#[cfg(target_os = "linux")]
fn activated_by_systemd(peer: &LocalPeer, parent: i32, proc: &Path) -> bool {
    // SO_PEERCRED identifies the process that called listen(), even after
    // systemd hands the listener to the Rex service.
    let Some(path) = peer.address.as_ref().and_then(|addr| addr.as_pathname()) else {
        return false;
    };
    std::fs::metadata(proc).is_ok_and(|m| m.uid() == peer.credentials.uid())
        && std::fs::read_to_string(format!("/proc/{parent}/comm"))
            .is_ok_and(|name| name == "systemd\n")
        && std::fs::read_to_string(proc.join("status")).is_ok_and(|status| {
            status.lines().any(|line| {
                line.strip_prefix("PPid:")
                    .is_some_and(|v| v.trim().parse() == Ok(parent))
            })
        })
        && holds_listener(proc, path)
}

#[cfg(unix)]
pub(super) fn same_account_rex_server(peer: Option<LocalPeer>, reported: Option<u64>) -> bool {
    let (Some(peer), Some(pid)) = (peer, reported) else {
        return false;
    };
    let Some(listener) = peer.credentials.pid() else {
        return false;
    };
    if peer.credentials.uid() != rustix::process::geteuid().as_raw() {
        return false;
    }
    // A forwarded socket can happen to have the remote server's numeric PID.
    // Verify the local process is the installed Rex server before sending a
    // startup command that references files on this machine.
    let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
    if u64::try_from(listener) != Ok(pid) {
        #[cfg(target_os = "linux")]
        if !activated_by_systemd(&peer, listener, &proc) {
            return false;
        }
        #[cfg(not(target_os = "linux"))]
        return false;
    }
    let proc_exe = proc.join("exe");
    let Ok(executable) = std::fs::read_link(&proc_exe) else {
        return false;
    };
    let executable = match executable
        .as_os_str()
        .as_bytes()
        .strip_suffix(b" (deleted)")
    {
        Some(path) if std::fs::metadata(&proc_exe).is_ok_and(|metadata| metadata.nlink() == 0) => {
            Path::new(OsStr::from_bytes(path))
        }
        _ => executable.as_path(),
    };
    let Ok(argv) = std::fs::read(proc.join("cmdline")) else {
        return false;
    };
    argv.split(|&b| b == 0)
        .skip(1)
        .take(2)
        .eq([b"server".as_slice(), b"run".as_slice()])
        && (crate::server_executable::is_managed(executable)
            || crate::server_executable::path_executables().any(|path| path == executable))
}

#[cfg(windows)]
pub(super) fn same_account_rex_server(peer: Option<LocalPeer>, reported: Option<u64>) -> bool {
    peer.is_some_and(|peer| Some(peer.pid()) == reported)
}

pub(super) fn terminal_command(startup: Option<&[String]>) -> Result<Option<&[String]>> {
    let command = startup.filter(|args| !args.is_empty());
    if let Some(argv) = command {
        ensure!(
            !argv[0].is_empty() && argv.iter().all(|arg| !arg.contains('\0')),
            "Invalid startup command arguments"
        );
    }
    Ok(command)
}

pub(super) fn terminal_layout(startup: Option<&[String]>) -> Result<Value> {
    let mut layout = json!({"block":{"flavor":SHELL_FLAVOR}});
    if let Some(argv) = terminal_command(startup)? {
        layout["block"]["options"] = json!({"shell":"none","command":argv});
    }
    Ok(layout)
}

pub struct LocalSessionCreator {
    socket: Socket,
    revision: u64,
}

impl LocalSessionCreator {
    pub async fn connect(path: &Path) -> Result<Self> {
        let (socket, revision) = timeout(
            Duration::from_secs(10),
            control_socket_with_revision(path, "cli", "rexorz"),
        )
        .await
        .context("Timed out connecting to Rex")??;
        Ok(Self { socket, revision })
    }

    pub async fn quick_terminal(
        self,
        startup: Option<&[String]>,
        local_default: Option<&[String]>,
    ) -> Result<(String, String)> {
        timeout(
            Duration::from_secs(15),
            self.quick_terminal_session(startup, local_default),
        )
        .await
        .context("Timed out opening Quick Terminal")?
    }

    async fn quick_terminal_session(
        self,
        startup: Option<&[String]>,
        local_default: Option<&[String]>,
    ) -> Result<(String, String)> {
        use crate::connection::request_with_events;
        let Self {
            mut socket,
            revision,
        } = self;
        let (_, mut reply) =
            request_with_events(&mut socket, "quick-list", "session.list", json!({}), |_| {})
                .await?;
        let existing = sessions(&mut reply)?
            .into_iter()
            .find(|session| session.label == "Quick Terminal");
        // The integration command can refer to local files. Verify the peer of the create request.
        let startup = if startup.is_none() && local_default.is_some() {
            let (_, status) = request_with_events(
                &mut socket,
                "quick-status",
                "server.status",
                json!({}),
                |_| {},
            )
            .await?;
            local_default
                .filter(|_| same_account_rex_server(local_peer(&socket), status["pid"].as_u64()))
        } else {
            startup
        };
        let mut session = session_layout::RexLayoutSession::setup(socket, revision);
        let id = if let Some(existing) = existing {
            existing.session_id
        } else {
            let created = session
            .request(
                "session.create",
                json!({"label":"Quick Terminal","initial_windows":[{"layout":terminal_layout(startup)?}]}),
            )
            .await?;
            created["session_id"]
                .as_str()
                .context("Rex omitted the Quick Terminal session ID")?
                .to_owned()
        };
        session
            .request("session.attach", json!({"session_id":id}))
            .await?;
        let view: SessionView = serde_json::from_value(
            session
                .request("session.view", json!({"session_id":id}))
                .await?,
        )?;
        if let Some(window) = view.windows.into_iter().next() {
            return Ok((id, window.window_id));
        }
        let window = session
            .request(
                "session.new_window",
                json!({"session_id":id,"layout":terminal_layout(startup)?}),
            )
            .await?;
        let tab = window["window_id"]
            .as_str()
            .context("Rex omitted the Quick Terminal tab ID")?;
        Ok((id, tab.to_owned()))
    }

    pub async fn create(
        self,
        spec: &SessionLayoutSpec,
        startup: Option<&[String]>,
    ) -> Result<String> {
        let Self {
            mut socket,
            revision,
        } = self;
        let (_, status) = timeout(
            Duration::from_secs(10),
            crate::connection::request_with_events(
                &mut socket,
                "status",
                "server.status",
                json!({}),
                |_| {},
            ),
        )
        .await
        .context("Timed out verifying the local Rex server")??;
        let peer = local_peer(&socket);
        let pid = status["pid"].as_u64();
        ensure!(
            tokio::task::spawn_blocking(move || same_account_rex_server(peer, pid)).await?,
            "Opening local folders requires a personal Rex server on this machine"
        );
        let mut session = session_layout::RexLayoutSession::setup(socket, revision);
        session_layout::create_session(&mut session, spec, startup).await
    }
}

/// Create the first terminal for a host chosen before a workspace window is open.
/// A default command referring to this computer's files requires a directly connected,
/// same-account Rex server. Check the peer on the socket that will receive the command.
pub async fn create_host_session(
    path: &Path,
    configured: Option<&[String]>,
    local_default: Option<&[String]>,
    spec: Option<&SessionLayoutSpec>,
) -> Result<String> {
    use crate::connection::request_with_events;
    let setup_deadline = Instant::now() + Duration::from_secs(10);
    let (mut socket, revision) = timeout_at(
        setup_deadline,
        control_socket_with_revision(path, "cli", "rexorz"),
    )
    .await
    .context("timed out connecting to Rex for session creation")??;
    let startup = if configured.is_none() && local_default.is_some() {
        let (_, status) = timeout_at(
            setup_deadline,
            request_with_events(&mut socket, "status", "server.status", json!({}), |_| {}),
        )
        .await
        .context("timed out verifying the Rex server")??;
        let trusted = same_account_rex_server(local_peer(&socket), status["pid"].as_u64());
        local_default.filter(|_| trusted)
    } else {
        configured
    };
    if let Some(spec) = spec {
        let mut session = session_layout::RexLayoutSession::setup(socket, revision);
        return session_layout::create_session(&mut session, spec, startup).await;
    }
    let layout = terminal_layout(startup)?;
    let mut session = session_layout::RexLayoutSession::setup(socket, revision);
    let response = timeout_at(
        setup_deadline,
        session.request(
            "session.create",
            json!({"initial_windows":[{"layout":layout}]}),
        ),
    )
    .await
    .context("timed out creating Rex session")??;
    Ok(response["session_id"]
        .as_str()
        .context("new Rex session omitted its ID")?
        .to_owned())
}

pub async fn list_sessions(socket: &Path) -> Result<Vec<SessionInfo>> {
    let mut reply = request_value(socket, "rex-api", "session.list", None, json!({})).await?;
    sessions(&mut reply).context("Read Rex sessions")
}

pub async fn session_view(socket: &Path, session: &str) -> Result<SessionView> {
    let reply = request_value(socket, "rex-api", "session.view", Some(session), json!({})).await?;
    serde_json::from_value(reply).context("Read Rex session view")
}

pub async fn destroy_session(socket: &Path, session: &str) -> Result<()> {
    request_value(
        socket,
        "rex-api",
        "session.destroy",
        Some(session),
        json!({}),
    )
    .await?;
    Ok(())
}

pub(super) fn sessions(response: &mut Value) -> Result<Vec<SessionInfo>> {
    let entries = response
        .get_mut("sessions")
        .context("Rex omitted session list")?
        .take();
    Ok(serde_json::from_value::<Option<Vec<SessionInfo>>>(entries)?.unwrap_or_default())
}

#[cfg(all(test, target_os = "linux"))]
mod peer_tests {
    use super::*;
    use std::os::unix::net::{UnixListener, UnixStream};

    #[test]
    fn only_the_exact_listening_socket_establishes_ownership() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("rex server.sock");
        let listener = UnixListener::bind(&path)?;
        let _client = UnixStream::connect(&path)?;
        let _accepted = listener.accept()?;
        let proc = Path::new("/proc/self");
        assert!(holds_listener(proc, &path));
        assert!(!holds_listener(proc, &dir.path().join("server.sock")));
        drop(listener);
        assert!(!holds_listener(proc, &path));
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires a running socket-activated Rex service"]
    async fn systemd_listener_identifies_the_installed_rex_service() -> Result<()> {
        let path = crate::endpoint::local_socket(None)?;
        let (mut socket, _) = control_socket_with_revision(&path, "cli", "rexorz").await?;
        let (_, status) = crate::connection::request_with_events(
            &mut socket,
            "status",
            "server.status",
            json!({}),
            |_| {},
        )
        .await?;
        let pid = status["pid"].as_u64().context("missing Rex PID")?;
        let peer = local_peer(&socket).context("missing peer")?;
        assert_ne!(peer.credentials.pid().map(|p| p as u64), Some(pid));
        assert!(same_account_rex_server(Some(peer), Some(pid)));
        assert!(!same_account_rex_server(
            local_peer(&socket),
            Some(u64::from(std::process::id()))
        ));
        Ok(())
    }
}
