//! Resolve a close against the originating host's snapshot before the UI asks for approval.
use rex_api::workspace::{
    LayoutAction, SessionView, TabOperation, WorkspaceAction, WorkspaceBlock, WorkspaceState,
    WorkspaceWindow,
};
use rex_config::options::appearance::{CONFIRM_PANES, CONFIRM_SESSION};

pub(in super::super) enum Close {
    Pane(String),
    Layer(String),
    Tab(String),
    Tabs {
        session: String,
        windows: Vec<String>,
    },
    Session {
        session: String,
        from_menu: bool,
    },
    OtherTabs {
        keep: String,
    },
    OtherPanes {
        window: String,
        keep: String,
    },
}

pub(super) enum Decision {
    Ignore,
    Send(WorkspaceAction),
    Confirm {
        action: WorkspaceAction,
        prompt: Prompt,
    },
}

pub(in super::super) struct Prompt {
    pub(in super::super) question: &'static str,
    pub(in super::super) detail: String,
    pub(in super::super) opt_out: bool,
    button: &'static str,
    pub(super) setting: &'static str,
}

impl Prompt {
    pub(in super::super) fn buttons(&self) -> [&'static str; 2] {
        ["Cancel", self.button]
    }

    pub(super) fn disable_on_accept(&self) -> Option<&'static str> {
        self.opt_out.then_some(self.setting)
    }
}

fn busy_detail(
    status: Option<&str>,
    pid: Option<u64>,
    program: Option<&str>,
    title: impl FnOnce() -> String,
) -> Option<String> {
    match status {
        Some("working") => Some(format!("{} is still working.", title())),
        Some("blocked") => Some(format!("{} is waiting on a response.", title())),
        _ => {
            let pid = pid?;
            let name = program.unwrap_or("A process");
            Some(format!("{name} (PID {pid}) is still running."))
        }
    }
}

fn candidates<'a>(
    action: &WorkspaceAction,
    view: &'a SessionView,
) -> Option<Vec<(&'a str, &'a WorkspaceBlock)>> {
    use WorkspaceAction::{CloseBlock, CloseLayer, CloseWindow, Layout};
    if let Layout(layout) = action {
        return layout.close_candidates(view).ok();
    }
    let mut targets = Vec::new();
    for tab in &view.windows {
        if matches!(action, CloseWindow(id) if *id != tab.window_id) {
            continue;
        }
        for layer in &tab.layers {
            if matches!(action, CloseLayer(id) if layer.kind == "tiled" || *id != layer.layer_id) {
                continue;
            }
            for block in &layer.blocks {
                if !matches!(action, CloseBlock(id) if *id != block.block_id) {
                    targets.push((tab.window_id.as_str(), block));
                }
            }
        }
    }
    Some(targets)
}

