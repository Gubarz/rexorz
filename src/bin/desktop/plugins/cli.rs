use super::{
    config::{
        ConfigEdit, discover_plugins, install, installed_manifest, read_plugin_config, remove,
        reset_plugin_config, resolve_plugin_config, set_enabled, update_plugin_config,
        validate_config,
    },
    manifest::config_dir,
};
use anyhow::{Context, Result};
use clap::Subcommand;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub(crate) enum PluginArgs {
    /// List installed visual plugins and invalid manifests.
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// Enable an installed plugin.
    Enable { id: String },
    /// Disable an installed plugin.
    Disable { id: String },
    /// Install a local plugin directory.
    Install {
        source_dir: PathBuf,
        #[arg(long)]
        force: bool,
    },
    /// Remove an installed plugin.
    Remove { id: String },
    /// Read or change an installed plugin's settings.
    Config {
        id: String,
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        operation: Option<ConfigOperation>,
    },
    /// Validate a plugin manifest, plugin directory, or bars.json.
    Validate {
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum ConfigOperation {
    Set {
        key: String,
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    Reset {
        key: Option<String>,
    },
}

pub(crate) fn run(args: PluginArgs) -> Result<()> {
    let directory = match args {
        PluginArgs::Validate { .. } => None,
        _ => Some(config_dir().context("Set XDG_CONFIG_HOME or HOME")?),
    };
    execute(
        args,
        directory.as_deref().unwrap_or_else(|| Path::new(".")),
        &mut std::io::stdout().lock(),
    )
}

fn execute(args: PluginArgs, directory: &Path, out: &mut impl Write) -> Result<()> {
    match args {
        PluginArgs::Ls { json } => list(directory, json, out),
        PluginArgs::Enable { id } => set_enabled(directory, &id, true),
        PluginArgs::Disable { id } => set_enabled(directory, &id, false),
        PluginArgs::Install { source_dir, force } => {
            let id = install(directory, &source_dir, force)?;
            writeln!(out, "Installed {id}")?;
            Ok(())
        }
        PluginArgs::Remove { id } => remove(directory, &id),
        PluginArgs::Config {
            id,
            json,
            operation,
        } => match operation {
            Some(ConfigOperation::Set { key, value }) => {
                update_plugin_config(
                    directory,
                    &id,
                    ConfigEdit::Input {
                        key: &key,
                        raw: &value,
                    },
                )?;
                Ok(())
            }
            Some(ConfigOperation::Reset { key }) => {
                reset_plugin_config(directory, &id, key.as_deref())
            }
            None => {
                let manifest = installed_manifest(directory, &id)?;
                let config = resolve_plugin_config(&manifest, &read_plugin_config(&manifest)?);
                let defaults = resolve_plugin_config(&manifest, &Default::default());
                if json {
                    writeln!(
                        out,
                        "{}",
                        json!({"id": id, "config": config, "defaults": defaults})
                    )?;
                } else {
                    for setting in &manifest.settings {
                        let key = &setting.key;
                        writeln!(out, "{key} = {} (default {})", config[key], defaults[key])?;
                    }
                }
                Ok(())
            }
        },
        PluginArgs::Validate { path, json } => {
            let result = validate_config(&path);
            if json {
                let report = match &result {
                    Ok(kind) => json!({"ok":true,"kind":kind,"path":path}),
                    Err(error) => json!({"ok":false,"path":path,"error":format!("{error:#}")}),
                };
                writeln!(out, "{}", report)?;
            } else if let Ok(kind) = &result {
                writeln!(out, "Valid {kind} configuration at {}", path.display())?;
            }
            result.map(|_| ())
        }
    }
}

fn list(directory: &Path, json_output: bool, out: &mut impl Write) -> Result<()> {
    let discovery = discover_plugins(directory);
    if json_output {
        let plugins: Vec<Value> = discovery.manifests.iter().map(|manifest| json!({
            "id":manifest.id, "name":manifest.name, "version":manifest.version, "enabled":manifest.enabled,
            "slots":manifest.surfaces.iter().map(|surface| surface.slot).collect::<Vec<_>>(),
            "path":manifest.root.join(super::config::MANIFEST),
        })).collect();
        writeln!(
            out,
            "{}",
            json!({"plugins":plugins,"invalid":discovery.invalid})
        )?;
    } else {
        for manifest in discovery.manifests {
            let slots = manifest
                .surfaces
                .iter()
                .map(|surface| surface.slot.as_str())
                .collect::<Vec<_>>();
            writeln!(
                out,
                "{}\t{}\t{}\t{}\t{}\t{}",
                manifest.id,
                manifest.name,
                manifest.version,
                if manifest.enabled {
                    "enabled"
                } else {
                    "disabled"
                },
                slots.join(","),
                manifest.root.join(super::config::MANIFEST).display()
            )?;
        }
        for invalid in discovery.invalid {
            writeln!(
                out,
                "{}\tinvalid\t{}",
                invalid.path.display(),
                invalid.error
            )?;
        }
    }
    Ok(())
}
