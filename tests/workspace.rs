mod common;

use anyhow::{Context, Result, ensure};
use common::Server;
use rex_api::workspace::{
    Direction, LayoutAction, Workspace, WorkspaceAction, WorkspaceState,
    action::ActionOrigin,
    keymap::{ActionDecl, KeyBinding, KeymapLayer, KeymapRequest},
};
use serde_json::Value;
use std::time::Duration;

#[tokio::test]
async fn program_resume_hydrates_redacted_records_and_tracks_live_changes() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let control = fixture.path().join("report-mode");
    std::fs::write(&control, "ready")?;
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/resume_report.py"
    );
    let control = control.to_str().context("resume test path")?;
    let argument = "fixture-private-resume-argument";
    let config = format!(
        "rex.set('resume.trust.fixture', {{command={{'python3',{script:?},{control:?},{argument:?}}}}})\n\
         rex.set('resume.trust.codex', false)\n\
         rex.set('resume.trust.claude.dir', '/tmp/rex-resume-work')\n\
         rex.set('resume.trust.claude.flags.--model', 'drop')\n"
    );
    let server = Server::with_config_path(&config, true, "-resume.lua")?;
    let version: Value = serde_json::from_str(&server.rex(&["api", "call", "server.version"])?)?;
    if version["api_revision"].as_u64().is_none_or(|rev| rev < 24) {
        server.rex(&[
            "new",
            "Older server",
            "--shell=none",
            "--",
            "/bin/sleep",
            "60",
        ])?;
        let mut workspace = Workspace::open(&server.socket, None).await?;
        assert!(workspace.state().view.is_some());
        assert!(!workspace.state().server.supports_program_resume());
        assert_eq!(workspace.state().resume_counts(), (0, 0));
        workspace.close().await?;
        return Ok(());
    }
    let status: Value = serde_json::from_str(&server.rex(&["api", "call", "server.status"])?)?;
    let pid = status["pid"].as_u64().context("fixture server PID")?;
    let rules = rex_client::remote::operations::resume_rules(&server.socket, pid)?;
    assert!(rules.omitted.iter().any(|rule| rule.name == "codex"));
    let claude = rules
        .rules
        .iter()
        .find(|rule| rule.name == "claude")
        .context("Claude trust rule")?;
    assert!(claude.built_in && claude.locally_configured());
    assert_eq!(claude.directories(), &["/tmp/rex-resume-work"]);
    assert!(claude.flags().1.contains(&"--model"));
    assert!(!format!("{rules:?}").contains(argument));

    let created: Value = serde_json::from_str(&server.rex(&[
        "new",
        "--json",
        "--shell=none",
        "Resume fixture",
        "--",
        "python3",
        script,
        control,
        argument,
    ])?)?;
    let session = created["session_id"]
        .as_str()
        .context("resume fixture session")?;
    let block = created["initial_windows"][0]["block_ids"][0]
        .as_str()
        .context("resume fixture pane")?;
    let payload = serde_json::json!({"block_id":block,"args":{}}).to_string();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let report: Value = serde_json::from_str(&server.rex(&[
                "api",
                "call",
                "-s",
                session,
                "com.superlogical.terminal.program_resume_records",
                &payload,
            ])?)?;
            if report["records"][0]["trusted"] == true {
                assert!(
                    report["records"][0]["command"]
                        .as_array()
                        .is_some_and(|argv| argv.iter().any(|arg| arg == argument))
                );
                return anyhow::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("Rex never accepted the initial report")??;
    let resume_method = "com.superlogical.terminal.program_resume_records";
    for (method, route) in [
        (resume_method, serde_json::json!({})),
        (
            "block.method",
            serde_json::json!({"method":"program_resume_records"}),
        ),
        ("client.action", serde_json::json!({"action":resume_method})),
    ] {
        let mut payload = route;
        payload["block_id"] = block.into();
        let bridge = rex_api::raw::call_api(
            &server.socket,
            "rexorz-test",
            method,
            Some(session),
            payload,
        )
        .await?;
        let records = if method == "client.action" {
            assert!(bridge.get("client_actions").is_some());
            &bridge["result"]["records"]
        } else {
            &bridge["records"]
        };
        assert_eq!(records[0]["trusted"], true, "{method}");
        assert!(records[0].get("command").is_none(), "{method}");
        assert!(!bridge.to_string().contains(argument), "{method}");
    }
    let mut workspace = Workspace::open(&server.socket, Some(session)).await?;
    let snapshot = workspace
        .state()
        .pane_resume(block)
        .context("hydrated resume summary")?;
    assert!(snapshot.ready && snapshot.trusted && snapshot.last_event.is_none());
    assert_eq!(snapshot.program.as_deref(), Some("python3"));
    assert!(!format!("{:?}", workspace.state()).contains(argument));

    std::fs::write(control, "blocked")?;
    wait_until(&mut workspace, |state| {
        state.pane_resume(block).is_some_and(|resume| {
            resume.program.as_deref() == Some("printf")
                && !resume.ready
                && !resume.trusted
                && resume.last_event == Some(rex_api::workspace::ProgramResumeEvent::Report)
        })
    })
    .await?;
    assert_eq!(workspace.state().resume_counts(), (0, 1));
    assert!(!format!("{:?}", workspace.state()).contains(argument));

    std::fs::write(control, "clear")?;
    wait_until(&mut workspace, |state| state.pane_resume(block).is_none()).await?;
    std::fs::write(control, "ready")?;
    wait_until(&mut workspace, |state| state.resume_counts() == (1, 0)).await?;
    std::fs::write(control, "exit")?;
    wait_until(&mut workspace, |state| state.pane_resume(block).is_none()).await?;
    workspace.close().await?;
    anyhow::Ok(())
}

