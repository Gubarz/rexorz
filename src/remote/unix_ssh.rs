use super::{
    SshPromptMode, askpass, ssh_address,
    ssh_output::{LoginCapture, LoginOutput},
    stop_child,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use std::{
    env,
    ffi::OsString,
    fs::{OpenOptions, Permissions},
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::{FileTypeExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

#[derive(Debug)]
pub struct SshPrompt {
    pub kind: String,
    pub text: String,
    pub(super) cancellation: askpass::Cancellation,
}

pub struct SshTunnel {
    socket: PathBuf,
    pub(super) process: Option<Child>,
    input: Option<ChildStdin>,
    output: Option<LoginCapture>,
    _runtime: TempDir,
}

const BEGIN: &str = "rexorz: remote endpoint";
const READY: &str = "rexorz: session ready";
const SETUP_CLOSED: &str = "SSH connection closed during setup. Check the host key, authentication, and remote Rex installation.";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

impl SshTunnel {
    pub fn connect_with_prompt(
        address: &str,
        prompt: impl FnMut(&SshPrompt) -> Result<Option<String>> + Send + 'static,
    ) -> Result<Self> {
        Self::start(
            address,
            None,
            prompt,
            |detail| eprintln!("{detail}"),
            || false,
        )
    }

    pub(super) fn start(
        address: &str,
        agent: Option<&Path>,
        prompt: impl FnMut(&SshPrompt) -> Result<Option<String>> + Send + 'static,
        progress: impl Fn(&str) + Send + Sync + 'static,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self> {
        ensure!(!cancelled(), "SSH connection cancelled");
        let address = ssh_address(address)?;
        let rest = address.strip_prefix("ssh://").context("SSH destination")?;
        let (target, explicit) = rest
            .split_once('/')
            .map_or((address.as_str(), None), |(target, path)| {
                (&address[..6 + target.len()], Some(format!("/{path}")))
            });
        let runtime = tempfile::Builder::new()
            .prefix("rex-ssh-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let master = runtime.path().join("cm");
        let socket = runtime.path().join("rex.sock");
        let askpass = askpass::Bridge::new(runtime.path(), prompt)?;
        if let Some(path) = &explicit {
            validate_remote_socket(path)?;
        }
        let mut ssh = Command::new("ssh");
        ssh.args([
            "-T",
            "-o",
            "ControlMaster=yes",
            "-o",
            "ControlPersist=no",
            "-o",
            "ForkAfterAuthentication=no",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "TCPKeepAlive=yes",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "StreamLocalBindUnlink=yes",
            "-o",
            "StreamLocalBindMask=0177",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ConnectTimeout=10",
            "-S",
        ])
        .arg(&master);
        if let Some(agent) = agent {
            ssh.args(["-o", "IdentityAgent=SSH_AUTH_SOCK"])
                .env("SSH_AUTH_SOCK", agent);
        }
        let tune_latency = explicit.is_some();
        if tune_latency {
            ssh.args(["-N", "--", target])
                .stdin(Stdio::null())
                .stdout(Stdio::null());
        } else {
            ssh.args(["-o", "SessionType=default", "--", target])
                .arg(discover_endpoint_command())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
        }
        askpass.configure(&mut ssh)?;
        let mut child = ssh
            .stderr(Stdio::piped())
            .spawn()
            .context("starting the OpenSSH connection")?;
        let input = child.stdin.take();
        let output = child.stdout.take();
        let stderr = child.stderr.take().context("piped OpenSSH stderr")?;
        let mut tunnel = Self {
            socket,
            process: Some(child),
            input,
            output: None,
            _runtime: runtime,
        };
        let detail = LoginOutput::new(progress);
        tunnel.output = Some(detail.capture(stderr)?);
        let until = Instant::now() + LOGIN_TIMEOUT;
        let remote_path = match explicit {
            Some(path) => wait_for_master(
                &master,
                tunnel.process.as_mut().context("OpenSSH process")?,
                until,
                &cancelled,
            )
            .map(|()| path),
            None => wait_for_endpoint(
                output.context("piped OpenSSH stdout")?,
                detail.clone(),
                until,
                &cancelled,
            ),
        }
        .map_err(|error| askpass.error().map_or(error, anyhow::Error::msg));
        drop(askpass);
        let remote_path = match remote_path {
            Ok(path) => path,
            Err(error) => {
                tunnel.close();
                let detail = detail.detail();
                return Err(if detail.is_empty() {
                    error
                } else {
                    anyhow!("{error:#}\n{detail}")
                });
            }
        };
        let forward = format!("{}:{remote_path}", tunnel.socket.display());
        let output = mux_output(
            mux(&master).args(["-O", "forward", "-L", &forward, "--", target]),
            Duration::from_secs(3),
            &cancelled,
        )
        .context("requesting the Rex socket forward from OpenSSH")?;
        ensure!(
            output.status.success(),
            "OpenSSH could not forward the Rex socket: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        ensure!(
            tunnel.socket.symlink_metadata()?.file_type().is_socket(),
            "OpenSSH did not bind a Unix socket"
        );
        if tune_latency {
            prime_ssh_session(&master, target, &cancelled);
            ensure!(!cancelled(), "SSH connection cancelled");
        }
        detail.finish();
        Ok(tunnel)
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }
}

fn wait_for_master(
    master: &Path,
    process: &mut Child,
    until: Instant,
    cancelled: &impl Fn() -> bool,
) -> Result<()> {
    loop {
        ensure!(!cancelled(), "SSH connection cancelled");
        ensure!(
            Instant::now() < until,
            "SSH login timed out after 5 minutes"
        );
        ensure!(process.try_wait()?.is_none(), "{SETUP_CLOSED}");
        match master.symlink_metadata() {
            Ok(metadata) => {
                ensure!(
                    metadata.file_type().is_socket(),
                    "Invalid OpenSSH control socket"
                );
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn wait_for_endpoint(
    output: std::process::ChildStdout,
    detail: LoginOutput,
    until: Instant,
    cancelled: &impl Fn() -> bool,
) -> Result<String> {
    let (ready, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("rex-ssh-ready".into())
        .spawn(move || {
            let _ = ready.send(read_endpoint(BufReader::new(output), &detail));
        })?;
    loop {
        ensure!(!cancelled(), "SSH connection cancelled");
        ensure!(
            Instant::now() < until,
            "SSH login timed out after 5 minutes"
        );
        match receive.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("{SETUP_CLOSED}"),
        }
    }
}

fn discover_endpoint_command() -> String {
    const BUNDLED_REX: &str = "Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex";
    format!(
        r#"sh -c '
printf "%s\n" "{BEGIN}"
rex=rex
if ! command -v rex >/dev/null 2>&1; then
    for candidate in "$HOME/Applications/{BUNDLED_REX}" "/Applications/{BUNDLED_REX}"; do
        if [ -x "$candidate" ]; then
            rex="$candidate"
            break
        fi
    done
fi
"$rex" whoami --json || exit
printf "%s\n" "{READY}"
exec cat >/dev/null
'"#
    )
}

fn mux_output(
    command: &mut Command,
    limit: Duration,
    cancelled: &impl Fn() -> bool,
) -> Result<std::process::Output> {
    ensure!(!cancelled(), "SSH connection cancelled");
    let mut child = command
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    wait_ssh_command(&mut child, limit, cancelled)?;
    Ok(child.wait_with_output()?)
}

fn prime_ssh_session(master: &Path, target: &str, cancelled: &impl Fn() -> bool) {
    if cancelled() {
        return;
    }
    // On OpenSSH 9.9, opening a command session enables TCP_NODELAY on the server.
    if let Ok(mut child) = mux(master)
        .args(["-T", "-o", "SessionType=default", "--", target, ":"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        let _ = wait_ssh_command(&mut child, Duration::from_millis(250), cancelled);
    }
}

fn wait_ssh_command(
    child: &mut Child,
    limit: Duration,
    cancelled: &impl Fn() -> bool,
) -> Result<()> {
    let until = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Ok(()),
            Ok(None) if !cancelled() && Instant::now() < until => {
                thread::sleep(Duration::from_millis(10))
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                result?;
                ensure!(!cancelled(), "SSH connection cancelled");
                bail!("OpenSSH multiplex command timed out");
            }
        }
    }
}

fn read_endpoint(mut reader: impl BufRead, detail: &LoginOutput) -> Result<String> {
    #[derive(Deserialize)]
    struct Endpoint {
        endpoint: String,
    }

    let mut response = String::new();
    let mut collecting = false;
    for _ in 0..512 {
        let mut line = String::new();
        if std::io::Read::take(&mut reader, 65_537).read_line(&mut line)? == 0 {
            break;
        }
        ensure!(
            line.len() <= 65_536,
            "OpenSSH endpoint discovery line is too long"
        );
        match line.trim_end() {
            BEGIN => collecting = true,
            READY => {
                let report: Endpoint =
                    serde_json::from_str(&response).context("reading Rex endpoint")?;
                let path = report
                    .endpoint
                    .strip_prefix("unix://")
                    .context("Rex did not report a Unix socket")?;
                let path = percent_encoding::percent_decode_str(path).decode_utf8()?;
                validate_remote_socket(&path)?;
                return Ok(path.into_owned());
            }
            _ if collecting => {
                ensure!(
                    response.len() + line.len() <= 65_536,
                    "Rex endpoint response is too large"
                );
                response.push_str(&line);
            }
            _ => detail.record(&line),
        }
    }
    bail!("{SETUP_CLOSED}")
}

fn validate_remote_socket(path: &str) -> Result<()> {
    ensure!(
        path.starts_with('/') && !path.contains(':') && !path.chars().any(char::is_control),
        "Invalid remote Rex socket"
    );
    Ok(())
}

fn mux(master: &Path) -> Command {
    let mut ssh = Command::new("ssh");
    ssh.args([
        "-F",
        "/dev/null",
        "-o",
        "ControlMaster=no",
        "-o",
        "BatchMode=yes",
        "-o",
        "ProxyCommand=/bin/false",
        "-o",
        "StreamLocalBindUnlink=yes",
        "-o",
        "StreamLocalBindMask=0177",
        "-S",
    ])
    .arg(master)
    .stdin(Stdio::null());
    ssh
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        self.close();
    }
}

impl SshTunnel {
    fn close(&mut self) {
        self.input.take();
        if let Some(mut child) = self.process.take() {
            stop_child(&mut child, rustix::process::Signal::TERM);
        }
        self.output.take();
    }
}

pub(super) fn askpass_program() -> OsString {
    let executable = |path: &Path| {
        std::fs::metadata(path)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    };
    let custom = env::var_os("SSH_ASKPASS").filter(|program| {
        let path = Path::new(program);
        if path.components().count() > 1 {
            executable(path)
        } else {
            env::split_paths(&env::var_os("PATH").unwrap_or_default())
                .any(|directory| executable(&directory.join(path)))
        }
    });
    custom
        .or_else(|| {
            [
                "/usr/libexec/openssh/ssh-askpass",
                "/usr/lib/openssh/ssh-askpass",
                "/usr/bin/ssh-askpass",
            ]
            .into_iter()
            .find(|program| executable(Path::new(program)))
            .map(OsString::from)
        })
        .unwrap_or_else(|| OsString::from("ssh-askpass"))
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
async fn screen_saver() -> zbus::Result<zbus::Proxy<'static>> {
    let bus = zbus::connection::Builder::session()
        .method_timeout(Duration::from_millis(500))
        .build()
        .await?;
    zbus::Proxy::new_owned(
        bus,
        "org.freedesktop.ScreenSaver",
        "/org/freedesktop/ScreenSaver",
        "org.freedesktop.ScreenSaver",
    )
    .await
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
async fn logind_session() -> zbus::Result<zbus::Proxy<'static>> {
    let bus = zbus::connection::Builder::system()
        .method_timeout(Duration::from_millis(500))
        .build()
        .await?;
    // logind does not emit property change signals on its caller-relative auto path.
    zbus::proxy::Builder::new(&bus)
        .destination("org.freedesktop.login1")
        .path("/org/freedesktop/login1/session/auto")
        .interface("org.freedesktop.login1.Session")
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
fn wait_for_unlock(
    mut active: impl FnMut() -> Option<bool>,
    cancelled: impl Fn() -> bool,
) -> Option<bool> {
    if cancelled() {
        return Some(false);
    }
    let mut locked = active()?;
    while locked && !cancelled() {
        thread::sleep(Duration::from_millis(250));
        // Losing the service after a reported lock invalidates the challenge.
        let Some(next) = active() else {
            return Some(false);
        };
        locked = next;
    }
    Some(!cancelled())
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
fn desktop_allows_prompt(cancelled: impl Fn() -> bool) -> bool {
    if let Ok(proxy) = zbus::block_on(screen_saver())
        && let Some(ready) = wait_for_unlock(
            || zbus::block_on(proxy.call("GetActive", &())).ok(),
            &cancelled,
        )
    {
        return ready;
    }
    if let Ok(session) = zbus::block_on(logind_session())
        && let Some(ready) = wait_for_unlock(
            || zbus::block_on(session.get_property("LockedHint")).ok(),
            &cancelled,
        )
    {
        return ready;
    }
    !cancelled()
}

pub(super) fn system_prompt(
    prompt: &SshPrompt,
    prompt_mode: SshPromptMode,
) -> Result<Option<String>> {
    let mode = env::var("SSH_ASKPASS_REQUIRE").unwrap_or_default();
    let display = env::var_os("DISPLAY").is_some() || env::var_os("WAYLAND_DISPLAY").is_some();
    let tty = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok();
    let graphical = matches!(prompt_mode, SshPromptMode::Graphical)
        || mode == "force"
        || (mode != "never" && display && (tty.is_none() || mode == "prefer"));
    if graphical {
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        if !desktop_allows_prompt(|| prompt.cancellation.is_cancelled()) {
            return Ok(None);
        }
        let mut askpass = Command::new(askpass_program());
        askpass
            .arg(&prompt.text)
            .stdin(Stdio::null())
            .env_remove("SSH_ASKPASS_PROMPT");
        if prompt.kind != "secret" {
            askpass.env("SSH_ASKPASS_PROMPT", &prompt.kind);
        }
        return prompt
            .cancellation
            .run(&mut askpass, &prompt.kind)
            .context("opening the system SSH_ASKPASS dialog");
    }
    if prompt.kind == "none" {
        eprintln!("{}", prompt.text);
        return Ok(Some(String::new()));
    }
    let mut tty = tty.ok_or_else(|| {
        anyhow!("SSH needs authentication but has no terminal or askpass display")
    })?;
    if prompt.kind == "secret" {
        let mut child = Command::new("systemd-ask-password");
        child
            .args(["--echo=no", "--timeout=0", "--", &prompt.text])
            .stdin(tty.try_clone()?)
            .stderr(tty);
        return prompt.cancellation.run(&mut child, &prompt.kind).context(
            "reading a hidden SSH answer; install systemd-ask-password or configure SSH_ASKPASS",
        );
    }
    writeln!(tty, "{}", prompt.text)?;
    tty.flush()?;
    let mut answer = Vec::new();
    while answer.len() < 1024 && !prompt.cancellation.is_cancelled() {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let mut fds = [PollFd::new(&tty, PollFlags::IN)];
        if poll(
            &mut fds,
            Some(&Timespec {
                tv_sec: 0,
                tv_nsec: 50_000_000,
            }),
        )? == 0
        {
            continue;
        }
        let mut byte = [0];
        if tty.read(&mut byte)? == 0 || matches!(byte[0], b'\n' | b'\r') {
            return Ok(
                askpass::affirmative(&String::from_utf8_lossy(&answer)).then(|| "yes".into())
            );
        }
        answer.push(byte[0]);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    #[test]
    fn ssh_prompts_wait_for_unlock_and_discard_expired_challenges() {
        let mut changes = [true, false].into_iter();
        assert_eq!(wait_for_unlock(|| changes.next(), || false), Some(true));
        assert_eq!(changes.len(), 0);
        assert_eq!(
            wait_for_unlock(|| panic!("expired prompt"), || true),
            Some(false)
        );
        assert_eq!(wait_for_unlock(|| None, || false), None);
        let mut disconnected = [true].into_iter();
        assert_eq!(
            wait_for_unlock(|| disconnected.next(), || false),
            Some(false)
        );
    }

    #[test]
    fn stalled_ssh_login_obeys_its_deadline() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut child = Command::new("sleep").arg("30").spawn()?;
        let start = Instant::now();
        let result = wait_for_master(
            &directory.path().join("missing"),
            &mut child,
            start + Duration::from_millis(20),
            &|| false,
        );
        stop_child(&mut child, rustix::process::Signal::TERM);
        assert!(format!("{:#}", result.unwrap_err()).contains("SSH login timed out"));
        assert!(start.elapsed() < Duration::from_secs(1));
        Ok(())
    }

    #[test]
    fn missing_master_does_not_start_a_second_ssh_connection() -> Result<()> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let target = format!("ssh://{}", listener.local_addr()?);
        let directory = tempfile::tempdir()?;
        prime_ssh_session(&directory.path().join("not-running"), &target, &|| false);
        assert!(matches!(
            listener.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
        Ok(())
    }

    #[test]
    fn discovers_mac_bundle_without_rex_on_path() -> Result<()> {
        let home = tempfile::tempdir()?;
        let bin = home.path().join("bin");
        let bundled = home
            .path()
            .join("Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS");
        std::fs::create_dir(&bin)?;
        std::fs::create_dir_all(&bundled)?;
        for utility in ["sh", "cat"] {
            std::os::unix::fs::symlink(format!("/bin/{utility}"), bin.join(utility))?;
        }
        for (dir, endpoint) in [(&bundled, "/tmp/bundle.sock"), (&bin, "/tmp/path.sock")] {
            let rex = dir.join("rex");
            std::fs::write(
                &rex,
                format!(
                    "#!/bin/sh\ntest \"$*\" = 'whoami --json' || exit 7\nprintf '%s\\n' '{{\"endpoint\":\"unix://{endpoint}\"}}'\n"
                ),
            )?;
            std::fs::set_permissions(&rex, Permissions::from_mode(0o700))?;
            let out = Command::new("/bin/sh")
                .args(["-c", &discover_endpoint_command()])
                .env("PATH", &bin)
                .env("HOME", home.path())
                .stdin(Stdio::null())
                .output()?;
            ensure!(
                out.status.success(),
                "SSH discovery failed: {:?}",
                out.stderr
            );
            assert_eq!(
                read_endpoint(out.stdout.as_slice(), &LoginOutput::new(|_| {}))?,
                endpoint
            );
        }
        Ok(())
    }
}
