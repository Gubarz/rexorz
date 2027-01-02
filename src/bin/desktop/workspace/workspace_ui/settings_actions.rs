use super::*;
use anyhow::{Context as _, Result};
use rex_config::options::{self, Spec};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::oneshot;

pub(crate) const ACTIONS: &[(&str, &str)] = &[
    ("client.settings.get", "Read App Settings"),
    ("client.settings.set", "Change App Settings"),
];

pub(crate) fn automation_action(name: &str) -> bool {
    ACTIONS
        .iter()
        .copied()
        .chain(super::config_actions::catalog())
        .chain(super::preference_documents::ACTIONS.iter().copied())
        .chain(
            crate::config::agent_skills::ACTIONS
                .iter()
                .map(|(id, title, _)| (*id, *title)),
        )
        .any(|(action, _)| action == name)
}

pub(crate) fn schema(name: &str) -> Option<Value> {
    if crate::config::agent_skills::ACTIONS
        .iter()
        .any(|(id, _, _)| *id == name)
    {
        return Some(json!({"type":"object","additionalProperties":false,"properties":{}}));
    }
    Some(match name {
        "client.settings.get" => json!({
            "type":"object", "additionalProperties":false,
            "properties":{
                "names":{"type":"array","items":{"type":"string"},"description":"Setting action IDs to read. Omit to read all app settings."},
                "include_choices":{"type":"boolean","default":false,"description":"Include available theme IDs and installed font families."}
            },
            "examples":[{"names":["client.setting.interface.window.sidebar_state"]}]
        }),
        "client.settings.set" => json!({
            "type":"object", "additionalProperties":false, "required":["values"],
            "properties":{"values":{"type":"object","minProperties":1,"description":"Map setting action IDs to typed values. Values are validated before writing. Returns saved settings after persistence."}},
            "examples":[{"values":{"client.setting.interface.window.sidebar_state":"lastState"}}]
        }),
        _ => return None,
    })
}

fn requested_setting(name: &str) -> Result<&'static Spec> {
    options::find(name).with_context(|| format!("Unknown app setting: {name}"))
}

fn requested_changes(
    args: &Value,
    system: gpui::WindowAppearance,
) -> Result<(Vec<&'static Spec>, Vec<Change>)> {
    args.get("values")
        .and_then(Value::as_object)
        .filter(|values| !values.is_empty())
        .context("Provide a nonempty values object")?
        .iter()
        .map(|(name, value)| {
            let spec = requested_setting(name)?;
            Ok((spec, Change::from_setting(spec, value, system)?))
        })
        .collect()
}

fn snapshot(prefs: &Preferences, specs: &[&Spec]) -> Value {
    Value::Object(
        specs
            .iter()
            .map(|spec| (spec.id.to_owned(), prefs.setting(spec)))
            .collect(),
    )
}

async fn wait_for_writes(receipts: Vec<oneshot::Receiver<Result<()>>>) -> Result<()> {
    for receipt in receipts {
        receipt.await.context("preference writer stopped")??;
    }
    Ok(())
}

