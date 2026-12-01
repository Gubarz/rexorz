use super::SshPrompt;
use anyhow::{Context, Result, ensure};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::Signal,
};
use std::{
    env,
    io::{Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const SOCKET: &str = "REXORZ_SSH_ASKPASS_SOCKET";
const MAX: usize = 16 * 1024;

pub(super) struct Bridge {
    path: PathBuf,
    stopped: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Bridge {
    pub(super) fn new(
        directory: &Path,
        mut prompt: impl FnMut(&SshPrompt) -> Result<Option<String>> + Send + 'static,
    ) -> Result<Self> {
        let path = directory.join("ask.sock");
        let listener = UnixListener::bind(&path)?;
        let mut owned = Self {
            path,
            stopped: Arc::new(AtomicBool::new(false)),
            error: Arc::default(),
            worker: None,
        };
        let (stopped, error) = (owned.stopped.clone(), owned.error.clone());
        let worker = thread::Builder::new()
            .name("rex-askpass".into())
            .spawn(move || {
                for connection in listener.incoming() {
                    let Ok(mut connection) = connection else {
                        return;
                    };
                    if stopped.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok((kind, text)) = request(&mut connection) else {
                        continue;
                    };
                    let Ok(peer) = connection.try_clone() else {
                        continue;
                    };
                    let cancellation = Cancellation {
                        stopped: stopped.clone(),
                        peer,
                    };
                    match prompt(&SshPrompt {
                        kind,
                        text,
                        cancellation,
                    }) {
                        Ok(Some(answer)) if !answer.contains(['\n', '\r', '\0']) => {
                            let _ = serde_json::to_writer(&mut connection, &answer);
                        }
                        Err(reason) => {
                            error
                                .lock()
                                .unwrap_or_else(|poison| poison.into_inner())
                                .get_or_insert_with(|| format!("{reason:#}"));
                        }
                        Ok(_) => (),
                    }
                }
            })?;
        owned.worker = Some(worker);
        Ok(owned)
    }

    pub(super) fn configure(&self, ssh: &mut Command) -> Result<()> {
        let executable = env::var_os("REXORZ_SSH_ASKPASS_EXE")
            .map_or_else(env::current_exe, |path| Ok(PathBuf::from(path)))?;
        ssh.env(SOCKET, &self.path)
            .env("SSH_ASKPASS", executable)
            .env("SSH_ASKPASS_REQUIRE", "force");
        Ok(())
    }

    pub(super) fn error(&self) -> Option<String> {
        self.error
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        let _ = UnixStream::connect(&self.path);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Debug)]
pub(super) struct Cancellation {
    stopped: Arc<AtomicBool>,
    peer: UnixStream,
}

impl Cancellation {
    pub(super) fn is_cancelled(&self) -> bool {
        let mut fds = [PollFd::new(
            &self.peer,
            PollFlags::IN | PollFlags::HUP | PollFlags::ERR,
        )];
        self.stopped.load(Ordering::Relaxed)
            || poll(
                &mut fds,
                Some(&Timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                }),
            )
            .unwrap_or(0)
                != 0
    }

    pub(super) fn run(&self, command: &mut Command, kind: &str) -> Result<Option<String>> {
        let mut child = command.stdout(Stdio::piped()).spawn()?;
        loop {
            if self.is_cancelled() {
                super::stop_child(&mut child, Signal::TERM);
                return Ok(None);
            }
            match child.try_wait() {
                Ok(Some(status)) if !status.success() => return Ok(None),
                Ok(Some(_)) if kind == "confirm" => return Ok(Some("yes".into())),
                Ok(Some(_)) if kind == "none" => return Ok(Some(String::new())),
                Ok(Some(_)) => {
                    let mut bytes = Vec::new();
                    child
                        .stdout
                        .take()
                        .context("Missing SSH prompt stdout")?
                        .take(MAX as u64 + 1)
                        .read_to_end(&mut bytes)?;
                    ensure!(bytes.len() <= MAX, "SSH answer exceeds size limit");
                    return Ok(Some(
                        String::from_utf8(bytes)?
                            .trim_end_matches(['\r', '\n'])
                            .into(),
                    ));
                }
                Ok(None) => thread::sleep(Duration::from_millis(25)),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error.into());
                }
            }
        }
    }
}

fn request(stream: &mut UnixStream) -> Result<(String, String)> {
    peer(stream)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    ensure!(length <= MAX, "SSH prompt exceeds size limit");
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn peer(stream: &UnixStream) -> Result<()> {
    #[cfg(target_os = "linux")]
    let uid = rustix::net::sockopt::socket_peercred(stream)?.uid.as_raw();
    #[cfg(target_os = "macos")]
    let uid = {
        use std::os::fd::AsRawFd;

        let (mut uid, mut gid) = (0, 0);
        // getpeereid writes the effective IDs to these two out parameters.
        if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        uid
    };
    ensure!(
        uid == rustix::process::geteuid().as_raw(),
        "SSH prompt came from a different user"
    );
    Ok(())
}

pub(super) fn affirmative(answer: &str) -> bool {
    let answer = answer.trim();
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

pub fn run_ssh_askpass() -> Option<Result<()>> {
    let path = env::var_os(SOCKET)?;
    Some(answer(Path::new(&path)))
}

fn answer(path: &Path) -> Result<()> {
    let text = env::args().nth(1).context("Missing SSH prompt")?;
    let kind = match env::var("SSH_ASKPASS_PROMPT").as_deref() {
        Ok("confirm") => "confirm",
        Ok("none") => "none",
        _ => "secret",
    };
    let mut stream = UnixStream::connect(path)?;
    peer(&stream)?;
    let request = serde_json::to_vec(&(kind, text))?;
    ensure!(request.len() <= MAX, "SSH prompt exceeds size limit");
    stream.write_all(&u32::try_from(request.len())?.to_le_bytes())?;
    stream.write_all(&request)?;
    let mut bytes = Vec::new();
    stream.take(MAX as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX, "SSH answer exceeds size limit");
    ensure!(!bytes.is_empty(), "SSH prompt cancelled");
    let answer: String = serde_json::from_slice(&bytes).context("SSH prompt cancelled")?;
    ensure!(
        kind != "confirm" || affirmative(&answer),
        "SSH host key confirmation declined"
    );
    writeln!(std::io::stdout().lock(), "{answer}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn only_affirmative_answers_accept_host_keys() {
        for value in ["no", "n", "", " ", "maybe"] {
            assert!(!affirmative(value));
        }
        for value in ["y", "YES", " Yes\r\n"] {
            assert!(affirmative(value));
        }
    }

    #[test]
    fn cancelling_a_prompt_reaps_the_child() -> Result<()> {
        let (peer, client) = UnixStream::pair()?;
        let control = Cancellation {
            stopped: Arc::new(AtomicBool::new(false)),
            peer,
        };
        let timer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            drop(client);
        });
        let start = Instant::now();
        assert!(
            control
                .run(Command::new("sleep").arg("30"), "secret")?
                .is_none()
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        timer
            .join()
            .map_err(|_| anyhow::anyhow!("Prompt cancellation thread failed"))?;
        Ok(())
    }
}
