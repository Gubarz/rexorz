#![cfg(feature = "desktop")]

use anyhow::{Context, Result, ensure};
use std::{path::Path, process::Command};

#[test]
#[ignore = "requires the Xvfb desktop fixture dependencies"]
fn native_workspace_actions() -> Result<()> {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/desktop/workspace.py");
    for mode in [
        "--pane-drag",
        "--prior-layout",
        "--custom-actions",
        "--https-host",
    ] {
        let output = Command::new("python3")
            .arg("-B")
            .arg(&fixture)
            .args([env!("CARGO_BIN_EXE_rexorz"), mode])
            .output()
            .with_context(|| format!("run desktop fixture {mode}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let done = format!("PASS: {mode} native actions");
        ensure!(
            output.status.success() && stdout.lines().any(|line| line == done),
            "desktop fixture {mode} exited with {}\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}
