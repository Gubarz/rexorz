mod common;

use anyhow::{Context, Result};
use common::Server;
use rex_api::workspace::{
    Direction, SessionLayoutSpec, SessionLayoutTemplate, TerminalDirectorySource, Workspace,
    WorkspaceAction, WorkspaceWindow,
};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

#[tokio::test]
async fn startup_command_preserves_exact_arguments_for_new_sessions_tabs_and_splits() -> Result<()>
{
    let server = Server::start()?;
    let mut app = Workspace::open(&server.socket, None).await?;
    let create = |action| {
        WorkspaceAction::WithStartupCommand(
            Box::new(action),
            vec![
                "/bin/sh".into(),
                "-c".into(),
                "printf 'started [%s]\\n' \"$1\"; exec cat".into(),
                "sh".into(),
                "argument with spaces; $USER".into(),
            ],
        )
    };
    app.apply(create(WorkspaceAction::NewSession)).await?;
    app.apply(create(WorkspaceAction::NewWindow)).await?;
    let view = app.state().view.as_ref().context("missing session")?;
    let session = view.session_id.clone();
    let newest = view
        .windows
        .iter()
        .find(|tab| Some(&tab.window_id) == view.active_window_id.as_ref())
        .and_then(|tab| tab.focused_block_id.clone())
        .context("missing tab terminal")?;
    app.apply(create(WorkspaceAction::Split {
        block_id: newest,
        direction: Direction::Right,
    }))
    .await?;
    let view = app.state().view.as_ref().unwrap();
    let blocks: Vec<_> = view
        .windows
        .iter()
        .flat_map(|tab| &tab.layers)
        .flat_map(|layer| &layer.blocks)
        .collect();
    assert_eq!(blocks.len(), 3);
    for block in blocks {
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                let content =
                    server.rex(&["capture", "--trim", "-s", &session, "-b", &block.block_id])?;
                if content.contains("started [argument with spaces; $USER]") {
                    return anyhow::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await??;
    }
    app.close().await?;
    anyhow::Ok(())
}

fn active_tab(workspace: &Workspace) -> Result<&WorkspaceWindow> {
    let view = workspace.state().view.as_ref().context("missing session")?;
    view.windows
        .iter()
        .find(|tab| Some(&tab.window_id) == view.active_window_id.as_ref())
        .context("missing active tab")
}

fn session_id(workspace: &Workspace) -> Result<&str> {
    workspace
        .state()
        .view
        .as_ref()
        .map(|view| view.session_id.as_str())
        .context("missing session")
}

fn focused_block(tab: &WorkspaceWindow) -> Result<&str> {
    tab.focused_block_id
        .as_deref()
        .context("missing focused pane")
}

fn process_directory(server: &Server, session: &str, block: &str) -> Result<String> {
    let process: Value = serde_json::from_str(&server.rex(&[
        "api",
        "call",
        "-s",
        session,
        "com.superlogical.terminal.process",
        &json!({"block_id":block,"args":{}}).to_string(),
    ])?)?;
    process["child"]["cwd"]
        .as_str()
        .map(str::to_owned)
        .context("missing terminal directory")
}

async fn cd_without_shell_integration(
    server: &Server,
    fixture: &Path,
) -> Result<(Workspace, String)> {
    let directory = fixture.join("project with spaces");
    let moved = fixture.join("moved");
    std::fs::create_dir(&directory)?;
    let directory = directory.to_str().context("project path")?;
    server.rex(&[
        "new",
        "--shell=none",
        "terminal directory",
        "--",
        "/bin/bash",
        "--noprofile",
        "--norc",
        "-c",
        "read -r; cd -- \"$1\" && : > \"$2\"; exec /bin/bash --noprofile --norc",
        "bash",
        directory,
        moved.to_str().context("marker path")?,
    ])?;
    let app = Workspace::open(&server.socket, None).await?;
    let anchor = focused_block(active_tab(&app)?)?;
    server.rex(&["send", "-s", session_id(&app)?, "-b", anchor, "go\n"])?;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !moved.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok((app, directory.to_owned()))
}

#[tokio::test]
async fn splits_follow_the_anchor_directory_after_cd_without_shell_integration() -> Result<()> {
    let server = Server::start()?;
    let fixture = tempfile::tempdir()?;
    let (mut app, directory) = cd_without_shell_integration(&server, fixture.path()).await?;
    let session = session_id(&app)?.to_owned();
    let anchor = focused_block(active_tab(&app)?)?.to_owned();

    for direction in [Direction::Right, Direction::Down] {
        let split = WorkspaceAction::Split {
            block_id: anchor.clone(),
            direction,
        };
        let action = if matches!(direction, Direction::Down) {
            WorkspaceAction::WithStartupCommand(Box::new(split), vec!["/bin/cat".into()])
        } else {
            split
        };
        app.apply(action).await?;
        let block = focused_block(active_tab(&app)?)?;
        assert_ne!(block, anchor);
        assert_eq!(process_directory(&server, &session, block)?, directory);
    }
    app.close().await?;
    anyhow::Ok(())
}

#[tokio::test]
async fn new_tabs_floats_and_sessions_take_the_source_terminal_directory() -> Result<()> {
    use WorkspaceAction::{
        FocusWindow, NewFloating, NewSession, NewWindow, WithDirectorySource, WithStartupCommand,
    };

    let server = Server::start()?;
    let fixture = tempfile::tempdir()?;
    let (mut app, directory) = cd_without_shell_integration(&server, fixture.path()).await?;
    let session = session_id(&app)?.to_owned();
    let original_tab = active_tab(&app)?;
    let source_tab = original_tab.window_id.clone();
    let source_block = focused_block(original_tab)?.to_owned();
    let command = |action| WithStartupCommand(Box::new(action), vec!["/bin/cat".into()]);

    app.apply(WithDirectorySource(
        Box::new(command(NewWindow)),
        Some(TerminalDirectorySource {
            session_id: "different session".into(),
            block_id: source_block.clone(),
        }),
    ))
    .await?;
    let fallback_tab = active_tab(&app)?;
    let fallback_id = fallback_tab.window_id.clone();
    let fallback = focused_block(fallback_tab)?;
    assert_ne!(process_directory(&server, &session, fallback)?, directory);

    app.apply(command(NewFloating {
        window_id: source_tab.clone(),
        bounds: [0.1, 0.1, 0.6, 0.6],
    }))
    .await?;
    let view = app.state().view.as_ref().context("floating session")?;
    let float = view
        .windows
        .iter()
        .find(|tab| tab.window_id == source_tab)
        .and_then(|tab| tab.layers.iter().find(|layer| layer.kind == "floating"))
        .and_then(|layer| layer.blocks.first())
        .context("new floating pane")?;
    assert_eq!(
        process_directory(&server, &session, &float.block_id)?,
        directory
    );

    app.apply(FocusWindow(fallback_id)).await?;
    app.apply(WithDirectorySource(
        Box::new(command(NewWindow)),
        Some(TerminalDirectorySource {
            session_id: session.clone(),
            block_id: source_block,
        }),
    ))
    .await?;
    let block = focused_block(active_tab(&app)?)?;
    assert_eq!(process_directory(&server, &session, block)?, directory);

    app.apply(command(NewSession)).await?;
    let new_session = session_id(&app)?;
    assert_ne!(new_session, session);
    let block = focused_block(active_tab(&app)?)?;
    assert_eq!(process_directory(&server, new_session, block)?, directory);

    let explicit = fixture.path().join("explicit layout directory");
    std::fs::create_dir(&explicit)?;
    let template: SessionLayoutTemplate = serde_json::from_value(json!({
        "id":"explicit", "name":"Explicit directory",
        "tabs":[{"root":{"type":"pane","cwd":explicit,"command":["/bin/cat"]}}]
    }))?;
    app.apply(WorkspaceAction::NewSessionWithLayout(SessionLayoutSpec {
        template,
        inherited_cwd: Some(directory),
    }))
    .await?;
    let session = session_id(&app)?;
    let block = focused_block(active_tab(&app)?)?;
    assert_eq!(
        Path::new(&process_directory(&server, session, block)?),
        explicit
    );
    app.close().await?;
    anyhow::Ok(())
}
