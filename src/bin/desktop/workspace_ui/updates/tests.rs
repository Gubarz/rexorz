use super::feed::{Envelope, Release};
use super::store::Location;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{
    digest::{SHA256, digest},
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    time::Duration,
};

fn publish(
    dir: &Path,
    key: &Ed25519KeyPair,
    sequence: u64,
    channel: &str,
    bytes: &[u8],
) -> anyhow::Result<Release> {
    let sha256 = digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let release = Release {
        product: "rexorz".into(),
        os: "linux".into(),
        arch: std::env::consts::ARCH.into(),
        version: format!("1.{sequence}"),
        channel: channel.into(),
        sequence,
        artifact: "rexorz".into(),
        sha256,
        size: bytes.len() as u64,
    };
    fs::write(dir.join(&release.artifact), bytes)?;
    write_signed(dir, key, &release)?;
    Ok(release)
}
fn write_signed(dir: &Path, key: &Ed25519KeyPair, release: &Release) -> anyhow::Result<()> {
    let message = serde_json::to_vec(release)?;
    fs::write(
        dir.join("release.json"),
        serde_json::to_vec(&Envelope {
            manifest: STANDARD.encode(&message),
            signature: STANDARD.encode(key.sign(&message).as_ref()),
        })?,
    )?;
    Ok(())
}

