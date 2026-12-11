use super::*;
use crate::{config::custom_actions::Catalog, config::layouts::LayoutCatalog};
use anyhow::{Context as _, Result, ensure};
use rex_api::workspace::SessionLayoutTemplate;

pub(crate) const ACTIONS: &[(&str, &str)] = &[
    ("client.layout.list", "List Saved Layouts"),
    ("client.layout.get", "Read Saved Layout"),
    ("client.layout.create", "Create Saved Layout"),
    ("client.layout.update", "Update Saved Layout"),
    ("client.layout.delete", "Delete Saved Layout"),
    ("client.layout.assign", "Assign Default Layout"),
    ("client.custom_action.list", "List Custom Actions"),
    ("client.custom_action.get", "Read Custom Action"),
    ("client.custom_action.create", "Create Custom Action"),
    ("client.custom_action.update", "Update Custom Action"),
    ("client.custom_action.delete", "Delete Custom Action"),
];

pub(crate) fn document_action_schema(name: &str) -> Option<Value> {
    let id = json!({"type":"string","minLength":1});
    let (properties, required) = match name {
        "client.layout.list" | "client.custom_action.list" => (json!({}), vec![]),
        "client.layout.get"
        | "client.layout.delete"
        | "client.custom_action.get"
        | "client.custom_action.delete" => (json!({"id":id}), vec!["id"]),
        "client.layout.create" => (
            json!({"template":{"$ref":"#/$defs/template"}}),
            vec!["template"],
        ),
        "client.layout.update" => (
            json!({"id":id,"template":{"$ref":"#/$defs/template","description":"Complete replacement template. Its ID must match id."}}),
            vec!["id", "template"],
        ),
        "client.layout.assign" => (
            json!({
                "host":{"type":["string","null"],"description":"Host label/address, or local. Omit or use null for the global default."},
                "id":{"type":["string","null"],"description":"Saved layout ID, or null to restore the standard/inherited default."}
            }),
            vec!["id"],
        ),
        "client.custom_action.create" => {
            (json!({"action":{"$ref":"#/$defs/action"}}), vec!["action"])
        }
        "client.custom_action.update" => (
            json!({"id":id,"action":{"$ref":"#/$defs/action","description":"Complete replacement action. A changed action ID also clears shortcuts for the old ID."}}),
            vec!["id", "action"],
        ),
        _ => return None,
    };
    let mut schema = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
    if matches!(name, "client.layout.create" | "client.layout.update") {
        schema["$defs"] = layout_definitions();
        schema["examples"] = json!([{
            "template":{"id":"work","name":"Work","tabs":[{"root":{"type":"pane","focus":true}}]}
        }]);
        if name.ends_with("update") {
            schema["examples"][0]["id"] = json!("work");
        }
    }
    if matches!(
        name,
        "client.custom_action.create" | "client.custom_action.update"
    ) {
        schema["$defs"] = action_definitions();
        schema["examples"] = json!([{
            "action":{"id":"status","title":"Git Status","command":["git","status"],"placement":{"kind":"tab"}}
        }]);
        if name.ends_with("update") {
            schema["examples"][0]["id"] = json!("status");
        }
    }
    Some(schema)
}

fn layout_definitions() -> Value {
    json!({
        "template":{
            "type":"object","additionalProperties":false,"required":["name","tabs"],
            "properties":{
                "id":{"type":"string","description":"Stable ID. Generated when omitted on create; preserved on update."},
                "name":{"type":"string","minLength":1,"maxLength":128},
                "session_label":{"type":["string","null"]},"active_tab":{"type":["integer","null"],"minimum":0},
                "tabs":{"type":"array","minItems":1,"items":{
                    "type":"object","additionalProperties":false,"required":["root"],
                    "properties":{
                        "label":{"type":["string","null"]},"root":{"$ref":"#/$defs/node"},
                        "floats":{"type":"array","items":{
                            "type":"object","additionalProperties":false,"required":["bounds","root"],
                            "properties":{"bounds":{"type":"array","items":{"type":"number","minimum":0,"maximum":1},"minItems":4,"maxItems":4},"minimized":{"type":"boolean"},"root":{"$ref":"#/$defs/node"}}
                        }}
                    }
                }}
            }
        },
        "node":{"oneOf":[
            {"type":"object","additionalProperties":false,"required":["type"],"properties":{
                "type":{"const":"pane"},"label":{"type":["string","null"]},
                "flavor":{"type":"string","description":"Defaults to com.superlogical.terminal.shell."},
                "cwd":{"type":["string","null"]},"command":{"type":["array","null"],"items":{"type":"string"}},
                "shell":{"type":["string","null"]},"initial_input":{"type":["string","null"]},"env":{"type":["object","null"]},"focus":{"type":"boolean"}
            }},
            {"type":"object","additionalProperties":false,"required":["type","direction","ratio","before","after"],"properties":{
                "type":{"const":"split"},"direction":{"enum":["horizontal","vertical"]},"ratio":{"type":"number","exclusiveMinimum":0,"exclusiveMaximum":1},
                "before":{"$ref":"#/$defs/node"},"after":{"$ref":"#/$defs/node"}
            }}
        ]}
    })
}

