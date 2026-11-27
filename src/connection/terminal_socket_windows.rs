use super::{
    Socket, TERMINAL,
    terminal_plain::{close_plain, data_welcome, receive_plain},
};
use anyhow::Result;
use futures_util::SinkExt;
use std::path::Path;
use tokio_tungstenite::tungstenite::{Bytes, Message};

pub(super) struct TerminalSocket(Socket);

impl TerminalSocket {
    pub(super) async fn open(path: &Path, _: bool) -> Result<Self> {
        Ok(Self(super::upgrade(path, "/api/data", TERMINAL).await?))
    }

    pub(super) async fn hello(&mut self, message: Vec<u8>) -> Result<Bytes> {
        self.0.send(Message::Binary(message.into())).await?;
        data_welcome(self.receive().await?)
    }

    pub(super) async fn receive(&mut self) -> Result<Option<Message>> {
        receive_plain(&mut self.0).await
    }

    pub(super) async fn close(&mut self) -> Result<()> {
        close_plain(&mut self.0).await
    }
}
