use super::{
    DataInterruption, TERMINAL,
    terminal_plain::{close_plain, data_welcome, receive_plain},
};
use crate::Result;
use crate::error::{Context, bail, ensure};
use futures_util::{Sink, SinkExt};
use std::{future::poll_fn, path::Path, pin::Pin, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Bytes, Message,
        client::IntoClientRequest,
        handshake::{
            client::{Response, generate_request},
            derive_accept_key,
            machine::TryParse,
        },
        http::{
            HeaderMap, HeaderValue, StatusCode,
            header::{
                CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_PROTOCOL,
                UPGRADE,
            },
        },
        protocol::{CloseFrame, Role},
    },
};
use yawc::{Frame, Options, WebSocket, WebSocketError, frame::OpCode};

const OFFER: &str = "permessage-deflate; client_no_context_takeover; server_no_context_takeover";
const MAX_HEADER_BYTES: u64 = 16 << 10;
const MAX_FRAME_BYTES: usize = 16 << 20;
const MAX_MESSAGE_BYTES: usize = 64 << 20;
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

type Transport = BufReader<UnixStream>;

pub(super) enum TerminalSocket {
    Local(Box<super::Socket>),
    Plain(Box<WebSocketStream<Transport>>),
    Deflate(Box<DeflateSocket>),
}

pub(super) struct DeflateSocket {
    socket: WebSocket<Transport>,
    peer: UnixStream,
    received_close: bool,
}

impl DeflateSocket {
    async fn flush_control(&mut self) -> Result<()> {
        timeout(FLUSH_TIMEOUT, async {
            poll_fn(|cx| Pin::new(&mut self.socket).poll_ready(cx)).await?;
            self.socket.flush().await
        })
        .await
        .map_err(|error| crate::ApiError::from(error).interrupted(DataInterruption::Resume))?
        .map_err(|error| crate::ApiError::from(error).interrupted(DataInterruption::Resume))
    }
}

impl TerminalSocket {
    pub(super) async fn open(path: &Path, compression: bool) -> Result<Self> {
        if !compression {
            return Ok(Self::Local(Box::new(
                super::upgrade(path, "/api/data", TERMINAL).await?,
            )));
        }

        let stream = UnixStream::connect(path)
            .await
            .with_context(|| format!("connecting to {}", path.display()))?;
        let mut stream = BufReader::with_capacity(4096, stream);
        let mut request = "ws://localhost/api/data".into_client_request()?;
        request
            .headers_mut()
            .insert(SEC_WEBSOCKET_PROTOCOL, TERMINAL.parse()?);
        request
            .headers_mut()
            .insert(SEC_WEBSOCKET_EXTENSIONS, OFFER.parse()?);
        let (request, key) = generate_request(request)?;
        stream.write_all(&request).await?;

        let mut reader = (&mut stream).take(MAX_HEADER_BYTES);
        let mut head = Vec::with_capacity(512);
        loop {
            let read = reader.read_until(b'\n', &mut head).await?;
            ensure!(reader.limit() != 0, "oversized Rex terminal upgrade");
            if read == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
            }
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
        }

        let (used, reply) =
            Response::try_parse(&head)?.context("incomplete Rex terminal upgrade")?;
        ensure!(used == head.len(), "invalid Rex terminal upgrade");
        ensure!(
            reply.status() == StatusCode::SWITCHING_PROTOCOLS,
            "Rex terminal upgrade returned HTTP {}",
            reply.status()
        );
        let headers = reply.headers();
        ensure!(
            headers
                .get(UPGRADE)
                .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket")),
            "Rex did not upgrade to WebSocket"
        );
        ensure!(
            headers
                .get_all(CONNECTION)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .flat_map(|value| value.split(','))
                .any(|value| value.trim().eq_ignore_ascii_case("upgrade")),
            "Rex did not return a WebSocket upgrade connection"
        );
        ensure!(
            headers
                .get_all(SEC_WEBSOCKET_ACCEPT)
                .iter()
                .eq(std::iter::once(
                    &derive_accept_key(key.as_bytes()).parse::<HeaderValue>()?
                )),
            "invalid Rex WebSocket accept key"
        );
        ensure!(
            headers
                .get_all(SEC_WEBSOCKET_PROTOCOL)
                .iter()
                .eq(std::iter::once(&HeaderValue::from_static(TERMINAL))),
            "server did not agree to {TERMINAL}"
        );

