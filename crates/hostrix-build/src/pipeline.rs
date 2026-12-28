//! A build is a pipeline of steps run in order.
//!
//! Each step says when it starts and how it ends (a `build_step` event,
//! with its duration), writes to the live log, and can hand values to the
//! steps after it. The first failure stops the build: the steps left are
//! marked skipped, and the report says which one failed and why, with
//! the last lines of the log. A cancelled build stops at once.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use hostrix_contracts::events::{Event, EventKind, EventSink, StepStatus};
use hostrix_contracts::ports::LogSink;
use hostrix_contracts::prelude::{ErrorKind, HostrixError, HostrixResult};
use hostrix_core::clock::{Clock, Timestamp};
use hostrix_core::id::{AppId, BuildId};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::log::BuildLog;

/// Stops a build from elsewhere.
#[derive(Debug, Clone)]
pub struct Cancel {
    tx: Arc<watch::Sender<bool>>,
    rx: watch::Receiver<bool>,
}

impl Default for Cancel {
    fn default() -> Self {
        let (tx, rx) = watch::channel(false);
        Cancel {
            tx: Arc::new(tx),
            rx,
        }
    }
}

impl Cancel {
    /// Asks the build to stop.
    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    /// Whether the build was asked to stop.
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    /// Waits until the build is asked to stop.
    pub async fn cancelled(&self) {
        let mut rx = self.rx.clone();
        let _ = rx.wait_for(|cancelled| *cancelled).await;
    }
}

/// What a step works with.
#[derive(Debug)]
pub struct StepContext {
    /// The build.
    pub build: BuildId,
    /// The directory of the build (the checkout of the project).
    pub dir: PathBuf,
    /// The variables of the commands.
    pub env: BTreeMap<String, String>,
    /// What its commands may write besides its directory (the caches of its
    /// application).
    pub writable: Vec<PathBuf>,
    /// Values left by the steps before (`artifact`, `runtime.node`…).
    pub values: BTreeMap<String, String>,
    /// The live log.
    pub log: BuildLog,
    /// The cancellation of the build.
    pub cancel: Cancel,
}

/// How a step ended, when it did not fail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    /// It did its work.
    Done,
    /// It had nothing to do, and says why.
    Skipped(String),
}

/// One step of a build.
#[async_trait]
pub trait Step: Send + Sync {
    /// Its name, as people see it (`install the runtimes`).
    fn name(&self) -> &str;
    /// Does the work.
    async fn run(&self, ctx: &mut StepContext) -> HostrixResult<StepOutcome>;
}

/// What happened to a step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepReport {
    /// Its number, from 1.
    pub step: u8,
    /// Its name.
    pub name: String,
    /// How it ended.
    pub status: StepStatus,
    /// When it started (`None` when it never did).
    pub started_at: Option<Timestamp>,
    /// How long it took.
    pub duration_ms: u64,
    /// Why it failed or was skipped.
    pub note: Option<String>,
}

/// How a build ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildStatus {
    /// Every step went well.
    Succeeded,
    /// A step failed.
    Failed,
    /// It was cancelled.
    Cancelled,
}

/// What happened to a build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildReport {
    /// How it ended.
    pub status: BuildStatus,
    /// Every step.
    pub steps: Vec<StepReport>,
    /// How long it took in all.
    pub duration_ms: u64,
    /// Why it failed: the step, the error and the last lines of the log.
    pub error: Option<String>,
    /// The values the steps left.
    pub values: BTreeMap<String, String>,
}

/// The steps of a build, in order.
#[derive(Default)]
pub struct Pipeline {
    steps: Vec<Box<dyn Step>>,
}

impl std::fmt::Debug for Pipeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.steps.iter().map(|s| s.name()).collect();
        f.debug_struct("Pipeline").field("steps", &names).finish()
    }
}

impl Pipeline {
    /// An empty pipeline.
    pub fn new() -> Self {
        Pipeline::default()
    }

    /// The same pipeline, with `step` at the end.
    pub fn then(mut self, step: impl Step + 'static) -> Self {
        self.steps.push(Box::new(step));
        self
    }

