//! Browser links to a listener on the selected remote Rex host.
use anyhow::{Context, Result, ensure};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use url::{Host, Url};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ForwardLink {
    /// Origin passed to Rex. Links with different paths share one tunnel.
    pub(crate) target: String,
    source: Url,
    port: Option<u16>,
    pub(crate) callback_bind: Option<SocketAddr>,
}

impl ForwardLink {
    pub(crate) fn port(&self) -> Option<u16> {
        self.port
    }

    pub(crate) fn parse(uri: &str) -> Option<Self> {
        let source = Url::parse(uri).ok()?;
        if !matches!(source.scheme(), "http" | "https") {
            return None;
        }
        Self::for_requested_url(&source)
    }

    pub(crate) fn callback(host: &str, port: u16) -> Result<Self> {
        ensure!(port != 0, "Invalid callback port");
        let (host, bind) = if host.eq_ignore_ascii_case("localhost") {
            ("localhost".to_owned(), IpAddr::V4(Ipv4Addr::LOCALHOST))
        } else {
            let ip: IpAddr = host.parse().context("Invalid callback host")?;
            ensure!(ip.is_loopback(), "Expected a loopback callback host");
            let host = match ip {
                IpAddr::V4(ip) => ip.to_string(),
                IpAddr::V6(ip) => format!("[{ip}]"),
            };
            (host, ip)
        };
        let source = Url::parse(&format!("http://{host}:{port}"))?;
        let mut link = Self::for_requested_url(&source).context("Invalid callback address")?;
        link.callback_bind = Some(SocketAddr::new(bind, port));
        Ok(link)
    }

    pub(crate) fn for_requested_url(source: &Url) -> Option<Self> {
        if source.scheme() == "file" {
            return None;
        }
        // Non-web schemes can parse an IP as an opaque domain. Normalize the
        // host before checking loopback so custom schemes follow the same route.
        let host = Host::parse(source.host_str()?).ok()?;
        // Match addresses that denote this host without consulting DNS. An
        // ordinary hostname or LAN IP can name a different machine entirely.
        let host = match host {
            Host::Domain(name) if matches!(name.as_str(), "localhost" | "localhost.") => {
                Host::Domain("localhost")
            }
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
        let port = source.port_or_known_default();
        Some(Self {
            target,
            source: source.clone(),
            port,
            callback_bind: None,
        })
    }

    /// Replace only the socket address. User information, scheme, path, query
    /// and fragment belong to the browser request and stay out of the Rex CLI.
    pub(crate) fn local_url(&self, listener_url: &str) -> Result<String> {
        let listener = Url::parse(listener_url).context("Invalid Rex port-forward listener URL")?;
        let loopback = match listener.host_str().and_then(|host| Host::parse(host).ok()) {
            Some(Host::Domain(name)) => matches!(name.as_str(), "localhost" | "localhost."),
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        ensure!(
            loopback && self.source.scheme() == listener.scheme(),
            "Expected a local Rex port-forward listener"
        );
        if let Some(bind) = self.callback_bind {
            ensure!(
                listener.port_or_known_default() == Some(bind.port())
                    && listener.host() == self.source.host(),
                "The sign-in requires the local callback address {}",
                self.target
            );
        }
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
    fn routes_requested_tcp_urls_without_treating_custom_scheme_clicks_as_browser_links() {
        let url = Url::parse("postgres://user@127.0.0.1:5432/mydb").unwrap();
        assert!(ForwardLink::parse(url.as_str()).is_none());
        let link = ForwardLink::for_requested_url(&url).unwrap();
        assert_eq!(link.target, "postgres://127.0.0.1:5432");
        assert_eq!(
            link.local_url("postgres://127.0.0.1:8002").unwrap(),
            "postgres://user@127.0.0.1:8002/mydb"
        );
        assert!(
            ForwardLink::for_requested_url(&Url::parse("file://localhost/p").unwrap()).is_none()
        );
    }

    #[test]
    fn callbacks_require_the_original_loopback_address_and_port() -> Result<()> {
        for (host, listener) in [
            ("localhost", "http://localhost:45677/"),
            ("127.0.0.2", "http://127.0.0.2:45677/"),
            ("::1", "http://[::1]:45677/"),
        ] {
            let link = ForwardLink::callback(host, 45677)?;
            assert_eq!(link.local_url(listener)?, listener);
            assert!(link.local_url("http://localhost:45678/").is_err());
        }
        let localhost = ForwardLink::callback("localhost", 45677)?;
        assert!(localhost.local_url("http://127.0.0.1:45677/").is_err());
        for host in ["localhost.example.org", "0.0.0.0", "192.168.0.1", "::"] {
            assert!(ForwardLink::callback(host, 45677).is_err());
        }
        assert!(ForwardLink::callback("localhost", 0).is_err());
        Ok(())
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
