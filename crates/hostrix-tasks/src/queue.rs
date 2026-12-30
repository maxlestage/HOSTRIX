//! The queue and its workers.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::prelude::*;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::{Priority, TaskRecord, TaskSpec, TaskState, TaskStore};

/// Runs the tasks of one kind.
#[async_trait]
pub trait TaskHandler: Send + Sync + 'static {
    /// Does the work. A temporary error (see [`ErrorKind::is_retryable`]) is
    /// retried while attempts remain; any other error ends the task.
    async fn run(&self, task: &TaskRecord, ctx: TaskContext) -> HostrixResult<()>;
}

/// What a running task can ask the queue.
#[derive(Debug, Clone)]
pub struct TaskContext {
    cancel: watch::Receiver<bool>,
}

impl TaskContext {
    /// Whether the task was cancelled. A handler checks it between steps to stop cleanly;
    /// otherwise it is stopped at its next `.await`.
    pub fn is_cancelled(&self) -> bool {
        *self.cancel.borrow()
    }

    /// Resolves when the task is cancelled.
    pub async fn cancelled(&mut self) {
        while !*self.cancel.borrow() {
            if self.cancel.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

/// A task waiting in the heap: the most urgent first, then the oldest.
#[derive(Debug, PartialEq, Eq)]
struct Waiting {
    priority: Priority,
    seq: u64,
    id: TaskId,
}

impl Ord for Waiting {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for Waiting {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Default)]
struct State {
    waiting: BinaryHeap<Waiting>,
    records: HashMap<TaskId, TaskRecord>,
    cancels: HashMap<TaskId, watch::Sender<bool>>,
    seq: u64,
    started: bool,
    stopping: bool,
}

struct Inner {
    handlers: HashMap<String, Arc<dyn TaskHandler>>,
    store: Arc<dyn TaskStore>,
    clock: SharedClock,
    concurrency: usize,
    state: Mutex<State>,
    wake: Notify,
    changed: watch::Sender<u64>,
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn enqueue(&self, state: &mut State, record: TaskRecord) -> HostrixResult<()> {
        self.store.save(&record)?;
        state.seq += 1;
        state.waiting.push(Waiting {
            priority: record.spec.priority,
            seq: state.seq,
            id: record.id,
        });
        state.records.insert(record.id, record);
        Ok(())
    }

    fn update(&self, record: &TaskRecord) {
        if let Err(e) = self.store.save(record) {
            tracing::error!(task = %record.id, error = %e, "saving a task failed");
        }
        self.state().records.insert(record.id, record.clone());
        self.changed.send_modify(|n| *n += 1);
    }

    /// The next task to run, marked running; `None` when the queue stops.
    async fn next(&self) -> Option<(TaskRecord, watch::Receiver<bool>)> {
        loop {
            let notified = self.wake.notified();
            {
                let mut state = self.state();
                if state.stopping {
                    return None;
                }
                while let Some(w) = state.waiting.pop() {
                    let Some(record) = state.records.get_mut(&w.id) else {
                        continue;
                    };
                    if record.state != TaskState::Queued {
                        continue; // cancelled while waiting
                    }
                    record.state = TaskState::Running;
                    record.attempts += 1;
                    record.started_at = Some(self.clock.now());
                    let record = record.clone();
                    let (tx, rx) = watch::channel(false);
                    state.cancels.insert(record.id, tx);
                    drop(state);
                    self.update(&record);
                    return Some((record, rx));
                }
            }
            notified.await;
        }
    }

    async fn work(self: Arc<Self>) {
        while let Some((mut record, cancel)) = self.next().await {
            let outcome = self.run_one(&record, cancel).await;
            self.state().cancels.remove(&record.id);
            record.error = None;
            match outcome {
                Outcome::Done => record.state = TaskState::Succeeded,
                Outcome::Cancelled => record.state = TaskState::Cancelled,
                Outcome::Failed(err) => {
                    record.error = Some(err.to_string());
                    let retry =
                        err.kind().is_retryable() && record.attempts < record.spec.max_attempts;
                    if retry {
                        tracing::warn!(task = %record.id, attempt = record.attempts, error = %err, "task failed, retrying");
                        record.state = TaskState::Queued;
                        let mut state = self.state();
                        if let Err(e) = self.enqueue(&mut state, record.clone()) {
                            tracing::error!(task = %record.id, error = %e, "re-queueing failed");
                        }
                        drop(state);
                        self.changed.send_modify(|n| *n += 1);
                        self.wake.notify_one();
                        continue;
                    }
                    record.state = if err.kind() == ErrorKind::Timeout {
                        TaskState::TimedOut
                    } else {
                        TaskState::Failed
                    };
                }
            }
            record.finished_at = Some(self.clock.now());
            self.update(&record);
        }
    }

    async fn run_one(&self, record: &TaskRecord, cancel: watch::Receiver<bool>) -> Outcome {
        let Some(handler) = self.handlers.get(&record.spec.kind).cloned() else {
            return Outcome::Failed(HostrixError::invalid(format!(
                "no handler for tasks of kind `{}`",
                record.spec.kind
            )));
        };
        let ctx = TaskContext { cancel };
        let mut watcher = ctx.clone();
        if ctx.is_cancelled() {
            return Outcome::Cancelled;
        }
        let limit = Duration::from_secs(record.spec.timeout_secs);
        tokio::select! {
            result = tokio::time::timeout(limit, handler.run(record, ctx.clone())) => match result {
                Ok(Ok(())) => Outcome::Done,
                Ok(Err(e)) if ctx.is_cancelled() => {
                    tracing::debug!(task = %record.id, error = %e, "cancelled task stopped");
                    Outcome::Cancelled
                }
                Ok(Err(e)) => Outcome::Failed(e),
                Err(_) => Outcome::Failed(HostrixError::Timeout(format!(
                    "the task took more than {} s", record.spec.timeout_secs
                ))),
            },
            () = watcher.cancelled() => Outcome::Cancelled,
        }
    }
}

enum Outcome {
    Done,
    Cancelled,
    Failed(HostrixError),
}

/// Prepares a [`TaskQueue`].
pub struct TaskQueueBuilder {
    handlers: HashMap<String, Arc<dyn TaskHandler>>,
    store: Arc<dyn TaskStore>,
    clock: SharedClock,
    concurrency: usize,
}

impl TaskQueueBuilder {
    /// How many tasks run at the same time (2 by default).
    pub fn concurrency(mut self, n: usize) -> Self {
        self.concurrency = n.max(1);
        self
    }

    /// The handler of the tasks of `kind`.
    pub fn handler(mut self, kind: impl Into<String>, handler: impl TaskHandler) -> Self {
        self.handlers.insert(kind.into(), Arc::new(handler));
        self
    }

    /// The queue, not started yet.
    pub fn build(self) -> TaskQueue {
        let (changed, _) = watch::channel(0);
        TaskQueue {
            inner: Arc::new(Inner {
                handlers: self.handlers,
                store: self.store,
                clock: self.clock,
                concurrency: self.concurrency,
                state: Mutex::new(State::default()),
                wake: Notify::new(),
                changed,
            }),
            workers: Mutex::new(Vec::new()),
        }
    }
}

/// The queue of background tasks.
pub struct TaskQueue {
    inner: Arc<Inner>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl TaskQueue {
    /// A queue saving its tasks in `store`.
    pub fn builder(store: Arc<dyn TaskStore>, clock: SharedClock) -> TaskQueueBuilder {
        TaskQueueBuilder {
            handlers: HashMap::new(),
            store,
            clock,
            concurrency: 2,
        }
    }

    /// Resumes the unfinished tasks of the store (a task that was running is
    /// started again if it has attempts left), then starts the workers.
    pub fn start(&self) -> HostrixResult<usize> {
        let mut resumed = self.inner.store.unfinished()?;
        resumed.sort_by_key(|r| r.created_at);
        let mut count = 0;
        {
            let mut state = self.inner.state();
            if state.started {
                return Err(HostrixError::Conflict(
                    "the task queue is already started".into(),
                ));
            }
            state.started = true;
            for mut record in resumed {
                if state.records.contains_key(&record.id) {
                    continue;
                }
                if record.state == TaskState::Running && record.attempts >= record.spec.max_attempts
                {
                    record.state = TaskState::Failed;
                    record.error = Some("interrupted by a restart, no attempt left".into());
                    record.finished_at = Some(self.inner.clock.now());
                    self.inner.store.save(&record)?;
                    continue;
                }
                record.state = TaskState::Queued;
                self.inner.enqueue(&mut state, record)?;
                count += 1;
            }
        }
        let mut workers = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
        for _ in 0..self.inner.concurrency {
            workers.push(tokio::spawn(Arc::clone(&self.inner).work()));
        }
        self.inner.wake.notify_waiters();
        if count > 0 {
            tracing::info!(resumed = count, "tasks resumed after a restart");
        }
        Ok(count)
    }

    /// Adds a task; it runs when its turn comes.
    pub fn submit(&self, spec: TaskSpec) -> HostrixResult<TaskId> {
        let record = TaskRecord {
            id: TaskId::new(),
            spec,
            state: TaskState::Queued,
            attempts: 0,
            error: None,
            created_at: self.inner.clock.now(),
            started_at: None,
            finished_at: None,
        };
        let id = record.id;
        {
            let mut state = self.inner.state();
            if state.stopping {
                return Err(HostrixError::Unavailable(
                    "the task queue is stopping".into(),
                ));
            }
            self.inner.enqueue(&mut state, record)?;
        }
        self.inner.changed.send_modify(|n| *n += 1);
        self.inner.wake.notify_one();
        Ok(id)
    }

    /// Cancels a task: removed if it waits, stopped if it runs.
    pub fn cancel(&self, id: TaskId) -> HostrixResult<TaskRecord> {
        let mut state = self.inner.state();
        let record = state
            .records
            .get_mut(&id)
            .ok_or_else(|| HostrixError::not_found("task", id))?;
        match record.state {
            TaskState::Queued => {
                record.state = TaskState::Cancelled;
                record.finished_at = Some(self.inner.clock.now());
                let record = record.clone();
                drop(state);
                self.inner.update(&record);
                Ok(record)
            }
            TaskState::Running => {
                let record = record.clone();
                if let Some(tx) = state.cancels.get(&id) {
                    tx.send_replace(true);
                }
                Ok(record)
            }
            _ => Ok(record.clone()),
        }
    }

    /// A task, as it is now.
    pub fn get(&self, id: TaskId) -> HostrixResult<TaskRecord> {
        if let Some(record) = self.inner.state().records.get(&id) {
            return Ok(record.clone());
        }
        self.inner
            .store
            .get(id)?
            .ok_or_else(|| HostrixError::not_found("task", id))
    }

    /// Waits until a task is finished.
    pub async fn wait(&self, id: TaskId) -> HostrixResult<TaskRecord> {
        let mut changed = self.inner.changed.subscribe();
        loop {
            let record = self.get(id)?;
            if record.state.is_finished() {
                return Ok(record);
            }
            changed
                .changed()
                .await
                .map_err(|_| HostrixError::Unavailable("the task queue is gone".into()))?;
        }
    }

    /// How many tasks wait for their turn.
    pub fn waiting(&self) -> usize {
        self.inner
            .state()
            .records
            .values()
            .filter(|r| r.state == TaskState::Queued)
            .count()
    }

    /// Stops taking tasks, lets the running ones finish, and returns when the workers are done.
    ///
    /// Given up before that, it stops them where they are: the next start
    /// takes their tasks up again, as after a power cut.
    pub async fn shutdown(&self) {
        self.inner.state().stopping = true;
        self.inner.wake.notify_waiters();
        let mut workers = {
            let mut all = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
            Ending(std::mem::take(&mut *all))
        };
        for worker in &mut workers.0 {
            let _ = worker.await;
        }
    }
}

/// The workers waited for: stopped when nobody waits any more.
struct Ending(Vec<JoinHandle<()>>);

impl Drop for Ending {
    fn drop(&mut self) {
        for worker in &self.0 {
            worker.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

    use super::*;
    use crate::MemoryTaskStore;

    /// Records the order of the tasks it runs, by their `name`.
    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<String>>>);

    #[async_trait]
    impl TaskHandler for Recorder {
        async fn run(&self, task: &TaskRecord, _ctx: TaskContext) -> HostrixResult<()> {
            let name = task.spec.payload["name"].as_str().unwrap_or("").to_string();
            self.0.lock().unwrap().push(name);
            Ok(())
        }
    }

    struct Sleeper;

    #[async_trait]
    impl TaskHandler for Sleeper {
        async fn run(&self, task: &TaskRecord, _ctx: TaskContext) -> HostrixResult<()> {
            let ms = task.spec.payload["ms"].as_u64().unwrap_or(10_000);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Ok(())
        }
    }

    /// Fails with a temporary error until its third attempt.
    #[derive(Default)]
    struct Flaky(AtomicU32);

    #[async_trait]
    impl TaskHandler for Flaky {
        async fn run(&self, _task: &TaskRecord, _ctx: TaskContext) -> HostrixResult<()> {
            if self.0.fetch_add(1, AtomicOrdering::SeqCst) < 2 {
                Err(HostrixError::Unavailable("GitHub is down".into()))
            } else {
                Ok(())
            }
        }
    }

    struct Broken;

    #[async_trait]
    impl TaskHandler for Broken {
        async fn run(&self, _task: &TaskRecord, _ctx: TaskContext) -> HostrixResult<()> {
            Err(HostrixError::invalid("the manifest is wrong"))
        }
    }

    fn queue(store: Arc<MemoryTaskStore>, recorder: Recorder, concurrency: usize) -> TaskQueue {
        TaskQueue::builder(store, Arc::new(SystemClock))
            .concurrency(concurrency)
            .handler("record", recorder)
            .handler("sleep", Sleeper)
            .handler("flaky", Flaky::default())
            .handler("broken", Broken)
            .build()
    }

    fn named(name: &str) -> TaskSpec {
        TaskSpec::new("record", serde_json::json!({ "name": name }))
    }

    #[tokio::test]
    async fn runs_by_priority_then_age() {
        let recorder = Recorder::default();
        let q = queue(Arc::default(), recorder.clone(), 1);
        let low = q.submit(named("low").priority(Priority::Low)).unwrap();
        q.submit(named("first")).unwrap();
        q.submit(named("urgent").priority(Priority::Critical))
            .unwrap();
        q.submit(named("second")).unwrap();
        assert_eq!(q.waiting(), 4);
        q.start().unwrap();
        q.wait(low).await.unwrap();
        assert_eq!(
            *recorder.0.lock().unwrap(),
            ["urgent", "first", "second", "low"]
        );
        assert_eq!(q.waiting(), 0);
    }

    #[tokio::test]
    async fn times_out() {
        let q = queue(Arc::default(), Recorder::default(), 1);
        q.start().unwrap();
        let id = q
            .submit(
                TaskSpec::new("sleep", serde_json::json!({ "ms": 5_000 }))
                    .timeout(Duration::from_secs(1))
                    .max_attempts(1),
            )
            .unwrap();
        let done = q.wait(id).await.unwrap();
        assert_eq!(done.state, TaskState::TimedOut);
        assert!(done.error.unwrap().contains("more than 1 s"));
    }

    #[tokio::test]
    async fn cancels_waiting_and_running_tasks() {
        let q = queue(Arc::default(), Recorder::default(), 1);
        let running = q
            .submit(TaskSpec::new("sleep", serde_json::json!({ "ms": 60_000 })))
            .unwrap();
        let waiting = q.submit(named("never")).unwrap();
        q.start().unwrap();
        while q.get(running).unwrap().state != TaskState::Running {
            tokio::task::yield_now().await;
        }
        assert_eq!(q.cancel(waiting).unwrap().state, TaskState::Cancelled);
        q.cancel(running).unwrap();
        assert_eq!(q.wait(running).await.unwrap().state, TaskState::Cancelled);
        assert_eq!(q.wait(waiting).await.unwrap().state, TaskState::Cancelled);
        assert!(q.cancel(TaskId::new()).is_err());
    }

    #[tokio::test]
    async fn retries_temporary_errors_only() {
        let q = queue(Arc::default(), Recorder::default(), 2);
        q.start().unwrap();
        let flaky = q
            .submit(TaskSpec::new("flaky", serde_json::json!({})))
            .unwrap();
        let broken = q
            .submit(TaskSpec::new("broken", serde_json::json!({})))
            .unwrap();
        let unknown = q
            .submit(TaskSpec::new("nobody", serde_json::json!({})))
            .unwrap();
        let flaky = q.wait(flaky).await.unwrap();
        assert_eq!((flaky.state, flaky.attempts), (TaskState::Succeeded, 3));
        let broken = q.wait(broken).await.unwrap();
        assert_eq!((broken.state, broken.attempts), (TaskState::Failed, 1));
        let unknown = q.wait(unknown).await.unwrap();
        assert!(unknown.error.unwrap().contains("no handler"));
    }

    #[tokio::test]
    async fn resumes_after_a_restart() {
        let store = Arc::new(MemoryTaskStore::default());
        let first = queue(store.clone(), Recorder::default(), 1);
        let interrupted = first
            .submit(TaskSpec::new("sleep", serde_json::json!({ "ms": 60_000 })))
            .unwrap();
        let pending = first.submit(named("after restart")).unwrap();
        first.start().unwrap();
        while first.get(interrupted).unwrap().state != TaskState::Running {
            tokio::task::yield_now().await;
        }
        // It does not end in time: it is stopped there, and the store remains.
        let time = std::time::Duration::from_millis(50);
        let ended = tokio::time::timeout(time, first.shutdown()).await;
        assert!(ended.is_err());
        drop(first);

        let recorder = Recorder::default();
        let second = TaskQueue::builder(store.clone(), Arc::new(SystemClock))
            .handler("record", recorder.clone())
            .handler("sleep", Sleeper)
            .concurrency(2)
            .build();
        assert_eq!(second.start().unwrap(), 2);
        assert!(second.start().is_err());
        assert_eq!(
            second.wait(pending).await.unwrap().state,
            TaskState::Succeeded
        );
        assert_eq!(*recorder.0.lock().unwrap(), ["after restart"]);
        let again = second.get(interrupted).unwrap();
        assert_eq!((again.state, again.attempts), (TaskState::Running, 2));
        second.cancel(interrupted).unwrap();
        second.wait(interrupted).await.unwrap();
        second.shutdown().await;
        assert!(second.submit(named("late")).is_err());
    }
}
