use crate::launch_target::{SessionLink, Target};
use crate::{
    config::preferences::{Change, Preferences},
    workspace::workspace_ui::WorkspaceUi,
};
use anyhow::{Context as _, Result, anyhow};
use gpui::{App, AppContext, BorrowAppContext, Context, Global, Window};
use rex_client::remote::{
    SshPromptMode,
    hosts::{add_desktop_host, desktop_address, remove_saved_host},
    reconnect::WorkspaceTunnel,
};
use rex_config::hosts::{SavedHost, is_network_address};
#[cfg(unix)]
use std::process::Command;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
};

#[cfg(unix)]
pub(crate) fn ssh_agent(prefs: &Preferences) -> Result<Option<PathBuf>> {
    use rex_config::options::hosts::{AGENT, CUSTOM};
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("Cannot locate home directory")
    };
    let runtime = || {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(format!("/run/user/{}", rustix::process::geteuid().as_raw()))
            })
    };
    let path = match prefs.text(AGENT) {
        "System" | "" => return Ok(None),
        "Custom" => {
            let value = prefs.text(CUSTOM).trim();
            if let Some(path) = value.strip_prefix("~/") {
                home()?.join(path)
            } else {
                let path = PathBuf::from(value);
                anyhow::ensure!(
                    path.is_absolute(),
                    "Choose the full path of your SSH agent socket."
                );
                path
            }
        }
        "1Password" => home()?.join(".1password/agent.sock"),
        "Bitwarden" => home()?.join(".bitwarden-ssh-agent.sock"),
        "YubiKey Agent" => runtime().join("yubikey-agent/yubikey-agent.sock"),
        "GnuPG" => {
            let result = Command::new("gpgconf")
                .args(["--list-dirs", "agent-ssh-socket"])
                .output()
                .context("locating GnuPG agent")?;
            anyhow::ensure!(
                result.status.success(),
                "GnuPG could not locate its SSH agent"
            );
            PathBuf::from(String::from_utf8(result.stdout)?.trim())
        }
        _ => anyhow::bail!("Unknown SSH agent"),
    };
    Ok(Some(path))
}

#[cfg(windows)]
pub(crate) fn ssh_agent(_: &Preferences) -> Result<Option<PathBuf>> {
    anyhow::bail!("Use an HTTPS endpoint on Windows")
}

pub(crate) struct RemoteHost {
    pub(crate) host_id: std::cell::RefCell<Option<String>>,
    address: String,
    pub(crate) tunnel: Arc<WorkspaceTunnel>,
}

impl RemoteHost {
    pub(crate) fn endpoint(&self) -> &str {
        self.tunnel.endpoint()
    }
}

impl Drop for RemoteHost {
    fn drop(&mut self) {
        self.tunnel.shutdown();
    }
}

#[derive(Default)]
pub(crate) struct RemoteHosts {
    hosts: Vec<Weak<RemoteHost>>,
    connecting: HashSet<String>,
    pub(crate) saved: Vec<SavedHost>,
}
impl Global for RemoteHosts {}

impl RemoteHosts {
    pub(crate) fn saved_host(&self, input: &str) -> Option<&SavedHost> {
        let address = desktop_address(input).ok();
        self.saved.iter().find(|host| {
            host.label == input
                || host.id == input
                || address.as_ref().is_some_and(|address| {
                    host.desktop_endpoints().any(|endpoint| {
                        desktop_address(endpoint).is_ok_and(|candidate| candidate == *address)
                    })
                })
        })
    }

    pub(crate) fn alias_label(&self, endpoints: &[String]) -> Option<String> {
        let host = self.find_endpoint(endpoints)?;
        (!endpoints
            .iter()
            .any(|e| desktop_address(e).is_ok_and(|a| a == host.endpoint())))
        .then(|| host.address.clone())
    }

    pub(crate) fn find_endpoint(&self, endpoints: &[String]) -> Option<Rc<RemoteHost>> {
        let candidates: Vec<_> = endpoints
            .iter()
            .filter_map(|endpoint| desktop_address(endpoint).ok())
            .collect();
        self.hosts.iter().filter_map(Weak::upgrade).find(|host| {
            if desktop_address(host.endpoint()).is_ok_and(|address| candidates.contains(&address)) {
                return true;
            }
            let id = host.host_id.borrow();
            id.as_ref().is_some_and(|id| {
                self.saved.iter().any(|record| {
                    record.host_id.as_ref() == Some(id)
                        && record
                            .endpoints
                            .iter()
                            .any(|e| desktop_address(e).is_ok_and(|a| candidates.contains(&a)))
                        && candidates
                            .iter()
                            .any(|e| same_endpoint_account(e, host.endpoint()))
                })
            })
        })
    }

