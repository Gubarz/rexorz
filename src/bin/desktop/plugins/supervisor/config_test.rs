use super::{
    CONFIG_DEBOUNCE, HostEffect, PluginRuntimeState, PluginSnapshot, PluginStatus, Supervisor,
    SupervisorCommand, SupervisorHandle,
};
use crate::plugins::{
    api::{self, BlockMount},
    config::{BARS, MANIFEST, PLUGIN_CONFIG},
    protocol::BlockTarget,
};
use anyhow::{Context, Result};
use serde_json::json;
use std::{fs, io::Write, path::Path, sync::Arc, time::Duration};

impl SupervisorHandle {
    async fn wait_for(
        &self,
        condition: impl Fn(&PluginSnapshot) -> bool,
    ) -> Result<Arc<PluginSnapshot>> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = self.store.snapshot();
                if condition(&snapshot) {
                    return Ok(snapshot);
                }
                self.changed.recv().await?;
            }
        })
        .await
        .context("Waiting for the visual plugin snapshot")?
    }

    async fn stop(self) -> Result<()> {
        let _ = self.shutdown.send(());
        tokio::time::timeout(Duration::from_secs(5), self.stopped).await??;
        assert!(self.commands.is_closed());
        Ok(())
    }
}

#[test]
fn skipped_startup_releases_the_shutdown_waiter() {
    let (mut handle, supervisor) = Supervisor::pair();
    drop(supervisor);
    assert!(handle.commands.is_closed());
    assert!(handle.shutdown.send(()).is_err());
    assert_eq!(
        handle.stopped.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    );
}

#[tokio::test]
async fn supervisor_drains_commands_queued_before_startup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (handle, supervisor) = Supervisor::pair();
    handle.commands.send(SupervisorCommand::Reload).await?;
    let worker = tokio::spawn(supervisor.run(dir.path().to_owned()));
    // All slots become available only after the queued command is received.
    let permits = handle.commands.reserve_many(handle.commands.max_capacity());
    drop(tokio::time::timeout(Duration::from_secs(5), permits).await??);
    handle.stop().await?;
    worker.await?;
    Ok(())
}

fn bar(id: &str) -> String {
    json!({"bottom_bar": [{"id": id}]}).to_string()
}

fn shows_bar(snapshot: &PluginSnapshot, id: &str) -> bool {
    snapshot
        .bars
        .bottom_bar
        .first()
        .is_some_and(|bar| bar.id == id)
}

#[tokio::test]
async fn watched_config_reloads_files_and_plugin_directories() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("rexorz");
    let (fixture, supervisor) = Supervisor::pair();
    tokio::spawn(supervisor.run(dir.clone()));
    tokio::time::timeout(Duration::from_secs(5), fixture.changed.recv()).await??;
    assert!(fixture.store.snapshot().watcher_error.is_none());

    let plugin = dir.join("plugins/fixture");
    let starts = root.path().join("starts");
    let manifest = |name| {
        json!({
            "id": "fixture", "name": name,
            "command": ["/bin/sh", "-c",
            r#"printf 'start\n' >> "$1"; read -r hello; printf '%s\n' '{"type":"render","surface_id":"pill","tree":{"type":"pill","text":"ready"}}'; while read -r message; do [ "$message" = '{"type":"shutdown"}' ] && break; done"#,
                "fixture", starts],
            "surfaces": [{"id": "pill", "slot": "bottom_bar"}],
            "settings": [{"key": "label", "title": "Label", "type": "string", "default": "initial"}]
        })
    };
    fs::create_dir_all(&plugin)?;
    fs::write(dir.join(BARS), bar("initial"))?;
    let manifest_path = plugin.join(MANIFEST);
    fs::write(&manifest_path, manifest("Initial").to_string())?;
    fixture
        .wait_for(|snapshot| {
            shows_bar(snapshot, "initial")
                && snapshot
                    .plugins
                    .first()
                    .is_some_and(|plugin| plugin.surfaces.contains_key("pill"))
        })
        .await?;

    let config = plugin.join(PLUGIN_CONFIG);
    fs::write(&config, r#"{"label":"updated"}"#)?;
    fixture
        .wait_for(|snapshot| snapshot.plugins[0].config["label"] == "updated")
        .await?;
    assert_eq!(fs::read_to_string(&starts)?, "start\n");

    fs::write(dir.join(BARS), "{invalid")?;
    let invalid = fixture
        .wait_for(|snapshot| snapshot.bars_error.is_some())
        .await?;
    assert!(shows_bar(&invalid, "initial"));

    let dotfiles = root.path().join("dotfiles");
    fs::create_dir(&dotfiles)?;
    let target = dotfiles.join("layout.json");
    fs::write(&target, bar("linked"))?;
    let replacement = dir.join("bars-link");
    std::os::unix::fs::symlink("../dotfiles/layout.json", &replacement)?;
    fs::rename(replacement, dir.join(BARS))?;
    fixture
        .wait_for(|snapshot| shows_bar(snapshot, "linked") && snapshot.bars_error.is_none())
        .await?;
    fs::write(&target, bar("external-edit"))?;
    fixture
        .wait_for(|snapshot| shows_bar(snapshot, "external-edit"))
        .await?;
    assert_eq!(fs::read_to_string(&starts)?, "start\n");

    fs::write(&manifest_path, manifest("Draft").to_string())?;
    let mut replacement = tempfile::NamedTempFile::new_in(&plugin)?;
    write!(replacement, "{}", manifest("Saved"))?;
    replacement.persist(&manifest_path)?;
    fixture
        .wait_for(|snapshot| {
            snapshot.plugins.first().is_some_and(|plugin| {
                plugin.manifest.name == "Saved" && plugin.surfaces.contains_key("pill")
            })
        })
        .await?;
    tokio::time::sleep(CONFIG_DEBOUNCE * 2).await;
    assert_eq!(fs::read_to_string(&starts)?, "start\nstart\n");

    fs::remove_dir_all(plugin)?;
    let removed = fixture
        .wait_for(|snapshot| snapshot.plugins.is_empty())
        .await?;
    assert!(removed.watcher_error.is_none());
    fixture.stop().await
}

