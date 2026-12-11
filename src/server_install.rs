use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};

#[cfg(all(feature = "desktop", target_os = "linux"))]
pub mod releases;
#[cfg(all(feature = "desktop", not(target_os = "linux")))]
#[path = "server_install/releases_external.rs"]
pub mod releases;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    #[default]
    Preview,
    Snapshot,
}

impl Channel {
    pub const ALL: [Self; 3] = [Self::Stable, Self::Preview, Self::Snapshot];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable",
            Self::Preview => "Preview",
            Self::Snapshot => "Snapshot",
        }
    }

    #[cfg(all(feature = "desktop", target_os = "linux"))]
    pub(super) const fn suite(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Preview => "preview",
            Self::Snapshot => "snapshot",
        }
    }
}

#[cfg(feature = "desktop")]
pub enum Installation {
    Managed { path: PathBuf, version: String },
    External { path: PathBuf, version: String },
    Missing,
}

#[cfg(feature = "desktop")]
fn binary_version(path: &std::path::Path) -> anyhow::Result<String> {
    use anyhow::{Context as _, ensure};
    use std::process::Stdio;
    let output = Command::new(path)
        .args(["--autostart=false", "version", "--json"])
        .stdin(Stdio::null())
        .output()
        .context("Read the Rex binary version")?;
    ensure!(
        output.status.success(),
        "Rex could not report its binary version"
    );
    let version: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        env::consts::OS
    };
    ensure!(
        version["platform"] == format!("{os}_{}", architecture()?),
        "Rex binary is for another platform"
    );
    version["rex_version"]
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .context("Rex did not report a release version")
}

#[cfg(feature = "desktop")]
pub fn installation() -> anyhow::Result<Installation> {
    #[cfg(target_os = "linux")]
    if let Some(path) = managed_executable() {
        return Ok(Installation::Managed {
            version: binary_version(&path)?,
            path,
        });
    }
    Ok(path_executables()
        .find_map(|path| {
            binary_version(&path)
                .ok()
                .map(|version| Installation::External { path, version })
        })
        .unwrap_or(Installation::Missing))
}

#[cfg(feature = "desktop")]
fn architecture() -> anyhow::Result<&'static str> {
    match env::consts::ARCH {
        "x86_64" => Ok("amd64"),
        "aarch64" => Ok("arm64"),
        arch => anyhow::bail!("Rex releases require x86-64 or ARM64, this computer uses {arch}"),
    }
}

#[cfg(unix)]
fn root() -> Option<PathBuf> {
    let directory = env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))?;
    directory
        .is_absolute()
        .then(|| directory.join("rexorz/server"))
}

#[cfg(unix)]
fn private(metadata: &fs::Metadata) -> bool {
    metadata.uid() == rustix::process::geteuid().as_raw() && metadata.mode() & 0o077 == 0
}

#[cfg(unix)]
fn private_root() -> Option<PathBuf> {
    let path = root()?;
    let metadata = fs::symlink_metadata(&path).ok()?;
    (metadata.is_dir() && private(&metadata))
        .then(|| path.canonicalize().ok())
        .flatten()
}

#[cfg(unix)]
fn binary_name(name: &str) -> bool {
    name.strip_prefix("rex-")
        .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(unix)]
fn managed_file(root: &Path, path: &Path) -> bool {
    path.parent() == Some(root)
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(binary_name)
        && fs::symlink_metadata(path).is_ok_and(|metadata| {
            metadata.is_file() && private(&metadata) && metadata.permissions().mode() & 0o100 != 0
        })
}

#[cfg(unix)]
pub fn is_managed(path: &Path) -> bool {
    private_root().is_some_and(|root| managed_file(&root, path))
}

#[cfg(unix)]
fn selected(root: &Path) -> Option<PathBuf> {
    let selection = root.join("selected");
    let metadata = fs::symlink_metadata(&selection).ok()?;
    if !metadata.is_file() || !private(&metadata) || metadata.len() != 68 {
        return None;
    }
    let name = fs::read_to_string(selection).ok()?;
    let path = root.join(&name);
    managed_file(root, &path).then_some(path)
}

