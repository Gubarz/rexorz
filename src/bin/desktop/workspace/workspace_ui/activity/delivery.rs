use super::{Activity, Effects, Row, Target, rows};
use crate::{config::preferences::Preferences, workspace::workspace_ui::label};
use rex_api::workspace::{DesktopNotification, WorkspaceState};
use rex_config::options::activity as opt;
use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Mutex,
};

struct WindowFacts<'a> {
    active: Option<Target>,
    previous: Option<&'a str>,
    visible: Option<(&'a Path, &'a str)>,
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

impl Activity {
    pub(super) fn plan_snapshot(
        &mut self,
        state: &WorkspaceState,
        socket: &Path,
        host: &str,
        active_tab: Option<String>,
        visible: Option<(&Path, &str)>,
        prefs: &Preferences,
    ) -> (bool, DeliveryPlan) {
        self.collapsed.retain(|id| {
            state
                .sessions
                .iter()
                .any(|session| session.session_id == *id)
        });
        let entries = rows(
            state,
            prefs.flag(rex_config::options::terminal::PREFER_GENERATED),
        );
        let changed = self.capture(&entries) || !self.initialized;
        let tabs: HashSet<_> = state
            .sessions
            .iter()
            .filter_map(|s| state.session_view(&s.session_id))
            .flat_map(|v| &v.windows)
            .map(|t| t.window_id.clone())
            .collect();
        let active = active_tab
            .zip(state.view.as_ref())
            .map(|(tab, view)| Target::tab(view.session_id.clone(), tab));
        let previous = self.last_seen_tab.clone();
        let effects = self.observe(
            &entries,
            &tabs,
            active.as_ref().map(|tab| tab.tab.clone()),
            prefs,
        );
        let delivery = plan_deliveries(
            effects,
            WindowFacts {
                active,
                previous: previous.as_deref(),
                visible,
            },
            socket,
            host,
            prefs.integer(opt::VOLUME),
        );
        (changed, delivery)
    }

    pub(super) fn terminal_alerts(
        &mut self,
        state: &WorkspaceState,
        notifications: Vec<DesktopNotification>,
        deliver: bool,
        muted_tabs: &BTreeSet<String>,
    ) -> Vec<(String, String, Target)> {
        let mut alerts = Vec::new();
        for event in notifications {
            if event.seq <= self.last_event {
                continue;
            }
            self.last_event = event.seq;
            if !deliver {
                continue;
            }
            let target = state.session_view(&event.session).and_then(|v| {
                v.windows.iter().find(|w| {
                    w.layers
                        .iter()
                        .flat_map(|l| &l.blocks)
                        .any(|b| b.block_id == event.block)
                })
            });
            if let Some(tab) = target
                && !muted_tabs.contains(&tab.window_id)
            {
                alerts.push((
                    label(&event.title, "Rexorz"),
                    event.body,
                    Target {
                        session: event.session,
                        tab: tab.window_id.clone(),
                        block: event.block,
                    },
                ));
            }
        }
        alerts
    }
}

fn plan_deliveries(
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
            .filter(|row| windows.visible != Some((socket, row.target.tab.as_str())))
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
    use rex_api::workspace::ProgramStatus;
    use serde_json::json;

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
                prefs.activity.muted_tabs.insert(row.target.tab.clone());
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
                    visible: case
                        .visible_elsewhere
                        .then_some((Path::new("/first.sock"), row.target.tab.as_str())),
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
    fn visible_tab_does_not_silence_another_host_with_the_same_tab_id() {
        let row = task();
        let origin = Path::new("/background.sock");
        let plan = plan_deliveries(
            Effects {
                alerts: vec![row.clone()],
                ..Default::default()
            },
            WindowFacts {
                active: None,
                previous: None,
                visible: Some((Path::new("/active.sock"), &row.target.tab)),
            },
            origin,
            "Background",
            0,
        );
        assert!(plan.clear_alert.is_none());
        assert_eq!(plan.alerts.len(), 1);
        assert_eq!(plan.alerts[0].key.socket, origin);
        assert!(plan.alerts[0].body.ends_with("Background"));
    }

    fn snapshot(tab: &str) -> WorkspaceState {
        let mut state = WorkspaceState::default();
        state.sessions.push(rex_api::workspace::SessionInfo {
            session_id: "session".into(),
            label: "Session".into(),
        });
        state.view = Some(
            serde_json::from_value(json!({
                "session_id": "session", "revision": 1,
                "windows": [{"window_id":tab,"layers":[{
                    "layer_id":"layer", "kind":"tiled", "bounds":[0,0,1,1],
                    "blocks":[{"block_id":"block"}]
                }]}]
            }))
            .unwrap(),
        );
        state
    }

    #[test]
    fn background_snapshots_cannot_clear_alerts_for_a_selected_tab() {
        let state = snapshot("same-id");
        let prefs = Preferences::default();
        let mut active = Activity::default();
        let mut background = Activity::default();
        let visible = Some((Path::new("/active.sock"), "same-id"));
        let (_, first) = active.plan_snapshot(
            &state,
            Path::new("/active.sock"),
            "Active",
            Some("same-id".to_owned()),
            visible,
            &prefs,
        );
        assert_eq!(first.clear_alert.unwrap().session, "session");
        let (_, next) = background.plan_snapshot(
            &state,
            Path::new("/background.sock"),
            "Background",
            None,
            visible,
            &prefs,
        );
        assert!(next.clear_alert.is_none());
        assert!(background.last_seen_tab.is_none());
        assert_eq!(active.last_seen_tab.as_deref(), Some("same-id"));
    }

    #[test]
    fn terminal_sequence_and_destination_belong_to_the_originating_host() {
        let event = DesktopNotification {
            seq: 1,
            session: "session".into(),
            block: "block".into(),
            title: "Title".into(),
            body: "Body".into(),
        };
        let mut active = Activity::default();
        let mut background = Activity::default();
        let muted = BTreeSet::new();
        let state = snapshot("background");
        let alerts =
            background.terminal_alerts(&state, vec![event.clone(), event.clone()], true, &muted);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].2.tab, "background");
        assert_eq!(background.last_event, 1);
        assert_eq!(active.last_event, 0);
        let alerts = active.terminal_alerts(&snapshot("active"), vec![event], true, &muted);
        assert_eq!(alerts[0].2.tab, "active");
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
