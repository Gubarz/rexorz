//! In-memory workspace snapshots and event reduction.

use super::{
    BlockEvent, DesktopNotification, ProgramResumeSummary, ProgramStatus, ServerIdentity,
    SessionInfo, SessionView, TerminalExit, WorkspaceBlock, WorkspaceWindow, program_resume,
    program_status,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkspaceState {
    pub client_id: Option<String>,
    pub sessions: Vec<SessionInfo>,
    pub view: Option<SessionView>,
    pub keymap: Value,
    pub server: ServerIdentity,
    pub block_flavors: HashSet<String>,
    pub terminal_plugins: std::collections::BTreeMap<String, TerminalPluginFlavor>,
    pub supports_terminal_env: bool,
    pub(super) metadata: HashMap<String, PaneMetadata>,
    pub(super) program_resumes: HashMap<String, ProgramResumeSummary>,
    pub(super) other_views: HashMap<String, SessionView>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalPluginFlavor {
    pub title: String,
    pub required_options: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct PaneMetadata {
    onboarding_step: String,
    title: String,
    cwd: Option<String>,
    process_cwd: Option<String>,
    home: Option<String>,
    program: Option<String>,
    foreground_job: Option<u64>,
    status: Option<String>,
    activity: Vec<ProgramStatus>,
}

impl WorkspaceState {
    pub fn pane_resume(&self, block: &str) -> Option<&ProgramResumeSummary> {
        self.program_resumes.get(block)
    }

    pub fn resume_counts(&self) -> (usize, usize) {
        let ready = self
            .program_resumes
            .values()
            .filter(|pane| pane.ready)
            .count();
        (ready, self.program_resumes.len() - ready)
    }

    pub fn tab_title(&self, tab: &WorkspaceWindow, prefer_generated: bool) -> String {
        if let Some(label) = tab.custom_label() {
            return label.to_owned();
        }
        tab.title_block()
            .map(|block| self.display_title(block, prefer_generated))
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_default()
    }

    pub fn display_title(&self, block: &WorkspaceBlock, prefer_generated: bool) -> String {
        if prefer_generated
            && !block.has_custom_label()
            && let Some(program) = self.pane_program(block).filter(|p| !p.is_empty())
        {
            let windows = self.windows_server();
            let program = if windows || crate::files::windows_path(program) {
                let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
                if let Some((stem, extension)) = name.rsplit_once('.')
                    && !stem.is_empty()
                    && extension.eq_ignore_ascii_case("exe")
                {
                    stem
                } else {
                    name
                }
            } else {
                program
            };
            if let Some(cwd) = self.pane_cwd(block) {
                let windows = windows || crate::files::windows_path(cwd);
                let cwd = cwd_path(cwd, windows);
                let cwd = cwd.as_ref();
                if windows
                    && let Some(directory) = self
                        .pane_home(block)
                        .and_then(|home| windows_home_path(cwd, home))
                {
                    return format!("{program} — {directory}");
                }
                let separators: &[_] = if windows { &['/', '\\'] } else { &['/'] };
                let directory = cwd
                    .trim_end_matches(separators)
                    .rsplit(separators)
                    .next()
                    .unwrap_or(cwd);
                if !directory.is_empty() {
                    return format!("{program} — {directory}");
                }
            }
            return program.to_owned();
        }
        self.pane_title(block)
    }

    pub fn session_view(&self, id: &str) -> Option<&SessionView> {
        self.view
            .as_ref()
            .filter(|view| view.session_id == id)
            .or_else(|| self.other_views.get(id))
    }

    pub fn pane_activity(&self, block: &str) -> &[ProgramStatus] {
        self.metadata
            .get(block)
            .map_or(&[], |meta| meta.activity.as_slice())
    }

    pub fn onboarding_step(&self, id: &str) -> &str {
        self.metadata
            .get(id)
            .map_or("", |m| m.onboarding_step.as_str())
    }
    pub fn pane_title(&self, block: &WorkspaceBlock) -> String {
        if block.has_custom_label() {
            return block.label.clone();
        }
        self.metadata
            .get(&block.block_id)
            .map(|m| &m.title)
            .filter(|title| !title.is_empty())
            .unwrap_or(&block.label)
            .clone()
    }

    pub fn pane_cwd(&self, block: &WorkspaceBlock) -> Option<&str> {
        let pane = self.metadata.get(&block.block_id)?;
        pane.cwd.as_deref().or(pane.process_cwd.as_deref())
    }

    fn windows_server(&self) -> bool {
        self.server
            .build
            .as_ref()
            .is_some_and(|build| build.platform.split(['-', '/', '_']).next() == Some("windows"))
    }

    pub fn pane_cwd_label(&self, block: &WorkspaceBlock) -> Option<String> {
        let cwd = self.pane_cwd(block)?;
        Some(display_cwd(
            cwd,
            self.pane_home(block),
            self.windows_server(),
        ))
    }

    pub fn pane_home(&self, block: &WorkspaceBlock) -> Option<&str> {
        self.metadata.get(&block.block_id)?.home.as_deref()
    }

    pub fn pane_program(&self, block: &WorkspaceBlock) -> Option<&str> {
        self.metadata.get(&block.block_id)?.program.as_deref()
    }

    pub fn foreground_job(&self, block: &WorkspaceBlock) -> Option<u64> {
        self.metadata.get(&block.block_id)?.foreground_job
    }

    pub fn pane_status(&self, block: &WorkspaceBlock) -> Option<&str> {
        self.metadata.get(&block.block_id)?.status.as_deref()
    }
}

fn cwd_path(value: &str, windows: bool) -> std::borrow::Cow<'_, str> {
    // OSC 7 names the shell's host in its authority. Only the path is shown.
    let Some(path) = value
        .strip_prefix("file://")
        .and_then(|uri| uri.find('/').map(|i| &uri[i..]))
    else {
        return value.into();
    };
    let path = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    if windows
        && let Some(drive_path) = path
            .strip_prefix('/')
            .filter(|p| crate::files::windows_drive_path(p))
    {
        return drive_path.replace('/', "\\").into();
    }
    path
}

fn display_cwd(cwd: &str, home: Option<&str>, windows: bool) -> String {
    let windows =
        windows || crate::files::windows_path(cwd) || home.is_some_and(crate::files::windows_path);
    let path = cwd_path(cwd, windows);
    if let Some(home) = home.filter(|h| !h.is_empty()) {
        if windows {
            if let Some(label) = windows_home_path(&path, home) {
                return label;
            }
        } else if let Ok(relative) = std::path::Path::new(path.as_ref()).strip_prefix(home) {
            return if relative.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~/{}", relative.display())
            };
        }
    }
    path.into_owned()
}

fn windows_home_path(cwd: &str, home: &str) -> Option<String> {
    let separators = ['/', '\\'];
    let home = home.trim_end_matches(separators);
    if home.is_empty() {
        return None;
    }
    let mut relative = cwd.trim_end_matches(separators).split(separators);
    for component in home.split(separators) {
        if !relative.next()?.eq_ignore_ascii_case(component) {
            return None;
        }
    }
    let mut name = String::from("~");
    for component in relative {
        name.push('\\');
        name.push_str(component);
    }
    Some(name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Property {
    OnboardingStep,
    Title,
    Cwd,
    Status,
    Process,
}

impl Property {
    pub(super) const ALL: [Self; 4] = [Self::Title, Self::Cwd, Self::Status, Self::Process];
    pub(super) fn method(self) -> &'static str {
        match self {
            Self::OnboardingStep => "state",
            Self::Title => "title",
            Self::Cwd => "pwd",
            Self::Status => "program_status",
            Self::Process => "process",
        }
    }
}

const MAX_BLOCK_EVENTS: usize = 256;

#[derive(Default)]
pub(super) struct Pending {
    pub(super) notifications: VecDeque<DesktopNotification>,
    pub(super) block_events: VecDeque<BlockEvent>,
    pub(super) terminal_exits: VecDeque<TerminalExit>,
    pub(super) catalog_seq: u64,
    pub(super) keymap_seq: u64,
    pub(super) creators_generation: u64,
    pub(super) changed_block_sessions: HashSet<String>,
    pub(super) views: HashMap<String, u64>,
    pub(super) properties: HashMap<String, [u64; 5]>,
    pub(super) program_resumes: HashMap<String, (u64, Option<ProgramResumeSummary>)>,
    pub(super) program_status: HashMap<String, program_status::Pending>,
}

impl Pending {
    pub(super) fn observe(&mut self, message: &Value) {
        let Some(seq) = message["seq"].as_u64() else {
            return;
        };
        let envelope = &message["payload"];
        match envelope["type"].as_str() {
            Some("session_created" | "session_destroyed" | "session_moved") => {
                self.catalog_seq = self.catalog_seq.max(seq);
            }
            Some("block_creators_changed") => {
                if let Some(generation) = envelope["payload"]["generation"].as_u64() {
                    self.creators_generation = self.creators_generation.max(generation);
                }
            }
            Some("keymap_changed") => self.keymap_seq = self.keymap_seq.max(seq),
            Some("session_event") => {
                let session = &envelope["payload"];
                let event = &session["event"];
                match event["type"].as_str() {
                    Some("session_label_changed") => self.catalog_seq = self.catalog_seq.max(seq),
                    Some("block_event") => {
                        let block = &event["payload"];
                        let creator = block["creator_name"].as_str();
                        if creator == Some("com.superlogical.terminal")
                            && block["name"] == program_resume::EVENT
                        {
                            if let Some(id) = block["block_id"].as_str()
                                && let Ok(change) =
                                    serde_json::from_value::<program_resume::ResumeChange>(
                                        block["payload"].clone(),
                                    )
                            {
                                self.resume_changed(id, seq, change.summary());
                            }
                            return;
                        }
                        if let Some(creator) = creator
                            && !matches!(
                                creator,
                                "com.superlogical.terminal" | "com.superlogical.onboarding"
                            )
                        {
                            if let (Some(sid), Some(bid), Some(name)) = (
                                session["session_id"].as_str(),
                                block["block_id"].as_str(),
                                block["name"].as_str(),
                            ) {
                                if self.block_events.len() == MAX_BLOCK_EVENTS {
                                    self.block_events.pop_front();
                                }
                                self.block_events.push_back(BlockEvent {
                                    seq,
                                    session: sid.into(),
                                    block: bid.into(),
                                    creator: creator.into(),
                                    name: name.into(),
                                    payload: block["payload"].clone(),
                                });
                            }
                        }
                        if block["name"] == "desktop_notification"
                            && block["creator_name"] == "com.superlogical.terminal"
                            && let (Some(sid), Some(bid)) =
                                (session["session_id"].as_str(), block["block_id"].as_str())
                        {
                            if self.notifications.len() == 64 {
                                self.notifications.pop_front();
                            }
                            self.notifications.push_back(DesktopNotification {
                                seq,
                                session: sid.into(),
                                block: bid.into(),
                                title: block["payload"]["title"].as_str().unwrap_or("").into(),
                                body: block["payload"]["body"].as_str().unwrap_or("").into(),
                            });
                            return;
                        }
                        if block["name"] == "child_exited"
                            && block["creator_name"] == "com.superlogical.terminal"
                            && let (Some(session), Some(id)) =
                                (session["session_id"].as_str(), block["block_id"].as_str())
                        {
                            self.resume_changed(id, seq, None);
                            if self.terminal_exits.len() == MAX_BLOCK_EVENTS {
                                self.terminal_exits.pop_front();
                            }
                            self.terminal_exits.push_back(TerminalExit {
                                session: session.into(),
                                block: id.into(),
                                code: block["payload"]["exit_code"].as_i64(),
                                error: block["payload"]["error"].as_str().map(str::to_owned),
                            });
                        }
                        let property = match block["name"].as_str() {
                            Some("step_changed") => Property::OnboardingStep,
                            Some("title_changed") => Property::Title,
                            Some("pwd_changed") => Property::Cwd,
                            Some("process_changed" | "child_exited") => Property::Process,
                            Some("program_status_changed" | "program_status_removed") => {
                                Property::Status
                            }
                            _ => return,
                        };
                        if let Some(id) = block["block_id"].as_str() {
                            if property == Property::Status
                                && let Some(name) = block["name"].as_str()
                            {
                                self.program_status
                                    .entry(id.to_owned())
                                    .or_default()
                                    .observe(seq, name, &block["payload"]);
                            }
                            let watermarks = match self.properties.get_mut(id) {
                                Some(watermarks) => watermarks,
                                None => self.properties.entry(id.to_owned()).or_default(),
                            };
                            let at = &mut watermarks[property as usize];
                            *at = (*at).max(seq);
                        }
                    }
                    Some("block_availability_changed") => {
                        if let Some(id) = session["session_id"].as_str() {
                            self.changed_block_sessions.insert(id.to_owned());
                        }
                    }
                    Some("session_view_changed") => {
                        if let (Some(id), Some(revision)) = (
                            session["session_id"].as_str(),
                            event["payload"]["revision"].as_u64(),
                        ) {
                            let latest = self.views.entry(id.to_owned()).or_default();
                            *latest = (*latest).max(revision);
                        }
                    }
                    _ => (),
                }
            }
            _ => (),
        }
    }

    fn resume_changed(&mut self, id: &str, seq: u64, summary: Option<ProgramResumeSummary>) {
        if self.program_resumes.get(id).is_none_or(|(at, _)| seq > *at) {
            self.program_resumes.insert(id.into(), (seq, summary));
        }
    }
}

impl WorkspaceState {
    pub(super) fn replace_sessions(&mut self, sessions: Vec<SessionInfo>) -> bool {
        self.sessions = sessions;
        if self.view.as_ref().is_some_and(|view| {
            !self
                .sessions
                .iter()
                .any(|session| session.session_id == view.session_id)
        }) {
            self.view = None;
            return true;
        }
        false
    }

    pub(super) fn apply_property(
        &mut self,
        pending: &mut Pending,
        id: &str,
        property: Property,
        seq: u64,
        result: &Value,
    ) -> Result<(), serde_json::Error> {
        let metadata = self.metadata.entry(id.to_owned()).or_default();
        match property {
            Property::OnboardingStep => {
                metadata.onboarding_step = result["step"].as_str().unwrap_or("").into()
            }
            Property::Title => metadata.title = result["title"].as_str().unwrap_or_default().into(),
            Property::Cwd => metadata.cwd = result["pwd"].as_str().map(str::to_owned),
            Property::Process => {
                metadata.foreground_job = result["foreground"]["pid"]
                    .as_u64()
                    .zip(result["child"]["pid"].as_u64())
                    .filter(|(pid, child)| *pid > 0 && pid != child)
                    .map(|(pid, _)| pid);
                let process = result
                    .get("foreground")
                    .filter(|p| !p.is_null())
                    .unwrap_or(&result["child"]);
                metadata.program = ["script", "argv0", "name"]
                    .iter()
                    .filter_map(|key| process[*key].as_str())
                    .filter_map(|path| Path::new(path).file_name()?.to_str())
                    .map(|name| name.trim_start_matches('-'))
                    .find(|name| !name.is_empty())
                    .map(str::to_owned);
                metadata.process_cwd = process["cwd"].as_str().map(str::to_owned);
                metadata.home = result["home"].as_str().map(str::to_owned);
            }
            Property::Status => {
                let mut snapshot = serde_json::from_value::<Option<Vec<ProgramStatus>>>(
                    result["records"].clone(),
                )?
                .unwrap_or_default();
                if let Some(status) = pending.program_status.get_mut(id) {
                    if status.reconcile(seq, &metadata.activity, &mut snapshot) {
                        pending.program_status.remove(id);
                    }
                } else {
                    program_status::retain_times(&metadata.activity, &mut snapshot);
                }
                metadata.activity = snapshot;
                metadata.status = ["blocked", "error", "working", "done", "idle"]
                    .into_iter()
                    .find(|status| metadata.activity.iter().any(|r| r.state == *status))
                    .map(str::to_owned);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SHELL_FLAVOR, ServerBuild};
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_refresh_only_clears_a_removed_active_session() {
        let session = SessionInfo {
            session_id: "session:one".into(),
            label: "One".into(),
        };
        let mut state = WorkspaceState {
            view: Some(SessionView {
                session_id: session.session_id.clone(),
                revision: 3,
                label: session.label.clone(),
                active_window_id: None,
                windows: Vec::new(),
            }),
            ..Default::default()
        };
        assert!(!state.replace_sessions(vec![session]));
        assert_eq!(state.view.as_ref().map(|view| view.revision), Some(3));
        assert!(state.replace_sessions(Vec::new()));
        assert!(state.view.is_none());
        assert!(!state.replace_sessions(Vec::new()));
    }

    #[test]
    fn directory_labels_use_the_panes_home_and_decode_osc7_only() {
        assert_eq!(
            display_cwd("file://build/home/rex/my%20repo", Some("/home/rex"), false),
            "~/my repo"
        );
        assert_eq!(display_cwd("/home/rex", Some("/home/rex"), false), "~");
        assert_eq!(
            display_cwd("/home/rex2/%20", Some("/home/rex"), false),
            "/home/rex2/%20"
        );
        assert_eq!(display_cwd("file:///opt/a%20b", None, false), "/opt/a b");
        assert_eq!(
            display_cwd(
                "file:///C:/Users/me/My%20Project",
                Some(r"c:\Users\Me"),
                true
            ),
            r"~\My Project"
        );
        assert_eq!(display_cwd("file:///C:/Docs", None, true), r"C:\Docs");
        assert_eq!(display_cwd("file:///C:/Docs", None, false), "/C:/Docs");
    }

    #[test]
    fn foreground_job_clears_when_the_shell_regains_control() -> Result<(), serde_json::Error> {
        let mut state = WorkspaceState::default();
        let pane = WorkspaceBlock {
            host: None,
            block_id: "block:shell".into(),
            label: String::new(),
            creator_name: String::new(),
            flavor: SHELL_FLAVOR.into(),
            ui: None,
            availability: None,
            drag: false,
            drop: Vec::new(),
            host_id: None,
        };
        for (foreground, expected) in [
            (json!({"pid": 42, "name": "tail"}), Some(42)),
            (json!({"pid": 7, "name": "bash"}), None),
            (json!({"pid": 43, "name": "bash"}), Some(43)),
            (Value::Null, None),
        ] {
            state.apply_property(
                &mut Pending::default(),
                &pane.block_id,
                Property::Process,
                0,
                &json!({"child": {"pid": 7}, "foreground": foreground}),
            )?;
            assert_eq!(state.foreground_job(&pane), expected);
        }
        Ok(())
    }

    #[test]
    fn generated_titles_use_the_server_path_separators() {
        let pane = WorkspaceBlock {
            host: None,
            block_id: "block:terminal".into(),
            label: String::new(),
            creator_name: String::new(),
            flavor: SHELL_FLAVOR.into(),
            ui: None,
            availability: None,
            drag: false,
            drop: Vec::new(),
            host_id: None,
        };
        let mut state = WorkspaceState::default();
        let mut meta = PaneMetadata {
            cwd: Some(r"\\fileserver\workspace\My Project\".into()),
            home: Some(r"\\FileServer/workspace\".into()),
            program: Some(r"C:\Program Files\PowerShell\pwsh.EXE".into()),
            ..Default::default()
        };
        state.server.build = Some(ServerBuild {
            rex_version: "test".into(),
            platform: "windows-amd64".into(),
            commit: None,
            built_at: None,
            dirty: false,
        });
        state.metadata.insert(pane.block_id.clone(), meta.clone());
        assert_eq!(state.display_title(&pane, true), r"pwsh — ~\My Project");
        state.server.build = None;
        assert_eq!(state.display_title(&pane, true), r"pwsh — ~\My Project");
        assert_eq!(
            windows_home_path(r"C:\Work\", "c:/work").as_deref(),
            Some("~")
        );
        assert_eq!(windows_home_path(r"C:\Workspace", r"C:\Work"), None);
        meta.cwd = Some(r"/home/rex/dir\literal/".into());
        meta.program = Some("bash".into());
        state.metadata.insert(pane.block_id.clone(), meta);
        assert_eq!(state.display_title(&pane, true), r"bash — dir\literal");
    }

    #[test]
    fn buffers_custom_block_events_in_order_and_bounds_the_queue() {
        let event = |seq, creator| {
            json!({
                "seq": seq,
                "payload": {
                    "type": "session_event",
                    "payload": {
                        "session_id": "session:fixture",
                        "event": {
                            "type": "block_event",
                            "payload": {
                                "block_id": "block:fixture",
                                "creator_name": creator,
                                "name": "changed",
                                "payload": {"count": seq},
                            },
                        },
                    },
                },
            })
        };
        let mut pending = Pending::default();
        for creator in ["com.superlogical.terminal", "com.superlogical.onboarding"] {
            pending.observe(&event(0, creator));
        }
        assert!(pending.block_events.is_empty());
        for seq in 1..=MAX_BLOCK_EVENTS + 2 {
            pending.observe(&event(seq, "org.example.counter"));
        }
        let events: Vec<_> = pending.block_events.drain(..).collect();
        assert_eq!(events.len(), MAX_BLOCK_EVENTS);
        assert_eq!(
            events[0],
            BlockEvent {
                seq: 3,
                session: "session:fixture".into(),
                block: "block:fixture".into(),
                creator: "org.example.counter".into(),
                name: "changed".into(),
                payload: json!({"count": 3}),
            }
        );
        assert_eq!(
            events[MAX_BLOCK_EVENTS - 1].seq,
            MAX_BLOCK_EVENTS as u64 + 2
        );
        assert!(pending.block_events.is_empty());
    }
}