#[cfg(unix)]
pub fn managed_executable() -> Option<PathBuf> {
    selected(&private_root()?)
}

#[cfg(unix)]
pub fn path_executables() -> impl Iterator<Item = PathBuf> {
    let candidates: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("rex"))
        .collect();
    #[cfg(target_os = "macos")]
    let candidates = {
        let mut candidates = candidates;
        let system = PathBuf::from("/Applications");
        let user = env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications"));
        for directory in user
            .into_iter()
            .filter(|path| path.is_absolute())
            .chain([system])
        {
            for name in ["Rex.app", "Rex Beta.app"] {
                candidates.push(
                    directory
                        .join(name)
                        .join("Contents/Helpers/Rex Server.rex/Contents/MacOS/rex"),
                );
            }
        }
        candidates
    };
    candidates
        .into_iter()
        .filter_map(|path| path.canonicalize().ok())
        .filter(|path| {
            fs::metadata(path).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}

#[cfg(target_os = "macos")]
pub fn command() -> anyhow::Result<Command> {
    use anyhow::Context as _;

    path_executables()
        .next()
        .map(Command::new)
        .context("Install the Rex app or add the Rex CLI to PATH")
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn command() -> anyhow::Result<Command> {
    let Some(executable) = managed_executable() else {
        return Ok(Command::new("rex"));
    };
    let mut command = Command::new(&executable);
    configure_managed_command(&mut command, &executable)?;
    Ok(command)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn configure_managed_command(
    command: &mut Command,
    executable: &Path,
) -> anyhow::Result<()> {
    let directory = managed_commands(executable)?;
    let path = command
        .get_envs()
        .find(|(key, _)| *key == "PATH")
        .map(|(_, value)| value.unwrap_or_default().to_owned())
        .or_else(|| env::var_os("PATH"))
        .unwrap_or_default();
    command.env(
        "PATH",
        env::join_paths(std::iter::once(directory).chain(env::split_paths(&path)))?,
    );
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn managed_commands(executable: &Path) -> anyhow::Result<PathBuf> {
    use anyhow::{Context as _, ensure};
    use std::os::unix::fs::{DirBuilderExt, symlink};

    let root = executable
        .parent()
        .context("Missing Rex installation directory")?;
    let metadata = fs::symlink_metadata(root)?;
    ensure!(
        metadata.is_dir() && private(&metadata) && managed_file(root, executable),
        "Invalid managed Rex executable"
    );
    let name = executable
        .file_name()
        .context("Missing Rex executable name")?;
    let mut directory_name = name.to_os_string();
    directory_name.push(".bin");
    let directory = root.join(directory_name);
    match fs::DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => (),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(&directory)?;
    ensure!(
        metadata.is_dir() && private(&metadata),
        "The managed Rex command directory must be private"
    );
    let target = Path::new("..").join(name);
    for alias in ["rex", "rex-open"] {
        let path = directory.join(alias);
        match symlink(&target, &path) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error.into()),
        }
        ensure!(
            fs::read_link(&path)? == target,
            "Invalid managed Rex command alias"
        );
    }
    Ok(directory)
}

#[cfg(windows)]
fn saved_windows_path(
    key: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
) -> Option<std::ffi::OsString> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr};
    use windows_sys::Win32::{Foundation::ERROR_SUCCESS, System::Registry::*};

    let subkey: Vec<_> = subkey.encode_utf16().chain([0]).collect();
    let name: Vec<_> = "Path".encode_utf16().chain([0]).collect();
    let mut path = vec![0u16; 32_768];
    let mut bytes = size_of_val(path.as_slice()) as u32;
    // RegGetValueW expands REG_EXPAND_SZ before applying the string type filter.
    let status = unsafe {
        RegGetValueW(
            key,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            path.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    (status == ERROR_SUCCESS).then(|| {
        let end = (bytes as usize / size_of::<u16>()).saturating_sub(1);
        OsString::from_wide(&path[..end])
    })
}

#[cfg(windows)]
pub fn path_executables() -> impl Iterator<Item = PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    // The WinGet and MSI installers can update PATH after Explorer or a shell has started.
    env::var_os("PATH")
        .into_iter()
        .chain(
            std::iter::once_with(|| {
                saved_windows_path(
                    HKEY_LOCAL_MACHINE,
                    r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
                )
            })
            .flatten(),
        )
        .chain(
            std::iter::once_with(|| saved_windows_path(HKEY_CURRENT_USER, "Environment")).flatten(),
        )
        .flat_map(|value| env::split_paths(&value).collect::<Vec<_>>())
        .filter(|dir| dir.is_absolute())
        .filter_map(|dir| dir.join("rex.exe").canonicalize().ok())
        .filter(|path| fs::metadata(path).is_ok_and(|metadata| metadata.is_file()))
}

#[cfg(windows)]
pub fn command() -> anyhow::Result<Command> {
    use anyhow::Context as _;

    path_executables()
        .next()
        .map(Command::new)
        .context("Rex Server for Windows was not found. Open Local Server Setup to install it.")
}

pub fn start_personal_server(path: &Path) -> anyhow::Result<()> {
    use anyhow::{Context as _, ensure};

    let mut command = command()?;
    if cfg!(unix) || !crate::endpoint::is_personal_server_socket(path) {
        command.arg("-S").arg(path);
    }
    let output = command
        .args(["ls", "--json"])
        .output()
        .context("open the personal server using the installed rex command")?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn managed_browser_commands_follow_their_release_and_preserve_path() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
        for (digit, marker) in [('1', "first"), ('2', "second")] {
            let executable = root
                .path()
                .join(format!("rex-{}", digit.to_string().repeat(64)));
            fs::write(
                &executable,
                format!("#!/bin/sh\nprintf '{marker}:%s\\n' \"${{0##*/}}\"\n"),
            )?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
            let mut command = Command::new("/bin/sh");
            command
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .args(["-c", "rex-open https://example.org/; rex version"]);
            configure_managed_command(&mut command, &executable)?;
            let path = command
                .get_envs()
                .find(|(key, _)| *key == "PATH")
                .and_then(|(_, value)| value)
                .ok_or_else(|| anyhow::anyhow!("Missing command PATH"))?;
            assert!(path.to_string_lossy().ends_with(":/usr/bin:/bin"));
            let output = command.output()?;
            assert!(output.status.success());
            assert_eq!(
                String::from_utf8(output.stdout)?,
                format!("{marker}:rex-open\n{marker}:rex\n")
            );
        }
        let first = root.path().join(format!("rex-{}", "1".repeat(64)));
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "rex-open https://example.org/"]);
        configure_managed_command(&mut command, &first)?;
        assert_eq!(command.output()?.stdout, b"first:rex-open\n");
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn managed_browser_commands_reject_redirected_aliases() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
        let executable = root.path().join(format!("rex-{}", "1".repeat(64)));
        fs::write(&executable, "#!/bin/sh\nexit 0\n")?;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
        let directory = managed_commands(&executable)?;
        let alias = directory.join("rex-open");
        fs::remove_file(&alias)?;
        std::os::unix::fs::symlink("/bin/sh", &alias)?;
        assert!(managed_commands(&executable).is_err());
        fs::remove_file(alias)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755))?;
        assert!(managed_commands(&executable).is_err());
        Ok(())
    }

    #[test]
    fn selection_accepts_only_private_executables_beneath_the_store() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let name = format!("rex-{}", "1".repeat(64));
        let binary = root.path().join(&name);
        fs::write(&binary, [])?;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700))?;
        let selection = root.path().join("selected");
        fs::write(&selection, name)?;
        fs::set_permissions(&selection, fs::Permissions::from_mode(0o600))?;
        assert_eq!(selected(root.path()), Some(binary.clone()));
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o711))?;
        assert_eq!(selected(root.path()), None);
        fs::remove_file(&binary)?;
        std::os::unix::fs::symlink("/bin/sh", &binary)?;
        assert_eq!(selected(root.path()), None);
        Ok(())
    }
}
