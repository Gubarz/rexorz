use anyhow::{Context, Result, bail, ensure};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    net::sockopt::socket_peercred,
    process::{PidfdFlags, geteuid, getppid, pidfd_open},
};
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixListener, UnixStream},
    },
    path::Path,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const HANDOFF: &str = "REXORZ_UPDATE_HANDOFF";
pub(super) const READY_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(30);
const READY: u8 = b'R';
const COMMITTED: u8 = b'C';

fn address(token: Uuid) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(format!("rexorz-update-{token}").as_bytes())
}

pub(super) struct Replacement {
    listener: UnixListener,
    child: Option<Child>,
}

impl Replacement {
    pub(super) fn spawn(path: &Path, args: &[OsString]) -> Result<Self> {
        let token = Uuid::new_v4();
        let listener = UnixListener::bind_addr(&address(token)?)?;
        listener.set_nonblocking(true)?;
        let child = Command::new(path)
            .args(args)
            .env(HANDOFF, token.to_string())
            .spawn()
            .context("Could not start new release")?;
        Ok(Self {
            listener,
            child: Some(child),
        })
    }

    pub(super) fn wait_ready(&mut self, timeout: Duration) -> Result<UnixStream> {
        let child = self
            .child
            .as_mut()
            .context("Replacement was already committed")?;
        let deadline = Instant::now() + timeout;
        let mut endpoint = None;
        loop {
            if let Some(exit) = child.try_wait()? {
                bail!("New release exited before reporting readiness: {exit}");
            }
            ensure!(
                Instant::now() < deadline,
                "New release did not report readiness in time"
            );
            if endpoint.is_none() {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        let peer = socket_peercred(&stream)?;
                        if peer.uid == geteuid()
                            && peer.pid.as_raw_nonzero().get() as u32 == child.id()
                        {
                            stream.set_nonblocking(true)?;
                            endpoint = Some(stream);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error.into()),
                }
            }
            if let Some(mut stream) = endpoint.take() {
                let mut message = [0];
                match stream.read(&mut message) {
                    Ok(1) if message == [READY] => return Ok(stream),
                    Ok(_) => bail!("New release closed or rejected the readiness handoff"),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        endpoint = Some(stream)
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub(super) fn commit(mut self, mut endpoint: UnixStream) -> Result<()> {
        let child = self
            .child
            .as_mut()
            .context("Replacement was already committed")?;
        if let Some(exit) = child.try_wait()? {
            bail!("New release exited during the update handoff: {exit}");
        }
        endpoint
            .write_all(&[COMMITTED])
            .context("Confirming the install with the new release")?;
        self.child.take();
        Ok(())
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub(super) struct Handoff {
    stream: UnixStream,
    parent: OwnedFd,
}

impl Handoff {
    pub(super) fn connect() -> Result<Option<Self>> {
        let Some(token) = std::env::var_os(HANDOFF) else {
            return Ok(None);
        };
        // This runs at process entry, before the desktop or any threads are started.
        unsafe { std::env::remove_var(HANDOFF) };
        let token = Uuid::parse_str(token.to_str().context("Invalid update handoff token")?)?;
        let stream = UnixStream::connect_addr(&address(token)?)
            .context("Connecting to the updating desktop")?;
        let peer = socket_peercred(&stream)?;
        ensure!(
            peer.uid == geteuid() && Some(peer.pid) == getppid(),
            "Update handoff did not come from the parent desktop"
        );
        let parent = pidfd_open(peer.pid, PidfdFlags::empty())?;
        stream.set_read_timeout(Some(READY_TIMEOUT))?;
        Ok(Some(Self { stream, parent }))
    }

    pub(super) fn ready(mut self) -> Result<()> {
        self.stream.write_all(&[READY])?;
        let mut reply = [0];
        self.stream
            .read_exact(&mut reply)
            .context("Waiting for the update commit")?;
        ensure!(reply == [COMMITTED], "Update commit was not acknowledged");

        let deadline = Instant::now() + EXIT_TIMEOUT;
        let mut fds = [PollFd::new(&self.parent, PollFlags::IN)];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "Previous desktop did not exit after the update"
            );
            let timeout = Timespec {
                tv_sec: remaining.as_secs() as i64,
                tv_nsec: remaining.subsec_nanos().into(),
            };
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) => bail!("Previous desktop did not exit after the update"),
                Ok(_) => return Ok(()),
                Err(error) if error == rustix::io::Errno::INTR => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}
