use super::*;
use rex_api::connection::PromptResponder;
use rex_api::prompt::{PerformRequest, Principal};
use rex_api::workspace::action::ActionOrigin;

/// Only the originating control connection can complete this call.
pub(super) struct PerformReply {
    responder: PromptResponder,
    call_id: String,
}

impl PerformReply {
    pub(super) fn finish(
        self,
        outcome: Result<Value, (&str, &str)>,
    ) -> anyhow::Result<PromptResponder> {
        self.responder.performed(self.call_id, outcome)?;
        Ok(self.responder)
    }

    /// Preserve the error chain for both the caller and an optional desktop notice.
    pub(super) fn complete(
        reply: Option<Self>,
        code: &str,
        result: anyhow::Result<Value>,
    ) -> Option<String> {
        let message = result.as_ref().err().map(|error| format!("{error:#}"));
        if let Some(reply) = reply {
            let _ =
                reply.finish(result.map_err(|_| (code, message.as_deref().unwrap_or_default())));
        }
        message
    }
}

/// The caller's scope survives handing the reply to an asynchronous operation.
pub(super) enum Caller<'a> {
    Local,
    External(&'a mut Option<(PerformReceipt, PromptResponder)>),
}

impl Caller<'_> {
    pub(super) fn is_external(&self) -> bool {
        matches!(self, Self::External(_))
    }

    pub(super) fn take_reply(&mut self) -> Option<PerformReply> {
        let Self::External(pending) = self else {
            return None;
        };
        let (receipt, responder) = pending.take()?;
        Some(PerformReply {
            responder,
            call_id: receipt.call_id,
        })
    }

    pub(super) fn take_receipt(&mut self) -> Option<PerformReceipt> {
        let Self::External(pending) = self else {
            return None;
        };
        pending.take().map(|(receipt, _)| receipt)
    }

    /// Reserve the response for FocusBlock before issuing a preliminary RaiseLayer or FocusWindow.
    pub(super) fn reserve_block_focus(&mut self, changes_focus: bool) -> Option<PerformReceipt> {
        changes_focus.then(|| self.take_receipt()).flatten()
    }

    pub(super) fn unavailable(&mut self) {
        if let Some(reply) = self.take_reply() {
            let _ = reply.finish(Err((
                "not_supported",
                "This action is unavailable in this window",
            )));
        }
    }
}

pub(super) struct Invocation<'a> {
    pub(super) action: &'a str,
    pub(super) args: &'a Value,
    pub(super) origin: ActionOrigin,
    pub(super) caller: Caller<'a>,
}

impl<'a> Invocation<'a> {
    pub(super) fn local(action: &'a str, args: &'a Value, origin: ActionOrigin) -> Self {
        Self {
            action,
            args,
            origin,
            caller: Caller::Local,
        }
    }
}

impl WorkspaceUi {
    pub(super) fn can_open_action_sheet(&self, caller: &mut Caller<'_>) -> bool {
        if self.prompt.is_none() {
            return true;
        }
        if let Some(reply) = caller.take_reply() {
            let _ = reply.finish(Err(("refused", "A prompt is already open in this window")));
        }
        false
    }

