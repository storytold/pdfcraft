use std::collections::BTreeSet;
use std::io::{self, IoSliceMut};
use std::net::{Ipv4Addr, UdpSocket};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use nix::ifaddrs::getifaddrs;
use nix::net::if_::InterfaceFlags;
use nix::sys::socket::{AddressFamily, ControlMessageOwned, MsgFlags, SockFlag, SockType, SockaddrIn, bind, recvmsg, setsockopt, socket, sockopt};

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);

fn listener() -> io::Result<UdpSocket> {
    #[cfg(target_vendor = "apple")]
    let flags = SockFlag::empty();
    #[cfg(not(target_vendor = "apple"))]
    let flags = SockFlag::SOCK_CLOEXEC;
    let fd = socket(AddressFamily::Inet, SockType::Datagram, flags, None)?;
    #[cfg(target_vendor = "apple")]
    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
    setsockopt(&fd, sockopt::ReuseAddr, &true)?;
    bind(fd.as_raw_fd(), &SockaddrIn::new(0, 0, 0, 0, 5353)).or_else(|_| bind(fd.as_raw_fd(), &SockaddrIn::new(0, 0, 0, 0, 0)))?;
    #[cfg(any(target_os = "android", target_os = "linux", target_vendor = "apple", target_os = "netbsd"))]
    setsockopt(&fd, sockopt::Ipv4PacketInfo, &true)?;
    #[cfg(any(target_os = "freebsd", target_os = "dragonfly", target_os = "openbsd"))]
    setsockopt(&fd, sockopt::Ipv4RecvIf, &true)?;
    let socket = UdpSocket::from(fd);
    socket.set_multicast_ttl_v4(255)?;
    socket.set_read_timeout(Some(Duration::from_millis(80)))?;
    Ok(socket)
}

fn packet(socket: &UdpSocket, bytes: &mut [u8], control: &mut [u8]) -> io::Result<Option<(u32, usize)>> {
    let mut data = [IoSliceMut::new(bytes)];
    let msg = recvmsg::<SockaddrIn>(socket.as_raw_fd(), &mut data, Some(control), MsgFlags::empty())?;
    if msg.flags.contains(MsgFlags::MSG_TRUNC) || msg.address.is_none_or(|a| a.port() != 5353) {
        return Ok(None);
    }
    for ancillary in msg.cmsgs()? {
        match ancillary {
            #[cfg(any(target_os = "android", target_os = "linux", target_vendor = "apple", target_os = "netbsd"))]
            ControlMessageOwned::Ipv4PacketInfo(info) => return Ok(Some((info.ipi_ifindex as u32, msg.bytes))),
            #[cfg(any(target_os = "freebsd", target_os = "dragonfly", target_os = "openbsd"))]
            ControlMessageOwned::Ipv4RecvIf(info) => return Ok(Some((u32::from(info.sdl_index), msg.bytes))),
            _ => {}
        }
    }
    Ok(None)
}

pub(in crate::discovery) fn exchange(
    questions: &[Vec<u8>],
    cancelled: &impl Fn() -> bool,
    mut receive: impl FnMut(u32, &[u8]),
) -> Result<(), String> {
    let socket = listener().map_err(|e| e.to_string())?;
    let mut interfaces = BTreeSet::new();
    let flags = InterfaceFlags::IFF_UP | InterfaceFlags::IFF_MULTICAST;
    for adapter in getifaddrs().map_err(|e| e.to_string())? {
        if adapter.flags.contains(flags)
            && !adapter.flags.contains(InterfaceFlags::IFF_LOOPBACK)
            && let Some(ip) = adapter.address.and_then(|a| a.as_sockaddr_in().map(SockaddrIn::ip))
            && !interfaces.contains(&ip)
            && socket.join_multicast_v4(&GROUP, &ip).is_ok()
        {
            interfaces.insert(ip);
        }
    }
    let send = || {
        let mut sent = false;
        for ip in &interfaces {
            if rustix::net::sockopt::set_ip_multicast_if(&socket, ip).is_ok() {
                for question in questions {
                    sent |= socket.send_to(question, (GROUP, 5353)).is_ok();
                }
            }
        }
        sent
    };
    if !send() {
        return Err("No active multicast interface could browse for scanners.".into());
    }
    let start = Instant::now();
    let mut repeated = false;
    let mut bytes = [0; 9000];
    #[repr(C, align(16))]
    struct Control([u8; 128]);
    const { assert!(align_of::<Control>() >= align_of::<nix::libc::cmsghdr>()) };
    let mut control = Control([0; 128]);
    while !cancelled() && start.elapsed() < Duration::from_millis(1700) {
        if !repeated && start.elapsed() >= Duration::from_secs(1) {
            send();
            repeated = true;
        }
        match packet(&socket, &mut bytes, &mut control.0) {
            Ok(Some((link, n))) => receive(link, &bytes[..n]),
            Ok(None) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => receive(0, &[]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multicast_descriptor_closes_on_exec() {
        let socket = listener().unwrap();
        assert!(rustix::io::fcntl_getfd(&socket).unwrap().contains(rustix::io::FdFlags::CLOEXEC));
    }
}
