//! Searchable session and command pickers and their native text input.
use super::*;
use rex_api::workspace::action::ActionOrigin;
use rex_client::remote::{hosts::saved_hosts, operations::SessionForward};
use rex_commands::{Command, terminal::TerminalCommand};
use rex_config::hosts::SavedHost;
use rex_config::options::{self, Kind, terminal::FONT_FACES};
mod block_actions;
mod detached;
mod field;
mod host_edit;
mod interface_setting;
mod listening_ports;
mod palette;
mod projects;
mod session_menu;
mod targets;
use listening_ports::PortsPicker;
mod setup;
mod shortcuts;
use interface_setting::InterfaceSetting;
use shortcuts::ShortcutDialog;
#[derive(PartialEq)]
pub(super) enum Sheet {
    Browser,
    BrowserAddress,
    BlockOptions,
    DownloadProgress,
    ActivityFilter,
    ActivityStatus(&'static str),
    Sessions,
    Targets,
    SessionMenu,
    Projects,
    ProjectPath(HostId, crate::workspace::projects::Setting),
    SessionLayouts,
    Scratchpads,
    Navigate,
    NavigateSession,
    NavigationHistory(bool),
    Shortcuts(ShortcutDialog),
    SshHost,
    DiscoverHost,
    HostLabel,
    EditHost,
    EditAddress,
    EditIcon,
    MoveHost(bool),
    Hosts,
    ConnectHost,
    HostsNewWindow,
    NewSessionHost,
    ForwardPort,
    ListeningPorts,
    ForwardTarget,
    CloseForwards,
    SplitHost,
    SocketForward { remote: bool },
    RemoveHost,
    Prompt,
    Commands,
    Themes(bool),
    InterfaceSetting(InterfaceSetting),
    Option(&'static str),
    RenameSession,
    RenameTab,
    ReattachPane,
    MovePaneToTab,
    TransferTab,
    DisconnectHost,
    ConfirmClose,
    RenamePane,
    Find,
    CopyCharacter,
    CopySearch,
    SendKey,
}

impl Sheet {
    pub(super) fn list_mode(&self) -> Option<&'static str> {
        match self {
            Sheet::Commands => Some("palette"),
            Sheet::Sessions | Sheet::Navigate | Sheet::SessionMenu => Some("switcher"),
            Sheet::ActivityFilter => Some("activity"),
            _ => None,
        }
    }
}

pub(super) struct Picker {
    pub(super) id: uuid::Uuid,
    origin: gpui::WindowId,
    _navigation_clock: Option<gpui::Task<()>>,
    pub(super) browser: Option<super::file_actions::Browser>,
    pub(super) download: Option<super::file_actions::Download>,
    ports: Option<PortsPicker>,
    block_actions: block_actions::BlockActions,
    target_rows: Vec<Choice>,
    target_request: Option<gpui::Task<()>>,
    detached: Option<Vec<Choice>>,
    projects: projects::ProjectPicker,
    block_flavor: Option<String>,
    pub(super) confirmation: Option<super::layout_actions::CloseConfirmation>,
    pub(super) kind: Sheet,
    pub(super) query: String,
    pub(super) selection: Range<usize>, // UTF-16 coordinates of the editable text.
    pub(super) marked: Option<Range<usize>>,
    pub(super) chosen: usize,
    navigation_filter: palette::NavigationFilter,
    session_menu_anchor: Option<session_menu::Anchor>,
    pub(super) scroll: ScrollHandle,
    command_scroll: Option<gpui::ListState>,
    target_session: Option<String>,
    target_id: Option<String>,
    field_layout: Option<field::FieldLayout>,
    host_address: Option<String>,
    host_edit: Option<host_edit::HostEdit>,
    host_lookup: Option<gpui::Task<()>>,
    host_progress: Option<String>,
    catalog: Vec<SavedHost>,
    layouts: Vec<rex_api::workspace::SessionLayoutTemplate>,
    loading_hosts: bool,
    dragging: bool,
    reversed: bool,
    pub(super) key_error: Option<String>,
    pending_key: Option<gpui::Task<()>>,
}

impl Picker {
    fn pairing(&self) -> bool {
        self.host_address
            .as_deref()
            .is_some_and(|address| address.starts_with("rex://pair?"))
    }
}

#[derive(Clone)]
pub(super) struct Choice {
    pub(super) title: String,
    pub(super) action: String,
    pub(super) args: Value,
}

pub(super) fn setting(action: &str) -> Option<&'static str> {
    action.strip_prefix("client.setting.")?;
    crate::workspace::workspace_keys::action_title(action)
}

impl WorkspaceUi {
    pub(super) fn open_pane_transfer(
        &mut self,
        block: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_sheet(Sheet::MovePaneToTab, String::new(), window, cx);
        if let Some(picker) = self
            .picker
            .as_mut()
            .filter(|p| p.kind == Sheet::MovePaneToTab)
        {
            picker.target_id = Some(block);
        }
    }

    pub(super) fn open_tab_transfer(
        &mut self,
        session: String,
        tab: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_sheet(Sheet::TransferTab, String::new(), window, cx);
        if let Some(picker) = self
            .picker
            .as_mut()
            .filter(|picker| picker.kind == Sheet::TransferTab)
        {
            picker.target_session = Some(session);
            picker.target_id = Some(tab);
        }
    }

    pub(super) fn open_context_rename(
        &mut self,
        sheet: Sheet,
        initial: String,
        session: String,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_sheet(sheet, initial, window, cx);
        if let Some(picker) = self.picker.as_mut().filter(|p| {
            matches!(
                p.kind,
                Sheet::RenameSession | Sheet::RenameTab | Sheet::RenamePane
            )
        }) {
            picker.target_session = Some(session);
            picker.target_id = id;
        }
    }