#[tokio::test]
async fn watcher_failure_is_reported_and_reload_all_still_works() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let bars = dir.path().join(BARS);
    let plugins = dir.path().join("plugins");
    fs::write(&plugins, "not a directory")?;
    fs::write(&bars, bar("initial"))?;
    let (fixture, supervisor) = Supervisor::pair();
    tokio::spawn(supervisor.run(dir.path().to_owned()));
    let initial = fixture
        .wait_for(|snapshot| shows_bar(snapshot, "initial"))
        .await?;
    assert!(
        initial
            .watcher_error
            .as_deref()
            .is_some_and(|error| error.contains("plugins is not a directory"))
    );

    fs::write(&bars, bar("manual"))?;
    fixture.commands.send(SupervisorCommand::Reload).await?;
    let manual = fixture
        .wait_for(|snapshot| shows_bar(snapshot, "manual"))
        .await?;
    assert!(manual.watcher_error.is_some());

    fs::remove_file(&plugins)?;
    fs::create_dir(&plugins)?;
    fixture.commands.send(SupervisorCommand::Reload).await?;
    fixture
        .wait_for(|snapshot| snapshot.watcher_error.is_none())
        .await?;
    fs::write(&bars, bar("watched"))?;
    fixture
        .wait_for(|snapshot| shows_bar(snapshot, "watched"))
        .await?;
    fixture.stop().await
}

fn plugin<'a>(snapshot: &'a PluginSnapshot, id: &str) -> Option<&'a PluginRuntimeState> {
    snapshot
        .plugins
        .iter()
        .find(|plugin| plugin.manifest.id == id)
}

