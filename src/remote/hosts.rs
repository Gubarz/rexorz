//! Use the installed CLI so home selection, local overrides, cache and held
//! offline changes follow the same rules as other Rex clients.

use super::{SshPromptMode, ssh_address};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::process::Stdio;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SavedHost {
    pub id: String,
    pub label: String,
    pub endpoints: Vec<String>,
}

impl SavedHost {
    pub fn ssh_endpoints(&self) -> impl Iterator<Item = &String> {
        self.endpoints.iter().filter(|e| e.starts_with("ssh://"))
    }

    #[cfg(feature = "desktop")]
    pub fn desktop_endpoints(&self) -> impl Iterator<Item = &String> {
        self.endpoints.iter().filter(|endpoint| {
            endpoint.starts_with("ssh://") || super::https::parse(endpoint).is_ok()
        })
    }
}

#[cfg(feature = "desktop")]
pub fn is_web_address(address: &str) -> bool {
    address.trim().split_once("://").is_some_and(|(scheme, _)| {
        ["https", "http", "wss", "ws"]
            .iter()
            .any(|candidate| scheme.eq_ignore_ascii_case(candidate))
    })
}

#[derive(Deserialize)]
struct HostEntry {
    host: SavedHost,
}

#[derive(Deserialize)]
struct Catalog {
    hosts: Option<Vec<HostEntry>>,
    #[serde(default)]
    warnings: Option<Vec<String>>,
}

pub struct HostCatalog {
    pub hosts: Vec<SavedHost>,
    pub warnings: Vec<String>,
}

fn command(args: &[&str], prompt_mode: SshPromptMode) -> Result<Vec<u8>> {
    let mut child = crate::server_install::command()?;
    prompt_mode.configure(&mut child);
    let output = child
        .args(["--autostart=false", "--timeout", "5s", "hosts"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("running rex hosts")?;
    ensure!(
        output.status.success(),
        "rex hosts: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

pub fn saved_hosts() -> Result<HostCatalog> {
    let table: Catalog =
        serde_json::from_slice(&command(&["list", "--json"], SshPromptMode::Automatic)?)
            .context("decoding rex hosts list")?;
    Ok(HostCatalog {
        hosts: table
            .hosts
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.host)
            .collect(),
        warnings: table.warnings.unwrap_or_default(),
    })
}

pub fn add_ssh_host(label: &str, address: &str) -> Result<()> {
    let address = ssh_address(address)?;
    // 'add' is create-only. The CLI and the home server reject conflicting labels.
    command(&["add", "--", label, &address], SshPromptMode::Automatic)?;
    Ok(())
}

#[cfg(feature = "desktop")]
pub fn desktop_address(address: &str) -> Result<String> {
    if is_web_address(address) {
        Ok(super::https::parse(address)?.into())
    } else {
        ssh_address(address)
    }
}

/// Use the vendor CLI's discovery policy to locate a Rex network endpoint.
#[cfg(feature = "desktop")]
pub fn discover_desktop_address(
    input: &str,
    progress: impl Fn(&str) + Send + Sync + 'static,
) -> Result<String> {
    let input = input.trim();
    if is_web_address(input) || input.contains('/') {
        return desktop_address(input);
    }
    ensure!(
        !input.is_empty()
            && !input
                .chars()
                .any(|character| character.is_whitespace() || character.is_control()),
        "Enter a host name, optional account and port, or an HTTP(S) address"
    );
    super::https::parse(&format!("https://{input}"))?;
    let mut child = crate::server_install::command()?;
    SshPromptMode::Graphical.configure(&mut child);
    let mut child = child
        .args([
            "--autostart=false",
            "--timeout",
            "5m",
            "-S",
            input,
            "whoami",
            "--json",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running Rex network discovery")?;
    let detail = super::ssh_output::LoginOutput::new(progress);
    let capture = detail.capture(child.stderr.take().context("Rex discovery stderr")?)?;
    let output = child.wait_with_output();
    drop(capture);
    detail.finish();
    let output = output.context("waiting for Rex network discovery")?;
    ensure!(
        output.status.success(),
        "Rex discovery: {}",
        detail.detail()
    );
    #[derive(Deserialize)]
    struct Location {
        endpoint: String,
    }
    let result: Location =
        serde_json::from_slice(&output.stdout).context("reading the discovered Rex endpoint")?;
    if result.endpoint.starts_with("ssh://") {
        return desktop_address(&result.endpoint);
    }
    let mut endpoint = super::https::parse(&result.endpoint)?;
    if let Some((account, _)) = input.rsplit_once('@')
        && endpoint.username().is_empty()
    {
        endpoint
            .set_username(account)
            .map_err(|()| anyhow::anyhow!("Invalid Rex account name"))?;
    }
    Ok(super::https::parse(endpoint.as_str())?.into())
}

#[cfg(feature = "desktop")]
pub fn add_desktop_host(label: &str, address: &str) -> Result<()> {
    let address = desktop_address(address)?;
    command(&["add", "--", label, &address], SshPromptMode::Graphical)?;
    Ok(())
}

pub fn remove_saved_host(expected: &SavedHost) -> Result<()> {
    // CLI removal is by label. Refuse a stale selection if another device
    // replaced the host while the picker was open.
    ensure!(
        saved_hosts()?
            .hosts
            .iter()
            .any(|h| h.id == expected.id && h.label == expected.label),
        "the saved host changed; open Remove Host again"
    );
    command(&["remove", "--", &expected.label], SshPromptMode::Automatic)?;
    Ok(())
}
