use super::*;
use crate::workspace::{FloatTemplate, PaneTemplate, SessionLayoutTemplate};

fn fixture() -> Result<SessionLayoutSpec> {
    Ok(SessionLayoutSpec {
        template: serde_json::from_value(json!({
            "id":"fixture", "name":"Workspace Fixture", "session_label":"Workspace",
            "tabs":[{"label":"Left", "root":{"type":"split", "direction":"horizontal", "ratio":0.31,
                "before":{"type":"pane","cwd":"$CWD"},
                "after":{"type":"pane","flavor":"missing.block","command":["/bin/sh"]}},
                "floats":[
                    {"bounds":[0.2,0.2,0.2,0.2], "minimized":true,
                        "root":{"type":"pane","shell":"/bin/zsh"}},
                    {"bounds":[0.3,0.3,0.2,0.2],
                        "root":{"type":"pane","cwd":"$CWD","initial_input":"hello","focus":true}}
                ]},
                {"root":{"type":"pane"}}]
        }))?,
        inherited_cwd: Some("/var/tmp".into()),
    })
}

#[test]
fn plans_tiled_and_floating_options_before_creation() -> Result<()> {
    let spec = fixture()?;
    let startup = ["/bin/bash".into()];
    let plan = SessionPlan::prepare(&spec, Some(&startup), &HashSet::new(), true, true)?;
    let request = json!(plan.request);
    assert_eq!(request["label"], "Workspace");
    assert_eq!(request["initial_windows"][0]["window_label"], "Left");
    let split = &request["initial_windows"][0]["layout"]["split"];
    assert_eq!(split["direction"], "horizontal");
    assert!((split["ratio"].as_f64().unwrap_or_default() - 0.31).abs() < 1e-6);
    assert_eq!(
        split["before"]["block"]["options"],
        json!({"shell":"none","command":["/bin/bash"],"cwd":"/var/tmp"})
    );
    assert_eq!(split["after"]["block"]["flavor"], SHELL_FLAVOR);
    assert_eq!(
        split["after"]["block"]["options"]["command"],
        json!(["/bin/sh"])
    );
    assert_eq!(
        json!(plan.floats[0].layout)["block"]["options"],
        json!({"shell":"/bin/zsh"})
    );
    assert_eq!(
        json!(plan.floats[1].layout)["block"]["options"],
        json!({"shell":"none","command":["/bin/bash"],"cwd":"/var/tmp","initial_input":"hello"})
    );
    assert_eq!(
        plan.focus,
        Some(PlannedFocus::Floating { layer: 1, pane: 0 })
    );
    assert_eq!(
        serde_json::from_value::<SessionLayoutTemplate>(serde_json::to_value(&spec.template)?)?,
        spec.template
    );
    Ok(())
}

#[test]
fn plans_environment_overrides_only_for_servers_that_advertise_them() -> Result<()> {
    let mut spec = fixture()?;
    let env = json!({"TEXT":"value=with spaces", "COUNT":42, "REMOVED":null, "ALSO_REMOVED":false});
    spec.template.tabs[0].floats[0].root =
        serde_json::from_value(json!({"type":"pane","env":env}))?;
    let flavors = HashSet::new();
    assert!(SessionPlan::prepare(&spec, None, &flavors, false, false).is_err());
    let plan = SessionPlan::prepare(&spec, None, &flavors, true, false)?;
    assert_eq!(
        json!(plan.floats[0].layout)["block"]["options"],
        json!({"env":env})
    );
    for invalid in [
        json!({"": "bad"}),
        json!({"A=B":"bad"}),
        json!({"A":true}),
        json!({"A":"\u{0}"}),
    ] {
        spec.template.tabs[0].floats[0].root =
            serde_json::from_value(json!({"type":"pane", "env":invalid}))?;
        assert!(spec.template.validate().is_err());
    }
    Ok(())
}

