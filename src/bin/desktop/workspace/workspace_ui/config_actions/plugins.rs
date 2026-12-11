use super::super::*;
use super::ConfigReply;
use crate::plugins::{
    Plugins, config,
    manifest::{BarsConfig, PluginManifest, SettingKind, config_dir},
};
use crate::settings::BarPreset;
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::path::Path;

pub(super) const ACTIONS: &[(&str, &str)] = &[
    ("client.plugins.list", "Read Plugin Settings"),
    ("client.plugins.configure", "Configure Plugin"),
    ("client.plugins.enable", "Enable or Disable Plugin"),
    ("client.plugins.install", "Install Plugin"),
    ("client.bars.get", "Read Toolbar and Status Bars"),
    ("client.bars.set", "Set Toolbar and Status Bars"),
];

pub(super) fn schema(action: &str) -> Option<Value> {
    let id = json!({"type":"string","minLength":1});
    let (properties, required) = match action {
        "client.plugins.list" => (json!({"id":id}), vec![]),
        "client.plugins.configure" => (
            json!({"id":id,"values":{"type":"object","description":"Typed values keyed by the settings returned by client.plugins.list."}}),
            vec!["id", "values"],
        ),
        "client.plugins.enable" => (
            json!({"id":id,"enabled":{"type":"boolean"}}),
            vec!["id", "enabled"],
        ),
        "client.plugins.install" => (
            json!({"path":{"type":"string","minLength":1,"description":"Plugin directory on the client machine."},"replace":{"type":"boolean","default":false}}),
            vec!["path"],
        ),
        "client.bars.get" => (json!({}), vec![]),
        "client.bars.set" => {
            return Some(json!({
                "type":"object","additionalProperties":false,
                "properties":{
                    "preset":{"type":"string","enum":["default","status","compact"]},
                    "config":{"type":"object","description":"Bars configuration returned by client.bars.get, including top_bar, bottom_bar and hide_default_toolbar."}
                },
                "oneOf":[{"required":["preset"]},{"required":["config"]}]
            }));
        }
        _ => return None,
    };
    Some(
        json!({"type":"object","additionalProperties":false,"properties":properties,"required":required}),
    )
}

impl WorkspaceUi {
    pub(in crate::workspace::workspace_ui) fn perform_plugin_config(
        &mut self,
        action: &str,
        args: &Value,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !ACTIONS.iter().any(|(name, _)| *name == action) {
            return false;
        }
        let request = ConfigReply::take(self);
        let action = action.to_owned();
        let args = args.clone();
        let changed = !matches!(action.as_str(), "client.plugins.list" | "client.bars.get");
        let job = cx.background_spawn(async move {
            let directory = config_dir().context("Set XDG_CONFIG_HOME or HOME")?;
            perform(&directory, &action, &args)
        });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |view, cx| {
                if changed && result.is_ok() {
                    cx.global::<Plugins>().refresh_configs();
                }
                request.finish(view, result, cx);
            });
        })
        .detach();
        true
    }
}

fn perform(directory: &Path, action: &str, args: &Value) -> Result<Value> {
    let plugin_id = || {
        args.get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .context("Provide a plugin id")
    };
    match action {
        "client.plugins.list" => {
            if args.get("id").is_some() {
                return Ok(plugin_info(&config::installed_manifest(
                    directory,
                    plugin_id()?,
                )?));
            }
            let found = config::discover_plugins(directory);
            Ok(json!({
                "plugins":found.manifests.iter().map(plugin_info).collect::<Vec<_>>(),
                "invalid":found.invalid
            }))
        }
        "client.plugins.configure" => configure(directory, plugin_id()?, &args["values"]),
        "client.plugins.enable" => {
            let id = plugin_id()?;
            let enabled = args["enabled"]
                .as_bool()
                .context("Provide enabled as true or false")?;
            config::set_enabled(directory, id, enabled)?;
            Ok(plugin_info(&config::installed_manifest(directory, id)?))
        }
        "client.plugins.install" => {
            let path = args["path"]
                .as_str()
                .filter(|path| !path.is_empty())
                .context("Provide a plugin directory path")?;
            let replace = match args.get("replace") {
                Some(value) => value.as_bool().context("replace must be true or false")?,
                None => false,
            };
            let id = config::install(directory, Path::new(path), replace)?;
            Ok(plugin_info(&config::installed_manifest(directory, &id)?))
        }
        "client.bars.get" => bars_info(directory),
        "client.bars.set" => {
            ensure!(
                args.get("preset").is_some() != args.get("config").is_some(),
                "Provide either preset or config"
            );
            let bars = if let Some(preset) = args.get("preset") {
                serde_json::from_value::<BarPreset>(preset.clone())?.config()
            } else {
                BarsConfig::parse(&serde_json::to_string(&args["config"])?)?
            };
            config::write_bars(directory, &bars)?;
            bars_info(directory)
        }
        _ => anyhow::bail!("Unknown plugin configuration action"),
    }
}

