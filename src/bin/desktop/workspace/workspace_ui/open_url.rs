//! The client.url.open action used by rex open.
use super::*;
use crate::{
    config::preferences::Change, terminal::preview::Source, workspace::forward_link::ForwardLink,
};
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{PromptLevel, Task};
use rex_api::prompt::PerformRequest;
use rex_api::workspace::action::ActionOrigin;
use serde::Deserialize;
use url::Url;

#[derive(Deserialize)]
struct CallbackForward {
    host: String,
    port: u16,
}

fn parse_url(args: &Value) -> Result<Url> {
    let text = args["url"].as_str().context("Expected a URL")?;
    ensure!(!text.chars().any(char::is_control), "Invalid URL");
    Ok(Url::parse(text)?)
}

fn confirm_open(url: &Url, custom_schemes: &str, trusted: bool) -> Result<bool> {
    match url.scheme() {
        "blob" | "data" | "javascript" => bail!("Unsupported URL scheme"),
        "http" | "https" | "file" => Ok(!trusted),
        _ => match custom_schemes {
            "always" => Ok(!trusted),
            "ask" => Ok(true),
            _ => bail!("Opening links in other apps is disabled"),
        },
    }
}

impl WorkspaceUi {
    pub(super) fn open_requested_url(
        &mut self,
        args: &Value,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending = self
            .connection
            .session
            .commands
            .clone()
            .zip(self.external_call.take());
        let request = pending.as_ref().map(|(_, request)| request);
        // A user-supplied Unix socket can also be an SSH relay. On Linux,
        // verify the server process before treating its files and ports as local.
        let remote_block = self.open_source(request, false).ok().is_some_and(|source| {
            self.connection
                .session
                .state
                .as_ref()
                .and_then(|s| s.session_view(&source.session))
                .is_some_and(|view| {
                    view.windows
                        .iter()
                        .flat_map(|w| &w.layers)
                        .flat_map(|l| &l.blocks)
                        .any(|b| b.block_id == source.block && b.host.is_some())
                })
        });
        let verified_local = !remote_block
            && self.connection.identity.is_local()
            && self
                .connection
                .session
                .state
                .as_ref()
                .is_some_and(|state| state.server.same_account_server_peer);
        let local = verified_local
            || (!remote_block && self.connection.identity.is_local() && !cfg!(target_os = "linux"));
        let trusted = if let Some(request) = request {
            #[cfg(unix)]
            {
                verified_local
                    && super::server_actions::same_user_request(
                        request,
                        rustix::process::geteuid().as_raw(),
                    )
            }
            #[cfg(not(unix))]
            {
                let _ = request;
                false
            }
        } else {
            matches!(origin, ActionOrigin::Key | ActionOrigin::Palette)
        };
        let result = (|| -> Result<Task<Result<()>>> {
            let url = parse_url(args)?;
            let policy = cx.global::<Preferences>().app_link_policy(&url);
            let confirm = confirm_open(&url, policy, trusted)?;
            let remember = trusted && policy == "ask";
            let callback = if local {
                None
            } else {
                args.get("forward")
                    .map(CallbackForward::deserialize)
                    .transpose()?
            };
            let forward = if let Some(callback) = &callback {
                ensure!(
                    matches!(url.scheme(), "http" | "https"),
                    "Invalid sign-in URL"
                );
                Some(ForwardLink::callback(&callback.host, callback.port)?)
            } else if local {
                None
            } else {
                ForwardLink::for_requested_url(&url)
            };
            let source = if url.scheme() == "file" || forward.is_some() {
                Some(self.open_source(request, local)?)
            } else {
                None
            };
            let answer = confirm.then(|| {
                let mut message = format!("{}\n{}", self.connection.identity.name, url);
                if let Some(link) = &forward
                    && link.callback_bind.is_some()
                {
                    message.push_str(&format!("\n\nForward sign-in callback at {}", link.target));
                }
                window.prompt(
                    PromptLevel::Info,
                    "Open this link in another app?",
                    Some(&message),
                    if remember {
                        &["Cancel", "Open", "Always Open"][..]
                    } else {
                        &["Cancel", "Open"][..]
                    },
                    cx,
                )
            });
            let forwards = self.connection.port_forwards.clone();
            Ok(window.spawn(cx, async move |cx| {
                if let Some(answer) = answer {
                    match answer.await {
                        Ok(1) => (),
                        Ok(2) if remember => cx.update(|_, cx| {
                            cx.global::<Preferences>().set(Change::TrustedLink {
                                url: url.to_string(),
                                allow: true,
                            })
                        })??,
                        _ => bail!("Opening the link was cancelled"),
                    }
                }
                if let Some(source) = source {
                    if let Some(link) = forward {
                        let forwarded_url = cx
                            .update(|_, cx| {
                                forwards.update(cx, |forwards, cx| {
                                    forwards.link_url(source.session, source.block, link, cx)
                                })
                            })?
                            .await?;
                        let opened = if callback.is_some() {
                            url.as_str()
                        } else {
                            &forwarded_url
                        };
                        cx.update(|_, cx| cx.open_url(opened))?;
                    } else {
                        cx.update(|window, cx| {
                            crate::terminal::preview::open_requested_file(source, &url, window, cx)
                        })?
                        .await?;
                    }
                } else {
                    cx.update(|_, cx| cx.open_url(url.as_str()))?;
                }
                Ok(())
            }))
        })();
        let host = self.connection.identity.id;
        cx.spawn(async move |view, cx| {
            let outcome = match result {
                Ok(task) => task.await,
                Err(error) => Err(error),
            };
            super::host_actions::reply(pending, &outcome, Value::Null);
            if let Err(error) = outcome {
                let _ = view.update(cx, |ui, cx| {
                    if let Some(connection) = ui.host_connection_mut(host) {
                        connection.session.notice = Some(format!("{error:#}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn open_source(&self, request: Option<&PerformRequest>, local: bool) -> Result<Source> {
        let state = self
            .connection
            .session
            .state
            .as_ref()
            .context("Wait for the terminal to connect")?;
        let requested_session = request.and_then(|request| request.session_id.as_deref());
        let view = match requested_session {
            Some(id) => state.session_view(id),
            None => state.view.as_ref(),
        }
        .context("Open a Rex session to handle this URL")?;
        let block = request
            .and_then(|request| request.block_id.as_deref())
            .or_else(|| {
                view.windows
                    .iter()
                    .find(|window| Some(&window.window_id) == view.active_window_id.as_ref())
                    .and_then(|window| window.focused_block_id.as_deref())
            })
            .context("Choose a terminal to handle this URL")?;
        ensure!(
            view.windows
                .iter()
                .flat_map(|window| &window.layers)
                .flat_map(|layer| &layer.blocks)
                .any(|pane| pane.block_id == block
                    && pane.creator_name == "com.superlogical.terminal"),
            "The requested terminal is unavailable"
        );
        Ok(Source {
            socket: self.connection.identity.socket.clone(),
            session: view.session_id.clone(),
            block: block.to_owned(),
            host: self.connection.identity.canonical_key.clone(),
            local,
            read_only: self.connection.identity.read_only,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rex_open_respects_the_scheme_policy_and_requester() {
        for scheme in [
            "javascript:alert(1)",
            "data:text/plain,abc",
            "blob:https://example.org/test",
        ] {
            assert!(confirm_open(&Url::parse(scheme).unwrap(), "always", true).is_err());
        }
        let url = Url::parse("https://example.org/").unwrap();
        assert!(confirm_open(&url, "never", false).unwrap());
        assert!(!confirm_open(&url, "never", true).unwrap());
        let custom = Url::parse("mailto:user@example.org").unwrap();
        assert!(confirm_open(&custom, "ask", true).unwrap());
        assert!(confirm_open(&custom, "always", false).unwrap());
        assert!(confirm_open(&custom, "never", true).is_err());
        for invalid in [
            json!({}),
            json!({"url":"/a/file"}),
            json!({"url":"https://host/\npath"}),
        ] {
            assert!(parse_url(&invalid).is_err());
        }
    }
}