#[test]
fn rejects_invalid_startup_used_only_by_a_floating_pane() -> Result<()> {
    let mut spec = fixture()?;
    for tab in &mut spec.template.tabs {
        tab.root = LayoutNodeTemplate::Pane(PaneTemplate {
            shell: Some("/bin/sh".into()),
            ..PaneTemplate::default()
        });
    }
    let startup = [String::new()];
    let flavors = HashSet::new();
    assert!(SessionPlan::prepare(&spec, Some(&startup), &flavors, true, false).is_err());
    spec.template.tabs[0].floats.pop();
    SessionPlan::prepare(&spec, Some(&startup), &flavors, true, false)?;
    Ok(())
}

#[test]
fn rejects_out_of_range_geometry_and_more_than_32_panes() -> Result<()> {
    let template = fixture()?.template;
    let mut bad_ratio = template.clone();
    if let LayoutNodeTemplate::Split { ratio, .. } = &mut bad_ratio.tabs[0].root {
        *ratio = 0.01;
    } else {
        crate::error::bail!("Expected a split");
    }
    assert!(bad_ratio.validate().is_err());
    let mut bad_float = template.clone();
    bad_float.tabs[0].floats[0].bounds = [0.9, 0.1, 0.2, 0.2];
    assert!(bad_float.validate().is_err());
    let mut bad_focus = template.clone();
    bad_focus.active_tab = Some(1);
    assert!(bad_focus.validate().is_err());
    let mut too_large = template;
    too_large.tabs[0].floats = vec![
        FloatTemplate {
            bounds: [0.2, 0.2, 0.2, 0.2],
            minimized: false,
            root: LayoutNodeTemplate::Pane(PaneTemplate::default()),
        };
        30
    ];
    assert!(too_large.validate().is_err());
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Call {
    Create,
    Select(String),
    AddLayer(String, String),
    Minimize(String, String),
    Focus(String, FocusTarget),
    Destroy(String),
    Refresh,
}

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    RejectSecondLayer,
    RejectRollback,
    LayerDeadline,
    LostReply,
    CreateDeadline,
    MissingId,
    MissingWindows,
    RejectCreate,
    RejectRefresh,
}

struct FakeSession {
    fault: Fault,
    calls: Vec<Call>,
    layers: usize,
}

impl LayoutSession for FakeSession {
    async fn create(&mut self, _: &CreateRequest<'_>) -> Result<CreatedSession> {
        self.calls.push(Call::Create);
        match self.fault {
            Fault::LostReply => {
                crate::error::bail!("The connection closed before the create reply")
            }
            Fault::CreateDeadline => return std::future::pending().await,
            Fault::MissingId => return CreatedSession::from_reply(json!({})),
            Fault::MissingWindows => {
                return CreatedSession::from_reply(json!({"session_id":"new"}));
            }
            Fault::RejectCreate => {
                return Err(
                    RequestRejected::local("create_denied", "Session creation denied").into(),
                );
            }
            _ => (),
        }
        CreatedSession::from_reply(json!({
            "session_id":"new",
            "initial_windows":[
                {"window_id":"first","block_ids":["left","right"]},
                {"window_id":"second","block_ids":["other"]}
            ]
        }))
    }

    async fn select(&mut self, id: &str) -> Result<()> {
        self.calls.push(Call::Select(id.into()));
        Ok(())
    }

    async fn add_layer(
        &mut self,
        id: &str,
        window: &str,
        _: &PlannedFloat<'_>,
    ) -> Result<CreatedLayer> {
        self.calls.push(Call::AddLayer(id.into(), window.into()));
        self.layers += 1;
        if self.layers == 2 {
            match self.fault {
                Fault::RejectSecondLayer | Fault::RejectRollback => {
                    return Err(
                        RequestRejected::local("layer_denied", "Second layer rejected").into(),
                    );
                }
                Fault::LayerDeadline => return std::future::pending().await,
                _ => (),
            }
        }
        Ok(CreatedLayer {
            layer_id: Some(format!("layer-{}", self.layers)),
            block_ids: vec![format!("pane-{}", self.layers)],
        })
    }

