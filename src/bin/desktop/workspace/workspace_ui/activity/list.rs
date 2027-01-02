//! The Activity view shares immutable rows with each host's notification state.
use super::{
    Activity, ActivityDestination, Chrome, Row, priority, publish_badge, status_option, wait_label,
};
use crate::config::preferences::Preferences;
use gpui::{
    Context, EventEmitter, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, rgb,
};
use rex_config::options::activity as opt;
use std::{
    cmp::Reverse,
    collections::HashSet,
    rc::{Rc, Weak},
};
use time::OffsetDateTime;

pub(super) struct Source<'a> {
    pub(super) name: &'a str,
    pub(super) destination: ActivityDestination,
    pub(super) activity: &'a Activity,
}

pub(super) struct Selected {
    pub(super) destination: ActivityDestination,
    pub(super) row: Rc<Row>,
}

impl EventEmitter<Selected> for ActivityList {}

pub(super) struct Entry {
    destination: ActivityDestination,
    // A hidden sidebar must not keep snapshots from disconnected hosts alive.
    row: Weak<Row>,
    priority: u8,
    waiting: Option<u64>,
    host: Option<SharedString>,
}

pub(super) fn rows<'a>(
    current: Source<'a>,
    others: impl Iterator<Item = Source<'a>>,
    prefs: &Preferences,
    now: OffsetDateTime,
) -> Vec<Entry> {
    let filter = current.activity;
    let mut others = others.filter(|_| filter.pane.is_none()).peekable();
    let show_host = others.peek().is_some();
    let mut entries = Vec::new();
    for source in std::iter::once(current).chain(others) {
        let host = show_host.then(|| SharedString::new(source.name));
        for row in &source.activity.latest_rows {
            if filter.visible(row, prefs) {
                entries.push(Entry {
                    destination: source.destination,
                    row: Rc::downgrade(row),
                    priority: priority(&row.record.state),
                    waiting: source.activity.waiting(row, now),
                    host: host.clone(),
                });
            }
        }
    }
    if prefs.activity.activity_by_priority {
        entries.sort_by_key(|entry| (entry.priority, Reverse(entry.waiting)));
    }
    entries
}

#[derive(Default)]
pub(in crate::workspace::workspace_ui) struct ActivityList {
    entries: Vec<Entry>,
    last_badge: usize,
    hover: u32,
    muted: u32,
}

impl ActivityList {
    pub(super) fn sync_badge<'a>(
        &mut self,
        hosts: impl Iterator<Item = &'a Activity>,
        prefs: &Preferences,
        window: &mut Window,
    ) {
        let Some(badge) = self.badge_change(hosts, prefs) else {
            return;
        };
        window.set_window_title(&if badge == 0 {
            "Rexorz".into()
        } else {
            format!("Rexorz ({badge})")
        });
        publish_badge(badge);
    }

    fn badge_change<'a>(
        &mut self,
        hosts: impl Iterator<Item = &'a Activity>,
        prefs: &Preferences,
    ) -> Option<usize> {
        let badge = if prefs.flag(opt::BADGE) {
            hosts
                .map(|activity| {
                    activity
                        .latest_rows
                        .iter()
                        .filter(|row| {
                            activity.unread.contains(&row.target.tab)
                                && matches!(row.record.state.as_str(), "blocked" | "error" | "done")
                                && status_option(&row.record.state).is_some_and(|id| {
                                    prefs.flag(id) && prefs.activity.activity_channel(id, "badge")
                                })
                        })
                        .map(|row| &row.target.tab)
                        .collect::<HashSet<_>>()
                        .len()
                })
                .sum()
        } else {
            0
        };
        if self.last_badge == badge {
            return None;
        }
        self.last_badge = badge;
        Some(badge)
    }

    pub(super) fn replace(&mut self, entries: Vec<Entry>, c: Chrome) {
        self.entries = entries;
        self.hover = c.hover;
        self.muted = c.muted;
    }
}

