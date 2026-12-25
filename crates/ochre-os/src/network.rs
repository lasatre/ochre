//! Which of the machine's addresses new internet connections use, read from the system's own
//! route, address and interface tables. Nothing is opened or sent, so no firewall has a reason to ask.

use std::net::Ipv4Addr;

/// How the machine reaches the internet right now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Network {
    /// The local address a new connection would come from.
    pub address: Option<Ipv4Addr>,
    /// The addresses in use on real network cards: a tunnel's (VPN) and other virtual ones are
    /// left out.
    pub cards: Vec<Ipv4Addr>,
}

impl Network {
    /// Whether a connection opened from `address` is dead by now (T3's rule). It dies when its
    /// network is gone, or when a tunnel takes over or ends; between two network cards that are
    /// both still there it usually lives on. Offline nothing is known to be better, so it stays.
    pub fn lost(&self, address: Ipv4Addr) -> bool {
        self.address.is_some_and(|now| {
            now != address && !(self.cards.contains(&now) && self.cards.contains(&address))
        })
    }
}

/// Reads the tables; empty when the system does not say. Takes about a
/// millisecond.
pub fn read() -> Network {
    #[cfg(windows)]
    {
        crate::win::network::read()
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::network::read()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Network::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 20);
    const WIFI: Ipv4Addr = Ipv4Addr::new(192, 168, 7, 5);
    const VPN: Ipv4Addr = Ipv4Addr::new(10, 8, 0, 2);

    fn network(address: Ipv4Addr, cards: &[Ipv4Addr]) -> Network {
        Network {
            address: Some(address),
            cards: cards.to_vec(),
        }
    }

    #[test]
    fn a_connection_is_lost_with_its_network_or_when_a_tunnel_comes_or_goes() {
        assert!(!network(LAN, &[LAN]).lost(LAN));
        // Another Wi-Fi.
        assert!(network(WIFI, &[WIFI]).lost(LAN));
        // A VPN takes over, and ends.
        assert!(network(VPN, &[LAN]).lost(LAN));
        assert!(network(LAN, &[LAN]).lost(VPN));
        // The cable is plugged in while the Wi-Fi stays.
        assert!(!network(LAN, &[LAN, WIFI]).lost(WIFI));
    }

    #[test]
    fn offline_nothing_is_lost_yet() {
        assert!(!Network::default().lost(LAN));
    }

    /// Reads this machine's tables, whatever they hold.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn the_tables_can_be_read() {
        let now = read();
        assert!(!now.cards.contains(&Ipv4Addr::LOCALHOST));
        assert!(now.address.is_none_or(|a| !a.is_unspecified()));
    }
}
