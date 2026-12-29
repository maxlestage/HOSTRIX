use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_config::HostrixConfig;
use hostrix_contracts::events::EventKind;
use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use hostrix_database::models::RepairRecord;
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_events::{EventBus, Filter};
use hostrix_monitor::{Check, Fault, Level, Report, Symptom};

use super::*;

fn policies(toml: &str) -> Policies {
    Policies::from(&HostrixConfig::from_toml_str(toml).unwrap())
}

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000 + secs, 0).unwrap()
}

fn seen(fault: Fault, symptom: Symptom, since: DateTime<Utc>) -> Check {
    Check {
        subject: "app shop".into(),
        fault,
        symptom: Some(symptom),
        app: None,
        level: Level::Critical,
        message: "seen".into(),
        since,
    }
}

fn past(action: Action, state: &str, ended: DateTime<Utc>) -> RepairRecord {
    RepairRecord {
        id: 1,
        subject: "app shop".into(),
        app: None,
        fault: "process".into(),
        symptom: "stopped".into(),
        since: ended,
        confidence: 90,
        evidence: "[]".into(),
        action: action.name().into(),
        state: state.into(),
        created_at: ended,
        decided_by: None,
        started_at: Some(ended),
        ended_at: (!state::is_open(state)).then_some(ended),
        outcome: None,
    }
}

fn act_on(decision: &Decision) -> Option<Action> {
    match decision {
        Decision::Act(action) => Some(*action),
        _ => None,
    }
}

const STOPPED: (Fault, Symptom) = (Fault::Process, Symptom::Stopped);

#[test]
fn a_repair_waits_then_is_tried_then_the_next_then_a_person() {
    let policies = policies("");
    let fault = diagnose(&seen(STOPPED.0, STOPPED.1, at(0)), None, at(0)).unwrap();
    let decided =
        |past: &[RepairRecord], now| decide(&policies, &fault, past, Now::default(), at(now));
    assert!(matches!(decided(&[], 30), Decision::Wait(_)), "may pass");
    assert_eq!(act_on(&decided(&[], 61)), Some(Action::Restart));
    // One under way: nothing else.
    let running = past(Action::Restart, state::RUNNING, at(61));
    assert!(matches!(decided(&[running], 62), Decision::Wait(_)));
    // Tried, still wrong: again after a minute, then two.
    let one = past(Action::Restart, state::DONE, at(100));
    assert!(matches!(
        decided(std::slice::from_ref(&one), 150),
        Decision::Wait(_)
    ));
    assert_eq!(
        act_on(&decided(std::slice::from_ref(&one), 161)),
        Some(Action::Restart)
    );
    let two = past(Action::Restart, state::FAILED, at(200));
    assert!(matches!(
        decided(&[one.clone(), two.clone()], 290),
        Decision::Wait(_)
    ));
    let three = past(Action::Restart, state::DONE, at(400));
    let restarts = [one, two, three];
    assert_eq!(act_on(&decided(&restarts, 700)), Some(Action::RollBack));
    let mut all = restarts.to_vec();
    for n in 0..3 {
        all.push(past(Action::RollBack, state::DONE, at(800 + n)));
    }
    assert!(matches!(decided(&all, 1500), Decision::Person(_)));
    // Long after, it is another incident.
    assert_eq!(act_on(&decided(&all, 9000)), Some(Action::Restart));
}

#[test]
fn what_may_lose_data_is_asked_whatever_the_settings_say() {
    let daring = policies(
        "[healing]\nmax_per_hour = 1000\n[healing.policy.corruption]\nmode = \"auto\"\nmin_confidence = 0\nafter_secs = 0\nattempts = 9\n",
    );
    let fault = diagnose(
        &seen(Fault::Corruption, Symptom::DatabaseDamaged, at(0)),
        None,
        at(0),
    )
    .unwrap();
    assert_eq!(fault.actions, [Action::RestoreDatabase]);
    assert!(matches!(
        decide(&daring, &fault, &[], Now::default(), at(9000)),
        Decision::Ask {
            action: Action::RestoreDatabase,
            ..
        }
    ));
    // The rest of the same kind follows the setting.
    let artifact = diagnose(
        &seen(Fault::Corruption, Symptom::ArtifactDamaged, at(0)),
        None,
        at(0),
    )
    .unwrap();
    assert_eq!(
        act_on(&decide(&daring, &artifact, &[], Now::default(), at(1))),
        Some(Action::Rebuild)
    );
}

