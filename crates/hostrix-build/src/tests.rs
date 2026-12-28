use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::events::{Event, EventKind, EventSink, StepStatus};
use hostrix_contracts::ports::LogSink;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::ManualClock;
use hostrix_core::id::{AppId, BuildId};

use crate::pipeline::human;
use crate::*;

/// Remembers every event.
#[derive(Debug, Default)]
struct Recorder(Mutex<Vec<Event>>);

impl EventSink for Recorder {
    fn publish(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}

impl Recorder {
    fn steps(&self) -> Vec<(u8, String, StepStatus, bool)> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::BuildStep {
                    step,
                    name,
                    status,
                    duration_ms,
                    ..
                } => Some((*step, name.clone(), *status, duration_ms.is_some())),
                _ => None,
            })
            .collect()
    }

    fn lines(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::BuildLog { line, .. } => Some(line.clone()),
                _ => None,
            })
            .collect()
    }
}

struct World {
    dir: tempfile::TempDir,
    events: Arc<Recorder>,
    clock: ManualClock,
    build: BuildId,
}

impl World {
    fn new() -> Self {
        World {
            dir: tempfile::tempdir().unwrap(),
            events: Arc::new(Recorder::default()),
            clock: ManualClock::default(),
            build: BuildId::new(),
        }
    }

    fn log(&self) -> BuildLog {
        BuildLog::new(
            self.build,
            Some(AppId::new()),
            Some(&self.dir.path().join("logs/build.log")),
            self.events.clone(),
            Arc::new(self.clock.clone()),
        )
        .unwrap()
    }

    fn context(&self, log: BuildLog) -> StepContext {
        let project = self.dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        StepContext {
            build: self.build,
            dir: project,
            env: BTreeMap::new(),
            writable: Vec::new(),
            values: BTreeMap::new(),
            log,
            cancel: Cancel::default(),
        }
    }

    async fn run(&self, pipeline: &Pipeline, ctx: StepContext) -> BuildReport {
        pipeline
            .run(ctx, None, self.events.as_ref(), &self.clock)
            .await
    }
}

/// A step that leaves a value, or fails, or skips.
struct Fake {
    name: &'static str,
    outcome: fn() -> HostrixResult<StepOutcome>,
}

#[async_trait]
impl Step for Fake {
    fn name(&self) -> &str {
        self.name
    }

    async fn run(&self, ctx: &mut StepContext) -> HostrixResult<StepOutcome> {
        ctx.log.line(&format!("inside {}", self.name));
        ctx.values.insert(self.name.to_owned(), "seen".to_owned());
        (self.outcome)()
    }
}

#[tokio::test]
async fn steps_run_in_order_and_report_their_duration() {
    let world = World::new();
    let pipeline = Pipeline::new()
        .then(Fake {
            name: "fetch the code",
            outcome: || Ok(StepOutcome::Done),
        })
        .then(Fake {
            name: "restore the cache",
            outcome: || Ok(StepOutcome::Skipped("no lockfile".into())),
        })
        .then(CommandStep::new(
            "build",
            "echo built > out.txt && echo compiled",
            Duration::from_secs(30),
        ));
    assert_eq!(
        pipeline.names(),
        ["fetch the code", "restore the cache", "build"]
    );

    let log = world.log();
    let report = world.run(&pipeline, world.context(log.clone())).await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{report:?}");
    assert_eq!(report.error, None);
    let statuses: Vec<StepStatus> = report.steps.iter().map(|s| s.status).collect();
    assert_eq!(
        statuses,
        [
            StepStatus::Succeeded,
            StepStatus::Skipped,
            StepStatus::Succeeded
        ]
    );
    assert_eq!(report.steps[1].note.as_deref(), Some("no lockfile"));
    assert!(report.steps.iter().all(|s| s.started_at.is_some()));
    assert_eq!(report.values["fetch the code"], "seen");
    assert_eq!(
        std::fs::read_to_string(world.dir.path().join("project/out.txt")).unwrap(),
        "built\n"
    );

    assert_eq!(
        world.events.steps(),
        [
            (1, "fetch the code".to_owned(), StepStatus::Running, false),
            (1, "fetch the code".to_owned(), StepStatus::Succeeded, true),
            (
                2,
                "restore the cache".to_owned(),
                StepStatus::Running,
                false
            ),
            (2, "restore the cache".to_owned(), StepStatus::Skipped, true),
            (3, "build".to_owned(), StepStatus::Running, false),
            (3, "build".to_owned(), StepStatus::Succeeded, true),
        ]
    );
    let lines = world.events.lines();
    assert!(lines.contains(&"── 1. fetch the code".to_owned()));
    assert!(
        lines.contains(&"compiled".to_owned()),
        "the output of the command, live"
    );
    assert!(lines.last().unwrap().starts_with("── build succeeded in "));
    let file = std::fs::read_to_string(world.dir.path().join("logs/build.log")).unwrap();
    assert!(file.contains("] compiled\n"), "{file}");
    assert_eq!(log.lines(), lines.len() as u64);
}

