//! What hostrixd waits for when it stops, and for how long at most: what
//! does not end (an engine that no longer answers) must not have the system
//! kill it before the last backup is written.

use std::future::Future;
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::Instant;

/// For all of what runs, together. systemd gives the whole stop 60 seconds
/// (`TimeoutStopSec`): the rest is for what is written last.
pub(crate) const TIME: Duration = Duration::from_secs(40);

/// A stop under way.
pub(crate) struct Stopping {
    until: Instant,
}

impl Stopping {
    /// One that waits for `time`, all things together.
    pub(crate) fn within(time: Duration) -> Self {
        Self {
            until: Instant::now() + time,
        }
    }

    /// What `work` gave; `None`: not in time.
    pub(crate) async fn done<T>(&self, what: &str, work: impl Future<Output = T>) -> Option<T> {
        let given = tokio::time::timeout_at(self.until, work).await.ok();
        if given.is_none() {
            tracing::warn!(what, "not ended in time: left there");
        }
        given
    }

    /// What `running` gave; not in time, it is stopped where it is.
    pub(crate) async fn end<T>(&self, what: &str, mut running: JoinHandle<T>) -> Option<T> {
        let ended = self.done(what, &mut running).await;
        if ended.is_none() {
            running.abort();
        }
        match ended? {
            Ok(given) => Some(given),
            Err(error) => {
                tracing::error!(what, %error, "stopped on its own");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[tokio::test]
    async fn what_never_ends_holds_the_stop_for_so_long_only() {
        let held = Arc::new(());
        let stuck = {
            let held = Arc::clone(&held);
            tokio::spawn(async move {
                std::future::pending::<()>().await;
                drop(held);
            })
        };
        let quick = tokio::spawn(async { 7 });
        let started = Instant::now();
        let stopping = Stopping::within(Duration::from_millis(200));
        assert_eq!(stopping.end("stuck", stuck).await, None);
        // Its time is over: what ended meanwhile still says what it gave.
        assert_eq!(stopping.end("quick", quick).await, Some(7));
        let pending = std::future::pending::<()>();
        assert_eq!(stopping.done("pending", pending).await, None);
        assert!(started.elapsed() < Duration::from_secs(5));
        while Arc::strong_count(&held) > 1 {
            tokio::task::yield_now().await;
        }
    }
}
