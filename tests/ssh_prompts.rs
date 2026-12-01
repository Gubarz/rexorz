#![cfg(target_os = "linux")]

use anyhow::{Context, Result, ensure};
use rex_client::remote::{SshPromptMode, reconnect::WorkspaceTunnel};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};

const CHALLENGE: &str = "fixture SSH authenticity challenge";

fn fixture(directory: &Path) -> Result<()> {
    for (name, body) in [
        (
            "ssh",
            r#"#!/bin/sh
SSH_ASKPASS_PROMPT="$REX_TEST_PROMPT_KIND" "$SSH_ASKPASS" \
  'fixture SSH authenticity challenge' > "$REX_TEST_SSH_ANSWER"
exit 42
"#,
        ),
        (
            "askpass",
            r#"#!/bin/sh
printf '%s\n' "${SSH_ASKPASS_PROMPT:-secret}" "$1" > "$REX_TEST_DIALOG"
if [ "$REX_TEST_DECLINE" = yes ]; then exit 1; fi
printf '%s\n' fixture-secret
"#,
        ),
    ] {
        let path = directory.join(name);
        fs::write(&path, body)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn connect_fixture() -> Result<()> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context("the SSH prompt regression needs a controlling terminal")?;
    let presentation = env::var("REX_TEST_PRESENTATION")?;
    #[cfg(feature = "desktop")]
    if presentation == "startup" {
        let runtime = tokio::runtime::Runtime::new()?;
        let (_tunnel, startup) = WorkspaceTunnel::start_ssh("fixture".into(), None)?;
        ensure!(
            runtime
                .block_on(rex_client::remote::reconnect::wait_ssh_start(
                    startup,
                    |_| {}
                ))
                .is_err(),
            "fixture SSH unexpectedly connected"
        );
        return Ok(());
    }
    let mode = if presentation == "automatic" {
        SshPromptMode::Automatic
    } else {
        SshPromptMode::Graphical
    };
    match WorkspaceTunnel::connect_with_agent("fixture", None, mode, |_| {}) {
        Ok(_) => anyhow::bail!("fixture SSH unexpectedly connected"),
        Err(error) => eprintln!("{error:#}"),
    }
    Ok(())
}

fn run_case(presentation: &str, kind: &str, decline: bool, require: Option<&str>) -> Result<()> {
    let directory = tempfile::tempdir()?;
    fixture(directory.path())?;
    let dialog = directory.path().join("dialog");
    let answer = directory.path().join("answer");
    let search = env::var_os("PATH").context("test PATH")?;
    let search = env::join_paths(
        std::iter::once(directory.path().to_path_buf()).chain(env::split_paths(&search)),
    )?;
    let mut command = Command::new("python3");
    command
        .args([
            "-c",
            r#"import errno, os, pty, select, signal, sys, time
pid, terminal = pty.fork()
if pid == 0:
    os.execv(os.environ['REX_PROMPT_TEST_EXE'], [os.environ['REX_PROMPT_TEST_EXE'],
        '--exact', 'graphical_ssh_prompts_ignore_launch_terminal', '--nocapture'])
os.write(terminal, b'yes\n')
deadline = time.monotonic() + 8
while True:
    remaining = deadline - time.monotonic()
    if remaining <= 0 or not select.select([terminal], [], [], remaining)[0]:
        os.killpg(pid, signal.SIGKILL)
        break
    try:
        chunk = os.read(terminal, 65536)
    except OSError as error:
        if error.errno == errno.EIO:
            break
        raise
    if not chunk:
        break
    sys.stdout.buffer.write(chunk)
    sys.stdout.buffer.flush()
os.close(terminal)
_, status = os.waitpid(pid, 0)
sys.exit(os.waitstatus_to_exitcode(status))
"#,
        ])
        .env("REX_PROMPT_TEST_EXE", env::current_exe()?)
        .env("REX_TEST_PRESENTATION", presentation)
        .env("REX_TEST_PROMPT_KIND", kind)
        .env("REX_TEST_DECLINE", if decline { "yes" } else { "no" })
        .env("REX_TEST_DIALOG", &dialog)
        .env("REX_TEST_SSH_ANSWER", &answer)
        .env("HOME", directory.path())
        .env("PATH", search)
        .env("DISPLAY", ":fixture")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("SSH_ASKPASS_REQUIRE")
        .env("SSH_ASKPASS", directory.path().join("askpass"))
        .env(
            "REXORZ_SSH_ASKPASS_EXE",
            env!("CARGO_BIN_EXE_rexorz-headless"),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(require) = require {
        command.env("SSH_ASKPASS_REQUIRE", require);
    }
    let output = command
        .output()
        .context("starting the private SSH prompt PTY")?;
    let transcript = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    ensure!(
        output.status.success(),
        "{presentation}/{kind}: {transcript}"
    );
    check_reply(presentation, kind, decline, &dialog, &answer, &transcript)
}

fn check_reply(
    presentation: &str,
    kind: &str,
    decline: bool,
    dialog: &Path,
    answer: &Path,
    transcript: &str,
) -> Result<()> {
    if presentation == "automatic" {
        ensure!(
            !dialog.exists(),
            "headless prompting unexpectedly opened a dialog"
        );
        ensure!(
            transcript.contains(CHALLENGE),
            "missing terminal confirmation"
        );
    } else {
        ensure!(fs::read_to_string(dialog)?.contains(CHALLENGE));
        ensure!(
            !transcript.contains(CHALLENGE),
            "SSH question leaked into the launch terminal"
        );
    }
    let reply = fs::read_to_string(answer)?;
    if decline {
        ensure!(reply.is_empty(), "declined SSH prompt produced an answer");
        ensure!(transcript.contains("SSH prompt cancelled"));
        ensure!(!transcript.contains("EOF while parsing"), "{transcript}");
    } else {
        let expected = if kind == "confirm" {
            "yes\n"
        } else {
            "fixture-secret\n"
        };
        ensure!(reply == expected, "unexpected SSH answer: {reply:?}");
    }
    Ok(())
}

#[test]
fn graphical_ssh_prompts_ignore_launch_terminal() -> Result<()> {
    if env::var_os("REX_TEST_PRESENTATION").is_some() {
        return connect_fixture();
    }
    for (presentation, kind, decline, require) in [
        ("graphical", "confirm", false, None),
        ("graphical", "secret", false, Some("never")),
        ("graphical", "confirm", true, None),
        #[cfg(feature = "desktop")]
        ("startup", "confirm", false, Some("never")),
        ("automatic", "confirm", false, None),
    ] {
        run_case(presentation, kind, decline, require)?;
    }
    Ok(())
}

#[cfg(feature = "desktop")]
#[test]
fn ssh_approval_details_arrive_before_failure_without_retry() -> Result<()> {
    if env::var_os("REX_TEST_APPROVAL").is_some() {
        let runtime = tokio::runtime::Runtime::new()?;
        let (_tunnel, mut startup) = WorkspaceTunnel::start_ssh("fixture".into(), None)?;
        runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(2), startup.changed()).await??;
            let state = startup.borrow().clone();
            ensure!(
                state.result.is_none(),
                "approval arrived only after SSH failed"
            );
            ensure!(state.detail.contains("https://login.example.test/approve"));
            let failure = rex_client::remote::reconnect::wait_ssh_start(startup, |_| {})
                .await
                .expect_err("fixture SSH unexpectedly connected");
            ensure!(format!("{failure:#}").contains("https://login.example.test/approve"));
            ensure!(format!("{failure:#}").contains("fixture approval denied"));
            Ok::<_, anyhow::Error>(())
        })?;
        return Ok(());
    }
    let directory = tempfile::tempdir()?;
    let ssh = directory.path().join("ssh");
    fs::write(
        &ssh,
        "#!/bin/sh\nprintf x >> \"$REX_TEST_LOGINS\"\nprintf '%s\\n' 'Approve at https://login.example.test/approve' >&2\nsleep 0.2\nprintf '%s\\n' 'fixture approval denied' >&2\nexit 255\n",
    )?;
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700))?;
    let search = env::join_paths(
        std::iter::once(directory.path().to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )?;
    let logins = directory.path().join("logins");
    let output = Command::new(env::current_exe()?)
        .args([
            "--exact",
            "ssh_approval_details_arrive_before_failure_without_retry",
            "--nocapture",
        ])
        .env("REX_TEST_APPROVAL", "1")
        .env("REX_TEST_LOGINS", &logins)
        .env("PATH", search)
        .output()?;
    ensure!(
        output.status.success(),
        "approval fixture: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    ensure!(fs::read_to_string(logins)? == "x", "SSH login was retried");
    Ok(())
}

#[cfg(feature = "desktop")]
fn check_command_configuration() -> Result<()> {
    let mut automatic = Command::new("unused");
    SshPromptMode::Automatic.configure(&mut automatic);
    ensure!(automatic.get_envs().next().is_none());
    let mut graphical = Command::new("unused");
    SshPromptMode::Graphical.configure(&mut graphical);
    ensure!(graphical.get_envs().any(|(name, value)| {
        name == "SSH_ASKPASS_REQUIRE" && value == Some(std::ffi::OsStr::new("force"))
    }));
    let helper = graphical
        .get_envs()
        .find(|(name, _)| *name == "SSH_ASKPASS")
        .and_then(|(_, value)| value)
        .context("graphical SSH helper")?;
    if env::var("REX_TEST_CONFIG_CASE")? == "missing" {
        let custom = env::var_os("SSH_ASKPASS").context("custom SSH helper")?;
        ensure!(helper != custom.as_os_str());
        ensure!(
            helper == "ssh-askpass"
                || fs::metadata(helper).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
        );
        return Ok(());
    }
    ensure!(
        helper == "askpass",
        "PATH helper was not preserved: {helper:?}"
    );
    let record_path = env::var_os("REX_TEST_CLI_RECORD").context("CLI record")?;
    for (input, endpoint) in [
        ("https://fixture.invalid", "https://fixture.invalid/"),
        ("ssh://fixture", "ssh://fixture"),
        ("fixture/tmp/rex.sock", "ssh://fixture/tmp/rex.sock"),
    ] {
        ensure!(rex_client::remote::hosts::discover_desktop_address(input, |_| {})? == endpoint);
    }
    ensure!(
        !Path::new(&record_path).exists(),
        "explicit endpoints ran CLI discovery"
    );
    let endpoint = env::var("REX_TEST_DISCOVER_ENDPOINT")?;
    ensure!(
        rex_client::remote::hosts::discover_desktop_address("fixture.invalid", |_| {})? == endpoint
    );
    rex_client::remote::hosts::add_desktop_host("fixture", &endpoint)?;
    let record = fs::read_to_string(record_path)?;
    let expected_add =
        format!("force|askpass|--autostart=false --timeout 5s hosts add -- fixture {endpoint}");
    ensure!(
        record.lines().collect::<Vec<_>>()
            == [
                "force|askpass|--autostart=false --timeout 5m -S fixture.invalid whoami --json",
                expected_add.as_str(),
            ],
        "unexpected desktop CLI configuration: {record}"
    );
    Ok(())
}

#[cfg(feature = "desktop")]
#[test]
fn desktop_host_commands_use_graphical_prompts() -> Result<()> {
    if env::var_os("REX_TEST_CONFIG_CASE").is_some() {
        return check_command_configuration();
    }
    let directory = tempfile::tempdir()?;
    fixture(directory.path())?;
    fs::copy(
        directory.path().join("askpass"),
        directory.path().join("ssh-askpass"),
    )?;
    let rex = directory.path().join("rex");
    fs::write(
        &rex,
        r#"#!/bin/sh
printf '%s|%s|%s\n' "$SSH_ASKPASS_REQUIRE" "$SSH_ASKPASS" "$*" >> "$REX_TEST_CLI_RECORD"
printf '{"endpoint":"%s"}\n' "$REX_TEST_DISCOVER_ENDPOINT"
"#,
    )?;
    fs::set_permissions(rex, fs::Permissions::from_mode(0o700))?;
    let search = env::join_paths(
        std::iter::once(directory.path().to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )?;
    for (case, helper) in [
        ("path", std::ffi::OsString::from("askpass")),
        ("ssh", std::ffi::OsString::from("askpass")),
        (
            "missing",
            directory.path().join("missing-askpass").into_os_string(),
        ),
    ] {
        let output = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "desktop_host_commands_use_graphical_prompts",
                "--nocapture",
            ])
            .env("REX_TEST_CONFIG_CASE", case)
            .env(
                "REX_TEST_CLI_RECORD",
                directory.path().join(format!("commands-{case}")),
            )
            .env(
                "REX_TEST_DISCOVER_ENDPOINT",
                if case == "ssh" {
                    "ssh://fixture"
                } else {
                    "https://fixture.invalid/"
                },
            )
            .env("HOME", directory.path())
            .env("XDG_DATA_HOME", directory.path().join("data"))
            .env("PATH", &search)
            .env("SSH_ASKPASS", helper)
            .env("SSH_ASKPASS_REQUIRE", "never")
            .stdin(Stdio::null())
            .output()?;
        ensure!(
            output.status.success(),
            "{case}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}