#[tokio::test]
async fn the_first_failure_stops_the_build() {
    let world = World::new();
    let pipeline = Pipeline::new()
        .then(CommandStep::new(
            "build",
            "echo npm ERR! missing script >&2; exit 3",
            Duration::from_secs(30),
        ))
        .then(Fake {
            name: "package",
            outcome: || Ok(StepOutcome::Done),
        });
    let report = world.run(&pipeline, world.context(world.log())).await;
    assert_eq!(report.status, BuildStatus::Failed);
    assert_eq!(report.steps[0].status, StepStatus::Failed);
    assert!(
        report.steps[0]
            .note
            .as_deref()
            .unwrap()
            .ends_with("the command failed (exit code 3)")
    );
    assert_eq!(report.steps[1].status, StepStatus::Skipped);
    assert_eq!(report.steps[1].started_at, None);
    let error = report.error.unwrap();
    assert!(error.starts_with("step 1 (build) failed: "), "{error}");
    assert!(error.contains("exit code 3"), "{error}");
    assert!(
        error.contains("npm ERR! missing script"),
        "the last lines explain it: {error}"
    );
    assert!(!report.values.contains_key("package"));
}

#[tokio::test]
async fn a_command_gets_only_the_variables_of_the_build() {
    let world = World::new();
    let mut ctx = world.context(world.log());
    ctx.env.insert("GREETING".into(), "bonjour".into());
    let pipeline = Pipeline::new().then(CommandStep::new(
        "env",
        "echo \"$GREETING ${CARGO_HOME:-none} $HOME\"",
        Duration::from_secs(30),
    ));
    let project = ctx.dir.display().to_string();
    let report = world.run(&pipeline, ctx).await;
    assert_eq!(report.status, BuildStatus::Succeeded);
    assert!(
        world
            .events
            .lines()
            .contains(&format!("bonjour none {project}"))
    );
}

#[tokio::test]
async fn a_command_past_its_time_limit_is_stopped() {
    let world = World::new();
    let pipeline = Pipeline::new().then(CommandStep::new(
        "build",
        "sleep 30",
        Duration::from_millis(200),
    ));
    let report = world.run(&pipeline, world.context(world.log())).await;
    assert_eq!(report.status, BuildStatus::Failed);
    assert!(
        report.steps[0]
            .note
            .as_deref()
            .unwrap()
            .contains("longer than")
    );
    assert!(report.duration_ms < 10_000);
}

#[tokio::test]
async fn a_cancelled_build_stops_at_once() {
    let world = World::new();
    let pipeline = Pipeline::new()
        .then(CommandStep::new(
            "build",
            "sleep 30",
            Duration::from_secs(60),
        ))
        .then(Fake {
            name: "package",
            outcome: || Ok(StepOutcome::Done),
        });
    let ctx = world.context(world.log());
    let cancel = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        cancel.cancel();
    });
    let report = world.run(&pipeline, ctx).await;
    assert_eq!(report.status, BuildStatus::Cancelled);
    assert_eq!(report.steps[0].status, StepStatus::Failed);
    assert_eq!(report.steps[1].status, StepStatus::Skipped);
    assert!(report.duration_ms < 10_000);

    // Cancelled before it starts: nothing runs.
    let ctx = world.context(world.log());
    ctx.cancel.cancel();
    let report = world.run(&pipeline, ctx).await;
    assert_eq!(report.status, BuildStatus::Cancelled);
    assert!(report.steps.iter().all(|s| s.status == StepStatus::Skipped));
}

