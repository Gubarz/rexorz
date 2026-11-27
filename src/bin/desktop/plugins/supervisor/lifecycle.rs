use super::super::config::{MANIFEST, discover_manifests};
use super::{
    Fingerprint, PluginManifest, PluginRuntimeState, PluginStatus, RunningPlugin, SharedStore,
    WorkspaceEvents, read_plugin_config, resolve_plugin_config, supervise_plugin,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch};

pub(super) async fn reconcile_plugins(
    store: &SharedStore,
    workspace: &watch::Receiver<WorkspaceEvents>,
    running: &mut HashMap<String, RunningPlugin>,
    previous: Option<&Fingerprint>,
    current: &Fingerprint,
) {
    let candidates: HashMap<_, _> = store
        .snapshot()
        .plugins
        .iter()
        .filter(|plugin| {
            let path = plugin.manifest.root.join(MANIFEST);
            previous.is_some_and(|previous| unchanged_manifest(previous, current, &path))
        })
        .map(|plugin| (plugin.manifest.id.clone(), plugin.manifest.root.clone()))
        .collect();
    let paths = current
        .manifests
        .iter()
        .map(|(path, _)| path.clone())
        .collect();
    let Ok((invalid, retained, order, mut replacements)) = tokio::task::spawn_blocking(move || {
        let discovered = discover_manifests(paths);
        let retained = retained_plugins(&discovered.manifests, &candidates);
        let order: Vec<_> = discovered
            .manifests
            .iter()
            .map(|manifest| manifest.id.clone())
            .collect();
        let replacements: HashMap<_, _> = discovered
            .manifests
            .into_iter()
            .filter(|manifest| !retained.contains(&manifest.id))
            .map(|manifest| (manifest.id.clone(), prepare_plugin(manifest)))
            .collect();
        (discovered.invalid, retained, order, replacements)
    })
    .await
    else {
        return;
    };
    stop_plugins(
        running
            .extract_if(|id, _| !retained.contains(id))
            .map(|(_, plugin)| plugin),
    )
    .await;
    let starting: Vec<_> = order
        .iter()
        .filter_map(|id| replacements.get(id))
        .filter(|plugin| plugin.manifest.enabled)
        .map(|plugin| (plugin.manifest.clone(), plugin.config.clone()))
        .collect();
    store.mutate(|snapshot| {
        snapshot.invalid_plugins = invalid;
        replacements.extend(
            std::mem::take(&mut snapshot.plugins)
                .into_iter()
                .filter(|plugin| retained.contains(&plugin.manifest.id))
                .map(|plugin| (plugin.manifest.id.clone(), plugin)),
        );
        snapshot.plugins = order
            .iter()
            .filter_map(|id| replacements.remove(id))
            .collect();
        true
    });
    for (manifest, initial_config) in starting {
        let id = manifest.id.clone();
        let (inbox, rx) = mpsc::channel(64);
        let (config, config_updates) = watch::channel(initial_config);
        let (shutdown, quit) = oneshot::channel();
        let plugin_store = store.clone();
        let events = workspace.clone();
        let task = tokio::spawn(async move {
            supervise_plugin(manifest, plugin_store, rx, events, config_updates, quit).await;
        });
        running.insert(
            id,
            RunningPlugin {
                inbox,
                config,
                shutdown,
                task,
            },
        );
    }
}

fn unchanged_manifest(previous: &Fingerprint, current: &Fingerprint, path: &Path) -> bool {
    let find = |fingerprint: &Fingerprint| {
        fingerprint
            .manifests
            .binary_search_by(|(source, _)| source.as_path().cmp(path))
            .ok()
            .and_then(|index| fingerprint.manifests[index].1)
    };
    find(previous).is_some_and(|revision| find(current) == Some(revision))
}

fn retained_plugins(
    discovered: &[PluginManifest],
    candidates: &HashMap<String, PathBuf>,
) -> HashSet<String> {
    discovered
        .iter()
        .filter(|manifest| candidates.get(&manifest.id) == Some(&manifest.root))
        .map(|manifest| manifest.id.clone())
        .collect()
}

fn prepare_plugin(manifest: PluginManifest) -> PluginRuntimeState {
    let (overrides, config_error) = match read_plugin_config(&manifest) {
        Ok(overrides) => (overrides, None),
        Err(error) => (Default::default(), Some(format!("{error:#}"))),
    };
    let config = resolve_plugin_config(&manifest, &overrides);
    PluginRuntimeState {
        status: if manifest.enabled {
            PluginStatus::Starting
        } else {
            PluginStatus::Disabled
        },
        manifest,
        config,
        config_error,
        restarts: 0,
        last_error: None,
        stderr_tail: String::new(),
        surfaces: HashMap::new(),
        titles: HashMap::new(),
        block_surfaces: HashMap::new(),
    }
}

pub(super) async fn stop_plugins(plugins: impl IntoIterator<Item = RunningPlugin>) {
    let tasks = plugins.into_iter().map(|plugin| async {
        let _ = plugin.shutdown.send(());
        let mut task = plugin.task;
        if tokio::time::timeout(Duration::from_millis(65), &mut task)
            .await
            .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    });
    futures_util::future::join_all(tasks).await;
}
