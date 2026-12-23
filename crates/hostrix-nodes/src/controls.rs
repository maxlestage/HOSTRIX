//! Where the Control Plane is: one server, or the several of a quorum, of
//! which one leads. Only that one listens: the others are tried in turn
//! until it is found.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hostrix_contracts::prelude::{HostrixError, HostrixResult};

/// The addresses of the servers of a Control Plane. A clone follows the
/// same one.
#[derive(Debug, Clone)]
pub struct Controls {
    addresses: Arc<[String]>,
    at: Arc<AtomicUsize>,
}

impl Controls {
    /// `cloud-1.example.com:7443`, or several separated by commas.
    pub fn parse(text: &str) -> HostrixResult<Self> {
        let addresses: Vec<String> = text
            .split(',')
            .map(str::trim)
            .filter(|address| !address.is_empty())
            .map(str::to_owned)
            .collect();
        if addresses.is_empty() {
            return Err(HostrixError::Config(
                "the address of the Control Plane is missing".into(),
            ));
        }
        Ok(Controls {
            addresses: addresses.into(),
            at: Arc::default(),
        })
    }

    /// The one that is talked to, or tried next.
    pub fn current(&self) -> &str {
        &self.addresses[self.at.load(Ordering::Relaxed) % self.addresses.len()]
    }

    /// Goes to the next one. Whether each was tried since the first.
    pub fn advance(&self) -> bool {
        let next = (self.at.load(Ordering::Relaxed) + 1) % self.addresses.len();
        self.at.store(next, Ordering::Relaxed);
        next == 0
    }
}

impl std::fmt::Display for Controls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.current())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn each_server_is_tried_in_turn() {
        let controls = Controls::parse("a:1, b:1,,c:1").unwrap();
        let dialer = controls.clone();
        let mut tried = Vec::new();
        loop {
            tried.push(controls.current().to_owned());
            if controls.advance() {
                break;
            }
            assert_eq!(dialer.current(), controls.current(), "the same one");
        }
        assert_eq!(tried, ["a:1", "b:1", "c:1"]);
        assert!(Controls::parse(" , ").is_err());
        let alone = Controls::parse("a:1").unwrap();
        assert!(alone.advance() && alone.current() == "a:1");
    }
}
