use super::*;
use crate::{
    config::layouts::{LOCAL_HOST, LayoutCatalog},
    workspace::hosts::RemoteHosts,
};
use anyhow::{Context as _, Result};
use gpui::App;
use rex_api::workspace::SessionLayoutTemplate;

impl WorkspaceUi {
    pub(super) fn layout_cwd(&self) -> Option<String> {
        let id = self.active_id()?;
        let block = self
            .tab()?
            .layers
            .iter()
            .flat_map(|layer| &layer.blocks)
            .find(|block| block.block_id == id)?;
        self.connection
            .session
            .state
            .as_ref()?
            .pane_cwd(block)
            .map(str::to_owned)
    }

    pub(super) fn layout_action(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let layout = args["layout"].as_str();
        let outcome = match action {
            "session.new.with_layout" if layout.is_none() => {
                self.open_sheet(Sheet::SessionLayouts, String::new(), window, cx);
                return true;
            }
            "session.new" | "session.new.with_layout" => {
                let host = cx
                    .global::<RemoteHosts>()
                    .lease(&self.connection.identity.socket);
                let endpoint = host.as_deref().map_or(LOCAL_HOST, |host| host.endpoint());
                let result = LayoutCatalog::load().and_then(|catalog| {
                    catalog.resolve(
                        layout,
                        &self.connection.identity.name,
                        endpoint,
                        self.layout_cwd(),
                        cx.global::<Preferences>()
                            .text(crate::settings::options::terminal::DEFAULT_FOLDER),
                    )
                });
                match result {
                    Ok(spec) => {
                        self.send(
                            spec.map_or(
                                WorkspaceAction::NewSession,
                                WorkspaceAction::NewSessionWithLayout,
                            ),
                            cx,
                        );
                        return true;
                    }
                    Err(error) => Err(error),
                }
            }
            "session.layout.save_current" => {
                let include_cwd = args["include_cwd"].as_bool().unwrap_or(false);
                let result = self.capture_layout(include_cwd || args["name"].as_str().is_none());
                if let Some(name) = args["name"].as_str() {
                    result.and_then(|mut template| {
                        template.name = name.trim().to_owned();
                        let id = template.id.clone();
                        let catalog =
                            LayoutCatalog::update(|catalog| catalog.store(template, None))?;
                        cx.set_global(catalog);
                        Ok(json!({"id":id}))
                    })
                } else {
                    result.map(|template| {
                        let target = self.settings_target(cx);
                        cx.defer(move |cx| {
                            crate::settings::edit_layout_snapshot(target, template, include_cwd, cx)
                        });
                        Value::Null
                    })
                }
            }
            _ => return false,
        };
        if let Err(error) = &outcome {
            self.connection_notice(Some(format!("{error:#}")), cx);
        }
        if let Some((request, commands)) = self
            .external_call
            .take()
            .zip(self.connection.session.commands.as_ref())
        {
            match outcome {
                Ok(value) => {
                    let _ = commands.reply_perform(request.call_id, Ok(value));
                }
                Err(error) => {
                    let _ = commands.reply_perform(
                        request.call_id,
                        Err(("invalid_layout", &error.to_string())),
                    );
                }
            }
        }
        true
    }

    fn capture_layout(&self, include_cwd: bool) -> Result<SessionLayoutTemplate> {
        Ok(SessionLayoutTemplate::from_view(
            crate::config::layouts::id(),
            self.connection
                .session
                .state
                .as_ref()
                .context("Connect to a Rex workspace")?,
            include_cwd,
        )?)
    }

    pub(crate) fn capture_settings_layout(
        owner: gpui::EntityId,
        include_cwd: bool,
        cx: &App,
    ) -> Result<SessionLayoutTemplate> {
        let view = cx
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<Self>())
            .filter_map(|window| window.entity(cx).ok())
            .find(|workspace| workspace.entity_id() == owner)
            .context("The workspace window has closed")?;
        view.read(cx).capture_layout(include_cwd)
    }
}
