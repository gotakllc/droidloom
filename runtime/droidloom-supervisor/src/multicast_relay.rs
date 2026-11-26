//! Bounded ATAK multicast relay between the Android veth and host LAN.

use std::ffi::CString;
use std::fs;
use std::io;
use std::mem::size_of;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::thread::JoinHandle;

const ATAK_GROUP: Ipv4Addr = Ipv4Addr::new(239, 2, 3, 1);
const ATAK_PORT: u16 = 6969;

pub(crate) struct MulticastRelay {
    stop: OwnedFd,
    thread: Option<JoinHandle<()>>,
}

impl MulticastRelay {
    pub(crate) fn start(cell_interface: &str) -> io::Result<Option<Self>> {
        let Some(lan_interface) = default_route_interface(cell_interface)? else {
            eprintln!("droidloom-supervisor: ATAK multicast relay disabled: no default route");
            return Ok(None);
        };
        if lan_interface == cell_interface { return Ok(None); }
        let cell = multicast_socket(cell_interface)?;
        let lan = multicast_socket(&lan_interface)?;
        let stop = owned_fd(unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) })?;
        let wake = stop.try_clone()?;
        let thread = std::thread::Builder::new()
            .name("droidloom-atak-mcast".into())
            .spawn(move || serve(&cell, &lan, &wake))?;
        eprintln!("droidloom-supervisor: relaying ATAK multicast {ATAK_GROUP}:{ATAK_PORT} between {cell_interface} and {lan_interface}");
        Ok(Some(Self { stop, thread: Some(thread) }))
    }
}

impl Drop for MulticastRelay {
    fn drop(&mut self) {
        let value = 1_u64;
        unsafe { libc::write(self.stop.as_raw_fd(), (&raw const value).cast(), size_of::<u64>()) };
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}

fn default_route_interface(excluded_interface: &str) -> io::Result<Option<String>> {
    let routes = fs::read_to_string("/proc/net/route")?;
    Ok(select_default_route(&routes, excluded_interface))
}

fn select_default_route(routes: &str, excluded_interface: &str) -> Option<String> {
    routes
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let interface = fields.next()?;
            let destination = fields.next()?;
            let _gateway = fields.next()?;
            let flags = u16::from_str_radix(fields.next()?, 16).ok()?;
            let _ref_count = fields.next()?;
            let _use_count = fields.next()?;
            let metric = fields.next()?.parse::<u32>().ok()?;
            (interface != excluded_interface
                && destination == "00000000"
                && flags & libc::RTF_UP as u16 != 0)
                .then(|| (metric, interface.to_owned()))
        })
        .min_by_key(|(metric, _)| *metric)
        .map(|(_, interface)| interface)
}

fn multicast_socket(interface: &str) -> io::Result<OwnedFd> {
    let name = CString::new(interface).map_err(io::Error::other)?;
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    if index == 0 { return Err(io::Error::last_os_error()); }
    let socket = owned_fd(unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) })?;
    set_int(&socket, libc::SOL_SOCKET, libc::SO_REUSEADDR, 1)?;
    set_int(&socket, libc::IPPROTO_IP, libc::IP_MULTICAST_LOOP, 0)?;
    set_int(&socket, libc::IPPROTO_IP, libc::IP_MULTICAST_ALL, 0)?;
    let address = sockaddr(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, ATAK_PORT));
    cvt(unsafe { libc::bind(socket.as_raw_fd(), (&raw const address).cast(), socklen::<libc::sockaddr_in>()) })?;
    let request = libc::ip_mreqn {
        imr_multiaddr: libc::in_addr { s_addr: u32::from_ne_bytes(ATAK_GROUP.octets()) },
        imr_address: libc::in_addr { s_addr: 0 },
        imr_ifindex: i32::try_from(index).map_err(io::Error::other)?,
    };
    set_value(&socket, libc::IPPROTO_IP, libc::IP_ADD_MEMBERSHIP, &request)?;
    set_value(&socket, libc::IPPROTO_IP, libc::IP_MULTICAST_IF, &request)?;
    Ok(socket)
}