    async fn minimize(&mut self, id: &str, layer: &str) -> Result<()> {
        self.calls.push(Call::Minimize(id.into(), layer.into()));
        Ok(())
    }

    async fn focus(&mut self, id: &str, target: FocusTarget) -> Result<()> {
        self.calls.push(Call::Focus(id.into(), target));
        Ok(())
    }

    async fn destroy(&mut self, id: &str) -> Result<()> {
        self.calls.push(Call::Destroy(id.into()));
        if self.fault == Fault::LayerDeadline {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        ensure!(self.fault != Fault::RejectRollback, "Destroy rejected");
        Ok(())
    }

    async fn refresh(&mut self) -> Result<()> {
        self.calls.push(Call::Refresh);
        ensure!(self.fault != Fault::RejectRefresh, "Refresh rejected");
        Ok(())
    }
}

async fn run(
    fault: Fault,
    previous: Option<&str>,
    deadlines: Deadlines,
) -> Result<(Result<String>, Vec<Call>)> {
    let spec = fixture()?;
    let plan = SessionPlan::prepare(&spec, None, &HashSet::new(), true, previous.is_some())?;
    let mut session = FakeSession {
        fault,
        calls: Vec::new(),
        layers: 0,
    };
    let result = plan.execute(&mut session, previous, deadlines).await;
    Ok((result, session.calls))
}

fn through_second_layer() -> Vec<Call> {
    vec![
        Call::Create,
        Call::Select("new".into()),
        Call::AddLayer("new".into(), "first".into()),
        Call::Minimize("new".into(), "layer-1".into()),
        Call::AddLayer("new".into(), "first".into()),
    ]
}

fn attached_rollback_calls() -> Vec<Call> {
    let mut expected = through_second_layer();
    expected.extend([
        Call::Destroy("new".into()),
        Call::Select("previous".into()),
        Call::Refresh,
    ]);
    expected
}

#[tokio::test]
async fn applies_focus_after_adding_and_minimizing_layers() -> Result<()> {
    let (result, calls) = run(Fault::None, Some("previous"), DEADLINES).await?;
    assert_eq!(result?, "new");
    let mut expected = through_second_layer();
    expected.extend([
        Call::Focus("new".into(), FocusTarget::Pane("pane-2".into())),
        Call::Refresh,
    ]);
    assert_eq!(calls, expected);
    Ok(())
}

#[tokio::test]
async fn a_refresh_failure_leaves_the_created_session_in_place() -> Result<()> {
    let (result, calls) = run(Fault::RejectRefresh, Some("previous"), DEADLINES).await?;
    assert!(calls.ends_with(&[
        Call::Focus("new".into(), FocusTarget::Pane("pane-2".into())),
        Call::Refresh,
    ]));
    assert!(!calls.iter().any(|call| matches!(call, Call::Destroy(_))));
    let error = result.expect_err("refresh was rejected");
    assert!(error.to_string().contains("Rex session new was created"));
    assert!(format!("{error:#}").contains("Refresh rejected"));
    Ok(())
}

#[tokio::test]
async fn second_layer_rejection_rolls_back_only_the_new_session_and_restores_selection()
-> Result<()> {
    let (result, calls) = run(Fault::RejectSecondLayer, Some("previous"), DEADLINES).await?;
    assert_eq!(calls, attached_rollback_calls());
    let error = result.expect_err("second layer was rejected");
    assert!(error.rejection().is_some());
    assert!(error.to_string().contains("Second layer rejected"));
    Ok(())
}

#[tokio::test]
async fn failed_rollback_reports_the_created_id_and_still_restores_selection() -> Result<()> {
    let (result, calls) = run(Fault::RejectRollback, Some("previous"), DEADLINES).await?;
    assert_eq!(calls, attached_rollback_calls());
    let error = result.expect_err("rollback was rejected").to_string();
    assert!(error.contains("Could not roll back Rex session new"));
    assert!(error.contains("Destroy rejected"));
    assert!(error.contains("Second layer rejected"));
    Ok(())
}

#[tokio::test]
async fn a_deadline_after_creation_leaves_time_for_cleanup() -> Result<()> {
    let deadlines = Deadlines {
        operation: Duration::from_millis(10),
        cleanup: Duration::from_secs(1),
    };
    let (result, calls) = run(Fault::LayerDeadline, Some("previous"), deadlines).await?;
    assert_eq!(calls, attached_rollback_calls());
    let error = result.expect_err("second layer timed out");
    assert_eq!(error.to_string(), "Timed out while adding a floating layer");
    Ok(())
}

#[tokio::test]
async fn a_lost_create_reply_or_id_requires_checking_server_state_before_retrying() -> Result<()> {
    let deadlines = Deadlines {
        operation: Duration::from_millis(10),
        ..DEADLINES
    };
    for fault in [Fault::LostReply, Fault::MissingId, Fault::CreateDeadline] {
        let (result, calls) = run(fault, None, deadlines).await?;
        assert_eq!(calls, [Call::Create]);
        let error = result.expect_err("creation outcome is unknown");
        assert_eq!(error.to_string(), UNKNOWN_OUTCOME);
    }
    Ok(())
}

#[tokio::test]
async fn setup_connection_handles_a_late_layer_reply_during_rollback() -> Result<()> {
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::UnixStream;
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{Message, protocol::Role},
    };

