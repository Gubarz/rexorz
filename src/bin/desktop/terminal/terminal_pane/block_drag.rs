use super::*;
use crate::presentation::Chrome;
use futures_util::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use rex_api::{
    files::block_drag::{DragOffer, DropEndpoint},
    workspace::WorkspaceBlock,
};

#[derive(Default)]
pub(crate) struct Capabilities {
    source: bool,
    text_viewer: bool,
    accepts: Vec<String>,
    host_id: Option<String>,
}

impl Capabilities {
    fn text_viewer(block: &WorkspaceBlock) -> bool {
        block.flavor == "com.superlogical.viewer.file"
            && block.drop.iter().any(|kind| kind == "text/plain")
    }

    pub(crate) fn matches(&self, block: &WorkspaceBlock) -> bool {
        self.text_viewer == Self::text_viewer(block)
            && self.source == block.drag
            && self.accepts == block.drop
            && self.host_id == block.host_id
    }
    pub(crate) fn update(&mut self, block: &WorkspaceBlock) {
        self.source = block.drag;
        self.text_viewer = Self::text_viewer(block);
        self.accepts.clone_from(&block.drop);
        self.host_id.clone_from(&block.host_id);
    }
}

type Offer = Shared<BoxFuture<'static, Result<Arc<DragOffer>, String>>>;
#[derive(Default)]
struct FileDrag(RefCell<Option<Offer>>);

struct DragFiles(Arc<tempfile::TempDir>);
impl Global for DragFiles {}

struct Badge;
impl Render for Badge {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        pane_overlay(Chrome::appearance(window, cx))
            .px_2()
            .py_1()
            .child("Copy")
    }
}

impl TerminalPane {
    fn drop_endpoint(&self) -> Option<DropEndpoint> {
        Some(DropEndpoint {
            socket: self.endpoint.socket.clone(),
            session: self.session.clone()?,
            block: self.endpoint.block.clone(),
            host_id: self.file_drag.host_id.clone(),
        })
    }

    pub(super) fn file_drag_handlers(
        &self,
        element: gpui::Stateful<gpui::Div>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let Some(endpoint) = self.drop_endpoint() else {
            return element;
        };
        let pane = cx.entity();
        let element = element.when(
            self.file_drag.source && !window.modifiers().shift && !self.copy_input,
            |el| {
                el.on_drag(FileDrag::default(), move |drag, _, window, cx| {
                    let cell = pane.read(cx).drag_origin;
                    if let (Some(cell), Ok(runtime)) = (cell, crate::platform::runtime::shared()) {
                        let source = endpoint.clone();
                        let offer = runtime
                            .spawn(async move {
                                DragOffer::from_cell(source, (cell.col, cell.row)).await
                            })
                            .map(|r| {
                                r.map_err(|e| e.to_string())
                                    .and_then(|result| result.map_err(|e| e.to_string()))
                            })
                            .boxed()
                            .shared();
                        drag.0.replace(Some(offer.clone()));
                        if cx.try_global::<DragFiles>().is_none()
                            && let Ok(dir) = tempfile::tempdir()
                        {
                            cx.set_global(DragFiles(Arc::new(dir)));
                        }
                        if let Some(dir) = cx.try_global::<DragFiles>().map(|d| d.0.clone()) {
                            let paths = std::sync::OnceLock::new();
                            let download = uploads::Transfer::watch_download(&pane, cx);
                            window.drag_files_across_windows(Arc::new(move || {
                                paths
                                    .get_or_init(|| {
                                        let offer = offer.clone();
                                        match runtime.block_on(async {
                                            let offer = offer.await?;
                                            let name = offer.first_name().ok_or_else(|| "No file selected".to_string())?;
                                            let (sent, cancelled) = download(name.to_owned());
                                            tokio::select! {
                                                biased;
                                                _ = cancelled.recv() => Ok(Vec::new()),
                                                result = offer.export_files(dir.path(), |n| sent.store(n, std::sync::atomic::Ordering::Relaxed)) => result.map_err(|e|e.to_string()),
                                            }
                                        }) {
                                            Ok(files) => files,
                                            Err(error) => {
                                                eprintln!("Rex file drag: {error}");
                                                vec![]
                                            }
                                        }
                                    })
                                    .clone()
                            }));
                        } else {
                            window.drag_across_windows();
                        }
                    }
                    cx.new(|_| Badge)
                })
            },
        );
        element.when(!self.read_only && !self.copy_input, |el| {
            el.on_drop(cx.listener(Self::drop_block_files))
                .when(self.file_drag.text_viewer, |el| {
                    el.on_drop(cx.listener(Self::drop_viewer_text))
                })
        })
    }

    fn drop_block_files(&mut self, drag: &FileDrag, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(offer), Some(target), Some(cell)) = (
            drag.0.borrow().clone(),
            self.drop_endpoint(),
            self.hit_cell(window.mouse_position()),
        ) else {
            return;
        };
        let accepted = self.file_drag.accepts.clone();
        self.finish_drop(window, cx, async move {
            let offer = offer.await.map_err(anyhow::Error::msg)?;
            offer
                .drop_on(target, &accepted, (cell.col, cell.row))
                .await?;
            Ok(())
        });
    }

    fn drop_viewer_text(
        &mut self,
        drag: &gpui::ExternalText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.file_drag.text_viewer || self.read_only || self.copy_input {
            return;
        }
        let (Some(target), Some(cell)) =
            (self.drop_endpoint(), self.hit_cell(window.mouse_position()))
        else {
            return;
        };
        let text = drag.0.clone();
        self.finish_drop(window, cx, async move {
            rex_api::files::drop_text(
                &target.socket,
                &target.session,
                &target.block,
                &text,
                (cell.col, cell.row),
            )
            .await?;
            Ok(())
        });
    }

    fn finish_drop(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        operation: impl std::future::Future<Output = Result<()>> + Send + 'static,
    ) {
        self.focus.focus(window);
        cx.emit(FilesDropped);
        let job =
            cx.background_spawn(
                async move { crate::platform::runtime::shared()?.block_on(operation) },
            );
        cx.spawn_in(window, async move |pane, cx| {
            if let Err(error) = job.await {
                let _ = pane.update_in(cx, |_, window, cx| {
                    drop(window.prompt(
                        gpui::PromptLevel::Warning,
                        "Drop failed",
                        Some(&error.to_string()),
                        &["OK"],
                        cx,
                    ));
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_requires_a_viewer_with_an_explicit_text_offer() -> Result<()> {
        let mut block: WorkspaceBlock = serde_json::from_value(serde_json::json!({
            "block_id": "viewer", "flavor": "com.superlogical.viewer.file", "drop": ["file"]
        }))?;
        let mut capabilities = Capabilities::default();
        capabilities.update(&block);
        assert!(!capabilities.text_viewer);
        block.drop.push("text/plain".into());
        assert!(!capabilities.matches(&block));
        capabilities.update(&block);
        assert!(capabilities.text_viewer);
        block.flavor = "com.superlogical.terminal.shell".into();
        assert!(!capabilities.matches(&block));
        capabilities.update(&block);
        assert!(!capabilities.text_viewer);
        Ok(())
    }
}
