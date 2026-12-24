//! Which applications are used, and which sleep.
//!
//! What brings requests to an application (the proxy, the internal network)
//! holds an [`InUse`] while one is under way, and wakes the application first
//! when it sleeps ([`Activity::ready`]). Who runs the applications
//! ([`Waker`]) has one that nobody used for long fall asleep
//! ([`Activity::fall_asleep`]), and starts it again.
//!
//! A server that starts knows of none that sleeps: they are all started, and
//! fall asleep again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use hostrix_core::error::HostrixResult;
use hostrix_core::id::AppId;

/// One that did not wake is not tried again at each request.
const TRIED_EVERY: Duration = Duration::from_secs(10);

/// Who starts an application that sleeps.
#[async_trait]
pub trait Waker: Send + Sync {
    /// Starts `app`; once it answers, requests may go to it.
    async fn wake(&self, app: AppId) -> HostrixResult<()>;
}

#[derive(Debug)]
struct Used {
    /// The requests and connections under way.
    now: usize,
    /// When the last one ended.
    last: Instant,
    asleep: bool,
    /// When it last failed to wake, and whose turn it is to wake it.
    failed: Option<Instant>,
    waking: Arc<tokio::sync::Mutex<()>>,
}

/// What is used, shared by who brings the requests and who runs the
/// applications.
#[derive(Default, Clone)]
pub struct Activity(Arc<Shared>);

#[derive(Default)]
struct Shared {
    apps: Mutex<HashMap<AppId, Used>>,
    waker: OnceLock<Arc<dyn Waker>>,
}

impl std::fmt::Debug for Activity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Activity").finish_non_exhaustive()
    }
}

/// An application is used until this goes.
#[derive(Debug)]
pub struct InUse {
    activity: Activity,
    app: AppId,
}

impl Drop for InUse {
    fn drop(&mut self) {
        self.activity.with(self.app, |used| {
            used.now = used.now.saturating_sub(1);
            used.last = Instant::now();
        });
    }
}

impl Activity {
    fn with<T>(&self, app: AppId, change: impl FnOnce(&mut Used) -> T) -> T {
        let mut apps = self.0.apps.lock().unwrap_or_else(PoisonError::into_inner);
        change(apps.entry(app).or_insert_with(|| Used {
            now: 0,
            last: Instant::now(),
            asleep: false,
            failed: None,
            waking: Arc::default(),
        }))
    }

    /// Who starts those that sleep; the first one said stays.
    pub fn woken_by(&self, waker: Arc<dyn Waker>) {
        let _ = self.0.waker.set(waker);
    }

    /// `app` is used from now on, until what is answered goes.
    pub fn using(&self, app: AppId) -> InUse {
        self.with(app, |used| {
            used.now += 1;
            used.last = Instant::now();
        });
        InUse {
            activity: self.clone(),
            app,
        }
    }

    /// Whether `app` sleeps.
    pub fn asleep(&self, app: AppId) -> bool {
        let apps = self.0.apps.lock().unwrap_or_else(PoisonError::into_inner);
        apps.get(&app).is_some_and(|used| used.asleep)
    }

    /// Whether `app` sleeps and nothing says it would not start: one that
    /// failed to is down, not at rest.
    pub fn at_rest(&self, app: AppId) -> bool {
        let apps = self.0.apps.lock().unwrap_or_else(PoisonError::into_inner);
        let rests = |used: &Used| used.asleep && used.failed.is_none();
        apps.get(&app).is_some_and(rests)
    }

    /// Has `app` sleep, if nothing used it for `idle`: whether it does. From
    /// then on, whoever brings it a request wakes it.
    pub fn fall_asleep(&self, app: AppId, idle: Duration) -> bool {
        self.with(app, |used| {
            let unused = used.now == 0 && used.last.elapsed() >= idle;
            used.asleep |= unused;
            unused
        })
    }

    /// `app` runs: it was started, by whoever it was.
    pub fn awake(&self, app: AppId) {
        self.with(app, |used| {
            used.asleep = false;
            used.failed = None;
            used.last = Instant::now();
        });
    }

    /// `app` is gone.
    pub fn forget(&self, app: AppId) {
        let mut apps = self.0.apps.lock().unwrap_or_else(PoisonError::into_inner);
        apps.remove(&app);
    }

    /// Has `app` started when it sleeps, once for all who ask together:
    /// whether it is awake.
    pub async fn ready(&self, app: AppId) -> bool {
        if !self.asleep(app) {
            return true;
        }
        let turn = self.with(app, |used| Arc::clone(&used.waking));
        let _turn = turn.lock().await;
        let (asleep, failed) = self.with(app, |used| (used.asleep, used.failed));
        if !asleep {
            return true;
        }
        if failed.is_some_and(|at| at.elapsed() < TRIED_EVERY) {
            return false;
        }
        let Some(waker) = self.0.waker.get() else {
            return false;
        };
        match waker.wake(app).await {
            Ok(()) => {
                self.awake(app);
                true
            }
            // The waker says why.
            Err(_) => {
                self.with(app, |used| used.failed = Some(Instant::now()));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use hostrix_core::error::HostrixError;

    struct Starts {
        times: AtomicUsize,
        fails: bool,
    }

    #[async_trait]
    impl Waker for Starts {
        async fn wake(&self, _app: AppId) -> HostrixResult<()> {
            self.times.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            match self.fails {
                true => Err(HostrixError::other("no memory")),
                false => Ok(()),
            }
        }
    }

    fn world(fails: bool) -> (Activity, Arc<Starts>) {
        let starts = Arc::new(Starts {
            times: AtomicUsize::new(0),
            fails,
        });
        let activity = Activity::default();
        activity.woken_by(Arc::clone(&starts) as _);
        (activity, starts)
    }

    #[tokio::test]
    async fn what_is_used_does_not_fall_asleep_and_wakes_once() {
        let (activity, starts) = world(false);
        let app = AppId::new();
        let using = activity.using(app);
        assert!(!activity.fall_asleep(app, Duration::ZERO));
        drop(using);
        assert!(!activity.fall_asleep(app, Duration::from_secs(60)));
        assert!(activity.ready(app).await);
        assert_eq!(starts.times.load(Ordering::SeqCst), 0);
        assert!(activity.fall_asleep(app, Duration::ZERO));
        // Many ask together: started once.
        let many = (0..20).map(|_| {
            let activity = activity.clone();
            tokio::spawn(async move { activity.ready(app).await })
        });
        for one in many.collect::<Vec<_>>() {
            assert!(one.await.unwrap());
        }
        assert_eq!(starts.times.load(Ordering::SeqCst), 1);
        assert!(!activity.asleep(app));
    }

    #[tokio::test]
    async fn one_that_does_not_wake_is_not_tried_at_each_request() {
        let (activity, starts) = world(true);
        let app = AppId::new();
        assert!(activity.fall_asleep(app, Duration::ZERO));
        assert!(activity.at_rest(app));
        assert!(!activity.ready(app).await);
        assert!(!activity.at_rest(app));
        assert!(!activity.ready(app).await);
        assert_eq!(starts.times.load(Ordering::SeqCst), 1);
        assert!(activity.asleep(app));
    }
}
