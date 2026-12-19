use anyhow::{Context, Result};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{BufReader, ErrorKind, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub(crate) fn config_home() -> Result<PathBuf> {
    #[cfg(windows)]
    let home = env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .context("Cannot locate the Windows application data folder")?;
    #[cfg(unix)]
    let home = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".config"))
        })
        .context("Set HOME or XDG_CONFIG_HOME to store configuration")?;
    Ok(home)
}

pub(crate) fn path(name: &str) -> Result<PathBuf> {
    Ok(config_home()?.join("rexorz").join(name))
}

pub(crate) fn read<T: Default + DeserializeOwned>(path: &Path) -> Result<T> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(BufReader::new(file))
            .with_context(|| format!("Read {}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) enum Edit<R> {
    Write(R),
    Skip(R),
}

pub(crate) fn edit<T: Default + DeserializeOwned + Serialize, R>(
    path: &Path,
    change: impl FnOnce(&mut T) -> Result<Edit<R>>,
) -> Result<(T, R)> {
    let directory = path.parent().context("No configuration directory")?;
    fs::create_dir_all(directory)?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let lock = options.open(path.with_extension("lock"))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let flags = windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        anyhow::ensure!(
            lock.metadata()?.file_attributes() & flags == 0,
            "Configuration lock must not be a reparse point"
        );
    }
    lock.lock()?;
    let mut config = read(path)?;
    let result = match change(&mut config)? {
        Edit::Write(result) => result,
        Edit::Skip(result) => return Ok((config, result)),
    };
    let mut output = NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(output.as_file_mut(), &config)?;
    output.write_all(b"\n")?;
    output.as_file().sync_all()?;
    output.persist(path)?;
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    Ok((config, result))
}
