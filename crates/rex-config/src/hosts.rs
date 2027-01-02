//! Saved hosts and endpoint selection, independent of transport and storage.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use url::Url;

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

    /// Try editable endpoints in saved order, with pairing as a fallback.
    pub fn desktop_endpoints(&self) -> impl Iterator<Item = &String> {
        self.editable_endpoints().chain(
            self.endpoints
                .iter()
                .filter(|e| paired_server_id(e).is_some()),
        )
    }

    pub fn editable_endpoints(&self) -> impl Iterator<Item = &String> {
        self.endpoints
            .iter()
            .filter(|endpoint| editable_address(endpoint))
    }

    pub fn has_pairing(&self) -> bool {
        self.endpoints.iter().any(|e| paired_server_id(e).is_some())
    }
}

pub fn editable_address(endpoint: &str) -> bool {
    endpoint.starts_with("ssh://")
        || parse_web_address(endpoint).is_ok()
        || is_plugin_address(endpoint)
}

pub fn paired_server_id(address: &str) -> Option<&str> {
    let id = address.strip_prefix("pair://")?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

pub fn is_network_address(address: &str) -> bool {
    is_web_address(address) || is_plugin_address(address) || paired_server_id(address).is_some()
}

pub fn is_web_address(address: &str) -> bool {
    address.trim().split_once("://").is_some_and(|(scheme, _)| {
        ["https", "http", "wss", "ws"]
            .iter()
            .any(|candidate| scheme.eq_ignore_ascii_case(candidate))
    })
}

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

/// Return the canonical HTTP(S) URL and the decoded WebSocket account.
pub fn parse_web_address(address: &str) -> Result<(Url, Option<String>)> {
    let mut url = Url::parse(address.trim()).context("Invalid Rex network address")?;
    ensure!(
        matches!(url.scheme(), "https" | "http" | "wss" | "ws") && url.has_host(),
        "Enter a Rex HTTPS or HTTP address"
    );
    ensure!(
        url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/",
        "Enter the server address and optional account without a password, path, query or fragment"
    );
    let account = account(&url)?;
    let scheme = if matches!(url.scheme(), "https" | "wss") {
        "https"
    } else {
        "http"
    };
    url.set_scheme(scheme)
        .map_err(|_| anyhow::anyhow!("Invalid Rex HTTP scheme"))?;
    Ok((url, account))
}

pub fn account(url: &Url) -> Result<Option<String>> {
    if url.username().is_empty() {
        return Ok(None);
    }
    let name = percent_encoding::percent_decode_str(url.username()).decode_utf8()?;
    ensure!(
        name.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&b)),
        "The Rex account name contains characters that cannot be sent in a WebSocket subprotocol"
    );
    Ok(Some(name.into_owned()))
}

#[cfg(test)]
mod tests {
    use super::{SavedHost, parse_web_address};
    use anyhow::Result;
    use serde_json::json;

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
    fn endpoints_keep_editable_order_and_put_valid_pairs_last() -> Result<()> {
        let pair = "pair://0123456789abcdef0123456789abcdef";
        let host: SavedHost = serde_json::from_value(json!({
            "id":"host:lab","label":"Lab",
            "endpoints":[pair, "https://lab", "unix:///tmp/rex", "ssh://lab", "pair://bad",
                         "studio://work", "https://lab/path"]
        }))?;
        assert!(host.has_pairing());
        assert!(host.icon.is_empty());
        assert!(host.ssh_endpoints().map(String::as_str).eq(["ssh://lab"]));
        assert!(host.desktop_endpoints().map(String::as_str).eq([
            "https://lab",
            "ssh://lab",
            "studio://work",
            pair
        ]));
        Ok(())
    }

    #[test]
    fn web_addresses_normalize_schemes_and_validate_accounts() -> Result<()> {
        let (url, account) = parse_web_address(" WSS://a%2Bb@LAB:8443 ")?;
        assert_eq!(url.as_str(), "https://a%2Bb@lab:8443/");
        assert_eq!(account.as_deref(), Some("a+b"));
        let (url, account) = parse_web_address("ws://lab")?;
        assert_eq!(url.as_str(), "http://lab/");
        assert_eq!(account, None);
        for invalid in [
            "https://a%20b@lab",
            "https://user:pass@lab",
            "https://lab?x",
            "https://lab/#x",
        ] {
            assert!(parse_web_address(invalid).is_err(), "{invalid}");
        }
        Ok(())
    }
}
