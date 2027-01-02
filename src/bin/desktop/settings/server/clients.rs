use super::*;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Clients {
    list: Vec<Value>,
    inspected: Option<Inspection>,
    message: Option<String>,
    task: Option<gpui::Task<()>>,
}

struct Inspection {
    id: String,
    actions: Vec<Value>,
    search: gpui::Entity<OptionField>,
    arguments: gpui::Entity<OptionField>,
}

fn perform_request(id: &str, actions: &[Value], name: &str, text: &str) -> Result<Value> {
    ensure!(
        !id.is_empty() && !name.is_empty() && actions.iter().any(|a| a["name"] == name),
        "Select an advertised action"
    );
    let args: Value = serde_json::from_str(text).context("Enter action arguments as JSON")?;
    ensure!(args.is_object(), "Arguments must be a JSON object");
    Ok(json!({"client_id":id, "action":name, "args":args, "timeout_ms":4000}))
}

fn inspect_reply(id: &str, mut reply: Value) -> Result<Vec<Value>> {
    ensure!(
        reply["client"]["client_id"] == id,
        "The client changed. Refresh the list."
    );
    ensure!(
        reply["client"]["connection_state"] != "lost",
        "Client is reconnecting"
    );
    Ok(reply["actions"]
        .as_array_mut()
        .map(std::mem::take)
        .unwrap_or_default())
}

fn client_name(client: &Value) -> &str {
    let info = &client["info"];
    info["label"]
        .as_str()
        .filter(|label| !label.is_empty())
        .or_else(|| info["name"].as_str())
        .unwrap_or("App")
}

