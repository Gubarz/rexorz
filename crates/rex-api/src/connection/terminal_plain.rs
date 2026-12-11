use super::DataInterruption;
use crate::Result;
use crate::error::bail;
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::time::timeout;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Bytes, Error, Message,
        error::ProtocolError,
        protocol::{CloseFrame, frame::coding::CloseCode},
    },
};

const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) fn data_welcome(message: Option<Message>) -> Result<Bytes> {
    match message {
        Some(Message::Binary(welcome)) => super::validate_data_welcome(welcome),
        None | Some(Message::Close(_)) => Err(DataInterruption::Resume.into()),
        _ => bail!("expected Rex binary data welcome"),
    }
}

pub(super) async fn receive_plain<S>(socket: &mut WebSocketStream<S>) -> Result<Option<Message>>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        match socket.next().await {
            Some(Ok(Message::Ping(_))) => {
                timeout(FLUSH_TIMEOUT, socket.flush())
                    .await
                    .map_err(|error| {
                        crate::ApiError::from(error).interrupted(DataInterruption::Resume)
                    })?
                    .map_err(|error| {
                        crate::ApiError::from(error).interrupted(DataInterruption::Resume)
                    })?;
            }
            Some(Ok(Message::Pong(_))) => (),
            Some(Ok(message)) => return Ok(Some(message)),
            None | Some(Err(Error::ConnectionClosed | Error::AlreadyClosed)) => return Ok(None),
            Some(Err(
                error @ (Error::Io(_)
                | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)),
            )) => {
                return Err(crate::ApiError::from(error).interrupted(DataInterruption::Resume));
            }
            Some(Err(error)) => return Err(error.into()),
        }
    }
}

pub(super) async fn close_plain<S>(socket: &mut WebSocketStream<S>) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let frame = CloseFrame {
        code: CloseCode::Normal,
        reason: "".into(),
    };
    match socket.close(Some(frame)).await {
        Ok(()) => (),
        Err(Error::Protocol(ProtocolError::SendAfterClosing)) => socket.flush().await?,
        Err(error) if disconnected(&error) => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    while let Some(message) = socket.next().await {
        match message {
            Err(error) if disconnected(&error) => break,
            Ok(_) => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn disconnected(error: &Error) -> bool {
    #[cfg(windows)]
    if let Error::Io(error) = error {
        use windows_sys::Win32::Foundation::{
            ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED,
        };
        if error.raw_os_error().is_some_and(|code| {
            [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED].contains(&(code as u32))
        }) {
            return true;
        }
    }
    matches!(error, Error::AlreadyClosed | Error::ConnectionClosed)
}