    pub(crate) fn reserve_endpoints(&mut self, endpoints: &[String]) -> Result<Vec<String>> {
        let keys: Vec<_> = endpoints
            .iter()
            .filter_map(|endpoint| desktop_address(endpoint).ok())
            .collect();
        anyhow::ensure!(
            !keys.iter().any(|key| self.connecting.contains(key)),
            "Already connecting to this Rex host"
        );
        self.connecting.extend(keys.iter().cloned());
        Ok(keys)
    }

    pub(crate) fn release_endpoints(&mut self, keys: Vec<String>) {
        for key in keys {
            self.connecting.remove(&key);
        }
    }

    pub(crate) fn register(&mut self, address: String, tunnel: WorkspaceTunnel) -> Rc<RemoteHost> {
        let host = Rc::new(RemoteHost {
            address,
            host_id: Default::default(),
            tunnel: Arc::new(tunnel),
        });
        self.hosts.retain(|host| host.strong_count() > 0);
        self.hosts.push(Rc::downgrade(&host));
        host
    }

    pub(crate) fn lease(&self, socket: &Path) -> Option<Rc<RemoteHost>> {
        self.hosts
            .iter()
            .filter_map(Weak::upgrade)
            .find(|host| host.tunnel.socket() == socket)
    }
}

pub(crate) fn same_endpoint_account(a: &str, b: &str) -> bool {
    let account = |e: &str| {
        desktop_address(e)
            .ok()
            .and_then(|address| url::Url::parse(&address).ok())
            .map(|u| u.username().to_owned())
            .unwrap_or_default()
    };
    account(a) == account(b)
}

pub(crate) fn workspace_host(socket: &Path, cx: &App) -> String {
    if let Some(remote) = cx.global::<RemoteHosts>().lease(socket) {
        return remote.address.clone();
    }
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Local".into())
}

pub(crate) fn open_ssh_workspace(
    address: &str,
    read_only: bool,
    new_window: bool,
    window: &mut Window,
    cx: &mut Context<WorkspaceUi>,
) {
    let address = address.trim().to_owned();
    connect_host(
        address.clone(),
        vec![address],
        HostOperation::Recent,
        (read_only, new_window),
        window,
        cx,
    );
}

pub(crate) fn add_host(
    label: String,
    address: String,
    read_only: bool,
    window: &mut Window,
    cx: &mut Context<WorkspaceUi>,
) {
    connect_host(
        label,
        vec![address],
        HostOperation::Add,
        (read_only, false),
        window,
        cx,
    );
}

pub(crate) fn open_saved_host(
    host: SavedHost,
    read_only: bool,
    new_window: bool,
    window: &mut Window,
    cx: &mut Context<WorkspaceUi>,
) {
    let addresses = host.desktop_endpoints().cloned().collect();
    connect_host(
        host.label,
        addresses,
        HostOperation::Switch,
        (read_only, new_window),
        window,
        cx,
    );
}

pub(super) fn open_link_host(
    id: String,
    link: SessionLink,
    read_only: bool,
    window: &mut Window,
    cx: &mut Context<WorkspaceUi>,
) {
    let load = cx.background_spawn(async move {
        rex_client::remote::hosts::saved_hosts()?
            .hosts
            .into_iter()
            .find(|host| host.id == id)
            .context("This Rex link points to a host that is no longer saved.")
    });
    cx.spawn_in(window, async move |view, cx| {
        let result = load.await;
        let _ = view.update_in(cx, |ui, window, cx| match result {
            Ok(host) => {
                let addresses = host.desktop_endpoints().cloned().collect();
                connect_host(
                    host.label,
                    addresses,
                    HostOperation::Link(link),
                    (read_only, false),
                    window,
                    cx,
                );
            }
            Err(error) => ui.connection_notice(Some(format!("{error:#}")), cx),
        });
    })
    .detach();
}

#[derive(PartialEq)]
enum HostOperation {
    Link(SessionLink),
    Add,
    Switch,
    Recent,
}

