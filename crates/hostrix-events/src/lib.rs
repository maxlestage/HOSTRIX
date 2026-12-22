//! # HOSTRIX events
//!
//! The event bus: the layers publish [`Event`]s (through the [`EventSink`]
//! trait of the Core), and the dashboard, the alerts and the logs subscribe to
//! them, filtered by application or by kind. The last events are kept, so that
//! a page opened late starts with what just happened.
//!
//! Two ways to listen. What only shows events takes [`EventBus::subscribe`]: too
//! slow, it skips some. What has work to do for each of them (a push to
//! deploy, an application deleted to clean up after) takes
//! [`EventBus::every`]: it gets them all, however far behind it is.
//!
//! ```
//! # tokio_test();
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn tokio_test() {
//! use hostrix_contracts::prelude::*;
//! use hostrix_core::clock::ManualClock;
//! use hostrix_events::{EventBus, Filter};
//!
//! let bus = EventBus::new(256, 1000);
//! let mut alerts = bus.subscribe(Filter::all().kind("alert"));
//! let clock = ManualClock::default();
//! bus.publish(Event::new(&clock, None, EventKind::AppCreated));
//! bus.publish(Event::new(&clock, None, EventKind::Alert {
//!     severity: Severity::Warning,
//!     message: "disk at 85 %".into(),
//! }));
//! let event = alerts.next().await.unwrap();
//! assert_eq!(event.kind.name(), "alert");
//! # }
//! ```

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_contracts::prelude::*;
use tokio::sync::{broadcast, mpsc};

/// Which events a subscriber wants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    app: Option<AppId>,
    kinds: BTreeSet<&'static str>,
}

impl Filter {
    /// Every event.
    pub fn all() -> Self {
        Self::default()
    }

    /// Only the events of one application.
    pub fn app(mut self, app: AppId) -> Self {
        self.app = Some(app);
        self
    }

    /// Only the events of this kind (`deployment_step`, `alert`…); can be called several times.
    pub fn kind(mut self, name: &'static str) -> Self {
        self.kinds.insert(name);
        self
    }

    /// Whether `event` passes the filter.
    pub fn matches(&self, event: &Event) -> bool {
        self.app.is_none_or(|app| event.app == Some(app))
            && (self.kinds.is_empty() || self.kinds.contains(event.kind.name()))
    }
}

struct State {
    history: VecDeque<Arc<Event>>,
    published: u64,
    /// Those that get every event they want.
    every: Vec<(Filter, mpsc::UnboundedSender<Arc<Event>>)>,
}

/// The event bus. Cheap to share: `Arc<EventBus>`.
pub struct EventBus {
    tx: broadcast::Sender<Arc<Event>>,
    state: Mutex<State>,
    history_len: usize,
}