fn action_definitions() -> Value {
    json!({"action":{
        "type":"object","additionalProperties":false,"required":["id","title"],
        "properties":{
            "id":{"type":"string","minLength":1,"maxLength":100},"title":{"type":"string","minLength":1},"label":{"type":["string","null"]},
            "command":{"type":"array","items":{"type":"string"}},"env":{"type":"object"},
            "lua":{"type":["string","null"],"description":"Lua workflow source; use this or command, not both."},
            "placement":{"oneOf":[
                {"type":"object","required":["kind","bounds"],"additionalProperties":false,"properties":{"kind":{"const":"floating"},"bounds":{"type":"array","items":{"type":"number","minimum":0,"maximum":1},"minItems":4,"maxItems":4}}},
                {"type":"object","required":["kind","direction","side","ratio"],"additionalProperties":false,"properties":{"kind":{"const":"split"},"direction":{"enum":["horizontal","vertical"]},"side":{"enum":["before","after"]},"ratio":{"type":"number","minimum":0.05,"maximum":0.95}}},
                {"type":"object","required":["kind"],"additionalProperties":false,"properties":{"kind":{"const":"tab"}}}
            ]},
            "shell":{"type":"string","description":"Empty uses the default shell, none bypasses it, or supply a custom shell."},
            "cwd":{"oneOf":[{"enum":["inherit","home"]},{"type":"object","additionalProperties":false,"required":["path"],"properties":{"path":{"type":"string"}}}]},
            "capture":{"enum":["output_file","screen_output","visible_screen","static_template","none"]},"template":{"type":["string","null"]},
            "target":{"oneOf":[{"enum":["prior","active"]},{"type":"object","additionalProperties":false,"required":["pane_label"],"properties":{"pane_label":{"type":"string"}}}]},
            "paste_mode":{"enum":["bracketed","raw"]},"submit":{"type":"boolean"},"trim_trailing_newline":{"type":"boolean"},"on_nonzero_exit":{"enum":["ignore","keep_open","send"]}
        }
    }})
}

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
        &mut self,
        action: &str,
        args: &Value,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !ACTIONS.iter().any(|(name, _)| *name == action) {
            return false;
        }
        let request = self.external_call.take();
        let commands = self.connection.session.commands.clone();
        let action = action.to_owned();
        let args = args.clone();
        let work = cx.background_spawn(async move {
            if action.starts_with("client.layout.") {
                edit_layout(&action, &args)
            } else {
                edit_action(&action, &args)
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
            if let Some((request, commands)) = request.zip(commands) {
                match &outcome {
                    Ok(value) => {
                        let _ = commands.reply_perform(request.call_id, Ok(value.clone()));
                    }
                    Err(error) => {
                        let _ = commands.reply_perform(
                            request.call_id,
                            Err(("settings_document", &format!("{error:#}"))),
                        );
                    }
                }
            }
            if let Err(error) = outcome {
                let _ = view.update(cx, |ui, cx| {
                    ui.connection_notice(Some(format!("{error:#}")), cx)
                });
            }
        })
        .detach();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertised_create_examples_pass_the_existing_domain_validation() -> Result<()> {
        let layout = document_action_schema("client.layout.create").unwrap();
        let template: SessionLayoutTemplate =
            serde_json::from_value(layout["examples"][0]["template"].clone())?;
        template.validate()?;

        let action = document_action_schema("client.custom_action.create").unwrap();
        let spec: crate::config::custom_actions::Spec =
            serde_json::from_value(action["examples"][0]["action"].clone())?;
        spec.validate()
    }
}
