mod common;

use anyhow::{Context, Result, ensure};
use common::Server;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

fn headless(path: &Path, args: &[&str]) -> Result<std::process::Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_rexorz-headless"))
        .arg("--socket")
        .arg(path)
        .args(args)
        .output()?)
}

#[tokio::test]
async fn displays_and_resizes_a_file_browser_terminal() -> Result<()> {
    use rex_api::{connection::Input, workspace::Workspace};

    let server = Server::start()?;
    let session: Value = serde_json::from_str(&server.rex(&["new", "--json", "files"])?)?;
    let session = session["session_id"].as_str().context("missing session")?;
    let mut workspace = Workspace::open(&server.socket, Some(session)).await?;
    let flavor = "com.superlogical.fs.browser";
    if !workspace.state().block_flavors.contains(flavor) {
        return Ok(());
    }
    let root = server.socket.parent().context("missing test directory")?;
    fs::write(root.join("protocol-fixture"), [])?;
    let created: Value =
        serde_json::from_str(&server.rex(&["block", "new", "-s", session, flavor, "--json"])?)?;
    let block = created["block_ids"][0]
        .as_str()
        .context("missing browser")?;
    workspace.refresh_active_view().await?;
    workspace
        .terminal_input(
            session,
            block,
            Input::Resize {
                cols: 73,
                rows: 18,
                cell_width_px: 8,
                cell_height_px: 16,
            },
        )
        .await?;
    let size: Value =
        serde_json::from_str(&server.rex(&["block", "call", "-s", session, "-b", block, "size"])?)?;
    assert_eq!(
        (size["columns"].as_u64(), size["rows"].as_u64()),
        (Some(73), Some(18))
    );
    let mut data = workspace.open_terminal(session, block).await?;
    let mut browser = rex_client::terminal::TerminalMirror::new(data.channel_nonce());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !browser.is_ready() || !browser.viewport()?.contains("protocol-fixture") {
            browser.push(&data.next_chunk().await?.context("file browser closed")?)?;
        }
        anyhow::Ok(())
    })
    .await??;
    data.close().await?;
    let capture = headless(&server.socket, &["--session", session, "--block", block])?;
    ensure!(
        capture.status.success(),
        "{}",
        String::from_utf8_lossy(&capture.stderr)
    );
    assert!(String::from_utf8(capture.stdout)?.contains("protocol-fixture"));
    workspace.close().await?;
    Ok(())
}

#[test]
fn captures_real_terminal() -> Result<()> {
    let server = Server::start()?;
    let empty = headless(&server.socket, &[])?;
    assert!(!empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stderr).contains("session"));
    server.rex(&[
        "new",
        "--json",
        "--shell=none",
        "sample",
        "--",
        "/bin/sh",
        "-c",
        "printf '\\033[1;34mfixture  界\\033[0m\\n'; exec /bin/cat",
    ])?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let expected = loop {
        let capture = server.rex(&["capture", "--trim", "-s", "sample"])?;
        if capture.contains("fixture") {
            break capture;
        }
        ensure!(Instant::now() < deadline, "fixture did not appear");
        thread::sleep(Duration::from_millis(20));
    };
    let get_view = || -> Result<Value> {
        Ok(serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "-s",
            "sample",
            "session.view",
        ])?)?)
    };
    let before = get_view()?;
    let sid = before["session_id"]
        .as_str()
        .context("missing session ID")?;
    let block = before["windows"][0]["focused_block_id"]
        .as_str()
        .context("missing focused block")?;
    let actual = headless(&server.socket, &["--session", sid, "--block", block])?;
    ensure!(
        actual.status.success(),
        "{}",
        String::from_utf8_lossy(&actual.stderr)
    );
    assert_eq!(String::from_utf8(actual.stdout)?, expected);

    let frame = headless(
        &server.socket,
        &["--session", sid, "--block", block, "--json"],
    )?;
    ensure!(
        frame.status.success(),
        "{}",
        String::from_utf8_lossy(&frame.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&frame.stdout)?,
        json!({"event": "pane_update", "session_id": sid, "block_id": block,
            "viewport": expected.split_terminator('\n').collect::<Vec<_>>()})
    );
    assert_eq!(before, get_view()?);
    Ok(())
}

