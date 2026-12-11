//! Which of this machine's addresses Ochre may offer to other devices (T3's `DirectEndpoints` and
//! `startupAccess`): private IPv4 addresses of real adapters, never public ones (credentials
//! travel over HTTP there), never the host-only adapters of containers and virtual machines.

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr};

/// One network adapter as the operating system reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Iface {
    pub name: String,
    pub mac: String,
    pub addrs: Vec<IpAddr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AddrKind {
    /// The local network.
    Lan,
    /// Reached through Tailscale's adapter.
    Tailnet,
}

/// An address Ochre may listen on.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Candidate {
    pub ip: Ipv4Addr,
    pub kind: AddrKind,
    pub iface: String,
}

/// Every adapter the system lists, with its addresses.
pub fn list() -> Vec<Iface> {
    let networks = sysinfo::Networks::new_with_refreshed_list();
    let mut out: Vec<Iface> = networks
        .iter()
        .map(|(name, data)| Iface {
            name: name.clone(),
            mac: data.mac_address().to_string(),
            addrs: data.ip_networks().iter().map(|n| n.addr).collect(),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 100.64.0.0/10, the shared address space Tailscale hands out.
pub fn is_tailnet_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..=127).contains(&b)
}

/// A LAN, tailnet or carrier-grade-NAT address, never link-local or loopback. T3's
/// `isPrivateNetworkAddress` without loopback (a loopback address is not one to advertise).
pub fn is_private_v4(ip: Ipv4Addr) -> bool {
    !ip.is_link_local() && !ip.is_loopback() && (ip.is_private() || is_tailnet_v4(ip))
}

/// Whether a peer may use a listener that is not loopback: both ends private or loopback, so a
/// router port forward or a cloud VM cannot hand it public clients (T3's
/// `acceptsPrivateNetworkConnection`).
pub fn accepts_private_connection(local: IpAddr, remote: IpAddr) -> bool {
    let ok = |ip: IpAddr| match unmap(ip) {
        IpAddr::V4(v4) => v4.is_loopback() || is_private_v4(v4),
        IpAddr::V6(_) => false,
    };
    ok(local) && ok(remote)
}

fn unmap(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    }
}

/// Container and VM networks (Docker, libvirt, VMware, VirtualBox, Hyper-V, macOS `bridge100`+):
/// private addresses only this machine reaches. A host bridge such as `br0` carries the LAN
/// address, so it stays listed.
pub fn is_virtual_interface(name: &str) -> bool {
    const PREFIXES: [&str; 12] = [
        "docker",
        "br-",
        "veth",
        "virbr",
        "vmnet",
        "vboxnet",
        "vEthernet",
        "podman",
        "cni",
        "flannel",
        "cali",
        "lxcbr",
    ];
    if PREFIXES.iter().any(|p| name.starts_with(p)) || name.starts_with("lxdbr") {
        return true;
    }
    // `bridge100` and up.
    name.strip_prefix("bridge").is_some_and(|rest| {
        rest.len() >= 3 && rest.bytes().all(|b| b.is_ascii_digit()) && !rest.starts_with('0')
    })
}

/// VirtualBox and VMware host-only adapters on Windows; their names are mutable, their MACs are not.
pub fn is_windows_host_adapter(mac: &str) -> bool {
    let mac = mac.to_ascii_lowercase();
    mac.starts_with("0a:00:27:") || mac.starts_with("00:50:56:c0:00:")
}

fn is_tailscale_interface(iface: &Iface) -> bool {
    iface.name.to_ascii_lowercase().starts_with("tailscale")
        || iface.addrs.iter().any(|a| match a {
            IpAddr::V6(v6) => v6.segments()[0] == 0xfd7a && v6.segments()[1] == 0x115c,
            IpAddr::V4(_) => false,
        })
}

/// The addresses to listen on, one per usable IPv4 address, sorted so the order is stable.
pub fn candidates(ifaces: &[Iface], windows: bool) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    for iface in ifaces {
        if is_virtual_interface(&iface.name) || (windows && is_windows_host_adapter(&iface.mac)) {
            continue;
        }
        let tailscale = is_tailscale_interface(iface);
        for addr in &iface.addrs {
            let IpAddr::V4(ip) = addr else { continue };
            if !is_private_v4(*ip) {
                continue;
            }
            let candidate = Candidate {
                ip: *ip,
                kind: if tailscale || is_tailnet_v4(*ip) {
                    AddrKind::Tailnet
                } else {
                    AddrKind::Lan
                },
                iface: iface.name.clone(),
            };
            if !out.iter().any(|c| c.ip == candidate.ip) {
                out.push(candidate);
            }
        }
    }
    out.sort_by_key(|c| (c.kind != AddrKind::Lan, c.ip));
    out
}

