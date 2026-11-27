use super::*;
use rex_client::server_install::releases::{self, Channel, Installation, Release};

#[derive(Default)]
pub(super) struct ServerReleases {
    installation: Option<Result<Installation, String>>,
    catalog: Option<(Channel, Catalog)>,
    catalog_task: Option<gpui::Task<()>>,
    task: Option<gpui::Task<()>>,
}

enum Catalog {
    Loading,
    Ready(Vec<Release>),
    Failed(String),
}

impl ServerReleases {
    fn catalog(&self, channel: Channel) -> Option<&Catalog> {
        let (listed, catalog) = self.catalog.as_ref()?;
        (*listed == channel).then_some(catalog)
    }
}

#[derive(Clone)]
pub(super) enum ServerReleaseControl {
    RetryCatalog,
    Install(Release),
    Activate,
    Refresh,
    #[cfg(windows)]
    InstallInstructions,
    #[cfg(windows)]
    StartExternal,
}

enum Outcome {
    Installation(Installation),
    Activated {
        installation: Result<Installation, String>,
        error: Option<String>,
    },
}

fn activate(socket: &std::path::Path, pid: Option<u64>, candidate: &std::path::Path) -> Outcome {
    let error = releases::activate(socket, pid, candidate)
        .err()
        .map(|error| format!("{error:#}"));
    Outcome::Activated {
        installation: releases::installation().map_err(|error| format!("{error:#}")),
        error,
    }
}

