pub mod hosts;
#[cfg(feature = "desktop")]
mod https;
pub mod listening_ports;
#[cfg(unix)]
#[cfg_attr(target_os = "macos", path = "remote/network_path_macos.rs")]
mod network_path;
pub mod operations;
pub mod port_watch;
#[cfg_attr(windows, path = "remote/reconnect_windows.rs")]
pub mod reconnect;

#[cfg(unix)]
mod askpass;
#[cfg(unix)]
pub use askpass::run_ssh_askpass;
#[cfg(unix)]
mod unix_ssh;
use anyhow::{Result, ensure};
#[cfg(unix)]
use unix_ssh::system_prompt;
#[cfg(unix)]
pub use unix_ssh::{SshPrompt, SshTunnel};

use std::{
    process::Child,
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use rustix::process::Signal as ChildSignal;

#[cfg(windows)]
#[derive(Clone, Copy)]
enum ChildSignal {
    TERM,
    INT,
}

#[cfg(unix)]
fn signal_child(child: &mut Child, signal: ChildSignal) {
    if matches!(child.try_wait(), Ok(None)) {
        let _ = rustix::process::kill_process(rustix::process::Pid::from_child(child), signal);
    }
}

#[cfg(windows)]
fn signal_child(child: &mut Child, _: ChildSignal) {
    let _ = child.kill();
}

fn stop_child(child: &mut Child, signal: ChildSignal) {
    signal_child(child, signal);
    wait_for_exit(child, Instant::now() + Duration::from_millis(150));
}

fn wait_for_exit(child: &mut Child, until: Instant) {
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= until {
            let _ = child.kill();
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let _ = child.wait();
}

fn ssh_address(address: &str) -> Result<String> {
    let remote = address.strip_prefix("ssh://").unwrap_or(address);
    ensure!(!remote.contains("://"), "expected an SSH endpoint");
    let authority = remote.split('/').next().unwrap_or_default();
    ensure!(
        !authority.is_empty()
            && !authority.starts_with('-')
            && !authority.chars().any(char::is_whitespace)
            && !address.chars().any(char::is_control),
        "invalid Rex SSH address"
    );
    if let Some((user, host)) = authority.rsplit_once('@') {
        ensure!(
            !user.contains([':', '%', '@']) && !user.is_empty() && !host.is_empty(),
            "invalid SSH account; specify a username without a password"
        );
    }
    Ok(format!("ssh://{remote}"))
}
