//! Host operations use the selected workspace socket, including SSH relays.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
#[cfg(target_os = "linux")]
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    os::fd::OwnedFd,
    os::unix::{ffi::OsStringExt, fs::MetadataExt},
};
use std::{
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio},
    sync::{Arc, Mutex, Weak, mpsc},
    thread,
    time::{Duration, Instant},
};

fn rex(socket: &Path) -> Result<Command> {
    let mut command = crate::server_install::command()?;
    command
        .args(["--autostart=false", "--timeout", "5s", "-S"])
        .arg(socket)
        .stdin(Stdio::null());
    Ok(command)
}

fn checked(command: Command, socket: Option<&Path>) -> Result<Vec<u8>> {
    let (process, mut stdout, mut stderr) =
        Helper::spawn(command, socket, super::ChildSignal::TERM)?;
    let errors = thread::Builder::new()
        .name("rex-operation-errors".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes)?;
            Ok::<_, std::io::Error>(bytes)
        })?;
    let mut bytes = Vec::new();
    stdout.read_to_end(&mut bytes)?;
    let status = process.wait()?;
    let errors = errors
        .join()
        .map_err(|_| anyhow::anyhow!("Rex stderr reader stopped"))??;
    ensure!(
        status.success(),
        "{}",
        String::from_utf8_lossy(&errors).trim()
    );
    Ok(bytes)
}

fn call(socket: &Path, args: &[&str]) -> Result<Value> {
    let mut command = rex(socket)?;
    command.args(args);
    Ok(serde_json::from_slice(&checked(command, Some(socket))?)?)
}

pub fn new_session(socket: &Path) -> Result<String> {
    let value = call(socket, &["new", "--json"])?;
    Ok(value["session_id"]
        .as_str()
        .context("missing created session ID")?
        .to_owned())
}

/// Only the HTTPS listener's address belongs in the pairing QR. The sign-in
/// URL in server.status authenticates the server itself and must never be shared.
pub fn pairing_address(status: &Value) -> Result<&str> {
    let tail = &status["tailscale"];
    ensure!(
        tail["state"] == "running",
        "Enable Tailscale on this Rex server and finish signing in before pairing."
    );
    ensure!(
        tail["https"]["state"] == "available",
        "Waiting for the Rex server's HTTPS certificate."
    );
    let url = tail["https"]["url"]
        .as_str()
        .context("The Rex server has no HTTPS address yet.")?;
    let authority = url
        .strip_prefix("https://")
        .context("Invalid Rex pairing address")?
        .trim_end_matches('/');
    ensure!(
        !authority.is_empty()
            && authority
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-:[]".contains(&c)),
        "Invalid Rex pairing address"
    );
    Ok(url)
}

pub fn pair(socket: &Path) -> Result<String> {
    Ok(pairing_address(&call(socket, &["api", "call", "server.status"])?)?.to_owned())
}

pub fn server_status(socket: &Path) -> Result<Value> {
    call(socket, &["api", "call", "server.status"])
}

pub fn server_build(socket: &Path) -> Result<crate::workspace::ServerBuild> {
    let version = call(socket, &["api", "call", "server.version"])?;
    Ok(serde_json::from_value(version)?)
}

#[derive(Debug, Deserialize)]
pub struct ResumeRules {
    #[serde(default, rename = "resume_rules", deserialize_with = "null_default")]
    pub rules: Vec<ResumeTrustRule>,
    #[serde(
        default,
        rename = "resume_rules_omitted",
        deserialize_with = "null_default"
    )]
    pub omitted: Vec<OmittedResumeRule>,
}

#[derive(Debug, Deserialize)]
pub struct ResumeTrustRule {
    pub name: String,
    #[serde(default)]
    pub built_in: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub kept_env: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    changes: Vec<ResumeRuleChange>,
    rule: ResumeRuleFields,
}

