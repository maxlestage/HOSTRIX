//! # HOSTRIX tasks
//!
//! The background work of HOSTRIX (a deployment, a build, a backup) goes
//! through a [`TaskQueue`]: tasks run by priority, a limited number at a time,
//! each within its time limit; they can be cancelled, are retried when the error
//! is temporary, and are saved in a [`TaskStore`] so that a restart of `hostrixd`
//! resumes them.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! use std::sync::Arc;
//! use hostrix_contracts::prelude::*;
//! use hostrix_tasks::*;
//!
//! struct Hello;
//!
//! #[async_trait::async_trait]
//! impl TaskHandler for Hello {
//!     async fn run(&self, task: &TaskRecord, _ctx: TaskContext) -> HostrixResult<()> {
//!         assert_eq!(task.spec.payload["name"], "shop");
//!         Ok(())
//!     }
//! }
//!
//! let queue = TaskQueue::builder(Arc::new(MemoryTaskStore::default()), Arc::new(SystemClock))
//!     .handler("hello", Hello)
//!     .build();
//! queue.start().unwrap();
//! let id = queue.submit(TaskSpec::new("hello", serde_json::json!({ "name": "shop" }))).unwrap();
//! assert_eq!(queue.wait(id).await.unwrap().state, TaskState::Succeeded);
//! # }
//! ```

mod queue;
mod store;

pub use queue::{TaskContext, TaskHandler, TaskQueue, TaskQueueBuilder};
pub use store::{MemoryTaskStore, TaskStore};

use std::time::Duration;

use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};

/// How urgent a task is: the most urgent runs first, then the oldest.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    /// When nothing else waits (cleanups).
    Low,
    /// Most work.
    #[default]
    Normal,
    /// Asked by someone waiting (a deployment).
    High,
    /// Keeping things running (a recovery).
    Critical,
}

/// What to do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSpec {
    /// The handler that runs it (`deploy`, `build`, `backup`…).
    pub kind: String,
    /// Its parameters.
    pub payload: serde_json::Value,
    /// Its priority.
    pub priority: Priority,
    /// Its time limit, in seconds.
    pub timeout_secs: u64,
    /// How many times it may be tried in all (at least 1).
    pub max_attempts: u32,
    /// The application concerned, if any.
    pub app: Option<AppId>,
}

impl TaskSpec {
    /// A task of `kind`, with a normal priority, 30 minutes and 3 attempts.
    pub fn new(kind: impl Into<String>, payload: serde_json::Value) -> Self {
        Self {
            kind: kind.into(),
            payload,
            priority: Priority::Normal,
            timeout_secs: 1800,
            max_attempts: 3,
            app: None,
        }
    }

    /// With a priority.
    pub fn priority(mut self, priority: Priority) -> Self {
        self.priority = priority;
        self
    }

    /// With a time limit.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout_secs = timeout.as_secs().max(1);
        self
    }

    /// With a number of attempts.
    pub fn max_attempts(mut self, attempts: u32) -> Self {
        self.max_attempts = attempts.max(1);
        self
    }

    /// For an application.
    pub fn app(mut self, app: AppId) -> Self {
        self.app = Some(app);
        self
    }
}

/// Where a task is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Waiting for its turn.
    Queued,
    /// Running.
    Running,
    /// Finished well.
    Succeeded,
    /// Failed, with no attempt left.
    Failed,
    /// Cancelled.
    Cancelled,
    /// Took longer than its limit, with no attempt left.
    TimedOut,
}

impl TaskState {
    /// Whether the task will not change any more.
    pub const fn is_finished(self) -> bool {
        matches!(
            self,
            TaskState::Succeeded | TaskState::Failed | TaskState::Cancelled | TaskState::TimedOut
        )
    }
}

/// A task and what happened to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRecord {
    /// The task.
    pub id: TaskId,
    /// What to do.
    pub spec: TaskSpec,
    /// Where it is.
    pub state: TaskState,
    /// How many times it was started.
    pub attempts: u32,
    /// The last error.
    pub error: Option<String>,
    /// When it was submitted.
    pub created_at: Timestamp,
    /// When it last started.
    pub started_at: Option<Timestamp>,
    /// When it finished.
    pub finished_at: Option<Timestamp>,
}
