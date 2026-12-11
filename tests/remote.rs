mod common;

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use common::Server;
use rex_api::{
    connection::Input,
    workspace::{Workspace, WorkspaceAction},
};
use rex_client::{
    remote::{SshPromptMode, SshTunnel, reconnect::WorkspaceTunnel},
    terminal::TerminalMirror,
};
use std::{
    env, fs,
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Sshd(Child);
impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn key(path: &Path) -> Result<()> {
    ensure!(
        Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(path)
            .status()?
            .success(),
        "fixture key generation failed"
    );
    Ok(())
}

fn script(path: &Path, content: &str) -> Result<()> {
    fs::write(path, content)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[tokio::test]
async fn openssh_workspace_and_pane() -> Result<()> {
    // A child invocation scopes PATH and our ephemeral OpenSSH configuration to
    // this one client without changing process-wide state in the test runner.
    if let Some(uri) = env::var_os("REX_TEST_SSH_ADDRESS") {
        let uri = uri.to_str().context("fixture address")?;
        let trust = env::var("REX_TEST_TRUST").unwrap();
        if trust == "custom-agent" {
            let socket = env::var_os("REX_TEST_AGENT_SOCKET").context("private agent socket")?;
            let tunnel = rex_client::remote::reconnect::WorkspaceTunnel::connect_with_agent(
                uri,
                Some(Path::new(&socket)),
                SshPromptMode::Automatic,
                |detail| eprintln!("{detail}"),
            )?;
            let session = rex_client::remote::operations::new_session(tunnel.socket())?;
            let mut workspace = Workspace::open(tunnel.socket(), Some(&session)).await?;
            let view = workspace
                .state()
                .view
                .as_ref()
                .context("new session on SSH host")?;
            assert_eq!(view.session_id, session);
            let block = &view.windows[0].layers[0].blocks[0].block_id;
            let dir = tempfile::tempdir()?;
            let source = dir.path().join("binary from SSH host");
            let destination = dir.path().join("local download");
            let payload: Vec<_> = (0..160_000).map(|b| (b % 251) as u8).collect();
            fs::write(&source, &payload)?;
            let listing = rex_api::files::list(
                tunnel.socket(),
                &session,
                block,
                dir.path().to_str().unwrap(),
                "binary",
                true,
            )
            .await?;
            assert_eq!(listing.entries[0].path, source.to_str().unwrap());
            rex_api::files::download(
                tunnel.socket(),
                &session,
                block,
                &listing.entries[0].path,
                &destination,
            )
            .await?;
            assert_eq!(fs::read(&destination)?, payload);
            rex_api::files::upload(tunnel.socket(), &session, block, &[destination]).await?;
            workspace.close().await?;
            return Ok(());
        }
        let reconnecting = if trust == "reconnect" {
            Some(WorkspaceTunnel::connect_with_agent(
                uri,
                None,
                SshPromptMode::Automatic,
                |detail| eprintln!("{detail}"),
            )?)
        } else {
            None
        };
        let direct = if reconnecting.is_none() {
            let answer = trust.clone();
            let result = SshTunnel::connect_with_prompt(uri, move |p| {
                if answer == "accept" || answer == "cancel" {
                    ensure!(
                        p.text.contains("fingerprint") || p.text.contains("authenticity"),
                        "unexpected confirmation text"
                    );
                    return Ok(Some(if answer == "accept" { "yes" } else { "no" }.into()));
                }
                anyhow::bail!("unexpected SSH prompt: {}", p.kind)
            });
            if trust == "changed" || trust == "cancel" {
                let err = result.err().context("an untrusted host key was accepted")?;
                ensure!(
                    err.to_string().to_lowercase().contains("host key"),
                    "unexpected error: {err:#}"
                );
                return Ok(());
            }
            Some(result?)
        } else {
            None
        };
        let socket = reconnecting
            .as_ref()
            .map(WorkspaceTunnel::socket)
            .or_else(|| direct.as_ref().map(SshTunnel::socket))
            .context("fixture tunnel")?
            .to_owned();
        assert_eq!(
            socket
                .parent()
                .context("forwarding directory")?
                .metadata()?
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let mut app = Workspace::open(&socket, None).await?;
        app.set_terminal_compression(true);
        let identity = &app.state().server;
        assert_eq!(
            identity.pid.context("missing forwarded server PID")?,
            env::var("REX_TEST_REMOTE_SERVER_PID")?.parse::<u64>()?
        );
        assert_eq!(
            identity
                .build
                .as_ref()
                .context("missing forwarded server version")?
                .rex_version,
            env::var("REX_TEST_REMOTE_SERVER_VERSION")?
        );
        app.apply(WorkspaceAction::NewSession).await?;
        let s = app.state().view.as_ref().context("session missing")?;
        let id = s.session_id.clone();
        let block = s.windows[0].layers[0].blocks[0].block_id.clone();
        let mut data = app.open_terminal(&id, &block).await?;
        let mut mirror = TerminalMirror::new(data.channel_nonce());
        tokio::time::timeout(Duration::from_secs(5), async {
            while !mirror.is_ready() {
                mirror.push(
                    &data
                        .next_chunk()
                        .await?
                        .context("terminal closed before initial snapshot")?,
                )?;
            }
            let rgb = [223, 41, 73].repeat(16 * 16);
            let encoded = STANDARD.encode(&rgb);
            let command = format!(
                r"printf '\033_Ga=T,f=24,i=73,s=16,v=16,c=7,r=3,q=2;%s\033\' '{encoded}'; printf '%s%s\n' rex-compressed -live"
            );
            app.terminal_input(&id, &block, Input::Paste(command)).await?;
            app.terminal_input(
                &id,
                &block,
                Input::DirectKey(serde_json::json!({
                    "key":"enter", "text":"", "unshifted_codepoint":0,
                    "mods":"", "consumed_mods":"", "action":"press", "composing":false,
                })),
            )
            .await?;
            while !mirror
                .viewport()?
                .lines()
                .any(|line| line.trim() == "rex-compressed-live")
            {
                mirror.push(
                    &data
                        .next_chunk()
                        .await?
                        .context("terminal closed before live output")?,
                )?;
            }
            let terminal = mirror.terminal().context("missing terminal replica")?;
            let graphics = terminal.kitty_graphics()?;
            let image = graphics.image(73).context("missing compressed terminal image")?;
            assert_eq!(image.data()?, rgb);
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        data.close().await?;
        app.release_terminal(&id, &block).await?;
        app.close().await?;
        if let Some(relay) = reconnecting {
            assert_eq!(relay.endpoint(), uri);
            let target = fs::read_link(relay.socket())?;
            let control = fs::read_to_string(
                env::var_os("REX_TEST_CONTROL_PATH").context("fixture ControlPath file")?,
            )?;
            ensure!(
                Command::new("ssh")
                    .args(["-S", control.trim(), "-O", "exit", "--", "fixture"])
                    .status()?
                    .success(),
                "interrupt private OpenSSH master"
            );
            tokio::time::timeout(Duration::from_secs(12), async {
                while fs::read_link(relay.socket()).ok().as_ref() == Some(&target) {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .context("workspace did not replace the SSH tunnel")?;
            let mut resumed = Workspace::open(relay.socket(), Some(&id)).await?;
            resumed.set_terminal_compression(true);
            let mut stream = resumed.open_terminal(&id, &block).await?;
            ensure!(
                stream.next_chunk().await?.is_some(),
                "no recovered pane snapshot"
            );
            stream.close().await?;
            resumed.release_terminal(&id, &block).await?;
            resumed.close().await?;
            drop(relay);
        } else {
            drop(direct);
        }
        assert!(!socket.parent().context("forwarding directory")?.exists());
        return Ok(());
    }

    let sshd = ["/usr/sbin/sshd", "/usr/local/sbin/sshd"]
        .into_iter()
        .find(|s| Path::new(s).is_file());
    let Some(sshd) = sshd else {
        eprintln!("skipping SSH interoperability test: sshd is unavailable");
        return Ok(());
    };
    let server = Server::start()?;
    let status: serde_json::Value =
        serde_json::from_str(&server.rex(&["api", "call", "server.status"])?)?;
    let version: serde_json::Value =
        serde_json::from_str(&server.rex(&["api", "call", "server.version"])?)?;
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let root = dir.path().display();
    let host = dir.path().join("host");
    let identity = dir.path().join("identity");
    key(&host)?;
    key(&identity)?;
    let primary = TcpListener::bind(("127.0.0.1", 0))?;
    let restricted = TcpListener::bind(("127.0.0.1", 0))?;
    let port = primary.local_addr()?.port();
    let restricted_port = restricted.local_addr()?.port();
    let user = String::from_utf8(Command::new("id").arg("-un").output()?.stdout)?;
    let user = user.trim();
    let config = dir.path().join("sshd_config");
    let log = dir.path().join("sshd_log");
    let discovery = dir.path().join("discovery");
    script(
        &discovery,
        &format!(
            "#!/bin/sh\nif [ \"${{SSH_ORIGINAL_COMMAND:-}}\" = : ]; then\n    printf '%s\\n' \"${{SSH_TTY:-primed}}\" >> '{root}/primed.log'\n    exit 0\nfi\nprintf '%s\\n' discovered >> '{root}/discovery.log'\nprintf '%s\\n' 'rexorz: remote endpoint'\nrex --autostart=false -S '{}' whoami --json || exit\nprintf '%s\\n' 'rexorz: session ready'\nexec cat >/dev/null\n",
            server.socket.display()
        ),
    )?;
    fs::write(
        &config,
        format!(
            "Port {port}\nPort {restricted_port}\nListenAddress 127.0.0.1\nAddressFamily inet\nHostKey {root}/host\nPidFile {root}/sshd.pid\nAuthorizedKeysFile {root}/identity.pub\nAllowUsers {user}\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nAllowAgentForwarding no\nPermitUserRC no\nPrintLastLog no\nStrictModes no\nForceCommand {root}/discovery\nMatch LocalPort {restricted_port}\nMaxSessions 0\n"
        ),
    )?;
    drop((primary, restricted));
    let mut daemon = Sshd(
        Command::new(sshd)
            .args(["-D", "-e", "-f"])
            .arg(config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log)?)
            .spawn()?,
    );
    let until = Instant::now() + Duration::from_secs(5);
    while TcpStream::connect(("127.0.0.1", port)).is_err()
        || TcpStream::connect(("127.0.0.1", restricted_port)).is_err()
    {
        ensure!(
            daemon.0.try_wait()?.is_none() && Instant::now() < until,
            "starting private sshd: {}",
            fs::read_to_string(&log)?
        );
        thread::sleep(Duration::from_millis(20));
    }

    let client_config = dir.path().join("client_config");
    fs::write(
        &client_config,
        format!(
            "Host fixture 127.0.0.1\n HostName 127.0.0.1\n Port {port}\n User {user}\n IdentityFile {root}/identity\n IdentityAgent none\n IdentitiesOnly yes\n StrictHostKeyChecking ask\n UserKnownHostsFile {root}/known_hosts\n GlobalKnownHostsFile /dev/null\n UpdateHostKeys no\n"
        ),
    )?;
    let ssh = String::from_utf8(Command::new("which").arg("ssh").output()?.stdout)?;
    script(
        &dir.path().join("ssh"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = -T ]; then for value do if [ \"${{previous:-}}\" = -S ]; then printf '%s\\n' \"$value\" > \"$REX_TEST_CONTROL_PATH\"; printf '%s %s\\n' \"$$\" \"$value\" >> \"$REX_TEST_SSH_RECORD\"; break; fi; previous=$value; done; fi\nexec '{}' -F '{}' \"$@\"\n",
            ssh.trim(),
            client_config.display()
        ),
    )?;
    let known = dir.path().join("known_hosts");
    let trusts = |key: &str| -> Result<()> {
        let public_key = fs::read_to_string(dir.path().join(key))?;
        fs::write(
            &known,
            format!("[127.0.0.1]:{port},[127.0.0.1]:{restricted_port} {public_key}"),
        )?;
        Ok(())
    };
    let path = env::join_paths(
        std::iter::once(dir.path().to_owned())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )?;
    let explicit = format!("ssh://{user}@127.0.0.1:{port}{}", server.socket.display());
    let forwarding_only = format!(
        "ssh://{user}@127.0.0.1:{restricted_port}{}",
        server.socket.display()
    );
    let primed = dir.path().join("primed.log");
    let agent_socket = dir.path().join("agent.sock");
    let _agent = Sshd(
        Command::new("ssh-agent")
            .args(["-D", "-a"])
            .arg(&agent_socket)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let end = Instant::now() + Duration::from_secs(3);
    while !agent_socket.exists() {
        ensure!(Instant::now() < end, "starting private SSH agent");
        thread::sleep(Duration::from_millis(10));
    }
    ensure!(
        Command::new("ssh-add")
            .arg(&identity)
            .env("SSH_AUTH_SOCK", &agent_socket)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success(),
        "loading fixture identity"
    );
    let record = dir.path().join("ssh-processes");
    for (address, trust) in [
        ("fixture", "known"),
        (&explicit, "known"),
        (&explicit, "reconnect"),
        (&forwarding_only, "exec-denied"),
        (&explicit, "cancel"),
        (&explicit, "accept"),
        (&explicit, "changed"),
        (&explicit, "custom-agent"),
    ] {
        match trust {
            "known" | "reconnect" | "exec-denied" | "custom-agent" => trusts("host.pub")?,
            "changed" => trusts("identity.pub")?,
            _ => fs::write(&known, "")?,
        }
        let mut child = Command::new(env::current_exe()?);
        if trust == "custom-agent" {
            // Only the selected agent can sign. The SSH config disables agent
            // use and SSH_AUTH_SOCK points at the wrong socket.
            let config = fs::read_to_string(&client_config)?.replace(
                &format!("IdentityFile {root}/identity"),
                &format!("IdentityFile {root}/identity.pub"),
            );
            fs::write(&client_config, config)?;
            child
                .env("SSH_AUTH_SOCK", dir.path().join("wrong-agent"))
                .env("REX_TEST_AGENT_SOCKET", &agent_socket);
        }
        let runtime = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        child
            .args(["--exact", "openssh_workspace_and_pane", "--nocapture"])
            .env("PATH", &path)
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("REX_TEST_CONTROL_PATH", dir.path().join("control"))
            .env("REX_TEST_SSH_RECORD", &record)
            .env(
                "REXORZ_SSH_ASKPASS_EXE",
                env!("CARGO_BIN_EXE_rexorz-headless"),
            )
            .env(
                "REX_TEST_REMOTE_SERVER_PID",
                status["pid"].as_u64().context("fixture PID")?.to_string(),
            )
            .env(
                "REX_TEST_REMOTE_SERVER_VERSION",
                version["rex_version"].as_str().context("fixture version")?,
            )
            .env("REX_TEST_SSH_ADDRESS", address)
            .env("REX_TEST_TRUST", trust);
        fs::write(&record, "")?;
        fs::write(&primed, "")?;
        let output = child.output()?;
        assert_ssh_reaped(&record)?;
        ensure!(
            output.status.success(),
            "SSH fixture failed for {address}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = match (address, trust) {
            (_, "reconnect") => "primed\nprimed\n",
            (_, "accept" | "custom-agent") => "primed\n",
            (address, "known") if address == explicit => "primed\n",
            _ => "",
        };
        assert_eq!(fs::read_to_string(&primed)?, expected, "{address} {trust}");
    }
    let config = fs::read_to_string(&client_config)?
        .replace(" IdentityAgent none\n", " IdentityAgent SSH_AUTH_SOCK\n");
    fs::write(&client_config, config)?;
    let session = rex_client::remote::operations::new_session(&server.socket)?;
    for sig in [
        rustix::process::Signal::HUP,
        rustix::process::Signal::INT,
        rustix::process::Signal::TERM,
    ] {
        let output = dir.path().join("headless-output");
        let log = fs::File::create(&output)?;
        fs::write(&record, "")?;
        let mut app = Sshd(
            Command::new(env!("CARGO_BIN_EXE_rexorz-headless"))
                .args(["--ssh", &explicit, "--session", &session, "--follow"])
                .env("PATH", &path)
                .env("SSH_AUTH_SOCK", &agent_socket)
                .env("REX_TEST_CONTROL_PATH", dir.path().join("control"))
                .env("REX_TEST_SSH_RECORD", &record)
                .stdout(log)
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(6);
        while output.metadata()?.len() == 0 {
            ensure!(
                app.0.try_wait()?.is_none() && Instant::now() < deadline,
                "waiting for SSH terminal"
            );
            thread::sleep(Duration::from_millis(20));
        }
        let ssh = fs::read_to_string(&record)?;
        let (_, control) = ssh.trim().split_once(' ').context("private SSH master")?;
        let stable_socket = fs::read_dir("/tmp")?
            .filter_map(Result::ok)
            .find_map(|entry| {
                let base = entry.path();
                if !base.file_name()?.to_str()?.starts_with("rex-relay-") {
                    return None;
                }
                let target = fs::read_link(base.join("server.sock")).ok()?;
                (target.parent()? == Path::new(control).parent()?).then_some(base)
            })
            .context("workspace runtime directory")?;
        let pid = rustix::process::Pid::from_raw(app.0.id() as i32).context("headless PID")?;
        rustix::process::kill_process(pid, sig)?;
        let deadline = Instant::now() + Duration::from_secs(2);
        let status = loop {
            if let Some(status) = app.0.try_wait()? {
                break status;
            }
            ensure!(Instant::now() < deadline, "headless shutdown timed out");
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(status.code(), Some(128 + sig.as_raw()));
        assert_ssh_reaped(&record)?;
        assert!(!stable_socket.exists());
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("discovery.log"))?,
        "discovered\n"
    );
    Ok(())
}

fn assert_ssh_reaped(record: &Path) -> Result<()> {
    let entries = fs::read_to_string(record)?;
    ensure!(!entries.is_empty(), "test never started OpenSSH");
    for entry in entries.lines() {
        let (pid, control) = entry.split_once(' ').context("recorded SSH process")?;
        ensure!(
            !Path::new("/proc").join(pid).exists(),
            "OpenSSH PID {pid} survived"
        );
        let control = Path::new(control);
        assert_eq!(
            control.file_name().and_then(|name| name.to_str()),
            Some("cm")
        );
        let runtime = control.parent().context("private SSH runtime directory")?;
        ensure!(
            !runtime.exists(),
            "SSH runtime survived: {}",
            runtime.display()
        );
    }
    Ok(())
}

#[test]
fn shared_home_catalog() -> Result<()> {
    use rex_client::remote::hosts::{add_ssh_host, remove_saved_host, saved_hosts};
    if env::var_os("REX_TEST_PRIVATE_HOME").is_some() {
        add_ssh_host("Lab", "dev@fixture:2222/remote.sock")?;
        let table = saved_hosts()?;
        assert!(table.warnings.is_empty());
        let host = table
            .hosts
            .iter()
            .find(|h| h.label == "Lab")
            .context("saved host")?;
        assert_eq!(
            host.ssh_endpoints().collect::<Vec<_>>(),
            vec!["ssh://dev@fixture:2222/remote.sock"]
        );
        assert!(add_ssh_host("Lab", "wrong-host").is_err());
        assert_eq!(saved_hosts()?.hosts.len(), 1);
        let cli = Command::new("rex")
            .args(["--autostart=false", "hosts", "list", "--json"])
            .output()?;
        let json: serde_json::Value = serde_json::from_slice(&cli.stdout)?;
        assert_eq!(json["hosts"][0]["host"]["id"], host.id);
        remove_saved_host(host)?;
        assert!(saved_hosts()?.hosts.is_empty());
        return Ok(());
    }
    let server = Server::start()?;
    let dir = server.socket.parent().context("fixture runtime")?;
    let output = Command::new(env::current_exe()?)
        .args(["--exact", "shared_home_catalog", "--nocapture"])
        .env("REX_TEST_PRIVATE_HOME", "1")
        .env_remove("REX_SERVER")
        .env_remove("REX_HOME")
        .env("REX_RUNTIME_DIR", dir)
        .env("XDG_RUNTIME_DIR", dir)
        .env("XDG_STATE_HOME", dir)
        .env("XDG_CONFIG_HOME", dir)
        .output()?;
    ensure!(
        output.status.success(),
        "Rex home fixture failed: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[tokio::test]
async fn socket_and_agent_forwards_stop_with_the_workspace_task() -> Result<()> {
    use rex_client::remote::operations::{SessionForward, run_session_forward, tunnel_info};
    use serde_json::Value;
    use std::os::unix::net::UnixListener;

    let server = Server::start()?;
    let version: Value = serde_json::from_str(&server.rex(&["api", "call", "server.version"])?)?;
    if version["api_revision"].as_u64().unwrap_or_default() < 29 {
        return Ok(());
    }
    let session: Value = serde_json::from_str(&server.rex(&["new", "--json", "--", "/bin/sh"])?)?;
    let session = session["session_id"].as_str().context("created session")?;
    let fixtures = tempfile::tempdir()?;
    let listener = fixtures.path().join("listen.sock");
    let target = fixtures.path().join("target.sock");
    let _dummy_agent = UnixListener::bind(&target)?;
    let spec = format!("{}:{}", listener.display(), target.display());
    let list = || -> Result<Vec<Value>> {
        let report: Value =
            serde_json::from_str(&server.rex(&["forward", "ls", "--json", "-s", session])?)?;
        Ok(report["forwards"]
            .as_array()
            .context("forward list")?
            .clone())
    };
    for (forward, flavor, agent) in [
        (SessionForward::Local(spec.clone()), "dial", false),
        (SessionForward::Remote(spec), "listen", false),
        (
            SessionForward::SshAgent(Some(target.clone())),
            "listen",
            true,
        ),
    ] {
        let mut task = Box::pin(run_session_forward(&server.socket, session, forward));
        let block = tokio::select! {
            result = &mut task => anyhow::bail!("forward stopped at startup: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Some(id) = list()?.first().and_then(|item| item["block_id"].as_str()) {
                        break Ok::<_, anyhow::Error>(id.to_owned());
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            }) => result??,
        };
        let info = tunnel_info(&server.socket, session, &block)?;
        assert_eq!(info.flavor, flavor);
        assert_eq!(info.ssh_agent, agent);
        assert_eq!(
            info.target
                .as_ref()
                .or(info.client_target.as_ref())
                .map(Path::new),
            Some(target.as_path())
        );
        drop(task);
        assert!(list()?.is_empty());
        assert!(!listener.exists());
    }
    Ok(())
}
