use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use rex_api::{connection::Attachment, endpoint::local_socket};
#[cfg(unix)]
use rex_client::remote::{SshPromptMode, reconnect::WorkspaceTunnel};
use rex_client::{remote::reconnect, workflow};
use rex_terminal_model::TerminalMirror;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use tokio::time::timeout;

#[derive(Parser)]
#[command(
    name = "rexorz-headless",
    version = rex_client::BUILD_VERSION,
    about = "Observe Rex terminals and run saved workflows"
)]
struct Args {
    /// Personal or shared Unix socket (overrides Rex environment settings).
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,
    #[cfg(unix)]
    /// Connect to a Rex server through OpenSSH.
    #[arg(
        long,
        global = true,
        value_name = "[USER@]HOST",
        conflicts_with = "socket"
    )]
    ssh: Option<String>,
    /// Session to attach to (full session ID).
    #[arg(long, global = true, value_name = "ID")]
    session: Option<String>,
    /// Terminal to display within that session (full block ID).
    #[arg(long, global = true, value_name = "ID")]
    block: Option<String>,
    /// Print changed viewports until interrupted, separated by a form feed.
    #[arg(long)]
    follow: bool,
    /// Write one JSON object per viewport.
    #[arg(long)]
    json: bool,
    #[command(subcommand)]
    task: Option<Task>,
}

#[derive(Subcommand)]
enum Task {
    /// Run a saved Custom Actions Lua workflow by ID.
    Run {
        id: String,
        /// App client for workflows that use client actions.
        #[arg(long, value_name = "ID")]
        client: Option<String>,
        /// JSON object passed to the script as rex.args.
        #[arg(long, value_name = "JSON")]
        args: Option<String>,
    },
}

#[tokio::main(worker_threads = 1)]
async fn main() -> Result<ExitCode> {
    #[cfg(unix)]
    if let Some(result) = rex_client::remote::run_ssh_askpass() {
        return result.map(|()| ExitCode::SUCCESS);
    }
    let args = Args::parse();
    reconnect::install_signal_handlers()?;
    #[cfg(unix)]
    let tunnel = match args.ssh {
        Some(address) => Some(
            tokio::task::spawn_blocking(move || {
                WorkspaceTunnel::connect_with_agent(
                    &address,
                    None,
                    SshPromptMode::Automatic,
                    |detail| {
                        eprintln!("{detail}");
                    },
                )
            })
            .await??,
        ),
        None => None,
    };
    #[cfg(unix)]
    let socket = match &tunnel {
        Some(tunnel) => tunnel.socket().to_owned(),
        None => local_socket(args.socket.as_deref())?,
    };
    #[cfg(windows)]
    let socket = local_socket(args.socket.as_deref())?;
    #[cfg(unix)]
    let compression = tunnel.is_some();
    #[cfg(windows)]
    let compression = false;
    if let Some(Task::Run {
        id,
        client,
        args: script_args,
    }) = args.task
    {
        let source = workflow::saved_source(&id)?;
        let mut command = workflow::command(
            &socket,
            args.session.as_deref(),
            args.block.as_deref(),
            client.as_deref(),
            &source,
        )?;
        if let Some(values) = script_args {
            command.args(["--args", &values]);
        }
        let status = tokio::task::spawn_blocking(move || command.status())
            .await?
            .context("Run the Lua workflow using the installed Rex CLI")?;
        return Ok(ExitCode::from(status.code().unwrap_or(1) as u8));
    }
    let mut attachment = Attachment::open_with_compression(
        &socket,
        args.session.as_deref(),
        args.block.as_deref(),
        compression,
    )
    .await
    .with_context(|| format!("attaching through {}", socket.display()))?;
    let result = display(&mut attachment, args.follow, args.json).await;
    let closed = attachment.close().await;
    // A consumer such as head may finish before the server stops sending.
    if let Err(error) = &result
        && error
            .downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
    {
        return Ok(ExitCode::SUCCESS);
    }
    result?;
    closed?;
    Ok(ExitCode::SUCCESS)
}

async fn display(attachment: &mut Attachment, follow: bool, json: bool) -> Result<()> {
    let mut mirror = TerminalMirror::new(attachment.channel_nonce());
    timeout(Duration::from_secs(30), async {
        while !mirror.is_ready() {
            let Some(bytes) = attachment.next_chunk().await? else {
                bail!("terminal stream ended before its initial snapshot was complete");
            };
            mirror.push(&bytes)?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("timed out waiting for the initial terminal snapshot")??;

    let mut previous = mirror.viewport()?;
    print_frame(attachment, &previous, false, json)?;
    if follow {
        while let Some(bytes) = attachment.next_chunk().await? {
            mirror.push(&bytes)?;
            let frame = mirror.viewport()?;
            if frame != previous {
                print_frame(attachment, &frame, true, json)?;
                previous = frame;
            }
        }
    }
    Ok(())
}

fn print_frame(attachment: &Attachment, text: &str, separator: bool, json: bool) -> io::Result<()> {
    let mut output = io::stdout().lock();
    if json {
        let (session_id, block_id) = attachment.target_ids();
        let frame = serde_json::json!({
            "event": "pane_update",
            "session_id": session_id,
            "block_id": block_id,
            "viewport": text.split_terminator('\n').collect::<Vec<_>>(),
        });
        let encoded = serde_json::to_vec(&frame).map_err(io::Error::other)?;
        output.write_all(&encoded)?;
        output.write_all(b"\n")?;
        return output.flush();
    }
    if separator {
        output.write_all(b"\x0c")?;
    }
    output.write_all(text.as_bytes())?;
    if !text.ends_with('\n') {
        output.write_all(b"\n")?;
    }
    output.flush()
}
