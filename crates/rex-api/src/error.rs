use crate::connection::{DataInterruption, RequestRejected};
use std::{error::Error, fmt, io};
use tokio_tungstenite::tungstenite::{Error as WebSocketError, error::ProtocolError};

pub type Result<T> = std::result::Result<T, ApiError>;

/// A Rex request, transport, or protocol failure.
#[derive(Debug)]
#[non_exhaustive]
pub enum ApiError {
    Rejected(Box<RequestRejected>),
    Io(io::Error),
    Timeout,
    Closed,
    Json(serde_json::Error),
    WebSocket(Box<WebSocketError>),
    #[cfg(unix)]
    CompressedWebSocket(Box<yawc::WebSocketError>),
    Task(tokio::task::JoinError),
    Encoding(Box<dyn Error + Send + Sync>),
    TerminalData(Box<Self>),
    Interrupted {
        interruption: DataInterruption,
        source: Option<Box<Self>>,
    },
    DownloadCancelled,
    Protocol(String),
    Context {
        message: String,
        source: Box<Self>,
    },
}

impl ApiError {
    /// Return the underlying category through any operation context.
    pub fn without_context(&self) -> &Self {
        let mut error = self;
        while let Self::Context { source, .. } = error {
            error = source;
        }
        error
    }

    pub fn rejection(&self) -> Option<&RequestRejected> {
        match self.without_context() {
            Self::Rejected(rejection) => Some(rejection),
            _ => None,
        }
    }

    pub fn io_kind(&self) -> Option<io::ErrorKind> {
        match self.without_context() {
            Self::Io(error) => Some(error.kind()),
            Self::WebSocket(error) => match error.as_ref() {
                WebSocketError::Io(error) => Some(error.kind()),
                _ => None,
            },
            Self::TerminalData(source)
            | Self::Interrupted {
                source: Some(source),
                ..
            } => source.io_kind(),
            _ => None,
        }
    }

    pub fn data_interruption(&self) -> Option<DataInterruption> {
        match self.without_context() {
            Self::Interrupted { interruption, .. } => Some(*interruption),
            _ => None,
        }
    }

    pub fn can_retry_terminal_data(&self) -> bool {
        let Self::TerminalData(source) = self.without_context() else {
            return false;
        };
        matches!(
            source.without_context(),
            Self::Io(_) | Self::Timeout | Self::Interrupted { .. }
        ) || matches!(source.without_context(), Self::WebSocket(error) if matches!(
            error.as_ref(), WebSocketError::Io(_) | WebSocketError::Protocol(ProtocolError::ResetWithoutClosingHandshake)
        ))
    }

    pub(crate) fn with_context(self, message: impl Into<String>) -> Self {
        Self::Context {
            message: message.into(),
            source: Box::new(self),
        }
    }

    pub(crate) fn interrupted(self, interruption: DataInterruption) -> Self {
        Self::Interrupted {
            interruption,
            source: Some(Box::new(self)),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "{error}"),
            Self::Timeout => f.write_str("deadline has elapsed"),
            Self::Closed => f.write_str("Rex connection closed"),
            Self::Json(error) => write!(f, "{error}"),
            Self::WebSocket(error) => write!(f, "{error}"),
            #[cfg(unix)]
            Self::CompressedWebSocket(error) => write!(f, "{error}"),
            Self::Task(error) => write!(f, "{error}"),
            Self::Encoding(error) => write!(f, "{error}"),
            Self::TerminalData(source) => {
                context_message(f, "opening Rex terminal data stream", source)
            }
            Self::Interrupted {
                interruption,
                source,
            } => match source {
                Some(source) if f.alternate() => write!(f, "{interruption}: {source:#}"),
                _ => write!(f, "{interruption}"),
            },
            Self::DownloadCancelled => f.write_str("Download cancelled"),
            Self::Protocol(message) => f.write_str(message),
            Self::Context { message, source } => context_message(f, message, source),
        }
    }
}

fn context_message(f: &mut fmt::Formatter<'_>, message: &str, source: &ApiError) -> fmt::Result {
    if f.alternate() {
        write!(f, "{message}: {source:#}")
    } else {
        f.write_str(message)
    }
}