    pub(super) fn open_option(
        &mut self,
        spec: &'static options::Spec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_activity_status(spec.id, window, cx) {
            return;
        }
        let value = cx.global::<Preferences>().value(spec.id);
        let initial = match spec.kind {
            _ if FONT_FACES.contains(&spec.id) => String::new(),
            Kind::Bool(_) | Kind::Choice(..) => String::new(),
            _ => options::display_value(&value),
        };
        self.open_sheet(Sheet::Option(spec.id), initial, window, cx);
        let chosen = self
            .choices(cx)
            .iter()
            .position(|choice| choice.args["value"] == value);
        if let (Some(picker), Some(i)) = (&mut self.picker, chosen) {
            picker.chosen = i;
        }
    }
    fn choices(&self, cx: &gpui::App) -> Vec<Choice> {
        let Some(picker) = &self.picker else {
            return vec![];
        };
        let mut items: Vec<Choice> = match picker.kind {
            Sheet::ActivityStatus(id) => {
                let p = cx.global::<Preferences>();
                let mut rows = vec![Choice {
                    title: format!("{} Activity", if p.flag(id) { "Disable" } else { "Enable" }),
                    action: String::new(),
                    args: json!({"value":!p.flag(id)}),
                }];
                rows.extend(options::activity::CHANNELS.iter().map(|(key, label)| {
                    let enabled = p.activity.activity_channel(id, key);
                    Choice {
                        title: format!("{label} · {}", if enabled { "On" } else { "Off" }),
                        action: String::new(),
                        args: json!({"channel":key,"value":!enabled}),
                    }
                }));
                rows
            }
            Sheet::EditHost | Sheet::MoveHost(_) => picker
                .catalog
                .iter()
                .filter(|host| host.desktop_endpoints().next().is_some())
                .map(|host| Choice {
                    title: host.label.clone(),
                    action: String::new(),
                    args: json!({"saved_host":host}),
                })
                .collect(),
            Sheet::EditIcon => host_edit::icons(picker),
            Sheet::ActivityFilter => self.activity_tab_rows(cx),
            Sheet::Navigate | Sheet::NavigateSession => self.navigation_rows(picker, cx),
            Sheet::Projects => self.project_settings_rows(picker),
            Sheet::NavigationHistory(forward) => self.history_rows(forward, cx),
            Sheet::TransferTab => {
                let (Some(state), Some(session), Some(tab)) = (
                    &self.connection.session.state,
                    &picker.target_session,
                    &picker.target_id,
                ) else {
                    return vec![];
                };
                state.sessions.iter().enumerate().filter(|(_, other)| other.session_id != *session).map(|(index, other)| Choice {
                    title: label(&other.label, &format!("Session {}", index + 1)),
                    action: "client.tab.move_to_session".into(),
                    args: json!({"session_id":session,"window_id":tab,"to_session_id":other.session_id}),
                }).collect()
            }
            Sheet::DisconnectHost => self
                .host_connections()
                .filter(|host| !host.identity.is_local())
                .map(|host| Choice {
                    title: host.identity.name.clone(),
                    action: "client.host.disconnect".into(),
                    args: json!({"host_id":host.identity.id.0}),
                })
                .collect(),
            Sheet::Scratchpads => self.scratchpad_rows(&picker.query),
            Sheet::SessionLayouts => picker
                .layouts
                .iter()
                .map(|template| Choice {
                    title: template.name.clone(),
                    action: "session.new.with_layout".into(),
                    args: json!({"layout":template.id}),
                })
                .collect(),
            Sheet::SessionMenu => self.session_menu_rows(),
            Sheet::Targets => return picker.target_rows.clone(),
            Sheet::Sessions => {
                let mut rows: Vec<_> = self
                    .connection
                    .session
                    .state
                    .iter()
                    .flat_map(|s| &s.sessions)
                    .enumerate()
                    .map(|(i, s)| Choice {
                        title: label(&s.label, &format!("Session {}", i + 1)),
                        action: "session.select".into(),
                        args: json!({"session_id":s.session_id}),
                    })
                    .collect();
                if self.can("session.new", &Value::Null) {
                    rows.push(Choice {
                        title: "New Session".into(),
                        action: "session.new".into(),
                        args: Value::Null,
                    });
                }
                rows.push(Choice {
                    title: "Switch Host…".into(),
                    action: "client.host.switch".into(),
                    args: Value::Null,
                });
                rows.push(Choice {
                    title: "Add Remote Host…".into(),
                    action: "client.host.add".into(),
                    args: Value::Null,
                });
                rows
            }
            Sheet::Hosts
            | Sheet::ConnectHost
            | Sheet::HostsNewWindow
            | Sheet::NewSessionHost
            | Sheet::RemoveHost => {
                let switch = picker.kind != Sheet::RemoveHost;
                let switch_action = match picker.kind {
                    Sheet::NewSessionHost => "session.new.on_host",
                    Sheet::HostsNewWindow => "client.host.open_in_new_window",
                    Sheet::ConnectHost => "client.host.connect",
                    _ => "client.host.switch",
                };
                let mut rows = Vec::new();
                if switch
                    && (picker.kind != Sheet::ConnectHost
                        || !self.host_connections().any(|host| host.identity.is_local()))
                {
                    rows.push(Choice {
                        title: "Local".into(),
                        action: switch_action.into(),
                        args: json!({"local":true}),
                    });
                }
                for host in &picker.catalog {
                    if switch && host.desktop_endpoints().next().is_none() {
                        continue;
                    }
                    if picker.kind == Sheet::ConnectHost
                        && host
                            .desktop_endpoints()
                            .filter_map(|endpoint| {
                                rex_client::remote::hosts::desktop_address(endpoint).ok()
                            })
                            .any(|key| {
                                self.host_connections()
                                    .any(|host| host.identity.canonical_key == key)
                            })
                    {
                        continue;
                    }
                    rows.push(Choice {
                        title: host.label.clone(),
                        action: if switch {
                            switch_action
                        } else {
                            "client.host.remove"
                        }
                        .into(),
                        args: json!({"saved_host":host}),
                    });
                }
                for host in &cx.global::<Preferences>().history.remote_hosts {
                    if rex_client::remote::hosts::desktop_address(host).is_ok_and(|canonical| {
                        (picker.kind == Sheet::ConnectHost
                            && self
                                .host_connections()
                                .any(|host| host.identity.canonical_key == canonical))
                            || picker
                                .catalog
                                .iter()
                                .any(|h| h.endpoints.contains(&canonical))
                    }) {
                        continue;
                    }
                    rows.push(Choice {
                        title: host.clone(),
                        action: if switch {
                            switch_action
                        } else {
                            "client.host.remove"
                        }
                        .into(),
                        args: json!({"host":host}),
                    });
                }
                if matches!(picker.kind, Sheet::Hosts | Sheet::ConnectHost) {
                    rows.push(Choice {
                        title: "Add Remote Host…".into(),
                        action: "client.host.add".into(),
                        args: Value::Null,
                    });
                    rows.push(Choice {
                        title: "Discover Rex Server…".into(),
                        action: "client.host.discover".into(),
                        args: Value::Null,
                    });
                }
                rows
            }
            Sheet::ListeningPorts => picker
                .ports
                .as_ref()
                .map_or_else(Vec::new, |ports| self.listening_port_choices(ports)),
            Sheet::SplitHost => picker
                .catalog
                .iter()
                .map(|host| Choice {
                    title: host.label.clone(),
                    action: "pane.split.on_host".into(),
                    args: json!({"host":host.id}),
                })
                .collect(),
            Sheet::CloseForwards => {
                let mut rows = Vec::new();
                for (label, owner) in crate::workspace::forwards::ForwardWindows::all(cx) {
                    let id = owner.entity_id().as_u64();
                    let registry = owner.read(cx);
                    rows.extend(registry.iter().map(|f| Choice {
                        title: format!("{label} · {} → {}", f.url, f.target),
                        action: String::new(),
                        args: json!({"owner":id,"url":f.url}),
                    }));
                    rows.extend(
                        registry
                            .session_forwards
                            .iter()
                            .map(|(key, (name, _))| Choice {
                                title: format!("{label} · {name}"),
                                action: String::new(),
                                args: json!({"owner":id,"session_forward":key.to_string()}),
                            }),
                    );
                }
                rows.sort_by(|a, b| a.title.cmp(&b.title));
                if rows.len() > 1 {
                    rows.push(Choice {
                        title: "Close All Port Forwards".into(),
                        action: String::new(),
                        args: json!({"all":true}),
                    });
                }
                rows
            }
            Sheet::ForwardPort => {
                let mut rows = vec![Choice {
                    title: "Forward a port…".into(),
                    action: "client.host.forward_port".into(),
                    args: json!({"new":true}),
                }];
                if let Some(state) = &self.connection.session.state {
                    let windows_server = state
                        .server
                        .build
                        .as_ref()
                        .is_some_and(|build| build.platform.starts_with("windows"));
                    if cfg!(unix) && !windows_server && state.server.supports_ssh_agent_forwarding()
                    {
                        rows.push(Choice {
                            title: "Forward SSH agent to this session".into(),
                            action: String::new(),
                            args: json!({"agent_forward": true}),
                        });
                    }
                    if (cfg!(unix) || !windows_server) && state.server.supports_socket_forwarding()
                    {
                        for (title, remote) in [
                            ("Listen on this machine (port or socket)…", false),
                            ("Listen on the server (port or socket)…", true),
                        ] {
                            rows.push(Choice {
                                title: title.into(),
                                action: String::new(),
                                args: json!({"socket_forward": remote}),
                            });
                        }
                    }
                }
                rows.extend(
                    self.connection
                        .port_forwards
                        .read(cx)
                        .session_forwards
                        .iter()
                        .map(|(id, (label, _))| Choice {
                            title: format!("Stop forwarding {label}"),
                            action: String::new(),
                            args: json!({"stop_session_forward": id.to_string()}),
                        }),
                );
                if self.listening_ports_available(None) {
                    rows.push(Choice {
                        title: "Show Listening Ports…".into(),
                        action: "client.host.listening_ports".into(),
                        args: Value::Null,
                    });
                }
                rows.extend(
                    self.connection
                        .port_forwards
                        .read(cx)
                        .iter()
                        .map(|forward| Choice {
                            title: format!("Stop forwarding {} to {}", forward.url, forward.target),
                            action: "client.host.forward_port".into(),
                            args: json!({"close":forward.url}),
                        }),
                );
                rows
            }
            Sheet::ReattachPane => picker.detached.clone().unwrap_or_default(),
            Sheet::MovePaneToTab => {
                let Some(active) = self.tab() else {
                    return vec![];
                };
                self.pane_move_targets(&active.window_id)
                    .map(|(session, tab)| {
                        let title = label(&tab.label, "Tab");
                        Choice {
                            title: if picker.target_session.as_ref() == Some(&session.session_id) {
                                title
                            } else {
                                format!("{} / {title}", label(&session.label, "Session"))
                            },
                            action: "pane.move_to_tab".into(),
                            args: json!({"session_id":session.session_id,"window_id":tab.window_id}),
                        }
                    })
                    .collect()
            }
            Sheet::InterfaceSetting(setting) => setting.choices(),
            Sheet::Browser => self.file_rows(cx),
            Sheet::Option(id) => {
                let values = match options::find_generic(id).map(|s| s.kind) {
                    _ if FONT_FACES.contains(&id) => {
                        crate::config::fonts::font_styles(cx.global::<Preferences>(), id)
                            .into_iter()
                            .map(|style| (style.clone(), json!(style)))
                            .collect()
                    }
                    Some(Kind::Bool(_)) => vec![
                        ("On".to_owned(), json!(true)),
                        ("Off".to_owned(), json!(false)),
                    ],
                    Some(Kind::Choice(choices, _)) => choices
                        .iter()
                        .map(|choice| (options::choice_label(choice), json!(choice)))
                        .collect(),
                    _ => Vec::new(),
                };
                values
                    .into_iter()
                    .map(|(title, value)| Choice {
                        title,
                        action: id.into(),
                        args: json!({"value":value}),
                    })
                    .collect()
            }
            Sheet::Themes(dark) => crate::config::theme::available()
                .into_iter()
                .filter(|t| t.dark == dark)
                .map(|theme| Choice {
                    title: theme.name.clone(),
                    action: "client.theme.change".into(),
                    args: json!({"theme":theme.id}),
                })
                .collect(),
            Sheet::Commands => crate::workspace::workspace_keys::palette_commands()
                .filter(|(action, _)| {
                    options::find_generic(action)
                        .is_none_or(|spec| cx.global::<Preferences>().shows_option(spec))
                })
                .map(|(action, title)| Choice {
                    title: if action == "client.update.accept" {
                        super::updates::accept_title(cx).unwrap_or_else(|| title.into())
                    } else {
                        title.into()
                    },
                    action: action.into(),
                    args: Value::Null,
                })
                .collect(),
            _ => vec![],
        };
        if matches!(
            picker.kind,
            Sheet::Sessions | Sheet::SessionMenu | Sheet::Navigate
        ) {
            self.append_projects(picker, &mut items);
        }
        if picker.kind == Sheet::Commands && self.custom_action_available() {
            items.extend(
                cx.global::<crate::config::custom_actions::Catalog>()
                    .actions
                    .iter()
                    .filter(|spec| spec.lua.is_some() || self.command_action_available())
                    .map(|spec| Choice {
                        title: spec.title.clone(),
                        action: crate::config::custom_actions::ACTION.into(),
                        args: json!({"id":spec.id}),
                    }),
            );
        }
        if picker.kind == Sheet::Commands {
            if let Some(state) = &self.connection.session.state
                && self.active_id().is_some()
            {
                items.extend(state.terminal_plugins.iter().map(|(flavor, spec)| Choice {
                    title: format!("Open {} in Split", spec.title),
                    action: "rexorz.block.split".into(),
                    args: json!({"flavor": flavor}),
                }));
            }
            let creator = self.active_id().and_then(|id| self.block_creator(id));
            for action in self
                .extra_actions()
                .filter(|a| super::actions::palette_action(a, creator))
            {
                if let Some(title) = &action.title
                    && !title.is_empty()
                {
                    let row = Choice {
                        title: title.clone(),
                        action: action.name.clone(),
                        args: Value::Null,
                    };
                    if picker.block_actions.includes(action, &row.args) {
                        items.push(row);
                    }
                }
            }
        }
        if picker.kind == Sheet::Commands {
            for (title, action, args) in self.plugin_palette_choices(cx) {
                items.push(Choice {
                    title,
                    action,
                    args,
                });
            }
        }
        let query = picker.query.to_lowercase();
        if matches!(
            picker.kind,
            Sheet::Commands
                | Sheet::Sessions
                | Sheet::SessionMenu
                | Sheet::Navigate
                | Sheet::NavigateSession
                | Sheet::Projects
                | Sheet::ActivityFilter
                | Sheet::ListeningPorts
        ) {
            let terms: Vec<_> = query.split_whitespace().collect();
            if !terms.is_empty() {
                items.retain(|c| {
                    let title = c.title.to_lowercase();
                    terms.iter().all(|term| title.contains(term))
                });
            }
        } else {
            items.retain(|c| c.title.to_lowercase().contains(&query));
        }
        if palette::is_palette(&picker.kind) {
            items.retain(|row| {
                picker
                    .navigation_filter
                    .includes(palette::section(&picker.kind, row))
            });
            // Keep each section together and let an exact command win over a prefix.
            let exact = |row: &Choice| {
                picker.kind == Sheet::Commands && row.title.eq_ignore_ascii_case(query.trim())
            };
            let first = items
                .iter()
                .find(|row| exact(row))
                .map(|row| palette::section(&picker.kind, row));
            items.sort_by_key(|row| {
                let section = palette::section(&picker.kind, row);
                (Some(section) != first, section, !exact(row))
            });
        }
        items
    }

    pub(super) fn open_sheet(
        &mut self,
        kind: Sheet,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = if kind == Sheet::Sessions && Self::new_quick_switcher(cx) {
            Sheet::Navigate
        } else {
            kind
        };
        if self.prompt.is_some() && kind != Sheet::Prompt {
            if let (Some(request), Some(commands)) = (
                self.external_call.take(),
                self.connection.session.commands.as_ref(),
            ) {
                let _ = commands.reply_perform(
                    request.call_id,
                    Err(("refused", "A prompt is already open in this window")),
                );
            }
            return;
        }
        self.connection.session.keys.reset();
        let all = 0..initial.encode_utf16().count();
        let target_session = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
            .map(|v| v.session_id.clone());
        let target_id = match kind {
            Sheet::MovePaneToTab
            | Sheet::ReattachPane
            | Sheet::BrowserAddress
            | Sheet::BlockOptions
            | Sheet::Find
            | Sheet::RenamePane
            | Sheet::SendKey => self.active_id().map(str::to_owned),
            Sheet::RenameTab => self.tab().map(|t| t.window_id.clone()),
            _ => None,
        };
        let layouts = if kind == Sheet::SessionLayouts {
            crate::config::layouts::LayoutCatalog::load().map(|catalog| catalog.templates)
        } else {
            Ok(Vec::new())
        };
        let (layouts, layout_error) = match layouts {
            Ok(layouts) => (layouts, None),
            Err(error) => (Vec::new(), Some(format!("{error:#}"))),
        };
        let picker = self.picker.insert(Picker {
            id: uuid::Uuid::new_v4(),
            origin: window.window_handle().window_id(),
            _navigation_clock: matches!(kind, Sheet::Navigate | Sheet::NavigateSession).then(
                || {
                    cx.spawn(async move |view, cx| {
                        loop {
                            cx.background_executor().timer(Duration::from_secs(1)).await;
                            if view.update(cx, |_, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    })
                },
            ),
            browser: None,
            download: None,
            ports: None,
            block_actions: Default::default(),
            target_rows: Vec::new(),
            target_request: None,
            detached: None,
            projects: Default::default(),
            block_flavor: None,
            confirmation: None,
            target_id,
            target_session,
            query: initial,
            selection: all,
            marked: None,
            chosen: 0,
            navigation_filter: Default::default(),
            session_menu_anchor: None,
            scroll: ScrollHandle::new(),
            command_scroll: (kind == Sheet::Commands)
                .then(|| gpui::ListState::new(0, gpui::ListAlignment::Top, px(70.))),
            field_layout: None,
            host_address: None,
            host_edit: None,
            host_lookup: None,
            host_progress: None,
            catalog: Vec::new(),
            layouts,
            loading_hosts: matches!(
                kind,
                Sheet::Hosts
                    | Sheet::ConnectHost
                    | Sheet::HostsNewWindow
                    | Sheet::NewSessionHost
                    | Sheet::EditHost
                    | Sheet::MoveHost(_)
                    | Sheet::RemoveHost
            ),
            dragging: false,
            reversed: false,
            key_error: layout_error,
            pending_key: None,
            kind,
        });
        if matches!(
            picker.kind,
            Sheet::Sessions | Sheet::SessionMenu | Sheet::Navigate | Sheet::Projects
        ) && !self.connection.identity.read_only
        {
            self.load_projects(window, cx);
        } else if picker.kind == Sheet::Commands {
            self.sync_block_actions(cx);
        } else if picker.kind == Sheet::Targets {
            self.lookup_target(None, window, cx);
        } else if picker.kind == Sheet::ReattachPane {
            self.load_detached_panes(cx);
        } else if picker.kind == Sheet::SplitHost {
            let socket = self.connection.identity.socket.clone();
            let request = picker.id;
            let load = cx.background_spawn(async move {
                super::file_actions::run_file_task(async {
                    let reply =
                        rex_api::raw::call_api(&socket, "rexorz", "hosts.list", None, json!({}))
                            .await?;
                    let rows = reply["hosts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|value| serde_json::from_value::<SavedHost>(value.clone()))
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                    Ok::<_, anyhow::Error>(rows)
                })
            });
            cx.spawn_in(window, async move |view, cx| {
                let hosts = load.await;
                let _ = view.update_in(cx, |ui, _, cx| {
                    if let Some(picker) = ui.picker.as_mut().filter(|p| p.id == request) {
                        match hosts {
                            Ok(hosts) if hosts.is_empty() => {
                                picker.key_error = Some("This server has no saved hosts.".into())
                            }
                            Ok(hosts) => picker.catalog = hosts,
                            Err(error) => picker.key_error = Some(error.to_string()),
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        } else if picker.loading_hosts {
            let request = picker.id;
            let load = cx.background_spawn(async { saved_hosts() });
            cx.spawn_in(window, async move |view, cx| {
                let result = load.await;
                let _ = view.update_in(cx, |ui, _, cx| {
                    let Some(p) = ui.picker.as_mut().filter(|p| p.id == request) else {
                        return;
                    };
                    p.loading_hosts = false;
                    match result {
                        Ok(table) => {
                            crate::workspace::hosts::update_saved_hosts(table.hosts, cx);
                            p.catalog = cx
                                .global::<crate::workspace::hosts::RemoteHosts>()
                                .saved
                                .clone();
                            if !table.warnings.is_empty() {
                                ui.connection.session.notice = Some(table.warnings.join("\n"));
                            }
                        }
                        Err(e) => ui.connection.session.notice = Some(format!("{e:#}")),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        self.focus_terminal(window, cx);
        cx.notify();
    }

    pub(super) fn close_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt.is_some()
            && self
                .picker
                .as_ref()
                .is_some_and(|p| p.kind == Sheet::Prompt)
        {
            self.cancel_script_prompt(cx);
            return;
        }
        if self.picker.as_ref().is_some_and(|p| p.kind == Sheet::Find)
            && let Some(pane) = self
                .picker
                .as_ref()
                .and_then(|p| p.target_id.as_ref())
                .and_then(|id| self.connection.pane_registry.terminals.get(id))
        {
            pane.update(cx, |p, cx| p.find_text(None, cx));
        }
        self.picker = None;
        self.connection.session.keys.reset();
        self.focus_terminal(window, cx);
        cx.notify();
    }

    pub(super) fn sync_sheet_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.picker.as_ref() else {
            return;
        };
        if p.kind == Sheet::Commands {
            self.sync_block_actions(cx);
            return;
        }
        let session = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref());
        let gone = match p.kind {
            Sheet::ListeningPorts => p
                .ports
                .as_ref()
                .is_none_or(|ports| !self.sync_listening_ports(ports)),
            Sheet::Browser => p.browser.as_ref().is_some_and(|b| {
                Some(b.block()) != self.active_id()
                    || Some(b.session()) != session.map(|s| s.session_id.as_str())
            }),
            Sheet::Targets | Sheet::SocketForward { .. } | Sheet::ForwardPort => {
                p.target_session.as_deref() != session.map(|s| s.session_id.as_str())
            }
            Sheet::BrowserAddress | Sheet::BlockOptions | Sheet::ReattachPane => {
                p.target_id.as_deref() != self.active_id()
                    || p.target_session.as_deref() != session.map(|s| s.session_id.as_str())
            }
            Sheet::MovePaneToTab => {
                p.target_session.as_deref() != session.map(|s| s.session_id.as_str())
                    || p.target_id.as_deref().is_none_or(|block| {
                        self.tab().is_none_or(|tab| {
                            !tab.layers
                                .iter()
                                .flat_map(|layer| &layer.blocks)
                                .any(|pane| pane.block_id == block)
                        })
                    })
            }
            Sheet::TransferTab => p
                .target_session
                .as_deref()
                .zip(p.target_id.as_deref())
                .is_none_or(|(session, tab)| {
                    !self.can_transfer_tabs(session, &self.tab_group(session, tab))
                }),
            Sheet::Find | Sheet::SendKey => p.target_id.as_deref() != self.active_id(),
            Sheet::RenameSession => p.target_session.as_ref().is_none_or(|id| {
                self.connection
                    .session
                    .state
                    .as_ref()
                    .is_none_or(|state| !state.sessions.iter().any(|s| &s.session_id == id))
            }),
            Sheet::RenameTab => p.target_session.as_ref().is_none_or(|id| {
                self.connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|state| state.session_view(id))
                    .is_none_or(|view| {
                        !view
                            .windows
                            .iter()
                            .any(|t| Some(&t.window_id) == p.target_id.as_ref())
                    })
            }),
            Sheet::Scratchpads | Sheet::RenamePane => session.is_none_or(|view| {
                if p.target_session.as_ref() != Some(&view.session_id) {
                    return true;
                }
                match p.kind {
                    Sheet::RenamePane => !view
                        .windows
                        .iter()
                        .flat_map(|t| &t.layers)
                        .flat_map(|l| &l.blocks)
                        .any(|b| Some(&b.block_id) == p.target_id.as_ref()),
                    _ => false,
                }
            }),
            _ => false,
        };
        if gone {
            self.close_sheet(window, cx);
        }
    }

    fn submit_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        let new_label = picker.query.trim().to_owned();
        let action = match picker.kind {
            Sheet::Shortcuts(ref dialog) => {
                if let Some((_, row)) = self
                    .shortcut_rows(dialog, &picker.query)
                    .into_iter()
                    .nth(picker.chosen)
                    && let Some(Picker {
                        kind: Sheet::Shortcuts(dialog),
                        ..
                    }) = &mut self.picker
                {
                    let update = dialog.choose(row);
                    self.commit_shortcut(update, window, cx);
                }
                return;
            }
            Sheet::Targets => {
                let query = picker
                    .target_rows
                    .get(picker.chosen)
                    .map_or(new_label, |row| row.action.clone());
                if !query.is_empty() {
                    self.lookup_target(Some(query), window, cx);
                }
                return;
            }
            Sheet::ProjectPath(host, setting) => {
                self.edit_project(host, setting, picker.query.clone(), true, window, cx);
                return;
            }
            Sheet::BlockOptions => {
                let Some(flavor) = picker.block_flavor.clone() else {
                    return;
                };
                match serde_json::from_str::<serde_json::Map<String, Value>>(&new_label) {
                    Ok(options) => {
                        self.close_sheet(window, cx);
                        self.act(
                            "rexorz.block.split",
                            &json!({"flavor":flavor, "options":options}),
                            window,
                            cx,
                        );
                    }
                    Err(err) => {
                        if let Some(picker) = &mut self.picker {
                            picker.key_error = Some(err.to_string());
                        }
                        cx.notify();
                    }
                }
                return;
            }
            Sheet::DownloadProgress => return,
            Sheet::BrowserAddress => {
                let target = picker
                    .target_id
                    .as_ref()
                    .filter(|id| Some(id.as_str()) == self.active_id());
                match target
                    .map(|id| super::actions::browser_split(id.clone(), &new_label))
                    .transpose()
                {
                    Ok(action) => action,
                    Err(error) => {
                        if let Some(picker) = &mut self.picker {
                            picker.key_error = Some(error.to_string());
                        }
                        cx.notify();
                        return;
                    }
                }
            }
            Sheet::Option(id)
                if !FONT_FACES.contains(&id)
                    && options::find_generic(id)
                        .is_some_and(|s| !matches!(s.kind, Kind::Bool(_) | Kind::Choice(..))) =>
            {
                let Some(spec) = options::find_generic(id) else {
                    return;
                };
                match spec.parse(&picker.query) {
                    Ok(value) => {
                        self.close_sheet(window, cx);
                        self.act(id, &json!({"value":value}), window, cx);
                    }
                    Err(error) => {
                        if let Some(picker) = &mut self.picker {
                            picker.key_error = Some(error.to_string());
                        }
                        cx.notify();
                    }
                }
                return;
            }
            Sheet::SocketForward { remote } => {
                if !new_label.is_empty() {
                    self.close_sheet(window, cx);
                    let forward = if remote {
                        SessionForward::Remote(new_label)
                    } else {
                        SessionForward::Local(new_label)
                    };
                    self.start_session_forward(forward, cx);
                }
                return;
            }
            Sheet::ForwardTarget => {
                if !new_label.is_empty() {
                    self.close_sheet(window, cx);
                    self.act(
                        "client.host.forward_port",
                        &json!({"target":new_label}),
                        window,
                        cx,
                    );
                }
                return;
            }
            Sheet::InterfaceSetting(setting) if setting.is_padding() => {
                self.submit_padding(setting, &new_label, window, cx);
                return;
            }
            Sheet::SendKey => {
                if picker.pending_key.is_some() {
                    return;
                }
                let pane = picker
                    .target_id
                    .as_deref()
                    .filter(|id| Some(*id) == self.active_id())
                    .and_then(|id| self.connection.pane_registry.terminals.get(id));
                let Some(pane) = pane else {
                    self.close_sheet(window, cx);
                    return;
                };
                match pane.update(cx, |pane, cx| pane.send_chord(&new_label, cx)) {
                    Ok(accepted) => {
                        let task = cx.spawn_in(window, async move |view, cx| {
                            let result = accepted.await;
                            let _ = view.update_in(cx, |ui, window, cx| match result {
                                Ok(()) => ui.close_sheet(window, cx),
                                Err(error) => {
                                    if let Some(p) = &mut ui.picker {
                                        p.key_error = Some(error.to_string());
                                        p.pending_key = None;
                                    }
                                    cx.notify();
                                }
                            });
                        });
                        if let Some(picker) = &mut self.picker {
                            picker.pending_key = Some(task);
                        }
                    }
                    Err(error) => {
                        if let Some(picker) = &mut self.picker {
                            picker.key_error = Some(error.to_string());
                        }
                        cx.notify();
                    }
                }
                return;
            }
            Sheet::CopyCharacter | Sheet::CopySearch => {
                self.copy_query(picker.query.clone(), window, cx);
                return;
            }
            Sheet::SshHost | Sheet::DiscoverHost => {
                if !new_label.is_empty() && picker.host_lookup.is_none() {
                    if new_label.starts_with("rex://pair?") {
                        self.open_pair_link(new_label, window, cx);
                    } else {
                        self.discover_host(new_label, window, cx);
                    }
                }
                return;
            }
            Sheet::HostLabel | Sheet::EditAddress if picker.host_edit.is_some() => {
                self.advance_host_edit(new_label, window, cx);
                return;
            }
            Sheet::HostLabel => {
                if !new_label.is_empty()
                    && let Some(address) = picker.host_address.clone()
                {
                    if picker.pairing() {
                        if picker.host_lookup.is_none() {
                            self.join_paired_host(address, new_label, window, cx);
                        }
                        return;
                    }
                    self.close_sheet(window, cx);
                    crate::workspace::hosts::add_host(
                        new_label,
                        address,
                        self.connection.identity.read_only,
                        window,
                        cx,
                    );
                }
                return;
            }
            Sheet::RenameSession => picker.target_session.as_ref().map(|session_id| {
                WorkspaceAction::RenameSession(new_label).in_session(session_id.clone())
            }),
            Sheet::RenameTab => picker
                .target_id
                .as_ref()
                .zip(picker.target_session.as_ref())
                .map(|(id, session_id)| {
                    WorkspaceAction::RenameWindow {
                        window_id: id.clone(),
                        label: new_label,
                    }
                    .in_session(session_id.clone())
                }),
            Sheet::RenamePane => picker
                .target_id
                .as_ref()
                .map(|id| WorkspaceAction::RenameBlock {
                    block_id: id.clone(),
                    label: new_label,
                }),
            _ => {
                let choices = self.choices(cx);
                let index = if palette::is_palette(&picker.kind) {
                    picker.chosen.min(choices.len().saturating_sub(1))
                } else {
                    picker.chosen
                };
                let Some(selected) = choices.into_iter().nth(index) else {
                    return;
                };
                self.choose_row(selected, window, cx);
                return;
            }
        };
        self.close_sheet(window, cx);
        if let Some(action) = action {
            self.send(action, cx);
        }
    }

    fn choose_row(&mut self, row: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.picker.as_ref().map(|p| &p.kind);
        let disabled = self
            .picker
            .as_ref()
            .and_then(|p| p.block_actions.disabled_reason(&row.action, &row.args));
        if kind == Some(&Sheet::Commands)
            && (disabled.is_some() || !self.can(&row.action, &row.args))
        {
            let reason = if let Some(reason) = disabled {
                reason
            } else if row.action == "client.notice.dismiss" {
                "There is no notice to dismiss."
            } else if self.connection.session.commands.is_none() {
                "Connect to a Rex server to use this command."
            } else if self.connection.identity.read_only {
                "This window is read-only."
            } else if row.action.starts_with("client.tab.move_to_") {
                "Moving a tab requires an attached tab, another session, and a server that supports tab transfers."
            } else if row.action.starts_with("client.navigate.") {
                "There is no destination in this direction in navigation history."
            } else if row.action.starts_with("pane.copy_mode.") {
                "Select a terminal that supports copy mode."
            } else if self.active_id().is_none() {
                "Select a pane to use this command."
            } else {
                "The current pane or session does not support this command."
            };
            drop(window.prompt(
                gpui::PromptLevel::Info,
                &row.title,
                Some(reason),
                &["OK"],
                cx,
            ));
            return;
        }
        if row.action == "rexorz.block.split"
            && let Some(flavor) = row.args["flavor"].as_str()
            && let Some(spec) = self
                .connection
                .session
                .state
                .as_ref()
                .and_then(|s| s.terminal_plugins.get(flavor))
            && !spec.required_options.is_empty()
        {
            let options: serde_json::Map<_, _> = spec
                .required_options
                .iter()
                .cloned()
                .map(|key| (key, Value::Null))
                .collect();
            self.open_sheet(Sheet::BlockOptions, json!(options).to_string(), window, cx);
            if let Some(picker) = &mut self.picker {
                picker.block_flavor = Some(flavor.to_owned());
            }
            return;
        }
        if kind == Some(&Sheet::Targets) {
            self.lookup_target(Some(row.action), window, cx);
            return;
        }
        if kind == Some(&Sheet::EditIcon) {
            self.commit_host_edit(row, window, cx);
            return;
        }
        if kind == Some(&Sheet::SessionMenu) && row.args["menu_host"].is_object() {
            self.choose_session_menu_row(&row, window, cx);
            return;
        }
        if matches!(
            kind,
            Some(Sheet::Sessions | Sheet::SessionMenu | Sheet::Navigate | Sheet::Projects)
        ) && self.choose_project_row(&row, window, cx)
        {
            return;
        }
        let kind = self.picker.as_ref().map(|p| &p.kind);
        if kind == Some(&Sheet::CloseForwards) {
            self.close_sheet(window, cx);
            let all = row.args["all"] == true;
            for (_, owner) in crate::workspace::forwards::ForwardWindows::all(cx) {
                if all || Some(owner.entity_id().as_u64()) == row.args["owner"].as_u64() {
                    owner.update(cx, |registry, cx| {
                        registry.close_selected(
                            all,
                            row.args["url"].as_str(),
                            row.args["session_forward"]
                                .as_str()
                                .and_then(|id| id.parse().ok()),
                            cx,
                        )
                    });
                }
            }
            return;
        }
        if kind == Some(&Sheet::ForwardPort) {
            // These operations expose a local socket to the session. Start them
            // only from an explicit picker choice on this machine.
            if row.args["agent_forward"] == true {
                self.close_sheet(window, cx);
                self.start_session_forward(SessionForward::SshAgent(None), cx);
                return;
            }
            if let Some(remote) = row.args["socket_forward"].as_bool() {
                self.open_sheet(Sheet::SocketForward { remote }, String::new(), window, cx);
                return;
            }
            if let Some(id) = row.args["stop_session_forward"]
                .as_str()
                .and_then(|id| uuid::Uuid::parse_str(id).ok())
            {
                self.close_sheet(window, cx);
                self.connection.port_forwards.update(cx, |forwards, cx| {
                    forwards.session_forwards.remove(&id);
                    cx.notify();
                });
                return;
            }
        }
        if kind == Some(&Sheet::ListeningPorts) {
            self.use_listening_port(&row, false, window, cx);
            return;
        }
        if kind == Some(&Sheet::Scratchpads) {
            self.close_sheet(window, cx);
            self.scratchpad_action(&row.args, window, cx);
            return;
        }
        if kind == Some(&Sheet::Browser) {
            self.choose_file_row(&row, window, cx);
            return;
        }
        if let Some(Sheet::ActivityStatus(id)) = kind {
            let enabled = row.args["value"].as_bool().unwrap_or(false);
            let change = options::activity::CHANNELS
                .iter()
                .find(|(c, _)| row.args["channel"] == *c)
                .map_or_else(
                    || Change::Option(id, json!(enabled)),
                    |(key, _)| Change::ActivityChannel(id, key, enabled),
                );
            if let Err(e) = cx.global::<Preferences>().set(change) {
                self.connection_notice(Some(e.to_string()), cx);
            }
            cx.notify();
            return;
        }
        if kind == Some(&Sheet::ActivityFilter) {
            self.close_sheet(window, cx);
            self.pick_activity_tab(&row.args, window, cx);
            return;
        }
        if matches!(kind, Some(Sheet::NavigationHistory(_))) {
            self.close_sheet(window, cx);
            if let Some(index) = row.args["index"]
                .as_u64()
                .and_then(|id| usize::try_from(id).ok())
            {
                self.revisit(index, window, cx);
            }
            return;
        }
        if matches!(kind, Some(Sheet::Navigate | Sheet::NavigateSession)) {
            self.choose_setup_row(&row, window, cx);
            return;
        }
        if kind == Some(&Sheet::ReattachPane) {
            let action = self.picker.as_ref().and_then(|picker| {
                let anchor = picker.target_id.as_deref()?;
                let view = self.connection.session.state.as_ref()?.view.as_ref()?;
                if Some(anchor) != self.active_id()
                    || picker.target_session.as_ref() != Some(&view.session_id)
                {
                    return None;
                }
                Some(WorkspaceAction::DockBlock {
                    block_id: row.args["block_id"].as_str()?.to_owned(),
                    anchor: anchor.to_owned(),
                })
            });
            self.close_sheet(window, cx);
            if let Some(action) = action {
                self.send(action, cx);
            }
            return;
        }
        if kind == Some(&Sheet::MovePaneToTab) {
            let mutation = self.picker.as_ref().and_then(|p| {
                use rex_api::workspace::LayoutAction;

                let session = self
                    .connection
                    .session
                    .state
                    .as_ref()?
                    .view
                    .as_ref()?
                    .session_id
                    .as_str();
                let block_id = p.target_id.as_ref()?;
                let tab = self.tab()?;
                let to_session = row.args["session_id"].as_str()?;
                let to_window = row.args["window_id"].as_str()?;
                if p.target_session.as_deref() != Some(session)
                    || !tab
                        .layers
                        .iter()
                        .flat_map(|layer| &layer.blocks)
                        .any(|pane| &pane.block_id == block_id)
                    || !self
                        .pane_move_targets(&tab.window_id)
                        .any(|(session, tab)| {
                            session.session_id == to_session && tab.window_id == to_window
                        })
                {
                    return None;
                }
                Some(if session == to_session {
                    LayoutAction::MovePane {
                        window_id: tab.window_id.clone(),
                        block_id: block_id.clone(),
                        destination: Some(to_window.to_owned()),
                    }
                } else {
                    LayoutAction::TransferPane {
                        session: session.to_owned(),
                        window_id: tab.window_id.clone(),
                        block_id: block_id.clone(),
                        to_session: to_session.to_owned(),
                        to_window: to_window.to_owned(),
                        placement: None,
                    }
                })
            });
            self.close_sheet(window, cx);
            if let Some(mutation) = mutation {
                self.send(WorkspaceAction::Layout(mutation), cx);
            }
            return;
        }
        if let Some(host) = row
            .args
            .get("saved_host")
            .and_then(|h| serde_json::from_value::<SavedHost>(h.clone()).ok())
        {
            match kind {
                Some(Sheet::EditHost) => {
                    self.close_sheet(window, cx);
                    self.edit_saved_host(host, window, cx);
                }
                Some(Sheet::MoveHost(down)) => {
                    let down = *down;
                    self.close_sheet(window, cx);
                    self.move_saved_host(&host.id, down, cx);
                }
                Some(Sheet::RemoveHost) => {
                    self.close_sheet(window, cx);
                    crate::workspace::hosts::remove_host(host, window, cx);
                }
                Some(
                    Sheet::NewSessionHost
                    | Sheet::Hosts
                    | Sheet::ConnectHost
                    | Sheet::HostsNewWindow,
                ) => {
                    self.close_sheet(window, cx);
                    self.act(&row.action, &row.args, window, cx);
                }
                _ => self.close_sheet(window, cx),
            }
        } else {
            self.close_sheet(window, cx);
            self.act(&row.action, &row.args, window, cx);
        }
    }

    pub(super) fn open_pair_link(
        &mut self,
        link: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_sheet(Sheet::HostLabel, String::new(), window, cx);
        if let Some(picker) = &mut self.picker {
            picker.host_address = Some(link);
        }
    }

    fn open_host_label(&mut self, address: String, window: &mut Window, cx: &mut Context<Self>) {
        let authority = address
            .split_once("://")
            .map_or(address.as_str(), |(_, authority)| authority)
            .split('/')
            .next()
            .unwrap_or("");
        let suggestion = if rex_config::hosts::is_web_address(&address) {
            authority
        } else {
            authority.rsplit('@').next().unwrap_or(authority)
        };
        self.open_sheet(Sheet::HostLabel, suggestion.to_owned(), window, cx);
        if let Some(picker) = &mut self.picker {
            picker.host_address = Some(address);
        }
    }

    fn discover_host(&mut self, input: String, window: &mut Window, cx: &mut Context<Self>) {
        let lookup = input.clone();
        let origin = self.picker.as_ref().map(|picker| picker.id);
        let progress = crate::workspace::hosts::connection_progress(origin, window, cx);
        let job = cx.background_spawn(async move {
            rex_client::remote::hosts::discover_desktop_address(&lookup, progress)
        });
        let task = cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            let _ = view.update_in(cx, |ui, window, cx| {
                let Some(picker) = ui.picker.as_mut() else {
                    return;
                };
                if Some(picker.id) != origin {
                    return;
                }
                picker.host_lookup = None;
                picker.host_progress = None;
                if picker.query.trim() != input {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(address) => ui.open_host_label(address, window, cx),
                    Err(error) => {
                        picker.key_error = Some(format!("{error:#}"));
                        cx.notify();
                    }
                }
            });
        });
        if let Some(picker) = &mut self.picker {
            picker.key_error = None;
            picker.host_progress = None;
            picker.host_lookup = Some(task);
        }
        cx.notify();
    }

    pub(crate) fn host_progress(
        &mut self,
        origin: Option<uuid::Uuid>,
        detail: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(origin) = origin {
            let Some(picker) = self
                .picker
                .as_mut()
                .filter(|picker| picker.id == origin && picker.host_lookup.is_some())
            else {
                return;
            };
            picker.host_progress = Some(detail);
            cx.notify();
        } else {
            self.connection_notice(Some(detail), cx);
        }
    }

    fn shortcut_rows(&self, dialog: &ShortcutDialog, query: &str) -> Vec<(String, shortcuts::Row)> {
        let Some(state) = &self.connection.session.state else {
            return Vec::new();
        };
        let bindings = state
            .keymap
            .as_ref()
            .map(|keymap| keymap.bindings.as_slice())
            .unwrap_or_default();
        dialog.rows(
            query,
            crate::workspace::workspace_keys::builtin_actions()
                .iter()
                .chain(self.extra_actions()),
            bindings,
        )
    }

    fn commit_shortcut(
        &mut self,
        update: shortcuts::Update,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match update {
            shortcuts::Update::Show(dialog) => {
                self.open_sheet(Sheet::Shortcuts(dialog), String::new(), window, cx);
            }
            shortcuts::Update::Ignored => {}
            shortcuts::Update::Cancel => self.close_sheet(window, cx),
            shortcuts::Update::Changed => cx.notify(),
            shortcuts::Update::Save(target, edit) => {
                target.save(edit, cx);
                self.close_sheet(window, cx);
            }
        }
    }

    pub(super) fn move_picker_row(&mut self, previous: bool, cx: &mut Context<Self>) {
        let rows = match &self.picker {
            Some(Picker {
                kind: Sheet::Shortcuts(dialog),
                query,
                ..
            }) => self.shortcut_rows(dialog, query).len(),
            _ => self.choices(cx).len(),
        };
        let Some(picker) = self.picker.as_mut().filter(|_| rows != 0) else {
            return;
        };
        picker.chosen = cycle(picker.chosen, rows, previous).unwrap_or_default();
        if let Some(scroll) = picker
            .command_scroll
            .as_ref()
            .filter(|_| palette::needs_virtual_list(rows))
        {
            if scroll.item_count() != rows {
                scroll.reset(rows);
            }
            if scroll.bounds_for_item(picker.chosen).is_some() {
                scroll.scroll_to_reveal_item(picker.chosen);
            } else {
                scroll.scroll_to(gpui::ListOffset {
                    item_ix: picker.chosen,
                    offset_in_item: px(0.),
                });
            }
        } else {
            picker.scroll.scroll_to_item(picker.chosen);
        }
        cx.notify();
    }

    pub(super) fn picker_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Picker {
            kind: Sheet::Shortcuts(dialog),
            ..
        }) = &mut self.picker
            && let Some(update) = dialog.record(
                event,
                window.modifiers().shift,
                cx.keyboard_layout().name() == "English (US)",
            )
        {
            self.commit_shortcut(update, window, cx);
            cx.stop_propagation();
            return;
        }
        if let Some(picker) = self
            .picker
            .as_mut()
            .filter(|p| p.kind == Sheet::ConfirmClose)
        {
            use crate::settings::confirmation;
            match confirmation::key(&event.keystroke, &mut picker.chosen, 3, Some(0)) {
                Some(confirmation::CHECKBOX) => self.toggle_close_opt_out(cx),
                Some(index) => self.answer_bulk_close(index == 1, window, cx),
                None => cx.notify(),
            }
            cx.stop_propagation();
            return;
        }
        if self
            .picker
            .as_ref()
            .is_some_and(|p| p.kind == Sheet::Prompt)
            && self.script_prompt_key(event, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if self
            .picker
            .as_ref()
            .is_some_and(|p| p.kind == Sheet::Find && p.marked.is_none())
        {
            let shortcut = self.connection.session.keys.resolve(
                event,
                window.modifiers().shift,
                cx.keyboard_layout().name() == "English (US)",
                |shortcut| {
                    matches!(
                        shortcut,
                        ShortcutCandidate::Command(Command::Terminal(
                            TerminalCommand::FindNext { .. }
                        ))
                    )
                },
            );
            if let Some(Shortcut::Command(command)) = shortcut {
                self.perform_command(command, ActionOrigin::Key, window, cx);
                cx.stop_propagation();
                return;
            }
            if matches!(shortcut, Some(Shortcut::Consumed)) {
                cx.stop_propagation();
                return;
            }
        }
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        if let Some(mode) = self
            .picker
            .as_ref()
            .filter(|p| p.marked.is_none())
            .and_then(|p| p.kind.list_mode())
            && let Some(shortcut) = self.connection.session.keys.list_binding(
                mode,
                event,
                window.modifiers().shift,
                cx.keyboard_layout().name() == "English (US)",
            )
        {
            match shortcut {
                Shortcut::Command(command) => {
                    self.perform_command(command, ActionOrigin::Key, window, cx)
                }
                Shortcut::Perform { action, args } => {
                    self.perform(&action, &args, ActionOrigin::Key, window, cx)
                }
                Shortcut::Forward { .. } | Shortcut::ForwardCopy | Shortcut::Consumed => (),
            }
            cx.stop_propagation();
            return;
        }
        if mods.control
            && !mods.shift
            && !mods.alt
            && !mods.platform
            && matches!(key, "j" | "k")
            && self
                .picker
                .as_ref()
                .is_some_and(|p| p.marked.is_none() && p.kind.list_mode().is_some())
        {
            if cx
                .global::<Preferences>()
                .flag(options::appearance::VIM_LIST)
            {
                self.move_picker_row(key == "k", cx);
                cx.stop_propagation();
                return;
            }
            if key == "k"
                && let Some(p) = self.picker.as_ref()
            {
                let range = p.selection.start..p.query.encode_utf16().count();
                self.edit(Some(range), "", None, window, cx);
                cx.stop_propagation();
                return;
            }
        }
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.marked.is_some() && key != "escape" {
            return;
        }
        match key {
            "escape" => self.close_sheet(window, cx),
            "tab"
                if picker.kind == Sheet::Navigate
                    && !mods.alt
                    && !mods.control
                    && !mods.platform =>
            {
                Self::filter_navigation(picker, picker.navigation_filter.next(mods.shift));
                cx.notify();
            }
            "enter" if picker.kind == Sheet::Find => {
                if let Some(pane) = self
                    .connection
                    .session
                    .focused
                    .as_ref()
                    .and_then(|id| self.connection.pane_registry.terminals.get(id))
                {
                    pane.update(cx, |p, cx| p.find_next(mods.shift, cx));
                }
            }
            "enter" if picker.kind == Sheet::ListeningPorts => {
                self.use_selected_port(mods.control || mods.platform, window, cx);
            }
            "enter" => self.submit_sheet(window, cx),
            "up" | "down" if picker.kind == Sheet::ListeningPorts => {
                self.move_listening_port_selection(key == "up", cx);
            }
            "up" | "down" => self.move_picker_row(key == "up", cx),
            "a" if mods.platform || mods.control => {
                picker.reversed = false;
                picker.selection = 0..picker.query.encode_utf16().count();
                cx.notify();
            }
            "c" | "x" if mods.platform || mods.control => {
                if !picker.selection.is_empty() {
                    let (range, _) = utf16_range(&picker.query, picker.selection.clone());
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        picker.query[range].to_owned(),
                    ));
                    if key == "x" {
                        self.edit(None, "", None, window, cx);
                    }
                }
            }
            "v" if mods.platform || mods.control => {
                if let Some(text) = cx.read_from_clipboard().and_then(|v| v.text()) {
                    self.edit(None, &text, None, window, cx);
                }
            }
            "backspace" | "delete" | "left" | "right" | "home" | "end" => {
                let len = picker.query.encode_utf16().count();
                let (range, _) = utf16_range(&picker.query, picker.selection.clone());
                let previous = picker.query[..range.start]
                    .chars()
                    .next_back()
                    .map_or(0, char::len_utf16);
                let next = picker.query[range.end..]
                    .chars()
                    .next()
                    .map_or(0, char::len_utf16);
                let start = picker.selection.start;
                let end = picker.selection.end;
                if key == "backspace" || key == "delete" {
                    let deletion = if start != end {
                        start..end
                    } else if key == "backspace" {
                        start.saturating_sub(previous)..end
                    } else {
                        start..(end + next).min(len)
                    };
                    self.edit(Some(deletion), "", None, window, cx);
                } else {
                    let cursor = match key {
                        "home" => 0,
                        "end" => len,
                        "left" if start != end => start,
                        "left" => start.saturating_sub(previous),
                        _ if start != end => end,
                        _ => (end + next).min(len),
                    };
                    let cursor = if mods.shift && (key == "left" || key == "right") {
                        let i = picker.cursor();
                        let (r, _) = utf16_range(&picker.query, i..i);
                        if key == "left" {
                            i.saturating_sub(
                                picker.query[..r.start]
                                    .chars()
                                    .next_back()
                                    .map_or(0, char::len_utf16),
                            )
                        } else {
                            i + picker.query[r.start..]
                                .chars()
                                .next()
                                .map_or(0, char::len_utf16)
                        }
                    } else {
                        cursor
                    };
                    picker.move_cursor(cursor, mods.shift);
                    cx.notify();
                }
            }
            // Leave ordinary text to GPUI's text-input path, including compose and IME commits.
            _ => return,
        }
        cx.stop_propagation();
    }

    fn edit(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        marked: Option<Option<Range<usize>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        if matches!(
            picker.kind,
            Sheet::Shortcuts(ShortcutDialog::Recording { .. })
        ) || (picker.pairing() && picker.host_lookup.is_some())
        {
            return;
        }
        let replacement = range
            .or_else(|| picker.marked.clone())
            .unwrap_or_else(|| picker.selection.clone());
        let text = text.lines().collect::<Vec<_>>().join(" ");
        let committed = marked.is_none();
        let (span, selection) = crate::terminal::terminal_pane::input::replace_utf16(
            &mut picker.query,
            replacement,
            &text,
            marked.flatten(),
        );
        picker.key_error = None;
        picker.marked = (!committed && !span.is_empty()).then_some(span);
        picker.reversed = false;
        picker.selection = selection;
        picker.chosen = 0;
        if let Some(scroll) = &picker.command_scroll {
            scroll.reset(0);
        }
        picker.scroll.scroll_to_item(0);
        if picker.kind == Sheet::Find
            && let Some(pane) = self
                .connection
                .session
                .focused
                .as_ref()
                .and_then(|id| self.connection.pane_registry.terminals.get(id))
        {
            pane.update(cx, |p, cx| p.find_text(Some(picker.query.clone()), cx));
        }
        if picker.kind == Sheet::Targets {
            self.lookup_target(None, window, cx);
            cx.notify();
            return;
        }
        if committed && picker.kind == Sheet::CopyCharacter && !picker.query.is_empty() {
            let value = picker.query.clone();
            self.copy_query(value, window, cx);
        }
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.kind == Sheet::ListeningPorts)
        {
            self.reset_listening_port_selection(cx);
        }
        cx.notify();
    }

    pub(super) fn picker_view(
        &self,
        c: Chrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(picker) = &self.picker else {
            return div().into_any_element();
        };
        match &picker.kind {
            Sheet::Prompt => return self.script_prompt_view(c, cx),
            Sheet::ConfirmClose => return self.close_confirmation_view(window, cx),
            kind if palette::is_palette(kind) => return self.palette_view(picker, c, cx),
            _ => (),
        }
        let rows = self.choices(cx);
        let name = match picker.kind {
            Sheet::Browser => picker.browser.as_ref().map_or("Files", |b| b.title()),
            Sheet::BrowserAddress => "Address or search (optional)",
            Sheet::BlockOptions => "Plugin options (JSON object)",
            Sheet::DownloadProgress => "Downloading File…",
            Sheet::Option(id) => options::find_generic(id).map_or("Setting", |s| s.title),
            Sheet::Themes(_) => "Change Theme…",
            Sheet::InterfaceSetting(setting) => setting.title(),
            Sheet::Targets => "Session, tab or pane · Label, position or ID",
            Sheet::Projects => "Manage Projects",
            Sheet::ProjectPath(_, setting) => setting.prompt(),
            Sheet::SessionLayouts => "New Session with Layout…",
            Sheet::Scratchpads => "Find a scratchpad or type a new name…",
            Sheet::NavigationHistory(false) => "Navigate Back",
            Sheet::NavigationHistory(true) => "Navigate Forward",
            Sheet::Shortcuts(ref dialog) => dialog.hint(),
            Sheet::RenameSession => "Rename Session",
            Sheet::RenameTab => "Rename Tab",
            Sheet::ReattachPane => "Reattach Pane…",
            Sheet::MovePaneToTab => "Move Pane to Tab…",
            Sheet::TransferTab => "Move Tab to Session…",
            Sheet::DisconnectHost => "Disconnect Host…",
            Sheet::CloseForwards => "Close Port Forward…",
            Sheet::SplitHost => "Run New Pane on Host…",
            Sheet::ConnectHost => "Connect Host…",
            Sheet::RenamePane => "Rename Pane",
            Sheet::Find => "Find in Terminal…",
            Sheet::CopyCharacter => "Find character…",
            Sheet::CopySearch => "Search scrollback…",
            Sheet::SendKey => "Key to send, e.g. ctrl+l",
            Sheet::Hosts => "Switch Host…",
            Sheet::HostsNewWindow => "Open Host in New Window…",
            Sheet::NewSessionHost => "New Session on Host…",
            Sheet::ActivityStatus(id) => {
                options::find_generic(id).map_or("Activity", |spec| spec.title)
            }
            Sheet::ForwardPort => "Forward Port…",
            Sheet::SocketForward { remote: false } => {
                "Local listener:server target (e.g. 8080:/run/app.sock)"
            }
            Sheet::SocketForward { remote: true } => {
                "Server listener:local target (e.g. ~/app.sock:localhost:3000)"
            }
            Sheet::ListeningPorts => "Find a listening port…",
            Sheet::ForwardTarget => "Port or host:port on the server",
            Sheet::SshHost => "Rex host, SSH or HTTP(S) address, or pairing link",
            Sheet::DiscoverHost => "Rex host name or account@host…",
            Sheet::HostLabel => "Name for this host",
            Sheet::EditHost => "Edit Host…",
            Sheet::MoveHost(false) => "Move Host Up",
            Sheet::MoveHost(true) => "Move Host Down",
            Sheet::EditAddress => "SSH, HTTP(S) or plugin address",
            Sheet::EditIcon => "Choose a host icon to save changes",
            Sheet::RemoveHost => "Remove Host…",
            Sheet::Prompt
            | Sheet::ConfirmClose
            | Sheet::Commands
            | Sheet::Sessions
            | Sheet::SessionMenu
            | Sheet::Navigate
            | Sheet::NavigateSession
            | Sheet::ActivityFilter => unreachable!(),
        };
        let completion = picker
            .browser
            .as_ref()
            .and_then(|browser| browser.path_completion(&picker.query, rows.get(picker.chosen)?));
        let input = if let Some(download) = &picker.download {
            div()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(format!("Downloading {}", download.name))
                .child(div().text_color(rgb(c.muted)).child(download.description()))
        } else if let Sheet::Shortcuts(ShortcutDialog::Recording { keys, .. }) = &picker.kind {
            div()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child("Press a shortcut. Enter saves it.")
                .child(keys.join("  "))
        } else {
            div()
                .relative()
                .px(px(12.))
                .h(px(39.))
                .flex()
                .gap(px(7.))
                .items_center()
                .text_size(px(15.))
                .border_b_1()
                .border_color(rgb(c.line))
                .child(div().text_color(rgb(c.muted)).child("⌕"))
                .child(self.picker_text_field(name, completion, c, cx))
        };
        let mut menu = div()
            .id("picker-menu")
            .w(px(390.))
            .max_w_full()
            .rounded(px(10.))
            .bg(rgb(c.panel))
            .border_1()
            .border_color(rgb(c.line))
            .shadow_lg()
            .overflow_hidden()
            .occlude()
            .on_mouse_down_out(cx.listener(|ui, _, window, cx| ui.close_sheet(window, cx)))
            .child(input);
        if picker.kind == Sheet::EditAddress
            && let Some(edit) = &picker.host_edit
        {
            menu = menu.child(self.address_controls(edit, c, cx));
        }
        if let Some(error) = &picker.key_error {
            let message = if matches!(picker.kind, Sheet::SshHost | Sheet::DiscoverHost) {
                connection_notice::render("host-discovery-error", error, c)
            } else {
                div().child(error.clone()).into_any_element()
            };
            menu = menu.child(div().px_2().py_1().child(message));
        }
        if let Some(notice) = self.projects_notice(picker) {
            menu = menu.child(div().px_3().py_2().text_color(rgb(c.muted)).child(notice));
        }
        if Self::projects_busy(picker) {
            menu = menu.child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(rgb(c.muted))
                    .child("Updating projects…"),
            );
        }
        if picker.host_lookup.is_some() {
            menu = menu.child(div().px_2().py_1().text_color(rgb(c.muted)).child(
                picker.host_progress.as_ref().map_or_else(
                    || div().child("Looking for Rex…").into_any_element(),
                    |detail| connection_notice::render("host-discovery", detail, c),
                ),
            ));
        }
        if let Sheet::Shortcuts(dialog) = &picker.kind {
            let rows = self.shortcut_rows(dialog, &picker.query);
            menu = menu.child(dialog.content(picker, rows, c, cx));
        } else if matches!(
            picker.kind,
            Sheet::Browser
                | Sheet::Projects
                | Sheet::SessionLayouts
                | Sheet::Targets
                | Sheet::Scratchpads
                | Sheet::Hosts
                | Sheet::HostsNewWindow
                | Sheet::ConnectHost
                | Sheet::DisconnectHost
                | Sheet::NewSessionHost
                | Sheet::ActivityStatus(_)
                | Sheet::ForwardPort
                | Sheet::CloseForwards
                | Sheet::SplitHost
                | Sheet::ListeningPorts
                | Sheet::EditHost
                | Sheet::MoveHost(_)
                | Sheet::EditIcon
                | Sheet::RemoveHost
                | Sheet::Themes(_)
                | Sheet::ReattachPane
                | Sheet::MovePaneToTab
                | Sheet::TransferTab
                | Sheet::NavigationHistory(_)
        ) || matches!(picker.kind, Sheet::InterfaceSetting(setting) if !setting.is_padding())
            || matches!(picker.kind, Sheet::Option(id) if FONT_FACES.contains(&id) || options::find_generic(id).is_some_and(|s| matches!(s.kind, Kind::Bool(_) | Kind::Choice(..))))
        {
            let mut list = choice_list(&picker.scroll);
            if picker.target_request.is_some() {
                list = list.child(
                    div()
                        .p_2()
                        .text_color(rgb(c.muted))
                        .child("Looking up targets…"),
                );
            } else if picker.loading_hosts {
                list = list.child(
                    div()
                        .p_2()
                        .text_color(rgb(c.muted))
                        .child("Loading saved hosts…"),
                );
            } else if rows.is_empty() && picker.kind != Sheet::Scratchpads {
                let empty = if picker.kind == Sheet::ReattachPane {
                    match picker.detached.as_deref() {
                        None => "Loading detached panes…",
                        Some([]) if picker.key_error.is_some() => "Could not load detached panes",
                        Some([]) => "No detached panes in this session",
                        Some(_) => "No matches",
                    }
                } else {
                    picker
                        .ports
                        .as_ref()
                        .map_or("No matches", Self::listening_ports_empty)
                };
                list = list.child(div().p_2().text_color(rgb(c.muted)).child(empty.to_owned()));
            }
            let selected = picker
                .ports
                .as_ref()
                .map_or(Some(picker.chosen), |ports| ports.selected_index(&rows));
            let ports_footer = picker.ports.as_ref().map(|ports| {
                self.listening_ports_footer(
                    ports,
                    selected.and_then(|index| rows.get(index)),
                    c,
                    cx,
                )
            });
            for (i, row) in rows.into_iter().enumerate() {
                list = list.child(
                    choice_row(i, Some(i) == selected, c)
                        .child(
                            if matches!(
                                picker.kind,
                                Sheet::Projects
                                    | Sheet::NavigationHistory(_)
                                    | Sheet::Targets
                                    | Sheet::ListeningPorts
                                    | Sheet::ReattachPane
                            ) {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(row.title.clone())
                                    .into_any_element()
                            } else {
                                div().child(row.title.clone()).into_any_element()
                            },
                        )
                        .on_click(cx.listener(move |ui, _, window, cx| {
                            ui.choose_row(row.clone(), window, cx);
                        })),
                );
            }
            menu = menu
                .child(list)
                .when_some(ports_footer, |menu, footer| menu.child(footer));
        } else if picker.kind == Sheet::Find {
            let count = self
                .connection
                .session
                .focused
                .as_ref()
                .and_then(|id| self.connection.pane_registry.terminals.get(id))
                .map_or(0, |p| p.read(cx).find_count);
            menu = menu.child(
                div()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .child(div().flex_1().child(format!("{count} matches")))
                    .child(self.action_button("Find Previous", "↑", "client.find.previous", c, cx))
                    .child(self.action_button("Find Next", "↓", "client.find.next", c, cx)),
            );
        } else {
            let cancel = picker.kind == Sheet::DownloadProgress
                || (picker.pairing() && picker.host_lookup.is_some());
            menu = menu.child(
                div().flex().justify_end().p_1().child(
                    div()
                        .id("confirm-label")
                        .cursor_pointer()
                        .rounded(px(4.))
                        .bg(rgb(c.selected))
                        .px_2()
                        .py_1()
                        .child(if cancel {
                            "Cancel"
                        } else if picker.pairing() {
                            "Pair"
                        } else if matches!(picker.kind, Sheet::CopyCharacter | Sheet::CopySearch) {
                            "Find"
                        } else if matches!(picker.kind, Sheet::ProjectPath(..)) {
                            "Save"
                        } else if matches!(picker.kind, Sheet::InterfaceSetting(_)) {
                            "Set"
                        } else if picker.kind == Sheet::SshHost {
                            "Connect"
                        } else if picker.kind == Sheet::DiscoverHost {
                            "Discover"
                        } else if picker.kind == Sheet::SendKey {
                            "Send"
                        } else if picker.host_edit.is_some() {
                            "Next"
                        } else {
                            "Rename"
                        })
                        .on_click(cx.listener(move |ui, _, w, cx| {
                            if cancel {
                                ui.close_sheet(w, cx);
                            } else {
                                ui.submit_sheet(w, cx);
                            }
                        })),
                ),
            );
        }
        div()
            .absolute()
            .inset_0()
            .pt(px(48.))
            .px(px(8.))
            .flex()
            .flex_col()
            .items_center()
            .child(menu)
            .into_any_element()
    }
}

fn choice_list(scroll: &ScrollHandle) -> gpui::Stateful<gpui::Div> {
    div()
        .id("choices")
        .track_scroll(scroll)
        .overflow_y_scroll()
        .max_h(px(275.))
        .p(px(4.))
}

fn choice_row(i: usize, selected: bool, c: Chrome) -> gpui::Stateful<gpui::Div> {
    div()
        .id(("choice", i))
        .h(px(29.))
        .rounded(px(5.))
        .px(px(8.))
        .flex()
        .gap(px(12.))
        .items_center()
        .cursor_pointer()
        .when(selected, |s| s.bg(rgb(c.selected)))
        .hover(move |s| s.bg(rgb(c.hover)))
}

impl EntityInputHandler for WorkspaceUi {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let picker = self.picker.as_ref()?;
        let (bytes, units) = utf16_range(&picker.query, range);
        *adjusted = Some(units);
        Some(picker.query[bytes].into())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.picker.as_ref().map(|p| UTF16Selection {
            range: p.selection.clone(),
            reversed: p.reversed,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.picker.as_ref()?.marked.clone()
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.picker {
            p.marked = None;
            cx.notify();
        }
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit(range, text, None, window, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit(range, text, Some(selected), window, cx);
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.picker.as_ref()?.range_bounds(range).or(Some(bounds))
    }
    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.picker.as_ref()?.hit(point)
    }
}
