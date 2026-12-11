use super::{Health, Kind, Tab};
use crate::workspace::workspace_ui::{NotificationTarget, open_notification};
use futures_util::StreamExt;
use gpui::{App, BorrowAppContext, Global};
use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
    time::Duration,
};
use tokio::sync::mpsc;
use zbus::{
    Connection, MatchRule, Message, MessageStream, Proxy, Variant, fdo::DBusProxy, message::Type,
    names::OwnedUniqueName,
};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const LIMIT: usize = 128;
const TIMEOUT: Duration = Duration::from_secs(2);

struct Notice {
    title: String,
    body: String,
    kind: Kind,
    target: Option<NotificationTarget>,
}

enum Command {
    Send(Notice),
    Seen(Tab),
    Check,
    Test,
}

enum Event {
    Activate(NotificationTarget),
    Checked(Result<String, String>),
    Tested(Result<(), String>),
}

struct Sender(mpsc::Sender<Command>);
impl Global for Sender {}

fn enqueue(command: Command, cx: &mut App) -> Result<(), String> {
    if cx.try_global::<Sender>().is_none() {
        let runtime = crate::platform::runtime::shared().map_err(|err| err.to_string())?;
        let (send, receive) = mpsc::channel(LIMIT);
        let (events, updates) = async_channel::bounded(LIMIT);
        runtime.spawn(worker(receive, events));
        cx.set_global(Sender(send));
        cx.spawn(async move |cx| {
            while let Ok(event) = updates.recv().await {
                if cx
                    .update(|cx| match event {
                        Event::Activate(target) => open_notification(target, cx),
                        Event::Checked(result) => cx.update_global::<Health, _>(|health, _| {
                            health.checking = false;
                            health.service = Some(result);
                        }),
                        Event::Tested(result) => cx.update_global::<Health, _>(|health, _| {
                            health.testing = false;
                            health.test = Some(result);
                        }),
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    cx.global::<Sender>()
        .0
        .try_send(command)
        .map_err(|_| "Notification service is busy".into())
}

pub(crate) fn send(
    title: String,
    body: String,
    kind: Kind,
    target: NotificationTarget,
    cx: &mut App,
) {
    let _ = enqueue(
        Command::Send(Notice {
            title,
            body,
            kind,
            target: Some(target),
        }),
        cx,
    );
}

pub(crate) fn seen(tab: Tab, cx: &App) {
    if let Some(sender) = cx.try_global::<Sender>() {
        let _ = sender.0.try_send(Command::Seen(tab));
    }
}

pub(crate) fn check(cx: &mut App) {
    if !cx.global::<Health>().checking {
        let result = enqueue(Command::Check, cx);
        cx.update_global::<Health, _>(|health, _| {
            health.checking = result.is_ok();
            if let Err(error) = result {
                health.service = Some(Err(error));
            }
        });
    }
}

pub(crate) fn test(cx: &mut App) {
    if !cx.global::<Health>().testing {
        let result = enqueue(Command::Test, cx);
        cx.update_global::<Health, _>(|health, _| {
            health.testing = result.is_ok();
            health.test = result.err().map(Err);
        });
    }
}

#[derive(Default)]
struct Notes(VecDeque<(u32, Notice)>);

impl Notes {
    fn replacement(&self, note: &Notice) -> u32 {
        if matches!(note.kind, Kind::Activity { .. })
            && let Some(target) = &note.target
            && let Some((id, _)) = self.0.iter().rev().find(|(_, previous)| {
                matches!(previous.kind, Kind::Activity { .. })
                    && previous
                        .target
                        .as_ref()
                        .is_some_and(|previous| previous.tab == target.tab)
            })
        {
            return *id;
        }
        0
    }

    fn record(&mut self, id: u32, replaces: u32, note: Notice) {
        self.0.retain(|(old, _)| *old != id && *old != replaces);
        if note.target.is_some() && id != 0 {
            if self.0.len() == LIMIT {
                self.0.pop_front();
            }
            self.0.push_back((id, note));
        }
    }

    fn remove(&mut self, id: u32) -> Option<Notice> {
        let index = self.0.iter().position(|(key, _)| *key == id)?;
        self.0.remove(index).map(|(_, note)| note)
    }

    fn take_tab(&mut self, tab: &Tab) -> Vec<u32> {
        let mut ids = Vec::new();
        self.0.retain(|(id, note)| {
            if note
                .target
                .as_ref()
                .is_some_and(|target| &target.tab == tab)
            {
                ids.push(*id);
                false
            } else {
                true
            }
        });
        ids
    }
}

struct Bus {
    connection: Connection,
    signals: MessageStream,
    owner: Option<OwnedUniqueName>,
    notes: Notes,
}

impl Bus {
    async fn connect() -> zbus::Result<Self> {
        let connection = Connection::session().await?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(SERVICE)
            .path(PATH)
            .build()?;
        let signals =
            MessageStream::for_match_rule(rule, &connection, NonZeroUsize::new(LIMIT)).await?;
        Ok(Self {
            connection,
            signals,
            owner: None,
            notes: Notes::default(),
        })
    }

    async fn owner(&self, activate: bool) -> zbus::Result<OwnedUniqueName> {
        let bus = DBusProxy::new(&self.connection).await?;
        let name = SERVICE.try_into()?;
        match bus.get_name_owner(name).await {
            Ok(owner) => Ok(owner),
            Err(zbus::fdo::Error::NameHasNoOwner(_)) if activate => {
                bus.start_service_by_name(SERVICE.try_into()?, 0).await?;
                Ok(bus.get_name_owner(SERVICE.try_into()?).await?)
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn proxy(&mut self, activate: bool) -> zbus::Result<Proxy<'static>> {
        let owner = self.owner(activate).await?;
        if self.owner.as_ref() != Some(&owner) {
            self.notes.0.clear();
            self.owner = Some(owner.clone());
        }
        Proxy::new_owned(self.connection.clone(), owner, PATH, SERVICE).await
    }

    async fn post(&mut self, note: Notice) -> zbus::Result<()> {
        let proxy = self.proxy(true).await?;
        let replaces = self.notes.replacement(&note);
        let urgency = u8::from(matches!(note.kind, Kind::Activity { urgent: true })) + 1;
        let expiry = if urgency == 2 { 0i32 } else { 8000i32 };
        let hints = HashMap::from([
            ("urgency", Variant::from(urgency)),
            ("desktop-entry", Variant::from("rexorz")),
        ]);
        let actions: &[&str] = if note.target.is_some() {
            &["default", "Open Tab"]
        } else {
            &[]
        };
        let title = note.title.replace('\0', "");
        let body = note
            .body
            .replace('\0', "")
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let id = proxy
            .call(
                "Notify",
                &(
                    "Rexorz", replaces, "rexorz", title, body, actions, hints, expiry,
                ),
            )
            .await?;
        self.notes.record(id, replaces, note);
        Ok(())
    }

    async fn close(&self, ids: Vec<u32>) -> zbus::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let owner = self.owner(false).await?;
        if self.owner.as_ref() == Some(&owner) {
            let proxy = Proxy::new_owned(self.connection.clone(), owner, PATH, SERVICE).await?;
            for id in ids {
                let _: zbus::Result<()> = proxy.call("CloseNotification", &(id,)).await;
            }
        }
        Ok(())
    }

    async fn signal(&mut self, message: Message, events: &async_channel::Sender<Event>) {
        let header = message.header();
        if !header.sender().is_some_and(|sender| {
            self.owner
                .as_ref()
                .is_some_and(|owner| *sender == owner.as_ref())
        }) {
            return;
        }
        match header.member().map(|member| member.as_str()) {
            Some("NotificationClosed") => {
                if let Ok((id, _)) = message.body().deserialize::<(u32, u32)>() {
                    self.notes.remove(id);
                }
            }
            Some("ActionInvoked") => {
                if let Ok((id, "default")) = message.body().deserialize::<(u32, &str)>()
                    && let Some(note) = self.notes.remove(id)
                    && let Some(target) = note.target
                    && let Ok(Ok(owner)) = tokio::time::timeout(TIMEOUT, self.owner(false)).await
                    && self.owner.as_ref() == Some(&owner)
                {
                    let mut ids = self.notes.take_tab(&target.tab);
                    ids.push(id);
                    let _ = events.try_send(Event::Activate(target));
                    let _ = tokio::time::timeout(TIMEOUT, self.close(ids)).await;
                }
            }
            _ => {}
        }
    }
}

async fn worker(mut commands: mpsc::Receiver<Command>, events: async_channel::Sender<Event>) {
    let mut bus: Option<Bus> = None;
    loop {
        let command = if let Some(connection) = bus.as_mut() {
            tokio::select! {
                command = commands.recv() => command,
                signal = connection.signals.next() => {
                    match signal {
                        Some(Ok(message)) => connection.signal(message, &events).await,
                        _ => bus = None,
                    }
                    continue;
                }
            }
        } else {
            commands.recv().await
        };
        let Some(command) = command else { return };
        if let Command::Seen(tab) = command {
            if let Some(connection) = bus.as_mut() {
                let ids = connection.notes.take_tab(&tab);
                let _ = tokio::time::timeout(TIMEOUT, connection.close(ids)).await;
            }
            continue;
        }
        let check = matches!(&command, Command::Check);
        let test = matches!(&command, Command::Test);
        let outcome = tokio::time::timeout(TIMEOUT, async {
            if bus.is_none() {
                bus = Some(Bus::connect().await?);
            }
            let bus = bus.as_mut().ok_or(zbus::Error::Failure(
                "Notification bus is unavailable".into(),
            ))?;
            match command {
                Command::Check => {
                    let proxy = bus.proxy(true).await?;
                    let (name, _, _, _): (String, String, String, String) =
                        proxy.call("GetServerInformation", &()).await?;
                    Ok(name)
                }
                Command::Test => {
                    bus.post(Notice {
                        title: "Rexorz test notification".into(),
                        body: "Desktop notifications can reach this desktop.".into(),
                        kind: Kind::Test,
                        target: None,
                    })
                    .await?;
                    Ok(String::new())
                }
                Command::Send(notice) => {
                    bus.post(notice).await?;
                    Ok(String::new())
                }
                Command::Seen(_) => unreachable!(),
            }
        });
        let result = match outcome.await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(describe_error(error)),
            Err(_) => Err("The notification service did not respond".into()),
        };
        if check {
            let _ = tokio::time::timeout(TIMEOUT, events.send(Event::Checked(result))).await;
        } else if test {
            let _ =
                tokio::time::timeout(TIMEOUT, events.send(Event::Tested(result.map(|_| ())))).await;
        }
    }
}

fn describe_error(error: zbus::Error) -> String {
    match error {
        zbus::Error::FDO(error)
            if matches!(
                *error,
                zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)
            ) =>
        {
            "No desktop notification service found".into()
        }
        error => error.to_string(),
    }
}
