use super::super::config::{BARS, MANIFEST, PLUGIN_CONFIG, plugin_directories};
use anyhow::{Context, Result, ensure};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::watch;

pub(super) struct ConfigWatch {
    registered: Option<(Arc<WatchPaths>, RecommendedWatcher)>,
    changed: watch::Sender<()>,
    errors: watch::Sender<String>,
}

impl ConfigWatch {
    pub(super) fn new(changed: watch::Sender<()>, errors: watch::Sender<String>) -> Self {
        Self {
            registered: None,
            changed,
            errors,
        }
    }

    pub(super) async fn refresh(&mut self, dir: &Path, retry: bool) -> Result<bool> {
        let dir = dir.to_owned();
        let previous = self.registered.as_ref().map(|(paths, _)| paths.clone());
        let changed = self.changed.clone();
        let errors = self.errors.clone();
        let replacement = tokio::task::spawn_blocking(move || -> Result<_> {
            let paths = Arc::new(WatchPaths::read(&dir)?);
            if !retry && previous.as_ref() == Some(&paths) {
                return Ok(None);
            }
            let watched = paths.clone();
            let mut watcher =
                notify::recommended_watcher(move |event: notify::Result<Event>| match event {
                    Ok(event) if watched.affects_config(&event) => {
                        changed.send_replace(());
                    }
                    Err(error) => {
                        errors.send_replace(error.to_string());
                    }
                    _ => {}
                })?;
            for directory in paths.directories.keys() {
                watcher
                    .watch(directory, RecursiveMode::NonRecursive)
                    .with_context(|| format!("Watching {}", directory.display()))?;
            }
            Ok(Some((paths, watcher)))
        })
        .await??;
        if let Some(replacement) = replacement {
            self.registered = Some(replacement);
            return Ok(true);
        }
        Ok(false)
    }
}

#[derive(PartialEq, Eq)]
struct WatchPaths {
    directories: HashMap<PathBuf, (u64, u64)>,
    paths: HashSet<PathBuf>,
    plugins: PathBuf,
}

impl WatchPaths {
    fn read(dir: &Path) -> Result<Self> {
        let mut watched = Self {
            directories: HashMap::new(),
            paths: HashSet::new(),
            plugins: PathBuf::new(),
        };
        let dir = watched.track_entry(&std::path::absolute(dir)?)?;
        let dir = watched.add_directory(&dir)?;
        let plugins = watched.track_entry(&dir.join("plugins"))?;
        let plugins = watched.add_directory(&plugins)?;
        watched.plugins = plugins.clone();

        let mut bars = dir.join(BARS);
        for _ in 0..40 {
            let parent = bars.parent().context("Missing bars directory")?;
            if parent.file_name().is_some() {
                watched.track_entry(parent)?;
            }
            bars = watched.track_entry(&bars)?;
            let Ok(target) = fs::read_link(&bars) else {
                break;
            };
            bars.set_file_name(target);
        }

        match plugin_directories(&plugins) {
            Ok(directories) => {
                for directory in directories {
                    let directory = watched.add_directory(&directory)?;
                    watched.paths.insert(directory.join(MANIFEST));
                    watched.paths.insert(directory.join(PLUGIN_CONFIG));
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("Reading {}", plugins.display()));
            }
        }
        Ok(watched)
    }

    fn track_entry(&mut self, path: &Path) -> Result<PathBuf> {
        let parent = path.parent().context("Missing configuration directory")?;
        let name = path
            .file_name()
            .context("Missing configuration entry name")?;
        let entry = self.add_directory(parent)?.join(name);
        self.paths.insert(entry.clone());
        Ok(entry)
    }

    fn add_directory(&mut self, directory: &Path) -> Result<PathBuf> {
        match directory.canonicalize() {
            Ok(path) => {
                let metadata = fs::metadata(&path)?;
                ensure!(metadata.is_dir(), "{} is not a directory", path.display());
                self.paths.insert(path.clone());
                #[cfg(unix)]
                let identity = {
                    use std::os::unix::fs::MetadataExt;
                    (metadata.dev(), metadata.ino())
                };
                #[cfg(windows)]
                let identity = {
                    use std::os::windows::fs::MetadataExt;
                    (metadata.creation_time(), metadata.last_write_time())
                };
                self.directories.insert(path.clone(), identity);
                Ok(path)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => self.track_entry(directory),
            Err(error) => Err(error).with_context(|| format!("Reading {}", directory.display())),
        }
    }

    fn affects_config(&self, event: &Event) -> bool {
        event.need_rescan()
            || !event.kind.is_access()
                && event.paths.iter().any(|path| {
                    self.paths.contains(path)
                        || path.parent() == Some(self.plugins.as_path())
                            && path
                                .file_name()
                                .is_some_and(|name| !name.to_string_lossy().starts_with('.'))
                })
    }
}
