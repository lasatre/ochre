//! The addresses behind [`crate::network`], from the kernel's own tables.

use std::net::{Ipv4Addr, UdpSocket};
use std::path::Path;

use crate::network::Network;

/// T3's documentation address: a real server such as 1.1.1.1 can have a route of its own past a
/// VPN.
const SOMEWHERE: (Ipv4Addr, u16) = (Ipv4Addr::new(192, 0, 2, 1), 9);

pub(crate) fn read() -> Network {
    Network {
        address: internet_address(),
        cards: card_addresses(Path::new("/sys/class/net")),
    }
}

/// Connecting a UDP socket sends nothing: the kernel only picks the route, by the rules a VPN sets
/// too, and the address that goes with it.
fn internet_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect(SOMEWHERE).ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(a) if !a.is_unspecified() && !a.is_loopback() => Some(a),
        _ => None,
    }
}

fn card_addresses(sys: &Path) -> Vec<Ipv4Addr> {
    addresses()
        .into_iter()
        .filter(|(name, address)| !address.is_loopback() && is_card(sys, name, 4))
        .map(|(_, address)| address)
        .collect()
}

/// A network card has a device; a bridge, bond or VLAN stands for the card it lies on.
fn is_card(sys: &Path, name: &str, depth: u8) -> bool {
    let dir = sys.join(name);
    if dir.join("device").exists() {
        return true;
    }
    depth > 0
        && std::fs::read_dir(&dir).is_ok_and(|entries| {
            entries.flatten().any(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.strip_prefix("lower_"))
                    .is_some_and(|lower| is_card(sys, lower, depth - 1))
            })
        })
}

/// The IPv4 addresses of the interfaces that are up and connected.
fn addresses() -> Vec<(String, Ipv4Addr)> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `list` is a live out-parameter; on success it is freed once below.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut at = list;
    const IN_USE: libc::c_uint = (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_uint;
    // SAFETY: `at` is null or an entry of the list, which stays allocated until it is freed below.
    while let Some(entry) = unsafe { at.as_ref() } {
        at = entry.ifa_next;
        // SAFETY: an address is null or points at a socket address, which starts with its family.
        let is_v4 = unsafe { entry.ifa_addr.as_ref() }
            .is_some_and(|a| libc::c_int::from(a.sa_family) == libc::AF_INET);
        if !is_v4 || entry.ifa_flags & IN_USE != IN_USE {
            continue;
        }
        // SAFETY: the family says it is an IPv4 socket address; it may lie unaligned.
        let address = unsafe { entry.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned() };
        // SAFETY: the kernel's names are NUL-terminated and live as long as the list.
        let name = unsafe { std::ffi::CStr::from_ptr(entry.ifa_name) };
        out.push((
            name.to_string_lossy().into_owned(),
            Ipv4Addr::from(address.sin_addr.s_addr.to_ne_bytes()),
        ));
    }
    // SAFETY: `list` came from `getifaddrs`, and nothing points into it any more.
    unsafe { libc::freeifaddrs(list) };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_are_told_from_tunnels() {
        let dir = tempfile::tempdir().expect("dir");
        for made in [
            "eth0/device",
            "br0/lower_eth0",
            "wg0",
            "docker0/lower_veth1",
            "veth1",
        ] {
            std::fs::create_dir_all(dir.path().join(made)).expect("made");
        }
        let card = |name| is_card(dir.path(), name, 4);
        assert!(card("eth0") && card("br0"));
        assert!(!card("wg0") && !card("docker0") && !card("none"));
    }

    #[test]
    fn the_loopback_address_is_in_the_kernels_list() {
        assert!(addresses().contains(&("lo".to_owned(), Ipv4Addr::LOCALHOST)));
    }
}
