use anyhow::Result;

pub fn install_signal_handlers() -> Result<()> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    tokio::spawn(async move {
        interrupt.recv().await;
        shutdown_all();
        std::process::exit(130);
    });
    Ok(())
}

pub fn shutdown_all() {
    super::operations::shutdown_helpers();
}

#[cfg(feature = "desktop")]
pub use super::{SshStartup, SshStartupState, wait_ssh_start};
#[cfg(feature = "desktop")]
pub use web::WorkspaceTunnel;

#[cfg(feature = "desktop")]
mod web {
    use super::super::{
        SshPromptMode, SshStartup, SshStartupState, hosts, https::NetworkEndpoint, operations,
    };
    use anyhow::{Result, bail};
    use rex_api::private_pipe;
    use std::{
        path::{Path, PathBuf},
        sync::{Mutex, mpsc},
        thread,
    };
    use tokio::{sync::oneshot, task::JoinSet};

    pub struct WorkspaceTunnel {
        socket: PathBuf,
        endpoint: String,
        stop: Mutex<Option<oneshot::Sender<()>>>,
    }

    impl WorkspaceTunnel {
        pub fn connect_endpoint(
            address: &str,
            agent: Option<&Path>,
            progress: impl Fn(&str) + Send + Sync + 'static,
        ) -> Result<Self> {
            if !hosts::is_web_address(address) && !hosts::is_plugin_address(address) {
                return Self::connect_with_agent(
                    address,
                    agent,
                    SshPromptMode::Graphical,
                    progress,
                );
            }
            let endpoint = NetworkEndpoint::new(address)?;
            let address = endpoint.address().to_owned();
            let socket = PathBuf::from(format!(r"\\.\pipe\rexorz-{}", uuid::Uuid::new_v4()));
            let path = socket.clone();
            let (stop, mut stopped) = oneshot::channel();
            let (ready, connected) = mpsc::sync_channel(1);
            thread::Builder::new().name("rex-web-relay".into()).spawn(move || {
                let startup = || -> Result<_> {
                    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
                    let listener = runtime.block_on(async {
                        endpoint.probe().await?;
                        Ok::<_, anyhow::Error>(private_pipe(&path, true)?)
                    })?;
                    Ok((runtime, listener))
                };
                match startup() {
                    Ok((runtime, mut listener)) => {
                        if ready.send(Ok(())).is_err() { return; }
                        let _: Result<()> = runtime.block_on(async move {
                            let mut connections = JoinSet::new();
                            loop {
                                tokio::select! {
                                    _ = &mut stopped => return Ok(()),
                                    result = listener.connect() => {
                                        result?;
                                        let next = private_pipe(&path, false)?;
                                        let connected = std::mem::replace(&mut listener, next);
                                        let endpoint = endpoint.clone();
                                        connections.spawn(async move { let _ = endpoint.relay(connected).await; });
                                    }
                                    Some(_) = connections.join_next(), if !connections.is_empty() => {}
                                }
                            }
                        });
                    }
                    Err(error) => { let _ = ready.send(Err(error)); }
                }
            })?;
            connected.recv()??;
            Ok(Self {
                socket,
                endpoint: address,
                stop: Mutex::new(Some(stop)),
            })
        }

        pub fn connect_with_agent(
            _: &str,
            _: Option<&Path>,
            _: SshPromptMode,
            _: impl Fn(&str) + Send + Sync + 'static,
        ) -> Result<Self> {
            bail!("Use an HTTPS endpoint on Windows")
        }

        pub fn start_ssh(address: String, agent: Option<PathBuf>) -> Result<(Self, SshStartup)> {
            let tunnel = Self::connect_with_agent(
                &address,
                agent.as_deref(),
                SshPromptMode::Graphical,
                |_| {},
            )?;
            let (_, ready) = tokio::sync::watch::channel(SshStartupState {
                result: Some(Ok(())),
                detail: String::new(),
            });
            Ok((tunnel, ready))
        }

        pub fn socket(&self) -> &Path {
            &self.socket
        }

        pub fn endpoint(&self) -> &str {
            &self.endpoint
        }

        pub fn shutdown(&self) {
            operations::close_workspace_helpers(&self.socket);
            self.stop
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take();
        }
    }
}
