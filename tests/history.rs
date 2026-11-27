mod common;
use anyhow::{Context, Result};
use common::Server;
use rex_client::{
    history::{HistoryAction, Scope},
    workspace::{Direction, Workspace, WorkspaceAction as Action},
};

#[allow(clippy::unwrap_used)]
fn focus(workspace: &Workspace) -> (String, String, String) {
    let view = workspace.state().view.as_ref().unwrap();
    let window = view
        .windows
        .iter()
        .find(|w| Some(&w.window_id) == view.active_window_id.as_ref())
        .unwrap();
    (
        view.session_id.clone(),
        window.window_id.clone(),
        window.focused_block_id.clone().unwrap(),
    )
}

#[tokio::test]
async fn reverse_focus_across_live_tabs_panes_and_sessions() -> Result<()> {
    use HistoryAction::{Back, Recent};
    let server = Server::start()?;
    let mut w = Workspace::open(&server.socket, None).await?;
    w.apply(Action::NewSession).await?;
    let a = focus(&w);
    w.enable_focus_history().await?;
    w.apply(Action::Split {
        block_id: a.2.clone(),
        direction: Direction::Right,
    })
    .await?;
    let other_pane = focus(&w);
    w.apply(Action::History(Recent(Scope::PaneInTab))).await?;
    assert_eq!(focus(&w), a);
    w.apply(Action::History(Recent(Scope::PaneInTab))).await?;
    assert_eq!(focus(&w), other_pane);

    w.apply(Action::NewWindow).await?;
    let b = focus(&w);
    w.apply(Action::NewWindow).await?;
    let c = focus(&w);
    w.apply(Action::History(Back(Scope::TabInSession))).await?;
    assert_eq!(focus(&w), b);
    w.apply(Action::History(Back(Scope::TabInSession))).await?;
    assert_eq!(focus(&w).1, a.1);
    // Closing a previously visited tab must never resurrect it during a later walk.
    w.apply(Action::CloseWindow(b.1.clone())).await?;
    w.apply(Action::FocusWindow(c.1.clone())).await?;
    w.apply(Action::History(Recent(Scope::TabInSession)))
        .await?;
    assert_eq!(focus(&w).1, a.1);
    w.apply(Action::History(Recent(Scope::TabInSession)))
        .await?;
    assert_eq!(focus(&w), c);

    w.apply(Action::NewSession).await?;
    let d = focus(&w);
    assert_ne!(a.0, d.0);
    w.apply(Action::History(Recent(Scope::Session))).await?;
    assert_eq!(focus(&w).0, a.0);
    w.apply(Action::History(Recent(Scope::Session))).await?;
    assert_eq!(focus(&w), d);

    w.apply(Action::SelectSession(a.0.clone())).await?;
    // A second client for this principal contributes to the same Rex history.
    let mut observer = Workspace::open(&server.socket, Some(&a.0)).await?;
    observer.apply(Action::FocusWindow(a.1.clone())).await?;
    w.apply(Action::Refresh).await?;
    assert_eq!(focus(&w).1, a.1);
    w.apply(Action::History(Recent(Scope::TabInSession)))
        .await?;
    assert_eq!(focus(&w), c);
    observer.close().await.context("closing observer")?;
    w.close().await?;
    Ok(())
}
