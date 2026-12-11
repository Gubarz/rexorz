use std::{io, path::Path};

#[cfg(unix)]
pub(super) use tokio::net::UnixStream as LocalStream;
#[cfg(windows)]
pub(super) use tokio::net::windows::named_pipe::NamedPipeClient as LocalStream;

#[cfg(unix)]
pub(super) async fn connect(path: &Path) -> io::Result<LocalStream> {
    LocalStream::connect(path).await
}

#[cfg(windows)]
pub(crate) fn is_local_pipe(path: &Path) -> bool {
    const PREFIX: &str = r"\\.\pipe\";
    let path_string = path.as_os_str().to_string_lossy();
    path_string.len() > PREFIX.len()
        && path_string
            .get(..PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
}

#[cfg(windows)]
pub(super) async fn connect(path: &Path) -> io::Result<LocalStream> {
    use std::time::Duration;
    use tokio::{
        net::windows::named_pipe::ClientOptions,
        time::{sleep, timeout},
    };
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;

    if !is_local_pipe(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a local Rex named pipe",
        ));
    }
    timeout(Duration::from_secs(3), async {
        loop {
            match ClientOptions::new().open(path) {
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    sleep(Duration::from_millis(50)).await;
                }
                result => return result,
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the local Rex named pipe is busy"))?
}