#[tokio::test]
async fn a_step_error_is_reported_with_its_kind() {
    let world = World::new();
    let pipeline = Pipeline::new().then(Fake {
        name: "install the runtimes",
        outcome: || Err(HostrixError::not_found("runtime version", "node >=30")),
    });
    let report = world.run(&pipeline, world.context(world.log())).await;
    assert_eq!(report.status, BuildStatus::Failed);
    assert!(report.error.unwrap().contains("node >=30"));
}

#[test]
fn secrets_never_reach_the_log() {
    let world = World::new();
    let log = world.log().redacting([
        "s3cr3t-token".to_owned(),
        "abc".to_owned(),
        "s3cr3t".to_owned(),
    ]);
    log.line("connecting with s3cr3t-token and s3cr3t");
    log.line("abc is too short to hide");
    let lines = world.events.lines();
    assert_eq!(lines[0], "connecting with *** and ***");
    assert_eq!(lines[1], "abc is too short to hide");
    let file = std::fs::read_to_string(world.dir.path().join("logs/build.log")).unwrap();
    assert!(!file.contains("s3cr3t"));
}

#[test]
fn long_lines_and_endless_logs_are_cut() {
    let world = World::new();
    let log = world.log();
    log.line(&"é".repeat(10_000));
    let line = &world.events.lines()[0];
    assert!(line.len() <= crate::log::MAX_LINE + 8);
    assert!(line.ends_with(" […]"));
    for n in 0..crate::log::MAX_LINES + 10 {
        log.line(&format!("line {n}"));
    }
    assert_eq!(log.lines(), crate::log::MAX_LINES);
    let lines = world.events.lines();
    assert!(
        lines
            .last()
            .unwrap()
            .contains("the rest of the log is not kept")
    );
    // The long line came first, so the last kept is `line MAX_LINES - 2`.
    let last = crate::log::MAX_LINES - 2;
    assert_eq!(
        log.tail(2),
        [format!("line {}", last - 1), format!("line {last}")]
    );
}

#[test]
fn durations_read_well() {
    assert_eq!(human(120), "120 ms");
    assert_eq!(human(2_345), "2.3 s");
    assert_eq!(human(65_000), "1 min 05 s");
}

mod queue {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use hostrix_core::id::{AppId, BuildId};
    use tokio::sync::Semaphore;

    use crate::queue::finished;
    use crate::*;

    fn report(status: BuildStatus) -> BuildReport {
        BuildReport {
            status,
            steps: Vec::new(),
            duration_ms: 0,
            error: (status != BuildStatus::Succeeded).then(|| "stopped".to_owned()),
            values: BTreeMap::new(),
        }
    }

    /// A build that waits for a permit of `gate`, or for its cancellation.
    fn gated(
        gate: Arc<Semaphore>,
    ) -> impl FnOnce(Cancel) -> std::pin::Pin<Box<dyn std::future::Future<Output = BuildReport> + Send>>
    {
        move |cancel: Cancel| {
            Box::pin(async move {
                tokio::select! {
                    permit = gate.acquire_owned() => {
                        permit.unwrap().forget();
                        report(BuildStatus::Succeeded)
                    }
                    () = cancel.cancelled() => report(BuildStatus::Cancelled),
                }
            })
        }
    }

