use super::*;
use rex_api::workspace::LayoutAction;

const ONBOARDING_STEPS: [&str; 6] = [
    "welcome",
    "styling",
    "integrations",
    "migrate",
    "pair",
    "finish",
];

struct ShellProfile {
    name: String,
    command: Vec<String>,
}

fn shell_profiles(prefs: &Preferences, local: bool) -> Vec<ShellProfile> {
    let mut profiles = std::collections::BTreeMap::new();
    if local {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            static DISCOVERED: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
            for path in DISCOVERED.get_or_init(|| {
                let shells = std::fs::read_to_string("/etc/shells").unwrap_or_default();
                shells
                    .lines()
                    .map(str::trim)
                    .filter(|line| line.starts_with('/'))
                    .map(PathBuf::from)
                    .chain(std::env::var_os("SHELL").map(PathBuf::from))
                    .filter(|path| {
                        path.is_absolute()
                            && path
                                .metadata()
                                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                    })
                    .collect()
            }) {
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    profiles.insert(name.to_owned(), vec![path.to_string_lossy().into_owned()]);
                }
            }
        }
        #[cfg(windows)]
        for (name, shell) in [
            ("Command Prompt", "cmd.exe"),
            ("PowerShell", "powershell.exe"),
            ("Windows Subsystem for Linux", "wsl.exe"),
        ] {
            profiles.insert(name.into(), vec![shell.into()]);
        }
    }
    if let Some(entries) = prefs
        .value(crate::settings::options::terminal::SHELL_PROFILES)
        .as_array()
    {
        for entry in entries.iter().filter_map(Value::as_str) {
            let (name, command) = entry.split_once('=').unwrap_or((entry, entry));
            if let Some(argv) = shlex::split(command.trim()).filter(|v| !v.is_empty())
                && !name.trim().is_empty()
            {
                profiles.insert(name.trim().into(), argv);
            }
        }
    }
    profiles
        .into_iter()
        .map(|(name, command)| ShellProfile { name, command })
        .collect()
}

impl WorkspaceUi {
    pub(super) fn first_run_tour(&mut self, cx: &mut Context<Self>) {
        if !self.connection.identity.is_local() || self.connection.identity.read_only {
            return;
        }
        let Ok(path) = crate::config::config_file::path("onboarding-seen") else {
            return;
        };
        let Some(parent) = path.parent() else { return };
        if std::fs::create_dir_all(parent).is_ok() && std::fs::File::create_new(path).is_ok() {
            self.send(WorkspaceAction::Layout(LayoutAction::Onboarding), cx);
        }
    }