#[tokio::test]
async fn terminal_stream_ends_cleanly_when_the_workspace_detaches() -> Result<()> {
    use rex_api::connection::Input;

    let server = Server::start()?;
    let create = |label| -> Result<Value> {
        let log = server.socket.with_file_name(format!("{label}.focus"));
        Ok(serde_json::from_str(&server.rex(&[
            "new",
            "--json",
            "--shell=none",
            label,
            "--",
            "/bin/sh",
            "-c",
            "stty raw -echo; printf '\\033[?1004hready'; exec cat > \"$0\"",
            log.to_str().context("focus log path")?,
        ])?)?)
    };
    let first = create("first")?;
    let second = create("second")?;
    let session = first["session_id"].as_str().context("first session ID")?;
    let other = second["session_id"].as_str().context("second session ID")?;
    let block = first["initial_windows"][0]["block_ids"][0]
        .as_str()
        .context("first terminal ID")?;
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut workspace = Workspace::open(&server.socket, Some(session)).await?;
        let mut data = workspace.open_terminal(session, block).await?;
        ensure!(
            data.next_chunk().await?.is_some(),
            "missing terminal snapshot"
        );

        while !server
            .rex(&["capture", "-s", session, "-b", block])?
            .contains("ready")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        workspace
            .terminal_input(session, block, Input::Focus(true))
            .await?;
        workspace
            .apply(WorkspaceAction::SelectSession(other.into()))
            .await?;
        while data.next_chunk().await?.is_some() {}
        data.close().await?;

        workspace
            .apply(WorkspaceAction::SelectSession(session.into()))
            .await?;
        let mut data = workspace.open_terminal(session, block).await?;
        ensure!(
            data.next_chunk().await?.is_some(),
            "missing reattached terminal snapshot"
        );
        workspace
            .terminal_input(session, block, Input::Focus(true))
            .await?;
        workspace
            .terminal_input(session, block, Input::Paste("end".into()))
            .await?;
        let log = server.socket.with_file_name("first.focus");
        loop {
            let bytes = std::fs::read(&log)?;
            if bytes.ends_with(b"end") {
                assert_eq!(bytes, b"\x1b[O\x1b[Iend");
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        workspace.close().await?;
        while data.next_chunk().await?.is_some() {}
        data.close().await?;
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
async fn creator_actions_use_the_displayed_block_when_another_window_is_active() -> Result<()> {
    let server = Server::start()?;
    server.rex(&[
        "new",
        "--shell=none",
        "plugin-actions",
        "--",
        "/bin/sleep",
        "60",
    ])?;
    server.rex(&[
        "window",
        "new",
        "-s",
        "plugin-actions",
        "--shell=none",
        "--",
        "/bin/sleep",
        "60",
    ])?;
    let mut workspace = Workspace::open(&server.socket, None).await?;
    let view = workspace.state().view.as_ref().context("missing session")?;
    let other = view
        .windows
        .iter()
        .find(|w| Some(&w.window_id) != view.active_window_id.as_ref())
        .and_then(|w| w.focused_block_id.clone())
        .context("missing detached pane")?;
    let active = view
        .windows
        .iter()
        .find(|w| Some(&w.window_id) == view.active_window_id.as_ref())
        .and_then(|w| w.focused_block_id.clone())
        .context("missing active pane")?;
    let capture =
        |block: &str| server.rex(&["capture", "-s", "plugin-actions", "-b", block, "--trim"]);
    let marker = "creator-method-target";
    let args = serde_json::json!({"data":format!("{marker}\n")});
    let (_, written) = workspace.begin_routed_action(
        "com.superlogical.terminal.write",
        &args,
        ActionOrigin::Key,
        Some(&other),
        Vec::new(),
    )?;
    written.await?;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !capture(&other)?.contains(marker) {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        anyhow::Ok(())
    })
    .await
    .context("raw method missed its displayed pane")??;
    assert!(!capture(&active)?.contains(marker));

    workspace
        .apply(WorkspaceAction::PerformServer {
            action: "com.superlogical.terminal.clear".into(),
            args: Value::Null,
            origin: ActionOrigin::Palette,
            block_id: Some(other.clone()),
        })
        .await?;
    assert!(!capture(&other)?.contains(marker));
    Ok(())
}

#[tokio::test]
async fn reload_uses_the_selected_servers_config_and_keeps_last_good_bindings() -> Result<()> {
    let server = Server::start()?;
    let mut workspace = Workspace::open(&server.socket, None).await?;
    let defaults = KeymapRequest {
        actions: vec![ActionDecl::client("client.tab.new", "New Tab")],
        ..Default::default()
    };
    workspace.configure_keys(defaults).await?;
    let path = server.socket.with_file_name("empty.lua");
    let config = workspace
        .state()
        .keymap
        .as_ref()
        .and_then(|map| map.config.as_ref())
        .context("initial config")?;
    assert_eq!(config.path.as_deref(), path.to_str());
    std::fs::write(&path, "rex.bind('ctrl+f7', 'client.tab.new')\n")?;
    workspace.apply(WorkspaceAction::ReloadConfig).await?;
    let good = workspace.state().keymap.clone().context("merged keymap")?;
    assert!(
        good.bindings
            .iter()
            .any(|b| b.keys == ["ctrl+f7"] && b.action == "client.tab.new")
    );
    let generation = good
        .config
        .as_ref()
        .and_then(|c| c.generation)
        .context("config generation")?;
    std::fs::write(&path, "this isn't valid Lua")?;
    let error = workspace
        .apply(WorkspaceAction::ReloadConfig)
        .await
        .unwrap_err();
    assert!(error.rejection().is_some());
    let current = workspace
        .state()
        .keymap
        .as_deref()
        .context("keymap after failed reload")?;
    assert_eq!(current.bindings, good.bindings);
    assert!(
        current
            .config
            .as_ref()
            .and_then(|c| c.generation)
            .is_some_and(|g| g > generation)
    );
    workspace.close().await?;
    anyhow::Ok(())
}

#[tokio::test]
async fn resetting_recorded_shortcuts_restores_the_default_binding() -> Result<()> {
    let server = Server::start()?;
    let mut workspace = Workspace::open(&server.socket, None).await?;
    let action = "client.tab.new";
    let original = KeyBinding::new(action, ["ctrl+f7"]);
    workspace
        .configure_keys(KeymapRequest {
            actions: vec![ActionDecl::client(action, "New Tab")],
            defaults: vec![KeymapLayer {
                name: "default".into(),
                bindings: vec![original.clone()],
                ..Default::default()
            }],
            ..Default::default()
        })
        .await?;

    let reset = KeymapLayer {
        name: "recorded-shortcuts".into(),
        ..Default::default()
    };
    let edited = KeymapLayer {
        bindings: vec![KeyBinding::new(action, ["ctrl+f8"])],
        removals: vec![original.into()],
        ..reset.clone()
    };
    for (layer, expected) in [(edited, "ctrl+f8"), (reset, "ctrl+f7")] {
        let change = LayoutAction::ApplyShortcuts(vec![layer]);
        workspace.apply(WorkspaceAction::Layout(change)).await?;
        let map = workspace.state().keymap.as_deref().context("keymap")?;
        ensure!(map.config.is_some(), "expected a server-resolved keymap");
        let mut matches = map.bindings.iter().filter(|b| b.action == action);
        let binding = matches.next().context("missing tab binding")?;
        assert_eq!(binding.keys, [expected]);
        assert!(matches.next().is_none(), "stale tab binding");
    }
    workspace.close().await?;
    Ok(())
}

async fn wait_until(
    workspace: &mut Workspace,
    expected: impl Fn(&WorkspaceState) -> bool,
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !expected(workspace.state()) {
            workspace.wait_for_change().await?;
            workspace.refresh().await?;
        }
        anyhow::Ok(())
    })
    .await
    .context("workspace did not receive the changed view")?
}

