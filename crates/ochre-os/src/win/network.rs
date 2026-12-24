//! The IP Helper calls behind [`crate::network`]. They only read tables.

use std::net::Ipv4Addr;

use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetBestRoute2, GetIfEntry2, GetUnicastIpAddressTable, MIB_IF_ROW2,
    MIB_IPFORWARD_ROW2, MIB_UNICASTIPADDRESS_ROW, MIB_UNICASTIPADDRESS_TABLE,
};
use windows::Win32::NetworkManagement::Ndis::{IfOperStatusUp, NET_LUID_LH};
use windows::Win32::Networking::WinSock::{
    AF_INET, IN_ADDR, IN_ADDR_0, NldsDeprecated, NldsPreferred, SOCKADDR_IN, SOCKADDR_INET,
};

use crate::network::Network;

/// T3's documentation address: a real server such as 1.1.1.1 can have a route of its own past a
/// VPN.
const SOMEWHERE: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);

/// `HardwareInterface`, the first bit of `InterfaceAndOperStatusFlags`: off for the adapters of
/// VPNs, also those that carry a hardware address.
const HARDWARE: u8 = 1;

pub(crate) fn read() -> Network {
    Network {
        address: internet_address(),
        cards: card_addresses(),
    }
}

fn v4(address: &SOCKADDR_INET) -> Option<Ipv4Addr> {
    // SAFETY: every variant of the union starts with the family, and Windows filled it in (or it
    // is all zeroes).
    if unsafe { address.si_family } != AF_INET {
        return None;
    }
    // SAFETY: the family says the IPv4 variant is the one in use, and any bits are an address.
    let raw = unsafe { address.Ipv4.sin_addr.S_un.S_addr };
    let found = Ipv4Addr::from(raw.to_ne_bytes());
    (!found.is_unspecified() && !found.is_loopback()).then_some(found)
}

fn internet_address() -> Option<Ipv4Addr> {
    let to = SOCKADDR_INET {
        Ipv4: SOCKADDR_IN {
            sin_family: AF_INET,
            sin_addr: IN_ADDR {
                S_un: IN_ADDR_0 {
                    S_addr: u32::from_ne_bytes(SOMEWHERE.octets()),
                },
            },
            ..Default::default()
        },
    };
    let mut route = MIB_IPFORWARD_ROW2::default();
    let mut from = SOCKADDR_INET::default();
    // SAFETY: `to` is a complete IPv4 address, and `route` and `from` are live out-parameters.
    let found = unsafe { GetBestRoute2(None, 0, None, &to, 0, &mut route, &mut from) };
    found.ok().ok()?;
    v4(&from)
}

fn is_card_in_use(luid: NET_LUID_LH) -> bool {
    let mut row = MIB_IF_ROW2 {
        InterfaceLuid: luid,
        ..Default::default()
    };
    // SAFETY: `row` is a live in/out-parameter that names the interface by its LUID.
    let found = unsafe { GetIfEntry2(&mut row) };
    found.is_ok()
        && row.OperStatus == IfOperStatusUp
        && row.PhysicalAddressLength > 0
        && row.InterfaceAndOperStatusFlags._bitfield & HARDWARE != 0
}

fn card_addresses() -> Vec<Ipv4Addr> {
    let mut table: *mut MIB_UNICASTIPADDRESS_TABLE = std::ptr::null_mut();
    // SAFETY: `table` is a live out-parameter; on success it is freed once below.
    let read = unsafe { GetUnicastIpAddressTable(AF_INET, &mut table) };
    if read.is_err() || table.is_null() {
        return Vec::new();
    }
    // SAFETY: Windows returned a table with `NumEntries` rows laid out from `Table` on. The
    // pointer to the first row comes from the whole table, so it may reach all of them.
    let rows: Vec<MIB_UNICASTIPADDRESS_ROW> = unsafe {
        let first = (&raw const (*table).Table).cast::<MIB_UNICASTIPADDRESS_ROW>();
        std::slice::from_raw_parts(first, (*table).NumEntries as usize).to_vec()
    };
    // SAFETY: the table came from `GetUnicastIpAddressTable`, and the rows were copied out.
    unsafe { FreeMibTable(table.cast()) };
    rows.into_iter()
        .filter(|row| row.DadState == NldsPreferred || row.DadState == NldsDeprecated)
        .filter(|row| is_card_in_use(row.InterfaceLuid))
        .filter_map(|row| v4(&row.Address))
        .collect()
}
