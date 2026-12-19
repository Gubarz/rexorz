//! The Rex server chooses the account's login shell through NSS.
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

static STARTUP: OnceLock<Option<Vec<String>>> = OnceLock::new();

pub(crate) fn prepare() {
    STARTUP.get_or_init(discover);
}

pub(crate) fn command() -> Option<Vec<String>> {
    STARTUP.get()?.clone()
}

fn trusted(path: &Path, uid: u32) -> bool {
    path.ancestors().all(|part| {
        fs::symlink_metadata(part).is_ok_and(|metadata| {
            !metadata.is_symlink()
                && (metadata.uid() == uid || metadata.uid() == 0)
                && metadata.mode() & 0o022 == 0
        })
    })
}

fn discover() -> Option<Vec<String>> {
    let uid = rustix::process::geteuid().as_raw();
    let account = Command::new("getent")
        .args(["passwd", &uid.to_string()])
        .output()
        .ok()?;
    if !account.status.success() {
        return None;
    }
    let record = std::str::from_utf8(&account.stdout).ok()?.trim_end();
    let shell = Path::new(record.rsplit(':').next()?);
    if !shell.is_absolute() || shell.file_name()? != "bash" {
        return None;
    }
    let executable = std::env::current_exe().ok()?;
    let installed = executable
        .parent()?
        .parent()?
        .join("share/rexorz/shell-integration");
    let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shell-integration");
    for directory in [installed, checkout] {
        let Ok(directory) = directory.canonicalize() else {
            continue;
        };
        let launch = directory.join("login.sh");
        let login = directory.join("login.bash");
        let hook = directory.join("rex.bash");
        if [&launch, &login, &hook]
            .iter()
            .all(|path| path.is_file() && trusted(path, uid))
        {
            return Some(vec![
                "/bin/sh".into(),
                launch.to_str()?.into(),
                shell.to_str()?.into(),
                executable.to_str()?.into(),
            ]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, process::Stdio};

    #[test]
    fn integrated_bash_reads_the_login_profile_once_and_preserves_the_environment()
    -> anyhow::Result<()> {
        if !Path::new("/bin/bash").is_file() {
            return Ok(());
        }
        let private = tempfile::tempdir()?;
        let home = private.path();
        fs::write(
            home.join(".bash_profile"),
            "echo profile >> \"$TEST_LOG\"\nsource \"$HOME/.bashrc\"\n",
        )?;
        fs::write(
            home.join(".bashrc"),
            "echo rc >> \"$TEST_LOG\"\nPS1='fixture$ '\n",
        )?;
        let log = home.join("startup");
        let history = home.join("history");
        let mut child = Command::new("/bin/sh")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("shell-integration/login.sh"))
            .arg("/bin/bash")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home)
            .env("HISTFILE", &history)
            .env("HISTSIZE", "0")
            .env("ENV", "$HOME/original ENV")
            .env("TERM", "xterm-256color")
            .env("REX_BLOCK", "fixture")
            .env("TEST_LOG", &log)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        child.stdin.take().unwrap().write_all(
            b"shopt -q login_shell && [[ $0 == -bash && ! -o posix && $ENV == '$HOME/original ENV' && $HISTFILE == \"$HOME/history\" ]] && declare -F __rex_bash_prompt >/dev/null; exit $?\n",
        )?;
        assert!(child.wait()?.success());
        assert_eq!(fs::read_to_string(log)?, "profile\nrc\n");
        Ok(())
    }
}