    pub(super) fn perform_external(
        &mut self,
        request: PerformRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(commands) = self.connection.session.commands.as_ref() else {
            return;
        };
        let action = &request.action;
        if let Some(reason) = remote_control_refusal(&request, cx.global::<Preferences>()) {
            let _ = commands.reply_perform(request.call_id, Err(("refused", reason)));
            return;
        }
        let current_session = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
            .map(|v| v.session_id.as_str());
        #[cfg(unix)]
        let effective_uid = rustix::process::geteuid().as_raw();
        #[cfg(windows)]
        let effective_uid = u32::MAX;
        let local_server = cfg!(unix)
            && self.connection.identity.is_local()
            && (action != crate::config::custom_actions::ACTION
                || self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .is_some_and(|state| state.server.same_account_server_peer));
        let rejection = external_permission(
            &request,
            current_session,
            self.active_id(),
            local_server,
            effective_uid,
        );
        if let Some(error) = rejection {
            let _ = commands.reply_perform(request.call_id, Err(error));
            return;
        }

        let responder = commands.perform_responder();
        if action == "client.url.open" {
            if !self.can(action, &request.args) {
                let _ = commands.reply_perform(
                    request.call_id,
                    Err(("not_supported", "This action is unavailable in this window")),
                );
                return;
            }
            self.open_requested_url(
                &request.args,
                super::open_url::UrlSource::External {
                    session: request.session_id.as_deref(),
                    block: request.block_id.as_deref(),
                    same_user: cfg!(unix) && same_user_request(&request, effective_uid),
                    reply: PerformReply {
                        responder,
                        call_id: request.call_id,
                    },
                },
                window,
                cx,
            );
            return;
        }

        // A workspace mutation is acknowledged by the actor after Rex accepts it.
        // Synchronous window actions complete in this dispatch.
        let mut pending = Some((
            PerformReceipt {
                call_id: request.call_id,
                session_id: request.session_id,
            },
            responder,
        ));
        self.perform(
            Invocation {
                action,
                args: &request.args,
                origin: ActionOrigin::Api,
                caller: Caller::External(&mut pending),
            },
            window,
            cx,
        );
        if let Some((receipt, responder)) = pending {
            let _ = responder.performed(receipt.call_id, Ok(Value::Null));
        }
    }
}

fn remote_control_refusal(request: &PerformRequest, prefs: &Preferences) -> Option<&'static str> {
    use rex_config::options::general::REMOTE_CONTROL;
    if !prefs.flag(REMOTE_CONTROL) {
        return Some("Remote Control is disabled in General settings");
    }
    let action = request.action.as_str();
    if action == REMOTE_CONTROL
        || (action == "client.settings.set" && request.args["values"].get(REMOTE_CONTROL).is_some())
    {
        return Some("Change this preference in General settings");
    }
    None
}

/// Rex supplies the requesting principal. The displayed client name, requested
/// origin, and host address do not establish permission to use the desktop.
fn external_permission(
    request: &PerformRequest,
    current_session: Option<&str>,
    focused_block: Option<&str>,
    local_server: bool,
    effective_uid: u32,
) -> Option<(&'static str, &'static str)> {
    let action = &request.action;
    // URL opens resolve their requested terminal on this host and confirm
    // desktop handoffs from remote principals before dispatch.
    if action == "client.url.open" {
        return None;
    }
    let local_owner = local_server && same_user_request(request, effective_uid);
    let workspace_action = matches!(
        action.as_str(),
        "session.select"
            | "session.next"
            | "session.previous"
            | "session.new"
            | "session.refresh"
            | "client.tab.new"
            | "client.tab.close"
            | "client.tab.goto"
            | "client.tab.next"
            | "client.tab.previous"
            | "client.tab.move"
            | "client.tab.move.forward"
            | "client.tab.move.backward"
            | "client.tab.close_others"
            | "pane.close"
            | "pane.close_others"
            | "pane.balance"
            | "pane.resize"
            | "pane.move"
            | "pane.move_to_new_tab"
            | "pane.move_to_tab"
            | "pane.zoom"
            | "pane.focus"
            | "pane.focus_next"
            | "pane.focus_previous"
            | "pane.split"
    ) || action.starts_with("pane.move.")
        || action.starts_with("pane.focus.")
        || action.starts_with("pane.split.");
    if action == "client.host.listening_ports" {
        Some(("refused", "Open listening ports from the workspace"))
    } else if action == super::activity::JUMP_BLOCKED {
        Some(("refused", "Jump to blocked activity from the workspace"))
    } else if !crate::action_catalog::declares_client_action(action) {
        Some(("not_supported", "This client does not declare that action"))
    } else if request
        .session_id
        .as_deref()
        .is_some_and(|id| Some(id) != current_session)
    {
        Some((
            "refused",
            "The requested session is not active in this window",
        ))
    } else if request
        .block_id
        .as_deref()
        .is_some_and(|id| Some(id) != focused_block)
    {
        Some((
            "refused",
            "The requested block is not focused in this window",
        ))
    } else if !local_owner
        && (!workspace_action || action == "session.new" && !request.args["layout"].is_null())
    {
        Some((
            "refused",
            "This desktop action requires the local account on the local Rex server",
        ))
    } else {
        None
    }
}