#[tokio::test]
async fn blocked_question_ages_independently_of_work_and_resets_on_explicit_clear() -> Result<()> {
    let server = Server::start()?;
    server.rex(&[
        "new",
        "--shell=none",
        "Attention",
        "--",
        "/bin/sh",
        "-c",
        r#"stty -echo; while IFS= read -r line; do printf '%s' "$line"; done"#,
    ])?;
    let mut workspace = Workspace::open(&server.socket, None).await?;
    let view = workspace
        .state()
        .view
        .as_ref()
        .context("attention session")?;
    let session = view.session_id.clone();
    let block = view.windows[0]
        .focused_block_id
        .clone()
        .context("attention pane")?;
    let send = |data: &str| server.rex(&["send", "-s", &session, "-b", &block, data]);
    let question =
        |msg: &str| format!("\u{1b}]7501;state=blocked:id=question:kind=question:msg={msg}\u{7}");
    let working = |msg: &str| format!("\u{1b}]7501;state=working:app=codex:msg={msg}\u{7}");
    let clear = "\u{1b}]7501;state=clear:id=question\u{7}";
    let confirm = |state: &WorkspaceState, msg: &str, progress: &str| {
        let records = state.pane_activity(&block);
        records.iter().any(|record| {
            record.id == "question"
                && record.kind.as_deref() == Some("question")
                && record.msg == msg
        }) && records.iter().any(|record| {
            record.id.is_empty() && record.state == "working" && record.msg == progress
        })
    };
    let began = |workspace: &Workspace| {
        workspace
            .state()
            .pane_activity(&block)
            .iter()
            .find(|record| record.id == "question")
            .map(|record| record.blocked_since().to_owned())
    };

    send(&format!(
        "{}{}\n",
        working("Q29tcGlsaW5n"),
        question("UmV2aWV3")
    ))?;
    wait_until(&mut workspace, |state| {
        confirm(state, "Review", "Compiling")
    })
    .await?;
    let first = began(&workspace).context("wait start")?;
    send(&format!(
        "{}{}\n",
        working("VGVzdGluZw=="),
        question("TmVlZCBhbnN3ZXI=")
    ))?;
    wait_until(&mut workspace, |state| {
        confirm(state, "Need answer", "Testing")
    })
    .await?;
    assert_eq!(began(&workspace), Some(first.clone()));

    send(&format!("{clear}{}\n", question("UmVvcGVuZWQ=")))?;
    wait_until(&mut workspace, |state| {
        confirm(state, "Reopened", "Testing")
    })
    .await?;
    assert_ne!(began(&workspace).as_deref(), Some(first.as_str()));
    send(&format!("{clear}\n"))?;
    wait_until(&mut workspace, |state| {
        let records = state.pane_activity(&block);
        records.len() == 1 && records[0].state == "working"
    })
    .await?;
    workspace.close().await?;
    anyhow::Ok(())
}

