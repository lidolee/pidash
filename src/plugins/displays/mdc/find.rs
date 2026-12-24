//! Finds displays on the home network: MDC has no announcement, so this knocks on the MDC port
//! across the own /24 and asks for the model (read-only).

use std::net::Ipv4Addr;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::task::JoinSet;

use super::session::{target_lock, Session, Target};
use super::status::model_from;
use super::{cmd, MdcError};
use crate::network::own_address;

const KNOCK: Duration = Duration::from_millis(600);
const ASK: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct Found {
    pub host: String,
    pub model: Option<String>,
    /// Why it cannot be controlled: `secured` | `silent`.
    pub problem: Option<&'static str>,
}

/// Asks one device; blocking.
pub fn check(host: String, port: u16) -> Found {
    let t = Target {
        host: host.clone(),
        port,
        display_id: 0,
    };
    let lock = target_lock(&t);
    let _g = lock.lock();
    let model = Session::connect(&t, ASK).and_then(|mut s| s.call_opt(cmd::MODEL_NAME));
    let (model, problem) = match model {
        Ok(m) => (m.and_then(|d| model_from(&d)), None),
        Err(MdcError::Secured) => (None, Some("secured")),
        Err(_) => (None, Some("silent")),
    };
    Found {
        host,
        model,
        problem,
    }
}

/// All hosts on the own network with an open MDC port.
pub async fn search(port: u16) -> Vec<Found> {
    let Some(own) = own_address().await else {
        return Vec::new();
    };
    let [a, b, c, _] = own.octets();
    let mut knocks = JoinSet::new();
    for ip in (1..=254)
        .map(|d| Ipv4Addr::new(a, b, c, d))
        .filter(|i| *i != own)
    {
        knocks.spawn(async move {
            let open = tokio::time::timeout(KNOCK, TcpStream::connect((ip, port))).await;
            matches!(open, Ok(Ok(_))).then_some(ip)
        });
    }
    let mut hosts: Vec<_> = knocks.join_all().await.into_iter().flatten().collect();
    hosts.sort();
    let mut asks = JoinSet::new();
    for ip in hosts {
        asks.spawn_blocking(move || check(ip.to_string(), port));
    }
    let mut found = asks.join_all().await;
    found.sort_by(|a, b| a.host.cmp(&b.host));
    found
}
