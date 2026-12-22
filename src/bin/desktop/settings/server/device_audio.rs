use super::*;
use rex_api::audio::{self, AudioFlavor, SessionAudioDevice};

#[derive(Default)]
pub(super) struct DeviceAudio {
    session: String,
    devices: Vec<SessionAudioDevice>,
    error: Option<String>,
    task: Option<gpui::Task<()>>,
}

enum AudioAction {
    Inspect,
    Add(AudioFlavor),
    Remove(String),
}

impl Settings {
    fn audio_request(&mut self, session: String, action: AudioAction, cx: &mut Context<Self>) {
        if self.server.target.read_only
            || !cx.global::<Preferences>().flag(options::general::DEVELOPER)
            || self
                .resume_workspace(cx)
                .and_then(|state| state.view.as_ref())
                .is_none_or(|v| v.session_id != session)
        {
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
                        audio.devices = devices;
                        audio.error = error.map(|e| e.to_string());
                    }
                    Err(error) => {
                        audio.devices.clear();
                        audio.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(in crate::settings) fn device_audio_panel(
        &mut self,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        if !cfg!(target_os = "linux") || !prefs.flag(options::general::DEVELOPER) {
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
            return section.child(unavailable(
                "Open a writable Rex session to manage audio devices.",
            ));
        }
        let Some(state) = self.resume_workspace(cx) else {
            return section.child(unavailable(
                "Connect to a Rex session to manage audio devices.",
            ));
        };
        let Some(view) = &state.view else {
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
            return section.child(unavailable("This Rex server does not offer audio devices."));
        }
        if self.server.audio.session != session {
            self.audio_request(session.clone(), AudioAction::Inspect, cx);
        }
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
                if !pending {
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
