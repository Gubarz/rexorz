use anyhow::{Context, Result, ensure};
#[cfg(unix)]
use percent_encoding::percent_decode;
use std::env;
use std::ffi::{OsStr, OsString};
#[cfg(unix)]
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Resolve a personal Rex endpoint without starting a server.
pub fn local_socket(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path.to_owned());
    }
    if let Some(server) = nonempty_env("REX_SERVER") {
        return server_path(&server);
    }
    personal_server_socket()
}

#[cfg(unix)]
fn personal_server_socket() -> Result<PathBuf> {
    if let Some(dir) = nonempty_env("REX_RUNTIME_DIR") {
        return Ok(PathBuf::from(dir).join("server.sock"));
    }
    if let Some(dir) = nonempty_env("XDG_RUNTIME_DIR") {
        return Ok(PathBuf::from(dir).join("rex/server.sock"));
    }
    #[cfg(target_os = "macos")]
    return nonempty_env("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support/rex/server.sock"))
        .context("cannot locate the personal Rex socket; specify --socket PATH");

    #[cfg(not(target_os = "macos"))]
    linux_personal_socket()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_personal_socket() -> Result<PathBuf> {
    let runtime = Path::new("/run/user").join(rustix::process::geteuid().to_string());
    if runtime.is_dir() {
        return Ok(runtime.join("rex/server.sock"));
    }
    let state = nonempty_env("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| nonempty_env("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .context("cannot locate the personal Rex socket; specify --socket PATH")?;
    Ok(state.join("rex/run/server.sock"))
}

#[cfg(windows)]
fn personal_server_socket() -> Result<PathBuf> {
    ensure!(
        nonempty_env("REX_RUNTIME_DIR").is_none(),
        "Specify the Rex named pipe with --socket when REX_RUNTIME_DIR is set"
    );
    let mut pipe = OsString::from(r"\\.\pipe\rex-");
    pipe.push(crate::windows_account::current_sid()?);
    Ok(pipe.into())
}

fn nonempty_env(name: &str) -> Option<OsString> {
    env::var_os(name).filter(|value| !value.is_empty())
}

pub fn start_personal_server(path: &Path) -> Result<()> {
    let mut command = crate::server_install::command()?;
    if cfg!(unix) || !is_personal_server_socket(path) {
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

pub fn is_personal_server_socket(path: &Path) -> bool {
    personal_server_socket().is_ok_and(|personal| personal == path)
}

#[cfg(unix)]
fn server_path(server: &OsStr) -> Result<PathBuf> {
    if let Some(path) = server.as_bytes().strip_prefix(b"unix://") {
        ensure!(
            path.starts_with(b"/"),
            "REX_SERVER must name an absolute Unix socket"
        );
        ensure!(
            !path.contains(&b'?') && !path.contains(&b'#'),
            "unexpected query or fragment in Rex socket URI"
        );
        let decoded = percent_decode(path).collect::<Vec<_>>();
        ensure!(!decoded.contains(&0), "invalid NUL in Rex socket path");
        return Ok(PathBuf::from(OsString::from_vec(decoded)));
    }
    let path = Path::new(server);
    ensure!(
        path.is_absolute(),
        "REX_SERVER is not a local Unix socket; specify --socket PATH"
    );
    Ok(path.to_owned())
}

#[cfg(windows)]
fn server_path(server: &OsStr) -> Result<PathBuf> {
    let path = Path::new(server);
    ensure!(
        crate::connection::is_local_pipe(path),
        "REX_SERVER must be a local Rex named pipe"
    );
    Ok(path.to_owned())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn unix_paths_accept_encoded_names_only_in_uris() {
        assert_eq!(
            server_path(OsStr::new("unix:///run/a%20b.sock")).unwrap(),
            Path::new("/run/a b.sock")
        );
        assert_eq!(
            server_path(OsStr::new("/run/a%20b.sock")).unwrap(),
            Path::new("/run/a%20b.sock")
        );
        assert!(server_path(OsStr::new("ssh://host")).is_err());
        assert!(server_path(OsStr::new("unix://host/path")).is_err());
    }
}
