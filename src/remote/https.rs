//! Relay Rex WebSockets from a private Unix socket to a network endpoint.
use anyhow::{Context, Result, ensure};
#[cfg(unix)]
use rustix::net::sockopt;
#[cfg(unix)]
use std::path::Path;
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};
#[cfg(unix)]
use tokio::{net::UnixListener, sync::oneshot, task::JoinSet};
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{ClientConfig, RootCertStore, pki_types::ServerName},
};
use url::Url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const HEADER_LIMIT: usize = 32 * 1024;

#[derive(Clone)]
pub(super) struct WebEndpoint {
    url: Url,
    authority: String,
    account: Option<String>,
    tls: Option<Https>,
}

#[derive(Clone)]
struct Https {
    name: ServerName<'static>,
    connector: TlsConnector,
}

pub(super) fn parse(address: &str) -> Result<Url> {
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
    account(&url)?;
    let scheme = if matches!(url.scheme(), "https" | "wss") {
        "https"
    } else {
        "http"
    };
    url.set_scheme(scheme)
        .map_err(|_| anyhow::anyhow!("Invalid Rex HTTP scheme"))?;
    Ok(url)
}

fn account(url: &Url) -> Result<Option<String>> {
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

impl Https {
    fn new(host: &str) -> Result<Self> {
        let name = ServerName::try_from(host.trim_matches(['[', ']']).to_owned())
            .context("Invalid Rex TLS server name")?;
        let roots = rustls_native_certs::load_native_certs();
        let mut store = RootCertStore::empty();
        store.add_parsable_certificates(roots.certs);
        ensure!(!store.is_empty(), "No trusted TLS certificates found");
        let config = ClientConfig::builder_with_provider(
            tokio_rustls::rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()?
        .with_root_certificates(store)
        .with_no_client_auth();
        Ok(Self {
            name,
            connector: TlsConnector::from(Arc::new(config)),
        })
    }

    async fn upgrade(&self, stream: TcpStream) -> Result<TlsStream<TcpStream>> {
        timeout(
            CONNECT_TIMEOUT,
            self.connector.connect(self.name.clone(), stream),
        )
        .await?
        .context("Verifying the Rex server's TLS certificate")
    }
}

impl WebEndpoint {
    pub(super) fn new(address: &str) -> Result<Self> {
        let url = parse(address)?;
        let host = url.host_str().context("Missing Rex host")?;
        let authority = match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        let tls = (url.scheme() == "https")
            .then(|| Https::new(host))
            .transpose()?;
        let account = account(&url)?;
        Ok(Self {
            url,
            authority,
            account,
            tls,
        })
    }

    pub(super) fn address(&self) -> &str {
        self.url.as_str()
    }

    async fn connect(&self) -> Result<TcpStream> {
        timeout(CONNECT_TIMEOUT, async {
            let host = self.url.host_str().context("Missing Rex host")?;
            let port = self
                .url
                .port_or_known_default()
                .context("Missing Rex port")?;
            let stream = TcpStream::connect((host.trim_matches(['[', ']']), port)).await?;
            stream.set_nodelay(true)?;
            #[cfg(unix)]
            {
                sockopt::set_socket_keepalive(&stream, true)?;
                sockopt::set_tcp_keepidle(&stream, Duration::from_secs(15))?;
                sockopt::set_tcp_keepintvl(&stream, Duration::from_secs(5))?;
                sockopt::set_tcp_keepcnt(&stream, 3)?;
            }
            #[cfg(target_os = "linux")]
            sockopt::set_tcp_user_timeout(&stream, 30_000)?;
            Ok(stream)
        })
        .await
        .with_context(|| format!("Connecting to {}", self.url))?
    }

    pub(super) async fn probe(&self) -> Result<()> {
        let stream = self.connect().await?;
        if let Some(tls) = &self.tls {
            tls.upgrade(stream).await?;
        }
        Ok(())
    }

    pub(super) async fn relay(&self, local: impl AsyncRead + AsyncWrite + Unpin) -> Result<()> {
        let mut local = BufReader::new(local);
        let stream = self.connect().await?;
        let head = timeout(
            CONNECT_TIMEOUT,
            request_head(&mut local, &self.authority, self.account.as_deref()),
        )
        .await??;
        if let Some(tls) = &self.tls {
            forward(local, tls.upgrade(stream).await?, &head).await
        } else {
            forward(local, stream, &head).await
        }
    }
}

#[derive(Clone)]
pub(super) enum NetworkEndpoint {
    Web(WebEndpoint),
    Plugin(String),
}

impl NetworkEndpoint {
    pub(super) fn new(address: &str) -> Result<Self> {
        if super::hosts::is_plugin_address(address)
            || super::hosts::paired_server_id(address).is_some()
        {
            Ok(Self::Plugin(address.to_owned()))
        } else {
            Ok(Self::Web(WebEndpoint::new(address)?))
        }
    }

    pub(super) fn address(&self) -> &str {
        match self {
            Self::Web(endpoint) => endpoint.address(),
            Self::Plugin(address) => address,
        }
    }

    pub(super) async fn probe(&self) -> Result<()> {
        match self {
            Self::Web(endpoint) => endpoint.probe().await,
            Self::Plugin(address) => plugin_stream(address).await.map(drop),
        }
    }

    pub(super) async fn relay(&self, mut local: impl AsyncRead + AsyncWrite + Unpin) -> Result<()> {
        match self {
            Self::Web(endpoint) => endpoint.relay(local).await,
            Self::Plugin(address) => {
                let mut remote = plugin_stream(address).await?;
                tokio::io::copy_bidirectional(&mut local, &mut remote).await?;
                Ok(())
            }
        }
    }

    #[cfg(unix)]
    pub(super) async fn listen(&self, path: &Path) -> Result<UnixListener> {
        self.probe().await?;
        Ok(UnixListener::bind(path)?)
    }

    #[cfg(unix)]
    pub(super) async fn serve(
        self,
        listener: UnixListener,
        mut stop: oneshot::Receiver<()>,
    ) -> Result<()> {
        let mut connections = JoinSet::new();
        let network = super::network_path::monitor().ok();
        let mut route_poll = tokio::time::interval(Duration::from_millis(500));
        route_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = &mut stop => return Ok(()),
                _ = route_poll.tick(), if network.is_some() => {
                    if network.as_ref().is_some_and(super::network_path::changed) {
                        connections.abort_all();
                    }
                }
                local = listener.accept() => {
                    let (local, _) = local?;
                    let endpoint = self.clone();
                    connections.spawn(async move {
                        let _ = endpoint.relay(local).await;
                    });
                }
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    }
}

async fn plugin_stream(address: &str) -> Result<impl AsyncRead + AsyncWrite + Unpin> {
    let socket = rex_api::endpoint::local_socket(None)?;
    #[cfg(unix)]
    let local = tokio::net::UnixStream::connect(socket).await?;
    #[cfg(windows)]
    let local = tokio::net::windows::named_pipe::ClientOptions::new().open(socket)?;
    timeout(Duration::from_secs(60), plugin_upgrade(local, address)).await?
}

async fn plugin_upgrade<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    address: &str,
) -> Result<BufReader<S>> {
    let (path, key, value, service) = match super::hosts::paired_server_id(address) {
        Some(id) => ("pairing", "server", id, "pairing"),
        None => ("net", "address", address, "network plugin"),
    };
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair(key, value)
        .finish();
    let mut stream = BufReader::new(stream);
    stream.write_all(format!("GET /api/{path}/dial?{query} HTTP/1.1\r\nHost: rex\r\nConnection: Upgrade\r\nUpgrade: rex.bytes.v1\r\n\r\n").as_bytes()).await?;
    let mut bounded = (&mut stream).take(HEADER_LIMIT as u64);
    let mut headers = Vec::new();
    loop {
        let start = headers.len();
        ensure!(
            bounded.read_until(b'\n', &mut headers).await? > 0 && headers.ends_with(b"\r\n"),
            "Incomplete Rex network response"
        );
        if &headers[start..] == b"\r\n" {
            break;
        }
    }
    let mut fields = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut fields);
    ensure!(
        response.parse(&headers)?.is_complete(),
        "Invalid Rex network response"
    );
    if response.code != Some(101) {
        let mut body = Vec::new();
        if let Some(len) = response
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("content-length"))
            .and_then(|h| std::str::from_utf8(h.value).ok()?.parse::<u64>().ok())
        {
            (&mut stream)
                .take(len.min(8192))
                .read_to_end(&mut body)
                .await?;
        }
        #[derive(serde::Deserialize)]
        struct DialError {
            error: String,
        }
        let message = serde_json::from_slice::<DialError>(&body)
            .map(|reply| reply.error)
            .unwrap_or_else(|_| String::from_utf8_lossy(&body).into_owned());
        anyhow::bail!(
            "Rex {service} returned HTTP {}: {}",
            response.code.unwrap_or_default(),
            message.trim()
        );
    }
    ensure!(
        response
            .headers
            .iter()
            .any(|h| h.name.eq_ignore_ascii_case("upgrade")
                && h.value.eq_ignore_ascii_case(b"rex.bytes.v1")),
        "Unsupported Rex network stream upgrade"
    );
    Ok(stream)
}

