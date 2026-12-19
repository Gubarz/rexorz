use super::*;
use crate::settings::{Colors, list_action_button};
use rex_api::files;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::oneshot;

pub(super) struct Transfer {
    id: uuid::Uuid,
    name: String,
    sent: Arc<AtomicU64>,
    cancel: Option<oneshot::Sender<()>>,
    finished: bool,
    path: Option<String>,
}

enum Item {
    Path(PathBuf),
    Image(gpui::Image),
}

impl Item {
    fn name(&self) -> String {
        match self {
            Self::Path(path) => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            Self::Image(image) => {
                use gpui::ImageFormat::*;
                let ext = match image.format {
                    Png => "png",
                    Jpeg => "jpg",
                    Webp => "webp",
                    Gif => "gif",
                    Svg => "svg",
                    Bmp => "bmp",
                    Tiff => "tiff",
                };
                format!("clipboard.{ext}")
            }
        }
    }
}

impl TerminalPane {
    pub(super) fn drop_files(
        &mut self,
        dropped: &gpui::ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self
            .hit_cell(window.mouse_position())
            .map(|p| (p.col, p.row));
        self.begin_upload(PaneUpload::Paths(dropped.paths().to_vec()), at, window, cx)
            .detach();
    }

    pub(super) fn upload(
        &mut self,
        payload: PaneUpload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_upload(payload, None, window, cx).detach();
    }

    pub(crate) fn upload_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Result<()>> {
        self.begin_upload(PaneUpload::Paths(paths), None, window, cx)
    }

    fn begin_upload(
        &mut self,
        payload: PaneUpload,
        at: Option<(u16, u16)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Result<()>> {
        let Some(session) = self
            .session
            .clone()
            .filter(|_| !self.read_only && !self.copy_input)
        else {
            return gpui::Task::ready(Err(anyhow::anyhow!("Terminal is unavailable")));
        };
        let items: Vec<_> = match payload {
            PaneUpload::Paths(paths) => {
                self.focus.focus(window);
                cx.emit(FilesDropped);
                paths.into_iter().map(Item::Path).collect()
            }
            PaneUpload::Image(image) => vec![Item::Image(image)],
        };
        let concurrency = cx
            .global::<Preferences>()
            .value(options::terminal::UPLOAD_CONCURRENCY)
            .as_u64()
            .unwrap_or(4) as usize;
        let runtime = match crate::platform::runtime::shared() {
            Ok(runtime) => runtime,
            Err(error) => return gpui::Task::ready(Err(error)),
        };
        let workers = concurrency.clamp(1, 16).min(items.len());
        let (queue, jobs) = async_channel::unbounded();
        let mut work = Vec::with_capacity(items.len());
        for item in items {
            let id = uuid::Uuid::new_v4();
            let name = item.name();
            let sent = Arc::new(AtomicU64::new(0));
            let (cancel, cancelled) = oneshot::channel();
            self.uploads.push(Transfer {
                id,
                name: name.clone(),
                sent: sent.clone(),
                cancel: Some(cancel),
                finished: false,
                path: None,
            });
            let (reply, task) = oneshot::channel::<Result<Option<String>>>();
            let _ = queue.try_send((item, name, sent, cancelled, reply));
            work.push(cx.spawn_in(window, async move |pane, cx| {
                let result = task.await.ok().transpose();
                let _ = pane.update_in(cx, |pane, window, cx| {
                    if let Ok(Some(path)) = &result {
                        if let Some(job) = pane.uploads.iter_mut().find(|row| row.id == id) {
                            job.cancel = None;
                            job.finished = true;
                            job.path = path.clone();
                        }
                        while pane.uploads.iter().filter(|row| row.finished).count() > 8 {
                            if let Some(i) = pane.uploads.iter().position(|row| row.finished) {
                                pane.uploads.remove(i);
                            }
                        }
                    } else {
                        pane.uploads.retain(|job| job.id != id);
                    }
                    if let Err(error) = &result {
                        drop(window.prompt(
                            gpui::PromptLevel::Warning,
                            "File upload failed",
                            Some(&format!("{error:#}")),
                            &["OK"],
                            cx,
                        ));
                    }
                    cx.notify();
                });
                result?
                    .map(|_| ())
                    .ok_or_else(|| anyhow::anyhow!("Upload cancelled"))
            }));
        }
        drop(queue);
        for _ in 0..workers {
            let socket = self.endpoint.socket.clone();
            let block = self.endpoint.block.clone();
            let session = session.clone();
            let jobs = jobs.clone();
            runtime.spawn(async move {
                let mut connection = None;
                while let Ok((item, name, sent, cancelled, reply)) = jobs.try_recv() {
                    let transfer = async {
                        let progress = move |n| sent.store(n, Ordering::Relaxed);
                        match item {
                            Item::Path(path) => {
                                let mut target = match connection.take() {
                                    Some(target) => target,
                                    None => {
                                        files::FileDrop::open(&socket, &session, &block).await?
                                    }
                                };
                                let mut accepted =
                                    target.send(&[path], at, 1, move |_, n| progress(n)).await?;
                                // A cancelled request can leave a response pending on the socket.
                                connection = Some(target);
                                Ok(accepted
                                    .pop()
                                    .and_then(|path| path.into_os_string().into_string().ok()))
                            }
                            Item::Image(image) => {
                                files::upload_clipboard(
                                    &socket,
                                    &session,
                                    &block,
                                    &name,
                                    image.bytes,
                                    progress,
                                )
                                .await?;
                                Ok(None)
                            }
                        }
                    };
                    tokio::select! {
                        biased;
                        _ = cancelled => (),
                        result = transfer => { let _ = reply.send(result); }
                    }
                }
            });
        }
        cx.notify();
        cx.spawn(async move |pane, cx| {
            let mut joined = Box::pin(futures_util::future::join_all(work));
            loop {
                let tick = cx.background_executor().timer(Duration::from_millis(150));
                match futures_util::future::select(joined, tick).await {
                    futures_util::future::Either::Left((outcomes, _)) => {
                        return outcomes.into_iter().collect::<Result<Vec<_>>>().map(|_| ());
                    }
                    futures_util::future::Either::Right(((), remaining)) => {
                        joined = remaining;
                        let _ = pane.update(cx, |_, cx| cx.notify());
                    }
                }
            }
        })
    }

    fn insert_uploaded_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self
            .session
            .clone()
            .filter(|_| !self.read_only && !self.copy_input)
        else {
            return;
        };
        let socket = self.endpoint.socket.clone();
        let block = self.endpoint.block.clone();
        let path = path.to_owned();
        let task = cx.background_spawn(async move {
            workspace_ui::run_file_task(files::insert_path(&socket, &session, &block, &path))
        });
        cx.spawn_in(window, async move |pane, cx| {
            if let Err(error) = task.await {
                let _ = pane.update_in(cx, |_, window, cx| {
                    drop(window.prompt(
                        gpui::PromptLevel::Warning,
                        "Cannot insert path",
                        Some(&error.to_string()),
                        &["OK"],
                        cx,
                    ));
                });
            }
        })
        .detach();
    }