#[derive(Debug, Deserialize)]
struct ResumeRuleChange {
    key: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct OmittedResumeRule {
    pub name: String,
}

#[derive(Debug, Deserialize)]
struct ResumeRuleFields {
    #[serde(default)]
    detect: bool,
    // Only expose whether the rule specifies a restart command. Its arguments
    // can contain private values even in a local configuration report.
    run: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    dir: ResumeDirectories,
    #[serde(default, deserialize_with = "null_default")]
    flags: std::collections::BTreeMap<String, ResumeFlag>,
}

fn null_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Default, Deserialize)]
#[serde(untagged)]
enum ResumeDirectories {
    One(String),
    Many(Vec<String>),
    #[default]
    None,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ResumeFlagAction {
    Keep,
    Drop,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ResumeFlag {
    Action(ResumeFlagAction),
    Arguments {
        #[serde(rename = "1")]
        action: ResumeFlagAction,
    },
    Unknown(serde::de::IgnoredAny),
}

impl ResumeTrustRule {
    pub fn detects_foreground(&self) -> bool {
        self.rule.detect
    }

    pub fn has_run_override(&self) -> bool {
        self.rule.run.is_some()
    }

    pub fn refused_flag_overrides(&self) -> Vec<&str> {
        // config check omits refused flags from the effective rule, but
        // identifies individually overridden flags in changes.
        let prefix = format!("resume.trust.{}.flags.", self.name);
        self.changes
            .iter()
            .filter_map(|change| change.key.as_deref()?.strip_prefix(&prefix))
            .filter(|flag| !self.rule.flags.contains_key(*flag))
            .collect()
    }

    pub fn locally_configured(&self) -> bool {
        !self.built_in || !self.changes.is_empty()
    }

    pub fn directories(&self) -> &[String] {
        match &self.rule.dir {
            ResumeDirectories::None => &[],
            ResumeDirectories::One(dir) => std::slice::from_ref(dir),
            ResumeDirectories::Many(dirs) => dirs,
        }
    }

    pub fn flags(&self) -> (Vec<&str>, Vec<&str>) {
        let mut keep = Vec::new();
        let mut drop = Vec::new();
        for (name, flag) in &self.rule.flags {
            match flag {
                ResumeFlag::Action(action) | ResumeFlag::Arguments { action } => match action {
                    ResumeFlagAction::Keep => keep.push(name.as_str()),
                    ResumeFlagAction::Drop => drop.push(name.as_str()),
                },
                ResumeFlag::Unknown(_) => {}
            }
        }
        (keep, drop)
    }
}

#[cfg(all(feature = "desktop", not(target_os = "linux")))]
pub fn resume_rules(_: &Path, _: u64) -> Result<ResumeRules> {
    bail!("Edit resume trust rules in the Rex server config")
}

#[cfg(target_os = "linux")]
pub fn resume_rules(socket: &Path, expected_pid: u64) -> Result<ResumeRules> {
    use std::os::unix::ffi::OsStrExt;

    let stream = std::os::unix::net::UnixStream::connect(socket)?;
    let peer = rustix::net::sockopt::socket_peercred(&stream)?;
    ensure!(
        peer.uid == rustix::process::geteuid()
            && u64::try_from(peer.pid.as_raw_nonzero().get())? == expected_pid,
        "Resume trust rules require a direct connection to your local Rex server"
    );
    let proc = PathBuf::from(format!("/proc/{expected_pid}"));
    let arguments = std::fs::read(proc.join("cmdline"))?;
    let mut arguments = arguments.split(|&byte| byte == 0).skip(1);
    ensure!(
        arguments.next() == Some(b"server") && arguments.next() == Some(b"run"),
        "Cannot identify the selected Rex server's config"
    );
    let config = loop {
        let Some(arg) = arguments.next() else {
            break None;
        };
        if arg == b"--config" {
            break arguments.next();
        }
        if let Some(path) = arg.strip_prefix(b"--config=") {
            break Some(path);
        }
    };
    let environment = std::fs::read(proc.join("environ"))?;
    let mut command = Command::new(proc.join("exe"));
    command
        .current_dir(std::fs::read_link(proc.join("cwd"))?)
        .env_clear()
        .stdin(Stdio::null())
        .args(["config", "check", "--json"]);
    for entry in environment.split(|&byte| byte == 0) {
        if let Some(index) = entry.iter().position(|&byte| byte == b'=') {
            command.env(
                OsStr::from_bytes(&entry[..index]),
                OsStr::from_bytes(&entry[index + 1..]),
            );
        }
    }
    if let Some(path) = config.filter(|path| !path.is_empty()) {
        command.arg("--").arg(OsStr::from_bytes(path));
    }
    let output = checked_resume_config(command, socket, Duration::from_secs(5), 1024 * 1024)?;
    serde_json::from_slice(&output)
        .map_err(|_| anyhow::anyhow!("Rex returned an invalid resume rules report"))
}

#[cfg(target_os = "linux")]
fn checked_resume_config(
    command: Command,
    socket: &Path,
    timeout: Duration,
    limit: usize,
) -> Result<Vec<u8>> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    use std::io::ErrorKind;

    let deadline = Instant::now() + timeout;
    let (process, stdout, stderr) = Helper::spawn(command, Some(socket), super::ChildSignal::TERM)?;
    let mut pipes = [
        Some(File::from(OwnedFd::from(stdout))),
        Some(File::from(OwnedFd::from(stderr))),
    ];
    for pipe in pipes.iter().flatten() {
        fcntl_setfl(pipe, fcntl_getfl(pipe)? | OFlags::NONBLOCK)?;
    }
    let mut output = Vec::new();
    let mut counts = [0, 0];
    let mut buffer = [0; 8192];
    loop {
        ensure!(
            Instant::now() < deadline,
            "Rex timed out checking the local resume rules"
        );
        let mut progress = false;
        for (index, pipe) in pipes.iter_mut().enumerate() {
            let Some(reader) = pipe else { continue };
            match reader.read(&mut buffer) {
                Ok(0) => *pipe = None,
                Ok(size) => {
                    counts[index] += size;
                    ensure!(
                        counts[index] <= limit,
                        "Rex resume rules output exceeds the limit"
                    );
                    if index == 0 {
                        output.extend_from_slice(&buffer[..size]);
                    }
                    progress = true;
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                Err(_) => bail!("Rex could not read the local server's resume rules"),
            }
        }
        if pipes.iter().all(Option::is_none)
            && let Some(status) = process.poll()?
        {
            ensure!(
                status.success(),
                "Rex could not check the local server's resume rules"
            );
            return Ok(output);
        }
        if !progress {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[derive(Deserialize)]
pub struct TunnelInfo {
    #[serde(default)]
    pub ssh_agent: bool,
    pub flavor: String,
    pub address: Option<String>,
    pub client_target: Option<String>,
    pub target: Option<String>,
    pub client_address: Option<String>,
    pub connections: u64,
}

pub fn tunnel_info(socket: &Path, session: &str, block: &str) -> Result<TunnelInfo> {
    let args = serde_json::json!({"block_id": block, "args": {}});
    let value = call(
        socket,
        &[
            "api",
            "call",
            "-s",
            session,
            "com.superlogical.tunnel.info",
            &args.to_string(),
        ],
    )?;
    Ok(serde_json::from_value(value)?)
}

pub fn tailscale_setting(socket: &Path, operation: &str, args: &Value) -> Result<Value> {
    ensure!(
        matches!(operation, "enable" | "disable" | "login" | "rename"),
        "Unknown Tailscale operation"
    );
    let method = format!("server.tailscale.{operation}");
    call(
        socket,
        &[
            "--timeout",
            "15s",
            "api",
            "call",
            &method,
            &args.to_string(),
        ],
    )
}

struct HelperProcess {
    socket: Option<PathBuf>,
    signal: super::ChildSignal,
    child: Mutex<Option<Child>>,
}

static HELPERS: Mutex<Option<Vec<Weak<HelperProcess>>>> = Mutex::new(Some(Vec::new()));

struct Helper(Arc<HelperProcess>);

impl Helper {
    fn spawn(
        mut command: Command,
        socket: Option<&Path>,
        signal: super::ChildSignal,
    ) -> Result<(Self, ChildStdout, ChildStderr)> {
        let mut registry = HELPERS.lock().unwrap_or_else(|error| error.into_inner());
        let processes = registry.as_mut().context("Rexorz is shutting down")?;
        #[cfg(unix)]
        ensure!(
            socket.is_none_or(Path::exists),
            "The Rex workspace socket is unavailable"
        );
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("starting Rex helper")?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let process = Arc::new(HelperProcess {
            socket: socket.map(Path::to_owned),
            signal,
            child: Mutex::new(Some(child)),
        });
        processes.retain(|process| process.strong_count() != 0);
        processes.push(Arc::downgrade(&process));
        drop(registry);
        Ok((
            Self(process),
            stdout.context("Rex helper stdout")?,
            stderr.context("Rex helper stderr")?,
        ))
    }

    fn poll(&self) -> Result<Option<ExitStatus>> {
        let mut running = self
            .0
            .child
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        Ok(running
            .as_mut()
            .context("Rex helper was stopped")?
            .try_wait()?)
    }

    fn wait(&self) -> Result<ExitStatus> {
        loop {
            if let Some(status) = self.poll()? {
                return Ok(status);
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl HelperProcess {
    fn close(&self) {
        let mut running = self.child.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(mut child) = running.take() {
            super::stop_child(&mut child, self.signal);
        }
    }
}

pub(super) fn shutdown_helpers() {
    let mut running = HELPERS.lock().unwrap_or_else(|error| error.into_inner());
    close_helpers(
        running
            .take()
            .into_iter()
            .flatten()
            .filter_map(|weak| weak.upgrade()),
    );
}

pub(super) fn close_workspace_helpers(socket: &Path) {
    let running = HELPERS.lock().unwrap_or_else(|error| error.into_inner());
    close_helpers(
        running
            .iter()
            .flatten()
            .filter_map(Weak::upgrade)
            .filter(|process| process.socket.as_deref() == Some(socket)),
    );
}

fn close_helpers(processes: impl Iterator<Item = Arc<HelperProcess>>) {
    let mut children = Vec::new();
    for process in processes {
        let mut active = process
            .child
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(mut child) = active.take() {
            super::signal_child(&mut child, process.signal);
            children.push(child);
        }
    }
    let deadline = Instant::now() + Duration::from_millis(150);
    for mut child in children {
        super::wait_for_exit(&mut child, deadline);
    }
}

/// One foreground Rex helper per forward. Dropping the future interrupts the
/// helper so Rex closes its tunnel block and releases the listening socket.
pub enum SessionForward {
    SshAgent(Option<PathBuf>),
    Local(String),
    Remote(String),
}

pub async fn run_session_forward(
    socket: &Path,
    session: &str,
    forward: SessionForward,
) -> Result<()> {
    let mut command = rex(socket)?;
    command.arg("forward");
    match forward {
        SessionForward::SshAgent(agent) => {
            command.arg("ssh-agent");
            if let Some(path) = agent {
                command.arg("--agent").arg(path);
            }
        }
        SessionForward::Local(spec) => {
            command.args(["new", "-L"]).arg(spec);
        }
        SessionForward::Remote(spec) => {
            command.args(["new", "-R"]).arg(spec);
        }
    }
    command.args(["-s", session]);
    let (process, _stdout, mut stderr) =
        Helper::spawn(command, Some(socket), super::ChildSignal::INT)?;
    // Both subcommands are silent on stdout. Drain diagnostics for the full
    // lifetime, keeping the first error for the workspace if Rex exits.
    let (finished, completion) = tokio::sync::oneshot::channel();
    thread::Builder::new()
        .name("rex-session-forward".into())
        .spawn(move || {
            let mut errors = Vec::new();
            let _ = stderr.by_ref().take(8192).read_to_end(&mut errors);
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            let _ = finished.send(errors);
        })?;
    let errors = completion.await?;
    let status = process.wait()?;
    ensure!(
        status.success(),
        "Rex forward exited ({status}): {}",
        String::from_utf8_lossy(&errors).trim()
    );
    Ok(())
}

pub struct PortForward {
    process: Helper,
    pub url: String,
    pub target: String,
}

impl PortForward {
    pub fn is_live(&mut self) -> bool {
        matches!(self.process.poll(), Ok(None))
    }
    pub fn open(socket: &Path, session: &str, target: &str, local_port: u16) -> Result<Self> {
        ensure!(
            !target.trim().is_empty(),
            "Enter a port or host:port to forward."
        );
        let mut command = rex(socket)?;
        command
            .args([
                "forward",
                "open",
                "--no-open",
                "--bind",
                "127.0.0.1",
                "--port",
            ])
            .arg(local_port.to_string())
            .args(["-s", session, "--", target]);
        let (process, stdout, stderr) =
            Helper::spawn(command, Some(socket), super::ChildSignal::INT)?;
        let mut forward = Self {
            url: String::new(),
            target: target.to_owned(),
            process,
        };
        let deadline = Instant::now() + Duration::from_secs(6);
        let (errors, error_log) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("rex-forward-errors".into())
            .spawn(move || {
                let mut stderr = BufReader::new(stderr);
                let mut log = Vec::new();
                let _ = stderr.by_ref().take(8192).read_to_end(&mut log);
                let _ = errors.send(log);
                let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            })?;
        let (ready, startup) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("rex-forward-output".into())
            .spawn(move || {
                let mut stdout = BufReader::new(stdout);
                let mut url = String::new();
                let line = stdout.by_ref().take(4096).read_line(&mut url).map(|_| url);
                let _ = ready.send(line);
                let _ = std::io::copy(&mut stdout, &mut std::io::sink());
            })?;
        let line = startup
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .context("Waiting for the Rex port forward listener")??;
        if line.is_empty() {
            let log = error_log
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_default();
            bail!(
                "Could not forward port: {}",
                String::from_utf8_lossy(&log).trim()
            );
        }
        // Rex advertises "localhost" even for its IPv4-only bind. Other
        // processes may own the same port on ::1.
        let mut listener = url::Url::parse(line.trim()).context("Invalid Rex listener URL")?;
        listener.set_host(Some("127.0.0.1"))?;
        forward.url = listener.into();
        Ok(forward)
    }
}

impl PortForward {
    pub fn close(&mut self) {
        self.process.0.close();
    }
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
struct Status {
    pid: u32,
    instance_id: String,
}

#[cfg(all(feature = "desktop", not(target_os = "linux")))]
pub fn restart_local(_: &Path, _: u64) -> Result<()> {
    bail!("Restart the Rex server through its installation")
}

/// Recover the foreground flags used by both `rex server run` and its detached
/// launcher. Validate the command before stopping any programs. systemd retains
/// its unit's environment and activation sockets when it performs the restart.
#[cfg(target_os = "linux")]
pub fn restart_local(socket: &Path, expected_pid: u64) -> Result<()> {
    let status = || -> Result<Status> {
        Ok(serde_json::from_value(call(
            socket,
            &["api", "call", "server.status"],
        )?)?)
    };
    let before = status()?;
    ensure!(
        u64::from(before.pid) == expected_pid,
        "The selected server changed. Open Restart Server again."
    );
    let proc = PathBuf::from(format!("/proc/{}", before.pid));
    ensure!(
        proc.metadata()?.uid() == rustix::process::geteuid().as_raw(),
        "The Rex server is managed by a different account."
    );
    let mut query = Command::new("systemctl");
    query.args(["--user", "show", "rex.service", "-p", "MainPID", "--value"]);
    let service = checked(query, None)
        .ok()
        .and_then(|v| String::from_utf8(v).ok())
        .and_then(|v| v.trim().parse::<u32>().ok());
    if service == Some(before.pid) {
        let mut command = Command::new("systemctl");
        command.args(["--user", "restart", "rex.service"]);
        checked(command, None)?;
    } else {
        let peer = rustix::net::sockopt::socket_peercred(std::os::unix::net::UnixStream::connect(
            socket,
        )?)?;
        ensure!(
            peer.uid == rustix::process::geteuid()
                && peer.pid.as_raw_nonzero().get() as u32 == before.pid,
            "Restart requires a direct connection to your local Rex server."
        );
        let process = rustix::process::pidfd_open(peer.pid, rustix::process::PidfdFlags::empty())
            .context("Pin the selected server process for restart")?;
        let executable = std::fs::read_link(proc.join("exe"))?;
        let replacement = if crate::server_install::is_managed(&executable) {
            crate::server_install::managed_executable()
                .context("Select an installed Rex server version before restarting")?
        } else {
            ensure!(
                crate::server_install::path_executables().next().as_ref() == Some(&executable),
                "Restart this server using the service that launched it."
            );
            executable.clone()
        };
        let cwd = std::fs::read_link(proc.join("cwd"))?;
        let args: Vec<OsString> = std::fs::read(proc.join("cmdline"))?
            .split(|&c| c == 0)
            .filter(|a| !a.is_empty())
            .map(|a| OsString::from_vec(a.to_owned()))
            .collect();
        ensure!(
            args.get(1).is_some_and(|s| s == "server") && args.get(2).is_some_and(|s| s == "run"),
            "Unknown Rex server launch command."
        );
        let mut flags = Vec::new();
        let mut iter = args[3..].iter();
        while let Some(arg) = iter.next() {
            if arg == "--listen" {
                iter.next().context("missing server listener")?;
                continue;
            }
            let flag = arg.to_string_lossy();
            if flag.starts_with("--listen=") {
                continue;
            }
            ensure!(
                !flag.starts_with("--exit-empty") && !flag.starts_with("--listen-fd"),
                "Restart this socket-activated or exit-empty server using its service manager."
            );
            flags.push(arg);
        }
        // Preserve the launched server's environment, including the directories
        // used for config and state. It stays inside the replacement process.
        let environment = std::fs::read(proc.join("environ"))?;
        let mut validate = Command::new(&replacement);
        validate
            .current_dir(&cwd)
            .arg("-S")
            .arg(socket)
            .args(["server", "start"])
            .args(&flags)
            .arg("--help");
        checked(validate, None)
            .context("The installed launcher cannot reproduce this server configuration")?;
        let start_command = |path: &Path| -> Result<Command> {
            let mut start = Command::new(path);
            start
                .env_clear()
                .current_dir(&cwd)
                .arg("-S")
                .arg(socket)
                .args(["server", "start"])
                .args(&flags);
            for item in environment.split(|c| *c == 0) {
                if let Some(i) = item.iter().position(|c| *c == b'=') {
                    use std::os::unix::ffi::OsStrExt;
                    let key = OsStr::from_bytes(&item[..i]);
                    if key == "LISTEN_FDS" || key == "LISTEN_PID" {
                        bail!(
                            "Restart this socket-activated Rex server using its service manager."
                        );
                    }
                    start.env(key, OsStr::from_bytes(&item[i + 1..]));
                }
            }
            if crate::server_install::is_managed(path) {
                crate::server_install::configure_managed_command(&mut start, path)?;
            }
            Ok(start)
        };
        let start = start_command(&replacement)?;
        ensure!(
            status()?.instance_id == before.instance_id,
            "The selected Rex server changed before restart."
        );
        rustix::process::pidfd_send_signal(&process, super::ChildSignal::TERM)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut descriptors = [rustix::event::PollFd::new(
            &process,
            rustix::event::PollFlags::IN,
        )];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let timeout = rustix::event::Timespec {
                tv_sec: remaining.as_secs() as i64,
                tv_nsec: i64::from(remaining.subsec_nanos()),
            };
            match rustix::event::poll(&mut descriptors, Some(&timeout)) {
                Ok(0) => bail!("The selected Rex server did not stop."),
                Ok(_) => break,
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        if status().is_ok_and(|s| s.instance_id != before.instance_id) {
            return Ok(());
        }
        if let Err(error) = checked(start, None) {
            if replacement != executable {
                checked(start_command(&executable)?, None)
                    .with_context(|| format!("Could not start either Rex version. The selected version failed with {error:#}"))?;
                return Err(error).context(
                    "Could not start the selected Rex version. Restarted the previous version",
                );
            }
            return Err(error);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if status().is_ok_and(|s| s.instance_id != before.instance_id) {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "The replacement Rex server did not become ready."
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_rules_expose_kept_environment_names_without_values() -> Result<()> {
        let parsed: ResumeRules = serde_json::from_value(serde_json::json!({
            "resume_rules": [
                {"name":"codex","built_in":true,"kept_env":["CODEX_HOME"],"rule":{}},
                {"name":"fixture","kept_env":["MYAGENT_HOME","MYAGENT_TOKEN"],"rule":{
                    "env":{"MYAGENT_HOME":"keep","MYAGENT_TOKEN":"fixture-secret"}
                }},
                {"name":"none","kept_env":null,"rule":{}},
                {"name":"absent","rule":{}}
            ]
        }))?;
        assert_eq!(parsed.rules[0].kept_env, ["CODEX_HOME"]);
        assert_eq!(parsed.rules[1].kept_env, ["MYAGENT_HOME", "MYAGENT_TOKEN"]);
        assert!(parsed.rules[2].kept_env.is_empty());
        assert!(parsed.rules[3].kept_env.is_empty());
        assert!(!format!("{parsed:?}").contains("fixture-secret"));
        Ok(())
    }

    #[test]
    fn resume_rules_accept_null_defaults_and_ignore_unknown_flags() -> Result<()> {
        let empty: ResumeRules =
            serde_json::from_str(r#"{"resume_rules":null,"resume_rules_omitted":null}"#)?;
        assert!(empty.rules.is_empty() && empty.omitted.is_empty());
        let parsed: ResumeRules = serde_json::from_str(
            r#"{"resume_rules":[
                {"name":"codex","built_in":true,"changes":null,"rule":{"flags":null}},
                {"name":"fixture","rule":{"flags":{
                    "--keep":"keep",
                    "--drop":{"1":"drop","values":["fixture-argument"]},
                    "--future":{"1":"future"}
                }}}
            ]}"#,
        )?;
        assert!(!parsed.rules[0].locally_configured());
        assert!(!parsed.rules[0].detects_foreground());
        assert!(!parsed.rules[0].has_run_override());
        assert_eq!(parsed.rules[0].flags(), (Vec::new(), Vec::new()));
        assert_eq!(parsed.rules[1].flags(), (vec!["--keep"], vec!["--drop"]));
        assert!(!format!("{parsed:?}").contains("fixture-argument"));
        Ok(())
    }

    #[test]
    fn preview_26_resume_rules_show_detection_and_refused_overrides_without_arguments() -> Result<()>
    {
        let parsed: ResumeRules = serde_json::from_value(serde_json::json!({
            "resume_rules": [{
                "name": "demo",
                "rule": { "detect": true, "run": ["npm", "fixture-private-argument"], "flags": {"-v":"drop"} },
                "changes": [
                    {"key":"resume.trust.demo.dir"},
                    {"key":"resume.trust.demo.flags.--unsafe"},
                    {"key":"resume.trust.demo.flags.-v"}
                ]
            }]
        }))?;
        let rule = &parsed.rules[0];
        assert!(rule.detects_foreground() && rule.has_run_override());
        // Preview 26 omits dir from its effective rule when set to false.
        assert!(rule.directories().is_empty());
        assert_eq!(rule.refused_flag_overrides(), ["--unsafe"]);
        assert!(!format!("{parsed:?}").contains("fixture-private-argument"));
        Ok(())
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn resume_config_bounds_both_pipes_and_reaps_timed_out_helper() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let marker = directory.path().join("helper.pid");
        let limit = 16;
        for output in ["printf '%32s' 'fixture'", "printf '%32s' 'fixture' >&2"] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", output]);
            let failure =
                checked_resume_config(command, directory.path(), Duration::from_secs(2), limit)
                    .expect_err("oversized output must be refused");
            assert!(failure.to_string().contains("exceeds the limit"));
        }
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                "printf '%s' \"$$\" > \"$1\"; exec sleep 20",
                "fixture",
            ])
            .arg(&marker);
        let start = Instant::now();
        let failure =
            checked_resume_config(command, directory.path(), Duration::from_millis(500), limit)
                .expect_err("long-running helper must time out");
        assert!(failure.to_string().contains("timed out"));
        assert!(start.elapsed() < Duration::from_secs(3));
        let pid: u32 = std::fs::read_to_string(marker)?.parse()?;
        assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
        Ok(())
    }
}
