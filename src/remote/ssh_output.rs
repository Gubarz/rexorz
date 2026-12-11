use anyhow::Result;
use std::{
    io::{self, Read},
    process::ChildStderr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

const LIMIT: usize = 16 * 1024;

pub(super) struct LoginCapture {
    stopped: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for LoginCapture {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

type LoginProgress = Box<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub(super) struct LoginOutput {
    detail: Arc<Mutex<String>>,
    progress: Arc<Mutex<Option<LoginProgress>>>,
}

impl LoginOutput {
    pub(super) fn new(progress: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self {
            detail: Arc::default(),
            progress: Arc::new(Mutex::new(Some(Box::new(progress)))),
        }
    }

    pub(super) fn record(&self, text: &str) {
        let text: String = text
            .chars()
            .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
            .collect();
        if text.is_empty() {
            return;
        }
        let mut detail = self
            .detail
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        detail.push_str(&text);
        if detail.len() > LIMIT {
            let mut start = detail.len() - LIMIT;
            while !detail.is_char_boundary(start) {
                start += 1;
            }
            detail.drain(..start);
        }
        if let Some(progress) = self
            .progress
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
        {
            progress(detail.trim());
        }
    }

    pub(super) fn detail(&self) -> String {
        self.detail
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .trim()
            .to_owned()
    }

    pub(super) fn finish(&self) {
        self.progress
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }

    pub(super) fn capture(&self, mut input: ChildStderr) -> Result<LoginCapture> {
        let log = self.clone();
        let stopped = Arc::new(AtomicBool::new(false));
        let stopping = stopped.clone();
        let worker = thread::Builder::new()
            .name("rex-ssh-output".into())
            .spawn(move || {
                let mut bytes = [0; 4096];
                let mut pending = Vec::new();
                let mut drained = 0;
                loop {
                    let stopping = stopping.load(Ordering::Relaxed);
                    match readable(&input, stopping) {
                        Ok(false) if !stopping => continue,
                        Ok(false) | Err(_) => return,
                        Ok(true) => (),
                    }
                    match input.read(&mut bytes) {
                        Ok(0) | Err(_) => return,
                        Ok(count) => {
                            pending.extend_from_slice(&bytes[..count]);
                            record_bytes(&log, &mut pending);
                            if stopping {
                                drained += count;
                                if drained >= LIMIT {
                                    return;
                                }
                            }
                        }
                    }
                }
            })?;
        Ok(LoginCapture {
            stopped,
            worker: Some(worker),
        })
    }
}

fn record_bytes(log: &LoginOutput, bytes: &mut Vec<u8>) {
    loop {
        match std::str::from_utf8(bytes) {
            Ok(text) => {
                log.record(text);
                bytes.clear();
                return;
            }
            Err(error) => {
                let valid = error.valid_up_to();
                if let Ok(text) = std::str::from_utf8(&bytes[..valid]) {
                    log.record(text);
                }
                let Some(invalid) = error.error_len() else {
                    bytes.drain(..valid);
                    return;
                };
                log.record("\u{fffd}");
                bytes.drain(..valid + invalid);
            }
        }
    }
}

#[cfg(unix)]
fn readable(input: &ChildStderr, stopping: bool) -> io::Result<bool> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut fds = [PollFd::new(
        input,
        PollFlags::IN | PollFlags::HUP | PollFlags::ERR,
    )];
    Ok(poll(
        &mut fds,
        Some(&Timespec {
            tv_sec: 0,
            tv_nsec: if stopping { 0 } else { 25_000_000 },
        }),
    )? != 0)
}

#[cfg(windows)]
fn readable(input: &ChildStderr, stopping: bool) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    let mut available = 0;
    // PeekNamedPipe checks the anonymous pipe without blocking cancellation.
    let result = unsafe {
        windows_sys::Win32::System::Pipes::PeekNamedPipe(
            input.as_raw_handle().cast(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    if available == 0 && !stopping {
        thread::sleep(std::time::Duration::from_millis(25));
    }
    Ok(available != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_bounded_unicode_details_and_reports_updates() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let received = updates.clone();
        let output = LoginOutput::new(move |detail| {
            received.lock().unwrap().push(detail.to_owned());
        });
        let text = format!(
            "{}\nApprove at https://login.example.test/abc\n",
            "é".repeat(LIMIT)
        );
        let mut pending = Vec::new();
        for bytes in text.as_bytes().chunks(13) {
            pending.extend_from_slice(bytes);
            record_bytes(&output, &mut pending);
        }
        let detail = output.detail();
        assert!(detail.len() <= LIMIT);
        assert!(detail.ends_with("Approve at https://login.example.test/abc"));
        assert!(!detail.contains('\u{fffd}'));
        assert!(updates.lock().unwrap().len() >= 2);
    }

    #[cfg(unix)]
    #[test]
    fn approval_without_newline_is_reported_while_login_waits() -> Result<()> {
        use std::{
            process::{Command, Stdio},
            sync::mpsc,
            time::Duration,
        };
        let (sent, received) = mpsc::channel();
        let output = LoginOutput::new(move |detail| {
            let _ = sent.send(detail.to_owned());
        });
        let mut child = Command::new("sh")
            .args([
                "-c",
                "printf 'Approve https://login.example.test/abc' >&2; exec sleep 30",
            ])
            .stderr(Stdio::piped())
            .spawn()?;
        let capture = output.capture(child.stderr.take().unwrap())?;
        let approval = received.recv_timeout(Duration::from_secs(1));
        let waiting = child.try_wait()?.is_none();
        child.kill()?;
        child.wait()?;
        drop(capture);
        assert!(waiting);
        assert!(approval?.contains("https://login.example.test/abc"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cancelling_capture_does_not_wait_for_inherited_stderr() -> Result<()> {
        use std::{
            process::{Command, Stdio},
            time::{Duration, Instant},
        };
        let directory = tempfile::tempdir()?;
        let pid_file = directory.path().join("descendant");
        let mut child = Command::new("sh")
            .args(["-c", "sleep 30 & echo $! > \"$REX_TEST_DESCENDANT\""])
            .env("REX_TEST_DESCENDANT", &pid_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let output = LoginOutput::new(|_| {});
        let capture = output.capture(child.stderr.take().unwrap())?;
        child.wait()?;
        let started = Instant::now();
        drop(capture);
        let elapsed = started.elapsed();
        let pid: i32 = std::fs::read_to_string(pid_file)?.trim().parse()?;
        if let Some(pid) = rustix::process::Pid::from_raw(pid) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        assert!(elapsed < Duration::from_secs(1));
        Ok(())
    }
}