    pub(super) fn upload_list(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let c = Colors::appearance(window, cx);
        let card = pane_overlay(workspace_ui::Chrome::appearance(window, cx))
            .absolute()
            .top(px(8.))
            .right(px(8.))
            .max_w(gpui::relative(0.94))
            .max_h(gpui::relative(0.8))
            .occlude()
            .p_1()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                list_action_button(
                    "pane-uploads",
                    format!("Uploads ({})", self.uploads.len()),
                    c,
                )
                .flex_shrink_0()
                .on_click(cx.listener(|pane, _, _, cx| {
                    pane.upload_list_open = !pane.upload_list_open;
                    cx.notify();
                    cx.stop_propagation();
                })),
            );
        if !self.upload_list_open {
            return card;
        }
        card.w(px(380.)).child(
            div()
                .id("upload-jobs")
                .min_h_0()
                .max_h(px(280.))
                .overflow_y_scroll()
                .children(self.uploads.iter().map(|job| {
                    let id = job.id;
                    let name = job.name.clone();
                    let row = div().flex().flex_wrap().items_center().gap_1().p_1().child(
                        div()
                            .id(id)
                            .flex_1()
                            .min_w(px(72.))
                            .truncate()
                            .child(name.clone())
                            .tooltip(move |window, cx| {
                                workspace_ui::hint(name.clone(), window, cx)
                            }),
                    );
                    if job.finished {
                        let path = job.path.clone();
                        let button = list_action_button(
                            format!("uploaded-{id}"),
                            if path.is_some() {
                                "Insert Path"
                            } else {
                                "Choose Path…"
                            },
                            c,
                        );
                        let workspace = window
                            .window_handle()
                            .downcast::<workspace_ui::WorkspaceUi>()
                            .is_some();
                        return row
                            .when(path.is_some() || workspace, |row| {
                                row.child(button.flex_shrink_0().on_click(cx.listener(
                                    move |pane, _, window, cx| {
                                        if let Some(path) = &path {
                                            pane.insert_uploaded_path(path, window, cx);
                                        } else {
                                            cx.emit(super::ChooseUploadedPath);
                                        }
                                        cx.stop_propagation();
                                    },
                                )))
                            })
                            .child(
                                list_action_button(format!("dismiss-{id}"), "Dismiss", c)
                                    .flex_shrink_0()
                                    .on_click(cx.listener(move |pane, _, _, cx| {
                                        pane.uploads.retain(|row| row.id != id);
                                        cx.notify();
                                        cx.stop_propagation();
                                    })),
                            );
                    }
                    let sent = job.sent.load(Ordering::Relaxed);
                    row.child(
                        div()
                            .text_color(rgb(c.muted))
                            .child(format!("{} KiB", sent / 1024)),
                    )
                    .child(
                        list_action_button(format!("cancel-upload-{id}"), "Cancel", c)
                            .flex_shrink_0()
                            .on_click(cx.listener(move |pane, _, _, cx| {
                                if let Some(i) = pane.uploads.iter().position(|job| job.id == id) {
                                    if let Some(cancel) = pane.uploads.remove(i).cancel {
                                        let _ = cancel.send(());
                                    }
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            })),
                    )
                })),
        )
    }
}
