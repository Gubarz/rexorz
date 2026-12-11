use super::Request;
use std::{
    fs::{File, OpenOptions, Permissions, TryLockError},
    io,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        net::UnixDatagram,
    },
    path::PathBuf,
};

pub(super) enum Activation {
    Forwarded,
    Primary(Listener),
    Unavailable,
}

pub(super) struct Listener {
    pub socket: UnixDatagram,
    path: PathBuf,
    _lock: File,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Activation {
    pub(super) fn connect(toggle: bool, forward: bool) -> io::Result<Self> {
        let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
            return Ok(Self::Unavailable);
        };
        let directory = dir.metadata()?;
        if !dir.is_absolute()
            || !directory.is_dir()
            || directory.uid() != rustix::process::geteuid().as_raw()
            || directory.mode() & 0o077 != 0
        {
            return Ok(Self::Unavailable);
        }
        let path = dir.join("rexorz-activate.sock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(dir.join("rexorz-activate.lock"))?;
        let sender = UnixDatagram::unbound()?;
        sender.set_nonblocking(true)?;
        for _ in 0..20 {
            match lock.try_lock() {
                Ok(()) => {
                    match std::fs::remove_file(&path) {
                        Ok(()) => (),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                        Err(error) => return Err(error),
                    }
                    let listener = Listener {
                        socket: UnixDatagram::bind(&path)?,
                        path,
                        _lock: lock,
                    };
                    std::fs::set_permissions(&listener.path, Permissions::from_mode(0o600))?;
                    listener.socket.set_nonblocking(true)?;
                    return Ok(Self::Primary(listener));
                }
                Err(TryLockError::WouldBlock) if !forward => return Ok(Self::Unavailable),
                Err(TryLockError::WouldBlock) => match sender.send_to(&[u8::from(toggle)], &path) {
                    Ok(_) => return Ok(Self::Forwarded),
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    Err(error) => return Err(error),
                },
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
        Ok(Self::Unavailable)
    }
}

impl Listener {
    pub(super) async fn serve(self, events: &async_channel::Sender<Request>) -> anyhow::Result<()> {
        let socket = tokio::net::UnixDatagram::from_std(self.socket.try_clone()?)?;
        let mut message = [0u8; 8];
        loop {
            tokio::select! {
                () = events.closed() => return Ok(()),
                result = socket.recv(&mut message) => {
                    if result? == 1 && let Some(request) = match message[0] {
                        0 => Some(Request::Activate),
                        1 => Some(Request::Toggle),
                        _ => None,
                    } {
                        let _ = events.try_send(request);
                    }
                }
            }
        }
    }
}
