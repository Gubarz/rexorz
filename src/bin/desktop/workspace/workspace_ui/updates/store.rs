use super::feed::{Config, Envelope, Release, verify_copy};
use crate::platform::update_handoff::{READY_TIMEOUT, Replacement};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub(super) struct Location {
    pub config: PathBuf,
    pub state: PathBuf,
    pub executable: PathBuf,
}

impl Location {
    pub fn detect() -> Result<Self> {
        static EXECUTABLE: OnceLock<PathBuf> = OnceLock::new();
        let executable = match EXECUTABLE.get() {
            Some(path) => path.clone(),
            None => {
                let running = std::env::current_exe()?;
                EXECUTABLE.get_or_init(|| running).clone()
            }
        };
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("Missing home directory")?;
        let base = |key, fallback| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
        };
        Ok(Self {
            config: base("XDG_CONFIG_HOME", ".config").join("rexorz/updates.json"),
            state: base("XDG_STATE_HOME", ".local/state").join("rexorz/updates"),
            executable,
        })
    }

    pub fn open(&self) -> Result<Store> {
        let config: Config =
            serde_json::from_reader(File::open(&self.config).with_context(|| {
                format!(
                    "No Linux update publisher configured at {}",
                    self.config.display()
                )
            })?)?;
        ensure!(
            config.executable.is_absolute() && config.executable == self.executable,
            "Configured installation path does not match the running executable"
        );
        ensure!(
            fs::symlink_metadata(&config.executable)?.is_file()
                && fs::canonicalize(&config.executable)? == config.executable,
            "Expected an ordinary, canonical installation path"
        );
        let uid = rustix::process::geteuid().as_raw();
        let parent = config
            .executable
            .parent()
            .context("Missing installation directory")?;
        for path in [&self.config, &config.executable, parent] {
            let meta = fs::symlink_metadata(path)?;
            ensure!(
                !meta.is_symlink() && meta.uid() == uid && meta.mode() & 0o022 == 0,
                "Update configuration, binary and install directory must be owned by the user and not writable by others: {}",
                path.display()
            );
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.state)?;
        let dir = &self.state;
        let meta = fs::symlink_metadata(dir)?;
        ensure!(
            meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0,
            "Updater state directory must be private"
        );
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(dir.join("lock"))?;
        lock.lock()?;
        let mut state: State = match File::open(dir.join("state.json")) {
            Ok(f) => serde_json::from_reader(f).context("Invalid saved updater state")?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e.into()),
        };
        state.installed = state.installed.max(config.initial_sequence);
        let mut store = Store {
            config,
            dir: dir.to_owned(),
            state,
            _lock: lock,
        };
        if store
            .state
            .install
            .as_ref()
            .is_some_and(|journal| journal.phase == InstallPhase::AwaitingReadiness)
        {
            store.restore_previous()?;
        }
        store.remove_backup()?;
        Ok(store)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct State {
    channel: String,
    automation: String,
    last_check: Option<u64>,
    installed: u64,
    observed: u64,
    update: Option<Envelope>,
    downloaded: bool,
    when_idle: bool,
    install: Option<InstallJournal>,
    auto_deferred: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            channel: "preview".into(),
            automation: "notify".into(),
            last_check: None,
            installed: 0,
            observed: 0,
            update: None,
            downloaded: false,
            when_idle: false,
            install: None,
            auto_deferred: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct InstallJournal {
    backup: String,
    old_device: u64,
    old_inode: u64,
    phase: InstallPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum InstallPhase {
    AwaitingReadiness,
    Settled,
}

impl InstallJournal {
    fn path(&self, parent: &Path) -> Result<PathBuf> {
        let id = Uuid::parse_str(&self.backup).context("Invalid update backup identifier")?;
        Ok(parent.join(format!(".rexorz-previous-{id}")))
    }

    fn matches_previous(&self, metadata: &fs::Metadata) -> bool {
        metadata.is_file() && (metadata.dev(), metadata.ino()) == (self.old_device, self.old_inode)
    }
}

pub(super) struct Store {
    config: Config,
    dir: PathBuf,
    state: State,
    _lock: File,
}

impl Store {
    fn publish_state(&self) -> Result<File> {
        let directory = File::open(&self.dir)?;
        let mut f = NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer(&mut f, &self.state)?;
        f.as_file().sync_all()?;
        f.persist(self.dir.join("state.json"))?;
        Ok(directory)
    }

    fn save(&self) -> Result<()> {
        self.publish_state()?.sync_all()?;
        Ok(())
    }

    fn cached(&self) -> Result<Option<Release>> {
        self.state
            .update
            .as_ref()
            .map(|e| self.config.verify(e, &self.state.channel))
            .transpose()
    }

    pub fn status(&self) -> Result<Value> {
        let release = self.cached()?;
        let phase = if self.state.when_idle {
            "waiting_for_idle"
        } else if self.state.downloaded {
            "downloaded"
        } else if release.is_some() {
            "available"
        } else if self.state.last_check.is_some() {
            "up_to_date"
        } else {
            "idle"
        };
        Ok(
            json!({"configured":true,"current":rex_client::BUILD_VERSION,"installed_sequence":self.state.installed,
            "channel":self.state.channel,"feed_url":self.config.feeds.get(&self.state.channel),
            "automation":self.state.automation,"automatic_checks":true,"automatic_downloads":self.state.automation!="notify",
            "last_check":self.state.last_check,"phase":phase,"update":release,
            "update_downloaded":self.state.downloaded,"install_requested":self.state.when_idle}),
        )
    }

    pub fn configure(&mut self, field: &str, value: &str, metered: bool) -> Result<()> {
        match field {
            "channel" => {
                ensure!(
                    matches!(value, "preview" | "snapshot"),
                    "Expected preview or snapshot"
                );
                ensure!(
                    self.config.feeds.contains_key(value),
                    "No feed configured for {value}"
                );
                if value != self.state.channel {
                    ensure!(!self.state.downloaded, "An update is already downloaded");
                    self.state.channel = value.into();
                    self.state.update = None;
                    self.state.last_check = None;
                }
            }
            "automation" => {
                ensure!(
                    matches!(value, "notify" | "download" | "install"),
                    "Expected notify, download, or install"
                );
                self.state.automation = value.into();
                if self.state.auto_deferred && value != "install" {
                    self.state.when_idle = false;
                    self.state.auto_deferred = false;
                }
                self.save()?;
                self.apply_automation(metered)?;
            }
            _ => bail!("Unknown update preference"),
        }
        self.save()
    }

    pub fn check(&mut self) -> Result<()> {
        let (envelope, release) = self.config.check(&self.state.channel)?;
        ensure!(
            release.sequence >= self.state.installed.max(self.state.observed),
            "Release sequence would roll back a previously trusted release"
        );
        if self.state.observed == release.sequence
            && let Some(old) = self.cached()?
        {
            ensure!(old == release, "Publisher reused a release sequence");
        }
        if release.sequence != self.state.observed || self.state.update.is_none() {
            self.state.downloaded = false;
            self.state.when_idle = false;
        }
        self.state.observed = release.sequence;
        self.state.last_check = Some(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs());
        self.state.update = (release.sequence > self.state.installed).then_some(envelope);
        self.save()
    }

    pub fn background(&mut self, metered: bool) -> Result<()> {
        self.check()?;
        self.apply_automation(metered)
    }

    fn apply_automation(&mut self, metered: bool) -> Result<()> {
        if self.state.automation != "notify"
            && (self.state.downloaded || !metered)
            && self.cached()?.is_some()
        {
            self.stage()?;
            if self.state.automation == "install" && !self.state.when_idle {
                self.state.auto_deferred = true;
                self.state.when_idle = true;
                self.save()?;
            }
        }
        Ok(())
    }

    fn stage(&mut self) -> Result<Release> {
        if self.state.update.is_none() {
            self.check()?;
        }
        let release = self
            .cached()?
            .context("No newer Linux release is available")?;
        ensure!(
            release.sequence > self.state.installed && release.sequence >= self.state.observed,
            "Release would roll back this installation"
        );
        if !self.state.downloaded {
            let mut f = NamedTempFile::new_in(&self.dir)?;
            self.config
                .download(&release, self.state.installed, f.as_file_mut())?;
            f.as_file().sync_all()?;
            f.persist(self.dir.join("download"))?;
            self.state.downloaded = true;
            self.save()?;
        }
        Ok(release)
    }

    pub fn defer(&mut self) -> Result<()> {
        self.stage()?;
        self.state.auto_deferred = false;
        self.state.when_idle = true;
        self.save()
    }

    fn finish(&mut self, release: &Release) -> Result<()> {
        let journal = self
            .state
            .install
            .as_mut()
            .context("Missing update install journal")?;
        journal.phase = InstallPhase::Settled;
        self.state.installed = release.sequence;
        self.state.auto_deferred = false;
        self.state.update = None;
        self.state.downloaded = false;
        self.state.when_idle = false;
        Ok(())
    }

    pub fn install(&mut self, arguments: &[OsString]) -> Result<Value> {
        self.install_with_timeout(arguments, READY_TIMEOUT)
    }

    pub(super) fn install_with_timeout(
        &mut self,
        arguments: &[OsString],
        timeout: Duration,
    ) -> Result<Value> {
        let release = self.stage()?;
        let original = self.state.clone();
        let mut commit_published = false;
        let attempt = (|| -> Result<()> {
            self.replace_executable(&release)?;
            let mut replacement = Replacement::spawn(&self.config.executable, arguments)?;
            let ready = replacement.wait_ready(timeout)?;
            self.finish(&release)?;
            let directory = self.publish_state()?;
            commit_published = true;
            directory.sync_all()?;
            replacement.commit(ready)
        })();
        if let Err(error) = attempt {
            if let Some(mut journal) = self.state.install.take() {
                journal.phase = InstallPhase::AwaitingReadiness;
                self.state = original;
                self.state.install = Some(journal);
                let rollback = (|| -> Result<()> {
                    if commit_published {
                        self.save()?;
                    }
                    self.restore_previous()?;
                    self.remove_backup()
                })();
                rollback.with_context(|| {
                    format!("Update failed ({error:#}) and restoration could not finish")
                })?;
                return Err(error).context("Restored previous executable");
            }
            return Err(error);
        }
        if let Err(error) = self.remove_backup() {
            eprintln!("rexorz: could not remove the previous executable: {error:#}");
        }
        Ok(json!({"phase":"relaunching","update":release}))
    }

    pub(super) fn replace_executable(&mut self, release: &Release) -> Result<()> {
        let dest = self.config.executable.clone();
        let parent = dest.parent().context("Missing installation directory")?;
        let mut candidate = NamedTempFile::new_in(parent)?;
        if let Err(e) = verify_copy(
            File::open(self.dir.join("download"))?,
            candidate.as_file_mut(),
            release,
        ) {
            self.state.downloaded = false;
            self.state.when_idle = false;
            self.state.auto_deferred = false;
            self.save()?;
            return Err(e);
        }
        candidate
            .as_file()
            .set_permissions(Permissions::from_mode(0o755))?;
        candidate.as_file().sync_all()?;
        let metadata = fs::symlink_metadata(&dest)?;
        let journal = InstallJournal {
            backup: Uuid::new_v4().to_string(),
            old_device: metadata.dev(),
            old_inode: metadata.ino(),
            phase: InstallPhase::AwaitingReadiness,
        };
        let previous = journal.path(parent)?;
        self.state.install = Some(journal);
        self.save()?;
        fs::hard_link(&dest, &previous)?;
        File::open(&previous)?.sync_all()?;
        File::open(parent)?.sync_all()?;
        // Drop all writable file descriptors before Linux execs the new inode.
        candidate.into_temp_path().persist(&dest)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    }

    fn restore_previous(&mut self) -> Result<()> {
        let dest = &self.config.executable;
        let parent = dest.parent().context("Missing installation directory")?;
        let journal = self
            .state
            .install
            .as_mut()
            .context("Missing install journal")?;
        if !fs::symlink_metadata(dest).is_ok_and(|metadata| journal.matches_previous(&metadata)) {
            let backup = journal.path(parent)?;
            ensure!(
                journal.matches_previous(&fs::symlink_metadata(&backup)?),
                "Update backup does not match the previous executable"
            );
            let restore = tempfile::tempdir_in(parent)?;
            let previous = restore.path().join("previous");
            fs::hard_link(backup, &previous)?;
            fs::rename(previous, dest).context("Restoring previous executable")?;
        }
        File::open(parent)?.sync_all()?;
        journal.phase = InstallPhase::Settled;
        self.state.when_idle = false;
        self.state.auto_deferred = false;
        self.save()
    }

    fn remove_backup(&mut self) -> Result<()> {
        let Some(journal) = &self.state.install else {
            return Ok(());
        };
        ensure!(
            journal.phase == InstallPhase::Settled,
            "Update is still awaiting readiness"
        );
        let parent = self
            .config
            .executable
            .parent()
            .context("Missing installation directory")?;
        let backup = journal.path(parent)?;
        match fs::symlink_metadata(&backup) {
            Ok(metadata) => {
                ensure!(
                    journal.matches_previous(&metadata),
                    "Update backup does not match the previous executable"
                );
                fs::remove_file(backup)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        File::open(parent)?.sync_all()?;
        self.state.install = None;
        self.save()
    }
}
