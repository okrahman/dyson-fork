//! Defence in depth behind the microVM's container firewall
//! (deploy/cyber-microvm/container-firewall.sh): Dyson Cyber's port also
//! refuses a connection from a peer this VM routes through a Docker bridge,
//! i.e. from a container (Strix's sandbox, a scanner), which must never reach
//! the API or its root terminal. Swarm's proxy and the kubelet arrive over
//! the pod's uplink and are never refused.
//!
//! The test is the kernel's own route to the peer (`/proc/net/route`,
//! longest prefix), not the peer's subnet as configured anywhere: a container
//! that forges a source address outside its bridge never sees the reply, so
//! the handshake cannot complete. Where the route table cannot be read (a
//! laptop), nothing is refused.
//!
//! The same facts decide whether an accepted peer is *local* ([`is_local`]):
//! loopback, one of this VM's own interface addresses, or routed through a
//! bridge. A local peer is a process in this VM (or a container), never
//! Swarm's proxy, so it is never the operator (`crate::operator`) however
//! it authenticates.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};

pub const ROUTES: &str = "/proc/net/route";

/// This VM's own interface addresses (`getifaddrs`), loopback included.
pub fn own_addresses() -> Vec<IpAddr> {
    let mut out = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list` with a linked list we only read and
    // then free with freeifaddrs; every pointer is checked before use.
    unsafe {
        if libc::getifaddrs(&raw mut list) != 0 {
            return out;
        }
        let mut entry = list;
        while !entry.is_null() {
            let address = (*entry).ifa_addr;
            if !address.is_null() {
                match i32::from((*address).sa_family) {
                    libc::AF_INET => {
                        let v4 = &*address.cast::<libc::sockaddr_in>();
                        // Network order in memory.
                        out.push(IpAddr::from(v4.sin_addr.s_addr.to_ne_bytes()));
                    }
                    libc::AF_INET6 => {
                        let v6 = &*address.cast::<libc::sockaddr_in6>();
                        out.push(IpAddr::from(v6.sin6_addr.s6_addr));
                    }
                    _ => {}
                }
            }
            entry = (*entry).ifa_next;
        }
        libc::freeifaddrs(list);
    }
    out
}

/// Whether `peer` is this VM itself or a container in it: loopback,
/// unspecified, one of `own` (this VM's addresses), or routed through a
/// Docker bridge by `routes` (`/proc/net/route`).
pub fn is_local(peer: IpAddr, own: &[IpAddr], routes: &str) -> bool {
    let peer = peer.to_canonical();
    peer.is_loopback()
        || peer.is_unspecified()
        || own.iter().any(|own| own.to_canonical() == peer)
        || container_route(routes, peer).is_some()
}

/// Check `peer` against the route table file at `routes_path`, returning the
/// Docker bridge interface name if `peer` is routed through a container bridge.
pub fn container_peer(routes_path: &Path, peer: IpAddr) -> Option<String> {
    let table = std::fs::read_to_string(routes_path).unwrap_or_default();
    container_route(&table, peer)
}

/// A TCP listener wrapper that drops connections from container bridges.
pub struct GuardedListener {
    inner: TcpListener,
    routes: PathBuf,
}

impl GuardedListener {
    pub fn new(inner: TcpListener) -> Self {
        Self::with_routes(inner, PathBuf::from(ROUTES))
    }

    pub fn with_routes(inner: TcpListener, routes: PathBuf) -> Self {
        Self { inner, routes }
    }

    pub async fn accept(&self) -> (TcpStream, SocketAddr) {
        loop {
            match self.inner.accept().await {
                Ok((stream, peer)) => {
                    if let Some(bridge) = container_peer(&self.routes, peer.ip()) {
                        tracing::warn!(%peer, %bridge, "refused a connection from a container");
                        continue;
                    }
                    return (stream, peer);
                }
                Err(error) => {
                    tracing::warn!(%error, "accept failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

/// The Docker bridge (`docker*`, `br-*`, or a container's `veth*`) this VM
/// routes `peer` through, if any, from `table` (`/proc/net/route` format).
pub fn container_route(table: &str, peer: IpAddr) -> Option<String> {
    let IpAddr::V4(peer) = peer.to_canonical() else {
        return None;
    };
    // The kernel prints each address as the native-endian integer of its
    // network-order bytes.
    let address = u32::from_ne_bytes(peer.octets());
    let mut best: Option<(u32, u32, &str)> = None;
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [iface, destination, _, flags, _, _, metric, mask, ..] = fields[..] else {
            continue;
        };
        let (Ok(destination), Ok(flags), Ok(metric), Ok(mask)) = (
            u32::from_str_radix(destination, 16),
            u32::from_str_radix(flags, 16),
            metric.parse::<u32>(),
            u32::from_str_radix(mask, 16),
        ) else {
            continue;
        };
        // RTF_UP.
        if flags & 1 == 0 || address & mask != destination {
            continue;
        }
        let prefix = mask.count_ones();
        if best.is_none_or(|(p, m, _)| prefix > p || (prefix == p && metric < m)) {
            best = Some((prefix, metric, iface));
        }
    }
    let (_, _, iface) = best?;
    ["docker", "br-", "veth"]
        .iter()
        .any(|prefix| iface.starts_with(prefix))
        .then(|| iface.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> String {
        let row =
            |iface: &str, dest: [u8; 4], gw: [u8; 4], flags: u32, metric: u32, mask: [u8; 4]| {
                format!(
                    "{iface}\t{:08X}\t{:08X}\t{flags:04X}\t0\t0\t{metric}\t{:08X}\t0\t0\t0\n",
                    u32::from_ne_bytes(dest),
                    u32::from_ne_bytes(gw),
                    u32::from_ne_bytes(mask)
                )
            };
        let mut out = String::from(
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n",
        );
        out += &row("eth0", [0, 0, 0, 0], [169, 254, 1, 1], 3, 0, [0, 0, 0, 0]);
        out += &row(
            "eth0",
            [10, 42, 0, 0],
            [0, 0, 0, 0],
            1,
            0,
            [255, 255, 255, 0],
        );
        out += &row(
            "docker0",
            [172, 17, 0, 0],
            [0, 0, 0, 0],
            1,
            0,
            [255, 255, 0, 0],
        );
        out += &row(
            "br-0123456789ab",
            [172, 18, 0, 0],
            [0, 0, 0, 0],
            1,
            0,
            [255, 255, 0, 0],
        );
        // A route that is down never matches.
        out += &row(
            "docker1",
            [10, 42, 0, 7],
            [0, 0, 0, 0],
            0,
            0,
            [255, 255, 255, 255],
        );
        out
    }

    #[test]
    fn containers_are_refused_and_the_ingress_path_is_not() {
        let table = table();
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(
            container_route(&table, ip("172.17.0.2")).as_deref(),
            Some("docker0")
        );
        assert_eq!(
            container_route(&table, ip("172.18.3.4")).as_deref(),
            Some("br-0123456789ab")
        );
        assert_eq!(
            container_route(&table, ip("::ffff:172.17.0.9")).as_deref(),
            Some("docker0")
        );
        for peer in [
            "10.42.0.7",
            "10.42.1.9",
            "192.168.1.10",
            "8.8.8.8",
            "127.0.0.1",
            "::1",
        ] {
            assert_eq!(container_route(&table, ip(peer)), None, "{peer}");
        }
        assert_eq!(container_route("", ip("172.17.0.2")), None);
    }

    #[tokio::test]
    async fn the_listener_drops_a_container_peer_and_serves_others() {
        use tokio::io::AsyncReadExt;
        let temp = tempfile::tempdir().unwrap();
        let routes = temp.path().join("route");
        let mut table = table();
        table.push_str(&format!(
            "docker9\t{:08X}\t00000000\t0001\t0\t0\t0\t{:08X}\t0\t0\t0\n",
            u32::from_ne_bytes([127, 0, 0, 0]),
            u32::from_ne_bytes([255, 0, 0, 0])
        ));
        std::fs::write(&routes, table).unwrap();
        let guarded = GuardedListener::with_routes(
            TcpListener::bind("127.0.0.1:0").await.unwrap(),
            routes.clone(),
        );
        let addr = guarded.local_addr().unwrap();
        let mut refused = TcpStream::connect(addr).await.unwrap();
        let accepted = tokio::spawn(async move { guarded.accept().await.1 });
        let mut buffer = [0u8; 1];
        let read = tokio::time::timeout(Duration::from_secs(5), refused.read(&mut buffer))
            .await
            .unwrap();
        assert!(matches!(read, Ok(0) | Err(_)));
        std::fs::write(&routes, self::table()).unwrap();
        let _served = TcpStream::connect(addr).await.unwrap();
        let peer = tokio::time::timeout(Duration::from_secs(5), accepted)
            .await
            .unwrap()
            .unwrap();
        assert!(peer.ip().is_loopback());
    }
}
