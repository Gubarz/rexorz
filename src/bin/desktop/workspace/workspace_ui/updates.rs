//! Linux publisher configuration is local. Client actions can select a channel
//! and automation level, but cannot change its trust root or installation path.
mod feed;
mod store;
#[cfg(test)]
mod tests;

use super::*;
use anyhow::{Context as _, Result};
use gpui::{App, Global, PromptLevel};
use rex_commands::Builtin;
use std::time::{Duration, Instant};
use store::Location;

fn interval(cx: &App) -> Option<Duration> {
    let choice = cx
        .global::<Preferences>()
        .text(crate::settings::options::general::CHECK_INTERVAL);
    let hours = match choice {
        "hourly" => 1,
        "weekly" => 168,
        "manual" => return None,
        _ => 24,
    };
    Some(Duration::from_secs(hours * 3600))
}

fn metered() -> bool {
    crate::platform::runtime::shared()
        .ok()
        .and_then(|runtime| {
            runtime.block_on(async {
                let bus = zbus::Connection::system().await.ok()?;
                let proxy = zbus::Proxy::new(
                    &bus,
                    "org.freedesktop.NetworkManager",
                    "/org/freedesktop/NetworkManager",
                    "org.freedesktop.NetworkManager",
                )
                .await
                .ok()?;
                proxy.get_property::<u32>("Metered").await.ok()
            })
        })
        .is_some_and(|value| matches!(value, 1 | 3))
}
const LEVELS: [&str; 3] = ["notify", "download", "install"];
const CHANNELS: [&str; 2] = ["preview", "snapshot"];

pub(crate) fn update_schema(command: Builtin) -> Option<Value> {
    let (field, allowed) = match command {
        Builtin::UpdateSetAutomation => ("level", LEVELS.as_slice()),
        Builtin::UpdateSetChannel => ("channel", CHANNELS.as_slice()),
        _ => return None,
    };
    Some(
        json!({"type":"object","properties":{(field):{"type":"string","enum":allowed}},
        "required":[field],"additionalProperties":false}),
    )
}

pub(crate) struct Updater {
    busy: bool,
    deferred: bool,
    next_check: Option<Instant>,
    interval: Option<Duration>,
    status: Value,
    error: Option<String>,
    wake: std::sync::Arc<tokio::sync::Notify>,
}
impl Global for Updater {}

pub(crate) struct CheckStatus {
    pub busy: bool,
    pub text: String,
    pub error: Option<String>,
}

impl CheckStatus {
    pub fn button_label(&self) -> &'static str {
        if self.busy {
            "Checking…"
        } else {
            "Check for Updates"
        }
    }
}

pub(crate) fn check_status(cx: &App) -> CheckStatus {
    let Some(state) = cx.try_global::<Updater>() else {
        return CheckStatus {
            busy: false,
            text: "No update feed configured".into(),
            error: None,
        };
    };
    let status = &state.status;
    let text = match status["phase"].as_str() {
        Some("checking") => "Checking the signed update feed".into(),
        Some("installing") => "Installing update".into(),
        Some("failed") => "Update check failed".into(),
        Some("not_configured") => "No update feed configured".into(),
        Some("up_to_date") => "Up to date".into(),
        Some("waiting_for_idle") => "Update ready to install when idle".into(),
        _ => status["update"]["version"].as_str().map_or_else(
            || "Ready to check".into(),
            |version| format!("{version} is available"),
        ),
    };
    CheckStatus {
        busy: state.busy,
        text,
        error: if state.busy {
            None
        } else {
            state.error.clone()
        },
    }
}

pub(crate) fn check_now(cx: &mut App) {
    dispatch("check", Value::Null, None, None, cx);
}

pub(super) fn accept_title(cx: &App) -> Option<String> {
    let status = &cx.try_global::<Updater>()?.status;
    let version = status["update"]["version"].as_str()?;
    Some(format!("Install Rexorz {version}"))
}

pub(crate) fn keep_alive(cx: &App) -> bool {
    cx.try_global::<Updater>()
        .is_some_and(|s| s.busy || s.deferred)
}

fn unconfigured() -> Value {
    json!({"configured":false,"current":rex_client::BUILD_VERSION,"channel":"preview",
        "automation":"notify","feed_url":null,"automatic_checks":false,"automatic_downloads":false,
        "phase":"not_configured","update":null,"last_check":null,"update_downloaded":false,"install_requested":false})
}