impl EventBus {
    /// A bus where a slow subscriber may fall `capacity` events behind before it
    /// misses some, keeping the last `history_len` events.
    pub fn new(capacity: usize, history_len: usize) -> Arc<Self> {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Arc::new(Self {
            tx,
            state: Mutex::new(State {
                history: VecDeque::with_capacity(history_len.min(4096)),
                published: 0,
                every: Vec::new(),
            }),
            history_len,
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Receives the events published from now on; too slow, it misses some.
    pub fn subscribe(&self, filter: Filter) -> Subscription {
        Subscription {
            from: Source::Live(self.tx.subscribe()),
            filter,
            missed: 0,
        }
    }

    /// Receives every event published from now on that passes `filter`,
    /// however late it reads them: they wait in memory. For what has work to do
    /// for each one, with a filter that keeps only those.
    pub fn every(&self, filter: Filter) -> Subscription {
        let (tx, rx) = mpsc::unbounded_channel();
        self.state().every.push((filter.clone(), tx));
        Subscription {
            from: Source::Every(rx),
            filter,
            missed: 0,
        }
    }

    /// The kept events that pass `filter`, oldest first, and a subscription to
    /// the next ones: nothing is missed or received twice in between.
    pub fn replay_and_subscribe(&self, filter: Filter) -> (Vec<Arc<Event>>, Subscription) {
        let state = self.state();
        let past = state
            .history
            .iter()
            .filter(|e| filter.matches(e))
            .cloned()
            .collect();
        (past, self.subscribe(filter))
    }

    /// The kept events that pass `filter`, oldest first.
    pub fn history(&self, filter: &Filter) -> Vec<Arc<Event>> {
        self.state()
            .history
            .iter()
            .filter(|e| filter.matches(e))
            .cloned()
            .collect()
    }

    /// How many events were published since the bus was made.
    pub fn published(&self) -> u64 {
        self.state().published
    }
}

impl std::fmt::Debug for EventBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventBus")
            .field("subscribers", &self.tx.receiver_count())
            .field("history_len", &self.history_len)
            .field("published", &self.published())
            .finish()
    }
}

impl EventSink for EventBus {
    fn publish(&self, event: Event) {
        let event = Arc::new(event);
        let mut state = self.state();
        if self.history_len > 0 {
            if state.history.len() == self.history_len {
                state.history.pop_front();
            }
            state.history.push_back(Arc::clone(&event));
        }
        state.published += 1;
        // Those gone are forgotten.
        state.every.retain(|(filter, tx)| {
            if filter.matches(&event) {
                tx.send(Arc::clone(&event)).is_ok()
            } else {
                !tx.is_closed()
            }
        });
        // Sent while the state is locked: `replay_and_subscribe` sees each event
        // either in the history or in its subscription, never both, never none.
        // No subscriber is not an error.
        let _ = self.tx.send(event);
    }
}

/// Where the events of a subscriber come from.
enum Source {
    /// All of them, the oldest lost when it is too slow.
    Live(broadcast::Receiver<Arc<Event>>),
    /// Those it wants, none lost.
    Every(mpsc::UnboundedReceiver<Arc<Event>>),
}

/// The events of a subscriber.
pub struct Subscription {
    from: Source,
    filter: Filter,
    missed: u64,
}

impl Subscription {
    /// The next event that passes the filter; `None` once the bus is gone.
    /// A subscriber too slow to follow skips what it missed (see [`Subscription::missed`]).
    pub async fn next(&mut self) -> Option<Arc<Event>> {
        let live = match &mut self.from {
            Source::Live(live) => live,
            Source::Every(every) => return every.recv().await,
        };
        loop {
            match live.recv().await {
                Ok(event) if self.filter.matches(&event) => return Some(event),
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(n)) => self.missed += n,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    /// The next event already published, without waiting.
    pub fn try_next(&mut self) -> Option<Arc<Event>> {
        let live = match &mut self.from {
            Source::Live(live) => live,
            Source::Every(every) => return every.try_recv().ok(),
        };
        loop {
            match live.try_recv() {
                Ok(event) if self.filter.matches(&event) => return Some(event),
                Ok(_) => {}
                Err(broadcast::error::TryRecvError::Lagged(n)) => self.missed += n,
                Err(_) => return None,
            }
        }
    }

    /// How many events this subscriber missed because it was too slow (none for
    /// [`EventBus::every`]).
    pub fn missed(&self) -> u64 {
        self.missed
    }
}

#[cfg(test)]
mod tests {
    use hostrix_core::clock::ManualClock;

    use super::*;

    fn log(clock: &ManualClock, app: Option<AppId>, line: &str) -> Event {
        Event::new(
            clock,
            app,
            EventKind::BuildLog {
                build: BuildId::new(),
                line: line.into(),
            },
        )
    }

    #[tokio::test]
    async fn filters_by_app_and_kind() {
        let bus = EventBus::new(16, 16);
        let clock = ManualClock::default();
        let (a, b) = (AppId::new(), AppId::new());
        let mut only_a = bus.subscribe(Filter::all().app(a));
        let mut created = bus.subscribe(Filter::all().kind("app_created"));
        bus.publish(log(&clock, Some(b), "b"));
        bus.publish(log(&clock, Some(a), "a"));
        bus.publish(Event::new(&clock, Some(b), EventKind::AppCreated));
        let got = only_a.next().await.unwrap();
        assert!(matches!(&got.kind, EventKind::BuildLog { line, .. } if line == "a"));
        assert_eq!(created.next().await.unwrap().app, Some(b));
        assert!(only_a.try_next().is_none());
        assert_eq!(bus.published(), 3);
    }

    #[tokio::test]
    async fn history_is_bounded_and_replayed_without_gap() {
        let bus = EventBus::new(16, 3);
        let clock = ManualClock::default();
        for i in 0..5 {
            bus.publish(log(&clock, None, &i.to_string()));
        }
        let (past, mut sub) = bus.replay_and_subscribe(Filter::all());
        let lines: Vec<_> = past
            .iter()
            .map(|e| match &e.kind {
                EventKind::BuildLog { line, .. } => line.clone(),
                _ => String::new(),
            })
            .collect();
        assert_eq!(lines, ["2", "3", "4"]);
        bus.publish(log(&clock, None, "5"));
        let next = sub.next().await.unwrap();
        assert!(matches!(&next.kind, EventKind::BuildLog { line, .. } if line == "5"));
        assert_eq!(bus.history(&Filter::all()).len(), 3);
    }

    #[tokio::test]
    async fn a_slow_subscriber_skips_and_counts() {
        let bus = EventBus::new(2, 0);
        let clock = ManualClock::default();
        let mut slow = bus.subscribe(Filter::all());
        for i in 0..5 {
            bus.publish(log(&clock, None, &i.to_string()));
        }
        let first = slow.next().await.unwrap();
        assert!(matches!(&first.kind, EventKind::BuildLog { line, .. } if line == "3"));
        assert_eq!(slow.missed(), 3);
    }

    #[tokio::test]
    async fn a_subscriber_with_work_to_do_gets_every_event_it_wants() {
        let bus = EventBus::new(2, 0);
        let clock = ManualClock::default();
        let app = AppId::new();
        let mut work = bus.every(Filter::all().app(app));
        for i in 0..1000 {
            bus.publish(log(&clock, Some(app), &i.to_string()));
            bus.publish(log(&clock, None, "another"));
        }
        for i in 0..1000 {
            let event = work.next().await.unwrap();
            let wanted = i.to_string();
            assert!(matches!(&event.kind, EventKind::BuildLog { line, .. } if *line == wanted));
        }
        assert!(work.try_next().is_none());
        assert_eq!(work.missed(), 0);
        // Gone, it is forgotten, even when nothing it wants comes.
        drop(work);
        bus.publish(log(&clock, None, "another"));
        assert!(bus.state().every.is_empty());
    }

    #[tokio::test]
    async fn ends_when_the_bus_is_gone() {
        let bus = EventBus::new(4, 4);
        let mut sub = bus.subscribe(Filter::all());
        let mut work = bus.every(Filter::all());
        drop(bus);
        assert!(sub.next().await.is_none());
        assert!(work.next().await.is_none());
    }

    #[tokio::test]
    async fn works_as_a_shared_sink() {
        let bus = EventBus::new(4, 4);
        let sink: Arc<dyn EventSink> = bus.clone();
        sink.publish(Event::new(
            &ManualClock::default(),
            None,
            EventKind::AppDeleted,
        ));
        assert_eq!(bus.history(&Filter::all().kind("app_deleted")).len(), 1);
    }
}
