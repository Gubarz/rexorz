use super::{WorkspaceUi, geometry::Geometry};
use crate::{
    config::{config_file, preferences::Preferences},
    workspace::hosts::{self, RemoteHosts},
};
use gpui::{App, Context, Window, WindowBounds, WindowHandle};
use rex_config::options::desktop::RESTORE_WINDOWS;
use std::path::{Path, PathBuf};

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SavedWindow {
    local: PathBuf,
    remote: Option<String>,
    session: Option<String>,
    geometry: Geometry,
}

impl SavedWindow {
    pub(crate) fn bounds(&self, cx: &App) -> Option<WindowBounds> {
        self.geometry.bounds(cx)
    }

    pub(crate) fn local_session(&self) -> Option<String> {
        self.session.clone().filter(|_| self.remote.is_none())
    }

    fn capture(&mut self, ui: &WorkspaceUi) {
        let host = &ui.connection;
        if host.identity.read_only {
            return;
        }
        if let Some(state) = &host.session.state {
            self.remote = (!host.identity.is_local()).then(|| host.identity.canonical_key.clone());
            self.session = state.view.as_ref().map(|view| view.session_id.clone());
        }
    }
}

pub(crate) fn load(socket: &Path) -> Vec<SavedWindow> {
    let records = config_file::path("windows.json")
        .and_then(|path| config_file::read::<Vec<SavedWindow>>(&path));
    records
        .unwrap_or_default()
        .into_iter()
        .filter(|record| record.local == socket)
        .collect()
}

#[derive(Default)]
struct Windows(Vec<(WindowHandle<WorkspaceUi>, SavedWindow)>);
impl gpui::Global for Windows {}

fn save(records: Vec<SavedWindow>, cx: &App) {
    if records.is_empty() || !cx.global::<Preferences>().flag(RESTORE_WINDOWS) {
        return;
    }
    let result = config_file::path("windows.json").and_then(|path| {
        config_file::edit(&path, |windows: &mut Vec<SavedWindow>| {
            windows.retain(|saved| saved.local != records[0].local);
            windows.extend(records);
            Ok(config_file::Edit::Write(()))
        })
    });
    if let Err(error) = result {
        eprintln!("rexorz: could not save workspace windows: {error:#}");
    }
}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(Windows::default());
    cx.on_app_quit(|cx| {
        let windows = std::mem::take(&mut cx.global_mut::<Windows>().0);
        let records = windows
            .into_iter()
            .filter_map(|(handle, mut saved)| {
                saved.capture(handle.read(cx).ok()?);
                Some(saved)
            })
            .collect();
        save(records, cx);
        std::future::ready(())
    })
    .detach();
}

pub(super) fn remote_session(
    window: &Window,
    endpoint: Option<&str>,
    cx: &mut App,
) -> Option<String> {
    let endpoint = endpoint?;
    let (_, record) = cx
        .global_mut::<Windows>()
        .0
        .iter_mut()
        .find(|(handle, record)| {
            handle.window_id() == window.window_handle().window_id()
                && record.remote.as_deref() == Some(endpoint)
        })?;
    record.session.take()
}

pub(crate) fn track(
    ui: &WorkspaceUi,
    previous: Option<SavedWindow>,
    window: &mut Window,
    cx: &mut Context<WorkspaceUi>,
) {
    let host = &ui.connection.identity;
    if host.read_only || ui.pinned_tab.is_some() {
        return;
    }
    let Some(handle) = window.window_handle().downcast::<WorkspaceUi>() else {
        return;
    };
    let mut saved = previous.unwrap_or_else(|| SavedWindow {
        local: if host.is_local() {
            host.socket.clone()
        } else {
            rex_api::endpoint::local_socket(None).unwrap_or_default()
        },
        remote: None,
        session: None,
        geometry: Geometry::capture(window, None),
    });
    if let Some(endpoint) = saved.remote.clone() {
        let mut target = Some(endpoint);
        cx.observe_global_in::<RemoteHosts>(window, move |_, window, cx| {
            let Some(endpoint) = target.take() else {
                return;
            };
            if let Some(host) = cx.global::<RemoteHosts>().saved_host(&endpoint).cloned() {
                hosts::open_saved_host(host, false, false, window, cx);
            } else if cx
                .global::<Preferences>()
                .history
                .remote_hosts
                .iter()
                .any(|address| {
                    rex_client::remote::hosts::desktop_address(address)
                        .is_ok_and(|address| address == endpoint)
                })
            {
                hosts::open_ssh_workspace(&endpoint, false, false, window, cx);
            }
        })
        .detach();
    }
    saved.geometry = Geometry::capture(window, Some(&saved.geometry));
    cx.global_mut::<Windows>().0.push((handle, saved));
    cx.observe_window_bounds(window, move |_, window, cx| {
        if let Some((_, saved)) = cx
            .global_mut::<Windows>()
            .0
            .iter_mut()
            .find(|(id, _)| *id == handle)
        {
            saved.geometry = Geometry::capture(window, Some(&saved.geometry));
        }
    })
    .detach();
    cx.on_release(move |ui, cx| {
        let windows = &mut cx.global_mut::<Windows>().0;
        if let Some(index) = windows.iter().position(|(id, _)| *id == handle) {
            let (_, mut saved) = windows.remove(index);
            if windows.is_empty() {
                saved.capture(ui);
                save(vec![saved], cx);
            }
        }
    })
    .detach();
}
