//! The address of HOSTRIX itself (`api.public_url`): its dashboard, its API
//! and the webhooks of GitHub, published by its own proxy, with a certificate
//! kept valid.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::Clock;
use hostrix_core::secret::Secret;
use hostrix_ssl::Certificates;

/// How often a certificate held is looked at again.
const LOOK_AGAIN: Duration = Duration::from_secs(12 * 3600);

/// How long before the next try after `failures` in a row: the DNS of a new
/// server is often late, and Let's Encrypt refuses more than five failures
/// an hour for a name.
fn wait_after(failures: u32) -> Duration {
    Duration::from_secs(match failures {
        0 => return LOOK_AGAIN,
        1 => 120,
        2 => 600,
        _ => 3600,
    })
}

/// Whether the failure number `failures` is told: the first, then once a day.
fn told(failures: u32) -> bool {
    failures % 24 == 1
}

/// What the proxy tells the API to be known: a secret of this start.
pub fn proof() -> HostrixResult<Secret<String>> {
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret)
        .map_err(|e| HostrixError::other(format!("no randomness for a key: {e}")))?;
    Ok(Secret::new(
        secret.iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

/// Where the proxy reaches the API that listens at `listen`: an API
/// listening everywhere is reached on this machine.
pub fn reached_at(listen: SocketAddr) -> SocketAddr {
    let ip = match listen.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, listen.port())
}

/// Has a certificate for `host`, and keeps it valid, until `stop` turns true.
pub async fn keep_certificate(
    certificates: Certificates,
    host: String,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut failures = 0;
    loop {
        match certificates.ensure(&host).await {
            Ok(_) => failures = 0,
            Err(error) => {
                failures += 1;
                tracing::warn!(%host, %error, failures, "no certificate for the address of HOSTRIX");
                if told(failures) {
                    events.publish(Event::new(
                        clock.as_ref(),
                        None,
                        EventKind::Alert {
                            severity: Severity::Warning,
                            message: format!(
                                "no certificate for {host}, the address of HOSTRIX (it must lead to this server, its port 80 open): {error}"
                            ),
                        },
                    ));
                }
            }
        }
        tokio::select! {
            () = tokio::time::sleep(wait_after(failures)) => {}
            _ = stop.wait_for(|s| *s) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_late_dns_is_waited_for_within_the_limits_of_the_authority() {
        let mut at = 0;
        let mut tries = Vec::new();
        for failures in 1..8 {
            tries.push(at);
            at += wait_after(failures).as_secs();
        }
        for start in &tries {
            let within = tries.iter().filter(|t| (*start..start + 3600).contains(*t));
            assert!(within.count() < 5, "{tries:?}");
        }
        assert_eq!(wait_after(0), LOOK_AGAIN);
        assert_eq!(
            (1..50).filter(|n| told(*n)).collect::<Vec<_>>(),
            [1, 25, 49]
        );
    }

    #[test]
    fn the_api_is_reached_on_this_machine_and_each_start_has_its_proof() {
        for (listen, reached) in [
            ("127.0.0.1:7070", "127.0.0.1:7070"),
            ("0.0.0.0:7070", "127.0.0.1:7070"),
            ("[::]:7070", "[::1]:7070"),
            ("192.0.2.4:80", "192.0.2.4:80"),
        ] {
            assert_eq!(
                reached_at(listen.parse().unwrap()),
                reached.parse().unwrap()
            );
        }
        let (one, two) = (proof().unwrap(), proof().unwrap());
        assert_eq!(one.expose().len(), 64);
        assert_ne!(one.expose(), two.expose());
    }
}
