use super::*;
use anyhow::Context as _;
use rex_api::audio::{self, AudioFlavor, SessionAudioDevice};
use std::{collections::HashMap, path::Path, process::Stdio};
use tokio::process::Command;

#[derive(Default)]
pub(super) struct DeviceAudio {
    session: String,
    devices: Vec<SessionAudioDevice>,
    error: Option<String>,
    task: Option<gpui::Task<()>>,
    streams: HashMap<String, LocalStream>,
}

struct LocalStream {
    abort: tokio::task::AbortHandle,
    _watch: gpui::Task<()>,
}

impl Drop for LocalStream {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

enum AudioAction {
    Inspect,
    Add(AudioFlavor),
    Remove(String),
}

impl Settings {
    fn can_manage_audio(&self, session: &str, cx: &App) -> bool {
        !self.server.target.read_only
            && cx.global::<Preferences>().flag(options::general::DEVELOPER)
            && self
                .resume_workspace(cx)
                .and_then(|state| state.view.as_ref())
                .is_some_and(|v| v.session_id == session)
    }

    fn audio_request(&mut self, session: String, action: AudioAction, cx: &mut Context<Self>) {
        if !self.can_manage_audio(&session, cx) {
            return;
        }
        if self.server.audio.session != session {
            self.server.audio = DeviceAudio {
                session: session.clone(),
                ..Default::default()
            };
        } else if self.server.audio.task.is_some() {
            return;
        }
        let socket = self.server.target.socket.clone();
        let work = cx.background_spawn(async move {
            crate::workspace::workspace_ui::run_file_task(async {
                let change = match action {
                    AudioAction::Inspect => Ok(()),
                    AudioAction::Add(flavor) => audio::add_device(&socket, &session, flavor).await,
                    AudioAction::Remove(id) => audio::remove_device(&socket, &session, &id).await,
                };
                let devices = audio::session_devices(&socket, &session).await?;
                Ok::<_, rex_api::ApiError>((devices, change.err()))
            })
        });
        self.server.audio.task = Some(cx.spawn(async move |settings, cx| {
            let result = work.await;
            let _ = settings.update(cx, |settings, cx| {
                let audio = &mut settings.server.audio;
                audio.task = None;
                match result {
                    Ok((devices, error)) => {
                        audio
                            .streams
                            .retain(|id, _| devices.iter().any(|d| &d.block_id == id));
                        audio.devices = devices;
                        audio.error = error.map(|e| e.to_string());
                    }
                    Err(error) => {
                        audio.streams.clear();
                        audio.devices.clear();
                        audio.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn toggle_audio(&mut self, id: String, flavor: AudioFlavor, cx: &mut Context<Self>) {
        let audio = &mut self.server.audio;
        if audio.streams.remove(&id).is_some() {
            cx.notify();
            return;
        }
        let session = audio.session.clone();
        if !self.can_manage_audio(&session, cx) {
            return;
        }
        let socket = self.server.target.socket.clone();
        let audio = &mut self.server.audio;
        let runtime = match crate::platform::runtime::shared() {
            Ok(runtime) => runtime,
            Err(error) => {
                audio.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        audio.error = None;
        let block = id.clone();
        let worker =
            runtime.spawn(async move { stream_audio(&socket, &session, &block, flavor).await });
        let abort = worker.abort_handle();
        let key = id.clone();
        let watch = cx.spawn(async move |settings, cx| {
            let result = worker.await;
            let _ = settings.update(cx, |settings, cx| {
                let audio = &mut settings.server.audio;
                audio.streams.remove(&key);
                audio.error = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => Some(format!("{flavor:?} stopped · {error:#}")),
                    Err(error) => Some(error.to_string()),
                };
                cx.notify();
            });
        });
        audio.streams.insert(
            id,
            LocalStream {
                abort,
                _watch: watch,
            },
        );
        cx.notify();
    }

    pub(in crate::settings) fn device_audio_panel(
        &mut self,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        if !cfg!(target_os = "linux") || !prefs.flag(options::general::DEVELOPER) {
            self.server.audio.streams.clear();
            return div();
        }
        let section = Self::section("Device Audio (Experimental)");
        let unavailable = |message| {
            Self::list_group(c).child(
                div()
                    .px(px(14.))
                    .py(px(12.))
                    .text_color(rgb(c.muted))
                    .child(message),
            )
        };
        if self.server.target.read_only {
            self.server.audio.streams.clear();
            return section.child(unavailable(
                "Open a writable Rex session to manage audio devices.",
            ));
        }
        let Some(state) = self.resume_workspace(cx) else {
            self.server.audio.streams.clear();
            return section.child(unavailable(
                "Connect to a Rex session to manage audio devices.",
            ));
        };
        let Some(view) = &state.view else {
            self.server.audio.streams.clear();
            return section.child(unavailable("Open a Rex session to manage audio devices."));
        };
        let session = view.session_id.clone();
        let label = view.label.clone();
        let available = [
            ("Rex Microphone", AudioFlavor::Microphone),
            ("Rex Speaker", AudioFlavor::Speaker),
        ]
        .into_iter()
        .filter(|(_, f)| f.name().is_some_and(|n| state.block_flavors.contains(n)))
        .collect::<Vec<_>>();
        if available.is_empty() {
            self.server.audio.streams.clear();
            return section.child(unavailable("This Rex server does not offer audio devices."));
        }
        if self.server.audio.session != session {
            self.audio_request(session.clone(), AudioAction::Inspect, cx);
        }
        let section=section.child(div().text_color(rgb(c.muted)).child(
            "Use this computer’s microphone or speakers with this session. Closing Settings stops streaming."
        ));
        let audio = &self.server.audio;
        let pending = audio.task.is_some();
        let mut list = Self::list_group(c)
            .child(Self::value_row(
                "Host",
                Self::muted(&self.server.target.name, c),
            ))
            .child(Self::value_row("Session", Self::muted(&label, c)));
        if let Some(error) = &audio.error {
            list = list.child(div().px(px(14.)).child(error.clone()));
        }
        for (name, flavor) in available {
            let mut found = false;
            for device in audio.devices.iter().filter(|d| d.flavor == flavor) {
                found = true;
                let detail = match &device.status {
                    Ok(status) => device_status(status),
                    Err(error) => error.to_string(),
                };
                list = list.child(Self::value_row(name, Self::muted(&detail, c)));
                let active = audio.streams.contains_key(&device.block_id);
                if active || (!pending && device.status.as_ref().is_ok_and(|s| s.ready)) {
                    let id = device.block_id.clone();
                    let label = match (flavor, active) {
                        (AudioFlavor::Microphone, true) => "Stop Sharing Local Microphone",
                        (AudioFlavor::Microphone, false) => {
                            "Share Local Microphone with This Session"
                        }
                        (_, true) => "Stop Local Playback",
                        (_, false) => "Play Session Audio on This Computer",
                    };
                    list = list.child(Self::list_button(
                        format!("stream-audio-{id}"),
                        label,
                        c,
                        cx,
                        move |settings, cx| {
                            settings.toggle_audio(id.clone(), flavor, cx);
                        },
                    ));
                }
                if !pending && !active {
                    let id = device.block_id.clone();
                    let session = session.clone();
                    list = list.child(Self::list_button(
                        format!("remove-audio-{id}"),
                        format!("Remove {name} from This Session"),
                        c,
                        cx,
                        move |settings, cx| {
                            settings.audio_request(
                                session.clone(),
                                AudioAction::Remove(id.clone()),
                                cx,
                            );
                        },
                    ));
                }
            }
            if !found && !pending && audio.error.is_none() {
                let session = session.clone();
                list = list.child(Self::list_button(
                    format!("add-{name}"),
                    format!("Add {name} to This Session"),
                    c,
                    cx,
                    move |settings, cx| {
                        settings.audio_request(session.clone(), AudioAction::Add(flavor), cx);
                    },
                ));
            }
        }
        if pending {
            list = list.child(Self::muted("Checking devices…", c));
        } else {
            list = list.child(Self::list_button(
                "refresh-session-audio",
                "Refresh Device Status",
                c,
                cx,
                move |settings, cx| {
                    settings.audio_request(session.clone(), AudioAction::Inspect, cx);
                },
            ));
        }
        section.child(list)
    }
}

fn device_status(status: &audio::AudioStatus) -> String {
    let mut details = vec![if status.ready { "Ready" } else { "Unavailable" }.to_owned()];
    if status.listening {
        details.push("In use by a recording app".into());
    }
    if status.playing {
        details.push("Receiving playback from an app".into());
    }
    if let Some(source) = &status.source {
        let label = if source.streaming {
            "Streaming"
        } else {
            "Connected"
        };
        details.push(format!("{label} · {}", source.client_id));
    }
    details.extend(status.problems.iter().flatten().map(|p| p.message.clone()));
    details.join(" · ")
}

async fn stream_audio(
    socket: &Path,
    session: &str,
    block: &str,
    flavor: AudioFlavor,
) -> anyhow::Result<()> {
    let (tool, query, rate, channels) = match flavor {
        AudioFlavor::Microphone => (
            "parec",
            "get-default-source",
            "--rate=16000",
            "--channels=1",
        ),
        AudioFlavor::Speaker => ("pacat", "get-default-sink", "--rate=48000", "--channels=2"),
        AudioFlavor::Unknown => anyhow::bail!("Unknown Rex audio device"),
    };
    // Rex can become the default device when the server runs on this computer.
    let default = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Command::new("pactl").arg(query).kill_on_drop(true).output(),
    )
    .await
    .context("Local audio server did not respond")?
    .context("Start pactl (install PulseAudio utilities)")?;
    ensure!(
        default.status.success(),
        "Check local PipeWire or PulseAudio · {}",
        String::from_utf8_lossy(&default.stderr).trim()
    );
    let name = std::str::from_utf8(&default.stdout)?.trim();
    ensure!(
        !name.is_empty()
            && !name.starts_with('@')
            && !name.starts_with("rex_speaker")
            && !name.starts_with("rex_microphone")
            && !name.starts_with("auto_null"),
        "Select a local input or output device in system sound settings"
    );
    let mut command = Command::new(tool);
    command
        .args([
            "--raw",
            "--format=s16le",
            rate,
            channels,
            "--latency-msec=40",
            "--property=node.dont-reconnect=true",
            "--property=node.dont-fallback=true",
            "--device",
            name,
        ])
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if flavor == AudioFlavor::Microphone {
        command.stdin(Stdio::null()).stdout(Stdio::piped());
    } else {
        command
            .arg("--playback")
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("Start {tool} (install PulseAudio utilities)"))?;

    let input = child.stdout.take();
    let output = child.stdin.take();
    let stream = async {
        if let Some(input) = input {
            audio::send_microphone(socket, session, block, input).await?;
        } else {
            let output = output.context("Missing playback input")?;
            audio::receive_speaker(socket, session, block, output).await?;
        }
        Ok(())
    };
    tokio::select! {
        biased;
        status = child.wait_with_output() => {
            let status = status?;
            let detail = String::from_utf8_lossy(&status.stderr);
            anyhow::bail!("{tool} exited ({}) · {}", status.status, detail.trim());
        }
        result = stream => result,
    }
}