impl Settings {
    fn server_release_work(
        &mut self,
        work: impl FnOnce() -> Result<Outcome> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.server.target.personal || self.server.releases.task.is_some() {
            return;
        }
        self.error = None;
        let task = cx.background_spawn(async move { work() });
        let socket = self.server.target.socket.clone();
        self.server.releases.task = Some(cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if view.server.target.socket != socket {
                    return;
                }
                view.server.releases.task = None;
                match result {
                    Ok(Outcome::Installation(installation)) => {
                        view.server.releases.installation = Some(Ok(installation));
                    }
                    Ok(Outcome::Activated {
                        installation,
                        error,
                    }) => {
                        view.server.releases.installation = Some(installation);
                        view.refresh_server(cx);
                        view.error = error;
                    }
                    Err(error) if view.server.releases.installation.is_none() => {
                        view.server.releases.installation = Some(Err(format!("{error:#}")));
                    }
                    Err(error) if view.page == Page::ServerVersions => {
                        view.error = Some(format!("{error:#}"));
                    }
                    Err(_) => {}
                }
                view.sync_server_release_catalog(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn inspect_server_installation(&mut self, cx: &mut Context<Self>) {
        self.server.releases.catalog_task = None;
        self.server.releases.catalog = None;
        self.server_release_work(|| releases::installation().map(Outcome::Installation), cx);
        self.refresh_server(cx);
    }

    pub(super) fn can_choose_server_release_channel(&self) -> bool {
        cfg!(target_os = "linux")
            && self.server.target.personal
            && matches!(
                &self.server.releases.installation,
                Some(Ok(Installation::Missing | Installation::Managed { .. }))
            )
    }

    pub(super) fn sync_server_release_catalog(&mut self, cx: &mut Context<Self>) {
        let channel = cx.global::<Preferences>().server_release_channel;
        if self.page != Page::ServerVersions
            || !self.can_choose_server_release_channel()
            || self.server.releases.catalog(channel).is_some()
        {
            return;
        }
        let socket = self.server.target.socket.clone();
        self.server.releases.catalog = Some((channel, Catalog::Loading));
        let work = cx.background_spawn(async move { releases::catalog(channel) });
        self.server.releases.catalog_task = Some(cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |view, cx| {
                if view.server.target.socket != socket
                    || !matches!(
                        view.server.releases.catalog(channel),
                        Some(Catalog::Loading)
                    )
                {
                    return;
                }
                view.server.releases.catalog_task = None;
                let catalog = match result {
                    Ok(releases) => Catalog::Ready(releases),
                    Err(error) => Catalog::Failed(format!("{error:#}")),
                };
                view.server.releases.catalog = Some((channel, catalog));
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn server_release_control(
        &mut self,
        control: ServerReleaseControl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.server.target.personal || self.server.releases.task.is_some() {
            return;
        }
        match control {
            ServerReleaseControl::RetryCatalog => {
                self.server.releases.catalog = None;
                self.sync_server_release_catalog(cx);
            }
            ServerReleaseControl::Install(release) => {
                self.server_release_work(
                    move || {
                        releases::install(&release)?;
                        releases::installation().map(Outcome::Installation)
                    },
                    cx,
                );
            }
            ServerReleaseControl::Refresh => self.inspect_server_installation(cx),
            #[cfg(windows)]
            ServerReleaseControl::InstallInstructions => {
                cx.open_url("https://www.superlogical.com/rex/docs/windows/installation");
            }
            #[cfg(windows)]
            ServerReleaseControl::StartExternal => {
                let socket = self.server.target.socket.clone();
                self.server_release_work(
                    move || {
                        rex_client::endpoint::start_personal_server(&socket)?;
                        Ok(Outcome::Activated {
                            installation: releases::installation()
                                .map_err(|error| format!("{error:#}")),
                            error: None,
                        })
                    },
                    cx,
                );
            }
            ServerReleaseControl::Activate => {
                let Some(Ok(Installation::Managed { path, .. })) =
                    &self.server.releases.installation
                else {
                    return;
                };
                let candidate = path.clone();
                let socket = self.server.target.socket.clone();
                let pid = self
                    .server
                    .status
                    .as_ref()
                    .and_then(|status| status["pid"].as_u64());
                if let Some(pid) = pid {
                    if !self.server.target.writable {
                        return;
                    }
                    let confirm = window.prompt(
                        gpui::PromptLevel::Warning,
                        "Restart into the selected Rex server version?",
                        Some("Restarting stops terminal programs. Saved sessions restore if enabled."),
                        &["Cancel", "Restart Server"],
                        cx,
                    );
                    cx.spawn_in(window, async move |view, cx| {
                        if confirm.await == Ok(1) {
                            let _ = view.update_in(cx, |view, _, cx| {
                                if view.server.target.socket == socket {
                                    view.server_release_work(
                                        move || Ok(activate(&socket, Some(pid), &candidate)),
                                        cx,
                                    );
                                }
                            });
                        }
                    })
                    .detach();
                } else {
                    self.server_release_work(move || Ok(activate(&socket, None, &candidate)), cx);
                }
            }
        }
    }

    pub(super) fn server_version_controls(
        &self,
        channel: Channel,
    ) -> Vec<(String, ServerReleaseControl)> {
        let state = &self.server.releases;
        if !self.server.target.personal || state.task.is_some() {
            return vec![];
        }
        let mut controls = Vec::new();
        let path = match &state.installation {
            Some(Ok(Installation::Managed { path, version })) => {
                if self.server.status.is_none() {
                    controls.push((
                        "Start Rex Server".to_owned(),
                        ServerReleaseControl::Activate,
                    ));
                } else if self.server.target.writable
                    && self
                        .server
                        .build
                        .as_ref()
                        .is_some_and(|running| &running.rex_version != version)
                {
                    controls.push((
                        "Restart into Selected Version".to_owned(),
                        ServerReleaseControl::Activate,
                    ));
                }
                Some(path)
            }
            #[cfg(windows)]
            Some(Ok(Installation::Missing)) => {
                return vec![
                    (
                        "Installation Instructions".to_owned(),
                        ServerReleaseControl::InstallInstructions,
                    ),
                    (
                        "Refresh Installation".to_owned(),
                        ServerReleaseControl::Refresh,
                    ),
                ];
            }
            #[cfg(windows)]
            Some(Ok(Installation::External { .. })) if !self.server.target.writable => {
                return vec![(
                    "Start Rex Server".to_owned(),
                    ServerReleaseControl::StartExternal,
                )];
            }
            #[cfg(not(windows))]
            Some(Ok(Installation::Missing)) => None,
            Some(Ok(Installation::External { .. })) => return controls,
            _ => {
                return vec![(
                    "Refresh Installation".to_owned(),
                    ServerReleaseControl::Refresh,
                )];
            }
        };
        match state.catalog(channel) {
            Some(Catalog::Ready(releases)) => controls.extend(
                releases
                    .iter()
                    .filter(|release| !path.is_some_and(|path| release.is_selected(path)))
                    .map(|release| {
                        (
                            format!("Install {}", release.version),
                            ServerReleaseControl::Install(release.clone()),
                        )
                    }),
            ),
            Some(Catalog::Failed(_)) => controls.push((
                "Retry loading releases".to_owned(),
                ServerReleaseControl::RetryCatalog,
            )),
            _ => {}
        }
        controls
    }

    pub(super) fn server_release_panel(
        &self,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.server.releases;
        if !self.server.target.personal {
            return div().child("Connect to your personal local server to manage its version.");
        }
        let mut installed = Self::list_group(c);
        match &state.installation {
            Some(Ok(Installation::Managed { version, .. })) => {
                installed = installed
                    .child(Self::value_row("Source", Self::muted("Rexorz-managed", c)))
                    .child(Self::value_row("Selected Version", Self::muted(version, c)));
                if let Some(running) = &self.server.build {
                    installed = installed.child(Self::value_row(
                        "Running Version",
                        Self::muted(&running.rex_version, c),
                    ));
                }
            }
            Some(Ok(Installation::External { path, version })) => {
                installed = installed
                    .child(Self::value_row(
                        "Installed Version",
                        Self::muted(version, c),
                    ))
                    .child(Self::value_row(
                        "Executable",
                        Self::muted(&path.display().to_string(), c),
                    ))
                    .child(Self::value_row(
                        "Updates",
                        Self::muted("Use the installation's package manager", c),
                    ));
            }
            Some(Ok(Installation::Missing)) => {
                installed = installed.child(Self::value_row(
                    "Local Server",
                    Self::muted(
                        if cfg!(windows) {
                            "Rex Server is required for local sessions"
                        } else if cfg!(target_os = "macos") {
                            "Install the Rex app or add the Rex CLI to PATH"
                        } else {
                            "Choose a signed version to install"
                        },
                        c,
                    ),
                ));
            }
            Some(Err(error)) => {
                installed =
                    installed.child(Self::value_row("Installation Error", Self::muted(error, c)));
            }
            None => {}
        }
        if state.task.is_some() {
            installed = installed.child(Self::value_row("Status", Self::muted("Working…", c)));
        }

        let can_choose_channel = self.can_choose_server_release_channel();
        let mut versions = Self::list_group(c);
        if can_choose_channel {
            versions =
                versions.child(self.preference_row(Edit::ServerReleaseChannel, prefs, c, cx));
        }
        let channel = prefs.server_release_channel;
        for (label, control) in self.server_version_controls(channel) {
            let action = control.clone();
            let caption = match &control {
                ServerReleaseControl::Install(_) => "Install",
                ServerReleaseControl::RetryCatalog => "Retry",
                _ => &label,
            };
            let button = list_action_button(label.clone(), caption.to_owned(), c).on_click(
                cx.listener(move |view, _, window, cx| {
                    view.server_release_control(action.clone(), window, cx);
                }),
            );
            match &control {
                ServerReleaseControl::Install(release) => {
                    versions = versions.child(Self::value_row(release.version.clone(), button));
                }
                ServerReleaseControl::RetryCatalog => {
                    versions = versions.child(Self::value_row("Releases", button));
                }
                _ => installed = installed.child(Self::value_row("Local Server", button)),
            }
        }
        let status = match state.catalog(channel) {
            None | Some(Catalog::Loading) => Some("Checking for releases…"),
            Some(Catalog::Ready(list)) if list.is_empty() => Some("No signed versions available"),
            Some(Catalog::Failed(error)) => Some(error.as_str()),
            _ => None,
        };
        if let Some(status) = status {
            versions = versions.child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .text_color(rgb(c.muted))
                    .child(status.to_owned()),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(Self::section("Local Server Installation").child(installed))
            .when(can_choose_channel, |panel| {
                panel.child(Self::section("Available Versions").child(versions))
            })
    }
}
