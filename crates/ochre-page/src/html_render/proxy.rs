//! The capture view's only way to the network (T3's `publicProxy.ts`): a SOCKS5 proxy on the
//! loopback that connects to public addresses and refuses private, loopback and link-local ones,
//! so a page an agent wrote cannot probe the machine's own network. It resolves names itself and
//! connects to the addresses it checked, so DNS rebinding cannot swap them afterwards.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, lookup_host};
use tokio::sync::oneshot;

const MAX_FAKE_IP_HOSTS: usize = 3;

fn ipv4_in(address: Ipv4Addr, network: [u8; 4], prefix: u32) -> bool {
    let (a, n) = (u32::from(address), u32::from(Ipv4Addr::from(network)));
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    a & mask == n & mask
}

fn ipv6_in(address: Ipv6Addr, network: Ipv6Addr, prefix: u32) -> bool {
    let (a, n) = (u128::from(address), u128::from(network));
    let mask = if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - prefix)
    };
    a & mask == n & mask
}

fn is_local_v4(address: Ipv4Addr) -> bool {
    [
        ([0, 0, 0, 0], 8),
        ([10, 0, 0, 0], 8),
        ([100, 64, 0, 0], 10),
        ([127, 0, 0, 0], 8),
        ([169, 254, 0, 0], 16),
        ([172, 16, 0, 0], 12),
        ([192, 168, 0, 0], 16),
        ([198, 18, 0, 0], 15),
        ([224, 0, 0, 0], 3),
    ]
    .iter()
    .any(|(network, prefix)| ipv4_in(address, *network, *prefix))
}

fn embedded_v4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(mapped) = address.to_ipv4_mapped() {
        return Some(mapped);
    }
    let groups = address.segments();
    let at = if ipv6_in(address, Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0), 96) {
        6
    } else if ipv6_in(address, Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16) {
        1
    } else {
        return None;
    };
    let (high, low) = (groups[at], groups[at + 1]);
    Some(Ipv4Addr::new(
        (high >> 8) as u8,
        (high & 0xff) as u8,
        (low >> 8) as u8,
        (low & 0xff) as u8,
    ))
}

/// Addresses a page must not reach: this machine, its networks and the ranges that translate to
/// them. Public addresses on a NAT64 prefix are allowed.
pub fn is_local(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => is_local_v4(v4),
        IpAddr::V6(v6) => {
            let ranges: [(Ipv6Addr, u32); 6] = [
                (Ipv6Addr::UNSPECIFIED, 96),
                (Ipv6Addr::new(0x64, 0xff9b, 1, 0, 0, 0, 0, 0), 48),
                (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 32),
                (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),
                (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10),
                (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8),
            ];
            ranges
                .iter()
                .any(|(network, prefix)| ipv6_in(v6, *network, *prefix))
                || embedded_v4(v6).is_some_and(is_local_v4)
        }
    }
}

/// This machine's own addresses, so a name that resolves to one is refused as the machine itself
/// (T3's `ownAddresses`).
fn own_addresses() -> Vec<IpAddr> {
    sysinfo::Networks::new_with_refreshed_list()
        .values()
        .flat_map(|data| data.ip_networks().iter().map(|n| n.addr))
        .collect()
}

fn is_local_or_own(address: IpAddr, own: &[IpAddr]) -> bool {
    if is_local(address) || own.contains(&address) {
        return true;
    }
    match address {
        IpAddr::V6(v6) => embedded_v4(v6).is_some_and(|v4| own.contains(&IpAddr::V4(v4))),
        IpAddr::V4(_) => false,
    }
}

