use super::*;
use rex_api::workspace::LayoutAction;

impl WorkspaceUi {
    pub(super) fn detach_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab() {
            self.detach_tab_by_id(&tab.window_id.clone(), window, cx);
        }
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
        if self.connection.identity.read_only
            || self.pinned_tab.is_some()
            || self.connection.pane_registry.detached.contains_key(id)
            || !view.windows.iter().any(|tab| tab.window_id == id)
        {
            return;
        }
        let id = id.to_owned();
        let origin = self.connection.identity.id;
        let Some(original) = window.window_handle().downcast::<Self>() else {
            return;
        };
        match crate::workspace_window(
            self.connection.identity.socket.clone(),
            Some(view.session_id.clone()),
            self.connection.identity.read_only,
            Some(id.clone()),
            cx,
        ) {
            Ok(child) => {
                self.connection
                    .pane_registry
                    .detached
                    .insert(id.clone(), child);
                let _ = child.update(cx, move |_, _, cx| {
                    cx.on_release(move |_, cx| {
                        cx.defer(move |cx| {
                            let _ = original.update(cx, |ui, window, cx| {
                                if let Some(host) = ui.host_connection_mut(origin) {
                                    host.pane_registry.detached.remove(&id);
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
        let steps = ["welcome", "styling", "integrations", "migrate", "finish"];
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
        if !action.is_empty() && !self.connection.identity.read_only {
            card = card.child(div().id("onboarding-primary").cursor_pointer().rounded_md().bg(rgb(c.selected)).px_3().py_2().child(caption)
                .on_click(cx.listener(move |ui,_,window,cx| {
                    if action == "copy_migration" {
                        cx.write_to_clipboard(ClipboardItem::new_string("Review my existing terminal shortcuts and suggest equivalent Rex key bindings. Run `rex skill show` to learn how Rex is configured. Show the proposed changes before editing my configuration.".into()));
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