#[tokio::test]
async fn workspace_controls() -> Result<()> {
    use WorkspaceAction::*;
    let server = Server::start()?;
    let mut owner = Workspace::open(&server.socket, None).await?;
    assert!(owner.state().sessions.is_empty());
    assert!(owner.state().view.is_none());
    let mut empty_observer = Workspace::open(&server.socket, None).await?;
    owner.apply(NewSession).await?;
    let view = owner.state().view.as_ref().context("new session")?;
    assert_eq!(view.windows.len(), 1);
    let session = view.session_id.clone();
    wait_until(&mut empty_observer, |state| {
        state
            .view
            .as_ref()
            .is_some_and(|view| view.session_id == session)
    })
    .await?;
    empty_observer.close().await?;
    let first_window = view.windows[0].window_id.clone();
    let first_block = view.windows[0].layers[0].blocks[0].block_id.clone();
    let read_view = || -> Result<Value> {
        Ok(serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "-s",
            &session,
            "session.view",
        ])?)?)
    };
    let read_size = || -> Result<Value> {
        let payload = serde_json::json!({"block_id":first_block, "args":{}});
        Ok(serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "-s",
            &session,
            "com.superlogical.terminal.size",
            &payload.to_string(),
        ])?)?)
    };
    let original_view = read_view()?;
    let original_size = read_size()?;
    let mut observer = Workspace::open(&server.socket, Some(&session)).await?;
    assert_eq!(original_view, read_view()?);
    assert_eq!(original_size, read_size()?);

    owner
        .apply(Split {
            block_id: first_block.clone(),
            direction: Direction::Right,
        })
        .await?;
    wait_until(&mut observer, |state| {
        state
            .view
            .as_ref()
            .is_some_and(|s| s.windows[0].layers[0].blocks.len() == 2)
    })
    .await?;
    let split = observer.state().view.as_ref().unwrap().windows[0].layers[0]
        .layout
        .as_ref()
        .unwrap()
        .split
        .as_ref()
        .context("server split tree")?;
    assert_eq!(split.before.block_id.as_deref(), Some(first_block.as_str()));
    let second_block = split.after.block_id.clone().context("second split leaf")?;
    owner
        .apply(ResizeSplit {
            direction: Direction::Right,
            before: first_block.clone(),
            after: second_block.clone(),
            ratio: 0.7,
        })
        .await?;
    let ratio = read_view()?["windows"][0]["layers"][0]["layout"]["split"]["ratio"]
        .as_f64()
        .context("split ratio")?;
    assert!((ratio - 0.7).abs() < 0.001);
    server.rex(&[
        "send",
        "-s",
        &session,
        "-b",
        &first_block,
        "printf '\\033]2;WorkspaceTitle\\007'; exec /bin/cat\n",
    ])?;
    wait_until(&mut observer, |state| {
        state.view.as_ref().is_some_and(|v| {
            v.windows[0].layers[0].blocks.iter().any(|block| {
                block.block_id == first_block && state.pane_title(block) == "WorkspaceTitle"
            })
        })
    })
    .await?;
    owner.apply(FocusBlock(first_block.clone())).await?;
    assert_eq!(read_view()?["windows"][0]["focused_block_id"], first_block);
    owner.apply(ZoomBlock(second_block.clone())).await?;
    assert_eq!(read_view()?["windows"][0]["zoomed_block_id"], second_block);
    owner.apply(ZoomBlock(second_block.clone())).await?;
    assert!(read_view()?["windows"][0]["zoomed_block_id"].is_null());

    owner.apply(NewWindow).await?;
    let next_window = owner
        .state()
        .view
        .as_ref()
        .and_then(|v| v.active_window_id.clone())
        .context("new active window")?;
    assert_ne!(first_window, next_window);
    owner
        .apply(MoveWindow {
            window_id: first_window.clone(),
            before_window_id: None,
        })
        .await?;
    assert_eq!(read_view()?["windows"][0]["window_id"], next_window);
    owner
        .apply(MoveWindow {
            window_id: first_window.clone(),
            before_window_id: Some(next_window.clone()),
        })
        .await?;
    assert_eq!(read_view()?["windows"][0]["window_id"], first_window);
    owner.apply(FocusWindow(first_window.clone())).await?;
    assert_eq!(read_view()?["active_window_id"], first_window);
    owner
        .apply(RenameWindow {
            window_id: next_window.clone(),
            label: "second-tab".into(),
        })
        .await?;
    wait_until(&mut observer, |state| {
        state.view.as_ref().is_some_and(|s| {
            s.windows
                .iter()
                .any(|w| w.window_id == next_window && w.label == "second-tab")
        })
    })
    .await?;
    owner.apply(CloseWindow(next_window)).await?;
    owner.apply(CloseBlock(second_block)).await?;
    assert_eq!(read_view()?["windows"].as_array().unwrap().len(), 1);
    assert_eq!(
        read_view()?["windows"][0]["layers"][0]["blocks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    server.rex(&["new", "--shell=none", "external-session", "--", "/bin/cat"])?;
    wait_until(&mut observer, |state| {
        state.sessions.iter().any(|s| s.label == "external-session")
    })
    .await?;
    let second_session = observer
        .state()
        .sessions
        .iter()
        .find(|s| s.label == "external-session")
        .unwrap()
        .session_id
        .clone();
    observer
        .apply(SelectSession(second_session.clone()))
        .await?;
    assert_eq!(
        observer.state().view.as_ref().unwrap().session_id,
        second_session
    );
    server.rex(&["split", "-s", &second_session, "--", "/bin/cat"])?;
    wait_until(&mut observer, |state| {
        state
            .view
            .as_ref()
            .is_some_and(|s| s.windows[0].layers[0].blocks.len() == 2)
    })
    .await?;
    ensure!(
        owner.state().view.as_ref().unwrap().session_id == session,
        "one viewer's session selection moved the other"
    );
    server.rex(&["api", "call", "-s", &second_session, "session.destroy"])?;
    wait_until(&mut observer, |state| {
        state.sessions.len() == 1 && state.view.as_ref().is_some_and(|v| v.session_id == session)
    })
    .await?;
    observer.close().await?;
    owner.close().await?;
    Ok(())
}

#[tokio::test]
async fn terminal_streams_share_workspace_owner() -> Result<()> {
    use rex_api::connection::Input;
    use rex_client::terminal::TerminalMirror;
    use serde_json::json;
    let server = Server::start()?;
    let cat = "stty -echo; printf 'ready\\n'; exec /bin/cat";
    let session: Value = serde_json::from_str(&server.rex(&[
        "new",
        "--json",
        "--shell=none",
        "two-streams",
        "--",
        "/bin/sh",
        "-c",
        cat,
    ])?)?;
    let sid = session["session_id"].as_str().unwrap();
    let first = session["initial_windows"][0]["block_ids"][0]
        .as_str()
        .unwrap();
    let split: Value = serde_json::from_str(&server.rex(&[
        "split",
        "--json",
        "--shell=none",
        "-s",
        sid,
        "--",
        "/bin/sh",
        "-c",
        cat,
    ])?)?;
    let second = split["block_ids"][0].as_str().unwrap();
    let mut workspace = Workspace::open(&server.socket, Some(sid)).await?;
    let mut a = workspace.open_terminal(sid, first).await?;
    let mut b = workspace.open_terminal(sid, second).await?;
    let apps: Value = serde_json::from_str(&server.rex(&[
        "api",
        "call",
        "client.list",
        &json!({"kinds":["app"]}).to_string(),
    ])?)?;
    let clients = apps["clients"].as_array().context("client.list result")?;
    assert_eq!(clients.len(), 1);
    let client = clients[0]["client_id"].as_str().context("GUI client ID")?;
    let size = |block: &str| -> Result<Value> {
        Ok(serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "-s",
            sid,
            "com.superlogical.terminal.size",
            &json!({"block_id":block,"args":{}}).to_string(),
        ])?)?)
    };
    for (block, columns) in [(first, 81), (second, 62)] {
        assert!(size(block)?["owner"].is_null());
        workspace
            .terminal_input(
                sid,
                block,
                Input::Resize {
                    cols: columns,
                    rows: 23,
                    cell_width_px: 9,
                    cell_height_px: 18,
                },
            )
            .await?;
        let current = size(block)?;
        assert_eq!(current["owner"], client);
        assert_eq!(current["columns"], columns);
    }
    let mut mirror = TerminalMirror::new(b.channel_nonce());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !mirror.is_ready() || !mirror.viewport()?.contains("ready") {
            mirror.push(&b.next_chunk().await?.context("second terminal closed")?)?;
        }
        anyhow::Ok(())
    })
    .await??;
    a.close().await?;
    // An immediate tab revisit must be able to redeem the next ticket on the same client.
    for _ in 0..5 {
        let mut reopened = workspace.open_terminal(sid, first).await?;
        reopened.close().await?;
    }
    workspace.release_terminal(sid, first).await?;
    assert!(size(first)?["owner"].is_null());
    assert_eq!(size(second)?["owner"], client);
    for text in ["one ", "two"] {
        workspace
            .terminal_input(sid, second, Input::Paste(text.into()))
            .await?;
    }
    workspace
        .terminal_input(
            sid,
            second,
            Input::Key(rex_api::connection::KeyInput::press("enter")),
        )
        .await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !mirror.viewport()?.lines().any(|line| line == "one two") {
            mirror.push(&b.next_chunk().await?.context("second terminal closed")?)?;
        }
        anyhow::Ok(())
    })
    .await??;
    assert!(
        !server
            .rex(&["capture", "-s", sid, "-b", first, "--trim"])?
            .contains("one two")
    );
    b.close().await?;
    workspace.close().await?;
    anyhow::Ok(())
}