#[test]
fn runs_the_requested_saved_lua_workflow() -> Result<()> {
    let server = Server::start()?;
    let session: Value = serde_json::from_str(&server.rex(&["new", "--json", "workflow"])?)?;
    let id = session["session_id"]
        .as_str()
        .context("missing session ID")?;
    let root = server.socket.parent().context("missing server directory")?;
    let config = root.join("rexorz");
    fs::create_dir(&config)?;
    fs::write(
        config.join("custom_actions.json"),
        json!({"actions": [
            {"id": "other", "lua": "return -1"},
            {"id": "count", "lua": "local view = assert(rex.call('session.view', {session_id = rex.session_id})); return #view.windows + rex.args.offset"},
            {"id": "shell", "command": ["/bin/true"]},
        ]})
        .to_string(),
    )?;
    let run = |action: &str| {
        Command::new(env!("CARGO_BIN_EXE_rexorz-headless"))
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root)
            .env("XDG_DATA_HOME", root)
            .arg("--socket")
            .arg(&server.socket)
            .args(["--session", id, "run", action, "--args", r#"{"offset":15}"#])
            .output()
    };
    let output = run("count")?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(serde_json::from_slice::<Value>(&output.stdout)?, 16);

    let output = run("shell")?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("is a command action"));

    let output = run("missing")?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("No custom action named missing"));
    Ok(())
}

#[test]
fn workflow_check_compiles_without_running_the_script() -> Result<()> {
    use rex_client::workflow::{check, validate_source};

    let source = "x".repeat(128 * 1024);
    validate_source(&source)?;
    assert!(validate_source(&(source + "x")).is_err());
    assert!(validate_source("  ").is_err());
    assert!(validate_source("return\0").is_err());
    check("local literal = ']]'; error(literal)")?;
    let error = check("return +")
        .err()
        .context("invalid Lua passed the workflow check")?;
    assert!(error.to_string().contains("syntax error"), "{error:#}");
    Ok(())
}

#[tokio::test]
async fn interactive_controls() -> Result<()> {
    use rex_api::connection::{
        Attachment, Input, KeyInput, MouseAction, MouseButton, MouseInput, WheelDeltaMode,
        WheelInput,
    };
    use rex_client::terminal::TerminalMirror;
    use serde_json::json;

    let server = Server::start()?;
    server.rex(&[
        "new",
        "--shell=none",
        "interactive",
        "--",
        "/bin/sh",
        "-c",
        "stty -echo; echo ready; exec /bin/cat",
    ])?;
    let view: Value = serde_json::from_str(&server.rex(&[
        "api",
        "call",
        "-s",
        "interactive",
        "session.view",
    ])?)?;
    let block = view["windows"][0]["focused_block_id"]
        .as_str()
        .context("no terminal")?;
    let size = || -> Result<Value> {
        Ok(serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "-s",
            "interactive",
            "com.superlogical.terminal.size",
            &json!({"block_id": block, "args": {}}).to_string(),
        ])?)?)
    };
    let mut first = Attachment::open_interactive(&server.socket, None, Some(block)).await?;
    let mut second = Attachment::open_interactive(&server.socket, None, Some(block)).await?;
    assert!(size()?["owner"].is_null());
    let resize = |cols| Input::Resize {
        cols,
        rows: 24,
        cell_width_px: 9,
        cell_height_px: 16,
    };
    first.input(resize(91)).await?;
    let first_size = size()?;
    assert_eq!(first_size["columns"], 91);
    assert!(first_size["owner"].is_string());
    let mut observer = Attachment::open(&server.socket, None, Some(block)).await?;
    assert_eq!(size()?, first_size);
    observer.close().await?;
    second.input(resize(63)).await?;
    let queued = size()?;
    assert_eq!(queued["columns"], 91);
    assert_eq!(queued["owner"], first_size["owner"]);

    let mut mirror = TerminalMirror::new(second.channel_nonce());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !mirror.is_ready() || !mirror.viewport()?.contains("ready") {
            mirror.push(&second.next_chunk().await?.context("terminal closed")?)?;
        }
        anyhow::Ok(())
    })
    .await??;
    let key = |physical, text, code| {
        Input::Key(KeyInput {
            text: String::from(text),
            unshifted_codepoint: code,
            ..KeyInput::press(physical)
        })
    };
    let rejection = second
        .input(Input::Resize {
            cols: 0,
            rows: 1,
            cell_width_px: 8,
            cell_height_px: 16,
        })
        .await
        .unwrap_err();
    assert!(rejection.rejection().is_some(), "{rejection:#}");
    second.input(Input::Focus(true)).await?;
    second.input(key("key_k", "k", 107)).await?;
    second.input(Input::Paste("-pasted".into())).await?;
    second.input(key("enter", "", 0)).await?;
    second
        .input(Input::Mouse(MouseInput {
            action: MouseAction::Motion,
            button: MouseButton::Unknown,
            buttons: None,
            mods: String::new(),
            x: 1,
            y: 1,
            pixel: None,
        }))
        .await?;
    second
        .input(Input::Wheel(WheelInput {
            mods: String::new(),
            delta_x: 0.,
            delta_y: 1.,
            delta_z: 0.,
            delta_mode: WheelDeltaMode::Line,
            x: 1,
            y: 1,
            pixel: None,
        }))
        .await?;
    second.input(Input::Focus(false)).await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !mirror.viewport()?.lines().any(|line| line == "k-pasted") {
            mirror.push(&second.next_chunk().await?.context("terminal closed")?)?;
        }
        anyhow::Ok(())
    })
    .await??;
    first.close().await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while size()?["columns"] != 63 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        anyhow::Ok(())
    })
    .await??;
    second.close().await?;
    anyhow::Ok(())
}

