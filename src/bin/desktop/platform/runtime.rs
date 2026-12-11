use anyhow::{Result, anyhow};
use std::sync::OnceLock;
use tokio::{
    runtime::{Builder, Runtime},
    sync::mpsc,
    task::LocalSet,
};

pub(crate) fn shared() -> Result<&'static Runtime> {
    static IO: OnceLock<std::io::Result<Runtime>> = OnceLock::new();
    IO.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("rexorz-io")
            .enable_all()
            .build()
    })
    .as_ref()
    .map_err(|error| anyhow!("start desktop runtime: {error}"))
}

type LocalJob = Box<dyn FnOnce() + Send>;

pub(crate) fn on_terminal_thread(job: LocalJob) -> Result<()> {
    static TERMINALS: OnceLock<std::io::Result<mpsc::UnboundedSender<LocalJob>>> = OnceLock::new();
    let runtime = shared()?;
    let sender = TERMINALS
        .get_or_init(|| {
            let (send, mut receive) = mpsc::unbounded_channel::<LocalJob>();
            std::thread::Builder::new()
                .name("rexorz-terminal".into())
                .spawn(move || {
                    LocalSet::new().block_on(runtime, async {
                        while let Some(job) = receive.recv().await {
                            job();
                        }
                    });
                })?;
            Ok(send)
        })
        .as_ref()
        .map_err(|error| anyhow!("start terminal scheduler: {error}"))?;
    sender
        .send(job)
        .map_err(|_| anyhow!("terminal scheduler stopped"))
}
