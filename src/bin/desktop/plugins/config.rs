use super::manifest::{BarSpec, BarsConfig, PluginManifest, SettingKind, valid_id};
use anyhow::{Context, Result, bail, ensure};
#[cfg(unix)]
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, openat, statat};
use serde::Serialize;
use serde_json::{Map, Value};
#[cfg(unix)]
use std::os::{
    fd::{AsFd, BorrowedFd},
    unix::ffi::OsStrExt,
};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

pub(super) const MANIFEST: &str = "plugin.json";
pub(crate) const BARS: &str = "bars.json";
pub(super) const PLUGIN_CONFIG: &str = "config.json";
const MAX_CONFIG_BYTES: u64 = 64 * 1024;
#[cfg(unix)]
const MAX_PLUGIN_ENTRIES: usize = 1_000;
#[cfg(unix)]
const MAX_PLUGIN_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) struct Discovery {
    pub(crate) manifests: Vec<PluginManifest>,
    pub(crate) invalid: Vec<InvalidPlugin>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct InvalidPlugin {
    pub(crate) path: PathBuf,
    pub(crate) error: String,
}

pub(super) fn plugin_directories(plugins: &Path) -> io::Result<Vec<PathBuf>> {
    Ok(fs::read_dir(plugins)?
        .flatten()
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            (kind.is_dir() && !entry.file_name().to_string_lossy().starts_with('.'))
                .then(|| entry.path())
        })
        .collect())
}

fn plugin_manifest_paths(config: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = plugin_directories(&config.join("plugins"))
        .unwrap_or_default()
        .into_iter()
        .map(|directory| directory.join(MANIFEST))
        .filter(|path| path.symlink_metadata().is_ok())
        .collect();
    paths.sort_unstable();
    paths
}

pub(crate) fn discover_plugins(config: &Path) -> Discovery {
    discover_manifests(plugin_manifest_paths(config))
}

pub(super) fn discover_manifests(paths: Vec<PathBuf>) -> Discovery {
    let mut result = Discovery {
        manifests: Vec::new(),
        invalid: Vec::new(),
    };
    let mut ids = HashSet::new();
    for path in paths {
        match load_installed(&path) {
            Ok(manifest) if ids.insert(manifest.id.clone()) => result.manifests.push(manifest),
            Ok(manifest) => result.invalid.push(InvalidPlugin {
                path,
                error: format!("Duplicate plugin ID {}", manifest.id),
            }),
            Err(error) => result.invalid.push(InvalidPlugin {
                path,
                error: format!("{error:#}"),
            }),
        }
    }
    result
}

fn load_installed(path: &Path) -> Result<PluginManifest> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "Installed manifest must be a regular file"
    );
    PluginManifest::load(path)
}

type Revision = (u64, Option<SystemTime>, u64, i64, i64);

#[derive(PartialEq, Eq)]
pub(super) struct Fingerprint {
    pub(super) bars: Option<Revision>,
    pub(super) manifests: Vec<(PathBuf, Option<Revision>)>,
    pub(super) configs: Vec<Option<Revision>>,
}

impl Fingerprint {
    pub(super) fn read(config: &Path) -> Self {
        let paths = plugin_manifest_paths(config);
        let configs = paths
            .iter()
            .map(|path| {
                path.with_file_name(PLUGIN_CONFIG)
                    .symlink_metadata()
                    .ok()
                    .as_ref()
                    .map(revision)
            })
            .collect();
        Self {
            bars: fs::metadata(config.join(BARS)).ok().as_ref().map(revision),
            manifests: paths
                .into_iter()
                .map(|path| {
                    let entry = path.symlink_metadata().ok().as_ref().map(revision);
                    (path, entry)
                })
                .collect(),
            configs,
        }
    }
}