    /// Waits (2 s at most) until `condition` holds.
    async fn until(condition: impl Fn() -> bool) {
        for _ in 0..400 {
            if condition() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the queue never reached the expected state");
    }

    #[tokio::test]
    async fn at_most_max_parallel_builds_run_in_order() {
        let queue = BuildQueue::new(2);
        let gate = Arc::new(Semaphore::new(0));
        let builds: Vec<BuildId> = (0..4).map(|_| BuildId::new()).collect();
        let mut watchers = Vec::new();
        for build in &builds {
            watchers.push(
                queue
                    .submit(*build, AppId::new(), gated(gate.clone()))
                    .unwrap(),
            );
        }
        until(|| queue.running().len() == 2).await;
        assert_eq!(queue.queued(), &builds[2..]);
        assert_eq!(queue.state(builds[0]), Some(BuildState::Running));
        assert_eq!(
            queue.state(builds[2]),
            Some(BuildState::Queued { position: 1 })
        );
        assert_eq!(
            queue.state(builds[3]),
            Some(BuildState::Queued { position: 2 })
        );

        gate.add_permits(1);
        until(|| queue.state(builds[3]) == Some(BuildState::Queued { position: 1 })).await;
        assert_eq!(queue.running().len(), 2, "the next one started");

        gate.add_permits(3);
        for rx in watchers {
            assert_eq!(
                finished(rx).await,
                BuildState::Finished {
                    status: BuildStatus::Succeeded,
                    note: None
                }
            );
        }
        assert!(queue.running().is_empty() && queue.queued().is_empty());
    }

    #[tokio::test]
    async fn a_waiting_or_running_build_can_be_cancelled() {
        let queue = BuildQueue::new(1);
        let gate = Arc::new(Semaphore::new(0));
        let (running, waiting) = (BuildId::new(), BuildId::new());
        let first = queue
            .submit(running, AppId::new(), gated(gate.clone()))
            .unwrap();
        let second = queue
            .submit(waiting, AppId::new(), gated(gate.clone()))
            .unwrap();
        until(|| queue.state(running) == Some(BuildState::Running)).await;

        assert!(queue.cancel(waiting));
        assert_eq!(
            finished(second).await,
            BuildState::Finished {
                status: BuildStatus::Cancelled,
                note: Some("cancelled while waiting".into())
            }
        );
        assert!(queue.cancel(running));
        let BuildState::Finished { status, .. } = finished(first).await else {
            unreachable!()
        };
        assert_eq!(status, BuildStatus::Cancelled);
        assert!(!queue.cancel(BuildId::new()), "unknown");
        assert!(!queue.cancel(waiting), "already over");
    }

    #[tokio::test]
    async fn a_newer_build_supersedes_the_waiting_one_of_the_same_app() {
        let queue = BuildQueue::new(1);
        let gate = Arc::new(Semaphore::new(0));
        let app = AppId::new();
        let (a, b, c) = (BuildId::new(), BuildId::new(), BuildId::new());
        let first = queue.submit(a, app, gated(gate.clone())).unwrap();
        until(|| queue.state(a) == Some(BuildState::Running)).await;
        let second = queue.submit(b, app, gated(gate.clone())).unwrap();
        let third = queue.submit(c, app, gated(gate.clone())).unwrap();
        assert_eq!(
            finished(second).await,
            BuildState::Finished {
                status: BuildStatus::Cancelled,
                note: Some(format!("superseded by the build {c}"))
            }
        );
        assert_eq!(
            queue.state(a),
            Some(BuildState::Running),
            "the running build goes on"
        );
        assert_eq!(queue.queued(), [c]);
        gate.add_permits(2);
        assert!(matches!(
            finished(first).await,
            BuildState::Finished {
                status: BuildStatus::Succeeded,
                ..
            }
        ));
        assert!(matches!(
            finished(third).await,
            BuildState::Finished {
                status: BuildStatus::Succeeded,
                ..
            }
        ));
        assert!(
            queue.submit(a, app, gated(gate.clone())).is_err(),
            "a build is asked for once"
        );
    }

    #[tokio::test]
    async fn more_room_starts_more_builds_and_a_crash_frees_its_slot() {
        let queue = BuildQueue::new(1);
        let gate = Arc::new(Semaphore::new(0));
        for _ in 0..3 {
            queue
                .submit(BuildId::new(), AppId::new(), gated(gate.clone()))
                .unwrap();
        }
        until(|| queue.running().len() == 1).await;
        queue.set_max_parallel(3);
        until(|| queue.running().len() == 3).await;
        gate.add_permits(3);

        let crash = BuildId::new();
        let rx = queue
            .submit(crash, AppId::new(), |_cancel| async move { panic!("boom") })
            .unwrap();
        let BuildState::Finished { status, note } = finished(rx).await else {
            unreachable!()
        };
        assert_eq!(status, BuildStatus::Failed);
        assert!(note.unwrap().contains("crashed"));
        let after = queue
            .submit(BuildId::new(), AppId::new(), |_cancel| async {
                report(BuildStatus::Succeeded)
            })
            .unwrap();
        assert!(matches!(
            finished(after).await,
            BuildState::Finished {
                status: BuildStatus::Succeeded,
                ..
            }
        ));
    }
}
