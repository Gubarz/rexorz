use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    env,
    fs::File,
    io::{Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const MAX_SOURCE: usize = 128 * 1024;

pub fn catalog_path() -> Result<PathBuf> {
    #[cfg(windows)]
    let directory = env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .context("Cannot locate the Windows application data folder")?;
    #[cfg(unix)]
    let directory = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(".config"))
        })
        .context("Set HOME or XDG_CONFIG_HOME to find custom actions")?;
    Ok(directory.join("rexorz/custom_actions.json"))
}

pub fn validate_source(source: &str) -> Result<()> {
    ensure!(!source.trim().is_empty(), "Enter a Lua script");
    ensure!(
        source.len() <= MAX_SOURCE && !source.contains('\0'),
        "Lua scripts must be at most 128 KiB and contain no NUL characters"
    );
    Ok(())
}

pub fn saved_source(id: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Catalog {
        #[serde(default)]
        actions: Vec<Entry>,
    }

    #[derive(Deserialize)]
    struct Entry {
        id: String,
        lua: Option<String>,
        #[serde(default)]
        command: Vec<String>,
    }

    let path = catalog_path()?;
    let catalog: Catalog = serde_json::from_reader(
        File::open(&path).with_context(|| format!("Open {}", path.display()))?,
    )
    .with_context(|| format!("Read {}", path.display()))?;
    let mut matches = catalog.actions.into_iter().filter(|entry| entry.id == id);
    let entry = matches
        .next()
        .with_context(|| format!("No custom action named {id}"))?;
    ensure!(matches.next().is_none(), "Duplicate custom action ID {id}");
    let source = entry
        .lua
        .with_context(|| format!("{id} is a command action. Select a Lua workflow"))?;
    ensure!(
        entry.command.is_empty(),
        "Set either a command or a Lua workflow"
    );
    Ok(source)
}

pub fn command(
    socket: &Path,
    session: Option<&str>,
    block: Option<&str>,
    client: Option<&str>,
    source: &str,
) -> Result<Command> {
    validate_source(source)?;
    let mut input = tempfile::tempfile().context("Create Lua workflow input")?;
    input.write_all(source.as_bytes())?;
    input.rewind()?;

    let mut command = crate::server_install::command()?;
    command.arg("--autostart=false").arg("-S").arg(socket);
    if let Some(client) = client {
        command.args(["-C", client]);
    }
    command
        .args(["do", "-", "--json"])
        .stdin(Stdio::from(input));
    if let Some(session) = session {
        command.args(["-s", session]);
    }
    if let Some(block) = block {
        command.args(["-b", block]);
    }
    Ok(command)
}

pub fn check(source: &str) -> Result<()> {
    validate_source(source)?;
    let mut delimiter = String::new();
    while source.contains(&format!("]{delimiter}]")) {
        delimiter.push('=');
    }
    let mut file = tempfile::Builder::new().suffix(".lua").tempfile()?;
    write!(
        file,
        "assert(loadstring([{delimiter}[\n{source}\n]{delimiter}], \"workflow.lua\"))\n"
    )?;
    let output = crate::server_install::command()?
        .args(["config", "check"])
        .arg(file.path())
        .arg("--json")
        .output()
        .context("Check Lua syntax using the installed Rex CLI")?;
    if !output.status.success() {
        let diagnostics: serde_json::Value =
            serde_json::from_slice(&output.stdout).unwrap_or_default();
        let message = diagnostics["diagnostics"]
            .as_array()
            .and_then(|rows| rows.iter().find_map(|row| row["message"].as_str()));
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("{}", message.unwrap_or(stderr.trim()));
    }
    Ok(())
}
