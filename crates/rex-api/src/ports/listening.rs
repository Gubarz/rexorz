use crate::connection::{
    RequestRejected, WorkspaceControl, control_socket_with_revision, revision,
};
use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, MissedTickBehavior, interval_at, timeout},
};

pub const MIN_REVISION: u64 = revision::LISTENING_PORTS;
pub const MAX_PANES: usize = 64;
const EVENTS_REVISION: u64 = 16;
const MAX_PORTS: usize = 128;
const TERMINAL: &str = "com.superlogical.terminal";
const PORTS: &str = "com.superlogical.terminal.ports";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Complete,
    Partial,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListeningPort {
    address: SocketAddr,
    zone: Option<String>,
    pub process: Option<String>,
}

impl ListeningPort {
    pub fn bind_address(&self) -> String {
        self.zone.as_ref().map_or_else(
            || self.address.to_string(),
            |zone| format!("[{}%{zone}]:{}", self.address.ip(), self.address.port()),
        )
    }

    pub fn loopback_url(&self, secure: bool) -> Option<String> {
        if self.zone.is_some() {
            return None;
        }
        let host = match self.address.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
            ip if ip.is_loopback() => ip,
            _ => return None,
        };
        let scheme = if secure { "https" } else { "http" };
        Some(format!(
            "{scheme}://{}/",
            SocketAddr::new(host, self.address.port())
        ))
    }

    pub fn suggests_https(&self) -> bool {
        matches!(self.address.port(), 443 | 8443)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortReport {
    pub status: Status,
    pub ports: Vec<ListeningPort>,
}

fn wire_address(text: &str, port: u16) -> Option<(SocketAddr, Option<String>)> {
    let (host, zone) = text
        .split_once('%')
        .map_or((text, None), |(host, zone)| (host, Some(zone)));
    let ip: IpAddr = host.parse().ok()?;
    if let Some(zone) = zone {
        if !ip.is_ipv6()
            || zone.is_empty()
            || zone.len() > 16
            || !zone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return None;
        }
        Some((SocketAddr::new(ip, port), Some(zone.into())))
    } else {
        Some((SocketAddr::new(ip.to_canonical(), port), None))
    }
}

fn process_name(value: &Value) -> Option<String> {
    ["script", "argv0", "name"]
        .into_iter()
        .filter_map(|key| value[key].as_str())
        .find_map(|path| {
            let name = path
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()?
                .trim();
            if name.is_empty()
                || name.len() > 160
                || name.chars().any(|ch| {
                    ch.is_control()
                        || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
            {
                return None;
            }
            Some(name.to_owned())
        })
}

impl PortReport {
    const UNAVAILABLE: Self = Self {
        status: Status::Unavailable,
        ports: Vec::new(),
    };

    fn parse(value: &Value) -> Self {
        if value["status"] == "unsupported" {
            return Self::UNAVAILABLE;
        }
        let mut status =
            if value["status"] == "ok" && !value["truncated"].as_bool().unwrap_or_default() {
                Status::Complete
            } else {
                Status::Partial
            };
        let Some(entries) = value["ports"].as_array() else {
            return Self {
                status: Status::Partial,
                ports: Vec::new(),
            };
        };
        let mut processes = HashMap::new();
        if let Some(rows) = value["processes"].as_array() {
            for row in rows.iter().take(MAX_PORTS * 4) {
                if let Some((pid, name)) = row["pid"].as_u64().zip(process_name(row)) {
                    processes.insert(pid, name);
                }
            }
        }
        let mut ports: Vec<ListeningPort> = Vec::new();
        let mut positions = HashMap::new();
        for row in entries {
            if row["protocol"] != "tcp" {
                continue;
            }
            let Some(port) = row["port"]
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|n| *n > 0)
            else {
                status = Status::Partial;
                continue;
            };
            let Some((address, zone)) = row["address"]
                .as_str()
                .and_then(|text| wire_address(text, port))
            else {
                status = Status::Partial;
                continue;
            };
            let process = row["pid"]
                .as_u64()
                .and_then(|pid| processes.get(&pid))
                .cloned();
            let key = (address, zone.clone());
            if let Some(&index) = positions.get(&key) {
                let item: &mut ListeningPort = &mut ports[index];
                if item.process.is_none() {
                    item.process = process;
                }
            } else if ports.len() == MAX_PORTS {
                status = Status::Partial;
            } else {
                positions.insert(key, ports.len());
                ports.push(ListeningPort {
                    address,
                    zone,
                    process,
                });
            }
        }
        ports.sort_unstable_by(|left, right| {
            (left.address.port(), left.address.ip(), &left.zone).cmp(&(
                right.address.port(),
                right.address.ip(),
                &right.zone,
            ))
        });
        Self { status, ports }
    }
}

pub type Reports = HashMap<String, PortReport>;

fn publish(
    updates: &watch::Sender<Reports>,
    versions: &mut HashMap<String, u64>,
    block: String,
    seq: u64,
    report: PortReport,
    event: bool,
) {
    if versions
        .get(&block)
        .is_some_and(|old| seq < *old || event && seq == *old)
    {
        return;
    }
    versions.insert(block.clone(), seq);
    updates.send_if_modified(|reports| {
        if reports.get(&block) == Some(&report) {
            return false;
        }
        reports.insert(block, report);
        true
    });
}

fn port_event<'a>(frame: &'a Value, session: &str) -> Option<(&'a str, u64, &'a Value)> {
    let envelope = &frame["payload"];
    let owner = &envelope["payload"];
    let event = &owner["event"];
    let data = &event["payload"];
    if frame["type"] != "event"
        || envelope["type"] != "session_event"
        || owner["session_id"] != session
        || event["type"] != "block_event"
        || data["creator_name"] != TERMINAL
        || data["name"] != "ports_changed"
    {
        return None;
    }
    Some((
        data["block_id"].as_str()?,
        frame["seq"].as_u64()?,
        &data["payload"],
    ))
}