#[tokio::test]
async fn creates_a_tiled_and_floating_session_in_layout_order() -> Result<()> {
    use rex_api::workspace::{SessionLayoutSpec, SessionLayoutTemplate};
    use serde_json::json;

    let server = Server::start()?;
    let mut workspace = Workspace::open(&server.socket, None).await?;
    let template: SessionLayoutTemplate = serde_json::from_value(json!({
        "id":"tooling", "name":"Tooling", "session_label":"Layout integration",
        "tabs":[{"label":"Source","root":{"type":"split","direction":"horizontal","ratio":0.38,
            "before":{"type":"pane","label":"Editor","command":["/bin/sh"]},
            "after":{"type":"pane","label":"Tests","command":["/bin/sh"]}},
            "floats":[{"bounds":[0.2,0.2,0.5,0.4], "minimized":true,
                "root":{"type":"pane","label":"Logs","command":["/bin/sh"]}}]},
            {"label":"Notes", "root":{"type":"pane"}}]
    }))?;
    let spec = SessionLayoutSpec {
        template,
        inherited_cwd: None,
    };
    workspace
        .apply(WorkspaceAction::NewSessionWithLayout(spec.clone()))
        .await?;
    let view = workspace.state().view.as_ref().context("created session")?;
    assert_eq!(view.windows.len(), 2);
    assert_eq!(
        view.active_window_id.as_deref(),
        Some(view.windows[0].window_id.as_str())
    );
    assert_eq!(view.windows[0].label, "Source");
    assert_eq!(view.windows[1].label, "Notes");
    let split = view.windows[0].layers[0]
        .layout
        .as_ref()
        .and_then(|root| root.split.as_ref())
        .context("split")?;
    assert_eq!(split.direction, "horizontal");
    assert!((split.ratio - 0.38).abs() < 0.001);
    let float = &view.windows[0].layers[1];
    assert_eq!(float.kind, "floating");
    assert_eq!(float.bounds, [0.2, 0.2, 0.5, 0.4]);
    assert_eq!(float.state.as_deref(), Some("minimized"));
    assert_eq!(float.blocks[0].label, "Logs");
    let id =
        rex_api::workspace::create_host_session(&server.socket, None, None, Some(&spec)).await?;
    let second = Workspace::open(&server.socket, Some(&id)).await?;
    let view = second
        .state()
        .view
        .as_ref()
        .context("created host session")?;
    assert_eq!(
        view.active_window_id.as_deref(),
        Some(view.windows[0].window_id.as_str())
    );
    assert_eq!(
        view.windows[0].layers[1].state.as_deref(),
        Some("minimized")
    );
    Ok(())
}

