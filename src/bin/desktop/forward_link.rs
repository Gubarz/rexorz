//! Browser links to a listener on the selected remote Rex host.
use anyhow::{Context, Result, ensure};
use std::net::{Ipv4Addr, Ipv6Addr};
use url::{Host, Url};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ForwardLink {
    /// Origin passed to Rex. Links with different paths share one tunnel.
    pub(super) target: String,
    source: Url,
    port: u16,
}

impl ForwardLink {
    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub(super) fn parse(uri: &str) -> Option<Self> {
        let source = Url::parse(uri).ok()?;
        if !matches!(source.scheme(), "http" | "https") {
            return None;
        }
        // Match addresses that denote this host without consulting DNS. An
        // ordinary hostname or LAN IP can name a different machine entirely.
        let host = match source.host()? {
            Host::Domain("localhost" | "localhost.") => Host::Domain("localhost"),
            Host::Ipv4(ip) if ip.is_unspecified() => Host::Ipv4(Ipv4Addr::LOCALHOST),
            Host::Ipv4(ip) if ip.is_loopback() => Host::Ipv4(ip),
            Host::Ipv6(ip) if ip.is_unspecified() || ip.is_loopback() => {
                Host::Ipv6(Ipv6Addr::LOCALHOST)
            }
            Host::Ipv6(ip) => Host::Ipv4(ip.to_ipv4_mapped().filter(Ipv4Addr::is_loopback)?),
            _ => return None,
        };
        let target = match source.port() {
            Some(port) => format!("{}://{host}:{port}", source.scheme()),
            None => format!("{}://{host}", source.scheme()),
        };
        let port = source.port_or_known_default()?;
        Some(Self {
            target,
            source,
            port,
        })
    }

    /// Replace only the socket address. User information, scheme, path, query
    /// and fragment belong to the browser request and stay out of the Rex CLI.
    pub(super) fn local_url(&self, listener_url: &str) -> Result<String> {
        let listener = Url::parse(listener_url).context("Invalid Rex port-forward listener URL")?;
        let loopback = match listener.host() {
            Some(Host::Domain("localhost" | "localhost.")) => true,
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        ensure!(
            loopback && self.source.scheme() == listener.scheme(),
            "Expected a local Rex port-forward listener"
        );
        let mut url = self.source.clone();
        url.set_host(listener.host_str())?;
        url.set_port(listener.port())
            .map_err(|_| anyhow::anyhow!("Invalid Rex port-forward listener port"))?;
        Ok(url.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_only_remote_listener_addresses() {
        for (uri, target) in [
            ("HTTP://LOCALHOST.:8001/", "http://localhost:8001"),
            ("http://127.0.0.2:8001/", "http://127.0.0.2:8001"),
            ("http://0.0.0.0:8001/", "http://127.0.0.1:8001"),
            ("http://[::]:8001/", "http://[::1]:8001"),
            ("http://[::1]:8001/", "http://[::1]:8001"),
            ("http://[::ffff:127.0.0.4]/", "http://127.0.0.4"),
            ("https://localhost:443/app", "https://localhost"),
        ] {
            assert_eq!(ForwardLink::parse(uri).unwrap().target, target);
        }
        for uri in [
            "https://example.com/",
            "http://localhost.example.org/",
            "http://localhost@public.example/",
            "http://192.168.10.1:8080/",
            "http://[fd00::1]:8080/",
            "http://[::ffff:192.168.10.1]/",
            "file://localhost/path",
            "ssh://localhost:22/",
        ] {
            assert!(ForwardLink::parse(uri).is_none(), "{uri}");
        }
    }

    #[test]
    fn replaces_only_the_address_with_the_assigned_listener() {
        let link =
            ForwardLink::parse("https://user:p%40ss@localhost:8001/a%2Fb?x=a%23b#section").unwrap();
        assert_eq!(link.target, "https://localhost:8001");
        assert_eq!(
            link.local_url("https://127.0.0.1:41321/").unwrap(),
            "https://user:p%40ss@127.0.0.1:41321/a%2Fb?x=a%23b#section"
        );
        assert!(link.local_url("https://unrelated.example:41321/").is_err());
    }
}