    let (client, server) = UnixStream::pair()?;
    let mut session = RexLayoutSession::setup(
        WebSocketStream::from_raw_socket(client, Role::Client, None).await,
        crate::connection::revision::MAX,
    );
    let server = tokio::spawn(async move {
        let mut socket = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let mut delayed = None;
        for (index, (method, payload)) in [
            (
                "session.create",
                json!({
                    "session_id":"new",
                    "initial_windows":[{"window_id":"first"},{"window_id":"second"}]
                }),
            ),
            ("session.attach", json!({})),
            ("session.new_layer", json!({"layer_id":"first-layer"})),
            ("session.set_layer_state", json!({})),
            ("session.new_layer", json!({"layer_id":"second-layer"})),
            ("session.destroy", json!({})),
        ]
        .into_iter()
        .enumerate()
        {
            let frame = socket.next().await.context("layout request")??;
            let request: Value = serde_json::from_str(frame.to_text()?)?;
            assert_eq!(request["method"], method);
            if index != 0 {
                assert_eq!(request["payload"]["session_id"], "new");
            }
            let reply = Message::text(
                json!({
                    "type":"response", "id":request["id"], "seq":index, "payload":payload
                })
                .to_string(),
            );
            if index == 4 {
                delayed = Some(reply);
                continue;
            }
            if let Some(late) = delayed.take() {
                socket.send(late).await?;
            }
            socket.send(reply).await?;
        }
        Ok::<_, crate::ApiError>(())
    });
    let spec = fixture()?;
    let plan = SessionPlan::prepare(&spec, None, &HashSet::new(), true, false)?;
    let deadlines = Deadlines {
        operation: Duration::from_millis(100),
        cleanup: Duration::from_secs(1),
    };
    let result = plan.execute(&mut session, None, deadlines).await;
    drop(session);
    server.await??;
    assert_eq!(
        result.expect_err("second layer timed out").to_string(),
        "Timed out while adding a floating layer"
    );
    Ok(())
}

#[tokio::test]
async fn malformed_windows_with_a_known_id_can_be_rolled_back() -> Result<()> {
    let (result, calls) = run(Fault::MissingWindows, None, DEADLINES).await?;
    assert_eq!(
        calls,
        [Call::Create, Call::Destroy("new".into()), Call::Refresh]
    );
    assert!(
        result
            .expect_err("windows are missing")
            .to_string()
            .contains("initial windows")
    );
    Ok(())
}

#[tokio::test]
async fn a_create_rejection_remains_definitive() -> Result<()> {
    let (result, calls) = run(Fault::RejectCreate, None, DEADLINES).await?;
    assert_eq!(calls, [Call::Create]);
    assert!(
        result
            .expect_err("creation was rejected")
            .rejection()
            .is_some()
    );
    Ok(())
}
