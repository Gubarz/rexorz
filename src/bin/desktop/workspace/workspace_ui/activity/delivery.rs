use super::{Effects, Row, Target};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub(super) struct WindowFacts<'a> {
    pub(super) active: Option<Target>,
    pub(super) previous: Option<&'a str>,
    pub(super) visible: Option<&'a str>,
}

pub(super) struct DeliveryPlan {
    pub(super) seen: Vec<(String, String)>,
    pub(super) clear_alert: Option<Target>,
    pub(super) alerts: Vec<Alert>,
    pub(super) sounds: Vec<Sound>,
}

pub(super) struct Alert {
    pub(super) key: DeliveryKey,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) target: Target,
    pub(super) urgent: bool,
}

pub(super) struct Sound {
    pub(super) key: DeliveryKey,
    pub(super) state: String,
    pub(super) volume: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    Alert,
    Sound,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct DeliveryKey {
    socket: PathBuf,
    block: String,
    record: String,
    updated_at: String,
    channel: Channel,
}

impl DeliveryKey {
    fn new(socket: &Path, row: &Row, channel: Channel) -> Self {
        Self {
            socket: socket.to_owned(),
            block: row.target.block.clone(),
            record: row.record.id.clone(),
            updated_at: row.record.updated_at.clone(),
            channel,
        }
    }
}

pub(super) fn plan_deliveries(
    effects: Effects,
    windows: WindowFacts<'_>,
    socket: &Path,
    host: &str,
    volume: i64,
) -> DeliveryPlan {
    DeliveryPlan {
        seen: effects.seen,
        clear_alert: windows
            .active
            .filter(|tab| Some(tab.tab.as_str()) != windows.previous),
        alerts: effects
            .alerts
            .into_iter()
            .filter(|row| windows.visible != Some(row.target.tab.as_str()))
            .map(|row| alert(row, socket, host))
            .collect(),
        sounds: effects
            .sounds
            .into_iter()
            .filter(|_| volume > 0)
            .map(|row| Sound {
                key: DeliveryKey::new(socket, &row, Channel::Sound),
                state: row.record.state,
                volume,
            })
            .collect(),
    }
}

fn alert(row: Row, socket: &Path, host: &str) -> Alert {
    let (status, urgent) = match row.record.state.as_str() {
        "blocked" => ("needs input", true),
        "error" => ("failed", true),
        "done" => ("finished", false),
        _ => ("working", false),
    };
    let agent = if row.record.effective_app.is_empty() {
        &row.pane_name
    } else {
        &row.record.effective_app
    };
    let place = [
        row.session_name.as_str(),
        row.tab_name.as_deref().unwrap_or(row.pane_name.as_str()),
        host,
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let detail = if row.record.msg.is_empty() {
        &row.record.title
    } else {
        &row.record.msg
    };
    let body = if detail.is_empty() {
        place
    } else {
        format!("{detail}\n{place}")
    };
    Alert {
        key: DeliveryKey::new(socket, &row, Channel::Alert),
        title: format!("{agent} {status}"),
        body,
        target: row.target,
        urgent,
    }
}

#[derive(Default)]
struct DeliveryClaims(VecDeque<DeliveryKey>);

impl DeliveryClaims {
    fn claim(&mut self, key: DeliveryKey) -> bool {
        if self.0.contains(&key) {
            return false;
        }
        if self.0.len() == 512 {
            self.0.pop_front();
        }
        self.0.push_back(key);
        true
    }
}

pub(super) fn claim_delivery(key: DeliveryKey) -> bool {
    static RECENT: Mutex<DeliveryClaims> = Mutex::new(DeliveryClaims(VecDeque::new()));
    RECENT
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .claim(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        settings::options::activity as opt,
        workspace::workspace_ui::{Preferences, activity::Activity},
    };
    use rex_api::workspace::ProgramStatus;
    use serde_json::json;
    use std::collections::HashSet;

    fn task() -> Row {
        Row {
            target: Target {
                session: "session".into(),
                tab: "tab".into(),
                block: "block:1".into(),
            },
            session_name: "Session".into(),
            tab_name: None,
            pane_name: "Shell".into(),
            record: ProgramStatus {
                id: "review".into(),
                state: "blocked".into(),
                msg: "Review changes".into(),
                updated_at: "2026-11-25T10:00:00Z".into(),
                ..Default::default()
            },
            mirrors_task: false,
        }
    }

    #[test]
    fn plans_seen_alerts_and_sounds_from_activity_and_window_facts() {
        let row = task();
        let tabs = HashSet::from([row.target.tab.clone()]);
        struct Case {
            name: &'static str,
            initialized: bool,
            muted: bool,
            active: bool,
            visible_elsewhere: bool,
            volume: i64,
            expected: [usize; 4],
        }
        for case in [
            Case {
                name: "first snapshot",
                initialized: false,
                muted: false,
                active: false,
                visible_elsewhere: false,
                volume: 50,
                expected: [0, 0, 0, 0],
            },
            Case {
                name: "muted tab",
                initialized: true,
                muted: true,
                active: false,
                visible_elsewhere: false,
                volume: 50,
                expected: [0, 0, 0, 0],
            },
            Case {
                name: "visible in another window",
                initialized: true,
                muted: false,
                active: false,
                visible_elsewhere: true,
                volume: 50,
                expected: [0, 0, 0, 1],
            },
            Case {
                name: "newly active tab",
                initialized: true,
                muted: false,
                active: true,
                visible_elsewhere: false,
                volume: 50,
                expected: [1, 1, 0, 1],
            },
            Case {
                name: "notification with sound volume at zero",
                initialized: true,
                muted: false,
                active: false,
                visible_elsewhere: false,
                volume: 0,
                expected: [0, 0, 1, 0],
            },
        ] {
            let mut activity = Activity::default();
            let mut prefs: Preferences = serde_json::from_value(json!({
                "options": { (opt::SOUND): true }
            }))
            .unwrap();
            if case.muted {
                prefs.muted_tabs.insert(row.target.tab.clone());
            }
            if case.initialized {
                activity.observe(&[], &tabs, None, &prefs);
            }
            let active = case.active.then(|| row.target.clone());
            let effects = activity.observe(
                std::slice::from_ref(&row),
                &tabs,
                active.as_ref().map(|tab| tab.tab.clone()),
                &prefs,
            );
            let plan = plan_deliveries(
                effects,
                WindowFacts {
                    active,
                    previous: None,
                    visible: case.visible_elsewhere.then_some(row.target.tab.as_str()),
                },
                Path::new("/first.sock"),
                "Host",
                case.volume,
            );
            assert_eq!(
                [
                    plan.seen.len(),
                    usize::from(plan.clear_alert.is_some()),
                    plan.alerts.len(),
                    plan.sounds.len()
                ],
                case.expected,
                "{}",
                case.name
            );
            if let Some(target) = plan.clear_alert {
                assert_eq!(target.tab, row.target.tab);
                assert_eq!(target.session, row.target.session);
            }
        }
    }

    #[test]
    fn claim_is_shared_by_windows_and_scoped_by_host_and_channel() {
        let row = task();
        let plan = |socket: &str| {
            plan_deliveries(
                Effects {
                    alerts: vec![row.clone()],
                    sounds: vec![row.clone()],
                    ..Default::default()
                },
                WindowFacts {
                    active: None,
                    previous: None,
                    visible: None,
                },
                Path::new(socket),
                "Host",
                50,
            )
        };
        let mut claims = DeliveryClaims::default();
        for (socket, expected) in [
            ("/first.sock", true),
            ("/first.sock", false),
            ("/second.sock", true),
        ] {
            let DeliveryPlan { alerts, sounds, .. } = plan(socket);
            assert_eq!(
                claims.claim(alerts.into_iter().next().unwrap().key),
                expected
            );
            assert_eq!(
                claims.claim(sounds.into_iter().next().unwrap().key),
                expected
            );
        }
    }
}