    pub(super) fn choose_shell(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let profiles = shell_profiles(
            cx.global::<Preferences>(),
            self.connection.identity.is_local(),
        );
        if action == "client.shells.list" {
            if let (Some(request), Some(commands)) = (
                self.external_call.take(),
                self.connection.session.commands.as_ref(),
            ) {
                let shells: Vec<_> = profiles
                    .iter()
                    .map(|p| json!({"name":p.name,"command":p.command}))
                    .collect();
                let _ = commands.reply_perform(request.call_id, Ok(json!({"shells":shells})));
            } else {
                self.connection_notice(
                    Some(
                        profiles
                            .iter()
                            .map(|p| p.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", "),
                    ),
                    cx,
                );
            }
            return;
        }
        if let Some(name) = args.get("shell") {
            if let Some(profile) = profiles.into_iter().find(|p| name == p.name.as_str()) {
                self.send(
                    WorkspaceAction::WithStartupCommand(
                        Box::new(WorkspaceAction::NewWindow),
                        profile.command,
                    ),
                    cx,
                );
            } else {
                if let (Some(r), Some(c)) = (
                    self.external_call.take(),
                    self.connection.session.commands.as_ref(),
                ) {
                    let _ =
                        c.reply_perform(r.call_id, Err(("invalid_args", "Unknown shell profile")));
                }
                self.connection_notice(Some("Unknown shell profile".into()), cx);
            }
            return;
        }
        if profiles.is_empty() {
            if let Some(spec) =
                crate::settings::options::find(crate::settings::options::terminal::SHELL_PROFILES)
            {
                self.open_option(spec, window, cx);
            }
            return;
        }
        let labels: Vec<_> = std::iter::once("Cancel")
            .chain(profiles.iter().map(|p| p.name.as_str()))
            .collect();
        let choice = window.prompt(
            gpui::PromptLevel::Info,
            "New Tab with Shell",
            None,
            &labels,
            cx,
        );
        let origin = self.connection.identity.id;
        let session = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
            .map(|v| v.session_id.clone());
        let pending = self
            .external_call
            .take()
            .zip(self.connection.session.commands.clone());
        cx.spawn_in(window, async move |view, cx| {
            let index = choice.await.ok().and_then(|i| i.checked_sub(1));
            let _ = view.update_in(cx, |ui, _, cx| {
                let profile = index.and_then(|i| profiles.into_iter().nth(i));
                if let Some(profile) = profile.filter(|_| {
                    ui.connection.identity.id == origin
                        && ui
                            .connection
                            .session
                            .state
                            .as_ref()
                            .and_then(|s| s.view.as_ref())
                            .map(|v| &v.session_id)
                            == session.as_ref()
                }) {
                    let action = WorkspaceAction::WithStartupCommand(
                        Box::new(WorkspaceAction::NewWindow),
                        profile.command,
                    );
                    if let Some((request, commands)) = pending {
                        let _ = commands.perform_action(request, action);
                    } else {
                        ui.send(action, cx);
                    }
                } else if let Some((request, commands)) = pending {
                    let _ = commands.reply_perform(
                        request.call_id,
                        Err(("cancelled", "Shell selection cancelled")),
                    );
                }
            });
        })
        .detach();
    }

