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

#[cfg(unix)]
pub(super) fn same_account_rex_server(peer: Option<LocalPeer>, reported: Option<u64>) -> bool {
    let Some(pid) = peer
        .filter(|p| p.uid() == rustix::process::geteuid().as_raw())
        .and_then(|p| u64::try_from(p.pid()?).ok())
        .filter(|p| Some(*p) == reported)
    else {
        return false;
    };
    // A forwarded socket can happen to have the remote server's numeric PID.
    // Verify the local process is the installed Rex server before sending a
    // startup command that references files on this machine.
    let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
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