    /// The names of the steps.
    pub fn names(&self) -> Vec<&str> {
        self.steps.iter().map(|s| s.name()).collect()
    }

    /// Runs every step, in order, until one fails.
    pub async fn run(
        &self,
        mut ctx: StepContext,
        app: Option<AppId>,
        events: &dyn EventSink,
        clock: &dyn Clock,
    ) -> BuildReport {
        let started = Instant::now();
        let mut reports = Vec::with_capacity(self.steps.len());
        let mut status = BuildStatus::Succeeded;
        let mut error = None;
        let build = ctx.build;
        let publish = |step: u8, name: &str, status: StepStatus, duration_ms: Option<u64>| {
            events.publish(Event::new(
                clock,
                app,
                EventKind::BuildStep {
                    build,
                    step,
                    name: name.to_owned(),
                    status,
                    duration_ms,
                },
            ));
        };
        for (index, step) in self.steps.iter().enumerate() {
            let number = u8::try_from(index + 1).unwrap_or(u8::MAX);
            let name = step.name().to_owned();
            if status != BuildStatus::Succeeded || ctx.cancel.is_cancelled() {
                if status == BuildStatus::Succeeded {
                    status = BuildStatus::Cancelled;
                    error = Some("the build was cancelled".to_owned());
                }
                reports.push(StepReport {
                    step: number,
                    name: name.clone(),
                    status: StepStatus::Skipped,
                    started_at: None,
                    duration_ms: 0,
                    note: Some("not run".to_owned()),
                });
                publish(number, &name, StepStatus::Skipped, None);
                continue;
            }
            publish(number, &name, StepStatus::Running, None);
            ctx.log.line(&format!("── {number}. {name}"));
            let at = clock.now();
            let step_started = Instant::now();
            let cancel = ctx.cancel.clone();
            let outcome = tokio::select! {
                outcome = step.run(&mut ctx) => outcome,
                () = cancel.cancelled() => Err(HostrixError::Cancelled("the build was cancelled".into())),
            };
            let duration_ms = u64::try_from(step_started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let (step_status, note) = match outcome {
                Ok(StepOutcome::Done) => (StepStatus::Succeeded, None),
                Ok(StepOutcome::Skipped(why)) => {
                    ctx.log.line(&format!("   skipped: {why}"));
                    (StepStatus::Skipped, Some(why))
                }
                Err(e) => {
                    status = if e.kind() == ErrorKind::Cancelled {
                        BuildStatus::Cancelled
                    } else {
                        BuildStatus::Failed
                    };
                    ctx.log.line(&format!("   failed: {e}"));
                    let tail = ctx.log.tail(20).join("\n");
                    error = Some(format!("step {number} ({name}) failed: {e}\n{tail}"));
                    (StepStatus::Failed, Some(e.to_string()))
                }
            };
            ctx.log.line(&format!(
                "   {} in {}",
                match step_status {
                    StepStatus::Succeeded => "done",
                    StepStatus::Skipped => "skipped",
                    _ => "stopped",
                },
                human(duration_ms)
            ));
            publish(number, &name, step_status, Some(duration_ms));
            reports.push(StepReport {
                step: number,
                name,
                status: step_status,
                started_at: Some(at),
                duration_ms,
                note,
            });
        }
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        ctx.log.line(&format!(
            "── build {} in {}",
            match status {
                BuildStatus::Succeeded => "succeeded",
                BuildStatus::Failed => "failed",
                BuildStatus::Cancelled => "cancelled",
            },
            human(duration_ms)
        ));
        BuildReport {
            status,
            steps: reports,
            duration_ms,
            error,
            values: ctx.values,
        }
    }
}

/// `1 min 05 s`, `2.3 s`, `120 ms`.
pub fn human(ms: u64) -> String {
    match ms {
        0..1000 => format!("{ms} ms"),
        1000..60_000 => format!("{}.{} s", ms / 1000, (ms % 1000) / 100),
        _ => format!("{} min {:02} s", ms / 60_000, (ms % 60_000) / 1000),
    }
}