fn same_user_request(request: &PerformRequest, effective_uid: u32) -> bool {
    matches!(request.requester.principal, Principal::UnixPeer { uid } if uid == u64::from(effective_uid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rex_api::prompt::Requester;

    fn requested(action: &str) -> PerformRequest {
        PerformRequest {
            call_id: "123".into(),
            action: action.into(),
            origin: "cli".into(),
            args: Value::Null,
            session_id: Some("s".into()),
            block_id: Some("b".into()),
            requester: Requester {
                principal: Principal::UnixPeer { uid: 1000 },
            },
        }
    }

    #[test]
    fn local_api_actions_can_use_local_selection_without_a_reply() {
        let mut invocation = Invocation::local("client.tab.close", &Value::Null, ActionOrigin::Api);
        assert_eq!(invocation.origin, ActionOrigin::Api);
        assert!(!invocation.caller.is_external());
        assert!(invocation.caller.take_reply().is_none());
        assert!(invocation.caller.take_receipt().is_none());
    }

    #[tokio::test]
    async fn ui_replies_deliver_values_and_error_context_on_the_original_connection()
    -> anyhow::Result<()> {
        use crate::{
            action_catalog::keymap_request, workspace::workspace_worker::test_server::Server,
        };
        use anyhow::Context as _;
        use rex_api::workspace::Workspace;
        use tokio::time::timeout;

        let server = Server::start()?;
        server.rex(&["new", "--shell=none", "reply", "--", "/bin/cat"])?;
        let mut workspace = Workspace::open(&server.socket, None).await?;
        workspace
            .configure_keys(keymap_request(KeybindPreset::Default))
            .await?;
        let (responder, mut calls) = workspace.enable_perform()?;
        let client = workspace
            .state()
            .client_id
            .clone()
            .context("missing client")?;
        for changes_focus in [true, false] {
            let mut pending = Some((
                PerformReceipt {
                    call_id: "focus".into(),
                    session_id: Some("session".into()),
                },
                responder.clone(),
            ));
            let mut dispatch = Caller::External(&mut pending);
            let focus = dispatch.reserve_block_focus(changes_focus);
            let raise = dispatch.take_receipt();
            assert_eq!(focus.is_some(), changes_focus);
            assert_eq!(raise.is_some(), !changes_focus);
            assert!(dispatch.is_external(), "scope survives moving the receipt");
            assert!(dispatch.take_reply().is_none());
        }
        let caller = tokio::task::spawn_blocking(move || {
            let invoke = || server.rex(&["-C", &client, "do", "--json", "session.refresh"]);
            (invoke(), invoke())
        });
        let expected = json!({"status":"queued"});
        let failure = anyhow::anyhow!("read only").context("could not save");
        for (outcome, expected_notice) in [
            (Ok(expected.clone()), None),
            (Err(failure), Some("could not save: read only")),
        ] {
            let request = timeout(Duration::from_secs(5), calls.recv())
                .await?
                .context("missing call")?;
            let mut pending = Some((
                PerformReceipt {
                    call_id: request.call_id,
                    session_id: request.session_id,
                },
                responder.clone(),
            ));
            let mut dispatch = Caller::External(&mut pending);
            assert!(dispatch.is_external());
            let reply = dispatch.take_reply().expect("reply available");
            assert!(dispatch.is_external());
            assert!(dispatch.take_receipt().is_none());
            assert!(pending.is_none(), "no synchronous success after handoff");
            let notice = PerformReply::complete(Some(reply), "failed", outcome);
            assert_eq!(notice.as_deref(), expected_notice);
        }
        let (success, refused) = timeout(Duration::from_secs(5), caller).await??;
        assert_eq!(serde_json::from_str::<Value>(&success?)?, expected);
        let error = refused.unwrap_err();
        assert!(
            error.to_string().contains("could not save: read only"),
            "{error:#}"
        );
        Ok(())
    }

    #[test]
    fn remote_control_precedes_url_and_settings_dispatch() {
        use rex_config::options::general::REMOTE_CONTROL;
        let mut prefs = Preferences::default();
        let url = requested("client.url.open");
        assert!(remote_control_refusal(&url, &prefs).is_none());
        let mut bulk = requested("client.settings.set");
        bulk.args = json!({"values":{(REMOTE_CONTROL):false}});
        assert!(remote_control_refusal(&bulk, &prefs).is_some());
        assert!(remote_control_refusal(&requested(REMOTE_CONTROL), &prefs).is_some());
        prefs
            .client
            .options
            .insert(REMOTE_CONTROL.to_owned(), json!(false));
        assert!(remote_control_refusal(&url, &prefs).is_some());
        assert!(remote_control_refusal(&requested("pane.split"), &prefs).is_some());
    }

    #[test]
    fn desktop_actions_require_verified_uid_on_the_local_server() {
        for action in [
            "pane.copy",
            "pane.paste",
            "pane.send_key",
            "client.settings",
            "client.shortcuts.set",
            "client.plugins.configure",
            "client.skills.setup",
            "client.layout.assign",
            "client.config.reload",
            "client.debug.copy",
        ] {
            let mut request = requested(action);
            assert!(external_permission(&request, Some("s"), Some("b"), true, 1000).is_none());
            assert_eq!(
                external_permission(&request, Some("s"), Some("b"), false, 1000)
                    .unwrap()
                    .0,
                "refused"
            );
            assert_eq!(
                external_permission(&request, Some("s"), Some("b"), true, 1001)
                    .unwrap()
                    .0,
                "refused"
            );
            for principal in [
                json!({"kind":"anonymous","transport":"tcp","uid":1000}),
                json!({"kind":"peer","transport":"tcp","uid":1000}),
                json!({"kind":"peer","transport":"unix"}),
            ] {
                request.requester = serde_json::from_value(json!({"principal":principal})).unwrap();
                request.origin = "key".into();
                assert_eq!(
                    external_permission(&request, Some("s"), Some("b"), true, 1000)
                        .unwrap()
                        .0,
                    "refused"
                );
            }
        }
    }

    #[test]
    fn url_open_can_target_another_session_without_trusting_the_claimed_origin() {
        let mut request = requested("client.url.open");
        request.origin = "key".into();
        assert!(external_permission(&request, Some("other"), Some("else"), false, 1001).is_none());
        assert!(!same_user_request(&request, 1001));
    }

    #[test]
    fn workspace_actions_check_target_before_dispatch() {
        let mut request = requested("client.tab.new");
        assert!(external_permission(&request, Some("s"), Some("b"), false, 1000).is_none());
        assert_eq!(
            external_permission(&request, Some("other"), Some("b"), true, 1000)
                .unwrap()
                .0,
            "refused"
        );
        assert_eq!(
            external_permission(&request, Some("s"), Some("other"), true, 1000)
                .unwrap()
                .0,
            "refused"
        );
        request.session_id = None;
        request.block_id = None;
        assert!(external_permission(&request, Some("s"), Some("b"), true, 1000).is_none());
        request.action = "unregistered".into();
        assert_eq!(
            external_permission(&request, Some("s"), Some("b"), true, 1000)
                .unwrap()
                .0,
            "not_supported"
        );
    }
}