    pub(super) fn onboarding_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let mods = event.keystroke.modifiers;
        if self.connection.identity.read_only || mods.control || mods.platform || mods.alt {
            return false;
        }
        let forward = match event.keystroke.key.as_str() {
            "right" | "down" if !mods.shift => true,
            "left" | "up" if !mods.shift => false,
            "space" => !mods.shift,
            _ => return false,
        };
        let Some(block) = self.active_id() else {
            return false;
        };
        if !self.tab().is_some_and(|tab| {
            Self::blocks(tab).iter().any(|(b, _)| {
                b.block_id == block && b.creator_name == "com.superlogical.onboarding"
            })
        }) {
            return false;
        }
        let step = self
            .connection
            .session
            .state
            .as_ref()
            .map_or("", |s| s.onboarding_step(block));
        let index = ONBOARDING_STEPS
            .iter()
            .position(|s| *s == step)
            .unwrap_or(0);
        let next = if forward {
            index.checked_add(1)
        } else {
            index.checked_sub(1)
        };
        if let Some(step) = next.and_then(|i| ONBOARDING_STEPS.get(i)) {
            self.send(
                WorkspaceAction::Layout(LayoutAction::OnboardingStep {
                    block: block.to_owned(),
                    step: (*step).into(),
                }),
                cx,
            );
        }
        true
    }

    pub(super) fn detach_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab() {
            self.detach_tab_by_id(&tab.window_id.clone(), window, cx);
        }
    }

    // A quick terminal follows exactly one tab. Detached workspaces can
    // switch sessions and fall back to another local tab after a close.
    pub(super) fn reconcile_tab_selection(&mut self) -> bool {
        let Some(state) = &self.connection.session.state else {
            return true;
        };
        let Some(group) = &self.connection.pane_registry.detached_from else {
            return self.pinned_tab.is_none() || self.tab().is_some();
        };
        let Some(view) = &state.view else { return true };
        if self
            .local_tabs(view)
            .any(|t| Some(&t.window_id) == self.pinned_tab.as_ref())
        {
            return true;
        }
        let next = self
            .local_tabs(view)
            .find(|t| Some(&t.window_id) == view.active_window_id.as_ref())
            .or_else(|| self.local_tabs(view).next())
            .map(|t| t.window_id.clone());
        self.pinned_tab = next;
        self.pinned_tab.is_some() || view.session_id != group.session
    }

    pub(super) fn detach_tab_by_id(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
        else {
            return;
        };
        let group = self.connection.pane_registry.detached_from.as_ref();
        if self.connection.identity.read_only
            || self.pinned_tab.is_some() && group.is_none_or(|g| g.tabs.contains(id))
            || self.connection.pane_registry.detached.contains_key(id)
            || !view.windows.iter().any(|tab| tab.window_id == id)
        {
            return;
        }
        let id = id.to_owned();
        let session = view.session_id.clone();
        let Some(current) = window.window_handle().downcast::<Self>() else {
            return;
        };
        let (original, origin) = group.map_or((current, self.connection.identity.id), |g| {
            (g.parent, g.origin)
        });
        match crate::workspace_window(
            self.connection.identity.socket.clone(),
            Some(view.session_id.clone()),
            self.connection.identity.read_only,
            Some(id.clone()),
            cx,
        ) {
            Ok(child) => {
                if let Some(group) = group {
                    group.register(&id, child, cx);
                } else {
                    self.connection
                        .pane_registry
                        .detached
                        .insert(id.clone(), child);
                }
                let _ = child.update(cx, move |ui, _, cx| {
                    ui.connection.pane_registry.detached_from =
                        Some(host_connection::DetachedTabs {
                            parent: original,
                            origin,
                            session,
                            tabs: HashSet::from([id]),
                        });
                    cx.on_release(move |_, cx| {
                        cx.defer(move |cx| {
                            let _ = original.update(cx, |ui, window, cx| {
                                if let Some(host) = ui.host_connection_mut(origin) {
                                    host.pane_registry
                                        .detached
                                        .retain(|_, owner| *owner != child);
                                }
                                if ui.connection.identity.id == origin {
                                    ui.reconcile(window, cx);
                                    ui.focus_terminal(window, cx);
                                }
                                cx.notify();
                            });
                        });
                    })
                    .detach();
                });
                self.reconcile(window, cx);
                cx.notify();
            }
            Err(error) => self.connection_notice(Some(error.to_string()), cx),
        }
    }

    pub(super) fn local_tab_created(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(group) = &mut self.connection.pane_registry.detached_from else {
            return;
        };
        let Some(child) = window.window_handle().downcast::<Self>() else {
            return;
        };
        group.tabs.insert(id.clone());
        group.register(&id, child, cx);
        self.choose_tab(id, window, cx);
    }

    pub(super) fn install_agent_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let request = self.external_call.take();
        let commands = self.connection.session.commands.clone();
        let task = cx.background_spawn(async {
            let output = rex_client::server_install::command()?
                .args(["--color", "never", "skill", "setup"])
                .output()?;
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            anyhow::ensure!(
                output.status.success(),
                "Rex agent setup failed: {}",
                text.trim()
            );
            Ok::<_, anyhow::Error>(text.trim().to_owned())
        });
        cx.spawn_in(window, async move |ui, cx| {
            let outcome = task.await.map_err(|error| error.to_string());
            if let (Some(request), Some(commands)) = (request, commands) {
                let reply = outcome
                    .as_ref()
                    .map(|_| Value::Null)
                    .map_err(|e| ("setup_failed", e.as_str()));
                let _ = commands.reply_perform(request.call_id, reply);
            }
            let message = match outcome {
                Ok(text) if text.is_empty() => "Rex agent setup completed".into(),
                Ok(text) | Err(text) => text,
            };
            let _ = ui.update_in(cx, |ui, _, cx| ui.connection_notice(Some(message), cx));
        })
        .detach();
    }

    pub(super) fn onboarding_pane(
        &self,
        block: &WorkspaceBlock,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let steps = ONBOARDING_STEPS;
        let step = self
            .connection
            .session
            .state
            .as_ref()
            .map_or("", |s| s.onboarding_step(&block.block_id));
        let index = steps.iter().position(|s| *s == step).unwrap_or(0);
        let (title, description, action, caption) = match steps[index] {
            "styling" => (
                "Customize the look and feel of Rexorz",
                "Choose your color scheme, theme, font and tab layout.",
                "client.settings",
                "Open Settings",
            ),
            "integrations" => (
                "Integrations",
                "Install the Rex skill and supported session hooks for the agents on this computer.",
                "client.agents.setup",
                "Install Rex for Agents",
            ),
            "migrate" => (
                "Migrate your config to Rex",
                "Copy a migration prompt for your agent. Review the suggested bindings before applying them.",
                "copy_migration",
                "Copy Migration Prompt",
            ),
            "pair" => (
                "Pair a Device Without Tailscale",
                "Scan to install Rex on iPhone or iPad. Use a pairing link or QR code to connect from another device without a Tailscale account.",
                "client.pair_device",
                "Pair Without Tailscale…",
            ),
            "finish" => (
                "Ready to use Rexorz",
                "Open the command palette to find actions or start a workspace with a new session.",
                "session.new",
                "Start a Session",
            ),
            _ => (
                "Get Started with Rexorz",
                "Customize your appearance, connect your agents, and migrate your shortcuts.",
                "",
                "",
            ),
        };
        let mut card = div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .gap(px(12.))
            .p(px(24.))
            .child(
                div()
                    .text_size(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(460.))
                    .text_color(rgb(c.muted))
                    .child(description),
            );
        if steps[index] == "pair" {
            card = card.child(crate::workspace::pairing::app_store_qr());
        }
        if !action.is_empty()
            && !self.connection.identity.read_only
            && (action != "client.pair_device" || self.can(action, &Value::Null))
        {
            card = card.child(div().id("onboarding-primary").cursor_pointer().rounded_md().bg(rgb(c.selected)).px_3().py_2().child(caption)
                .on_click(cx.listener(move |ui,_,window,cx| {
                    if action == "copy_migration" {
                        cx.write_to_clipboard(ClipboardItem::new_string("Review my installed terminal and multiplexer configurations (Windows Terminal, WezTerm, Alacritty, Ghostty, kitty, tmux, or Zellij). Run `rex skill show`, then propose equivalent Rex settings and key bindings for my init.lua. Preserve my existing Rex customizations and show me the changes.".into()));
                    } else if action == "client.pair_device" {
                        if let Err(error) = crate::workspace::pairing::open_panel(ui.connection.identity.socket.clone(), true, cx) {
                            ui.connection_notice(Some(format!("{error:#}")), cx);
                        }
                    } else { ui.act(action,&Value::Null,window,cx); }
                })));
        }
        let mut nav = div().flex().gap(px(8.));
        if !self.connection.identity.read_only {
            for (caption, destination) in [
                ("Back", index.checked_sub(1)),
                ("Continue", (index + 1 < steps.len()).then_some(index + 1)),
            ] {
                if let Some(i) = destination {
                    let target = block.block_id.clone();
                    let step = steps[i];
                    nav = nav.child(
                        div()
                            .id(caption)
                            .cursor_pointer()
                            .rounded_md()
                            .bg(rgb(c.selected))
                            .px_3()
                            .py_2()
                            .child(caption)
                            .on_click(cx.listener(move |ui, _, _, cx| {
                                ui.send(
                                    WorkspaceAction::Layout(LayoutAction::OnboardingStep {
                                        block: target.clone(),
                                        step: step.into(),
                                    }),
                                    cx,
                                )
                            })),
                    );
                }
            }
        }
        card.child(nav).into_any_element()
    }
}
