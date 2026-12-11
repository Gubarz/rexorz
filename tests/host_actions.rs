mod common;

use anyhow::{Context, Result};
use common::Server;
use rex_client::remote::operations::{self, PortForward};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Duration,
};

#[tokio::test]
async fn local_folders_open_in_order_without_forwarding_local_paths() -> Result<()> {
    use rex_client::folder_open::open_local_folders;
    use tokio::net::{UnixListener, UnixStream};

    let server = Server::start()?;
    let temp = tempfile::tempdir()?;
    let folders = ["first folder", "second; folder"].map(|name| temp.path().join(name));
    for folder in &folders {
        std::fs::create_dir(folder)?;
    }
    let session = open_local_folders(&server.socket, folders.to_vec(), false, None).await?;
    let view: Value =
        serde_json::from_str(&server.rex(&["api", "call", "-s", &session, "session.view"])?)?;
    let tabs = view["windows"].as_array().context("missing folder tabs")?;
    assert_eq!(tabs.len(), folders.len());
    for (tab, folder) in tabs.iter().zip(&folders) {
        let args = json!({"block_id":tab["focused_block_id"],"args":{}}).to_string();
        let process: Value = serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "-s",
            &session,
            "com.superlogical.terminal.process",
            &args,
        ])?)?;
        assert_eq!(
            process["child"]["cwd"].as_str(),
            folder.canonicalize()?.to_str()
        );
    }

    let ordinary_file = temp.path().join("not a folder");
    std::fs::write(&ordinary_file, "")?;
    let bad = open_local_folders(
        &server.socket,
        vec![folders[0].clone(), ordinary_file],
        false,
        None,
    )
    .await
    .unwrap_err();
    assert!(bad.to_string().contains("is not a folder"));

    let forwarded = temp.path().join("folder-relay.sock");
    let listener = UnixListener::bind(&forwarded)?;
    let relay = async {
        let (mut incoming, _) = listener.accept().await?;
        let mut outgoing = UnixStream::connect(&server.socket).await?;
        tokio::io::copy_bidirectional(&mut incoming, &mut outgoing).await
    };
    let (outcome, forwarded_bytes) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            open_local_folders(&forwarded, folders.to_vec(), false, None),
            relay
        )
    })
    .await?;
    let indirect = outcome.unwrap_err();
    assert!(
        indirect
            .to_string()
            .contains("requires a personal Rex server")
    );
    forwarded_bytes?;

    let sessions: Value = serde_json::from_str(&server.rex(&["ls", "--json"])?)?;
    assert_eq!(sessions["sessions"].as_array().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn host_session_prefers_configured_argv_and_authenticates_the_local_default() -> Result<()> {
    use rex_client::workspace::create_host_session;
    use tokio::net::{UnixListener, UnixStream};

    let server = Server::start()?;
    let argv = |tag: &str| -> Vec<String> {
        [
            "/bin/sh",
            "-c",
            "printf 'started [%s]\\n' \"$1\"; exec cat",
            "sh",
            tag,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    };
    let preferred = argv("custom; $HOME");
    let default = argv("local default");
    let capture = async |id: &str, expected: &str| -> Result<()> {
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if server
                    .rex(&["capture", "--trim", "-s", id])?
                    .contains(expected)
                {
                    return anyhow::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await??;
        Ok(())
    };
    let local = create_host_session(&server.socket, None, Some(&default), None).await?;
    capture(&local, "started [local default]").await?;
    let configured =
        create_host_session(&server.socket, Some(&preferred), Some(&default), None).await?;
    capture(&configured, "started [custom; $HOME]").await?;

    // A local path may lead to a forwarded server. Refuse machine-specific
    // defaults even when that server has the same account and reports a real PID.
    let temp = tempfile::tempdir()?;
    let forwarded = temp.path().join("forward.sock");
    let listener = UnixListener::bind(&forwarded)?;
    let destination = server.socket.clone();
    let relay = tokio::spawn(async move {
        let (mut incoming, _) = listener.accept().await?;
        let mut outgoing = UnixStream::connect(destination).await?;
        tokio::io::copy_bidirectional(&mut incoming, &mut outgoing).await
    });
    let plain = create_host_session(&forwarded, None, Some(&default), None).await?;
    server.rex(&["send", "-s", &plain, "printf 'ordinary-%s\\n' shell\r"])?;
    capture(&plain, "ordinary-shell").await?;
    relay.await??;
    Ok(())
}

#[test]
fn creates_session_and_forwards_bytes_until_closed() -> Result<()> {
    let server = Server::start()?;
    let session = operations::new_session(&server.socket)?;
    let sessions: Value = serde_json::from_str(&server.rex(&["ls", "--json"])?)?;
    assert_eq!(sessions["sessions"][0]["session_id"], session);
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let target = listener.local_addr()?.port().to_string();
    let echo = thread::spawn(move || -> Result<()> {
        let (mut conn, _) = listener.accept()?;
        conn.set_read_timeout(Some(Duration::from_secs(3)))?;
        let mut data = [0u8; 5];
        conn.read_exact(&mut data)?;
        assert_eq!(&data, b"hello");
        conn.write_all(b"world")?;
        Ok(())
    });
    let mut forward = PortForward::open(&server.socket, &session, &target, 0)?;
    let local = forward
        .url
        .strip_prefix("http://")
        .context("local forward URL")?
        .trim_end_matches('/')
        .to_owned();
    let mut conn = TcpStream::connect(&local)?;
    conn.set_read_timeout(Some(Duration::from_secs(3)))?;
    conn.write_all(b"hello")?;
    let mut data = [0; 5];
    conn.read_exact(&mut data)?;
    assert_eq!(&data, b"world");
    echo.join().unwrap()?;
    drop(conn);
    forward.close();
    assert!(TcpStream::connect(&local).is_err());
    assert!(
        server
            .rex(&["forward", "ls", "-s", &session, "--quiet"])?
            .trim()
            .is_empty()
    );
    Ok(())
}

#[test]
fn restarts_selected_private_server_with_its_configuration() -> Result<()> {
    let server = Server::start()?;
    let status = || -> Result<Value> {
        Ok(serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "server.status",
        ])?)?)
    };
    let before = status()?;
    let before_keymap: Value =
        serde_json::from_str(&server.rex(&["api", "call", "client.keymap"])?)?;
    let pid = before["pid"].as_u64().unwrap();
    assert!(operations::restart_local(&server.socket, pid + 1).is_err());
    assert_eq!(status()?["instance_id"], before["instance_id"]);
    struct StopReplacement<'a>(&'a Server);
    impl Drop for StopReplacement<'_> {
        fn drop(&mut self) {
            let _ = self.0.rex(&["api", "call", "server.stop"]);
        }
    }
    let _cleanup = StopReplacement(&server);
    operations::restart_local(&server.socket, pid)?;
    let after = status()?;
    assert_ne!(after["instance_id"], before["instance_id"]);
    let after_keymap: Value =
        serde_json::from_str(&server.rex(&["api", "call", "client.keymap"])?)?;
    assert_eq!(
        after_keymap["config"]["path"],
        before_keymap["config"]["path"]
    );
    assert_eq!(after["host_id"], before["host_id"]);
    Ok(())
}

#[test]
fn pairing_shares_only_the_ready_servers_https_address() {
    let mut status = json!({"tailscale":{"state":"needs_login","auth_url":"https://login.example/secret","https":{"state":"pending"}}});
    assert!(operations::tailscale_address(&status).is_err());
    status["tailscale"]["state"] = json!("running");
    assert!(operations::tailscale_address(&status).is_err());
    status["tailscale"]["https"] = json!({"state":"available","url":"https://rex.example.ts.net"});
    assert_eq!(
        operations::tailscale_address(&status).unwrap(),
        "https://rex.example.ts.net"
    );
    status["tailscale"]["https"]["url"] = json!("https://rex.example/?token=private");
    assert!(operations::tailscale_address(&status).is_err());
}
