#![cfg(feature = "desktop")]

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::symlink, path::Path, process::Command};

fn plugin(config: &Path, args: &[&str]) -> Result<(bool, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_rexorz"))
        .env("XDG_CONFIG_HOME", config)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .arg("plugin")
        .args(args)
        .output()
        .context("run plugin CLI")?;
    Ok((output.status.success(), String::from_utf8(output.stdout)?))
}

fn json_output(config: &Path, args: &[&str], expected_success: bool) -> Result<Value> {
    let (success, report) = plugin(config, args)?;
    assert_eq!(success, expected_success, "{args:?}: {report}");
    serde_json::from_str(&report).context("read CLI JSON")
}

#[test]
fn validates_merges_preserves_and_resets_plugin_settings() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let config = fixture.path().join("config");
    let source = fixture.path().join("source");
    fs::create_dir(&source)?;
    let mut manifest = json!({
        "id": "settings", "name": "Settings Fixture", "command": ["true"],
        "settings": [
            {"key":"enabled","title":"Enabled","type":"bool","default":true},
            {"key":"interval","title":"Interval","type":"integer","default":0,"min":-2,"max":10},
            {"key":"title","title":"Title","type":"string","default":"Default"},
            {"key":"format","title":"Format","type":"choice","default":"long","options":["short","long"]},
        ],
    });
    let source_arg = source.to_str().context("UTF-8 path")?;
    let valid = manifest["settings"].clone();
    for (index, key, value) in [
        (0, "key", json!("has spaces")),
        (1, "key", json!("enabled")),
        (1, "min", json!(1)),
        (2, "title", json!(" ")),
        (3, "default", json!("missing")),
        (3, "options", json!(["long", "long"])),
    ] {
        manifest["settings"] = valid.clone();
        manifest["settings"][index][key] = value;
        fs::write(source.join("plugin.json"), manifest.to_string())?;
        assert!(!plugin(&config, &["validate", source_arg])?.0);
    }
    manifest["settings"] = valid;
    fs::write(source.join("plugin.json"), manifest.to_string())?;
    assert!(plugin(&config, &["install", source_arg])?.0);
    let show = || json_output(&config, &["config", "settings", "--json"], true);
    let defaults = json!({"enabled": true, "interval": 0, "title": "Default", "format": "long"});
    assert_eq!(show()?["config"], defaults);
    assert_eq!(show()?["defaults"], defaults);
    for (key, value) in [
        ("enabled", "false"),
        ("interval", "-1"),
        ("title", "new value"),
        ("format", "short"),
    ] {
        assert!(plugin(&config, &["config", "settings", "set", key, value])?.0);
    }
    for (key, value) in [
        ("enabled", "0"),
        ("interval", "11"),
        ("format", "other"),
        ("missing", "value"),
    ] {
        assert!(!plugin(&config, &["config", "settings", "set", key, value])?.0);
    }
    let overrides =
        json!({"enabled": false, "interval": -1, "title": "new value", "format": "short"});
    let installed = config.join("rexorz/plugins/settings/config.json");
    fs::write(source.join("config.json"), r#"{"interval":3}"#)?;
    assert!(plugin(&config, &["install", source_arg, "--force"])?.0);
    assert_eq!(show()?["config"], overrides);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&installed)?)?,
        overrides
    );
    assert!(plugin(&config, &["config", "settings", "reset", "interval"])?.0);
    assert_eq!(show()?["config"]["interval"], 0);
    assert_eq!(show()?["config"]["title"], "new value");
    assert!(plugin(&config, &["config", "settings", "reset"])?.0);
    assert!(!installed.exists());
    assert_eq!(show()?["config"], defaults);
    let outside = fixture.path().join("outside.json");
    fs::write(&outside, r#"{"title":"private"}"#)?;
    symlink(&outside, &installed)?;
    assert!(!plugin(&config, &["config", "settings", "set", "title", "changed"])?.0);
    assert!(plugin(&config, &["install", source_arg, "--force"])?.0);
    assert_eq!(fs::read_to_string(outside)?, r#"{"title":"private"}"#);
    assert_eq!(show()?["config"]["interval"], 3);
    Ok(())
}

#[test]
fn manages_plugins_and_reports_invalid_config_without_a_display() -> Result<()> {
    let fixture = tempfile::tempdir().expect("create fixture");
    let config = fixture.path().join("config");
    let source = fixture.path().join("source");
    fs::create_dir(&source).expect("create source");
    let manifest_path = source.join("plugin.json");
    let mut manifest = json!({
        "id":"example", "name":"Example", "version":"1.2.3", "command":["./example"],
        "surfaces":[{"id":"label","slot":"bottom_bar"}],
        "future_field": {"must_keep":[2, "value"]},
    });
    fs::write(&manifest_path, manifest.to_string()).expect("write source");
    fs::write(source.join("example"), "original").expect("write entrypoint");
    let source_arg = source.to_str().expect("UTF-8 path");
    assert_eq!(
        json_output(&config, &["validate", source_arg, "--json"], true)?["kind"],
        "plugin"
    );
    assert!(plugin(&config, &["install", source_arg])?.0);
    assert!(!plugin(&config, &["install", source_arg])?.0);

    let installed = config.join("rexorz/plugins/example");
    let invalid = config.join("rexorz/plugins/broken");
    fs::create_dir(&invalid).expect("create invalid plugin");
    fs::write(invalid.join("plugin.json"), "{bad").expect("write invalid manifest");

    let list = json_output(&config, &["ls", "--json"], true)?;
    assert_eq!(
        list["plugins"][0],
        json!({
            "id":"example", "name":"Example", "version":"1.2.3", "enabled":true,
            "slots":["bottom_bar"], "path":installed.join("plugin.json")
        })
    );
    assert_eq!(
        list["invalid"][0]["path"],
        json!(invalid.join("plugin.json"))
    );
    assert!(list["invalid"][0]["error"].is_string());
    assert_eq!(
        json_output(
            &config,
            &["validate", invalid.to_str().expect("UTF-8 path"), "--json"],
            false,
        )?["ok"],
        false
    );
    for (command, enabled) in [("disable", false), ("enable", true)] {
        assert!(plugin(&config, &[command, "example"])?.0);
        manifest["enabled"] = enabled.into();
        let saved: Value = serde_json::from_slice(
            &fs::read(installed.join("plugin.json")).expect("read installed manifest"),
        )
        .expect("parse manifest");
        assert_eq!(saved, manifest);
    }

    fs::write(source.join("example"), "replacement").expect("change entrypoint");
    assert!(plugin(&config, &["install", source_arg, "--force"])?.0);
    assert_eq!(
        fs::read_to_string(installed.join("example")).expect("read installed file"),
        "replacement"
    );
    assert!(!plugin(&config, &["remove", "../example"])?.0);
    assert!(plugin(&config, &["remove", "example"])?.0);
    assert!(!installed.exists());
    assert!(plugin(&config, &["remove", "broken"])?.0);
    assert!(!invalid.exists());

    let bars = fixture.path().join("bars.json");
    let bars_arg = bars.to_str().expect("UTF-8 path");
    fs::write(
        &bars,
        r#"{"bottom_bar":[{"id":"status","left":["cwd_short"]}]}"#,
    )
    .expect("write bars");
    assert_eq!(
        json_output(&config, &["validate", bars_arg, "--json"], true)?["kind"],
        "bars"
    );
    fs::write(
        &bars,
        r#"{"bottom_bar":[{"id":"status","left":["not_a_widget"]}]}"#,
    )
    .expect("write invalid bars");
    assert_eq!(
        json_output(&config, &["validate", bars_arg, "--json"], false)?["ok"],
        false
    );
    Ok(())
}

#[test]
fn rejects_escaping_symlinks_and_invalid_ids_before_installing() -> Result<()> {
    let fixture = tempfile::tempdir().expect("create fixture");
    let source = fixture.path().join("source");
    let config = fixture.path().join("config");
    let installed = config.join("rexorz/plugins/example");
    fs::create_dir(&source).expect("create source");
    let target = fixture.path().join("outside");
    fs::write(&target, "outside").expect("write outside file");
    let path = source.join("plugin.json");
    let mut manifest = json!({"id":"../escape", "name":"Example", "command":["true"]});
    fs::write(&path, manifest.to_string()).expect("write invalid manifest");
    let source_arg = source.to_str().expect("UTF-8 path");
    assert!(!plugin(&config, &["install", source_arg])?.0);
    symlink(&target, source.join("escape")).expect("create symlink");
    manifest["id"] = "example".into();
    fs::write(&path, manifest.to_string()).expect("write manifest");
    assert!(!plugin(&config, &["install", source_arg])?.0);
    assert!(!installed.exists());
    fs::remove_file(source.join("escape")).expect("remove escaping symlink");
    assert!(plugin(&config, &["install", source_arg])?.0);
    symlink(&target, source.join("escape")).expect("create symlink");
    assert!(!plugin(&config, &["install", source_arg, "--force"])?.0);
    assert!(installed.is_dir());
    assert!(!installed.join("escape").exists());
    Ok(())
}

#[test]
fn install_rejects_in_tree_symlinks_and_preserves_a_source_inside_its_destination() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let config = fixture.path();
    let installed = config.join("rexorz/plugins/example");
    let source = installed.join("sub");
    let manifest = r#"{"id":"example","name":"Example","command":["true"]}"#;
    fs::create_dir_all(&source)?;
    fs::write(installed.join("plugin.json"), manifest)?;
    fs::write(source.join("plugin.json"), manifest)?;
    fs::write(source.join("keep"), "unique source")?;
    assert!(!plugin(config, &["install", source.to_str().unwrap(), "--force"])?.0);
    assert_eq!(fs::read_to_string(source.join("keep"))?, "unique source");

    let external = config.join("external");
    fs::create_dir_all(external.join("assets"))?;
    fs::write(external.join("plugin.json"), manifest)?;
    symlink("assets", external.join("alias"))?;
    assert!(!plugin(config, &["install", external.to_str().unwrap(), "--force"])?.0);
    assert_eq!(fs::read_to_string(source.join("keep"))?, "unique source");
    Ok(())
}

#[test]
fn plugin_subcommand_conflicts_with_desktop_launch_flags() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    for name in ["plugin", "ls"] {
        fs::create_dir(fixture.path().join(name))?;
    }
    for flag in [
        &["--socket", "/tmp/rex.sock"][..],
        &["--ssh", "example"],
        &["--endpoint", "example"],
        &["--session", "example"],
        &["--block", "example"],
        &["--read-only"],
        &["--toggle-visibility"],
        &["--quick-terminal"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rexorz"))
            .current_dir(fixture.path())
            .args(flag)
            .args(["plugin", "ls"])
            .output()?;
        assert_eq!(output.status.code(), Some(2), "{flag:?}: {output:?}");
    }
    Ok(())
}
