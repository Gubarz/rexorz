mod common;

use anyhow::Result;
use common::Server;
use rex_api::workspace::{LayoutAction, Workspace, WorkspaceAction};

#[tokio::test]
async fn onboarding_uses_a_persistent_native_block_and_closes_only_the_selected_session()
-> Result<()> {
    let server = Server::start()?;
    let mut app = Workspace::open(&server.socket, None).await?;
    app.apply(WorkspaceAction::NewSession).await?;
    let initial = app.state().view.as_ref().unwrap().session_id.clone();
    app.apply(WorkspaceAction::Layout(LayoutAction::Onboarding))
        .await?;
    let view = app.state().view.as_ref().unwrap();
    let session = view.session_id.clone();
    let block = view.windows[0].layers[0].blocks[0].clone();
    assert_ne!(session, initial);
    assert_eq!(block.flavor, "com.superlogical.onboarding.onboarding");
    for step in ["styling", "integrations", "migrate", "finish"] {
        app.apply(WorkspaceAction::Layout(LayoutAction::OnboardingStep {
            block: block.block_id.clone(),
            step: step.into(),
        }))
        .await?;
        assert_eq!(app.state().onboarding_step(&block.block_id), step);
    }
    app.close().await?;
    let mut app = Workspace::open(&server.socket, Some(&initial)).await?;
    app.apply(WorkspaceAction::Layout(LayoutAction::Onboarding))
        .await?;
    assert_eq!(app.state().view.as_ref().unwrap().session_id, session);
    assert_eq!(app.state().sessions.len(), 2);
    assert_eq!(app.state().onboarding_step(&block.block_id), "finish");
    assert!(
        app.apply(WorkspaceAction::Layout(LayoutAction::CloseSession {
            session: initial.clone(),
            confirmed: None
        }))
        .await
        .is_err()
    );
    app.apply(WorkspaceAction::Layout(LayoutAction::CloseSession {
        session,
        confirmed: None,
    }))
    .await?;
    assert_eq!(app.state().sessions.len(), 1);
    assert_eq!(app.state().view.as_ref().unwrap().session_id, initial);
    app.close().await?;
    anyhow::Ok(())
}