fn configure(directory: &Path, id: &str, values: &Value) -> Result<Value> {
    let values = values.as_object().context("values must be an object")?;
    let manifest = config::installed_manifest(directory, id)?;
    for (key, value) in values {
        let setting = manifest
            .settings
            .iter()
            .find(|setting| setting.key == *key)
            .with_context(|| format!("Unknown setting '{key}' for {id}"))?;
        ensure!(setting.kind.accepts(value), "Invalid value for '{key}'");
    }
    for (key, value) in values {
        let raw = value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string());
        config::set_plugin_config(directory, id, key, &raw)?;
    }
    Ok(plugin_info(&config::installed_manifest(directory, id)?))
}

fn plugin_info(manifest: &PluginManifest) -> Value {
    let overrides = config::read_plugin_config(manifest);
    let defaults = config::resolve_plugin_config(manifest, &Default::default());
    let values = overrides
        .as_ref()
        .map(|saved| config::resolve_plugin_config(manifest, saved))
        .unwrap_or_else(|_| defaults.clone());
    let settings: Vec<_> = manifest.settings.iter().map(|setting| {
        let schema = match &setting.kind {
            SettingKind::Bool { .. } => json!({"type":"boolean"}),
            SettingKind::Integer { min, max, .. } => json!({"type":"integer","minimum":min,"maximum":max}),
            SettingKind::String { .. } => json!({"type":"string"}),
            SettingKind::Choice { options, .. } => json!({"type":"string","enum":options}),
        };
        json!({"key":setting.key,"title":setting.title,"description":setting.description,"schema":schema,"default":setting.kind.default_value()})
    }).collect();
    json!({
        "id":manifest.id,"name":manifest.name,"version":manifest.version,
        "enabled":manifest.enabled,"path":manifest.root,
        "settings":settings,"config":values,"defaults":defaults,
        "config_error":overrides.err().map(|error| format!("{error:#}"))
    })
}

fn bars_info(directory: &Path) -> Result<Value> {
    let current = config::read_bars(directory)?;
    let presets: Vec<_> = BarPreset::ALL
        .into_iter()
        .map(|preset| json!({"id":preset,"title":preset.title(),"config":preset.config()}))
        .collect();
    let preset = BarPreset::ALL
        .into_iter()
        .find(|preset| preset.config() == current);
    Ok(json!({"config":current,"preset":preset,"presets":presets}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_validates_the_batch_before_writing_and_preserves_typed_values() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let plugin = directory.path().join("plugins/fixture");
        std::fs::create_dir_all(&plugin)?;
        std::fs::write(
            plugin.join("plugin.json"),
            json!({
                "id":"fixture","name":"Fixture","command":["true"],
                "settings":[
                    {"key":"enabled","title":"Enabled","type":"bool","default":false},
                    {"key":"title","title":"Title","type":"string","default":"Default"}
                ]
            })
            .to_string(),
        )?;
        let values = json!({"enabled":true,"title":"Quoted \"text\""});
        let saved = configure(directory.path(), "fixture", &values)?;
        assert_eq!(saved["config"], values);
        let path = plugin.join("config.json");
        let before = std::fs::read(&path)?;
        assert!(
            configure(
                directory.path(),
                "fixture",
                &json!({
                    "enabled":false,"unknown":1
                })
            )
            .is_err()
        );
        assert_eq!(std::fs::read(path)?, before);
        Ok(())
    }
}
