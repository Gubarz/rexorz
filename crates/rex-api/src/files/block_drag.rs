use super::*;
use std::{path::Component, sync::Arc};
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct DropEndpoint {
    pub socket: PathBuf,
    pub session: String,
    pub block: String,
    pub host_id: Option<String>,
}

pub struct DragOffer {
    source: DropEndpoint,
    control: Mutex<Socket>,
    items: Vec<Value>,
}

impl DragOffer {
    pub async fn from_cell(source: DropEndpoint, cell: (u16, u16)) -> Result<Arc<Self>> {
        let mut files = Files::open(&source.socket, &source.session, &source.block).await?;
        let (_, reply) = timeout(WAIT, request_with_events(&mut files.control, "drag","block.method",
            json!({"session_id":source.session, "block_id":source.block, "method":"drag","args":{"at":{"x":cell.0,"y":cell.1}}}), |_|{})).await??;
        let items: Option<Vec<Value>> = serde_json::from_value(reply["items"].clone())?;
        Ok(Arc::new(Self {
            control: Mutex::new(files.control),
            source,
            items: items.unwrap_or_default(),
        }))
    }

    async fn read_item(&self, item: &Value) -> Result<Socket> {
        let data_ref = item["ref"]
            .as_str()
            .context("Rex supplied no data for that item")?;
        let mut control = self.control.lock().await;
        let (_, ticket)=timeout(WAIT,request_with_events(&mut control,"drag-data","data.connect",
            json!({"session_id":self.source.session,"block_id":self.source.block,"data_ref_id":data_ref,"subprotocol":PROTOCOL}), |_|{})).await??;
        timeout(WAIT, bytes(&self.source.socket, &ticket["ticket"])).await?
    }

    pub async fn drop_on(
        &self,
        target: DropEndpoint,
        accepts: &[String],
        at: (u16, u16),
    ) -> Result<()> {
        ensure!(
            !self.items.is_empty(),
            "Drag a file or folder from the file browser."
        );
        if accepts.is_empty() {
            let mut receiver = Files::open(&target.socket, &target.session, &target.block).await?;
            ensure!(
                matches!(receiver.upload_target().await?, UploadTarget::Terminal),
                "This pane does not accept the selected items."
            );
            ensure!(
                self.items.iter().all(|item| item["kind"] == "file"),
                "{FILES_ONLY}"
            );
            // Browser streams are tar archives. Terminal uploads take the unpacked file bytes.
            let dir = tempfile::tempdir()?;
            let paths = self.export_files(dir.path(), |_| {}).await?;
            return upload_regular_files(&target.socket, &mut receiver, &paths, 1, |_, _| {}).await;
        }
        let same_host = self
            .source
            .host_id
            .as_deref()
            .is_some_and(|id| !id.is_empty() && Some(id) == target.host_id.as_deref());
        let mut items = vec![];
        for item in &self.items {
            ensure!(
                accepts
                    .iter()
                    .any(|kind| item["kind"] == *kind || item["mime"] == *kind),
                "This pane does not accept the selected items"
            );
            let mut metadata = item.as_object().context("Invalid drag item")?.clone();
            metadata.remove("ref");
            if !same_host {
                metadata.remove("path");
            }
            items.push(metadata);
        }
        let mut receiver = Files::open(&target.socket, &target.session, &target.block).await?;
        for request in receiver
            .request_drop(json!({"items":items,"at":{"x":at.0,"y":at.1}}))
            .await?
        {
            let item = self
                .items
                .get(request.item)
                .context("Rex requested an unknown item")?;
            let source = self.read_item(item).await?;
            let ticket = receiver.drop_ticket(&request.r#ref).await?;
            let (input, mut output) = tokio::io::duplex(128 * 1024);
            tokio::try_join!(
                async move { receive(source, &mut output, |_| {}).await },
                send_file(target.socket.clone(), ticket, input, None, |_| {})
            )?;
        }
        Ok(())
    }

    pub fn first_name(&self) -> Option<&str> {
        self.items.first()?.get("name")?.as_str()
    }

    pub async fn export_files(
        &self,
        root: &Path,
        mut progress: impl FnMut(u64),
    ) -> Result<Vec<PathBuf>> {
        let mut dir = tempfile::tempdir_in(root)?;
        let mut bytes = 0;
        let mut paths = vec![];
        for item in &self.items {
            let name = item["name"]
                .as_str()
                .context("The item has no file name")?
                .to_owned();
            ensure!(
                Path::new(&name).file_name().and_then(|n| n.to_str()) == Some(&name),
                "Invalid drag item name"
            );
            let target = dir.path().join(&name);
            ensure!(!target.exists(), "Duplicate drag item name");
            let source = self.read_item(item).await?;
            let mut archive = tokio::fs::File::from_std(tempfile::tempfile()?);
            receive(source, &mut archive, |n| {
                bytes += n;
                progress(bytes);
            })
            .await?;
            let mut archive = archive.into_std().await;
            // A cancelled export must keep its staging directory alive until extraction stops.
            dir = tokio::task::spawn_blocking(move || {
                use std::io::Seek;
                archive.rewind()?;
                unpack_item(archive, dir.path(), &name)?;
                Ok::<_, crate::ApiError>(dir)
            })
            .await??;
            paths.push(target);
        }
        if !paths.is_empty() {
            let _ = dir.keep();
        }
        Ok(paths)
    }
}

fn unpack_item(archive: impl std::io::Read, destination: &Path, name: &str) -> Result<()> {
    for entry in tar::Archive::new(archive).entries()? {
        let mut entry = entry?;
        let path = entry.path()?;
        ensure!(
            path.components().next() == Some(Component::Normal(name.as_ref()))
                && path.components().all(|c| matches!(c, Component::Normal(_))),
            "Unexpected path in drag stream"
        );
        ensure!(
            entry.header().entry_type().is_file() || entry.header().entry_type().is_dir(),
            "This drag contains an unsupported file type"
        );
        ensure!(entry.unpack_in(destination)?, "Could not extract drag item");
    }
    ensure!(
        destination.join(name).exists(),
        "Rex returned an empty drag archive"
    );
    Ok(())
}

async fn receive(
    mut source: Socket,
    output: &mut (impl tokio::io::AsyncWrite + Unpin),
    mut progress: impl FnMut(u64),
) -> Result<()> {
    let mut eof = false;
    loop {
        match timeout(WAIT, source.next()).await?.transpose()? {
            Some(Message::Binary(bytes)) if !eof => {
                eof = bytes.is_empty();
                if !eof {
                    output.write_all(&bytes).await?;
                    progress(bytes.len() as u64);
                }
            }
            Some(Message::Close(Some(frame))) if eof && u16::from(frame.code) == 1000 => {
                return Ok(());
            }
            Some(Message::Ping(_)) => timeout(WAIT, source.flush()).await??,
            Some(Message::Pong(_)) => (),
            _ => bail!("Incomplete Rex drag stream"),
        }
    }
}
