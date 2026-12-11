use super::ProgramStatus;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};

const MAX_PENDING: usize = 64;
const MAX_RECORDS: usize = 256;

enum Change {
    Blocked { id: String, app: String, at: String },
    Removed(Vec<String>),
}

impl Change {
    fn from_event(name: &str, payload: &Value) -> Option<Self> {
        match name {
            "program_status_changed" => {
                let id = payload["id"].as_str().unwrap_or_default().to_owned();
                let record = &payload["record"];
                if record["state"].as_str()? != "blocked" {
                    return Some(Self::Removed(vec![id]));
                }
                Some(Self::Blocked {
                    id,
                    app: record["effective_app"].as_str().unwrap_or_default().into(),
                    at: record["updated_at"].as_str()?.into(),
                })
            }
            "program_status_removed" => Some(Self::Removed(
                payload["ids"]
                    .as_array()?
                    .iter()
                    .take(MAX_RECORDS)
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect(),
            )),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Pending {
    changes: VecDeque<(u64, Change)>,
    missed_at: Option<u64>,
}

impl Pending {
    pub(super) fn observe(&mut self, seq: u64, name: &str, payload: &Value) {
        let Some(change) = Change::from_event(name, payload) else {
            return;
        };
        if self.changes.len() == MAX_PENDING {
            self.missed_at = self.changes.pop_front().map(|(seq, _)| seq);
        }
        self.changes.push_back((seq, change));
    }

    pub(super) fn reconcile(
        &mut self,
        through: u64,
        before: &[ProgramStatus],
        snapshot: &mut [ProgramStatus],
    ) -> bool {
        let missing = self.missed_at.is_some_and(|seq| seq <= through);
        if missing {
            self.missed_at = None;
        }
        let before = if missing { &[] } else { before };
        let mut waiting = blocked_records(before);
        while self.changes.front().is_some_and(|(seq, _)| *seq <= through) {
            match self.changes.pop_front() {
                Some((_, Change::Removed(ids))) => {
                    for id in ids {
                        waiting.remove(&id);
                    }
                }
                Some((_, Change::Blocked { id, app, at })) => {
                    let entry = waiting
                        .entry(id)
                        .or_insert_with(|| (app.clone(), at.clone()));
                    if entry.0 != app {
                        *entry = (app, at);
                    }
                }
                None => break,
            }
        }
        install_times(snapshot, &waiting);
        self.changes.is_empty() && self.missed_at.is_none()
    }
}

fn blocked_records(before: &[ProgramStatus]) -> HashMap<String, (String, String)> {
    before
        .iter()
        .filter(|record| record.state == "blocked")
        .map(|record| {
            (
                record.id.clone(),
                (
                    record.effective_app.clone(),
                    record.blocked_since().to_owned(),
                ),
            )
        })
        .collect()
}

fn install_times(snapshot: &mut [ProgramStatus], waiting: &HashMap<String, (String, String)>) {
    for record in snapshot
        .iter_mut()
        .filter(|record| record.state == "blocked")
    {
        record.blocked_since = waiting
            .get(&record.id)
            .filter(|(app, at)| *app == record.effective_app && *at != record.updated_at)
            .map(|(_, at)| at.clone());
    }
}

pub(super) fn retain_times(before: &[ProgramStatus], snapshot: &mut [ProgramStatus]) {
    install_times(snapshot, &blocked_records(before));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn report(app: &str, at: &str) -> ProgramStatus {
        ProgramStatus {
            id: "question".into(),
            state: "blocked".into(),
            effective_app: app.into(),
            updated_at: at.into(),
            ..Default::default()
        }
    }

    fn collect(pending: &mut Pending, seq: u64, app: &str, at: &str) {
        pending.observe(
            seq,
            "program_status_changed",
            &json!({"id":"question","record":{"state":"blocked","effective_app":app,"updated_at":at}}),
        );
    }

    #[test]
    fn reconciles_coalesced_transitions_and_leaves_later_updates_pending() {
        let mut pending = Pending::default();
        let before = [report("codex", "first")];
        collect(&mut pending, 5, "codex", "update");
        pending.observe(6, "program_status_removed", &json!({"ids":["question"]}));
        collect(&mut pending, 7, "codex", "reopened");
        collect(&mut pending, 8, "codex", "later");

        let mut update = [report("codex", "update")];
        assert!(!pending.reconcile(5, &before, &mut update));
        assert_eq!(update[0].blocked_since(), "first");
        let mut reopened = [report("codex", "later")];
        assert!(pending.reconcile(8, &update, &mut reopened));
        assert_eq!(reopened[0].blocked_since(), "reopened");

        let mut next_app = [report("pi", "new app")];
        retain_times(&reopened, &mut next_app);
        assert_eq!(next_app[0].blocked_since(), "new app");
    }
}
