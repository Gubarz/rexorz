//! Installed Rex executable discovery and validation.

use std::{env, fs, path::PathBuf};

#[cfg(unix)]
use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};

#[cfg(unix)]
pub fn root() -> Option<PathBuf> {
    let directory = env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))?;
    directory
        .is_absolute()
        .then(|| directory.join("rexorz/server"))
}

#[cfg(unix)]
pub fn private(metadata: &fs::Metadata) -> bool {
    metadata.uid() == rustix::process::geteuid().as_raw() && metadata.mode() & 0o077 == 0
}

#[cfg(unix)]
pub fn private_root() -> Option<PathBuf> {
    let path = root()?;
    let metadata = fs::symlink_metadata(&path).ok()?;
    (metadata.is_dir() && private(&metadata))
        .then(|| path.canonicalize().ok())
        .flatten()
}

#[cfg(unix)]
pub fn managed_file(root: &Path, path: &Path) -> bool {
    let Some(bundle) = path.parent() else {
        return false;
    };
    path.file_name().is_some_and(|name| name == "rex")
        && bundle.parent() == Some(root)
        && bundle
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()))
        && fs::symlink_metadata(bundle).is_ok_and(|m| m.is_dir() && private(&m))
        && fs::symlink_metadata(path).is_ok_and(|metadata| {
            metadata.is_file() && private(&metadata) && metadata.permissions().mode() & 0o100 != 0
        })
}

#[cfg(unix)]
pub fn is_managed(path: &Path) -> bool {
    private_root().is_some_and(|root| managed_file(&root, path))
}

#[cfg(unix)]
pub fn selected(root: &Path) -> Option<PathBuf> {
    let selection = root.join("selected");
    let metadata = fs::symlink_metadata(&selection).ok()?;
    if !metadata.is_file() || !private(&metadata) || metadata.len() != 64 {
        return None;
    }
    let name = fs::read_to_string(selection).ok()?;
    let path = root.join(&name).join("rex");
    managed_file(root, &path).then_some(path)
}

#[cfg(unix)]
pub fn managed_executable() -> Option<PathBuf> {
    selected(&private_root()?)
}

#[cfg(unix)]
pub fn path_executables() -> impl Iterator<Item = PathBuf> {
    let mut candidates = Vec::new();
    candidates.extend(
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("rex")),
    );
    #[cfg(target_os = "macos")]
    {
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
    }
    candidates
        .into_iter()
        .filter_map(|path| path.canonicalize().ok())
        .filter(|path| {
            fs::metadata(path).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn selection_accepts_only_private_executables_beneath_the_store() -> crate::Result<()> {
        let root = tempfile::tempdir()?;
        let name = "1".repeat(64);
        let bundle = root.path().join(&name);
        fs::create_dir(&bundle)?;
        fs::set_permissions(&bundle, fs::Permissions::from_mode(0o700))?;
        let binary = bundle.join("rex");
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
