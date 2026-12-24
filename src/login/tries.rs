//! Limit against guessing.

use std::net::IpAddr;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(15 * 60);
pub(super) const PER_IP: usize = 5;

/// The list never grows beyond this. When it is full the oldest entry goes: that forgets an attempt
/// early instead of refusing a new address.
const MAX: usize = 16_384;

/// Failed attempts of the last 15 minutes, per address. Deliberately no limit across all addresses:
/// it would let a single device lock the owner out.
#[derive(Default)]
pub(super) struct Tries(Vec<(IpAddr, Instant)>);

/// What counts as one address. A device chooses the lower 64 bits of its IPv6 address freely, so
/// a whole /64 is one; IPv4 written as IPv6 is IPv4.
fn key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(a) => IpAddr::V6(std::net::Ipv6Addr::from(
            u128::from(a) & !u128::from(u64::MAX),
        )),
        v4 => v4,
    }
}

impl Tries {
    /// Counts the attempt BEFORE checking it, so that concurrent ones count as well; `false` = too many.
    pub(super) fn take(&mut self, ip: IpAddr, now: Instant) -> bool {
        let ip = key(ip);
        self.0
            .retain(|(_, t)| now.saturating_duration_since(*t) < WINDOW);
        let free = self.0.iter().filter(|(a, _)| *a == ip).count() < PER_IP;
        if free {
            if self.0.len() >= MAX {
                self.0.remove(0);
            }
            self.0.push((ip, now));
        }
        free
    }

    pub(super) fn clear(&mut self, ip: IpAddr) {
        let ip = key(ip);
        self.0.retain(|(a, _)| *a != ip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_is_per_address_and_expires() {
        let ip = |n: u16| IpAddr::from([10, 0, (n >> 8) as u8, n as u8]);
        let t = Instant::now();
        let mut tries = Tries::default();
        // A device with many addresses does not lock out the others.
        for n in 0..1000 {
            while tries.take(ip(n), t) {}
        }
        assert!(tries.take(ip(1000), t));
        assert!(!tries.take(ip(1), t));
        tries.clear(ip(1));
        assert!(tries.take(ip(1), t));
        assert!(tries.take(ip(2), t + WINDOW));
    }

    #[test]
    fn one_ipv6_network_counts_as_one_address() {
        // A device chooses the lower half of its IPv6 address freely.
        let ip = |net: u16, host: u16| IpAddr::from([0x2001, 0xdb8, 0, net, 0, 0, 0, host]);
        let t = Instant::now();
        let mut tries = Tries::default();
        for host in 0..PER_IP as u16 {
            assert!(tries.take(ip(1, host), t));
        }
        assert!(
            !tries.take(ip(1, 999), t),
            "another address of the same network"
        );
        assert!(tries.take(ip(2, 1), t), "another network");
        tries.clear(ip(1, 7));
        assert!(tries.take(ip(1, 8), t));
        // The same device over IPv4, written as IPv6.
        let v4 = IpAddr::from([10, 0, 0, 1]);
        let mapped: IpAddr = "::ffff:10.0.0.1".parse().unwrap();
        for _ in 0..PER_IP {
            assert!(tries.take(mapped, t));
        }
        assert!(!tries.take(v4, t));
    }

    #[test]
    fn list_stays_small_without_locking_anyone_out() {
        let ip = |n: u32| IpAddr::from(n.to_be_bytes());
        let t = Instant::now();
        let mut tries = Tries::default();
        for n in 0..(MAX as u32 + 1000) {
            assert!(tries.take(ip(n), t), "a new address is never refused");
        }
        assert_eq!(tries.0.len(), MAX);
        // The oldest entries went; the newest still count.
        let last = ip(MAX as u32 + 999);
        for _ in 1..PER_IP {
            assert!(tries.take(last, t));
        }
        assert!(!tries.take(last, t));
    }
}