fn enqueue(queue: &mut VecDeque<String>, sources: &[String], in_flight: &HashSet<String>) {
    for block in sources.iter().take(MAX_PANES) {
        if !in_flight.contains(block) && !queue.contains(block) {
            queue.push_back(block.clone());
        }
    }
}

pub async fn watch(
    path: &Path,
    session: &str,
    mut targets: watch::Receiver<Vec<String>>,
    updates: watch::Sender<Reports>,
) -> Result<()> {
    let (socket, revision) = timeout(
        Duration::from_secs(5),
        control_socket_with_revision(path, "cli", "rex-listening-ports"),
    )
    .await??;
    ensure!(
        revision >= MIN_REVISION,
        "Listening ports require Rex API revision {MIN_REVISION}"
    );
    let mut control = WorkspaceControl::new(socket, revision);
    control
        .request(
            "attach-ports".into(),
            "session.attach",
            json!({"session_id":session}),
            |_| {},
        )
        .await?;
    let refresh_every = Duration::from_secs(if revision >= EVENTS_REVISION { 30 } else { 5 });
    let mut refresh = interval_at(Instant::now() + refresh_every, refresh_every);
    refresh.set_missed_tick_behavior(MissedTickBehavior::Skip);

    let mut queue = VecDeque::new();
    let mut in_flight = HashSet::new();
    let mut versions = HashMap::new();
    let mut requests = FuturesUnordered::new();
    let mut request_id = 0_u64;
    enqueue(&mut queue, &targets.borrow_and_update(), &in_flight);
    loop {
        while requests.len() < 4
            && let Some(block) = queue.pop_front()
        {
            request_id += 1;
            let reply = control.start_snapshot(
                request_id,
                PORTS,
                json!({"session_id":session,"block_id":&block,"args":{}}),
            )?;
            in_flight.insert(block.clone());
            requests.push(async move { (block, reply.await) });
        }
        tokio::select! {
            changed = targets.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                let sources = targets.borrow_and_update();
                queue.retain(|id| sources.contains(id));
                versions.retain(|id, _| sources.contains(id));
                updates.send_if_modified(|reports| {
                    let previous = reports.len();
                    reports.retain(|id, _| sources.contains(id));
                    reports.len() != previous
                });
                for id in sources.iter().take(MAX_PANES).filter(|id| !versions.contains_key(*id)) {
                    if !in_flight.contains(id) && !queue.contains(id) {
                        queue.push_back(id.clone());
                    }
                }
            }
            Some((block, reply)) = requests.next() => {
                in_flight.remove(&block);
                if !targets.borrow().contains(&block) {
                    continue;
                }
                match reply {
                    Ok((seq, value)) => publish(&updates, &mut versions, block, seq, PortReport::parse(&value), false),
                    Err(error) if error.is::<RequestRejected>() => {
                        publish(&updates, &mut versions, block, 0, PortReport::UNAVAILABLE, false);
                    }
                    Err(error) => return Err(error),
                }
            }
            event = control.next_event() => {
                let event = event?;
                if revision >= EVENTS_REVISION
                    && let Some((block, seq, value)) = port_event(&event, session)
                    && targets.borrow().iter().any(|id| id == block)
                {
                    publish(&updates, &mut versions, block.into(), seq, PortReport::parse(value), true);
                }
            }
            _ = refresh.tick() => enqueue(&mut queue, &targets.borrow(), &in_flight),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_use_safe_sorted_addresses_and_process_labels() {
        let report = PortReport::parse(&json!({
            "status":"ok",
            "ports":[
                {"protocol":"tcp", "port":8000,"address":"::ffff:127.0.0.2"},
                {"protocol":"tcp", "port":8000,"address":"127.0.0.2","pid":5},
                {"protocol":"udp", "port":53,"address":"0.0.0.0"},
                {"protocol":"tcp", "port":80,"address":"::%eth0"},
                {"protocol":"tcp", "port":81,"address":"0.0.0.0"},
                {"protocol":"tcp", "port":82,"address":"198.51.100.0"},
                {"protocol":"tcp", "port":0,"address":"0.0.0.0"},
                {"protocol":"tcp", "port":1,"address":"::%bad/zone"}
            ],
            "processes":[{"pid":5, "script": "/dev/\u{001b}[malice", "name":"python3"}]
        }));
        assert_eq!(report.status, Status::Partial);
        let addresses: Vec<_> = report
            .ports
            .iter()
            .map(ListeningPort::bind_address)
            .collect();
        assert_eq!(
            addresses,
            [
                "[::%eth0]:80",
                "0.0.0.0:81",
                "198.51.100.0:82",
                "127.0.0.2:8000"
            ]
        );
        assert_eq!(report.ports[0].loopback_url(false), None);
        assert_eq!(
            report.ports[1].loopback_url(false).as_deref(),
            Some("http://127.0.0.1:81/")
        );
        assert_eq!(report.ports[2].loopback_url(false), None);
        assert_eq!(report.ports[3].process.as_deref(), Some("python3"));
    }

    #[test]
    fn stale_events_cannot_replace_a_snapshot() {
        let (reports, observed) = watch::channel(HashMap::new());
        let mut versions = HashMap::new();
        let frame = json!({"type":"event","seq":8,"payload":{
            "type":"session_event","payload":{"session_id":"a","event":{"type":"block_event",
            "payload":{"creator_name": TERMINAL,"name":"ports_changed","block_id":"p",
            "payload":{"status":"ok","ports":[]}}}}
        }});
        assert!(port_event(&frame, "b").is_none());
        let Some((block, seq, value)) = port_event(&frame, "a") else {
            panic!("missing listener change");
        };
        let event = PortReport::parse(value);
        publish(
            &reports,
            &mut versions,
            block.into(),
            seq,
            event.clone(),
            true,
        );
        publish(
            &reports,
            &mut versions,
            block.into(),
            7,
            PortReport::UNAVAILABLE,
            false,
        );
        assert_eq!(observed.borrow().get(block), Some(&event));
        publish(
            &reports,
            &mut versions,
            block.into(),
            8,
            PortReport::UNAVAILABLE,
            false,
        );
        publish(&reports, &mut versions, block.into(), 8, event, true);
        assert_eq!(observed.borrow().get(block), Some(&PortReport::UNAVAILABLE));
    }
}