/// Narrows [`candidates`] to the one address the user chose, if any.
pub fn choose(all: Vec<Candidate>, interface: Option<&str>) -> Vec<Candidate> {
    match interface {
        None => all,
        Some(ip) => all.into_iter().filter(|c| c.ip.to_string() == ip).collect(),
    }
}

/// A short fingerprint of the adapters' addresses: changes when a network comes or goes, which a
/// tunnel's connector (resolving its edge only at start) must notice.
pub fn signature(ifaces: &[Iface]) -> String {
    let mut parts: Vec<String> = ifaces
        .iter()
        .flat_map(|i| i.addrs.iter().map(move |a| format!("{}={a}", i.name)))
        .collect();
    parts.sort();
    parts.join(",")
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn iface(name: &str, mac: &str, addrs: &[&str]) -> Iface {
        Iface {
            name: name.into(),
            mac: mac.into(),
            addrs: addrs.iter().map(|a| a.parse().unwrap()).collect(),
        }
    }

    #[test]
    fn only_private_addresses_of_real_adapters_are_offered() {
        let all = [
            iface(
                "Ethernet",
                "aa:bb:cc:00:00:01",
                &["192.168.1.20", "fe80::1"],
            ),
            iface("Wi-Fi", "aa:bb:cc:00:00:02", &["203.0.113.9"]),
            iface("vEthernet (WSL)", "aa:bb:cc:00:00:03", &["172.28.0.1"]),
            iface(
                "VirtualBox Host-Only",
                "0a:00:27:00:00:09",
                &["192.168.56.1"],
            ),
            iface("docker0", "aa:bb:cc:00:00:04", &["172.17.0.1"]),
            iface("Loopback", "", &["127.0.0.1"]),
            iface(
                "Local Area Connection",
                "aa:bb:cc:00:00:05",
                &["169.254.3.4"],
            ),
            iface("Tailscale", "aa:bb:cc:00:00:06", &["100.101.102.103"]),
        ];
        let found = candidates(&all, true);
        let ips: Vec<_> = found.iter().map(|c| c.ip.to_string()).collect();
        assert_eq!(ips, ["192.168.1.20", "100.101.102.103"]);
        assert_eq!(found[0].kind, AddrKind::Lan);
        assert_eq!(found[1].kind, AddrKind::Tailnet);
        // The VirtualBox MAC is only a host adapter on Windows.
        assert!(
            candidates(&all, false)
                .iter()
                .any(|c| c.ip.to_string() == "192.168.56.1")
        );
    }

    #[test]
    fn a_chosen_address_narrows_the_list_and_a_missing_one_empties_it() {
        let all = candidates(
            &[iface(
                "Ethernet",
                "aa:bb:cc:00:00:01",
                &["192.168.1.20", "10.0.0.5"],
            )],
            true,
        );
        assert_eq!(all.len(), 2);
        assert_eq!(choose(all.clone(), Some("10.0.0.5")).len(), 1);
        assert!(choose(all, Some("10.0.0.99")).is_empty());
    }

    #[test]
    fn both_ends_must_be_private_for_a_listener_beyond_loopback() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(accepts_private_connection(
            ip("192.168.1.20"),
            ip("192.168.1.77")
        ));
        assert!(accepts_private_connection(
            ip("192.168.1.20"),
            ip("127.0.0.1")
        ));
        assert!(accepts_private_connection(
            ip("100.64.0.1"),
            ip("100.100.1.2")
        ));
        assert!(accepts_private_connection(
            ip("192.168.1.20"),
            ip("::ffff:10.0.0.4")
        ));
        // A router port forward hands a public client to a private local address.
        assert!(!accepts_private_connection(
            ip("192.168.1.20"),
            ip("198.51.100.4")
        ));
        assert!(!accepts_private_connection(
            ip("198.51.100.4"),
            ip("192.168.1.20")
        ));
        assert!(!accepts_private_connection(
            ip("192.168.1.20"),
            ip("fe80::1")
        ));
        assert!(!accepts_private_connection(
            ip("192.168.1.20"),
            ip("169.254.1.1")
        ));
    }

    #[test]
    fn virtual_adapter_names_follow_t3() {
        for name in [
            "docker0",
            "br-1a2b",
            "veth9",
            "virbr0",
            "vmnet8",
            "vEthernet (Default Switch)",
            "bridge100",
        ] {
            assert!(is_virtual_interface(name), "{name}");
        }
        for name in ["br0", "vmbr0", "Ethernet", "eth0", "bridge0", "bridge1"] {
            assert!(!is_virtual_interface(name), "{name}");
        }
    }

    #[test]
    fn the_signature_changes_when_a_network_comes_or_goes() {
        let a = [iface("Ethernet", "", &["192.168.1.20"])];
        let b = [
            iface("Ethernet", "", &["192.168.1.20"]),
            iface("Wi-Fi", "", &["10.0.0.4"]),
        ];
        assert_ne!(signature(&a), signature(&b));
        assert_eq!(signature(&a), signature(&a));
    }
}