        let Some(extension) = accepted_extension(headers)? else {
            return Ok(Self::Plain(Box::new(
                WebSocketStream::from_raw_socket(stream, Role::Client, None).await,
            )));
        };
        let peer_close = std::os::unix::net::UnixStream::from(rustix::io::dup(stream.get_ref())?);
        let peer_close = UnixStream::from_std(peer_close)?;
        let options = Options::default()
            .with_limits(MAX_FRAME_BYTES + 1, MAX_MESSAGE_BYTES + 1)
            .with_low_latency_compression()
            .with_compression_threshold(usize::MAX);
        let socket = WebSocket::from_stream_with_extensions(
            stream,
            yawc::Role::Client,
            Some(extension),
            options,
        )?;
        Ok(Self::Deflate(Box::new(DeflateSocket {
            socket,
            peer: peer_close,
            received_close: false,
        })))
    }

    pub(super) async fn hello(&mut self, message: Vec<u8>) -> Result<Bytes> {
        let bytes: Bytes = message.into();
        match self {
            Self::Local(socket) => socket.send(Message::Binary(bytes)).await?,
            Self::Plain(socket) => socket.send(Message::Binary(bytes)).await?,
            Self::Deflate(deflate) => deflate.socket.send(Frame::binary(bytes)).await?,
        }
        data_welcome(self.receive().await?)
    }

    pub(super) async fn receive(&mut self) -> Result<Option<Message>> {
        match self {
            Self::Local(socket) => receive_plain(socket).await,
            Self::Plain(socket) => receive_plain(socket).await,
            Self::Deflate(deflate) => loop {
                let frame = match deflate.socket.next_frame().await {
                    Ok(frame) => frame,
                    Err(e) if e.is_closed() || e.is_io_error() => {
                        return Err(crate::ApiError::from(e).interrupted(DataInterruption::Resume));
                    }
                    Err(e) => return Err(e.into()),
                };
                match frame.opcode() {
                    OpCode::Binary => return Ok(Some(Message::Binary(frame.into_payload()))),
                    OpCode::Ping => deflate.flush_control().await?,
                    OpCode::Pong => (),
                    OpCode::Close => {
                        let reason = frame.close_reason()?.unwrap_or_default().to_owned().into();
                        let close = frame.close_code().map(|code| CloseFrame {
                            code: u16::from(code).into(),
                            reason,
                        });
                        deflate.received_close = true;
                        let _ = deflate.flush_control().await;
                        return Ok(Some(Message::Close(close)));
                    }
                    _ => bail!("unexpected message on Rex terminal data stream"),
                }
            },
        }
    }

    pub(super) async fn close(&mut self) -> Result<()> {
        match self {
            Self::Local(socket) => close_plain(socket).await,
            Self::Plain(socket) => close_plain(socket).await,
            Self::Deflate(deflate) => {
                if !deflate.received_close {
                    if let Err(error) = deflate
                        .socket
                        .send(Frame::close(yawc::close::CloseCode::Normal, b""))
                        .await
                        && !error.is_closed()
                    {
                        return Err(error.into());
                    }
                    loop {
                        match deflate.socket.next_frame().await {
                            Ok(frame) if frame.opcode() == OpCode::Close => break,
                            Ok(_) => (),
                            Err(WebSocketError::ConnectionClosed) => break,
                            Err(error) => return Err(error.into()),
                        }
                    }
                }
                // Rex may still have the old stream registered until it closes the transport.
                while deflate.peer.read(&mut [0; 4096]).await? != 0 {}
                Ok(())
            }
        }
    }
}