#[test]
fn no_symptom_leads_to_a_loss_without_a_person() {
    // Every symptom, with everything set to automatic.
    let every = [
        Symptom::CrashLoop,
        Symptom::Stopped,
        Symptom::Missing,
        Symptom::NoConnection,
        Symptom::WrongAnswer,
        Symptom::RequestsFail,
        Symptom::MemoryShort,
        Symptom::NearLimit,
        Symptom::Busy,
        Symptom::DiskFull,
        Symptom::ProxyDown,
        Symptom::NotRouted,
        Symptom::CertificateEnds,
        Symptom::CertificateFailed,
        Symptom::CertificateMissing,
        Symptom::BackupNone,
        Symptom::BackupLate,
        Symptom::BackupFailed,
        Symptom::BackupBroken,
        Symptom::DatabaseDamaged,
        Symptom::AuditBroken,
        Symptom::ArtifactDamaged,
        Symptom::DataAbroad,
        Symptom::NodeLost,
        Symptom::RegionLost,
        Symptom::NodeHeld,
        Symptom::PluginDown,
        Symptom::PluginHeld,
        Symptom::RuleHeld,
    ];
    let mut toml = String::new();
    for fault in hostrix_config::HEALING_FAULTS {
        toml.push_str(&format!(
            "[healing.policy.{fault}]\nmode = \"auto\"\nmin_confidence = 0\nafter_secs = 0\n"
        ));
    }
    let policies = policies(&toml);
    for fault in [Fault::Process, Fault::Disk, Fault::Corruption, Fault::Node] {
        for symptom in every {
            let diagnosis = diagnose(&seen(fault, symptom, at(0)), None, at(0)).unwrap();
            let decision = decide(&policies, &diagnosis, &[], Now::default(), at(9000));
            if let Decision::Act(action) = decision {
                assert_ne!(action.risk(), Risk::Destroys, "{symptom:?}");
            }
        }
    }
}

#[test]
fn doubt_a_deployment_and_too_many_repairs_hold_it_back() {
    let policies = policies("");
    // Requests that fail on a release that worked for long: the cause may be
    // elsewhere.
    let old = Some(Duration::from_secs(90 * 86_400));
    let failing = seen(Fault::Http, Symptom::RequestsFail, at(0));
    let unsure = diagnose(&failing, old, at(0)).unwrap();
    assert!(matches!(
        decide(&policies, &unsure, &[], Now::default(), at(400)),
        Decision::Ask {
            action: Action::Restart,
            ..
        }
    ));
    // The same right after a release: it is the first suspect.
    let fresh = diagnose(&failing, Some(Duration::from_secs(300)), at(0)).unwrap();
    assert!(fresh.confidence > unsure.confidence);
    assert_eq!(
        act_on(&decide(&policies, &fresh, &[], Now::default(), at(400))),
        Some(Action::RollBack)
    );
    let deploying = Now {
        deploying: true,
        ..Now::default()
    };
    assert!(matches!(
        decide(&policies, &fresh, &[], deploying, at(400)),
        Decision::Wait(_)
    ));
    let storm = Now {
        started_this_hour: 10,
        ..Now::default()
    };
    assert!(matches!(
        decide(&policies, &fresh, &[], storm, at(400)),
        Decision::Person(_)
    ));
}

