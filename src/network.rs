//! The home network as this device sees it.

use std::net::Ipv4Addr;

use tokio::net::UdpSocket;

/// Own address on the home network (only connects, sends nothing).
pub(crate) async fn own_address() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    s.connect("192.0.2.1:9").await.ok()?;
    match s.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    }
}