impl WorkspaceUi {
    pub(super) fn perform_settings_action(
        &mut self,
        action: &str,
        args: &Value,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some((_, _, operation)) = crate::config::agent_skills::ACTIONS
            .iter()
            .find(|(id, _, _)| *id == action)
        {
            let reply = caller.take_reply();
            let task = crate::config::agent_skills::run_background(*operation, cx);
            cx.spawn(async move |view, cx| {
                let result = task.await;
                if let Some(message) = PerformReply::complete(reply, "configuration", result) {
                    let _ = view.update(cx, |ui, cx| ui.connection_notice(Some(message), cx));
                }
            })
            .detach();
            return true;
        }
        if action == "client.settings.get" {
            let result = (|| {
                let specs = match args.get("names") {
                    Some(names) => Vec::<&str>::deserialize(names)?
                        .into_iter()
                        .map(requested_setting)
                        .collect::<Result<Vec<_>>>()?,
                    None => options::all().collect(),
                };
                let mut result = json!({});
                result["values"] = snapshot(cx.global::<Preferences>(), &specs);
                result["defaults"] = snapshot(&Preferences::default(), &specs);
                result["capabilities"] = json!({"blur_supported":window.supports_background_blur(), "backdrop_color_supported":window.supports_backdrop_color()});
                if args
                    .get("include_choices")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    result["themes"] = json!(
                        crate::config::theme::import::available()
                            .iter()
                            .map(|theme| {
                                json!({"id":theme.id,"name":theme.name,"dark":theme.dark})
                            })
                            .collect::<Vec<_>>()
                    );
                    result["fonts"] = json!(window.text_system().installed_font_names());
                }
                Ok::<_, anyhow::Error>(result)
            })();
            self.reply_settings(result, "invalid_args", caller, cx);
            return true;
        }
        let system = window.appearance();
        let requested = if action == "client.settings.set" {
            requested_changes(args, system)
        } else if let Some(spec) = options::find(action) {
            match spec.action_value(&cx.global::<Preferences>().setting(spec), args) {
                Ok(Some(value)) => Change::from_setting(spec, &value, system)
                    .map(|change| (vec![spec], vec![change])),
                Ok(None) => return false,
                Err(error) => Err(error),
            }
        } else {
            return false;
        };
        self.persist_settings(requested, system, caller, cx);
        true
    }

    pub(super) fn persist_settings(
        &mut self,
        requested: Result<(Vec<&'static Spec>, Vec<Change>)>,
        system: gpui::WindowAppearance,
        caller: &mut Caller<'_>,
        cx: &mut Context<Self>,
    ) {
        let result = requested.and_then(|(specs, changes)| {
            let receipts = cx
                .global::<Preferences>()
                .set_many_persisted(changes, system)?;
            Ok((specs, receipts))
        });
        let (specs, receipts) = match result {
            Ok(pending) => pending,
            Err(error) => {
                self.reply_settings(Err(error), "invalid_args", caller, cx);
                return;
            }
        };
        let reply = caller.take_reply();
        cx.spawn(async move |view, cx| {
            let result = async {
                wait_for_writes(receipts).await?;
                cx.update(|cx| json!({"values":snapshot(cx.global::<Preferences>(), &specs)}))
            }
            .await;
            if let Some(message) = PerformReply::complete(reply, "failed", result) {
                let _ = view.update(cx, |ui, cx| ui.connection_notice(Some(message), cx));
            }
        })
        .detach();
    }

    fn reply_settings(
        &mut self,
        result: Result<Value>,
        code: &str,
        caller: &mut Caller<'_>,
        cx: &mut Context<Self>,
    ) {
        let reply = caller.take_reply();
        let local = reply.is_none();
        if let Some(message) = PerformReply::complete(reply, code, result)
            && local
        {
            self.connection_notice(Some(message), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Change, Preferences, Result, Value, json, oneshot, options, requested_changes, snapshot,
        wait_for_writes,
    };

    #[tokio::test]
    async fn settings_wait_for_every_receipt_and_propagate_failures() {
        let (first, first_write) = oneshot::channel();
        let (last, last_write) = oneshot::channel();
        first.send(Ok(())).unwrap();
        let writes = tokio::spawn(wait_for_writes(vec![first_write, last_write]));
        tokio::task::yield_now().await;
        assert!(!writes.is_finished());
        last.send(Err(anyhow::anyhow!("read only"))).unwrap();
        assert_eq!(writes.await.unwrap().unwrap_err().to_string(), "read only");
        let (sender, receipt) = oneshot::channel();
        drop(sender);
        assert_eq!(
            wait_for_writes(vec![receipt])
                .await
                .unwrap_err()
                .to_string(),
            "preference writer stopped"
        );
    }

    #[test]
    fn settings_batch_resolves_fields_and_options_before_writing() -> Result<()> {
        let width = "client.setting.interface.window.sidebar_width";
        let header = options::appearance::PROGRAM_HEADER;
        let system = gpui::WindowAppearance::Light;
        let args = json!({"values":{(width):300,(header):true}});
        let (specs, changes) = requested_changes(&args, system)?;
        assert_eq!(
            snapshot(&Preferences::default(), &specs),
            json!({(width):172,(header):false})
        );
        assert_eq!(changes.len(), 2);
        assert!(
            changes
                .iter()
                .any(|change| matches!(change, Change::SidebarWidth(300)))
        );
        assert!(changes.iter().any(
            |change| matches!(change, Change::Option(id, Value::Bool(true)) if *id == header)
        ));
        for invalid in [
            json!({}),
            json!({(width):0,(header):true}),
            json!({(width):300,"unknown":true}),
        ] {
            assert!(requested_changes(&json!({"values":invalid}), system).is_err());
        }
        Ok(())
    }
}