impl HostOperation {
    fn open(
        &self,
        ui: &mut WorkspaceUi,
        socket: PathBuf,
        mode: (bool, bool),
        window: &mut Window,
        cx: &mut Context<WorkspaceUi>,
    ) -> Result<()> {
        let workspace = ui.role.is_workspace();
        let session = match self {
            Self::Link(link) => Some(link.session.clone()),
            _ => None,
        };
        ui.open_host_here(socket, session, mode.0, mode.1, window, cx)?;
        if workspace && let Self::Link(link) = self {
            ui.open_targets(vec![Target::Session(link.clone())], window, cx);
        }
        Ok(())
    }
}

fn connect_host(
    label: String,
    addresses: Vec<String>,
    operation: HostOperation,
    mode: (bool, bool),
    window: &mut Window,
    cx: &mut Context<WorkspaceUi>,
) {
    let lease = cx.global::<RemoteHosts>().find_endpoint(&addresses);
    if operation != HostOperation::Add
        && let Some(remote) = lease
    {
        cx.defer_in(window, move |ui, window, cx| {
            let result = operation.open(ui, remote.tunnel.socket().to_owned(), mode, window, cx);
            if let Err(error) = result {
                ui.connection_notice(Some(format!("{error:#}")), cx);
            }
        });
        return;
    }
    establish_host(label, addresses, operation, mode, window, cx);
}

pub(super) fn try_endpoints<T>(
    label: &str,
    addresses: Vec<String>,
    mut connect: impl FnMut(&str) -> Result<T>,
) -> Result<(T, String)> {
    let mut errors = Vec::new();
    for address in addresses {
        match connect(&address) {
            Ok(connection) => return Ok((connection, address)),
            Err(e) => errors.push(format!("{e:#}")),
        }
    }
    anyhow::ensure!(
        !errors.is_empty(),
        "No supported endpoint is configured for {label}"
    );
    Err(anyhow!(errors.join("\n")))
}

fn establish_host(
    label: String,
    addresses: Vec<String>,
    operation: HostOperation,
    (read_only, new_window): (bool, bool),
    window: &mut Window,
    cx: &mut Context<WorkspaceUi>,
) {
    let existing = cx.global::<RemoteHosts>().find_endpoint(&addresses);
    let keys = if existing.is_some() {
        Ok(Vec::new())
    } else {
        cx.global_mut::<RemoteHosts>().reserve_endpoints(&addresses)
    };
    let keys = match keys {
        Ok(keys) => keys,
        Err(error) => {
            cx.defer_in(window, move |ui, _, cx| {
                ui.connection_notice(Some(error.to_string()), cx)
            });
            return;
        }
    };
    let target = label.clone();
    cx.defer_in(window, move |ui, _, cx| {
        ui.connection_notice(Some(format!("Connecting to {target}…")), cx)
    });
    let name = label.clone();
    let preferences = cx.global::<Preferences>().clone();
    let skip_connection = existing.is_some();
    let progress = connection_progress(None, window, cx);
    let adding = operation == HostOperation::Add;
    let connect = cx.background_spawn(async move {
        if adding {
            add_desktop_host(&name, addresses.first().context("Missing Rex endpoint")?)?;
        }
        if skip_connection {
            return Ok(None);
        }
        let agent = ssh_agent(&preferences);
        try_endpoints(&name, addresses, |address| {
            connect_workspace_endpoint(address, &agent, progress.clone())
        })
        .map(Some)
    });
    let handle = window.window_handle();
    cx.spawn(async move |_, cx| {
        let result = connect.await;
        let _ = cx.update(|cx| {
            cx.global_mut::<RemoteHosts>().release_endpoints(keys);
            let Some(handle) = handle.downcast::<WorkspaceUi>() else {
                return;
            };
            let _ = handle.update(cx, |ui, window, cx| {
                let outcome = (|| -> Result<()> {
                    let lease = match result? {
                        Some((tunnel, address)) => {
                            if operation == HostOperation::Recent {
                                cx.global::<Preferences>()
                                    .set(Change::RememberHost(address))?;
                            }
                            cx.global_mut::<RemoteHosts>().register(label, tunnel)
                        }
                        None => existing.context("Rex host disconnected while opening")?,
                    };
                    operation.open(
                        ui,
                        lease.tunnel.socket().to_owned(),
                        (read_only, new_window),
                        window,
                        cx,
                    )
                })();
                if operation == HostOperation::Add {
                    refresh_saved_hosts(cx);
                }
                if outcome.is_err() {
                    ui.connection_notice(outcome.err().map(|error| format!("{error:#}")), cx);
                }
            });
        });
    })
    .detach();
}

