use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    io::{Errno, FdFlags, fcntl_setfd, read},
    net::{AddressFamily, SocketType, socket},
};
use std::mem::{offset_of, size_of};

pub(super) fn monitor() -> rustix::io::Result<OwnedFd> {
    let socket = socket(AddressFamily::ROUTE, SocketType::RAW, None)?;
    fcntl_setfd(&socket, FdFlags::CLOEXEC)?;
    fcntl_setfl(&socket, fcntl_getfl(&socket)? | OFlags::NONBLOCK)?;
    Ok(socket)
}

pub(super) fn changed(socket: impl AsFd) -> bool {
    let mut buffer = [0; 8192];
    let mut changed = false;
    loop {
        match read(&socket, &mut buffer) {
            Ok(0) => return changed,
            Ok(count) => changed |= path_event(&buffer[..count]),
            Err(Errno::INTR) => (),
            Err(Errno::NOBUFS) => changed = true,
            Err(_) => return changed,
        }
    }
}

fn path_event(message: &[u8]) -> bool {
    let Some(&[lo, hi, version, kind]) = message.first_chunk::<4>() else {
        return false;
    };
    if usize::from(u16::from_ne_bytes([lo, hi])) != message.len()
        || i32::from(version) != libc::RTM_VERSION
    {
        return false;
    }
    match i32::from(kind) {
        libc::RTM_DELADDR => true,
        libc::RTM_ADD | libc::RTM_DELETE | libc::RTM_CHANGE => default_destination(message),
        _ => false,
    }
}

fn default_destination(message: &[u8]) -> bool {
    let addrs = offset_of!(libc::rt_msghdr, rtm_addrs);
    let Some(mask) = message
        .get(addrs..addrs + 4)
        .and_then(<[u8]>::first_chunk::<4>)
    else {
        return false;
    };
    if i32::from_ne_bytes(*mask) & libc::RTA_DST == 0 {
        return false;
    }
    let Some(address) = message.get(size_of::<libc::rt_msghdr>()..) else {
        return false;
    };
    let Some(&[length, family]) = address.first_chunk::<2>() else {
        return false;
    };
    let Some(address) = address.get(..usize::from(length)) else {
        return false;
    };
    let ip = match i32::from(family) {
        libc::AF_INET => address.get(4..8),
        libc::AF_INET6 => address.get(8..24),
        _ => None,
    };
    ip.is_some_and(|bytes| bytes.iter().all(|byte| *byte == 0))
}