/// The addresses of `host` when every one of them is public (T3's `publicAddresses`); a name
/// that only fake-IP DNS (Clash, Mihomo) answers is noted for the page's console.
async fn public_addresses(
    host: &str,
    port: u16,
    notes: &Mutex<Vec<(String, String)>>,
) -> Option<Vec<SocketAddr>> {
    let literal = host.parse::<IpAddr>().ok();
    let addresses: Vec<SocketAddr> = match literal {
        Some(ip) => vec![SocketAddr::new(ip, port)],
        None => lookup_host((host, port)).await.ok()?.collect(),
    };
    if addresses.is_empty() {
        return None;
    }
    let own = own_addresses();
    let local = addresses.iter().any(|a| is_local_or_own(a.ip(), &own));
    if !local {
        return Some(addresses);
    }
    let fake = literal.is_none()
        && addresses
            .iter()
            .all(|a| matches!(a.ip(), IpAddr::V4(v4) if ipv4_in(v4, [198, 18, 0, 0], 15)));
    if fake {
        let mut notes = notes.lock().unwrap_or_else(|e| e.into_inner());
        if notes.len() < MAX_FAKE_IP_HOSTS && !notes.iter().any(|(h, _)| h == host) {
            notes.push((host.to_owned(), addresses[0].ip().to_string()));
        }
    }
    None
}

/// SOCKS5 (RFC 1928) replies: success, refused by rule, host unreachable, command unsupported.
fn reply(code: u8) -> [u8; 10] {
    [5, code, 0, 1, 0, 0, 0, 0, 0, 0]
}

