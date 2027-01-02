use super::*;
use crate::{config::custom_actions::Catalog, config::layouts::LayoutCatalog};
use anyhow::{Context as _, Result, ensure};
use rex_api::workspace::SessionLayoutTemplate;

#[expect(
    clippy::large_enum_variant,
    reason = "Each action produces one document that the UI consumes immediately"
)]
enum Document {
    Layouts(LayoutCatalog),
    Actions(Catalog),
    ActionEdit {
        source: Option<String>,
        replacement: Option<crate::config::custom_actions::Spec>,
    },
}

struct Saved {
    document: Document,
    value: Value,
}

fn edit_layout(action: &str, args: &Value) -> Result<Saved> {
    let id = || args["id"].as_str().context("Choose a saved layout ID");
    let (catalog, value) = match action {
        "client.layout.list" => {
            let catalog = LayoutCatalog::load()?;
            let value = serde_json::to_value(&catalog)?;
            (catalog, value)
        }
        "client.layout.get" => {
            let catalog = LayoutCatalog::load()?;
            let template = catalog.find(id()?).context("Unknown saved layout")?;
            let value = json!({"template":template});
            (catalog, value)
        }
        "client.layout.create" | "client.layout.update" => {
            let original = action.ends_with("update").then(id).transpose()?;
            let mut value = args["template"].clone();
            let object = value
                .as_object_mut()
                .context("Provide a layout template object")?;
            object.entry("id").or_insert_with(|| {
                json!(
                    original
                        .map(str::to_owned)
                        .unwrap_or_else(crate::config::layouts::id)
                )
            });
            let template: SessionLayoutTemplate =
                serde_json::from_value(value).context("Invalid layout template")?;
            let value = json!({"saved":true,"template":template});
            let catalog = LayoutCatalog::update(|catalog| catalog.store(template, original))?;
            (catalog, value)
        }
        "client.layout.delete" => {
            let id = id()?;
            let catalog = LayoutCatalog::update(|catalog| {
                ensure!(catalog.find(id).is_some(), "Unknown saved layout {id}");
                catalog.delete(id);
                Ok(())
            })?;
            let value = json!({"deleted":id,"default_session_layout":catalog.default_session_layout,"host_defaults":catalog.host_defaults});
            (catalog, value)
        }
        "client.layout.assign" => {
            let host = args
                .get("host")
                .filter(|value| !value.is_null())
                .map(|value| {
                    value
                        .as_str()
                        .filter(|host| {
                            !host.trim().is_empty() && !host.chars().any(char::is_control)
                        })
                        .context("Use a nonempty host label or address")
                })
                .transpose()?;
            let value = args
                .get("id")
                .context("Provide a layout ID, or null to clear the default")?;
            let id = if value.is_null() {
                None
            } else {
                Some(
                    value
                        .as_str()
                        .context("Use a layout ID or null")?
                        .to_owned(),
                )
            };
            let catalog = LayoutCatalog::update(|catalog| {
                catalog.assign(host, id);
                Ok(())
            })?;
            let value = json!({"saved":true,"default_session_layout":catalog.default_session_layout,"host_defaults":catalog.host_defaults});
            (catalog, value)
        }
        _ => anyhow::bail!("Unknown layout action"),
    };
    Ok(Saved {
        document: Document::Layouts(catalog),
        value,
    })
}

fn edit_action(action: &str, args: &Value) -> Result<Saved> {
    let id = || args["id"].as_str().context("Choose a custom action ID");
    let (document, value) = match action {
        "client.custom_action.list" => {
            let catalog = Catalog::load()?;
            let value = serde_json::to_value(&catalog)?;
            (Document::Actions(catalog), value)
        }
        "client.custom_action.get" => {
            let id = id()?;
            let catalog = Catalog::load()?;
            let spec = catalog
                .actions
                .iter()
                .find(|spec| spec.id == id)
                .context("Unknown custom action")?;
            let value = json!({"action":spec});
            (Document::Actions(catalog), value)
        }
        "client.custom_action.create" | "client.custom_action.update" => {
            let original = action.ends_with("update").then(id).transpose()?;
            let spec: crate::config::custom_actions::Spec =
                serde_json::from_value(args["action"].clone()).context("Invalid custom action")?;
            let value = json!({"saved":true,"action":spec});
            (
                Document::ActionEdit {
                    source: original.map(str::to_owned),
                    replacement: Some(spec),
                },
                value,
            )
        }
        "client.custom_action.delete" => {
            let id = id()?;
            (
                Document::ActionEdit {
                    source: Some(id.to_owned()),
                    replacement: None,
                },
                json!({"deleted":id}),
            )
        }
        _ => anyhow::bail!("Unknown custom action operation"),
    };
    Ok(Saved { document, value })
}

impl WorkspaceUi {
    pub(super) fn perform_document_action(
        action: &'static str,
        args: Value,
        reply: Option<PerformReply>,
        cx: &mut Context<Self>,
    ) {
        let work = cx.background_spawn(async move {
            if action.starts_with("client.layout.") {
                edit_layout(action, &args)
            } else {
                edit_action(action, &args)
            }
        });
        cx.spawn(async move |view, cx| {
            let outcome = match work.await {
                Ok(Saved { document, value }) => {
                    let save = cx.update(|cx| match document {
                        Document::Layouts(catalog) => {
                            cx.set_global(catalog);
                            None
                        }
                        Document::Actions(catalog) => {
                            cx.set_global(catalog);
                            None
                        }
                        Document::ActionEdit {
                            source,
                            replacement,
                        } => Some(Catalog::save_background(source, replacement, cx)),
                    });
                    match save {
                        Ok(Some(task)) => task.await.map(|_| value),
                        Ok(None) => Ok(value),
                        Err(error) => Err(error),
                    }
                }
                Err(error) => Err(error),
            };
            if let Some(message) = PerformReply::complete(reply, "settings_document", outcome) {
                let _ = view.update(cx, |ui, cx| ui.connection_notice(Some(message), cx));
            }
        })
        .detach();
    }
}
