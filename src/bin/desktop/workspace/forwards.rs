//! The local listeners owned by one workspace window.
use crate::{workspace::forward_link::ForwardLink, workspace::hosts::RemoteHosts};
use anyhow::Result;
use futures_util::future::{FutureExt, Shared};
use gpui::{App, AppContext, Context, EntityId, Global, PromptLevel, Task, Window};
use rex_api::{ports::watch, workspace::WorkspaceState};
use rex_client::remote::{operations::PortForward, reconnect::WorkspaceTunnel};
#[cfg(target_os = "linux")]
use rustix::net::{AddressFamily, SocketFlags, SocketType, bind, socket_with};
use std::{
    collections::{HashMap, HashSet},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    path::{Path, PathBuf},
    sync::Arc,
};
use url::{Host, Url};

#[cfg(target_os = "linux")]
type LoopbackGuard = std::os::fd::OwnedFd;
#[cfg(not(target_os = "linux"))]
type LoopbackGuard = socket2::Socket;

struct CancelWatch(tokio::task::AbortHandle);
impl Drop for CancelWatch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone)]
pub(crate) enum ForwardEndpoint {
    Local(PathBuf),
    Ssh(Arc<WorkspaceTunnel>),
}

#[derive(Clone, Copy)]
pub(crate) enum LocalBind {
    Port(Option<u16>),
    Callback(SocketAddr),
}

impl ForwardEndpoint {
    fn socket(&self) -> &Path {
        match self {
            Self::Local(path) => path,
            Self::Ssh(tunnel) => tunnel.socket(),
        }
    }

    pub(crate) fn open(self, session: String, target: &str, bind: LocalBind) -> Result<Entry> {
        let destination = forward_destination(target);
        let bind = match (&self, bind) {
            // A local forward to its own port would feed traffic back into itself.
            (Self::Local(_), LocalBind::Port(port)) => LocalBind::Port(Some(port.unwrap_or(0))),
            (_, bind) => bind,
        };
        let (forward, localhost_v6) =
            open_listener(self.socket(), &session, target, destination.as_ref(), bind)?;
        Ok(Entry {
            session,
            manual: true,
            watches: HashMap::new(),
            readers: HashSet::new(),
            origin: destination.as_ref().and_then(forward_origin),
            forward,
            _localhost_v6: localhost_v6,
            _endpoint: self,
        })
    }
}

pub(crate) struct Entry {
    session: String,
    origin: Option<String>,
    manual: bool,
    watches: HashMap<String, Option<Task<()>>>,
    readers: HashSet<EntityId>,
    pub(crate) forward: PortForward,
    _localhost_v6: Option<LoopbackGuard>,
    _endpoint: ForwardEndpoint,
}

impl Entry {
    fn in_use(&self) -> bool {
        self.manual || !self.watches.is_empty() || !self.readers.is_empty()
    }

    fn watch_source(&mut self, block: String, link: &ForwardLink, cx: &mut Context<Forwards>) {
        if link.callback_bind.is_none() && matches!(self._endpoint, ForwardEndpoint::Local(_)) {
            return;
        }
        if self.manual || self.watches.get(&block).is_some_and(Option::is_some) {
            return;
        }
        // Rex knows default ports for additional schemes. Without a port to
        // watch, keep the forward until the source block closes.
        self.watches.entry(block.clone()).or_insert(None);
        let Some(port) = link.port() else {
            return;
        };
        let (Ok(runtime), Ok(target)) =
            (crate::platform::runtime::shared(), Url::parse(&link.target))
        else {
            return;
        };
        let address = match target.host() {
            Some(Host::Ipv4(ip)) => Some(ip.into()),
            Some(Host::Ipv6(ip)) => Some(ip.into()),
            _ => None,
        };
        let listener = watch::Listener { address, port };
        let socket = self._endpoint.socket().to_owned();
        let session = self.session.clone();
        let source = block.clone();
        let watch = runtime
            .spawn(async move { watch::until_closed(&socket, &session, &source, listener).await });
        let cancel = CancelWatch(watch.abort_handle());
        let url = self.forward.url.clone();
        self.watches.insert(
            block.clone(),
            Some(cx.spawn(async move |registry, cx| {
                let _cancel = cancel;
                let closed = watch.await.unwrap_or(false);
                let _ = registry.update(cx, |registry, cx| {
                    if let Some(entry) = registry
                        .live
                        .iter_mut()
                        .find(|entry| entry.forward.url == url)
                    {
                        if closed {
                            entry.watches.remove(&block);
                            registry.close_unowned(cx);
                        } else if let Some(watch) = entry.watches.get_mut(&block) {
                            *watch = None;
                        }
                    }
                });
            })),
        );
    }
}