async fn forward(
    mut local: impl AsyncRead + AsyncWrite + Unpin,
    mut network: impl AsyncRead + AsyncWrite + Unpin,
    head: &[u8],
) -> Result<()> {
    network.write_all(head).await?;
    #[cfg(unix)]
    tokio::io::copy_bidirectional(&mut local, &mut network).await?;
    #[cfg(windows)]
    {
        let (mut local_read, mut local_write) = tokio::io::split(&mut local);
        let (mut network_read, mut network_write) = tokio::io::split(&mut network);
        tokio::select! {
            result = tokio::io::copy(&mut local_read, &mut network_write) => result?,
            result = tokio::io::copy(&mut network_read, &mut local_write) => result?,
        };
    }
    Ok(())
}

async fn request_head(
    local: &mut (impl AsyncBufReadExt + Unpin),
    authority: &str,
    account: Option<&str>,
) -> Result<Vec<u8>> {
    let mut reader = local.take(HEADER_LIMIT as u64);
    let mut input = Vec::new();
    let request_line_len = reader.read_until(b'\n', &mut input).await?;
    ensure!(
        request_line_len > 2 && input.ends_with(b"\r\n"),
        "Invalid Rex HTTP request"
    );
    let mut header_count = 0;
    loop {
        let start = input.len();
        reader.read_until(b'\n', &mut input).await?;
        let line = &input[start..];
        ensure!(line.ends_with(b"\r\n"), "Invalid Rex HTTP request");
        if line == b"\r\n" {
            break;
        }
        header_count += 1;
    }

    let mut headers = vec![httparse::EMPTY_HEADER; header_count];
    let mut request = httparse::Request::new(&mut headers);
    ensure!(
        request.parse(&input).context("Invalid Rex HTTP request")?
            == httparse::Status::Complete(input.len()),
        "Invalid Rex HTTP request"
    );

    let (request_line, header_lines) = input.split_at(request_line_len);
    let mut output = Vec::with_capacity(input.len());
    output.extend_from_slice(request_line);
    let mut host = false;
    let mut protocol = false;
    for (header, line) in request
        .headers
        .iter()
        .zip(header_lines.split_inclusive(|&byte| byte == b'\n'))
    {
        if header.name.eq_ignore_ascii_case("Host") {
            ensure!(!host, "Rex request included multiple Host headers");
            host = true;
            output.extend_from_slice(b"Host: ");
            output.extend_from_slice(authority.as_bytes());
            output.extend_from_slice(b"\r\n");
        } else if header.name.eq_ignore_ascii_case("Sec-WebSocket-Protocol")
            && let Some(account) = account
        {
            ensure!(
                !protocol,
                "Rex request included multiple WebSocket protocol headers"
            );
            protocol = true;
            output.extend_from_slice(&line[..line.len() - 2]);
            output.extend_from_slice(b",rex.as.");
            output.extend_from_slice(account.as_bytes());
            output.extend_from_slice(b"\r\n");
        } else {
            output.extend_from_slice(line);
        }
    }
    ensure!(host, "Rex request did not include a Host header");
    ensure!(
        account.is_none() || protocol,
        "Rex account selection requires a WebSocket request"
    );
    output.extend_from_slice(b"\r\n");
    Ok(output)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::net::UnixStream;

    async fn read_head(input: &[u8], account: Option<&str>) -> Result<Vec<u8>> {
        let (mut client, local) = UnixStream::pair()?;
        let mut local = BufReader::new(local);
        let (_, head) = tokio::try_join!(
            async {
                client.write_all(input).await?;
                client.shutdown().await?;
                Ok(())
            },
            request_head(&mut local, "remote", account),
        )?;
        Ok(head)
    }

    #[tokio::test]
    async fn fragmented_head_preserves_buffered_and_later_websocket_bytes() -> Result<()> {
        let input = b"GET /api/data HTTP/1.1\r\nhOsT: local\r\nX-Other:\tvalue \t\r\nsEc-WebSocket-Protocol: rex.data\r\n\r\n";
        let buffered = b"\x82\x02\x00\xff";
        let later = b"\x82\x01\x01";
        let (mut client, local) = UnixStream::pair()?;
        let mut local = BufReader::with_capacity(input.len() - 1, local);
        client
            .write_all(&[input.as_slice(), buffered].concat())
            .await?;
        let head = request_head(&mut local, "remote:8443", Some("alpha")).await?;
        assert_eq!(local.buffer(), buffered);
        client.write_all(later).await?;
        client.shutdown().await?;

        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let network = TcpStream::connect(server.local_addr()?).await?;
        let (mut remote, _) = server.accept().await?;
        remote.shutdown().await?;
        let mut received = Vec::new();
        timeout(CONNECT_TIMEOUT, async {
            tokio::try_join!(forward(local, network, &head), async {
                remote.read_to_end(&mut received).await?;
                Ok(())
            })
        })
        .await??;
        assert_eq!(
            received,
            b"GET /api/data HTTP/1.1\r\nHost: remote:8443\r\nX-Other:\tvalue \t\r\nsEc-WebSocket-Protocol: rex.data,rex.as.alpha\r\n\r\n\x82\x02\x00\xff\x82\x01\x01"
        );
        Ok(())
    }

    #[tokio::test]
    async fn plugin_dial_upgrades_and_preserves_buffered_bytes() -> Result<()> {
        let (client, peer) = tokio::io::duplex(1024);
        let responder = tokio::spawn(async move {
            let mut peer = BufReader::new(peer);
            let mut request = String::new();
            loop {
                let n = peer.read_line(&mut request).await?;
                ensure!(n != 0, "Incomplete dial request");
                if request.ends_with("\r\n\r\n") {
                    break;
                }
            }
            assert_eq!(
                request,
                "GET /api/net/dial?address=studio%3A%2F%2Fwork HTTP/1.1\r\nHost: rex\r\nConnection: Upgrade\r\nUpgrade: rex.bytes.v1\r\n\r\n"
            );
            peer.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: rex.bytes.v1\r\n\r\nhello").await?;
            Ok::<_, anyhow::Error>(())
        });
        let mut stream = plugin_upgrade(client, "studio://work").await?;
        let mut data = [0; 5];
        stream.read_exact(&mut data).await?;
        assert_eq!(&data, b"hello");
        responder.await??;
        Ok(())
    }

    #[tokio::test]
    async fn paired_dial_uses_the_local_pairing_service() -> Result<()> {
        let (client, mut peer) = tokio::io::duplex(1024);
        let id = "0123456789abcdef0123456789abcdef";
        peer.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: rex.bytes.v1\r\n\r\nhello").await?;
        let mut stream = plugin_upgrade(client, &format!("pair://{id}")).await?;
        let mut request = String::new();
        BufReader::new(peer).read_line(&mut request).await?;
        assert_eq!(
            request,
            format!("GET /api/pairing/dial?server={id} HTTP/1.1\r\n")
        );
        let mut data = [0; 5];
        stream.read_exact(&mut data).await?;
        assert_eq!(&data, b"hello");
        Ok(())
    }

    #[tokio::test]
    async fn plugin_dial_reports_server_errors() -> Result<()> {
        let (client, mut peer) = tokio::io::duplex(1024);
        peer.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 16\r\n\r\nplugin not found")
            .await?;
        let error = plugin_upgrade(client, "studio://work").await.unwrap_err();
        assert!(error.to_string().contains("404: plugin not found"));
        Ok(())
    }

    #[tokio::test]
    async fn plugin_dial_decodes_sign_in_links() -> Result<()> {
        let (client, mut peer) = tokio::io::duplex(1024);
        let body = r#"{"error":"Sign in at https://login.example.test/auth?host=foo\u0026code=42","code":"network_plugin_unavailable"}"#;
        let reply = format!(
            "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        peer.write_all(reply.as_bytes()).await?;
        let error = plugin_upgrade(client, "foo://studio").await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Rex network plugin returned HTTP 409: Sign in at https://login.example.test/auth?host=foo&code=42"
        );
        Ok(())
    }

    #[tokio::test]
    async fn rejects_malformed_heads() -> Result<()> {
        for input in [
            b"GET / junk\r\nHost: local\r\n\r\n".as_slice(),
            b"GET / HTTP/1.1\r\nHost: local\r\nInvalid header: value\r\n\r\n",
            b"GET / HTTP/1.1\r\nHost: local\n\r\n",
            b"GET / HTTP/1.1\r\nHost: local\r\n",
            b"\r\nGET / HTTP/1.1\r\nHost: local\r\n\r\n",
        ] {
            let error = read_head(input, None)
                .await
                .err()
                .context("Accepted malformed head")?;
            assert_eq!(error.to_string(), "Invalid Rex HTTP request");
        }
        Ok(())
    }

    #[tokio::test]
    async fn enforces_the_request_head_limit() -> Result<()> {
        let mut input = b"GET / HTTP/1.1\r\nHost: local\r\n".to_vec();
        input.extend_from_slice(&b"X: a\r\n".repeat(256));
        input.extend_from_slice(b"X-Padding: ");
        input.resize(HEADER_LIMIT - 4, b'a');
        input.extend_from_slice(b"\r\n\r\n");
        assert_eq!(read_head(&input, None).await?.len(), HEADER_LIMIT + 1);
        input.insert(HEADER_LIMIT - 4, b'a');
        assert!(read_head(&input, None).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn requires_one_host_and_one_protocol_header_for_account_selection() -> Result<()> {
        let head = b"GET / HTTP/1.1\r\nHost: local\r\n\r\n";
        let protocols = b"GET / HTTP/1.1\r\nHost: local\r\nSec-WebSocket-Protocol: rex.control\r\nsec-websocket-protocol: rex.data\r\n\r\n";
        for (input, account, message) in [
            (
                b"GET / HTTP/1.1\r\n\r\n".as_slice(),
                None,
                "Rex request did not include a Host header",
            ),
            (
                b"GET / HTTP/1.1\r\nHost: local\r\nhOsT: other\r\n\r\n",
                None,
                "Rex request included multiple Host headers",
            ),
            (
                head,
                Some("alpha"),
                "Rex account selection requires a WebSocket request",
            ),
            (
                protocols,
                Some("alpha"),
                "Rex request included multiple WebSocket protocol headers",
            ),
        ] {
            let error = read_head(input, account)
                .await
                .err()
                .context("Accepted invalid headers")?;
            assert_eq!(error.to_string(), message);
        }
        assert_eq!(
            read_head(protocols, None).await?,
            b"GET / HTTP/1.1\r\nHost: remote\r\nSec-WebSocket-Protocol: rex.control\r\nsec-websocket-protocol: rex.data\r\n\r\n"
        );
        Ok(())
    }

    #[tokio::test]
    async fn remote_web_socket_uses_short_tcp_failure_detection() -> Result<()> {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = WebEndpoint::new(&format!("http://{}", server.local_addr()?))?;
        let stream = endpoint.connect().await?;
        assert!(stream.nodelay()?);
        assert!(sockopt::socket_keepalive(&stream)?);
        assert_eq!(sockopt::tcp_keepidle(&stream)?, Duration::from_secs(15));
        assert_eq!(sockopt::tcp_keepintvl(&stream)?, Duration::from_secs(5));
        assert_eq!(sockopt::tcp_keepcnt(&stream)?, 3);
        #[cfg(target_os = "linux")]
        assert_eq!(sockopt::tcp_user_timeout(&stream)?, 30_000);
        Ok(())
    }
}