fn accepted_extension(headers: &HeaderMap) -> Result<Option<&str>> {
    let mut extensions = headers.get_all(SEC_WEBSOCKET_EXTENSIONS).iter();
    let Some(extension) = extensions.next() else {
        return Ok(None);
    };
    let mut parts = extension.to_str()?.split(';').map(str::trim);
    ensure!(
        extensions.next().is_none() && parts.next() == Some("permessage-deflate"),
        "invalid Rex terminal WebSocket extension"
    );
    let mut client = false;
    let mut server = false;
    for parameter in parts {
        match parameter {
            "client_no_context_takeover" if !client => client = true,
            "server_no_context_takeover" if !server => server = true,
            _ => bail!("unexpected Rex terminal compression parameter"),
        }
    }
    Ok(Some(extension.to_str()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compress, Compression, FlushCompress};
    use futures_util::StreamExt;
    use tokio::net::UnixListener;
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::handshake::server::{Callback, ErrorResponse, Request, Response},
    };

    struct TerminalUpgrade(bool);

    impl Callback for TerminalUpgrade {
        fn on_request(
            self,
            request: &Request,
            mut reply: Response,
        ) -> std::result::Result<Response, ErrorResponse> {
            assert_eq!(
                request
                    .headers()
                    .get(SEC_WEBSOCKET_EXTENSIONS)
                    .and_then(|value| value.to_str().ok()),
                Some(OFFER)
            );
            reply
                .headers_mut()
                .insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(TERMINAL));
            if self.0 {
                reply
                    .headers_mut()
                    .insert(SEC_WEBSOCKET_EXTENSIONS, HeaderValue::from_static(OFFER));
            }
            Ok(reply)
        }
    }

    fn deflate(clear: &[u8]) -> Result<Vec<u8>> {
        let mut stream = Compress::new(Compression::fast(), false);
        let mut payload = Vec::with_capacity(clear.len() + 1024);
        stream
            .compress_vec(clear, &mut payload, FlushCompress::Sync)
            .map_err(std::io::Error::other)?;
        ensure!(
            stream.total_in() as usize == clear.len(),
            "test compression did not consume all input"
        );
        ensure!(
            payload.ends_with(&[0, 0, 255, 255]),
            "test compression did not flush"
        );
        payload.truncate(payload.len() - 4);
        Ok(payload)
    }

    async fn write_frame(transport: &mut UnixStream, flags: u8, payload: &[u8]) -> Result<()> {
        transport.write_u8(flags).await?;
        match payload.len() {
            size @ 0..=125 => transport.write_u8(size as u8).await?,
            size @ 126..=65_535 => {
                transport.write_u8(126).await?;
                transport.write_u16(size as u16).await?;
            }
            size => {
                transport.write_u8(127).await?;
                transport.write_u64(size as u64).await?;
            }
        }
        transport.write_all(payload).await?;
        Ok(())
    }

    #[tokio::test]
    async fn receives_reset_fragmented_deflate_and_interleaved_ping() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("terminal.sock");
        let listener = UnixListener::bind(&path)?;
        let image_payload = b"\x89PNG\r\n\x1a\n".repeat(400);
        let server = async {
            let (raw, _) = listener.accept().await?;
            let mut peer = accept_hdr_async(raw, TerminalUpgrade(true)).await?;
            assert!(matches!(peer.next().await, Some(Ok(Message::Binary(_)))));
            let mut welcome = [0; 32];
            welcome[0] = 0x81;
            welcome[24] = 1;
            let transport = peer.get_mut();
            write_frame(transport, 0xc2, &deflate(&welcome)?).await?;
            let compressed = deflate(&image_payload)?;
            let (first, rest) = compressed.split_at(compressed.len() / 2);
            write_frame(transport, 0x42, first).await?;
            write_frame(transport, 0x89, b"p").await?;
            assert_eq!(
                peer.next().await.transpose()?,
                Some(Message::Pong(Bytes::from_static(b"p")))
            );
            let transport = peer.get_mut();
            write_frame(transport, 0x80, rest).await?;
            write_frame(transport, 0x82, b"live raw output").await?;
            assert!(matches!(peer.next().await, Some(Ok(Message::Close(_)))));
            let _ = peer.flush().await;
            Ok::<_, crate::ApiError>(())
        };
        let client = async {
            let mut socket = TerminalSocket::open(&path, true).await?;
            assert!(matches!(socket, TerminalSocket::Deflate(..)));
            assert_eq!(socket.hello(vec![1; 17]).await?.len(), 32);
            assert_eq!(
                socket.receive().await?,
                Some(Message::Binary(Bytes::copy_from_slice(&image_payload)))
            );
            assert_eq!(
                socket.receive().await?,
                Some(Message::Binary(Bytes::from_static(b"live raw output")))
            );
            socket.close().await
        };
        timeout(Duration::from_secs(3), async {
            tokio::try_join!(server, client)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn missing_compression_response_keeps_plain_websocket() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("terminal.sock");
        let listener = UnixListener::bind(&path)?;
        let server = async {
            let (raw, _) = listener.accept().await?;
            let mut socket = accept_hdr_async(raw, TerminalUpgrade(false)).await?;
            socket
                .send(Message::Binary(Bytes::from_static(b"plain")))
                .await?;
            Ok::<_, crate::ApiError>(())
        };
        let client = async {
            let mut socket = TerminalSocket::open(&path, true).await?;
            assert!(matches!(socket, TerminalSocket::Plain(_)));
            assert_eq!(
                socket.receive().await?,
                Some(Message::Binary(Bytes::from_static(b"plain")))
            );
            Ok(())
        };
        timeout(Duration::from_secs(3), async {
            tokio::try_join!(server, client)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn inflation_is_limited_before_delivery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("terminal.sock");
        let listener = UnixListener::bind(&path)?;
        let server = async {
            let (raw, _) = listener.accept().await?;
            let mut peer = accept_hdr_async(raw, TerminalUpgrade(true)).await?;
            let oversized = deflate(&vec![b'x'; MAX_FRAME_BYTES + 1])?;
            assert!(oversized.len() < MAX_FRAME_BYTES);
            write_frame(peer.get_mut(), 0xc2, &oversized).await
        };
        let client = async {
            let mut socket = TerminalSocket::open(&path, true).await?;
            let error = socket
                .receive()
                .await
                .err()
                .context("oversized data was delivered")?;
            assert!(matches!(
                error.without_context(),
                crate::ApiError::CompressedWebSocket(source) if matches!(source.as_ref(), WebSocketError::FrameTooLarge)
            ));
            Ok(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(server, client)
        })
        .await??;
        Ok(())
    }
}