#[derive(Default)]
pub(crate) struct ForwardCleanup(Vec<Shared<Task<()>>>);

impl Global for ForwardCleanup {}

pub(crate) fn close_entries(mut entries: Vec<Entry>, cx: &mut App) -> Shared<Task<()>> {
    for entry in &mut entries {
        entry.watches.clear();
    }
    let task = cx
        .background_executor()
        .spawn(async move {
            for entry in &mut entries {
                entry.forward.close();
            }
        })
        .shared();
    let jobs = &mut cx.global_mut::<ForwardCleanup>().0;
    jobs.retain(|job| job.peek().is_none());
    jobs.push(task.clone());
    let completion = task.clone();
    cx.background_executor().spawn(completion).detach();
    task
}

impl ForwardCleanup {
    pub(crate) fn pending(cx: &App) -> Vec<Shared<Task<()>>> {
        cx.global::<Self>()
            .0
            .iter()
            .filter(|task| task.peek().is_none())
            .cloned()
            .collect()
    }
}

pub(crate) struct Forwards {
    live: Vec<Entry>,
    pending: HashMap<(String, String), Opening>,
    pub(crate) session_forwards: HashMap<uuid::Uuid, (String, Task<()>)>,
    pub(crate) endpoint: ForwardEndpoint,
}

type ListenerTask = Shared<Task<Result<String, String>>>;

struct Opening {
    task: ListenerTask,
    links: Vec<LinkRequest>,
    readers: HashSet<EntityId>,
}

struct LinkRequest {
    block: String,
    link: ForwardLink,
    result: tokio::sync::oneshot::Sender<Result<String, String>>,
}

#[derive(Default)]
pub(crate) struct ForwardWindows(Vec<(String, gpui::WeakEntity<Forwards>)>);
impl Global for ForwardWindows {}

impl ForwardWindows {
    pub(crate) fn all(cx: &App) -> Vec<(String, gpui::Entity<Forwards>)> {
        cx.try_global::<Self>()
            .into_iter()
            .flat_map(|windows| &windows.0)
            .filter_map(|(name, weak)| Some((name.clone(), weak.upgrade()?)))
            .collect()
    }
}

impl Forwards {
    pub(crate) fn close_selected(
        &mut self,
        all: bool,
        url: Option<&str>,
        session_forward: Option<uuid::Uuid>,
        cx: &mut Context<Self>,
    ) {
        let entries = if all {
            self.session_forwards.clear();
            std::mem::take(&mut self.live)
        } else if let Some(id) = session_forward {
            self.session_forwards.remove(&id);
            Vec::new()
        } else {
            url.and_then(|url| self.remove(url)).into_iter().collect()
        };
        if !entries.is_empty() {
            drop(close_entries(entries, cx));
        }
        cx.notify();
    }

    pub(crate) fn new(socket: PathBuf, cx: &mut Context<Self>) -> Self {
        cx.on_release(|forwards, cx| {
            if !forwards.live.is_empty() {
                drop(close_entries(std::mem::take(&mut forwards.live), cx));
            }
        })
        .detach();
        let label = crate::workspace::hosts::workspace_host(&socket, cx);
        let owner = cx.weak_entity();
        let windows = &mut cx.default_global::<ForwardWindows>().0;
        windows.retain(|(_, weak)| weak.upgrade().is_some());
        windows.push((label, owner));
        let endpoint = match cx.global::<RemoteHosts>().lease(&socket) {
            Some(host) => ForwardEndpoint::Ssh(host.tunnel.clone()),
            None => ForwardEndpoint::Local(socket),
        };
        Self {
            live: Vec::new(),
            pending: HashMap::new(),
            session_forwards: HashMap::new(),
            endpoint,
        }
    }