impl Render for ActivityList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let by_priority = cx.global::<Preferences>().activity.activity_by_priority;
        let hover = rgb(self.hover);
        let muted = rgb(self.muted);
        // The sidebar scrolls its header and this entire list as one unit.
        let mut list = div().flex().flex_col().flex_shrink_0().gap(px(3.));
        if self.entries.is_empty() {
            return list.child(div().px_2().py_1().text_color(muted).child("No activity"));
        }

        let mut group = String::new();
        for (i, entry) in self.entries.iter().enumerate() {
            let Some(row) = entry.row.upgrade() else {
                continue;
            };
            let destination = entry.destination;
            let session = || match &entry.host {
                Some(host) => format!("{host} · {}", row.session_name),
                None => row.session_name.clone(),
            };
            let header = if by_priority {
                row.record.state.clone()
            } else {
                session()
            };
            if header != group {
                group = header;
                list = list.child(
                    div()
                        .px_2()
                        .pt_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(group.clone()),
                );
            }
            let tab = row.tab_name.as_ref().filter(|name| *name != &row.pane_name);
            let location = match (tab, by_priority) {
                (Some(tab), true) => Some(format!("{tab} · {}", session())),
                (None, true) => Some(session()),
                (tab, false) => tab.cloned(),
            };
            list = list.child(
                div()
                    .id(("activity-record", i))
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(div().truncate().child(row.pane_name.clone()))
                    .child(div().text_color(muted).child(row.summary()))
                    .when_some(location, |row, location| {
                        row.child(
                            div()
                                .text_size(px(11.))
                                .text_color(muted)
                                .truncate()
                                .child(location),
                        )
                    })
                    .when_some(entry.waiting, |row, seconds| {
                        row.child(
                            div()
                                .text_size(px(11.))
                                .text_color(muted)
                                .child(wait_label(seconds)),
                        )
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(Selected {
                            destination,
                            row: Rc::clone(&row),
                        });
                    })),
            );
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::{ActivityList, Source, rows};
    use crate::config::preferences::Preferences;
    use crate::workspace::workspace_ui::activity::{
        Activity, ActivityDestination, HostId, Row, Target,
    };
    use rex_api::workspace::ProgramStatus;
    use rex_config::options::activity as opt;
    use std::rc::Rc;
    use time::OffsetDateTime;

    fn source(id: u64, activity: &Activity) -> Source<'_> {
        Source {
            name: "Host",
            destination: ActivityDestination::Host(HostId(id)),
            activity,
        }
    }

    fn row(block: &str, state: &str, updated: &str) -> Row {
        Row {
            target: Target {
                session: "s".into(),
                tab: "t".into(),
                block: block.into(),
            },
            session_name: "Session".into(),
            tab_name: None,
            pane_name: "Shell".into(),
            record: ProgramStatus {
                state: state.into(),
                updated_at: updated.into(),
                ..Default::default()
            },
            mirrors_task: false,
        }
    }

    #[test]
    fn priority_preserves_source_order_on_ties_and_ranks_longest_wait_first() {
        let mut current = Activity::default();
        current.capture(&[
            row("a", "working", ""),
            row("b", "blocked", "1970-01-01T00:00:05Z"),
        ]);
        let mut peer = Activity::default();
        peer.capture(&[
            row("c", "blocked", "1970-01-01T00:00:00Z"),
            row("d", "working", ""),
        ]);
        let mut prefs = Preferences::default();
        let now = OffsetDateTime::from_unix_timestamp(20).unwrap();
        let order = |prefs: &Preferences| {
            rows(
                source(1, &current),
                std::iter::once(source(2, &peer)),
                prefs,
                now,
            )
            .into_iter()
            .map(|e| (e.row.upgrade().unwrap().target.block.clone(), e.waiting))
            .collect::<Vec<_>>()
        };
        prefs.activity.activity_by_priority = true;
        assert_eq!(
            order(&prefs),
            [
                ("c".into(), Some(20)),
                ("b".into(), Some(15)),
                ("a".into(), None),
                ("d".into(), None)
            ]
        );
        prefs.activity.activity_by_priority = false;
        assert_eq!(
            order(&prefs),
            [
                ("a".into(), None),
                ("b".into(), Some(15)),
                ("c".into(), Some(20)),
                ("d".into(), None)
            ]
        );
    }

    #[test]
    fn matching_tab_and_pane_ids_keep_their_host_and_filter_is_local() {
        let mut current = Activity::default();
        current.capture(&[row("one", "working", ""), row("two", "working", "")]);
        let mut peer = Activity::default();
        peer.capture(&[row("one", "working", "")]);
        let collect = |current: &Activity| {
            rows(
                source(1, current),
                std::iter::once(source(2, &peer)),
                &Preferences::default(),
                OffsetDateTime::UNIX_EPOCH,
            )
        };
        let all = collect(&current);
        assert_eq!(all.len(), 3);
        assert!(all[0].destination == ActivityDestination::Host(HostId(1)));
        assert!(all[2].destination == ActivityDestination::Host(HostId(2)));
        assert!(Rc::ptr_eq(
            &all[2].row.upgrade().unwrap(),
            &peer.latest_rows[0]
        ));
        current.pane = Some("one".into());
        let filtered = collect(&current);
        assert_eq!(filtered.len(), 1);
        assert!(filtered[0].host.is_none());
        assert!(Rc::ptr_eq(
            &filtered[0].row.upgrade().unwrap(),
            &current.latest_rows[0]
        ));
        drop(peer);
        assert!(all[2].row.upgrade().is_none());
    }

    #[test]
    fn badge_counts_unread_tabs_once_per_host_even_with_the_list_closed() {
        let mut list = ActivityList::default();
        let mut current = Activity::default();
        current.capture(&[row("one", "blocked", ""), row("two", "error", "")]);
        let mut peer = Activity::default();
        peer.capture(&[row("one", "done", "")]);
        let mut prefs = Preferences::default();
        assert_eq!(
            list.badge_change([&current, &peer].into_iter(), &prefs),
            None
        );
        current.unread.insert("t".into());
        peer.unread.insert("t".into());
        assert_eq!(
            list.badge_change([&current, &peer].into_iter(), &prefs),
            Some(2)
        );
        assert_eq!(
            list.badge_change([&peer, &current].into_iter(), &prefs),
            None
        );
        prefs
            .activity
            .set_channel(opt::DONE, "badge", false)
            .unwrap();
        assert_eq!(
            list.badge_change([&current, &peer].into_iter(), &prefs),
            Some(1)
        );
        assert_eq!(list.badge_change([&peer].into_iter(), &prefs), Some(0));
        prefs
            .activity
            .set_channel(opt::DONE, "badge", true)
            .unwrap();
        assert_eq!(list.badge_change([&peer].into_iter(), &prefs), Some(1));
        prefs.client.options.insert(opt::BADGE.into(), false.into());
        assert_eq!(list.badge_change([&peer].into_iter(), &prefs), Some(0));
    }
}