#[cfg(unix)]
fn revision(metadata: &Metadata) -> Revision {
    use std::os::unix::fs::MetadataExt;
    (
        metadata.len(),
        metadata.modified().ok(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    )
}

#[cfg(windows)]
fn revision(metadata: &Metadata) -> Revision {
    use std::os::windows::fs::MetadataExt;
    (
        metadata.len(),
        metadata.modified().ok(),
        metadata.creation_time(),
        metadata.last_write_time() as i64,
        i64::from(metadata.file_attributes()),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BarPreset {
    Default,
    Status,
    Compact,
}

impl BarPreset {
    pub(crate) const ALL: [Self; 3] = [Self::Default, Self::Status, Self::Compact];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Status => "Status Bar (Bottom)",
            Self::Compact => "Compact Workspace",
        }
    }

    pub(crate) fn matching(config: &BarsConfig) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.config() == *config)
    }

    pub(crate) fn config(self) -> BarsConfig {
        if self == Self::Default {
            return BarsConfig::default();
        }
        let compact = self == Self::Compact;
        let status = ["activity_summary", "ports_pill", "clock"];
        let top_bar = compact
            .then(|| {
                bar(
                    "workspace",
                    30.,
                    &[
                        "sidebar_toggle",
                        "palette_button",
                        "session_name",
                        "tabs_compact",
                    ],
                    &["window_controls"],
                )
            })
            .into_iter()
            .collect();
        let bottom_bar = vec![bar(
            "status",
            26.,
            if compact {
                &["mode_badge", "cwd_short"]
            } else {
                &["mode_badge", "host_pill", "cwd_short"]
            },
            &status,
        )];
        BarsConfig {
            hide_default_toolbar: compact,
            top_bar,
            bottom_bar,
        }
    }
}

fn bar(id: &str, height: f32, left: &[&str], right: &[&str]) -> BarSpec {
    BarSpec {
        id: id.into(),
        height,
        left: left.iter().map(|name| (*name).to_owned()).collect(),
        right: right.iter().map(|name| (*name).to_owned()).collect(),
        center: Vec::new(),
    }
}

pub(crate) fn read_bars(config: &Path) -> Result<BarsConfig> {
    let path = config.join(BARS);
    match fs::read_to_string(&path) {
        Ok(raw) => BarsConfig::parse(&raw).context("Invalid bars.json"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BarsConfig::default()),
        Err(error) => Err(error).with_context(|| format!("Reading {}", path.display())),
    }
}

pub(crate) fn write_bars(config: &Path, bars: &BarsConfig) -> Result<()> {
    write_json(&config.join(BARS), bars)
}

fn lock_plugin_writes(plugins: &Path) -> Result<File> {
    fs::create_dir_all(plugins)?;
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(plugins.join(".write-lock"))?;
    file.lock()?;
    Ok(file)
}

pub(crate) fn set_enabled(config: &Path, id: &str, enabled: bool) -> Result<()> {
    let _lock = lock_plugin_writes(&config.join("plugins"))?;
    let dir = installed_path(config, id)?;
    let path = dir.join(MANIFEST);
    let mut value = serde_json::from_slice::<Value>(&fs::read(&path)?)?;
    let object = value
        .as_object_mut()
        .context("Plugin manifest must be an object")?;
    if object.get("enabled").and_then(Value::as_bool) != Some(enabled) {
        object.insert("enabled".into(), enabled.into());
        write_json(&path, &value)?;
    }
    Ok(())
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path
        .parent()
        .context("Configuration path has no directory")?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temporary, value)?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

fn installed_path(config: &Path, id: &str) -> Result<PathBuf> {
    Ok(installed_manifest(config, id)?.root)
}

pub(crate) fn installed_manifest(config: &Path, id: &str) -> Result<PluginManifest> {
    ensure!(valid_id(id), "Invalid plugin ID {id}");
    discover_plugins(config)
        .manifests
        .into_iter()
        .find(|manifest| manifest.id == id)
        .with_context(|| format!("No installed plugin named {id}"))
}

#[cfg(unix)]
fn open_config(path: &Path) -> Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    match openat(CWD, path, flags, Mode::empty()) {
        Ok(fd) => {
            let file = File::from(fd);
            ensure!(file.metadata()?.is_file(), "Config must be a regular file");
            Ok(Some(file))
        }
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Opening {}", path.display())),
    }
}

#[cfg(windows)]
fn open_config(path: &Path) -> Result<Option<File>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    match File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => {
            let meta = file.metadata()?;
            ensure!(
                meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "Config must be a regular file"
            );
            Ok(Some(file))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Opening {}", path.display())),
    }
}

