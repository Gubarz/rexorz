use super::*;
use time::format_description::well_known::Rfc3339;

pub(in crate::workspace::workspace_ui) const JUMP_BLOCKED: &str =
    "client.sidebar.activity.jump_blocked";

fn is_question(record: &ProgramStatus) -> bool {
    record.state == "blocked" && record.kind.as_deref() == Some("question")
}

pub(super) fn blocked_at(record: &ProgramStatus) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(record.blocked_since(), &Rfc3339).ok()
}

pub(super) fn question_parents(records: &[ProgramStatus]) -> HashSet<(&str, &str)> {
    let mut parents = HashSet::new();
    for question in records
        .iter()
        .filter(|record| is_question(record) && !record.id.is_empty())
    {
        let app = question.effective_app.as_str();
        parents.insert((app, ""));
        parents.extend(
            question
                .id
                .match_indices('/')
                .map(|(index, _)| (app, &question.id[..index])),
        );
    }
    parents
}

impl Activity {
    fn oldest_blocked(&self) -> Option<(&Row, OffsetDateTime)> {
        self.latest_rows
            .iter()
            .filter(|row| row.record.state == "blocked" && !row.mirrors_task)
            .filter_map(|row| {
                self.blocked_since
                    .get(&(row.target.block.clone(), row.record.id.clone()))
                    .map(|start| (row, *start))
            })
            .min_by_key(|(row, start)| {
                (
                    *start,
                    &row.target.session,
                    &row.target.tab,
                    &row.target.block,
                    &row.record.id,
                )
            })
    }
}

impl WorkspaceUi {
    pub(super) fn jump_to_oldest_blocked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let attached = self
            .host_connections()
            .filter(|host| host.session.commands.is_some())
            .map(|host| (ActivityDestination::Host(host.identity.id), &host.activity));
        let peers = self.connected_host_windows(window.window_handle().window_id(), cx);
        let peers = peers.iter().map(|(handle, ui)| {
            (
                ActivityDestination::Window(*handle, ui.connection.identity.id),
                &ui.connection.activity,
            )
        });
        let next = attached
            .chain(peers)
            .filter_map(|(destination, activity)| {
                let (row, start) = activity.oldest_blocked()?;
                Some((destination, row, start))
            })
            .min_by_key(|(destination, _, start)| {
                let (kind, id) = match destination {
                    ActivityDestination::Host(id) => (0, id.0),
                    ActivityDestination::Window(handle, _) => (1, handle.window_id().as_u64()),
                };
                (*start, kind, id)
            })
            .map(|(destination, row, _)| (destination, row.target.clone()));
        if let Some((destination, target)) = next {
            self.route_activity_target(Some(destination), target, window, cx);
        } else {
            self.connection_notice(Some("No blocked items".into()), cx);
        }
    }

    pub(super) fn route_activity_target(
        &mut self,
        destination: Option<ActivityDestination>,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match destination {
            Some(ActivityDestination::Window(handle, host)) => {
                Self::open_other_activity(handle, host, Some(target), cx);
            }
            Some(ActivityDestination::Host(id))
                if self
                    .pinned_tab
                    .as_ref()
                    .is_some_and(|tab| *tab != target.tab) =>
            {
                if let Some(host) = self.host_connections().find(|host| host.identity.id == id) {
                    let note = NotificationTarget {
                        tab: target.notification_tab(&host.identity.socket),
                        block: target.block,
                        source: window.window_handle(),
                        read_only: host.identity.read_only,
                        remote: !host.identity.is_local(),
                    };
                    cx.defer(move |cx| open_notification(note, cx));
                }
            }
            Some(ActivityDestination::Host(id)) => {
                self.select_attached_host(id, window, cx);
                if self.connection.identity.id == id {
                    self.open_activity_target(target, window, cx);
                }
            }
            None => self.open_activity_target(target, window, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_shadows_only_work_from_its_own_parent_records() {
        let records = [ProgramStatus {
            id: "build/tests/confirm".into(),
            state: "blocked".into(),
            kind: Some("question".into()),
            effective_app: "codex".into(),
            ..Default::default()
        }];
        assert_eq!(
            question_parents(&records),
            HashSet::from([("codex", ""), ("codex", "build"), ("codex", "build/tests")])
        );
    }
}