pub(crate) fn connection_progress(
    picker: Option<uuid::Uuid>,
    window: &mut Window,
    cx: &mut Context<WorkspaceUi>,
) -> impl Fn(&str) + Clone + Send + Sync + 'static {
    let (progress, mut details) = tokio::sync::watch::channel(String::new());
    cx.spawn_in(window, async move |view, cx| {
        while details.changed().await.is_ok() {
            if details.has_changed().is_err() {
                return;
            }
            let detail = details.borrow_and_update().clone();
            if view
                .update_in(cx, |ui, _, cx| ui.host_progress(picker, detail, cx))
                .is_err()
            {
                return;
            }
        }
    })
    .detach();
    move |detail| {
        progress.send_replace(detail.to_owned());
    }
}

pub(crate) fn connect_workspace_endpoint(
    address: &str,
    agent: &Result<Option<PathBuf>>,
    progress: impl Fn(&str) + Send + Sync + 'static,
) -> Result<WorkspaceTunnel> {
    if is_network_address(address) {
        WorkspaceTunnel::connect_endpoint(address, None, progress)
    } else {
        WorkspaceTunnel::connect_with_agent(
            address,
            agent.as_ref().map_err(|e| anyhow!("{e:#}"))?.as_deref(),
            SshPromptMode::Graphical,
            progress,
        )
    }
}

pub(crate) fn remove_host(host: SavedHost, window: &mut Window, cx: &mut Context<WorkspaceUi>) {
    let job = cx.background_spawn(async move {
        remove_saved_host(&host)?;
        Ok::<_, anyhow::Error>(host)
    });
    cx.spawn_in(window, async move |view, cx| {
        let result = job.await;
        let _ = view.update_in(cx, |ui, _, cx| {
            let result = result.and_then(|host| {
                let prefs = cx.global::<Preferences>();
                for address in &prefs.history.remote_hosts {
                    if desktop_address(address)
                        .is_ok_and(|address| host.endpoints.contains(&address))
                    {
                        prefs.set(Change::ForgetHost(address.clone()))?;
                    }
                }
                anyhow::Ok(())
            });
            refresh_saved_hosts(cx);
            ui.connection_notice(result.err().map(|e| format!("{e:#}")), cx);
        });
    })
    .detach();
}

pub(crate) fn update_saved_hosts(mut saved: Vec<SavedHost>, cx: &mut App) {
    let order = &cx.global::<Preferences>().history.host_order;
    saved.sort_by_key(|host| {
        order
            .iter()
            .position(|id| id == &host.id)
            .unwrap_or(usize::MAX)
    });
    cx.update_global::<RemoteHosts, _>(|hosts, _| hosts.saved = saved);
}

pub(crate) fn refresh_saved_hosts(cx: &mut App) {
    let task = cx
        .background_executor()
        .spawn(async { rex_client::remote::hosts::saved_hosts() });
    cx.spawn(async move |cx| {
        if let Ok(catalog) = task.await {
            let _ = cx.update(|cx| update_saved_hosts(catalog.hosts, cx));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_failure_continues_to_pairing_and_preserves_login_guidance() -> Result<()> {
        let addresses =
            ["studio://lab", "pair://0123456789abcdef0123456789abcdef"].map(String::from);
        let (_, connected) = try_endpoints("lab", addresses.clone().into(), |address| {
            anyhow::ensure!(address != addresses[0], "Sign in at https://example.test/");
            Ok(())
        })?;
        assert_eq!(connected, addresses[1]);
        let failure = try_endpoints::<()>("lab", addresses.into(), |address| {
            if address.starts_with("studio:") {
                anyhow::bail!("Sign in at https://example.test/");
            }
            anyhow::bail!("Device unavailable")
        })
        .unwrap_err()
        .to_string();
        assert!(
            failure.contains("https://example.test/") && failure.contains("Device unavailable")
        );
        Ok(())
    }

    #[test]
    fn ssh_addresses_stop_at_the_first_success() -> Result<()> {
        let mut attempts = Vec::new();
        let addresses = ["ssh://offline", "ssh://online", "ssh://spare"].map(String::from);
        let (_, connected) = try_endpoints("fixture", addresses.into(), |address| {
            attempts.push(address.to_owned());
            anyhow::ensure!(address != "ssh://offline", "Connection refused");
            Ok(())
        })?;
        assert_eq!(attempts, ["ssh://offline", "ssh://online"]);
        assert_eq!(connected, "ssh://online");
        Ok(())
    }
}
