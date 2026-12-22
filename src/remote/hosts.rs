//! Use the installed CLI so home selection, local overrides, cache and held
//! offline changes follow the same rules as other Rex clients.

use super::{SshPromptMode, ssh_address};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::process::Stdio;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SavedHost {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    pub endpoints: Vec<String>,
    #[serde(default)]
    pub icon: String,
}

impl SavedHost {
    pub fn ssh_endpoints(&self) -> impl Iterator<Item = &String> {
        self.endpoints.iter().filter(|e| e.starts_with("ssh://"))
    }

    #[cfg(feature = "desktop")]
    pub fn desktop_endpoints(&self) -> impl Iterator<Item = &String> {
        self.editable_endpoints().chain(
            self.endpoints
                .iter()
                .filter(|e| paired_server_id(e).is_some()),
        )
    }

    #[cfg(feature = "desktop")]
    pub fn editable_endpoints(&self) -> impl Iterator<Item = &String> {
        self.endpoints
            .iter()
            .filter(|endpoint| editable_address(endpoint))
    }

    #[cfg(feature = "desktop")]
    pub fn has_pairing(&self) -> bool {
        self.endpoints.iter().any(|e| paired_server_id(e).is_some())
    }
}

#[cfg(feature = "desktop")]
fn editable_address(endpoint: &str) -> bool {
    endpoint.starts_with("ssh://")
        || super::https::parse(endpoint).is_ok()
        || is_plugin_address(endpoint)
}

#[cfg(feature = "desktop")]
pub fn paired_server_id(address: &str) -> Option<&str> {
    let id = address.strip_prefix("pair://")?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

#[cfg(feature = "desktop")]
pub fn is_network_address(address: &str) -> bool {
    is_web_address(address) || is_plugin_address(address) || paired_server_id(address).is_some()
}

#[cfg(feature = "desktop")]
pub fn is_web_address(address: &str) -> bool {
    address.trim().split_once("://").is_some_and(|(scheme, _)| {
        ["https", "http", "wss", "ws"]
            .iter()
            .any(|candidate| scheme.eq_ignore_ascii_case(candidate))
    })
}

#[cfg(feature = "desktop")]
pub fn is_plugin_address(address: &str) -> bool {
    let Some((scheme, target)) = address.split_once("://") else {
        return false;
    };
    !matches!(scheme, "ssh" | "unix" | "npipe" | "file" | "pair" | "rex")
        && !is_web_address(address)
        && scheme
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_lowercase)
        && scheme
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !target.is_empty()
        && !address.chars().any(|c| c.is_control() || c.is_whitespace())
}