#[tokio::test]
async fn the_viewer_in_use_takes_the_terminal_size() -> Result<()> {
    use rex_api::{
        connection::{Attachment, Input},
        workspace::Workspace,
    };

    let server = Server::start()?;
    let session: Value = serde_json::from_str(&server.rex(&[
        "new",
        "--json",
        "--shell=none",
        "shared",
        "--",
        "/bin/cat",
    ])?)?;
    let session = session["session_id"].as_str().context("missing session")?;
    let view: Value =
        serde_json::from_str(&server.rex(&["api", "call", "-s", session, "session.view"])?)?;
    let block = view["windows"][0]["focused_block_id"]
        .as_str()
        .context("no terminal")?;
    let size = || -> Result<(Option<u64>, Option<u64>)> {
        let size: Value = serde_json::from_str(
            &server.rex(&["block", "call", "-s", session, "-b", block, "size"])?,
        )?;
        Ok((size["columns"].as_u64(), size["rows"].as_u64()))
    };
    let resize = |cols, rows| Input::Resize {
        cols,
        rows,
        cell_width_px: 8,
        cell_height_px: 16,
    };
    let (large, small) = ((Some(200), Some(60)), (Some(100), Some(30)));
    let mut remote =
        Attachment::open_interactive(&server.socket, Some(session), Some(block)).await?;
    remote.input(resize(200, 60)).await?;
    let mut local = Workspace::open(&server.socket, Some(session)).await?;
    // Showing the terminal somewhere else leaves the size with its current user.
    local
        .terminal_input(session, block, resize(100, 30))
        .await?;
    assert_eq!(size()?, large);
    local
        .terminal_input(session, block, Input::TakeOwnership)
        .await?;
    assert_eq!(size()?, small);
    // Either viewer can take it again, and a repeated take changes nothing.
    remote.input(Input::TakeOwnership).await?;
    assert_eq!(size()?, large);
    for _ in 0..2 {
        local
            .terminal_input(session, block, Input::TakeOwnership)
            .await?;
        assert_eq!(size()?, small);
    }
    // A viewer that stops showing the terminal gives the size back.
    local.release_terminal(session, block).await?;
    assert_eq!(size()?, large);
    local.close().await?;
    remote.close().await?;
    Ok(())
}