impl Close {
    // A detached window can only close its own tabs. The parent must also leave
    // tabs owned by children alone, even when Rex still lists them together.
    pub(in super::super) fn other_tabs<'a>(
        session: &str,
        keep: &str,
        local: Option<impl Iterator<Item = &'a WorkspaceWindow>>,
    ) -> Self {
        match local {
            Some(tabs) => Self::Tabs {
                session: session.into(),
                windows: tabs
                    .filter(|tab| tab.window_id != keep)
                    .map(|tab| tab.window_id.clone())
                    .collect(),
            },
            None => Self::OtherTabs { keep: keep.into() },
        }
    }

    fn into_action(self) -> (WorkspaceAction, &'static str, &'static str) {
        use WorkspaceAction::{CloseBlock, CloseLayer, CloseWindow, Layout};
        match self {
            Self::Pane(id) => (CloseBlock(id), "Close this pane?", "Close Pane"),
            Self::Layer(id) => (CloseLayer(id), "Close this floating layer?", "Close Layer"),
            Self::Tab(id) => (CloseWindow(id), "Close this tab?", "Close Tab"),
            Self::Tabs { session, windows } => {
                let (question, button) = if windows.len() == 1 {
                    ("Close this tab?", "Close Tab")
                } else {
                    ("Close these tabs?", "Close Tabs")
                };
                (
                    Layout(LayoutAction::Tabs {
                        session,
                        windows,
                        operation: TabOperation::Close(None),
                    }),
                    question,
                    button,
                )
            }
            Self::Session { session, .. } => (
                Layout(LayoutAction::CloseSession {
                    session,
                    confirmed: None,
                }),
                "Close this session?",
                "Close Session",
            ),
            Self::OtherTabs { keep } => (
                Layout(LayoutAction::CloseOtherTabs {
                    window_id: keep,
                    confirmed: None,
                }),
                "Close the other tabs?",
                "Close Other Tabs",
            ),
            Self::OtherPanes { window, keep } => (
                Layout(LayoutAction::CloseOtherPanes {
                    window_id: window,
                    block_id: keep,
                    confirmed: None,
                }),
                "Close the other panes?",
                "Close Other Panes",
            ),
        }
    }

    pub(super) fn decide(
        self,
        state: Option<&WorkspaceState>,
        active_tab: Option<&str>,
        unread: impl Fn(&str) -> bool,
        unseen: impl Fn(&str, &str) -> bool,
    ) -> Decision {
        use WorkspaceAction::{CloseLayer, Layout};
        let menu_session = matches!(
            self,
            Self::Session {
                from_menu: true,
                ..
            }
        );
        let (mut action, question, button) = self.into_action();
        let snapshot = state.and_then(|state| {
            let view = match &action {
                Layout(
                    LayoutAction::CloseSession { session, .. } | LayoutAction::Tabs { session, .. },
                ) => state.session_view(session),
                _ => state.view.as_ref(),
            }?;
            Some((state, view, candidates(&action, view)?))
        });
        let Some((state, view, targets)) = snapshot else {
            // The worker owns stale-target replies. A layer is only closed with a valid prompt.
            return if matches!(action, CloseLayer(_)) {
                Decision::Ignore
            } else {
                Decision::Send(action)
            };
        };
        if view.windows.is_empty()
            && let Layout(LayoutAction::CloseSession { confirmed, .. }) = &mut action
        {
            *confirmed = Some(Default::default());
            return Decision::Send(action);
        }
        let check_active = matches!(
            action,
            Layout(
                LayoutAction::CloseSession { .. }
                    | LayoutAction::CloseOtherTabs { .. }
                    | LayoutAction::CloseOtherPanes { .. }
            )
        );
        let activity = targets.iter().find_map(|&(tab, block)| {
            if let Some(detail) = busy_detail(
                state.pane_status(block),
                state.foreground_job(block),
                state.pane_program(block),
                || state.pane_title(block),
            ) {
                return Some(detail);
            }
            let background = active_tab != Some(tab);
            if !background && !check_active {
                return None;
            }
            let message = if unread(tab) {
                "has unread activity in this tab"
            } else if background && unseen(&view.session_id, &block.block_id) {
                "has unseen terminal output"
            } else {
                return None;
            };
            Some(format!("{} {message}", state.pane_title(block)))
        });
        let detail = if matches!(action, CloseLayer(_)) {
            let mut message = match targets.len() {
                0 => return Decision::Ignore,
                1 => "This closes one pane and stops its running programs.".to_owned(),
                count => format!(
                    "This closes all {count} panes in the layer and stops their running programs."
                ),
            };
            if let Some(activity) = activity {
                message.push(' ');
                message.push_str(&activity);
            }
            message
        } else if menu_session {
            let session = if view.label.trim().is_empty() {
                "Session"
            } else {
                &view.label
            };
            activity.map_or_else(
                || format!("This closes every tab and pane in {session}."),
                |activity| format!("{session} · {activity}"),
            )
        } else if let Some(detail) = activity {
            detail
        } else {
            return Decision::Send(action);
        };
        if let Layout(
            LayoutAction::Tabs {
                operation: TabOperation::Close(confirmed),
                ..
            }
            | LayoutAction::CloseOtherTabs { confirmed, .. }
            | LayoutAction::CloseSession { confirmed, .. }
            | LayoutAction::CloseOtherPanes { confirmed, .. },
        ) = &mut action
        {
            *confirmed = Some(
                targets
                    .into_iter()
                    .map(|(_, b)| b.block_id.clone())
                    .collect(),
            );
        }
        let setting = if matches!(action, Layout(LayoutAction::CloseSession { .. })) {
            CONFIRM_SESSION
        } else {
            CONFIRM_PANES
        };
        Decision::Confirm {
            action,
            prompt: Prompt {
                question,
                button,
                detail,
                setting,
                opt_out: false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Close, Decision, busy_detail};
    use rex_api::workspace::{LayoutAction, TabOperation, WorkspaceAction, WorkspaceState};
    use rex_config::options::appearance::{CONFIRM_PANES, CONFIRM_SESSION};
    use serde_json::json;
    use std::collections::HashSet;

    fn state() -> WorkspaceState {
        let mut state = WorkspaceState::default();
        state.view = Some(
            serde_json::from_value(json!({
                "session_id":"s","label":"Work","revision":1,
                "windows":[
                    {"window_id":"one","layers":[
                        {"layer_id":"tile","kind":"tiled","bounds":[0,0,1,1],
                         "blocks":[{"block_id":"a","label":"Build"},{"block_id":"b"}]},
                        {"layer_id":"float","kind":"floating","bounds":[0,0,1,1],
                         "blocks":[{"block_id":"c"}]}
                    ]},
                    {"window_id":"two","layers":[
                        {"layer_id":"tile2","kind":"tiled","bounds":[0,0,1,1],
                         "blocks":[{"block_id":"d","label":"Docs"}]}
                    ]}
                ]
            }))
            .unwrap(),
        );
        state
    }

    #[test]
    fn program_activity_precedes_the_foreground_job() {
        for (status, message) in [
            ("working", "Build is still working."),
            ("blocked", "Build is waiting on a response."),
            ("idle", "sleep (PID 42) is still running."),
        ] {
            let detail = busy_detail(Some(status), Some(42), Some("sleep"), || "Build".into());
            assert_eq!(detail.as_deref(), Some(message));
        }
        assert!(busy_detail(None, None, None, || unreachable!()).is_none());
    }

    #[test]
    fn attached_host_has_no_active_tab_even_when_ids_match() {
        let state = state();
        let tabs = || Close::Tabs {
            session: "s".into(),
            windows: vec!["one".into()],
        };
        let unseen = |session: &str, block: &str| session == "s" && block == "a";
        assert!(matches!(
            tabs().decide(Some(&state), Some("one"), |_| true, unseen),
            Decision::Send(WorkspaceAction::Layout(LayoutAction::Tabs {
                operation: TabOperation::Close(None),
                ..
            }))
        ));
        let Decision::Confirm {
            action:
                WorkspaceAction::Layout(LayoutAction::Tabs {
                    operation: TabOperation::Close(Some(ids)),
                    ..
                }),
            mut prompt,
        } = tabs().decide(Some(&state), None, |_| false, unseen)
        else {
            panic!("missing background warning")
        };
        assert_eq!(ids, HashSet::from(["a".into(), "b".into(), "c".into()]));
        assert_eq!(prompt.detail, "Build has unseen terminal output");
        assert_eq!(prompt.disable_on_accept(), None);
        prompt.opt_out = true;
        assert_eq!(prompt.disable_on_accept(), Some(CONFIRM_PANES));
    }

    #[test]
    fn detached_tab_scope_never_expands_to_the_whole_session() {
        let mut state = state();
        let view = state.view.as_mut().unwrap();
        view.windows
            .push(serde_json::from_value(json!({"window_id":"detached","layers":[]})).unwrap());
        let visible = view.windows.iter().filter(|tab| tab.window_id != "two");
        let local = Close::other_tabs("s", "detached", Some(visible));
        let Decision::Confirm {
            action:
                WorkspaceAction::Layout(LayoutAction::Tabs {
                    windows,
                    operation: TabOperation::Close(Some(ids)),
                    ..
                }),
            ..
        } = local.decide(Some(&state), None, |_| true, |_, _| false)
        else {
            panic!("missing scoped tab warning");
        };
        assert_eq!(windows, ["one"]);
        assert_eq!(ids, HashSet::from(["a".into(), "b".into(), "c".into()]));
    }

    #[test]
    fn other_panes_uses_only_siblings_and_checks_unread_even_in_the_active_tab() {
        let state = state();
        let close = Close::OtherPanes {
            window: "one".into(),
            keep: "a".into(),
        };
        let Decision::Confirm {
            action:
                WorkspaceAction::Layout(LayoutAction::CloseOtherPanes {
                    confirmed: Some(ids),
                    ..
                }),
            ..
        } = close.decide(Some(&state), Some("one"), |tab| tab == "one", |_, _| false)
        else {
            panic!("missing unread warning")
        };
        assert_eq!(ids, HashSet::from(["b".into(), "c".into()]));
    }

    #[test]
    fn stale_layout_reaches_worker_unconfirmed_but_missing_layers_are_ignored() {
        let state = state();
        let close = Close::OtherPanes {
            window: "one".into(),
            keep: "gone".into(),
        };
        assert!(matches!(
            close.decide(Some(&state), None, |_| true, |_, _| true),
            Decision::Send(WorkspaceAction::Layout(LayoutAction::CloseOtherPanes {
                confirmed: None,
                ..
            }))
        ));
        for layer in ["tile", "gone"] {
            assert!(matches!(
                Close::Layer(layer.into()).decide(Some(&state), None, |_| true, |_, _| true),
                Decision::Ignore
            ));
        }
        let Decision::Confirm { prompt, .. } =
            Close::Layer("float".into()).decide(Some(&state), Some("one"), |_| false, |_, _| false)
        else {
            panic!("missing layer warning")
        };
        assert_eq!(
            prompt.detail,
            "This closes one pane and stops its running programs."
        );
    }

    #[test]
    fn session_menu_confirms_even_when_idle_and_protects_empty_sessions() {
        let mut state = state();
        let session = |from_menu| Close::Session {
            session: "s".into(),
            from_menu,
        };
        assert!(matches!(
            session(false).decide(Some(&state), None, |_| false, |_, _| false),
            Decision::Send(WorkspaceAction::Layout(LayoutAction::CloseSession {
                confirmed: None,
                ..
            }))
        ));
        let Decision::Confirm { mut prompt, .. } =
            session(true).decide(Some(&state), None, |_| false, |_, _| false)
        else {
            panic!("missing session warning")
        };
        assert_eq!(prompt.detail, "This closes every tab and pane in Work.");
        prompt.opt_out = true;
        assert_eq!(prompt.disable_on_accept(), Some(CONFIRM_SESSION));
        state.view.as_mut().unwrap().windows.clear();
        assert!(
            matches!(session(true).decide(Some(&state), None, |_| false, |_,_| false),
            Decision::Send(WorkspaceAction::Layout(LayoutAction::CloseSession { confirmed: Some(ids), .. })) if ids.is_empty())
        );
    }
}