#[tokio::test]
async fn manifest_edits_reconcile_only_the_changed_plugin() -> Result<()> {
    let root = tempfile::tempdir()?;
    let script = root.path().join("plugin.py");
    fs::write(
        &script,
        r#"
import json, os, pathlib, sys

log = pathlib.Path(sys.argv[1])
first_start = not log.exists()
with log.open("a") as starts:
    print(os.getpid(), file=starts)
if sys.argv[2] == "steady" and first_start:
    sys.exit(1)

for line in sys.stdin:
    event = json.loads(line)
    if event["type"] == "shutdown":
        break
    if event["type"] == "block_event" and event["kind"] == "mounted":
        target = {key: event[key] for key in ("session_id", "block_id")}
        print(json.dumps({"type":"render", "surface_id":"view", **target,
                          "tree":{"type":"pill", "text":str(os.getpid())}}), flush=True)
    if event["type"] == "ui_event":
        print(json.dumps({"type":"rex_action", "action":"client.tab.goto",
                          "args":event["payload"]}), flush=True)
"#,
    )?;

    let write_manifest = |directory: &Path, id, name, enabled| -> Result<()> {
        fs::create_dir_all(directory)?;
        let starts = directory.join("starts");
        let value = json!({
            "id": id, "name": name, "enabled": enabled,
            "command": ["python3", script, starts, id],
            "surfaces": [{"id": "view", "slot": "block_renderer", "creator": "org.example.fixture"}],
            "permissions": {"rex_actions": ["client.tab.goto"]}
        });
        fs::write(directory.join(MANIFEST), value.to_string())?;
        Ok(())
    };
    let changing = root.path().join("plugins/changing");
    let steady = root.path().join("plugins/steady");
    write_manifest(&changing, "changing", "Initial", true)?;
    write_manifest(&steady, "steady", "Steady", true)?;
    let (fixture, supervisor) = Supervisor::pair();
    tokio::spawn(supervisor.run(root.path().to_owned()));
    let target = |id: &str| BlockTarget {
        session_id: "fixture-session".into(),
        block_id: id.into(),
    };
    fixture.routes.send_modify(|routes| {
        for id in ["changing", "steady", "renamed"] {
            routes.blocks.insert(
                target(id),
                BlockMount {
                    plugin: id.into(),
                    surface: "view".into(),
                    creator: "org.example.fixture".into(),
                    label: id.into(),
                    endpoint: api::Endpoint {
                        socket: root.path().join("server.sock"),
                        read_only: false,
                        session_id: Some("fixture-session".into()),
                    },
                },
            );
        }
    });
    let initial = fixture
        .wait_for(|snapshot| {
            ["changing", "steady"].iter().all(|id| {
                plugin(snapshot, id)
                    .is_some_and(|plugin| plugin.block_surfaces.contains_key(&target(id)))
            })
        })
        .await?;
    let original = plugin(&initial, "steady").unwrap();
    assert_eq!(original.restarts, 1);
    let mounts = &original.block_surfaces[&target("steady")].tree;
    let steady_starts = fs::read_to_string(steady.join("starts"))?;
    let changing_starts = changing.join("starts");
    let send_action = |id: &'static str| {
        fixture.commands.send(SupervisorCommand::UiEvent {
            plugin_id: id.into(),
            surface_id: "view".into(),
            target: Some(target(id)),
            event: "click".into(),
            payload: json!({"id":id}),
        })
    };
    send_action("changing").await?;
    let effect = tokio::time::timeout(Duration::from_secs(3), fixture.effects.recv()).await??;
    assert!(matches!(effect, HostEffect::RexAction { plugin_id, .. } if plugin_id == "changing"));

    write_manifest(&changing, "changing", "Edited", true)?;
    let edited = fixture
        .wait_for(|snapshot| {
            plugin(snapshot, "changing").is_some_and(|plugin| {
                plugin.manifest.name == "Edited"
                    && plugin.block_surfaces.contains_key(&target("changing"))
            })
        })
        .await?;
    let retained = plugin(&edited, "steady").unwrap();
    assert_eq!(retained.restarts, 1);
    assert!(Arc::ptr_eq(
        mounts,
        &retained.block_surfaces[&target("steady")].tree
    ));
    assert_eq!(fs::read_to_string(steady.join("starts"))?, steady_starts);
    assert_eq!(fs::read_to_string(&changing_starts)?.lines().count(), 2);

    write_manifest(&changing, "changing", "Edited", false)?;
    fixture
        .wait_for(|snapshot| {
            plugin(snapshot, "changing").is_some_and(|plugin| {
                plugin.status == PluginStatus::Disabled && plugin.block_surfaces.is_empty()
            })
        })
        .await?;
    send_action("changing").await?;
    send_action("steady").await?;
    let effect = tokio::time::timeout(Duration::from_secs(3), fixture.effects.recv()).await??;
    assert!(matches!(effect, HostEffect::RexAction { plugin_id, .. } if plugin_id == "steady"));

    write_manifest(&changing, "changing", "Enabled", true)?;
    fixture
        .wait_for(|snapshot| {
            plugin(snapshot, "changing")
                .is_some_and(|plugin| plugin.block_surfaces.contains_key(&target("changing")))
        })
        .await?;
    let manifest_path = changing.join(MANIFEST);
    fs::write(&manifest_path, "{invalid")?;
    fixture
        .wait_for(|snapshot| {
            plugin(snapshot, "changing").is_none()
                && snapshot
                    .invalid_plugins
                    .iter()
                    .any(|invalid| invalid.path == manifest_path)
        })
        .await?;
    write_manifest(&changing, "changing", "Repaired", true)?;
    fixture
        .wait_for(|snapshot| {
            snapshot.invalid_plugins.is_empty()
                && plugin(snapshot, "changing")
                    .is_some_and(|plugin| plugin.block_surfaces.contains_key(&target("changing")))
        })
        .await?;

    write_manifest(&changing, "renamed", "Renamed", true)?;
    fixture
        .wait_for(|snapshot| {
            plugin(snapshot, "changing").is_none()
                && plugin(snapshot, "renamed")
                    .is_some_and(|plugin| plugin.block_surfaces.contains_key(&target("renamed")))
        })
        .await?;
    assert_eq!(fs::read_to_string(steady.join("starts"))?, steady_starts);

    let starts_before_reload = fs::read_to_string(&changing_starts)?.lines().count();
    let renamed_before_reload = fixture.store.snapshot().plugins[0].block_surfaces
        [&target("renamed")]
        .tree
        .clone();
    fixture.commands.send(SupervisorCommand::Reload).await?;
    fixture
        .wait_for(|snapshot| {
            plugin(snapshot, "steady").is_some_and(|plugin| {
                plugin.restarts == 0 && plugin.block_surfaces.contains_key(&target("steady"))
            }) && plugin(snapshot, "renamed")
                .and_then(|plugin| plugin.block_surfaces.get(&target("renamed")))
                .is_some_and(|surface| !Arc::ptr_eq(&renamed_before_reload, &surface.tree))
        })
        .await?;
    assert_eq!(
        fs::read_to_string(steady.join("starts"))?.lines().count(),
        3
    );
    assert_eq!(
        fs::read_to_string(&changing_starts)?.lines().count(),
        starts_before_reload + 1
    );
    fs::remove_file(&manifest_path)?;
    fixture
        .wait_for(|snapshot| {
            snapshot.invalid_plugins.is_empty() && plugin(snapshot, "renamed").is_none()
        })
        .await?;
    fixture.stop().await
}