#[test]
fn the_configuration_changes_only_what_it_says() {
    let changed = policies("[healing.policy.disk]\nmode = \"auto\"\nattempts = 5\n");
    let disk = changed.of(Fault::Disk);
    assert_eq!((disk.mode, disk.attempts), (Mode::Auto, 5));
    assert_eq!(
        disk.wait_secs,
        Policy::default_of(Fault::Disk).wait_secs,
        "not said: as before"
    );
    assert_eq!(
        changed.of(Fault::Process),
        Policy::default_of(Fault::Process)
    );
    let off = policies("[healing]\nenabled = false\n");
    let fault = diagnose(&seen(STOPPED.0, STOPPED.1, at(0)), None, at(0)).unwrap();
    assert!(matches!(
        decide(&off, &fault, &[], Now::default(), at(900)),
        Decision::Nothing(_)
    ));
    for (wrong, said) in [
        ("[healing.policy.weather]\nmode = \"auto\"\n", "weather"),
        ("[healing.policy.disk]\nattempts = 0\n", "attempts"),
        (
            "[healing.policy.disk]\nmin_confidence = 101\n",
            "min_confidence",
        ),
        ("[healing]\nanswer_hours = 0\n", "answer_hours"),
        ("[healing]\nadvice_days = 0\n", "advice_days"),
    ] {
        let error = HostrixConfig::from_toml_str(wrong).unwrap_err().to_string();
        assert!(error.contains(said), "{said}: {error}");
    }
}

#[test]
fn what_is_impossible_is_not_tried_twice_and_a_rollback_may_be_kept_for_people() {
    let looping = diagnose(
        &seen(Fault::Process, Symptom::CrashLoop, at(0)),
        None,
        at(0),
    )
    .unwrap();
    // Nothing older to go back to: at once the next.
    let nothing_older = past(Action::RollBack, state::IMPOSSIBLE, at(61));
    assert_eq!(
        act_on(&decide(
            &policies(""),
            &looping,
            &[nothing_older],
            Now::default(),
            at(62)
        )),
        Some(Action::Quarantine)
    );
    let kept = policies("[deployments]\nauto_rollback = false\n");
    assert!(matches!(
        decide(&kept, &looping, &[], Now::default(), at(61)),
        Decision::Ask {
            action: Action::RollBack,
            ..
        }
    ));
}

#[test]
fn every_action_has_a_name_of_its_own() {
    for action in Action::ALL {
        assert_eq!(Action::named(action.name()), Some(action));
        let written = serde_json::to_value(action).unwrap();
        assert_eq!(written, action.name());
    }
    assert_eq!(Action::named("dance"), None);
}

/// Hands that note what they are asked, and answer as told.
#[derive(Default)]
struct Told {
    done: Mutex<Vec<Action>>,
    fails: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl Hands for Told {
    async fn perform(&self, action: Action, _repair: &RepairRecord) -> HostrixResult<String> {
        self.done.lock().unwrap().push(action);
        if self.fails.load(std::sync::atomic::Ordering::SeqCst) {
            Err(HostrixError::Unavailable("no hand free".into()))
        } else {
            Ok("done as told".into())
        }
    }

    async fn deploying(&self, _app: AppId) -> bool {
        false
    }
}

struct World {
    _dir: tempfile::TempDir,
    stores: Stores,
    clock: Arc<ManualClock>,
    bus: Arc<EventBus>,
    hands: Arc<Told>,
    healer: Arc<Healer>,
}

async fn world(toml: &str) -> World {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock = Arc::new(ManualClock::default());
    let stores = Stores::new(Arc::new(db), clock.clone());
    let bus = EventBus::new(64, 100);
    let hands = Arc::new(Told::default());
    let healer = Healer::new(stores.clone(), policies(toml), hands.clone(), bus.clone());
    World {
        _dir: dir,
        stores,
        clock,
        bus,
        hands,
        healer,
    }
}

impl World {
    fn report(&self, checks: Vec<Check>) -> Report {
        Report {
            at: self.clock.now(),
            level: Level::Critical,
            checks,
        }
    }

    async fn last(&self) -> RepairRecord {
        self.stores.repairs().recent(1).await.unwrap().remove(0)
    }