    pub(crate) fn active_count(&self) -> usize {
        self.live.len() + self.session_forwards.len()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &PortForward> {
        self.live.iter().map(|entry| &entry.forward)
    }

    pub(crate) fn add(&mut self, entry: Entry) {
        self.live.push(entry);
    }

    pub(crate) fn remove(&mut self, url: &str) -> Option<Entry> {
        let index = self
            .live
            .iter()
            .position(|entry| entry.forward.url == url)?;
        Some(self.live.remove(index))
    }

    pub(crate) fn prune(&mut self) {
        self.live.retain_mut(|entry| entry.forward.is_live());
    }

    fn listener(&mut self, session: &str, origin: &str) -> Option<&mut Entry> {
        self.live
            .iter_mut()
            .find(|entry| entry.session == session && entry.origin.as_deref() == Some(origin))
    }

    pub(crate) fn open_link(
        &mut self,
        session: String,
        block: String,
        link: ForwardLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .pending
            .get(&(session.clone(), link.target.clone()))
            .is_some_and(|opening| {
                opening
                    .links
                    .iter()
                    .any(|request| request.block == block && request.link == link)
            })
        {
            return;
        }
        let url = self.link_url(session, block, link, cx);
        window
            .spawn(cx, async move |cx| {
                let result = url.await;
                let _ = cx.update(|window, cx| match result {
                    Ok(url) => cx.open_url(&url),
                    Err(error) => show_error(&error, window, cx),
                });
            })
            .detach();
    }

    /// Acquire a listener tied to the terminal and preserve the requested path and query.
    pub(crate) fn link_url(
        &mut self,
        session: String,
        block: String,
        link: ForwardLink,
        cx: &mut Context<Self>,
    ) -> Task<Result<String>> {
        self.prune();
        if let Some(entry) = self.listener(&session, &link.target) {
            let url = link.local_url(&entry.forward.url);
            if url.is_ok() {
                entry.watch_source(block, &link, cx);
            }
            return Task::ready(url);
        }
        let bind = link
            .callback_bind
            .map_or(LocalBind::Port(None), LocalBind::Callback);
        let opening = self.acquire_listener((session, link.target.clone()), bind, cx);
        let (result, receipt) = tokio::sync::oneshot::channel();
        opening.links.push(LinkRequest {
            block,
            link,
            result,
        });
        cx.spawn(async move |_, _| {
            receipt
                .await
                .map_err(|_| anyhow::anyhow!("The source terminal closed"))?
                .map_err(anyhow::Error::msg)
        })
    }

    pub(crate) fn reader_listener(
        &mut self,
        session: &str,
        link: &ForwardLink,
        reader: EntityId,
        cx: &mut Context<Self>,
    ) -> ListenerTask {
        self.prune();
        if let Some(entry) = self.listener(session, &link.target) {
            entry.readers.insert(reader);
            return Task::ready(Ok(entry.forward.url.clone())).shared();
        }
        let opening = self.acquire_listener(
            (session.to_owned(), link.target.clone()),
            LocalBind::Port(None),
            cx,
        );
        opening.readers.insert(reader);
        opening.task.clone()
    }

    pub(crate) fn release_reader(
        &mut self,
        session: &str,
        origin: String,
        reader: EntityId,
        cx: &mut Context<Self>,
    ) {
        for entry in self.live.iter_mut().filter(|entry| {
            entry.session == session && entry.origin.as_deref() == Some(origin.as_str())
        }) {
            entry.readers.remove(&reader);
        }
        if let Some(opening) = self.pending.get_mut(&(session.to_owned(), origin)) {
            opening.readers.remove(&reader);
        }
        self.close_unowned(cx);
    }

    pub(crate) fn reconcile_sources(&mut self, state: &WorkspaceState, cx: &mut Context<Self>) {
        let is_live = |session: &str, block: &str| {
            state.session_view(session).map_or_else(
                || state.sessions.iter().any(|item| item.session_id == session),
                |view| {
                    view.windows
                        .iter()
                        .flat_map(|window| &window.layers)
                        .flat_map(|layer| &layer.blocks)
                        .any(|pane| pane.block_id == block)
                },
            )
        };
        for entry in &mut self.live {
            entry
                .watches
                .retain(|block, _| is_live(&entry.session, block));
        }
        for ((session, _), opening) in &mut self.pending {
            opening
                .links
                .retain(|request| is_live(session, &request.block));
        }
        self.close_unowned(cx);
    }

    fn close_unowned(&mut self, cx: &mut Context<Self>) {
        let unowned: Vec<_> = self.live.extract_if(.., |entry| !entry.in_use()).collect();
        if !unowned.is_empty() {
            drop(close_entries(unowned, cx));
            cx.notify();
        }
    }

    fn acquire_listener(
        &mut self,
        key: (String, String),
        bind: LocalBind,
        cx: &mut Context<Self>,
    ) -> &mut Opening {
        let endpoint = self.endpoint.clone();
        let pending_key = key.clone();
        self.pending.entry(key).or_insert_with(|| {
            let (session, target) = pending_key.clone();
            let open = cx.background_spawn(async move { endpoint.open(session, &target, bind) });
            let task = cx
                .spawn(async move |registry, cx| {
                    let mut result = open.await.map_err(|error| format!("{error:#}"));
                    registry
                        .update(cx, |registry, cx| {
                            if let Ok(entry) = &mut result {
                                entry.manual = false;
                            }
                            if let Some(opening) = registry.pending.remove(&pending_key) {
                                if let Ok(entry) = &mut result {
                                    entry.readers = opening.readers;
                                }
                                for request in opening.links {
                                    let url = match &mut result {
                                        Ok(entry) => {
                                            let url = request.link.local_url(&entry.forward.url);
                                            if url.is_ok() {
                                                entry.watch_source(
                                                    request.block,
                                                    &request.link,
                                                    cx,
                                                );
                                            }
                                            url.map_err(|error| error.to_string())
                                        }
                                        Err(error) => Err(error.clone()),
                                    };
                                    let _ = request.result.send(url);
                                }
                            }
                            let entry = result?;
                            if !entry.in_use() {
                                drop(close_entries(vec![entry], cx));
                                return Err("The port forward no longer has an owner".into());
                            }
                            let url = entry.forward.url.clone();
                            registry.add(entry);
                            cx.notify();
                            Ok(url)
                        })
                        .map_err(|error| error.to_string())?
                })
                .shared();
            Opening {
                task,
                links: Vec::new(),
                readers: HashSet::new(),
            }
        })
    }
}

/// A port or host:port passed to `rex forward open` defaults to HTTP. A bare
/// port defaults to localhost. A terminal block target has no known origin.
fn forward_destination(target: &str) -> Option<Url> {
    let uri = if target.bytes().all(|b| b.is_ascii_digit()) && target.parse::<u16>().is_ok() {
        format!("http://localhost:{target}")
    } else if target
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
        && !target.contains("://")
    {
        format!("http://{target}")
    } else {
        target.to_owned()
    };
    Url::parse(&uri).ok().filter(Url::has_host)
}

fn forward_origin(destination: &Url) -> Option<String> {
    Some(ForwardLink::for_requested_url(destination)?.target)
}

fn unavailable_local_port(error: &anyhow::Error) -> bool {
    // rex forward open reports local bind errors on stderr. Remote lookup,
    // session and transport errors should reach the user on the first attempt.
    let message = error.to_string();
    message.contains("listening for -L ")
        && (message.ends_with("bind: address already in use")
            || message.ends_with("bind: permission denied"))
}

pub(crate) fn open_listener(
    socket: &Path,
    session: &str,
    target: &str,
    destination: Option<&Url>,
    bind: LocalBind,
) -> Result<(PortForward, Option<LoopbackGuard>)> {
    let (address, requested_port) = match bind {
        LocalBind::Port(port) => (Ipv4Addr::LOCALHOST.into(), port),
        LocalBind::Callback(address) => (address.ip(), Some(address.port())),
    };
    let mut port = requested_port
        .or_else(|| destination.and_then(Url::port_or_known_default))
        .unwrap_or(0);
    let hostname = destination.and_then(Url::host_str);
    let mut ipv6_collisions = 0;
    loop {
        let mut forward =
            match PortForward::open(socket, session, target, SocketAddr::new(address, port)) {
                Err(error)
                    if requested_port.is_none() && port != 0 && unavailable_local_port(&error) =>
                {
                    port = 0;
                    continue;
                }
                result => result?,
            };
        if !matches!(hostname, Some("localhost" | "localhost.")) {
            return Ok((forward, None));
        }
        let mut url = Url::parse(&forward.url)?;
        let Some(bound) = url.port_or_known_default() else {
            return Ok((forward, None));
        };
        let guard = match reserve_ipv6_loopback(bound) {
            Ok(guard) => Some(guard),
            // IPv4-only hosts have no ::1 listener to compete with Rex.
            Err(error) if unavailable_ipv6(&error) => None,
            Err(error)
                if error.kind() == std::io::ErrorKind::AddrInUse
                    && requested_port.unwrap_or(0) == 0
                    && ipv6_collisions < 3 =>
            {
                ipv6_collisions += 1;
                port = 0;
                continue;
            }
            Err(error) if matches!(bind, LocalBind::Callback(_)) => return Err(error.into()),
            Err(_) => return Ok((forward, None)),
        };
        url.set_host(hostname)?;
        forward.url = url.into();
        return Ok((forward, guard));
    }
}

fn unavailable_ipv6(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::AddrNotAvailable {
        return true;
    }
    #[cfg(unix)]
    return error.raw_os_error() == Some(rustix::io::Errno::AFNOSUPPORT.raw_os_error());
    #[cfg(windows)]
    return error.raw_os_error() == Some(windows_sys::Win32::Networking::WinSock::WSAEAFNOSUPPORT);
}

#[cfg(target_os = "linux")]
fn reserve_ipv6_loopback(port: u16) -> std::io::Result<LoopbackGuard> {
    // Rex listens on IPv4. Reserve ::1 without listening so browsers get an
    // immediate refusal on IPv6 and use the matching IPv4 listener.
    let guard = socket_with(
        AddressFamily::INET6,
        SocketType::STREAM,
        SocketFlags::CLOEXEC,
        None,
    )?;
    bind(&guard, &SocketAddrV6::new(Ipv6Addr::LOCALHOST, port, 0, 0))?;
    Ok(guard)
}

#[cfg(not(target_os = "linux"))]
fn reserve_ipv6_loopback(port: u16) -> std::io::Result<LoopbackGuard> {
    let guard = socket2::Socket::new(socket2::Domain::IPV6, socket2::Type::STREAM, None)?;
    guard.bind(&SocketAddrV6::new(Ipv6Addr::LOCALHOST, port, 0, 0).into())?;
    Ok(guard)
}

fn show_error(error: &anyhow::Error, window: &mut Window, cx: &mut App) {
    drop(window.prompt(
        PromptLevel::Warning,
        "Couldn’t open the remote link",
        Some(&format!("{error:#}")),
        &["OK"],
        cx,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_forward_origins_match_their_effective_destinations() {
        for (target, expected) in [
            ("8001", Some("http://localhost:8001")),
            ("80", Some("http://localhost")),
            ("localhost:8001", Some("http://localhost:8001")),
            ("[::1]:8001", Some("http://[::1]:8001")),
            (
                "https://127.0.0.1:8001/first",
                Some("https://127.0.0.1:8001"),
            ),
            ("localhost", None),
            ("app-server", None),
            ("host.example:8001", None),
        ] {
            assert_eq!(
                forward_destination(target)
                    .as_ref()
                    .and_then(forward_origin)
                    .as_deref(),
                expected,
                "{target}"
            );
        }
    }
}
