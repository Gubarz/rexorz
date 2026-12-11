use crate::connection::{
    RequestRejected, close_socket, control_socket_with_revision, request_with_events, revision,
};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, time::Duration};

#[derive(Clone, Debug, PartialEq)]
pub struct ScriptHost {
    pub label: String,
    pub socket: PathBuf,
}

struct Route {
    action: String,
    socket: PathBuf,
}

#[derive(Default)]
pub(super) struct Routes(HashMap<String, Route>);

impl Routes {
    pub(super) fn advertise(&mut self, action: &str, hosts: Vec<ScriptHost>, payload: &mut Value) {
        if hosts.is_empty() {
            return;
        }
        let servers: Vec<_> = hosts
            .into_iter()
            .map(|host| {
                let id = uuid::Uuid::new_v4().to_string();
                self.0.insert(
                    id.clone(),
                    Route {
                        action: action.to_owned(),
                        socket: host.socket,
                    },
                );
                json!({"name": host.label, "id": id})
            })
            .collect();
        payload["servers"] = json!(servers);
    }

    pub(super) fn end(&mut self, action: &str) {
        self.0.retain(|_, route| route.action != action);
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    pub(super) fn call(&self, payload: &Value, pending: usize) -> Result<Call, Value> {
        let id = payload["call_id"].as_str().unwrap_or_default();
        let route = payload["server"].as_str().unwrap_or_default();
        let target = self.0.get(route).ok_or_else(|| {
            failure(
                id,
                "not_found",
                "The action has no route to that Rex server",
            )
        })?;
        if pending >= 8 {
            return Err(failure(id, "busy", "Too many cross-server calls"));
        }
        let method = payload["method"]
            .as_str()
            .filter(|method| !method.is_empty())
            .ok_or_else(|| failure(id, "bad_request", "The cross-server method is missing"))?;
        Ok(Call {
            id: id.to_owned(),
            route: route.to_owned(),
            socket: target.socket.clone(),
            method: method.to_owned(),
            args: payload.get("args").cloned().unwrap_or_else(|| json!({})),
        })
    }
}

pub(super) struct Call {
    id: String,
    route: String,
    socket: PathBuf,
    method: String,
    args: Value,
}

impl Call {
    pub(super) async fn run(self) -> (String, String, Value) {
        let outcome = tokio::time::timeout(Duration::from_secs(8), async {
            // Use an independent RPC connection so a call cannot get stuck behind
            // the destination window's ordered terminal or Lua requests.
            let mut args = self.args;
            let (mut socket, revision) =
                control_socket_with_revision(&self.socket, "cli", "rexorz").await?;
            revision::prepare(revision, &self.method, &mut args)?;
            if args["session_id"].as_str().is_some() && self.method != "session.attach" {
                // Grant RPC scope without joining the destination session as a viewer.
                request_with_events(
                    &mut socket,
                    "1",
                    "session.attach_all",
                    json!({"event_scope": "session"}),
                    |_| {},
                )
                .await?;
            }
            let reply = request_with_events(&mut socket, "2", &self.method, args, |_| {}).await;
            let _ = close_socket(&mut socket).await;
            reply
        })
        .await;
        let reply = match outcome {
            Ok(Ok((_, result))) => json!({"call_id": self.id, "result": result}),
            Ok(Err(error)) => match error.downcast_ref::<RequestRejected>() {
                Some(rejected) => failure(
                    &self.id,
                    rejected.code().unwrap_or("internal"),
                    rejected
                        .message()
                        .unwrap_or("The destination Rex server rejected the call"),
                ),
                None => failure(
                    &self.id,
                    "internal",
                    "Could not call the destination Rex server",
                ),
            },
            Err(_) => failure(&self.id, "timeout", "The destination Rex server timed out"),
        };
        (self.id, self.route, reply)
    }
}

fn failure(id: &str, code: &str, message: &str) -> Value {
    json!({"call_id": id, "error": {"code": code, "message": message}})
}
