use super::*;
use crate::settings::{Colors, list_action_button};
use rex_api::files;
use rex_config::options;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct Transfer {
    id: uuid::Uuid,
    name: String,
    sent: Arc<AtomicU64>,
    cancel: Option<async_channel::Sender<()>>,
    grouped: bool,
    finished: bool,
    path: Option<String>,
}

impl Transfer {
    pub(super) fn watch_download(
        pane: &Entity<TerminalPane>,
        cx: &mut App,
    ) -> impl Fn(String) -> (Arc<AtomicU64>, async_channel::Receiver<()>) + Send + Sync + use<>
    {
        let (started, pending) = async_channel::bounded::<Self>(1);
        let pane = pane.downgrade();
        cx.spawn(async move |cx| {
            let Ok(job) = pending.recv().await else {
                return;
            };
            let id = job.id;
            if pane
                .update(cx, |pane, cx| {
                    pane.uploads.push(job);
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                if !pane
                    .update(cx, |pane, cx| {
                        let Some(index) = pane.uploads.iter().position(|job| job.id == id) else {
                            return false;
                        };
                        let running = pane.uploads[index]
                            .cancel
                            .as_ref()
                            .is_some_and(|cancel| !cancel.is_closed());
                        if !running {
                            pane.uploads.remove(index);
                        }
                        cx.notify();
                        running
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        move |name| {
            let (cancel, cancelled) = async_channel::bounded(1);
            let sent = Arc::new(AtomicU64::new(0));
            let _ = started.try_send(Self {
                id: uuid::Uuid::new_v4(),
                name: format!("Downloading {name}"),
                sent: sent.clone(),
                cancel: Some(cancel),
                grouped: false,
                finished: false,
                path: None,
            });
            (sent, cancelled)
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
        let names: Vec<_> = match &payload {
            PaneUpload::Paths(paths) => {
                self.focus.focus(window);
                cx.emit(FilesDropped);
                paths
                    .iter()
                    .map(|path| {
                        path.file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect()
            }
            PaneUpload::Image(image) => {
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
                vec![format!("clipboard.{ext}")]
            }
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
        let socket = self.endpoint.socket.clone();
        let block = self.endpoint.block.clone();
        let (cancel, cancelled) = async_channel::bounded(1);
        let mut ids = Vec::with_capacity(names.len());
        let mut counters = Vec::with_capacity(names.len());
        for name in &names {
            let id = uuid::Uuid::new_v4();
            let sent = Arc::new(AtomicU64::new(0));
            ids.push(id);
            counters.push(sent.clone());
            self.uploads.push(Transfer {
                id,
                name: name.clone(),
                sent,
                cancel: Some(cancel.clone()),
                grouped: names.len() > 1,
                finished: false,
                path: None,
            });
        }
        // The terminal waits for all items in a single drop before inserting paths.
        let task = runtime.spawn(async move {
            let transfer = async {
                match payload {
                    PaneUpload::Paths(paths) => {
                        let accepted = files::drop_items(
                            &socket,
                            &session,
                            &block,
                            &paths,
                            at,
                            concurrency,
                            move |i, n| counters[i].store(n, Ordering::Relaxed),
                        )
                        .await?;
                        Ok::<_, anyhow::Error>(
                            paths
                                .into_iter()
                                .map(|path| {
                                    if accepted.contains(&path) {
                                        path.into_os_string().into_string().ok()
                                    } else {
                                        None
                                    }
                                })
                                .collect::<Vec<_>>(),
                        )
                    }
                    PaneUpload::Image(image) => {
                        files::upload_clipboard(
                            &socket,
                            &session,
                            &block,
                            &names[0],
                            image.bytes,
                            move |n| counters[0].store(n, Ordering::Relaxed),
                        )
                        .await?;
                        Ok(vec![None])
                    }
                }
            };
            tokio::select! {
                biased;
                _ = cancelled.recv() => Ok(None),
                result = transfer => result.map(Some),
            }
        });
        cx.notify();
        cx.spawn_in(window, async move |pane, cx| {
            let mut joined = task;
            let result = loop {
                let tick = cx.background_executor().timer(Duration::from_millis(150));
                match futures_util::future::select(joined, tick).await {
                    futures_util::future::Either::Left((outcome, _)) => {
                        break outcome
                            .map_err(anyhow::Error::from)
                            .and_then(|result| result);
                    }
                    futures_util::future::Either::Right(((), remaining)) => {
                        joined = remaining;
                        let _ = pane.update(cx, |_, cx| cx.notify());
                    }
                }
            };
            let _ = pane.update_in(cx, |pane, window, cx| {
                if let Ok(Some(paths)) = &result {
                    for (id, path) in ids.iter().zip(paths) {
                        if let Some(job) = pane.uploads.iter_mut().find(|row| row.id == *id) {
                            job.cancel = None;
                            job.finished = true;
                            job.path = path.clone();
                        }
                    }
                    while pane.uploads.iter().filter(|row| row.finished).count() > 8 {
                        if let Some(i) = pane.uploads.iter().position(|row| row.finished) {
                            pane.uploads.remove(i);
                        }
                    }
                } else {
                    pane.uploads.retain(|job| !ids.contains(&job.id));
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
                    format!("Transfers ({})", self.uploads.len()),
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
                        list_action_button(
                            format!("cancel-upload-{id}"),
                            if job.grouped {
                                "Cancel Group"
                            } else {
                                "Cancel"
                            },
                            c,
                        )
                        .flex_shrink_0()
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            if let Some(i) = pane.uploads.iter().position(|job| job.id == id) {
                                if let Some(cancel) = pane.uploads.remove(i).cancel {
                                    let _ = cancel.try_send(());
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