pub(crate) fn read_plugin_config(manifest: &PluginManifest) -> Result<Map<String, Value>> {
    let path = manifest.root.join(PLUGIN_CONFIG);
    let Some(file) = open_config(&path)? else {
        return Ok(Map::new());
    };
    let mut raw = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut raw)?;
    ensure!(
        raw.len() as u64 <= MAX_CONFIG_BYTES,
        "Config exceeds 64 KiB"
    );
    serde_json::from_slice(&raw).with_context(|| format!("Reading {}", path.display()))
}

pub(crate) fn resolve_plugin_config(
    manifest: &PluginManifest,
    overrides: &Map<String, Value>,
) -> Value {
    Value::Object(
        manifest
            .settings
            .iter()
            .map(|setting| {
                let value = overrides
                    .get(&setting.key)
                    .filter(|value| setting.kind.accepts(value))
                    .cloned()
                    .unwrap_or_else(|| setting.kind.default_value());
                (setting.key.clone(), value)
            })
            .collect(),
    )
}

#[derive(Clone, Copy)]
pub(crate) enum ConfigEdit<'a> {
    Values(&'a Map<String, Value>),
    Input { key: &'a str, raw: &'a str },
    Step { key: &'a str, increase: bool },
}

pub(crate) fn update_plugin_config(
    config: &Path,
    id: &str,
    edit: ConfigEdit<'_>,
) -> Result<PluginManifest> {
    let _lock = lock_plugin_writes(&config.join("plugins"))?;
    let manifest = installed_manifest(config, id)?;
    if matches!(&edit, ConfigEdit::Values(values) if values.is_empty()) {
        return Ok(manifest);
    }
    let kind = |key: &str| {
        manifest
            .settings
            .iter()
            .find(|setting| setting.key == key)
            .map(|setting| &setting.kind)
            .with_context(|| format!("Unknown setting '{key}' for {id}"))
    };
    let mut overrides = read_plugin_config(&manifest)?;
    let mut changed = false;
    let mut assign = |key: &str, value: &Value, overrides: &mut Map<String, Value>| {
        if overrides.get(key) != Some(value) {
            overrides.insert(key.to_owned(), value.clone());
            changed = true;
        }
    };

    match edit {
        ConfigEdit::Values(values) => {
            for (key, value) in values {
                ensure!(kind(key)?.accepts(value), "Invalid value for '{key}'");
                assign(key, value, &mut overrides);
            }
        }
        ConfigEdit::Input { key, raw } => {
            let value = kind(key)?
                .parse(raw)
                .with_context(|| format!("Invalid value for '{key}'"))?;
            assign(key, &value, &mut overrides);
        }
        ConfigEdit::Step { key, increase } => {
            let kind = kind(key)?;
            let SettingKind::Integer { min, max, default } = kind else {
                bail!("Invalid value for '{key}': Expected an integer setting");
            };
            let number = overrides
                .get(key)
                .filter(|value| kind.accepts(value))
                .and_then(Value::as_i64)
                .unwrap_or(*default);
            let delta = if increase { 1 } else { -1 };
            let value = number.saturating_add(delta).clamp(*min, *max).into();
            assign(key, &value, &mut overrides);
        }
    }
    if changed {
        ensure!(
            (serde_json::to_vec_pretty(&overrides)?.len() as u64) < MAX_CONFIG_BYTES,
            "Config exceeds 64 KiB",
        );
        write_json(&manifest.root.join(PLUGIN_CONFIG), &overrides)?;
    }
    Ok(manifest)
}

pub(super) fn reset_plugin_config(config: &Path, id: &str, key: Option<&str>) -> Result<()> {
    let _lock = lock_plugin_writes(&config.join("plugins"))?;
    let manifest = installed_manifest(config, id)?;
    let path = manifest.root.join(PLUGIN_CONFIG);
    if let Some(key) = key {
        ensure!(
            manifest.settings.iter().any(|setting| setting.key == key),
            "Unknown setting '{key}' for {id}"
        );
        let mut overrides = read_plugin_config(&manifest)?;
        if overrides.remove(key).is_some() {
            write_json(&path, &overrides)?;
        }
    } else {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub(super) fn remove(config: &Path, id: &str) -> Result<()> {
    ensure!(valid_id(id), "Invalid plugin ID {id}");
    let plugins = config.join("plugins");
    let _lock = lock_plugin_writes(&plugins)?;
    let direct = plugins.join(id);
    let path = match installed_path(config, id) {
        Ok(path) => path,
        Err(_)
            if direct.symlink_metadata().is_ok()
                && load_installed(&direct.join(MANIFEST)).is_err() =>
        {
            direct
        }
        Err(error) => return Err(error),
    };
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "Installed plugin must be a directory"
    );
    fs::remove_dir_all(path)?;
    Ok(())
}

#[cfg(unix)]
pub(crate) fn install(config: &Path, source: &Path, force: bool) -> Result<String> {
    ensure!(
        source.symlink_metadata()?.is_dir(),
        "Plugin source must be a directory, and symlinks are unsupported"
    );
    let source = source.canonicalize().context("Finding plugin source")?;
    let plugins = config.join("plugins");
    let _lock = lock_plugin_writes(&plugins)?;
    let plugins = plugins.canonicalize()?;
    ensure!(
        !plugins.starts_with(&source),
        "Plugin source may not contain its install directory"
    );
    let staged = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(&plugins)?;
    let payload = staged.path().join("payload");
    let mut budget = CopyBudget {
        entries: MAX_PLUGIN_ENTRIES,
        bytes: MAX_PLUGIN_BYTES,
    };
    copy_plugin(CWD, &source, &payload, &mut budget)?;
    let manifest = load_installed(&payload.join(MANIFEST))?;
    let destination = plugins.join(&manifest.id);
    ensure!(
        !source.starts_with(&destination),
        "Plugin source may not be inside its destination"
    );
    if let Ok(existing) = installed_path(config, &manifest.id) {
        ensure!(
            existing.file_name() == destination.file_name(),
            "Plugin {} is already installed at {}; remove it before installing",
            manifest.id,
            existing.display()
        );
    }
    let existing = match destination.symlink_metadata() {
        Ok(metadata) => {
            ensure!(
                force,
                "Plugin {} already exists. Use --force to replace it",
                manifest.id
            );
            ensure!(metadata.is_dir(), "Plugin destination must be a directory");
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    let mode = if existing {
        let user_config = destination.join(PLUGIN_CONFIG);
        if user_config
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_file())
        {
            let staged_config = payload.join(PLUGIN_CONFIG);
            match fs::remove_file(&staged_config) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            copy_plugin(
                CWD,
                &user_config,
                &staged_config,
                &mut CopyBudget {
                    entries: 1,
                    bytes: MAX_PLUGIN_BYTES,
                },
            )?;
        }
        rustix::fs::RenameFlags::EXCHANGE
    } else {
        rustix::fs::RenameFlags::NOREPLACE
    };
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        &payload,
        rustix::fs::CWD,
        &destination,
        mode,
    )
    .context("Publishing plugin directory")?;
    Ok(manifest.id)
}

#[cfg(unix)]
struct CopyBudget {
    entries: usize,
    bytes: u64,
}

#[cfg(unix)]
fn copy_plugin(
    parent: BorrowedFd<'_>,
    source: &Path,
    destination: &Path,
    budget: &mut CopyBudget,
) -> Result<()> {
    ensure!(
        budget.entries > 0,
        "Plugin source exceeds {MAX_PLUGIN_ENTRIES} files and directories"
    );
    budget.entries -= 1;
    let kind = FileType::from_raw_mode(statat(parent, source, AtFlags::SYMLINK_NOFOLLOW)?.st_mode);
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let flags = match kind {
        FileType::RegularFile => flags,
        FileType::Directory => flags | OFlags::DIRECTORY,
        _ => bail!("Unsupported plugin source entry {}", source.display()),
    };
    let input = File::from(openat(parent, source, flags, Mode::empty())?);
    let metadata = input.metadata()?;
    if metadata.is_file() {
        ensure!(
            metadata.len() <= budget.bytes,
            "Plugin source exceeds 64 MiB"
        );
        let mut output = File::create_new(destination)?;
        let copied = io::copy(&mut input.take(budget.bytes + 1), &mut output)?;
        ensure!(copied <= budget.bytes, "Plugin source exceeds 64 MiB");
        budget.bytes -= copied;
        output.set_permissions(metadata.permissions())?;
    } else if metadata.is_dir() {
        fs::create_dir(destination)?;
        for entry in Dir::read_from(&input)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if matches!(name, b"." | b"..") {
                continue;
            }
            let name = Path::new(OsStr::from_bytes(name));
            copy_plugin(input.as_fd(), name, &destination.join(name), budget)?;
        }
    } else {
        bail!("Unsupported plugin source entry {}", source.display());
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn install(_: &Path, _: &Path, _: bool) -> Result<String> {
    bail!("Plugin installation is unavailable on Windows")
}

pub(super) fn validate_config(path: &Path) -> Result<&'static str> {
    if !path.is_dir()
        && path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| {
                name == BARS || (name.starts_with("bars.") && name.ends_with(".json"))
            })
    {
        BarsConfig::parse(&fs::read_to_string(path)?)?;
        Ok("bars")
    } else {
        let path = if path.is_dir() {
            path.join(MANIFEST)
        } else {
            path.to_owned()
        };
        PluginManifest::load(&path)?;
        Ok("plugin")
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_tracks_additions_replacements_and_removals() {
        let directory = tempfile::tempdir().expect("create fixture");
        let directory = directory.path();
        let original = Fingerprint::read(directory);
        let bars = directory.join(BARS);
        write_json(&bars, &serde_json::json!({"hide_default_toolbar":false})).expect("write bars");
        let with_bars = Fingerprint::read(directory);
        assert!(original != with_bars);
        assert!(with_bars == Fingerprint::read(directory));
        write_json(&bars, &serde_json::json!({"hide_default_toolbar":false}))
            .expect("replace bars");
        let replaced_bars = Fingerprint::read(directory);
        assert!(with_bars != replaced_bars);
        let manifest = directory.join("plugins/example").join(MANIFEST);
        write_json(&manifest, &serde_json::json!({})).expect("install manifest");
        assert!(replaced_bars != Fingerprint::read(directory));
        fs::remove_file(manifest).expect("remove manifest");
        assert!(replaced_bars == Fingerprint::read(directory));
        fs::remove_file(bars).expect("remove bars");
        assert!(original == Fingerprint::read(directory));
    }

    #[test]
    fn fingerprint_follows_bar_symlink_edits_without_manifest_changes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let target = directory.path().join("dotfile.json");
        fs::write(&target, "{}")?;
        std::os::unix::fs::symlink(&target, directory.path().join(BARS))?;
        let before = Fingerprint::read(directory.path());
        fs::write(target, r#"{"hide_default_toolbar":true}"#)?;
        let after = Fingerprint::read(directory.path());
        assert_ne!(before.bars, after.bars);
        assert_eq!(before.manifests, after.manifests);
        Ok(())
    }

    #[test]
    fn copy_budget_counts_entries_and_copied_bytes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("source");
        fs::create_dir(&source)?;
        fs::write(source.join("one"), b"123")?;
        fs::write(source.join("two"), b"456")?;
        for (entries, bytes, expected) in [
            (2, 6, Some("files and directories")),
            (3, 5, Some("64 MiB")),
            (3, 6, None),
        ] {
            let destination = directory.path().join(format!("{entries}-{bytes}"));
            let mut budget = CopyBudget { entries, bytes };
            let result = copy_plugin(CWD, &source, &destination, &mut budget);
            if let Some(expected) = expected {
                assert!(result.unwrap_err().to_string().contains(expected));
            } else {
                result?;
                assert_eq!(fs::read(destination.join("two"))?, b"456");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod preset_tests {
    use super::{BarPreset, BarsConfig};

    #[test]
    fn detects_presets_and_custom_bar_layouts() {
        for preset in BarPreset::ALL {
            let config = preset.config();
            let roundtrip = BarsConfig::parse(&serde_json::to_string(&config).unwrap()).unwrap();
            assert_eq!(BarPreset::matching(&roundtrip), Some(preset));
        }
        let mut custom = BarPreset::Compact.config();
        custom.top_bar[0].right.push("clock".into());
        assert_eq!(BarPreset::matching(&custom), None);
    }
}
