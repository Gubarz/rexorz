//! Follow the remote terminal that printed a browser link.
use crate::connection::{
    RequestRejected, Socket, control_socket_with_revision, read_json, request_with_events, revision,
};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::Path,
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout, timeout_at};

const TERMINAL: &str = "com.superlogical.terminal";
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_GRACE: Duration = Duration::from_millis(1500);
// Servers back off their own port scans when a terminal is quiet. Refresh only
// while a listener is known to belong to the terminal, including after reconnect.
const REFRESH: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
pub struct Listener {
    /// None denotes localhost, which can resolve to either address family.
    pub address: Option<IpAddr>,
    pub port: u16,
}

impl Listener {
    fn present(&self, report: &Value) -> Option<bool> {
        let ports = report["ports"].as_array()?;
        if !matches!(report["status"].as_str(), Some("ok" | "partial")) {
            return None;
        }
        let mut all_valid = true;
        for entry in ports {
            let (Some(port), Some(protocol), Some(ip)) = (
                entry["port"].as_u64(),
                entry["protocol"].as_str(),
                entry["address"].as_str(),
            ) else {
                all_valid = false;
                continue;
            };
            if port != u64::from(self.port) || protocol != "tcp" {
                continue;
            }
            // Link-local IPv6 literals can include a zone in the server report.
            let Ok(ip) = ip.split('%').next()?.parse::<IpAddr>() else {
                all_valid = false;
                continue;
            };
            let ip = ip.to_canonical();
            let matches = match self.address {
                Some(target) => {
                    // An IPv6 wildcard may be dual-stack or IPv6-only.
                    if target.is_ipv4() && ip == Ipv6Addr::UNSPECIFIED {
                        all_valid = false;
                    }
                    ip == target || ip.is_unspecified() && ip.is_ipv4() == target.is_ipv4()
                }
                None => {
                    ip == Ipv4Addr::LOCALHOST || ip == Ipv6Addr::LOCALHOST || ip.is_unspecified()
                }
            };
            if matches {
                return Some(true);
            }
        }
        (all_valid
            && report["status"] == "ok"
            && report.get("truncated").is_none_or(|v| v == false))
        .then_some(false)
    }
}

struct Watch<'a> {
    session: &'a str,
    block: &'a str,
    listener: Listener,
    owned: bool,
    failures: u8,
}

impl Watch<'_> {
    fn event(&mut self, frame: &Value) -> bool {
        let event = &frame["payload"];
        let data = &event["payload"];
        if data["session_id"] != self.session {
            return false;
        }
        if event["type"] == "session_destroyed" {
            return self.owned;
        }
        let event = &data["event"];
        let block = &event["payload"];
        if block["block_id"] != self.block {
            return false;
        }
        if event["type"] == "block_closed" {
            return self.owned;
        }
        if event["type"] == "block_event"
            && block["creator_name"] == TERMINAL
            && block["name"] == "ports_changed"
        {
            match self.listener.present(&block["payload"]) {
                Some(true) => {
                    self.owned = true;
                    self.failures = 0;
                }
                Some(false) => return self.owned,
                None => {}
            }
        }
        false
    }

    async fn follow(&mut self, path: &Path, startup_until: Instant) -> Result<bool> {
        let (mut socket, revision) = timeout(
            QUERY_TIMEOUT,
            control_socket_with_revision(path, "cli", "rex-port-watch"),
        )
        .await??;
        if revision < revision::LISTENING_PORTS {
            return Ok(self.owned);
        }
        // Attaching to one session delivers its live block events.
        let args = json!({"session_id":self.session});
        let attached = timeout(
            QUERY_TIMEOUT,
            request_with_events(&mut socket, "watch", "session.attach", args, |_| {}),
        )
        .await?;
        if attached.as_ref().is_err_and(source_missing) {
            return Ok(self.owned);
        }
        attached?;
        // An owned pane may have closed during a disconnect.
        if self.owned {
            let args = json!({"session_id":self.session,"block_id":self.block});
            let result = timeout(
                QUERY_TIMEOUT,
                request_with_events(
                    &mut socket,
                    "describe",
                    "session.describe_block",
                    args,
                    |_| {},
                ),
            )
            .await?;
            if result.as_ref().is_err_and(source_missing) {
                return Ok(true);
            }
            result?;
        }
        loop {
            if let Some(ended) = self.refresh(&mut socket).await?
                && (ended || Instant::now() >= startup_until)
            {
                return Ok(ended);
            }
            let refresh_at = if self.owned {
                Instant::now() + REFRESH
            } else {
                startup_until
            };
            while Instant::now() < refresh_at
                && let Ok(frame) = timeout_at(refresh_at, read_json(&mut socket)).await
            {
                if self.event(&frame?) {
                    return Ok(true);
                }
            }
        }
    }

    async fn refresh(&mut self, socket: &mut Socket) -> Result<Option<bool>> {
        let args = json!({"session_id":self.session,"block_id":self.block,"args":{}});
        let mut ended = false;
        let snapshot = timeout(
            QUERY_TIMEOUT,
            request_with_events(
                socket,
                "ports",
                "com.superlogical.terminal.ports",
                args,
                |event| ended |= self.event(event),
            ),
        )
        .await?;
        if ended || snapshot.as_ref().is_err_and(source_missing) {
            return Ok(Some(self.owned));
        }
        match self.listener.present(&snapshot?.1) {
            Some(true) => {
                self.owned = true;
                self.failures = 0;
            }
            Some(false) => return Ok(Some(self.owned)),
            None if !self.owned => return Ok(Some(false)),
            None => {}
        }
        Ok(None)
    }
}