#[derive(Deserialize)]
struct HostEntry {
    host: SavedHost,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CatalogWarning {
    Text(String),
    Server { server: String, message: String },
}

#[derive(Deserialize)]
struct Catalog {
    hosts: Option<Vec<HostEntry>>,
    warnings: Option<Vec<CatalogWarning>>,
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
    parse_catalog(&command(&["list", "--json"], SshPromptMode::Automatic)?)
}

fn parse_catalog(bytes: &[u8]) -> Result<HostCatalog> {
    let table: Catalog = serde_json::from_slice(bytes).context("decoding rex hosts list")?;
    Ok(HostCatalog {
        hosts: table
            .hosts
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.host)
            .collect(),
        warnings: table
            .warnings
            .unwrap_or_default()
            .into_iter()
            .map(|warning| match warning {
                CatalogWarning::Text(message) => message,
                CatalogWarning::Server { server, message } => format!("{server}: {message}"),
            })
            .collect(),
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
    if address.starts_with("pair://") {
        ensure!(
            paired_server_id(address).is_some(),
            "Expected pair:// followed by a 32-digit hexadecimal server ID"
        );
        Ok(address.to_owned())
    } else if is_plugin_address(address) {
        Ok(address.to_owned())
    } else if is_web_address(address) {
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
    if result.endpoint.starts_with("ssh://")
        || is_plugin_address(&result.endpoint)
        || paired_server_id(&result.endpoint).is_some()
    {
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
pub async fn pair_host(link: &str, label: &str, progress: impl Fn(&str)) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut command = tokio::process::Command::from(crate::server_install::command()?);
    let mut child = command
        .args([
            "--autostart=false",
            "--timeout",
            "5m",
            "pair",
            "--name",
            label,
            "--",
            link,
        ])
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Starting Rex pairing")?;
    let mut lines =
        BufReader::new(child.stdout.take().context("Reading Rex pairing code")?).lines();
    let read_code = async {
        while let Some(line) = lines.next_line().await? {
            if let Some(code) = line.strip_prefix("Code: ") {
                progress(&format!(
                    "Compare {code} with the other device. Approve there only if the codes match."
                ));
            }
        }
        Ok::<_, std::io::Error>(())
    };
    let (output, ()) = tokio::try_join!(child.wait_with_output(), read_code)?;
    ensure!(
        output.status.success(),
        "Pairing failed. {}",
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .next()
            .unwrap_or_default()
            .replace(link, "[pairing link]")
    );
    Ok(())
}

#[cfg(feature = "desktop")]
pub fn add_desktop_host(label: &str, address: &str) -> Result<()> {
    let address = desktop_address(address)?;
    command(&["add", "--", label, &address], SshPromptMode::Graphical)?;
    Ok(())
}

#[cfg(feature = "desktop")]
pub fn edit_saved_host(
    expected: &SavedHost,
    label: &str,
    addresses: &[String],
    icon: &str,
) -> Result<()> {
    let args = edit_arguments(expected, label, addresses, icon)?;
    if args.is_empty() {
        return Ok(());
    }
    ensure!(
        saved_hosts()?.hosts.contains(expected),
        "The saved host changed. Open Edit Host again."
    );
    command(&args, SshPromptMode::Graphical)?;
    Ok(())
}

#[cfg(feature = "desktop")]
fn edit_arguments<'a>(
    host: &'a SavedHost,
    label: &'a str,
    addresses: &'a [String],
    icon: &'a str,
) -> Result<Vec<&'a str>> {
    let mut args = vec!["edit"];
    if label != host.label {
        args.extend(["--label", label]);
    }
    if icon != host.icon {
        args.extend(["--icon", icon]);
    }
    ensure!(
        !addresses.is_empty() || host.has_pairing(),
        "Keep at least one address."
    );
    if !host.editable_endpoints().eq(addresses) {
        for (i, address) in addresses.iter().enumerate() {
            ensure!(
                editable_address(address) && desktop_address(address).is_ok(),
                "Invalid address"
            );
            ensure!(!addresses[..i].contains(address), "Duplicate address");
        }
        // --endpoint replaces every address, including pairing and CLI-only transports.
        let mut updates = addresses.iter();
        for endpoint in &host.endpoints {
            if !editable_address(endpoint) {
                args.extend(["--endpoint", endpoint]);
            } else if let Some(address) = updates.next() {
                args.extend(["--endpoint", address]);
            }
        }
        for address in updates {
            args.extend(["--endpoint", address]);
        }
    }
    if args.len() == 1 {
        return Ok(Vec::new());
    }
    args.extend(["--", &host.label]);
    Ok(args)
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

#[cfg(all(test, feature = "desktop"))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn host_catalog_keeps_hosts_and_both_warning_forms() -> Result<()> {
        let catalog = parse_catalog(br#"{
            "hosts":[{"host":{"id":"host:lab","label":"Lab","endpoints":["ssh://lab"]}}],
            "warnings":["Saved offline",{"server":"this machine","message":"Local server is unavailable"}]
        }"#)?;
        assert_eq!(catalog.hosts.len(), 1);
        assert_eq!(catalog.hosts[0].label, "Lab");
        assert_eq!(
            catalog.warnings,
            ["Saved offline", "this machine: Local server is unavailable"]
        );
        Ok(())
    }

    #[test]
    fn saved_host_keeps_its_icon_in_picker_actions() -> Result<()> {
        let row = json!({
            "id": "host:lab",
            "label": "Lab",
            "endpoints": ["ssh://lab"],
            "icon": "cloud",
        });
        let saved: SavedHost = serde_json::from_value(row.clone())?;
        assert_eq!(serde_json::to_value(saved)?, row);
        Ok(())
    }

    #[test]
    fn paired_endpoints_are_fallbacks_and_survive_edits() -> Result<()> {
        let pair = "pair://0123456789abcdef0123456789abcdef";
        let mut host: SavedHost = serde_json::from_value(json!({
            "id":"host:lab","label":"Lab","endpoints":[pair, "ssh://lab"]
        }))?;
        assert_eq!(
            host.desktop_endpoints()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["ssh://lab", pair]
        );
        assert_eq!(desktop_address(pair)?, pair);
        assert!(desktop_address("pair://invalid").is_err());
        assert!(desktop_address(&format!("{pair}/extra")).is_err());
        host.endpoints.truncate(1);
        assert_eq!(
            edit_arguments(&host, "New", &[], "")?,
            ["edit", "--label", "New", "--", "Lab"]
        );
        assert!(edit_arguments(&host, "New", &[pair.into()], "").is_err());
        assert_eq!(
            edit_arguments(&host, "Lab", &["ssh://other".into()], "")?,
            [
                "edit",
                "--endpoint",
                pair,
                "--endpoint",
                "ssh://other",
                "--",
                "Lab"
            ]
        );
        host.endpoints.push("ssh://other".into());
        assert_eq!(
            edit_arguments(&host, "Lab", &[], "")?,
            ["edit", "--endpoint", pair, "--", "Lab"]
        );
        Ok(())
    }

    #[test]
    fn edits_and_reorders_saved_addresses_without_dropping_other_transports() -> Result<()> {
        let host: SavedHost = serde_json::from_value(json!({
            "id": "host:lab",
            "label": "Lab",
            "endpoints": ["pair://example", "https://old.example", "ssh://backup"],
        }))?;
        assert_eq!(
            edit_arguments(
                &host,
                "Work",
                &["ssh://backup".into(), "ssh://new".into()],
                "cloud"
            )?,
            [
                "edit",
                "--label",
                "Work",
                "--icon",
                "cloud",
                "--endpoint",
                "pair://example",
                "--endpoint",
                "ssh://backup",
                "--endpoint",
                "ssh://new",
                "--",
                "Lab",
            ]
        );
        assert_eq!(
            edit_arguments(&host, "Work", &host.endpoints[1..], "")?,
            ["edit", "--label", "Work", "--", "Lab"]
        );
        assert!(edit_arguments(&host, "Lab", &host.endpoints[1..], "")?.is_empty());
        assert!(edit_arguments(&host, "Lab", &[], "").is_err());
        assert!(
            edit_arguments(&host, "Lab", &["ssh://new".into(), "ssh://new".into()], "").is_err()
        );
        Ok(())
    }
}