fn serve(cell: &OwnedFd, lan: &OwnedFd, stop: &OwnedFd) {
    let mut buffer = [0_u8; 65_535];
    loop {
        let mut fds = [
            libc::pollfd { fd: cell.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: lan.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: stop.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        ];
        if unsafe { libc::poll(fds.as_mut_ptr(), 3, -1) } < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted { continue; }
            return;
        }
        if fds[2].revents != 0 { return; }
        if fds[0].revents & libc::POLLIN != 0 { forward(cell, lan, &mut buffer); }
        if fds[1].revents & libc::POLLIN != 0 { forward(lan, cell, &mut buffer); }
    }
}

fn forward(source: &OwnedFd, destination: &OwnedFd, buffer: &mut [u8]) {
    let received = unsafe { libc::recv(source.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len(), 0) };
    let Ok(length) = usize::try_from(received) else { return; };
    let address = sockaddr(SocketAddrV4::new(ATAK_GROUP, ATAK_PORT));
    if unsafe { libc::sendto(destination.as_raw_fd(), buffer.as_ptr().cast(), length, 0, (&raw const address).cast(), socklen::<libc::sockaddr_in>()) } < 0 {
        eprintln!("droidloom-supervisor: ATAK multicast relay send failed: {}", io::Error::last_os_error());
    }
}

fn sockaddr(address: SocketAddrV4) -> libc::sockaddr_in {
    libc::sockaddr_in { sin_family: libc::AF_INET as libc::sa_family_t, sin_port: address.port().to_be(), sin_addr: libc::in_addr { s_addr: u32::from_ne_bytes(address.ip().octets()) }, sin_zero: [0; 8] }
}

fn set_int(socket: &OwnedFd, level: libc::c_int, option: libc::c_int, value: libc::c_int) -> io::Result<()> { set_value(socket, level, option, &value) }
fn set_value<T>(socket: &OwnedFd, level: libc::c_int, option: libc::c_int, value: &T) -> io::Result<()> {
    cvt(unsafe { libc::setsockopt(socket.as_raw_fd(), level, option, (value as *const T).cast(), socklen::<T>()) })
}
fn owned_fd(fd: libc::c_int) -> io::Result<OwnedFd> {
    if fd < 0 { Err(io::Error::last_os_error()) } else { Ok(unsafe { OwnedFd::from_raw_fd(fd) }) }
}
fn cvt(result: libc::c_int) -> io::Result<()> { if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) } }
fn socklen<T>() -> libc::socklen_t { libc::socklen_t::try_from(size_of::<T>()).expect("socket value size fits") }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn atak_endpoint_is_stable() { assert_eq!((ATAK_GROUP, ATAK_PORT), (Ipv4Addr::new(239, 2, 3, 1), 6969)); }
    #[test]
    fn socket_address_is_network_order() {
        let address = sockaddr(SocketAddrV4::new(ATAK_GROUP, ATAK_PORT));
        assert_eq!(address.sin_port, ATAK_PORT.to_be());
        assert_eq!(address.sin_addr.s_addr.to_ne_bytes(), ATAK_GROUP.octets());
    }

    #[test]
    fn relay_uses_lowest_metric_non_cell_default_route() {
        let routes = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\n\
                      dlh1000 00000000 00000000 0001 0 0 0 00000000 0 0 0\n\
                      tailscale0 00000000 00000000 0001 0 0 500 00000000 0 0 0\n\
                      wlo1 00000000 0108A8C0 0003 0 0 100 00000000 0 0 0\n";
        assert_eq!(
            select_default_route(routes, "dlh1000").as_deref(),
            Some("wlo1")
        );
    }

    #[test]
    fn relay_stays_disabled_without_an_external_default_route() {
        let routes = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\n\
                      dlh1000 00000000 00000000 0001 0 0 0 00000000 0 0 0\n";
        assert_eq!(select_default_route(routes, "dlh1000"), None);
    }
}