fn source_missing(error: &anyhow::Error) -> bool {
    error.downcast_ref::<RequestRejected>().is_some_and(|err| {
        matches!(
            err.code(),
            Some("not_found" | "block_not_found" | "session_not_found")
        )
    })
}

/// Returns true only after a previously observed listener disappears. The
/// startup grace period covers links printed just before a service binds.
pub async fn until_closed(path: &Path, session: &str, block: &str, listener: Listener) -> bool {
    let mut watch = Watch {
        session,
        block,
        listener,
        owned: false,
        failures: 0,
    };
    let startup_until = Instant::now() + STARTUP_GRACE;
    loop {
        match watch.follow(path, startup_until).await {
            Ok(ended) => return ended,
            Err(error) if source_missing(&error) => return watch.owned,
            Err(error) if error.is::<RequestRejected>() => return false,
            Err(_) if !watch.owned && Instant::now() >= startup_until => return false,
            Err(_) => {
                watch.failures += 1;
                if watch.failures >= 5 {
                    return false;
                }
                sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_and_dual_stack_bindings() {
        let localhost = Listener {
            address: None,
            port: 5173,
        };
        let ipv4 = Listener {
            address: Some(Ipv4Addr::LOCALHOST.into()),
            ..localhost
        };
        let report =
            |ip| json!({"status":"ok","ports":[{"address":ip,"protocol":"tcp","port":5173}]});
        assert_eq!(localhost.present(&report("127.0.0.2")), Some(false));
        assert_eq!(localhost.present(&report("::ffff:127.0.0.1")), Some(true));
        assert_eq!(localhost.present(&report("::")), Some(true));
        assert_eq!(ipv4.present(&report("::")), None);
    }

    #[test]
    fn only_complete_updates_from_the_owning_pane_can_close_the_forward() {
        let mut watch = Watch {
            session: "a",
            block: "shell",
            listener: Listener {
                address: None,
                port: 8001,
            },
            owned: false,
            failures: 4,
        };
        let event = |block, report| {
            json!({"type":"event","payload":{"type":"session_event",
            "payload":{"session_id":"a","event":{"type":"block_event","payload":{
                "creator_name":TERMINAL,"name":"ports_changed","block_id":block,"payload":report
            }}}}})
        };
        let empty = json!({"status":"ok","ports":[]});
        assert!(!watch.event(&event("shell", empty.clone())));
        let open = json!({"status":"ok","ports":[{"port":8001,"address":"::","protocol":"tcp"}]});
        assert!(!watch.event(&event("other", open.clone())));
        assert_eq!(watch.failures, 4);
        assert!(!watch.event(&event("shell", open)));
        assert!(watch.owned);
        assert_eq!(watch.failures, 0);
        assert!(!watch.event(&event("other", empty.clone())));
        assert!(!watch.event(&event("shell", json!({"status":"partial","ports":[]}))));
        assert!(watch.event(&event("shell", empty)));
    }

    #[test]
    fn absence_requires_complete_report_and_ownership_is_specific_to_the_endpoint() {
        let listener = Listener {
            address: Some("127.0.0.2".parse().unwrap()),
            port: 8001,
        };
        let mut data =
            json!({"status":"ok","ports":[{"address":"127.0.0.1","protocol":"tcp","port":8001}]});
        assert_eq!(listener.present(&data), Some(false));
        data["truncated"] = json!(true);
        assert_eq!(listener.present(&data), None);
        data["ports"][0]["address"] = json!("0.0.0.0");
        assert_eq!(listener.present(&data), Some(true));
        data["ports"][0]["port"] = json!(5173);
        data["truncated"] = json!(false);
        data["status"] = json!("partial");
        assert_eq!(listener.present(&data), None);
        assert_eq!(
            listener.present(&json!({"status":"unsupported","ports":[]})),
            None
        );
    }
}
