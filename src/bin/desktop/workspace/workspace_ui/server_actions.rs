use super::*;
use rex_api::prompt::PerformRequest;
use rex_api::workspace::action::ActionOrigin;

impl WorkspaceUi {
    pub(super) fn perform_external(
        &mut self,
        request: PerformRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(commands) = self.connection.session.commands.clone() else {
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
        )
        .or_else(|| {
            if !self.can(action, &request.args) {
                Some(("not_supported", "This action is unavailable in this window"))
            } else {
                None
            }
        });
        if let Some(error) = rejection {
            let _ = commands.reply_perform(request.call_id, Err(error));
            return;
        }

        // A workspace mutation is acknowledged by the actor after Rex accepts it.
        // Synchronous window actions complete in this dispatch.
        let action = request.action.clone();
        let args = request.args.clone();
        self.external_call = Some(request);
        self.perform(&action, &args, ActionOrigin::Api, window, cx);
        if let Some(done) = self.external_call.take() {
            let _ = commands.reply_perform(done.call_id, Ok(Value::Null));
        }
    }
}

fn remote_control_refusal(request: &PerformRequest, prefs: &Preferences) -> Option<&'static str> {
    use crate::settings::options::general::REMOTE_CONTROL;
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
    } else if !crate::workspace::workspace_keys::declares_client_action(action) {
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

pub(super) fn same_user_request(request: &PerformRequest, effective_uid: u32) -> bool {
    let principal = &request.requester.principal;
    principal["kind"] == "peer"
        && principal["transport"] == "unix"
        && principal["uid"].as_u64() == Some(effective_uid.into())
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
                principal: json!({"kind":"peer","transport":"unix","uid":1000}),
            },
        }
    }

    #[test]
    fn remote_control_precedes_url_and_settings_dispatch() {
        use crate::settings::options::general::REMOTE_CONTROL;
        let mut prefs = Preferences::default();
        let url = requested("client.url.open");
        assert!(remote_control_refusal(&url, &prefs).is_none());
        let mut bulk = requested("client.settings.set");
        bulk.args = json!({"values":{(REMOTE_CONTROL):false}});
        assert!(remote_control_refusal(&bulk, &prefs).is_some());
        assert!(remote_control_refusal(&requested(REMOTE_CONTROL), &prefs).is_some());
        prefs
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
                request.requester.principal = principal;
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
