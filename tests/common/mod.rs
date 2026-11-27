use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

pub struct Server {
    dir: TempDir,
    pub socket: PathBuf,
    process: Child,
}

impl Server {
    pub fn start() -> Result<Self> {
        Self::with_config("", false)
    }

    pub fn with_config(config_text: &str, restore: bool) -> Result<Self> {
        Self::with_config_path(config_text, restore, "empty.lua")
    }

    pub fn with_config_path(config_text: &str, restore: bool, config_name: &str) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let socket = dir.path().join("server.sock");
        fs::write(dir.path().join(config_name), config_text)?;
        let log = fs::File::create(dir.path().join("server.stderr"))?;
        let process = rex_command(dir.path())
            .args([
                "server",
                "run",
                if restore {
                    "--restore=true"
                } else {
                    "--restore=false"
                },
                "--listen",
            ])
            .arg(&socket)
            .arg("--state-dir")
            .arg(dir.path().join("state"))
            .arg("--config")
            .arg(config_name)
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .context("starting the private Rex server (install rex on PATH)")?;
        let mut server = Self {
            dir,
            socket,
            process,
        };
        let until = Instant::now() + Duration::from_secs(5);
        while !server.socket.exists() {
            ensure!(
                server.process.try_wait()?.is_none(),
                "private Rex server exited: {}",
                server.stderr()
            );
            ensure!(
                Instant::now() < until,
                "private Rex socket never appeared: {}",
                server.stderr()
            );
            thread::sleep(Duration::from_millis(20));
        }
        Ok(server)
    }

    fn stderr(&self) -> String {
        fs::read_to_string(self.dir.path().join("server.stderr")).unwrap_or_default()
    }

    pub fn rex(&self, args: &[&str]) -> Result<String> {
        let out = rex_command(self.dir.path())
            .arg("--autostart=false")
            .args(["--timeout", "3s", "--server"])
            .arg(&self.socket)
            .args(args)
            .output()?;
        ensure!(
            out.status.success(),
            "rex {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8(out.stdout)?)
    }
}
fn rex_command(root: &std::path::Path) -> Command {
    let mut command = Command::new("rex");
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"REX_") {
            command.env_remove(name);
        }
    }
    command
        .current_dir(root)
        .env("HOME", root)
        .env("HISTFILE", root.join(".bash_history"))
        .env("XDG_CONFIG_HOME", root)
        .env("XDG_STATE_HOME", root)
        .env("REX_RUNTIME_DIR", root);
    command
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.rex(&["server", "stop"]);
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