impl Error for ApiError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => error.source(),
            Self::Json(error) => error.source(),
            Self::WebSocket(error) => error.source(),
            #[cfg(unix)]
            Self::CompressedWebSocket(error) => error.source(),
            Self::Task(error) => error.source(),
            Self::Encoding(error) => error.source(),
            Self::TerminalData(source)
            | Self::Context { source, .. }
            | Self::Interrupted {
                source: Some(source),
                ..
            } => Some(source.as_ref()),
            _ => None,
        }
    }
}

macro_rules! from_error {
    ($source:ty, $variant:ident) => {
        impl From<$source> for ApiError {
            fn from(error: $source) -> Self {
                Self::$variant(error.into())
            }
        }
    };
}

from_error!(RequestRejected, Rejected);
from_error!(io::Error, Io);
from_error!(serde_json::Error, Json);
from_error!(WebSocketError, WebSocket);
#[cfg(unix)]
from_error!(yawc::WebSocketError, CompressedWebSocket);
from_error!(tokio::task::JoinError, Task);
from_error!(std::array::TryFromSliceError, Encoding);
from_error!(base64::DecodeError, Encoding);
from_error!(
    tokio_tungstenite::tungstenite::http::header::ToStrError,
    Encoding
);
from_error!(
    tokio_tungstenite::tungstenite::http::header::InvalidHeaderValue,
    Encoding
);

impl From<tokio::time::error::Elapsed> for ApiError {
    fn from(_: tokio::time::error::Elapsed) -> Self {
        Self::Timeout
    }
}

impl From<tokio::sync::oneshot::error::RecvError> for ApiError {
    fn from(_: tokio::sync::oneshot::error::RecvError) -> Self {
        Self::Closed
    }
}

impl From<tempfile::PersistError> for ApiError {
    fn from(error: tempfile::PersistError) -> Self {
        Self::Io(error.error)
    }
}

#[cfg(unix)]
impl From<rustix::io::Errno> for ApiError {
    fn from(error: rustix::io::Errno) -> Self {
        Self::Io(error.into())
    }
}

impl From<DataInterruption> for ApiError {
    fn from(interruption: DataInterruption) -> Self {
        Self::Interrupted {
            interruption,
            source: None,
        }
    }
}

pub(crate) trait Context<T> {
    fn context(self, message: impl Into<String>) -> Result<T>;
    fn with_context(self, message: impl FnOnce() -> String) -> Result<T>;
}

impl<T, E: Into<ApiError>> Context<T> for std::result::Result<T, E> {
    fn context(self, message: impl Into<String>) -> Result<T> {
        self.map_err(|error| error.into().with_context(message))
    }

    fn with_context(self, message: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|error| error.into().with_context(message()))
    }
}

impl<T> Context<T> for Option<T> {
    fn context(self, message: impl Into<String>) -> Result<T> {
        self.ok_or_else(|| ApiError::Protocol(message.into()))
    }

    fn with_context(self, message: impl FnOnce() -> String) -> Result<T> {
        self.ok_or_else(|| ApiError::Protocol(message()))
    }
}

macro_rules! protocol_error {
    ($($message:tt)*) => { $crate::ApiError::Protocol(format!($($message)*)) };
}

macro_rules! bail {
    ($($message:tt)*) => { return Err($crate::error::protocol_error!($($message)*)) };
}

macro_rules! ensure {
    ($condition:expr, $($message:tt)*) => {
        if !$condition {
            $crate::error::bail!($($message)*);
        }
    };
}

pub(crate) use {bail, ensure, protocol_error};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_preserves_rejections_and_io_kinds() -> Result<()> {
        let rejected =
            Result::<()>::Err(RequestRejected::local("stale_target", "Pane closed").into())
                .context("activate pane")
                .with_context(|| "restore navigation".into())
                .err()
                .context("expected a rejection")?;
        assert_eq!(
            rejected.rejection().map(RequestRejected::code),
            Some("stale_target")
        );
        assert!(format!("{rejected:#}").contains("Pane closed"));

        let io = ApiError::from(io::Error::from(io::ErrorKind::NotFound))
            .with_context("connect to the Rex socket");
        assert_eq!(io.io_kind(), Some(io::ErrorKind::NotFound));
        let data = ApiError::TerminalData(Box::new(io)).with_context("open pane");
        assert!(data.can_retry_terminal_data());
        assert_eq!(data.io_kind(), Some(io::ErrorKind::NotFound));
        Ok(())
    }
}
