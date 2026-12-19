use super::*;
use futures_util::StreamExt;
use std::{
    collections::HashMap,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use zbus::{
    Connection, OwnedVariant, Proxy,
    fdo::{RequestNameFlags, RequestNameReply},
};

const APP: &str = "io.github.gubarz.Rexorz";
const OBJECT: &str = "/io/github/gubarz/Rexorz";
const SNI: &str = "org.kde.StatusNotifierItem";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";

struct Activation(async_channel::Sender<Request>);

#[zbus::interface(name = "io.github.gubarz.Rexorz")]
impl Activation {
    fn activate(&self) {
        let _ = self.0.try_send(Request::Activate);
    }
    fn toggle(&self) {
        let _ = self.0.try_send(Request::Toggle);
    }
    fn toggle_quick_terminal(&self) {
        let _ = self.0.try_send(Request::QuickTerminal);
    }
}

struct DesktopApplication(async_channel::Sender<Request>);

#[zbus::interface(name = "org.freedesktop.Application")]
impl DesktopApplication {
    fn activate(&self, _platform_data: HashMap<String, OwnedVariant>) {
        let _ = self.0.try_send(Request::Activate);
    }
}

struct Item {
    events: async_channel::Sender<Request>,
    active: Arc<AtomicBool>,
    artwork: Arc<RwLock<(artwork::Icon, Arc<Vec<u8>>)>>,
}
#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }
    #[zbus(property)]
    fn id(&self) -> &str {
        "rexorz"
    }
    #[zbus(property)]
    fn title(&self) -> &str {
        "Rexorz"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        if self.active.load(Ordering::Relaxed) {
            "Active"
        } else {
            "Passive"
        }
    }
    #[zbus(property)]
    fn icon_name(&self) -> String {
        self.artwork
            .read()
            .map_or_else(|_| artwork::FOSSIL.name(), |art| art.0.name())
    }
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        self.artwork
            .read()
            .map_or_else(|_| Vec::new(), |art| vec![(48, 48, art.1.as_ref().clone())])
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.events.try_send(Request::Activate);
    }
    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.events.try_send(Request::Toggle);
    }
    fn context_menu(&self, _x: i32, _y: i32) {
        let _ = self.events.try_send(Request::Activate);
    }
}

pub(super) enum Launch {
    Forwarded,
    Local(Option<Service>),
}
pub(super) enum Update {
    Visibility(bool),
    Icon(artwork::Icon, Arc<Vec<u8>>),
}
pub(super) struct Service {
    pub(super) registered: Arc<AtomicBool>,
    pub(super) primary: bool,
    pub(super) updates: async_channel::Sender<Update>,
    pub(super) events: async_channel::Receiver<Request>,
}

pub(super) fn connect(explicit: bool, method: &str) -> Launch {
    zbus::block_on(connect_service(explicit, method))
}

async fn connect_service(explicit: bool, method: &str) -> Launch {
    let Ok(conn) = Connection::session().await else {
        return Launch::Local(None);
    };
    let (events, requests) = async_channel::unbounded();
    let server = conn.object_server();
    if server.at(OBJECT, Activation(events.clone())).await.is_err()
        || server
            .at(OBJECT, DesktopApplication(events.clone()))
            .await
            .is_err()
    {
        return Launch::Local(None);
    }
    let primary = matches!(
        conn.request_name_with_flags(APP, RequestNameFlags::DO_NOT_QUEUE)
            .await,
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner)
    );
    if !primary
        && !explicit
        && let Ok(proxy) = Proxy::new(&conn, APP, OBJECT, APP).await
        && proxy.call::<_, _, ()>(method, &()).await.is_ok()
    {
        return Launch::Forwarded;
    }
    let active = Arc::new(AtomicBool::new(false));
    let artwork = Arc::new(RwLock::new((
        artwork::FOSSIL,
        Arc::new(
            artwork::FOSSIL
                .pixmap(48)
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect(),
        ),
    )));
    if server
        .at(
            ITEM_PATH,
            Item {
                events,
                active: active.clone(),
                artwork: artwork.clone(),
            },
        )
        .await
        .is_err()
    {
        return Launch::Local(None);
    }
    let (publish, receiver) = async_channel::unbounded();
    let registered = Arc::new(AtomicBool::new(false));
    let ready = registered.clone();
    let Ok(runtime) = crate::platform::runtime::shared() else {
        return Launch::Local(None);
    };
    runtime.spawn(async move {
        let service = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        if conn.request_name(service.as_str()).await.is_err() {
            return;
        }
            let conn = &conn;
            let Ok(bus) = zbus::fdo::DBusProxy::new(conn).await else { return };
            let Ok(mut changes) = bus.receive_name_owner_changed_with_args(&[(0, WATCHER)]).await else {
                return;
            };
            let Ok(name) = zbus::names::BusName::try_from(WATCHER) else { return };
            let register = async || {
                match zbus::Proxy::new(
                    conn, WATCHER, "/StatusNotifierWatcher", WATCHER,
                ).await {
                    Ok(watcher) => watcher.call::<_, _, ()>("RegisterStatusNotifierItem", &service).await.is_ok(),
                    Err(_) => false,
                }
            };
            let attempts = 8;
            let mut remaining = if bus.name_has_owner(name).await.unwrap_or(false) { attempts } else { 0 };
            let mut retry_at = tokio::time::Instant::now();
            loop {
                tokio::select! {
                    event = changes.next() => match event {
                        Some(event) => {
                            ready.store(false, Ordering::Relaxed);
                            remaining = if event.args().is_ok_and(|args| args.new_owner().is_some()) {
                                attempts
                            } else {
                                0
                            };
                            retry_at = tokio::time::Instant::now();
                        }
                        None => break,
                    },
                    _ = tokio::time::sleep_until(retry_at), if remaining > 0 => {
                        let available = tokio::time::timeout(Duration::from_secs(1), register())
                            .await
                            .unwrap_or(false);
                        ready.store(available, Ordering::Relaxed);
                        remaining = if available { 0 } else { remaining - 1 };
                        retry_at = tokio::time::Instant::now() + Duration::from_millis(250);
                    }
                    update = receiver.recv() => {
                        match update {
                            Ok(Update::Visibility(visible)) if active.swap(visible, Ordering::Relaxed) != visible => {
                                let _ = conn.emit_signal(
                                    None::<&str>, ITEM_PATH, SNI, "NewStatus",
                                    &(if visible { "Active" } else { "Passive" },),
                                ).await;
                            }
                            Ok(Update::Icon(icon, pixels)) => {
                                if let Ok(mut current) = artwork.write() {
                                    *current = (icon, pixels);
                                }
                                let _ = conn.emit_signal(None::<&str>, ITEM_PATH, SNI, "NewIcon", &()).await;
                            }
                            Ok(Update::Visibility(_)) => {},
                            Err(_) => break,
                        }
                    }
                }
            }
            ready.store(false, Ordering::Relaxed);
    });
    Launch::Local(Some(Service {
        registered,
        primary,
        updates: publish,
        events: requests,
    }))
}