    /// The last repair, once it ended.
    async fn ended(&self) -> RepairRecord {
        for _ in 0..200 {
            let last = self.last().await;
            if !state::is_open(&last.state) {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("it never ended");
    }

    fn alerts(&self) -> Vec<String> {
        self.bus
            .history(&Filter::all().kind("alert"))
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::Alert { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect()
    }
}

#[tokio::test]
async fn it_repairs_by_itself_and_remembers_after_a_restart() {
    let w = world("").await;
    let began = w.clock.now();
    let report = |w: &World| w.report(vec![seen(STOPPED.0, STOPPED.1, began)]);
    w.healer.look(&report(&w)).await.unwrap();
    assert!(w.stores.repairs().recent(9).await.unwrap().is_empty());
    w.clock.advance(Duration::from_secs(61));
    w.healer.look(&report(&w)).await.unwrap();
    let made = w.ended().await;
    assert_eq!(
        (made.action.as_str(), made.state.as_str()),
        ("restart", "done")
    );
    assert_eq!(made.outcome.as_deref(), Some("done as told"));
    assert_eq!(made.decided_by, None, "by itself");
    assert_eq!(*w.hands.done.lock().unwrap(), [Action::Restart]);

    // Another run of HOSTRIX: the try still counts.
    let again = Healer::new(
        w.stores.clone(),
        policies(""),
        w.hands.clone(),
        w.bus.clone(),
    );
    w.clock.advance(Duration::from_secs(30));
    again.look(&report(&w)).await.unwrap();
    assert_eq!(w.hands.done.lock().unwrap().len(), 1, "just tried");

    // What was under way when it stopped did not end.
    let mut cut = w.last().await;
    cut.id = 0;
    cut.state = state::RUNNING.into();
    let cut = w.stores.repairs().create(cut).await.unwrap();
    assert_eq!(again.resume().await.unwrap(), 1);
    assert_eq!(
        w.stores.repairs().get(cut.id).await.unwrap().state,
        state::FAILED
    );

    // A failure is kept and said.
    w.hands
        .fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    w.clock.advance(Duration::from_secs(600));
    again.look(&report(&w)).await.unwrap();
    let failed = w.ended().await;
    assert_eq!(failed.state, state::FAILED);
    assert!(failed.outcome.unwrap().contains("no hand free"));
    assert!(w.alerts().iter().any(|m| m.contains("could not start")));
}

#[tokio::test]
async fn a_person_is_asked_and_their_answer_followed() {
    let w = world("").await;
    let who = UserId::new();
    let began = w.clock.now();
    let full = |w: &World| {
        let mut check = seen(Fault::Disk, Symptom::DiskFull, began);
        check.subject = "disk".into();
        w.report(vec![check])
    };
    w.clock.advance(Duration::from_secs(120));
    w.healer.look(&full(&w)).await.unwrap();
    w.healer.look(&full(&w)).await.unwrap();
    let asked = w.stores.repairs().recent(9).await.unwrap();
    assert_eq!(asked.len(), 1, "asked once");
    assert_eq!(asked[0].state, state::ASKED);
    assert!(w.hands.done.lock().unwrap().is_empty(), "nothing done");
    assert_eq!(w.alerts().len(), 1);
    assert!(w.alerts()[0].contains("may HOSTRIX delete old artifacts"));

    let answered = w.healer.answer(asked[0].id, who, true).await.unwrap();
    assert_eq!(answered.state, state::RUNNING);
    let made = w.ended().await;
    assert_eq!((made.state.as_str(), made.decided_by), ("done", Some(who)));
    assert_eq!(*w.hands.done.lock().unwrap(), [Action::CleanUp]);
    let error = w.healer.answer(made.id, who, true).await.unwrap_err();
    assert!(error.to_string().contains("nothing is asked"), "{error}");

    // Still full later: refused, then not asked again for a while.
    w.clock.advance(Duration::from_secs(3700));
    w.healer.look(&full(&w)).await.unwrap();
    let second = w.last().await;
    assert_eq!(second.state, state::ASKED);
    w.healer.answer(second.id, who, false).await.unwrap();
    w.clock.advance(Duration::from_secs(3700));
    w.healer.look(&full(&w)).await.unwrap();
    assert_eq!(w.last().await.id, second.id, "not asked again");
    assert_eq!(w.hands.done.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_question_ends_with_the_fault_or_with_time() {
    let w = world("[healing]\nanswer_hours = 1\n").await;
    let who = UserId::new();
    let began = w.clock.now();
    let full = |w: &World| {
        let mut check = seen(Fault::Disk, Symptom::DiskFull, began);
        check.subject = "disk".into();
        w.report(vec![check])
    };
    w.clock.advance(Duration::from_secs(120));
    w.healer.look(&full(&w)).await.unwrap();
    let first = w.last().await;
    // The fault goes: nothing to approve.
    w.healer.look(&w.report(Vec::new())).await.unwrap();
    assert_eq!(w.last().await.state, state::OBSOLETE);
    assert!(w.healer.answer(first.id, who, true).await.is_err());
    // Back, and nobody answers.
    w.healer.look(&full(&w)).await.unwrap();
    assert_eq!(w.last().await.state, state::ASKED);
    w.clock.advance(Duration::from_secs(3601));
    w.healer.look(&full(&w)).await.unwrap();
    assert_eq!(w.last().await.state, state::EXPIRED);
    assert!(
        w.hands.done.lock().unwrap().is_empty(),
        "silence is not a yes"
    );
}

#[tokio::test]
async fn what_nothing_repairs_is_told_to_a_person_once() {
    let w = world("").await;
    let began = w.clock.now();
    let mut down = seen(Fault::Proxy, Symptom::ProxyDown, began);
    down.subject = "proxy".into();
    w.clock.advance(Duration::from_secs(120));
    for _ in 0..3 {
        w.healer.look(&w.report(vec![down.clone()])).await.unwrap();
    }
    let said = w.alerts();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("proxy: a person must look at it"));
    // Gone, then back: said again.
    w.healer.look(&w.report(Vec::new())).await.unwrap();
    w.healer.look(&w.report(vec![down])).await.unwrap();
    assert_eq!(w.alerts().len(), 2);
}

/// The application `shop`, with a release in production, and what keeps the
/// history of its incidents.
struct Kept {
    w: World,
    app: AppId,
    build: hostrix_core::id::BuildId,
    production: hostrix_core::id::EnvironmentId,
    logs: hostrix_logs::LogStore,
    instances: hostrix_runtime::Instances,
    recorder: Recorder,
}

fn config_of(build: hostrix_core::id::BuildId) -> serde_json::Value {
    serde_json::json!({
        "schema": 1,
        "artifact": {
            "build": build, "location": "/a", "sha256": "0".repeat(64),
            "mode": "native", "start_command": "./server"
        },
        "mode": "native", "mode_decided_by": "server",
        "mode_reasons": [], "stack": "go", "framework": null, "port": null, "instances": 1,
        "health": null, "limits": {"cpu_millis": null, "memory_mib": null, "timeout_secs": null},
        "env": {}, "secrets": [], "volumes": [], "commit": "1".repeat(40), "branch": "main"
    })
}

async fn kept() -> Kept {
    use hostrix_contracts::model::{Artifact, ExecutionMode};
    let w = world("").await;
    let stores = w.stores.clone();
    let app = stores
        .apps()
        .create(hostrix_database::stores::NewApp::new("shop"))
        .await
        .unwrap()
        .id;
    let build = stores
        .builds()
        .create(app, &"1".repeat(40))
        .await
        .unwrap()
        .id;
    stores.builds().start(build).await.unwrap();
    let artifact = Artifact {
        build,
        location: "/a".into(),
        sha256: "0".repeat(64),
        mode: ExecutionMode::Native,
        start_command: Some("./server".into()),
    };
    stores.builds().finish(build, Ok(&artifact)).await.unwrap();
    let production = stores.environments().production(app).await.unwrap().id;
    let logs = hostrix_logs::LogStore::new(w._dir.path().join("logs"));
    let instances = hostrix_runtime::Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        w.bus.clone(),
        w.clock.clone(),
    );
    let recorder = Recorder {
        stores: stores.clone(),
        instances: instances.clone(),
        metrics: None,
        logs: Some(logs.clone()),
        node: "this server".into(),
        events: w.bus.clone(),
    };
    Kept {
        w,
        app,
        build,
        production,
        logs,
        instances,
        recorder,
    }
}

impl Kept {
    fn down(&self, message: &str, level: Level, since: DateTime<Utc>) -> Check {
        Check {
            app: Some(self.app),
            message: message.into(),
            level,
            ..seen(Fault::Process, Symptom::Stopped, since)
        }
    }

    fn fine(&self) -> Check {
        Check {
            symptom: None,
            level: Level::Ok,
            app: Some(self.app),
            message: "1 instance(s) running".into(),
            ..seen(Fault::Process, Symptom::Stopped, self.w.clock.now())
        }
    }

    /// A release goes live in production, deployed by `trigger`.
    async fn goes_live(&self, trigger: hostrix_database::models::Trigger) -> ReleaseId {
        use hostrix_database::models::RunStatus;
        let stores = &self.w.stores;
        let release = stores
            .releases()
            .create(self.production, self.build, &config_of(self.build))
            .await
            .unwrap()
            .id;
        let deployment = stores
            .deployments()
            .create(self.production, &"1".repeat(40), trigger, None)
            .await
            .unwrap();
        stores
            .deployments()
            .finish(deployment.id, RunStatus::Succeeded, Some(release), None)
            .await
            .unwrap();
        stores
            .environments()
            .set_current_release(self.production, release)
            .await
            .unwrap();
        release
    }
}

#[tokio::test]
async fn an_incident_keeps_what_was_seen_said_and_done() {
    let k = kept().await;
    let (w, stores) = (&k.w, &k.w.stores);
    let began = w.clock.now();
    k.logs
        .append(k.app, None, &["cannot open the port".to_owned()])
        .unwrap();
    w.clock.advance(Duration::from_secs(60));
    k.recorder
        .look(&w.report(vec![k.down("1 of 2 run", Level::Warning, began)]))
        .await
        .unwrap();
    let open = stores.incidents().open().await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].started_at, began, "since it was wrong, not seen");
    assert_eq!(open[0].node, "this server");
    assert!(
        open[0].logs.contains("cannot open the port"),
        "{}",
        open[0].logs
    );
    assert!(open[0].suggested.contains("restart"));
    // Worse, then the same: one change.
    for _ in 0..2 {
        k.recorder
            .look(&w.report(vec![k.down("none runs", Level::Critical, began)]))
            .await
            .unwrap();
    }
    // HOSTRIX repairs it; it is fine before the repair is over.
    let mut repair = past(Action::Restart, state::RUNNING, w.clock.now());
    repair.app = Some(k.app);
    let mut repair = stores.repairs().create(repair).await.unwrap();
    w.clock.advance(Duration::from_secs(30));
    k.recorder.look(&w.report(vec![k.fine()])).await.unwrap();
    assert_eq!(
        stores.incidents().open().await.unwrap().len(),
        1,
        "how it ends is not known yet"
    );
    w.clock.advance(Duration::from_secs(10));
    repair.state = state::DONE.into();
    repair.ended_at = Some(w.clock.now());
    repair.outcome = Some("started again, 1 instance(s)".into());
    stores.repairs().save(&repair).await.unwrap();
    k.recorder.look(&w.report(vec![k.fine()])).await.unwrap();
    let over = stores.incidents().get(open[0].id).await.unwrap();
    assert_eq!(over.level, "critical", "as bad as it got");
    assert_eq!((over.ended_at.unwrap() - over.started_at).num_seconds(), 90);
    assert_eq!(over.how.as_deref(), Some(how::REPAIR));
    assert_eq!(
        over.outcome.as_deref(),
        Some("started again, 1 instance(s)")
    );
    let timeline: Vec<Change> = serde_json::from_str(&over.timeline).unwrap();
    let levels: Vec<Level> = timeline.iter().map(|c| c.level).collect();
    assert_eq!(levels, [Level::Warning, Level::Critical, Level::Ok]);

    // Back two minutes later: it was not over.
    w.clock.advance(Duration::from_secs(120));
    k.recorder
        .look(&w.report(vec![k.down("none runs", Level::Critical, w.clock.now())]))
        .await
        .unwrap();
    let again = stores.incidents().open().await.unwrap();
    assert_eq!((again.len(), again[0].id, again[0].times), (1, over.id, 2));
    assert_eq!(again[0].how, None);
    // Fine again, for long: the next one is another.
    k.recorder.look(&w.report(vec![k.fine()])).await.unwrap();
    w.clock.advance(Duration::from_secs(3600));
    k.recorder
        .look(&w.report(vec![k.down("none runs", Level::Critical, w.clock.now())]))
        .await
        .unwrap();
    assert_ne!(stores.incidents().open().await.unwrap()[0].id, over.id);
}

#[tokio::test]
async fn a_rule_of_a_person_that_holds_is_an_incident_nothing_repairs() {
    let k = kept().await;
    let (w, stores) = (&k.w, &k.w.stores);
    let began = w.clock.now();
    let held = |level| Check {
        subject: "rule cpu-high".into(),
        app: None,
        level,
        symptom: (level > Level::Ok).then_some(Symptom::RuleHeld),
        message: "the processors stayed at 93 % or more over the last 5 minute(s)".into(),
        ..seen(Fault::Cpu, Symptom::RuleHeld, began)
    };
    let diagnosis = diagnose(&held(Level::Warning), None, began).unwrap();
    assert_eq!((diagnosis.confidence, diagnosis.actions.len()), (0, 0));
    k.recorder
        .look(&w.report(vec![held(Level::Warning)]))
        .await
        .unwrap();
    let open = stores.incidents().open().await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(
        (
            open[0].subject.as_str(),
            open[0].fault.as_str(),
            open[0].symptom.as_str()
        ),
        ("rule cpu-high", "cpu", "rule_held")
    );
    assert_eq!(
        (open[0].level.as_str(), open[0].suggested.as_str()),
        ("warning", "[]")
    );
    // It no longer holds: over, by itself.
    w.clock.advance(Duration::from_secs(420));
    k.recorder
        .look(&w.report(vec![held(Level::Ok)]))
        .await
        .unwrap();
    let over = stores.incidents().get(open[0].id).await.unwrap();
    assert_eq!(
        (over.ended_at.unwrap() - over.started_at).num_seconds(),
        420
    );
    assert!(stores.repairs().recent(5).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_plugin_that_fails_is_an_incident_and_one_held_waits_for_a_person() {
    let k = kept().await;
    let (w, stores) = (&k.w, &k.w.stores);
    let began = w.clock.now();
    let pager = |symptom| Check {
        subject: "plugin pager".into(),
        level: Level::Warning,
        message: "its last run failed".into(),
        ..seen(Fault::Process, symptom, began)
    };
    // Held: nothing broke, someone has to decide.
    k.recorder
        .look(&w.report(vec![pager(Symptom::PluginHeld)]))
        .await
        .unwrap();
    assert!(stores.incidents().open().await.unwrap().is_empty());
    k.recorder
        .look(&w.report(vec![pager(Symptom::PluginDown)]))
        .await
        .unwrap();
    let open = stores.incidents().open().await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(
        (
            open[0].subject.as_str(),
            open[0].fault.as_str(),
            open[0].symptom.as_str(),
            open[0].suggested.as_str()
        ),
        ("plugin pager", "process", "plugin_down", "[]")
    );
    // Revoked meanwhile: what broke is no longer what keeps it from running.
    w.clock.advance(Duration::from_secs(120));
    k.recorder
        .look(&w.report(vec![pager(Symptom::PluginHeld)]))
        .await
        .unwrap();
    assert!(stores.incidents().open().await.unwrap().is_empty());

    // HOSTRIX does nothing about either, whatever their fault allows for an
    // application: a person is told, once.
    for symptom in [Symptom::PluginDown, Symptom::PluginHeld] {
        let decided = w
            .healer
            .look(&w.report(vec![pager(symptom)]))
            .await
            .unwrap();
        assert_eq!(decided[0].0.actions, [], "{symptom:?}");
        assert!(
            matches!(decided[0].1, Decision::Person(_)),
            "{symptom:?}: {:?}",
            decided[0].1
        );
    }
    let said = w.alerts();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("plugin pager: a person must look at it"));
    assert!(stores.repairs().recent(5).await.unwrap().is_empty());
}

#[tokio::test]
async fn how_an_incident_ended_is_told_apart() {
    use hostrix_database::models::Trigger;
    let k = kept().await;
    let (w, stores) = (&k.w, &k.w.stores);
    k.goes_live(Trigger::Push).await;
    w.clock.advance(Duration::from_secs(600));
    let ended = |deploys: bool| {
        let k = &k;
        async move {
            let began = w.clock.now();
            k.recorder
                .look(&w.report(vec![k.down("none runs", Level::Critical, began)]))
                .await
                .unwrap();
            w.clock.advance(Duration::from_secs(10));
            if deploys {
                k.goes_live(Trigger::Rollback).await;
            }
            k.recorder.look(&w.report(vec![k.fine()])).await.unwrap();
            w.clock.advance(Duration::from_secs(3600));
            stores
                .incidents()
                .recent(None, false, 1)
                .await
                .unwrap()
                .remove(0)
        }
    };
    let alone = ended(false).await;
    assert_eq!(alone.how.as_deref(), Some(how::BY_ITSELF));
    let deployed = ended(true).await;
    assert_eq!(deployed.how.as_deref(), Some(how::DEPLOYMENT));
    assert_eq!(deployed.outcome.as_deref(), Some("v2 went live (rollback)"));

    // What nobody set up is not something that broke.
    let mut none = seen(Fault::Backup, Symptom::BackupNone, w.clock.now());
    none.subject = "backups".into();
    k.recorder.look(&w.report(vec![none])).await.unwrap();
    assert!(stores.incidents().open().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_crash_loop_ended_between_two_reports_is_kept() {
    use hostrix_contracts::model::{Artifact, ExecutionMode, InstanceSpec};
    use hostrix_database::models::Trigger;
    let k = kept().await;
    let (w, stores) = (&k.w, &k.w.stores);
    let release = k.goes_live(Trigger::Push).await;
    let spec = InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance: InstanceId::new(),
        app: k.app,
        release,
        artifact: Artifact {
            build: k.build,
            location: "/a".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("./server".into()),
        },
        port: 41000,
        env: Default::default(),
        limits: Default::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    };
    k.instances
        .start(&spec, &hostrix_contracts::ports::NullLogs)
        .await
        .unwrap();
    w.clock.advance(Duration::from_secs(300));
    k.recorder.crash_loop(k.app, spec.instance).await.unwrap();
    let open = stores.incidents().open().await.unwrap();
    assert_eq!((open.len(), open[0].symptom.as_str()), (1, "crash_loop"));
    // Taken back at once; the next report finds nothing wrong.
    w.clock.advance(Duration::from_secs(4));
    k.goes_live(Trigger::Rollback).await;
    k.recorder.look(&w.report(vec![k.fine()])).await.unwrap();
    let over = stores.incidents().get(open[0].id).await.unwrap();
    assert_eq!(over.how.as_deref(), Some(how::DEPLOYMENT));
    assert!(over.outcome.unwrap().contains("(rollback)"));
    // An instance nobody knows any more says nothing.
    k.recorder
        .crash_loop(k.app, InstanceId::new())
        .await
        .unwrap();
    assert!(stores.incidents().open().await.unwrap().is_empty());
}

mod advising;