impl Settings {
    fn request_clients(&mut self, method: &'static str, args: Value, cx: &mut Context<Self>) {
        let state = &mut self.server.clients;
        if state.task.is_some() || (method == "client.perform" && self.server.target.read_only) {
            return;
        }
        state.message = None;
        if method != "client.perform" {
            state.inspected = None;
        }
        if method == "client.list" {
            state.list.clear();
        }
        let id = args["client_id"].as_str().unwrap_or_default().to_owned();
        let socket = self.server.target.socket.clone();
        let work = cx.background_spawn(async move {
            crate::workspace::workspace_ui::run_file_task(rex_api::raw::call_api(
                &socket, "rexorz", method, None, args,
            ))
        });
        state.task = Some(cx.spawn(async move |view, cx| {
            let reply = work.await;
            let _ = view.update(cx, |view, cx| {
                let state = &mut view.server.clients;
                state.task = None;
                match reply {
                    Err(error) => state.message = Some(format!("{error:#}")),
                    Ok(mut reply) if method == "client.list" => {
                        state.list = reply["clients"]
                            .as_array_mut()
                            .map(std::mem::take)
                            .unwrap_or_default();
                        if state.list.is_empty() {
                            state.message = Some("No app clients connected".to_owned());
                        }
                    }
                    Ok(reply) if method == "client.inspect" => match inspect_reply(&id, reply) {
                        Ok(actions) => {
                            let search = cx.new(|cx| OptionField::text(String::new(), cx));
                            let arguments = cx.new(|cx| OptionField::text("{}".to_owned(), cx));
                            let input = arguments.clone();
                            let mut previous = String::new();
                            cx.observe(&search, move |view, search, cx| {
                                let query = search.read(cx).value();
                                if previous == query {
                                    return;
                                }
                                previous = query.to_owned();
                                view.server.clients.message = None;
                                input.update(cx, |field, cx| field.set_value("{}".to_owned(), cx));
                                cx.notify();
                            })
                            .detach();
                            state.inspected = Some(Inspection {
                                id,
                                actions,
                                search,
                                arguments,
                            });
                        }
                        Err(error) => state.message = Some(error.to_string()),
                    },
                    Ok(reply) if reply["performed_by"] != id => {
                        state.message = Some("Rex did not confirm the target client".to_owned());
                    }
                    Ok(reply) => {
                        state.message = Some(match reply.get("result") {
                            Some(result) => format!("Result · {result}"),
                            None => "Action completed".to_owned(),
                        })
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn run_client_action(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        let Some(info) = &self.server.clients.inspected else {
            return;
        };
        if self.server.target.read_only
            || self.server.clients.task.is_some()
            || info.id != id
            || info.search.read(cx).value().trim() != name
            || self
                .resume_workspace(cx)
                .is_none_or(|state| state.client_id.as_deref() == Some(id))
        {
            return;
        }
        match perform_request(id, &info.actions, name, info.arguments.read(cx).value()) {
            Ok(args) => self.request_clients("client.perform", args, cx),
            Err(error) => {
                self.server.clients.message = Some(format!("{error:#}"));
                cx.notify();
            }
        }
    }

    pub(in crate::settings) fn connected_clients(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        let state = &self.server.clients;
        let mut rows = Self::list_group(c).child(Self::list_button(
            "list-connected-clients",
            format!("List App Clients on {}", self.server.target.name),
            c,
            cx,
            |view, cx| view.request_clients("client.list", json!({"kinds":["app"]}), cx),
        ));
        for client in &state.list {
            let Some(id) = client["client_id"].as_str().map(str::to_owned) else {
                continue;
            };
            let label = client_name(client);
            let status = if client["connection_state"] == "lost" {
                "Reconnecting"
            } else {
                "Inspect"
            };
            let platform = client["info"]["platform"]
                .as_str()
                .unwrap_or("unknown platform");
            let summary = div()
                .w_full()
                .min_w_0()
                .py(px(6.))
                .child(
                    div()
                        .truncate()
                        .child(format!("{status} {label} · {platform}")),
                )
                .child(div().truncate().text_color(rgb(c.muted)).child(id.clone()));
            rows = rows.child(Self::list_button(
                format!("inspect-{id}"),
                summary,
                c,
                cx,
                move |view, cx| view.request_clients("client.inspect", json!({"client_id":id}), cx),
            ));
        }
        if let Some(info) = &state.inspected {
            let id = info.id.clone();
            rows = rows.child(
                div()
                    .p(px(12.))
                    .child(format!("{} actions · {id}", info.actions.len())),
            );
            if !info.actions.is_empty() {
                let query = info.search.read(cx).value().trim().to_owned();
                rows = rows.child(
                    div()
                        .p(px(12.))
                        .child("Filter by action name or title")
                        .child(info.search.clone()),
                );
                if let Some(action) = info.actions.iter().find(|a| a["name"] == query) {
                    if let Some(schema) = action.get("args") {
                        rows = rows.child(
                            div()
                                .p(px(12.))
                                .child(format!("Accepted arguments · {schema}")),
                        );
                    }
                    let disabled = if self.server.target.read_only {
                        Some("Read-only connection")
                    } else if self
                        .resume_workspace(cx)
                        .is_none_or(|state| state.client_id.as_deref() == Some(id.as_str()))
                    {
                        Some("Select another connected client to run an action")
                    } else {
                        None
                    };
                    if let Some(reason) = disabled {
                        rows = rows.child(div().p(px(12.)).child(reason));
                    } else if state.task.is_none() {
                        rows = rows
                            .child(
                                div()
                                    .p(px(12.))
                                    .child("Arguments (JSON)")
                                    .child(info.arguments.clone()),
                            )
                            .child(Self::list_button(
                                "perform-client-action",
                                format!("Run {query}"),
                                c,
                                cx,
                                move |view, cx| view.run_client_action(&id, &query, cx),
                            ));
                    }
                } else {
                    let filter = query.to_lowercase();
                    let matches = info
                        .actions
                        .iter()
                        .filter_map(|action| {
                            let name = action["name"].as_str()?;
                            let title = action["title"].as_str().unwrap_or(name);
                            (name.to_lowercase().contains(&filter)
                                || title.to_lowercase().contains(&filter))
                            .then_some((name, title))
                        })
                        .collect::<Vec<_>>();
                    rows = rows.child(Self::status_row(
                        "Matching actions",
                        format!("Showing {} of {}", matches.len().min(8), matches.len()),
                        c,
                    ));
                    for (name, title) in matches.into_iter().take(8) {
                        let name = name.to_owned();
                        let search = info.search.clone();
                        rows = rows.child(Self::list_button(
                            format!("select-{name}"),
                            format!("{title} · {name}"),
                            c,
                            cx,
                            move |_, cx| {
                                search.update(cx, |field, cx| field.set_value(name.clone(), cx));
                            },
                        ));
                    }
                }
            }
        }
        if state.task.is_some() {
            rows = rows.child(div().p(px(12.)).child("Waiting for Rex…"));
        } else if let Some(message) = &state.message {
            rows = rows.child(div().p(px(12.)).child(message.clone()));
        }
        Self::section("Connected Clients").child(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspection_requires_the_requested_connected_client() {
        for (id, state) in [("other", "connected"), ("one", "lost")] {
            let reply = json!({"client":{"client_id":id, "connection_state":state}});
            assert!(inspect_reply("one", reply).is_err());
        }
        let reply = json!({"client":{"client_id":"one"},"actions":null});
        assert!(inspect_reply("one", reply).unwrap().is_empty());
    }

    #[test]
    fn client_perform_requires_an_advertised_action_and_object_arguments() {
        let actions = [json!({"name":"pane.split"})];
        for bad in ["", "1", "[]", "null", "invalid"] {
            assert!(perform_request("one", &actions, "pane.split", bad).is_err());
        }
        assert!(perform_request("one", &actions, "pane.close", "{}").is_err());
        assert!(perform_request("one", &[], "pane.split", "{}").is_err());
    }

    #[tokio::test]
    async fn inspect_and_perform_use_the_selected_id_even_with_duplicate_labels() -> Result<()> {
        use crate::workspace::workspace_worker::test_server::Server;
        use rex_api::{
            raw::call_api,
            workspace::{
                Workspace,
                keymap::{ActionDecl, KeymapRequest},
            },
        };
        let server = Server::start()?;
        let mut target = Workspace::open(&server.socket, None).await?;
        let mut other = Workspace::open(&server.socket, None).await?;
        for client in [&mut target, &mut other] {
            client.set_client_label("studio").await?;
            client
                .configure_keys(KeymapRequest {
                    actions: vec![ActionDecl::client("pane.zoom", "Zoom")],
                    ..Default::default()
                })
                .await?;
        }
        let (responder, mut requests) = target.enable_perform()?;
        let id = target
            .state()
            .client_id
            .as_deref()
            .context("missing client ID")?;
        let clients = call_api(
            &server.socket,
            "rexorz",
            "client.list",
            None,
            json!({"kinds":["app"]}),
        )
        .await?;
        assert_eq!(
            clients["clients"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| client_name(c) == "studio")
                .count(),
            2
        );
        let reply = call_api(
            &server.socket,
            "rexorz",
            "client.inspect",
            None,
            json!({"client_id": id}),
        )
        .await?;
        let actions = inspect_reply(id, reply)?;
        let payload = perform_request(id, &actions, "pane.zoom", "{}")?;
        let send = call_api(&server.socket, "rexorz", "client.perform", None, payload);
        let receive = async {
            let request = requests.recv().await.context("no client request")?;
            assert_eq!(request.action, "pane.zoom");
            responder.performed(request.call_id, Ok(json!({"accepted":true})))?;
            Ok::<_, anyhow::Error>(())
        };
        let (reply, _) = tokio::try_join!(async { Ok::<_, anyhow::Error>(send.await?) }, receive)?;
        assert_eq!(reply["performed_by"], id);
        assert_eq!(reply["result"]["accepted"], true);
        Ok(())
    }
}
