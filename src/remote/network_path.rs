use rustix::{
    fd::{AsFd, OwnedFd},
    io::Errno,
    net::{
        AddressFamily, RecvFlags, SocketFlags, SocketType, bind, netlink::SocketAddrNetlink,
        recvfrom, socket_with,
    },
};
use std::fs;

const IPV4_ADDRESS: u32 = 0x10;
const IPV4_ROUTE: u32 = 0x40;
const IPV6_ADDRESS: u32 = 0x100;
const IPV6_ROUTE: u32 = 0x400;
const DEL_ADDRESS: u16 = 21;
const NEW_ROUTE: u16 = 24;
const DEL_ROUTE: u16 = 25;
const NETLINK_HEADER: usize = 16;
const ROUTE_HEADER: usize = 12;
const ADDRESS_HEADER: usize = 8;
const IPV4: u8 = 2;
const IPV6: u8 = 10;

pub(super) fn monitor() -> rustix::io::Result<OwnedFd> {
    let socket = socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    bind(
        &socket,
        &SocketAddrNetlink::new(0, IPV4_ADDRESS | IPV4_ROUTE | IPV6_ADDRESS | IPV6_ROUTE),
    )?;
    Ok(socket)
}

pub(super) fn changed(socket: impl AsFd) -> bool {
    let mut buffer = [0; 8192];
    let mut changed = false;
    loop {
        match recvfrom(&socket, &mut buffer[..], RecvFlags::TRUNC) {
            Ok((_, size, Some(sender))) => {
                if SocketAddrNetlink::try_from(sender).is_ok_and(|address| address.pid() == 0) {
                    changed |= buffer
                        .get(..size)
                        .is_none_or(|bytes| path_changed(bytes, default_interface));
                }
            }
            Ok(_) | Err(Errno::INTR) => (),
            Err(Errno::NOBUFS) => changed = true,
            Err(_) => return changed,
        }
    }
}

fn default_interface(family: u8, index: u32) -> bool {
    const NO_IPV6_PREFIX: &str = "00000000000000000000000000000000";
    let (routes, ipv4) = match family {
        IPV4 => ("/proc/net/route", true),
        IPV6 => ("/proc/net/ipv6_route", false),
        _ => return false,
    };
    let Ok(routes) = fs::read_to_string(routes) else {
        return false;
    };
    routes.lines().any(|entry| {
        let mut columns = entry.split_ascii_whitespace();
        let interface = if ipv4 {
            let Some(interface) = columns.next() else {
                return false;
            };
            if columns.next() != Some("00000000") {
                return false;
            }
            interface
        } else {
            if columns.next() != Some(NO_IPV6_PREFIX) || columns.next() != Some("00") {
                return false;
            }
            let Some(interface) = columns.next_back() else {
                return false;
            };
            interface
        };
        interface != "lo"
            && fs::read_to_string(format!("/sys/class/net/{interface}/ifindex"))
                .ok()
                .and_then(|value| value.trim().parse::<u32>().ok())
                == Some(index)
    })
}

fn path_changed(mut messages: &[u8], default_interface: impl Fn(u8, u32) -> bool) -> bool {
    while let Some(header) = messages.first_chunk::<NETLINK_HEADER>() {
        let [a, b, c, d, ty_lo, ty_hi, ..] = *header;
        let len = u32::from_ne_bytes([a, b, c, d]) as usize;
        let Some(message) = messages.get(..len) else {
            break;
        };
        let kind = u16::from_ne_bytes([ty_lo, ty_hi]);
        if matches!(kind, NEW_ROUTE | DEL_ROUTE) && message.len() >= NETLINK_HEADER + ROUTE_HEADER {
            let family = message[NETLINK_HEADER];
            let destination_prefix = message[NETLINK_HEADER + 1];
            let route_type = message[NETLINK_HEADER + 7];
            if matches!(family, IPV4 | IPV6) && destination_prefix == 0 && route_type == 1 {
                return true;
            }
        }
        if kind == DEL_ADDRESS
            && let Some(address) = message
                .get(NETLINK_HEADER..)
                .and_then(<[u8]>::first_chunk::<ADDRESS_HEADER>)
        {
            let [family, _, flags, scope, a, b, c, d] = *address;
            let index = u32::from_ne_bytes([a, b, c, d]);
            if scope == 0 && (family != IPV6 || flags & 1 == 0) && default_interface(family, index)
            {
                return true;
            }
        }
        if len < NETLINK_HEADER {
            break;
        }
        let Some(rest) = messages.get(len.next_multiple_of(4)..) else {
            break;
        };
        messages = rest;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_route_changes_trigger_reconnect() {
        fn route(kind: u16, family: u8, destination_prefix: u8) -> [u8; 28] {
            let mut message = [0; 28];
            message[..4].copy_from_slice(&28_u32.to_ne_bytes());
            message[4..6].copy_from_slice(&kind.to_ne_bytes());
            message[16] = family;
            message[17] = destination_prefix;
            message[23] = 1;
            message
        }
        assert!(path_changed(&route(NEW_ROUTE, 2, 0), |_, _| false));
        assert!(path_changed(&route(DEL_ROUTE, 10, 0), |_, _| false));
        assert!(!path_changed(&route(NEW_ROUTE, 2, 24), |_, _| false));
        assert!(!path_changed(&route(23, 2, 0), |_, _| false));
        assert!(!path_changed(&route(NEW_ROUTE, 2, 0)[..27], |_, _| false));

        let datagram = [route(NEW_ROUTE, 2, 16), route(DEL_ROUTE, 10, 0)].concat();
        assert!(path_changed(&datagram, |_, _| false));
    }

    #[test]
    fn removing_primary_address_reconnects_without_reacting_to_container_interfaces() {
        let mut message = [0; 24];
        message[..4].copy_from_slice(&24_u32.to_ne_bytes());
        message[4..6].copy_from_slice(&DEL_ADDRESS.to_ne_bytes());
        message[16] = IPV4;
        message[20..24].copy_from_slice(&78_u32.to_ne_bytes());
        assert!(path_changed(&message, |family, index| family == IPV4 && index == 78));
        assert!(!path_changed(&message, |_, index| index == 12));

        message[16] = IPV6;
        message[18] = 1;
        assert!(!path_changed(&message, |_, _| true));
    }
}
