use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::UnixStream;
pub use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{
        handshake::server::{Request, Response},
        http::{HeaderValue, header::SEC_WEBSOCKET_PROTOCOL},
    },
};

pub async fn accept(stream: UnixStream, maximum: u64) -> Result<WebSocketStream<UnixStream>> {
    #[expect(
        clippy::result_large_err,
        reason = "The WebSocket handshake callback uses Tungstenite's error type"
    )]
    let mut socket = accept_hdr_async(stream, |request: &Request, mut response: Response| {
        assert_eq!(request.uri().path(), "/api/control");
        response.headers_mut().insert(
            SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static("rex.control.v1"),
        );
        Ok(response)
    })
    .await?;
    let hello = socket.next().await.context("client hello")??;
    let hello: Value = serde_json::from_slice(&hello.into_data())?;
    ensure!(hello["type"] == "hello", "expected a control hello");
    let revision = hello["api_revision"].as_u64().unwrap_or(0).min(maximum);
    socket
        .send(Message::text(
            json!({"type":"welcome", "protocol":"rex.control.v1", "api_revision":revision})
                .to_string(),
        ))
        .await?;
    Ok(socket)
}
