use super::*;
use crate::layouts::LayoutCatalog;
use anyhow::{Context as _, Result, ensure};
use rex_client::workspace::SessionLayoutTemplate;

pub(crate) const ACTIONS: &[(&str, &str)] = &[
    ("client.layout.list", "List Saved Layouts"),
    ("client.layout.get", "Read Saved Layout"),
    ("client.layout.create", "Create Saved Layout"),
    ("client.layout.update", "Update Saved Layout"),
    ("client.layout.delete", "Delete Saved Layout"),
    ("client.layout.assign", "Assign Default Layout"),
];

pub(crate) fn document_action_schema(name: &str) -> Option<Value> {
    let id = json!({"type":"string","minLength":1});
    let (properties, required) = match name {
        "client.layout.list" => (json!({}), vec![]),
        "client.layout.get" | "client.layout.delete" => (json!({"id":id}), vec!["id"]),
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

enum Document {
    Layouts(LayoutCatalog),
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
                        .unwrap_or_else(crate::layouts::id)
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
        let commands = self.commands.clone();
        let action = action.to_owned();
        let args = args.clone();
        let work = cx.background_spawn(async move { edit_layout(&action, &args) });
        cx.spawn(async move |view, cx| {
            let outcome = match work.await {
                Ok(Saved { document, value }) => cx
                    .update(|cx| match document {
                        Document::Layouts(catalog) => cx.set_global(catalog),
                    })
                    .map(|_| value),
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

        Ok(())
    }
}