pub(crate) fn start(cx: &mut App) {
    let wake = std::sync::Arc::new(tokio::sync::Notify::new());
    cx.set_global(Updater {
        busy: false,
        deferred: false,
        next_check: Some(Instant::now()),
        interval: interval(cx),
        status: unconfigured(),
        error: None,
        wake: wake.clone(),
    });
    cx.observe_global::<Preferences>(|cx| {
        let current = interval(cx);
        let state = cx.global_mut::<Updater>();
        if state.interval != current {
            state.interval = current;
            state.next_check = Some(Instant::now());
            state.wake.notify_one();
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(delay) = cx.update(|cx| {
            let state = cx.global::<Updater>();
            if state.busy {
                return None;
            }
            if state.deferred {
                if cx.windows().iter().all(|window| {
                    window
                        .update(cx, |_, window, _| window.is_out_of_sight())
                        .unwrap_or(false)
                }) {
                    dispatch("idle", Value::Null, None, None, cx);
                    return None;
                }
                return Some(Duration::from_millis(500));
            }
            let now = Instant::now();
            let next = state.next_check?;
            if now >= next {
                let state = cx.global_mut::<Updater>();
                state.next_check = state.interval.map(|d| now + d);
                dispatch("background", Value::Null, None, None, cx);
                return None;
            }
            Some(next - now)
        }) {
            match delay {
                Some(delay) => tokio::select! {
                    _ = wake.notified() => (),
                    _ = cx.background_executor().timer(delay) => (),
                },
                None => wake.notified().await,
            }
        }
    })
    .detach();
}

type Reply = (WorkspaceCommands, String);

fn run(action: &str, args: &Value, interval: Option<Duration>) -> Result<Value> {
    let location = Location::detect()?;
    if !location.config.exists() && matches!(action, "status" | "background") {
        return Ok(unconfigured());
    }
    let mut store = location.open()?;
    match action {
        "status" => (),
        "check" => store.check()?,
        "background" => {
            // Honour an already staged offline install across application restarts.
            let status = store.status()?;
            let last = status["last_check"].as_u64().unwrap_or_default();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            if !status["install_requested"].as_bool().unwrap_or(false)
                && interval.is_some_and(|d| now.saturating_sub(last) >= d.as_secs())
            {
                store.background(metered())?;
            }
        }
        "set_channel" => store.configure(
            "channel",
            args["channel"].as_str().context("Missing channel")?,
            false,
        )?,
        "set_automation" => store.configure(
            "automation",
            args["level"].as_str().context("Missing automation level")?,
            metered(),
        )?,
        "accept_when_idle" => store.defer()?,
        "install" | "accept" | "idle" => {
            return store.install(&std::env::args_os().skip(1).collect::<Vec<_>>());
        }
        _ => anyhow::bail!("Unknown update action"),
    }
    let mut status = store.status()?;
    status["automatic_checks"] = json!(interval.is_some());
    Ok(status)
}

fn dispatch(
    action: &str,
    args: Value,
    reply: Option<Reply>,
    source: Option<gpui::WeakEntity<WorkspaceUi>>,
    cx: &mut App,
) {
    let updater = cx.try_global::<Updater>();
    if updater.is_none_or(|state| state.busy) {
        if let Some((commands, call)) = reply {
            let _ = if action == "status" {
                let status = updater.map_or_else(unconfigured, |state| state.status.clone());
                commands.reply_perform(call, Ok(status))
            } else {
                commands.reply_perform(
                    call,
                    Err(("update_in_progress", "An update operation is in progress")),
                )
            };
        }
        return;
    }
    let state = cx.global_mut::<Updater>();
    state.busy = true;
    state.wake.notify_one();
    if let Some(phase) = match action {
        "check" | "background" => Some("checking"),
        "install" | "accept" | "idle" => Some("installing"),
        "accept_when_idle" => Some("preparing"),
        _ => None,
    } {
        state.status["phase"] = json!(phase);
    }
    let action = action.to_owned();
    let interval = interval(cx);
    cx.spawn(async move |cx| {
        let command = action.clone();
        let result = cx
            .background_executor()
            .spawn(async move { run(&command, &args, interval) })
            .await;
        let relaunch = result.as_ref().is_ok_and(|v| v["phase"] == "relaunching");
        let missing_config =
            result.is_err() && Location::detect().is_ok_and(|p| !p.config.exists());
        if let Some((commands, call)) = &reply {
            let _ = match &result {
                Ok(value) => commands.reply_perform(call.clone(), Ok(value.clone())),
                Err(e) => {
                    let message = format!("{e:#}");
                    let code = if missing_config {
                        "update_not_configured"
                    } else {
                        "update_failed"
                    };
                    commands.reply_perform(call.clone(), Err((code, &message)))
                }
            };
            if relaunch {
                let _ = commands.flush_replies().await;
            }
        }
        let _ = cx.update(|cx| {
            let state = cx.global_mut::<Updater>();
            state.busy = false;
            state.wake.notify_one();
            state.error = result
                .as_ref()
                .err()
                .filter(|_| !missing_config)
                .map(|e| format!("{e:#}"));
            match &result {
                Ok(status) => {
                    state.deferred = status["install_requested"] == true;
                    state.status = status.clone();
                }
                Err(_) if missing_config => {
                    state.deferred = false;
                    state.status = unconfigured();
                }
                Err(_) if matches!(action.as_str(), "install" | "accept" | "idle") => {
                    state.deferred = false;
                    state.status["phase"] = json!("failed");
                }
                Err(_) => state.status["phase"] = json!("failed"),
            }
            let notice = match &result {
                Err(e) if reply.is_none() && action != "background" && action != "check" => {
                    Some(format!("Linux update: {e:#}"))
                }
                Ok(s) if action == "background" => s["update"]["version"].as_str().map(|v| {
                    format!(
                        "Rexorz {v} is available. Open Install Update from the command palette."
                    )
                }),
                Ok(s) if reply.is_none() && action != "check" => Some(format!(
                    "Linux update: {} ({})",
                    s["phase"].as_str().unwrap_or("idle"),
                    s["current"].as_str().unwrap_or(rex_client::BUILD_VERSION)
                )),
                _ => None,
            };
            if let Some(message) = notice {
                if let Some(source) = source {
                    let _ = source.update(cx, |ui, cx| ui.connection_notice(Some(message), cx));
                } else {
                    for window in cx
                        .windows()
                        .into_iter()
                        .filter_map(|w| w.downcast::<WorkspaceUi>())
                    {
                        let _ = window.update(cx, |ui, _, cx| {
                            ui.connection_notice(Some(message.clone()), cx)
                        });
                    }
                }
            }
        });
        while let Ok(Some(jobs)) = cx.update(|cx| {
            if !relaunch
                && (!cx.windows().is_empty()
                    || keep_alive(cx)
                    || crate::platform::desktop_presence::keep_alive(cx))
            {
                return None;
            }
            let jobs = crate::workspace::forwards::ForwardCleanup::pending(cx);
            if jobs.is_empty() {
                cx.quit();
                None
            } else {
                Some(jobs)
            }
        }) {
            futures_util::future::join_all(jobs).await;
        }
    })
    .detach();
}

impl WorkspaceUi {
    pub(super) fn perform_update(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(name) = action.strip_prefix("client.update.") else {
            return false;
        };
        let reply = self.external_call.take().and_then(|r| {
            self.connection
                .session
                .commands
                .clone()
                .map(|c| (c, r.call_id))
        });
        let field = match name {
            "set_channel" => Some(("channel", CHANNELS.as_slice())),
            "set_automation" => Some(("level", LEVELS.as_slice())),
            _ => None,
        };
        if let Some((field, options)) = field
            && args.get(field).is_none()
            && reply.is_none()
        {
            let title = if field == "channel" {
                "Set Update Channel"
            } else {
                "Set Update Automation"
            };
            let mut answers = options.to_vec();
            answers.push("Cancel");
            let selection = window.prompt(PromptLevel::Info, title, None, &answers, cx);
            let name = name.to_owned();
            let entity = cx.weak_entity();
            cx.spawn(async move |_, cx| {
                if let Ok(index) = selection.await
                    && let Some(value) = options.get(index)
                {
                    let _ = cx.update(|cx| {
                        dispatch(&name, json!({(field):value}), None, Some(entity), cx)
                    });
                }
            })
            .detach();
            return true;
        }
        dispatch(name, args.clone(), reply, Some(cx.weak_entity()), cx);
        true
    }
}