#[tokio::test]
async fn saved_layout_sets_terminal_environment_or_rejects_before_creating_a_session() -> Result<()>
{
    use rex_api::workspace::{SessionLayoutSpec, create_host_session};
    use serde_json::json;

    let server = Server::start()?;
    let mut workspace = Workspace::open(&server.socket, None).await?;
    let marker_dir = tempfile::tempdir()?;
    let marker = marker_dir.path().join("environment");
    let spec = SessionLayoutSpec {
        template: serde_json::from_value(json!({
            "id":"env-test","name":"Environment",
            "tabs":[{"root":{"type":"pane","command":["/bin/sh","-c",
                r#"printf '%s:%s' "$FIXTURE_VALUE" "$FIXTURE_NUMBER" > "$1"; exec sleep 30"#,
                "fixture", marker],
                "env":{"FIXTURE_VALUE":"hello world","FIXTURE_NUMBER":42}}}]
        }))?,
        inherited_cwd: None,
    };
    let result = create_host_session(&server.socket, None, None, Some(&spec)).await;
    let creators: Value =
        serde_json::from_str(&server.rex(&["api", "call", "block_creator.list"])?)?;
    let supported = creators["creators"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|creator| creator["flavors"].as_array().into_iter().flatten())
        .any(|flavor| {
            flavor["flavor"] == "com.superlogical.terminal.shell"
                && flavor["options_schema"]["properties"]["env"].is_object()
        });
    assert_eq!(workspace.state().supports_terminal_env, supported);
    if supported {
        result?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while std::fs::read_to_string(&marker).ok().as_deref() != Some("hello world:42") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
    } else {
        assert!(format!("{:#}", result.unwrap_err()).contains("environment overrides"));
        let sessions: Value =
            serde_json::from_str(&server.rex(&["api", "call", "session.list"])?)?;
        assert!(sessions["sessions"].as_array().is_none_or(Vec::is_empty));
    }
    workspace.close().await?;
    anyhow::Ok(())
}

