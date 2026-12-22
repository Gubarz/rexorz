use super::*;
use crate::config::preferences::controls;
use anyhow::{Context as _, Result, bail};
use serde_json::{Map, json};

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

fn value(prefs: &Preferences, name: &str) -> Result<Value> {
    if let Some(setting) = controls::find(name) {
        Ok(setting.value(prefs))
    } else if let Some(spec) = crate::settings::options::find(name) {
        Ok(prefs.value(spec.id))
    } else {
        bail!("Unknown app setting: {name}")
    }
}

fn change(name: &str, value: &Value, system: gpui::WindowAppearance) -> Result<Change> {
    if let Some(setting) = controls::find(name) {
        setting.change(value, system)
    } else if let Some(spec) = crate::settings::options::find(name) {
        spec.validate(value)?;
        Ok(Change::Option(spec.id, value.clone()))
    } else {
        bail!("Unknown app setting: {name}")
    }
}

fn snapshot(prefs: &Preferences, names: &[String]) -> Result<Value> {
    let values = names
        .iter()
        .map(|name| Ok((name.clone(), value(prefs, name)?)))
        .collect::<Result<Map<String, Value>>>()?;
    Ok(json!({"values":values}))
}

impl WorkspaceUi {
    pub(super) fn perform_settings_action(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some((_, _, operation)) = crate::config::agent_skills::ACTIONS
            .iter()
            .find(|(id, _, _)| *id == action)
        {
            let reply = super::config_actions::ConfigReply::take(self);
            let task = crate::config::agent_skills::run_background(*operation, cx);
            cx.spawn(async move |view, cx| {
                let result = task.await;
                let _ = view.update(cx, |view, cx| reply.finish(view, result, cx));
            })
            .detach();
            return true;
        }
        if action == "client.settings.get" {
            let result = (|| {
                let names = match args.get("names") {
                    Some(names) => serde_json::from_value::<Vec<String>>(names.clone())?,
                    None => controls::all()
                        .map(|s| s.spec.id)
                        .chain(crate::settings::options::all().map(|s| s.id))
                        .map(str::to_owned)
                        .collect(),
                };
                let mut result = snapshot(cx.global::<Preferences>(), &names)?;
                result["defaults"] = snapshot(&Preferences::default(), &names)?["values"].take();
                result["capabilities"] = json!({"blur_supported":window.supports_background_blur(), "backdrop_color_supported":window.supports_backdrop_color()});
                if args
                    .get("include_choices")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    result["themes"] = json!(
                        crate::config::theme::available()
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
            self.reply_settings(result, "invalid_args", cx);
            return true;
        }
        let values = if action == "client.settings.set" {
            args.get("values")
                .and_then(Value::as_object)
                .cloned()
                .filter(|values| !values.is_empty())
                .context("Provide a nonempty values object")
        } else if let Some(spec) = controls::find(action)
            .map(|setting| &setting.spec)
            .or_else(|| crate::settings::options::find(action))
        {
            match value(cx.global::<Preferences>(), action)
                .and_then(|current| spec.action_value(&current, args))
            {
                Ok(Some(value)) => Ok(Map::from_iter([(action.to_owned(), value)])),
                Ok(None) => return false,
                Err(error) => Err(error),
            }
        } else {
            return false;
        };
        let result = values.and_then(|values| {
            let changes = values
                .iter()
                .map(|(name, value)| change(name, value, window.appearance()))
                .collect::<Result<Vec<_>>>()?;
            let receipts = cx
                .global::<Preferences>()
                .set_many_persisted(changes, window.appearance())?;
            Ok((
                values.into_iter().map(|(name, _)| name).collect::<Vec<_>>(),
                receipts,
            ))
        });
        let (names, receipts) = match result {
            Ok(pending) => pending,
            Err(error) => {
                self.reply_settings(Err(error), "invalid_args", cx);
                return true;
            }
        };
        let reply = self
            .external_call
            .take()
            .zip(self.connection.session.commands.clone());
        cx.spawn(async move |view, cx| {
            let result = async {
                for receipt in receipts {
                    receipt.await.context("preference writer stopped")??;
                }
                cx.update(|cx| snapshot(cx.global::<Preferences>(), &names))?
            }
            .await;
            match result {
                Ok(result) => {
                    if let Some((request, commands)) = reply {
                        let _ = commands.reply_perform(request.call_id, Ok(result));
                    }
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    if let Some((request, commands)) = reply {
                        let _ = commands.reply_perform(request.call_id, Err(("failed", &message)));
                    }
                    let _ = view.update(cx, |ui, cx| ui.connection_notice(Some(message), cx));
                }
            }
        })
        .detach();
        true
    }

    fn reply_settings(&mut self, result: Result<Value>, code: &str, cx: &mut Context<Self>) {
        if let Some((request, commands)) = self
            .external_call
            .take()
            .zip(self.connection.session.commands.clone())
        {
            match result {
                Ok(value) => {
                    let _ = commands.reply_perform(request.call_id, Ok(value));
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    let _ = commands.reply_perform(request.call_id, Err((code, &message)));
                }
            }
        } else if let Err(error) = result {
            self.connection_notice(Some(format!("{error:#}")), cx);
        }
    }
}