#[test]
fn signed_updates_defer_relaunch_install_and_reject_tampering() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let key = Ed25519KeyPair::from_seed_unchecked(&[83; 32]).unwrap();
    let preview = tmp.path().join("preview");
    let snapshot = tmp.path().join("snapshot");
    fs::create_dir(&preview)?;
    fs::create_dir(&snapshot)?;
    let location = Location {
        config: tmp.path().join("updates.json"),
        state: tmp.path().join("state"),
        executable: tmp.path().join("rexorz"),
    };
    fs::write(&location.executable, b"original")?;
    fs::set_permissions(&location.executable, fs::Permissions::from_mode(0o755))?;
    fs::write(
        &location.config,
        serde_json::to_vec(
            &json!({"executable":location.executable,"public_key":STANDARD.encode(key.public_key().as_ref()),
        "initial_sequence":1,"feeds":{"preview":preview,"snapshot":snapshot}}),
        )?,
    )?;
    let marker = tmp.path().join("launched");
    let args = [marker.clone().into_os_string()];
    let ready_release = |version: &str| {
        format!(
            r#"#!/usr/bin/env python3
import os, pathlib, socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect("\0rexorz-update-" + os.environ["REXORZ_UPDATE_HANDOFF"])
s.sendall(b"R")
assert s.recv(1) == b"C"
pathlib.Path(sys.argv[1]).write_text({version:?})
"#
        )
        .into_bytes()
    };
    let two = ready_release("2");
    let three = ready_release("3");
    let wait = |v| -> anyhow::Result<()> {
        for _ in 0..100 {
            if fs::read_to_string(&marker).ok().as_deref() == Some(v) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        anyhow::bail!("New executable did not run")
    };
    let r = publish(&preview, &key, 2, "preview", &two)?;
    let mut store = location.open()?;
    store.check()?;
    assert_eq!(store.status()?["phase"], "available");
    store.defer()?;
    assert_eq!(store.status()?["phase"], "waiting_for_idle");
    assert_eq!(fs::read(&location.executable)?, b"original");
    assert!(!marker.exists());
    assert!(store.configure("channel", "snapshot").is_err());
    drop(store);
    let mut store = location.open()?; // Deferred install survives closing the app and losing its feed.
    fs::remove_file(preview.join(&r.artifact))?;
    assert_eq!(store.install(&args)?["phase"], "relaunching");
    wait("2")?;
    assert_eq!(fs::read(&location.executable)?, two);
    store.configure("channel", "snapshot")?;
    let third = publish(&snapshot, &key, 3, "snapshot", &three)?;
    store.configure("automation", "download")?;
    store.background()?;
    assert_eq!(store.status()?["phase"], "downloaded");
    fs::write(location.state.join("download"), b"tampered ready file")?;
    assert!(store.install(&args).is_err());
    assert_eq!(fs::read(&location.executable)?, two);
    store.install(&args)?;
    wait("3")?;
    assert_eq!(store.status()?["installed_sequence"], 3);

    let installed_inode = fs::metadata(&location.executable)?.ino();
    let older = publish(&snapshot, &key, 2, "snapshot", &two)?;
    assert!(store.check().is_err());
    let stranger = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let stranger = Ed25519KeyPair::from_pkcs8(stranger.as_ref()).unwrap();
    write_signed(&snapshot, &stranger, &third)?;
    assert!(store.check().is_err());
    let mut bad = older;
    bad.sequence = 4;
    bad.artifact = "../rexorz".into();
    write_signed(&snapshot, &key, &bad)?;
    assert!(store.check().is_err());
    let fourth = publish(&snapshot, &key, 4, "snapshot", b"not an executable")?;
    fs::write(snapshot.join(&fourth.artifact), b"short")?;
    assert!(store.install(&args).is_err());
    assert_eq!(fs::read(&location.executable)?, three);
    fs::write(snapshot.join(&fourth.artifact), b"not an executable")?;
    assert!(store.install(&args).is_err()); // Failed exec rolls the path back.
    assert_eq!(fs::read(&location.executable)?, three);
    assert_eq!(store.status()?["installed_sequence"], 3);

    publish(&snapshot, &key, 5, "snapshot", b"#!/bin/sh\nexit 42\n")?;
    store.check()?;
    let error = store.install(&args).unwrap_err();
    assert!(format!("{error:#}").contains("exited before reporting readiness"));
    assert_eq!(fs::metadata(&location.executable)?.ino(), installed_inode);
    assert_eq!(fs::read(&location.executable)?, three);
    assert_eq!(store.status()?["installed_sequence"], 3);

    publish(
        &snapshot,
        &key,
        6,
        "snapshot",
        b"#!/usr/bin/env python3\nimport os, pathlib, sys, time\npathlib.Path(sys.argv[1]).write_text(str(os.getpid()))\ntime.sleep(60)\n",
    )?;
    store.check()?;
    let error = store
        .install_with_timeout(&args, Duration::from_millis(350))
        .unwrap_err();
    assert!(format!("{error:#}").contains("did not report readiness in time"));
    assert!(
        !Path::new("/proc")
            .join(fs::read_to_string(&marker)?)
            .exists()
    );
    assert_eq!(fs::metadata(&location.executable)?.ino(), installed_inode);
    assert_eq!(fs::read(&location.executable)?, three);
    assert_eq!(store.status()?["installed_sequence"], 3);

    let seven = ready_release("7");
    let pending = publish(&snapshot, &key, 7, "snapshot", &seven)?;
    store.check()?;
    store.defer()?;
    store.replace_executable(&pending)?;
    assert_eq!(fs::read(&location.executable)?, seven);
    let journal = || -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::from_slice(&fs::read(
            location.state.join("state.json"),
        )?)?)
    };
    assert_eq!(journal()?["install"]["phase"], "awaiting_readiness");
    assert_eq!(journal()?["installed"], 3);
    drop(store);
    let mut store = location.open()?;
    assert_eq!(fs::metadata(&location.executable)?.ino(), installed_inode);
    assert_eq!(fs::read(&location.executable)?, three);
    assert_eq!(store.status()?["installed_sequence"], 3);
    assert_eq!(journal()?["install"], serde_json::Value::Null);
    publish(
        &snapshot,
        &key,
        8,
        "snapshot",
        br#"#!/usr/bin/env python3
import os, pathlib, socket, sys
state = pathlib.Path(sys.argv[1])
state.rename(state.with_suffix(".pending"))
state.mkdir()
s = socket.socket(socket.AF_UNIX)
s.connect("\0rexorz-update-" + os.environ["REXORZ_UPDATE_HANDOFF"])
s.sendall(b"R")
s.recv(1)
"#,
    )?;
    store.check()?;
    let state = location.state.join("state.json");
    assert!(store.install(&[state.clone().into_os_string()]).is_err());
    assert_eq!(fs::metadata(&location.executable)?.ino(), installed_inode);
    assert_eq!(fs::read(&location.executable)?, three);
    assert_eq!(store.status()?["installed_sequence"], 3);

    fs::remove_dir(&state)?;
    fs::rename(state.with_extension("pending"), &state)?;
    assert_eq!(journal()?["install"]["phase"], "awaiting_readiness");
    drop(store);
    let store = location.open()?;
    assert_eq!(store.status()?["installed_sequence"], 3);
    assert_eq!(journal()?["install"], serde_json::Value::Null);
    assert!(fs::read_dir(tmp.path())?.all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".rexorz-previous-")
    }));
    Ok(())
}