async fn handle(
    mut client: TcpStream,
    notes: Arc<Mutex<Vec<(String, String)>>>,
) -> std::io::Result<()> {
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await?;
    let mut methods = vec![0u8; usize::from(head[1])];
    client.read_exact(&mut methods).await?;
    if head[0] != 5 || !methods.contains(&0) {
        return client.write_all(&[5, 0xff]).await;
    }
    client.write_all(&[5, 0]).await?;
    let mut request = [0u8; 4];
    client.read_exact(&mut request).await?;
    let host = match request[3] {
        1 if request[0] == 5 && request[2] == 0 => {
            let mut raw = [0u8; 4];
            client.read_exact(&mut raw).await?;
            Ipv4Addr::from(raw).to_string()
        }
        3 if request[0] == 5 && request[2] == 0 => {
            let mut length = [0u8; 1];
            client.read_exact(&mut length).await?;
            let mut name = vec![0u8; usize::from(length[0])];
            client.read_exact(&mut name).await?;
            String::from_utf8_lossy(&name).into_owned()
        }
        4 if request[0] == 5 && request[2] == 0 => {
            let mut raw = [0u8; 16];
            client.read_exact(&mut raw).await?;
            Ipv6Addr::from(raw).to_string()
        }
        _ => return client.write_all(&reply(7)).await,
    };
    let mut port = [0u8; 2];
    client.read_exact(&mut port).await?;
    let port = u16::from_be_bytes(port);
    if request[1] != 1 || port == 0 {
        return client.write_all(&reply(7)).await;
    }
    let Some(addresses) = public_addresses(&host, port, &notes).await else {
        return client.write_all(&reply(2)).await;
    };
    // Try every checked address, so a broken IPv6 route does not block IPv4 access.
    let mut upstream = None;
    for address in addresses {
        if let Ok(stream) = TcpStream::connect(address).await {
            upstream = Some(stream);
            break;
        }
    }
    let Some(mut upstream) = upstream else {
        return client.write_all(&reply(4)).await;
    };
    client.write_all(&reply(0)).await?;
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

/// A running proxy; dropping it stops it and every connection it carries.
pub struct PublicProxy {
    port: u16,
    notes: Arc<Mutex<Vec<(String, String)>>>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl PublicProxy {
    /// Starts the proxy on its own thread and loopback port.
    pub fn start() -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = runtime.block_on(TcpListener::bind(("127.0.0.1", 0)))?;
        let port = listener.local_addr()?.port();
        let notes: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let (stop, stopped) = oneshot::channel();
        let shared = notes.clone();
        let thread = std::thread::Builder::new()
            .name("ochre-html-proxy".into())
            .spawn(move || {
                runtime.block_on(async move {
                    tokio::pin!(stopped);
                    loop {
                        tokio::select! {
                            _ = &mut stopped => break,
                            accepted = listener.accept() => {
                                let Ok((client, _)) = accepted else { continue };
                                tokio::spawn(handle(client, shared.clone()));
                            }
                        }
                    }
                });
                // Dropping the runtime ends the connections still open.
            })?;
        Ok(Self {
            port,
            notes,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The hosts only a fake-IP DNS answered since the last call, with the address it gave.
    pub fn take_fake_ip_notes(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.notes.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl Drop for PublicProxy {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The console warning for a host that only fake-IP DNS answered.
pub fn fake_ip_warning(host: &str, address: &str) -> String {
    format!(
        "DNS returned blocked 198.18.0.0/15 addresses, which may come from Clash or Mihomo fake-IP DNS. Inline the resource, add its host to fake-ip-filter, or switch DNS to redir-host. Affected host: {host} ({address})"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("address")
    }

    #[test]
    fn the_machines_own_public_address_is_local_too() {
        let own = [ip("203.0.113.9")];
        assert!(!is_local(ip("203.0.113.9")));
        assert!(is_local_or_own(ip("203.0.113.9"), &own));
        assert!(is_local_or_own(ip("::ffff:203.0.113.9"), &own));
        assert!(!is_local_or_own(ip("203.0.113.10"), &own));
    }

    #[test]
    fn private_loopback_and_link_local_addresses_are_local() {
        for local in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "198.18.0.9",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "ff02::1",
            "2001::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::1",
            "64:ff9b:1::1",
        ] {
            assert!(is_local(ip(local)), "{local}");
        }
        for public in [
            "8.8.8.8",
            "93.184.216.34",
            "172.32.0.1",
            "100.63.0.1",
            "1.1.1.1",
            "2606:4700:4700::1111",
            "64:ff9b::808:808",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_local(ip(public)), "{public}");
        }
    }

    fn socks_connect(proxy: u16, target: [u8; 4], port: u16) -> u8 {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", proxy)).expect("proxy");
        stream.write_all(&[5, 1, 0]).expect("greeting");
        let mut method = [0u8; 2];
        stream.read_exact(&mut method).expect("method");
        assert_eq!(method, [5, 0]);
        let mut request = vec![5, 1, 0, 1];
        request.extend_from_slice(&target);
        request.extend_from_slice(&port.to_be_bytes());
        stream.write_all(&request).expect("request");
        let mut answer = [0u8; 10];
        stream.read_exact(&mut answer).expect("answer");
        answer[1]
    }

    #[test]
    fn the_proxy_refuses_the_machines_own_network() {
        let local = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("listener");
        let local_port = local.local_addr().expect("addr").port();
        let proxy = PublicProxy::start().expect("proxy");
        assert_eq!(socks_connect(proxy.port(), [127, 0, 0, 1], local_port), 2);
        assert_eq!(socks_connect(proxy.port(), [192, 168, 1, 10], 80), 2);
        assert_eq!(socks_connect(proxy.port(), [169, 254, 169, 254], 80), 2);
        // No connection reached the listener.
        local.set_nonblocking(true).expect("nonblocking");
        assert!(local.accept().is_err());
    }

    #[test]
    fn a_command_other_than_connect_is_not_supported() {
        let proxy = PublicProxy::start().expect("proxy");
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", proxy.port())).expect("proxy");
        stream.write_all(&[5, 1, 0]).expect("greeting");
        let mut method = [0u8; 2];
        stream.read_exact(&mut method).expect("method");
        stream
            .write_all(&[5, 2, 0, 1, 8, 8, 8, 8, 0, 80])
            .expect("bind");
        let mut answer = [0u8; 10];
        stream.read_exact(&mut answer).expect("answer");
        assert_eq!(answer[1], 7);
    }
}
