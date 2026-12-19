use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub(super) fn entry() -> Result<PathBuf> {
    Ok(super::config_file::config_home()?.join("autostart/rexorz.desktop"))
}

pub(super) fn enabled(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|file| {
        let mut desktop_entry = false;
        let mut had_entry = false;
        for line in file.lines().map(str::trim) {
            if line.starts_with('[') {
                desktop_entry = line == "[Desktop Entry]";
                had_entry |= desktop_entry;
            } else if desktop_entry
                && (line == "Hidden=true" || line == "X-GNOME-Autostart-enabled=false")
            {
                return false;
            }
        }
        had_entry
    })
}

pub(super) fn set(path: &Path, executable: &Path, enabled: bool) -> Result<()> {
    if !enabled {
        return match fs::remove_file(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            result => result.with_context(|| format!("Remove {}", path.display())),
        };
    }
    let program = executable
        .to_str()
        .context("Executable path must be UTF-8 for a desktop entry")?;
    ensure!(
        !program.chars().any(char::is_control),
        "Executable path contains a control character"
    );
    // Desktop files decode string escapes before parsing the quoted Exec argument.
    let mut quoted = String::new();
    for ch in program.chars() {
        match ch {
            '%' => quoted.push_str("%%"),
            '\\' | '"' | '$' | '`' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            _ => quoted.push(ch),
        }
    }
    let quoted = quoted.replace('\\', "\\\\");
    let dir = path.parent().context("Missing autostart directory")?;
    fs::create_dir_all(dir)?;
    let mut file = NamedTempFile::new_in(dir)?;
    writeln!(
        file,
        "[Desktop Entry]\nType=Application\nName=Rexorz\nExec=\"{quoted}\"\nTerminal=false"
    )?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_toggle_creates_and_removes_only_its_xdg_entry() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("autostart/rexorz.desktop");
        let program = Path::new(r#"/Apps/My "Rex" $app%\bin"#);
        assert!(!enabled(&path));
        set(&path, program, true)?;
        assert!(enabled(&path));
        assert!(
            fs::read_to_string(&path)?
                .lines()
                .any(|line| line == r#"Exec="/Apps/My \\"Rex\\" \\$app%%\\\\bin""#)
        );
        fs::write(&path, "[Desktop Entry]\nHidden=true\n")?;
        assert!(!enabled(&path));
        set(&path, program, true)?;
        assert!(enabled(&path));
        let other = path.with_file_name("other.desktop");
        fs::write(&other, "other")?;
        set(&path, program, false)?;
        set(&path, program, false)?;
        assert!(!path.exists());
        assert!(other.is_file());
        Ok(())
    }
}
