//! The TCP ports this PC listens on, from the table `netstat` prints.

use std::net::{Ipv4Addr, Ipv6Addr};

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

pub struct Listener {
    pub port: u16,
    pub pid: u32,
}

/// The listeners reached from this PC as `localhost`: on every address, or on the loopback one.
/// `None` when either table cannot be read.
pub fn local() -> Option<Vec<Listener>> {
    let mut all = Vec::new();
    for row in rows::<MIB_TCPROW_OWNER_PID>(AF_INET.0.into())? {
        let address = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
        if address.is_unspecified() || address == Ipv4Addr::LOCALHOST {
            all.push(listener(row.dwLocalPort, row.dwOwningPid));
        }
    }
    for row in rows::<MIB_TCP6ROW_OWNER_PID>(AF_INET6.0.into())? {
        let address = Ipv6Addr::from(row.ucLocalAddr);
        if address.is_unspecified() || address == Ipv6Addr::LOCALHOST {
            all.push(listener(row.dwLocalPort, row.dwOwningPid));
        }
    }
    Some(all)
}

/// The port stands in the first two bytes, in network order.
fn listener(port: u32, pid: u32) -> Listener {
    let [high, low, ..] = port.to_ne_bytes();
    Listener {
        port: u16::from_be_bytes([high, low]),
        pid,
    }
}

/// `Row` must be the row type of `family`'s table of listeners with their process.
fn rows<Row: Copy>(family: u32) -> Option<Vec<Row>> {
    let mut buffer = vec![0u32; 4096];
    // The table may grow between two calls.
    for _ in 0..5 {
        let mut bytes = u32::try_from(size_of_val(buffer.as_slice())).ok()?;
        // SAFETY: the buffer is `bytes` long and aligned for the table's 32-bit fields.
        let status = unsafe {
            GetExtendedTcpTable(
                Some(buffer.as_mut_ptr().cast()),
                &mut bytes,
                false,
                family,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if status == NO_ERROR.0 {
            let count = buffer[0] as usize;
            let rows = &buffer[1..];
            if count * size_of::<Row>() > size_of_val(rows) {
                return None;
            }
            // SAFETY: Windows wrote `count` rows after the count, which fit the buffer; they are
            // made of 32-bit fields and bytes, so any bits are a row and the alignment is right.
            return Some(
                unsafe { std::slice::from_raw_parts(rows.as_ptr().cast::<Row>(), count) }.to_vec(),
            );
        }
        if status != ERROR_INSUFFICIENT_BUFFER.0 {
            return None;
        }
        buffer.resize(bytes as usize / 4 + 1024, 0);
    }
    None
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    #[test]
    fn a_port_opened_here_is_listed_with_this_process() {
        let v4 = TcpListener::bind("127.0.0.1:0").expect("bind");
        let v6 = TcpListener::bind("[::1]:0").expect("bind");
        let all = super::local().expect("a table");
        for socket in [v4, v6] {
            let port = socket.local_addr().expect("address").port();
            let row = all.iter().find(|l| l.port == port).expect("listed");
            assert_eq!(row.pid, std::process::id());
        }
    }
}
