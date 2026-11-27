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
