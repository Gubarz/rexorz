use super::{Presence, Request, watch_requests};
use crate::config::preferences::Preferences;
use anyhow::Result;
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use gpui::App;
use rex_config::options::desktop::QUICK_SHORTCUT;

const ID: &str = "quick-terminal";

pub(super) fn refresh(cx: &mut App) {
    let enabled = cx.global::<Preferences>().flag(QUICK_SHORTCUT);
    let presence = cx.global_mut::<Presence>();
    let primary = presence.unix_primary || presence.service.as_ref().is_some_and(|s| s.primary);
    if !enabled || !primary {
        presence.shortcut.take();
        return;
    }
    if presence.shortcut.is_some() {
        return;
    }
    let (stop, disabled) = async_channel::bounded::<()>(1);
    presence.shortcut = Some(stop);
    let (sender, requests) = async_channel::bounded(8);
    watch_requests(requests, cx);
    cx.spawn(async move |cx| {
        let result = futures_util::future::select(
            Box::pin(listen(sender)),
            Box::pin(disabled.recv()),
        ).await;
        if let futures_util::future::Either::Left((Err(error), _)) = result {
            let message = format!("Desktop shortcut unavailable: {error:#}. You can bind rexorz --quick-terminal in your desktop keyboard settings.");
            eprintln!("rexorz: {message}");
            let _ = cx.update(|cx| {
                if let Some(handle) = cx.windows().into_iter().find_map(|window| window.downcast::<super::WorkspaceUi>()) {
                    let _ = handle.update(cx, |view, _, cx| view.connection_notice(Some(message), cx));
                }
            });
        }
    }).detach();
}

async fn listen(events: async_channel::Sender<Request>) -> Result<()> {
    // Closing this connection releases its portal session, including a pending binding dialog.
    let portal = GlobalShortcuts::with_connection(zbus::Connection::session().await?).await?;
    let session = portal.create_session(Default::default()).await?;
    let mut activations = portal.receive_activated().await?;
    let existing = portal
        .list_shortcuts(&session, Default::default())
        .await?
        .response()?;
    if !existing
        .shortcuts()
        .iter()
        .any(|shortcut| shortcut.id() == ID)
    {
        let shortcut = NewShortcut::new(ID, "Show or hide Rexorz Quick Terminal")
            .preferred_trigger("CTRL+SHIFT+grave");
        portal
            .bind_shortcuts(&session, &[shortcut], None, Default::default())
            .await?
            .response()?;
    }
    while let Some(event) = activations.next().await {
        if event.shortcut_id() == ID && events.send(Request::QuickTerminal).await.is_err() {
            break;
        }
    }
    session.close().await?;
    Ok(())
}