#[tokio::test]
async fn custom_pane_spawn_returns_real_ids_and_reports_child_exit() -> Result<()> {
    use rex_api::workspace::{ActionPlacement, SHELL_FLAVOR, SplitDirection};
    use serde_json::json;

    let server = Server::start()?;
    server.rex(&["new", "custom-actions", "--", "/bin/sh"])?;
    let mut workspace = Workspace::open(&server.socket, None).await?;
    let view = workspace
        .state()
        .view
        .as_ref()
        .context("Missing test session")?;
    let session = view.session_id.clone();
    let first = &view.windows[0];
    let window = first.window_id.clone();
    let anchor = first
        .focused_block_id
        .clone()
        .context("Missing test pane")?;
    for (placement, code) in [
        (ActionPlacement::Floating([0.15, 0.15, 0.7, 0.7]), 0),
        (
            ActionPlacement::Split {
                anchor: anchor.clone(),
                direction: SplitDirection::Horizontal,
                before: false,
                ratio: 0.4,
            },
            130,
        ),
        (ActionPlacement::Tab, 0),
    ] {
        let pane = workspace.spawn_action_pane(session.clone(), window.clone(), placement, json!({
            "flavor": SHELL_FLAVOR,
            "options":{"shell":"none", "command":["/bin/sh", "-c", format!("printf 'scrollback-marker\n'; seq 1 150; printf action-marker; exit {code}")], "exit":{"on_completion":false,"quick_exit_threshold_ms":0}}
        })).await?;
        assert_ne!(pane.block, anchor);
        assert!(!pane.window.is_empty());
        let event = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(event) = workspace
                    .take_terminal_exits()
                    .into_iter()
                    .find(|event| event.block == pane.block)
                {
                    return Ok::<_, anyhow::Error>(event);
                }
                workspace.refresh().await?;
                workspace.wait_for_change().await?;
            }
        })
        .await
        .context("No terminal exit received")??;
        assert_eq!(event.session, session);
        assert_eq!(event.code, Some(code));
        let history = workspace.capture_action_pane(&pane, false).await?;
        assert!(history.contains("scrollback-marker") && history.contains("action-marker"));
        let visible = workspace.capture_action_pane(&pane, true).await;
        if workspace.state().server.supports_visible_screen_capture() {
            let visible = visible?;
            assert!(visible.contains("action-marker") && !visible.contains("scrollback-marker"));
        } else {
            assert!(visible.unwrap_err().to_string().contains("revision 37"));
        }
        workspace.close_action_pane(&pane).await?;
    }
    Ok(())
}

#[tokio::test]
async fn quick_terminal_reopens_its_own_session_and_tab() -> Result<()> {
    async fn target(server: &Server) -> Result<(String, String)> {
        let creator = rex_api::workspace::LocalSessionCreator::connect(&server.socket).await?;
        Ok(creator.quick_terminal(None, None).await?)
    }

    let server = Server::start()?;
    let normal: Value =
        serde_json::from_str(&server.rex(&["new", "--json", "Normal workspace"])?)?;
    let normal_id = normal["session_id"].as_str().context("normal session ID")?;

    let initial = target(&server).await?;
    assert_ne!(initial.0, normal_id);
    assert_eq!(target(&server).await?, initial);

    let mut workspace = Workspace::open(&server.socket, Some(&initial.0)).await?;
    let view = workspace
        .state()
        .view
        .as_ref()
        .context("Quick Terminal session")?;
    assert_eq!(view.windows.len(), 1);
    assert_eq!(view.windows[0].window_id, initial.1);

    workspace
        .apply(WorkspaceAction::CloseWindow(initial.1.clone()))
        .await?;
    workspace.close().await?;
    let (reopened, tab) = target(&server).await?;
    assert_eq!(reopened, initial.0);
    assert_ne!(tab, initial.1);
    Ok(())
}
