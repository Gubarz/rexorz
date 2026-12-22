use super::*;
use crate::workspace::workspace_worker::WorkspaceCommands;
use anyhow::Context as _;

impl Settings {
    pub(super) fn client_scripts_panel(&self, c: Colors, cx: &mut Context<Self>) -> Option<Div> {
        let target = &self.server.target;
        let commands = target
            .workspace
            .upgrade()?
            .read(cx)
            .client_script_connection(&target.socket)?;
        let status = commands.script_status();
        let explanation = format!(
            "Selected Lua files are sent to {} and run for all sessions on this connection. They replace the current scripts, reload on reconnect and are forgotten when this workspace closes.",
            target.name
        );
        let mut rows = Self::list_group(c);
        if !status.is_empty() {
            rows = rows.child(div().p(px(14.)).child(status.clone()));
        }
        if self.server.task.is_none() {
            let load = commands.clone();
            rows = rows.child(Self::list_button(
                "load-client-scripts",
                "Choose and Load Lua Files…",
                c,
                cx,
                move |view, cx| view.change_client_scripts(load.clone(), false, cx),
            ));
            if !status.is_empty() {
                rows = rows.child(Self::list_button(
                    "clear-client-scripts",
                    "Unload Client Scripts",
                    c,
                    cx,
                    move |view, cx| view.change_client_scripts(commands.clone(), true, cx),
                ));
            }
        } else {
            rows = rows.child(div().p(px(14.)).child("Waiting for server…"));
        }
        Some(
            Self::section("Client Scripts")
                .child(div().text_color(rgb(c.muted)).child(explanation))
                .child(rows),
        )
    }

    fn change_client_scripts(
        &mut self,
        commands: WorkspaceCommands,
        clear: bool,
        cx: &mut Context<Self>,
    ) {
        if self.server.task.is_some() {
            return;
        }
        let chooser = (!clear).then(|| {
            cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Send and Load".into()),
            })
        });
        self.error = None;
        self.server.task = Some(cx.spawn(async move |view, cx| {
            let result: Result<()> = async {
                let files = if let Some(chooser) = chooser {
                    let Some(paths) = chooser.await?? else {
                        return Ok(());
                    };
                    if paths.is_empty() {
                        return Ok(());
                    }
                    cx.background_spawn(async move {
                        paths
                            .into_iter()
                            .map(|path| {
                                ensure!(
                                    path.is_file()
                                        && path
                                            .extension()
                                            .is_some_and(|ext| ext.eq_ignore_ascii_case("lua")),
                                    "Choose a Lua file (.lua)"
                                );
                                let name = path
                                    .file_name()
                                    .context("Missing script name")?
                                    .to_string_lossy()
                                    .into_owned();
                                let source = std::fs::read_to_string(&path)
                                    .with_context(|| format!("Could not read {name}"))?;
                                Ok((name, source))
                            })
                            .collect::<Result<Vec<_>>>()
                    })
                    .await?
                } else {
                    Vec::new()
                };
                commands.set_client_scripts(files).await
            }
            .await;
            let _ = view.update(cx, |settings, cx| {
                settings.server.task = None;
                if let Err(error) = result {
                    settings.error = Some(format!("Client scripts: {error:#}"));
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}
