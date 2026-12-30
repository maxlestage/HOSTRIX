#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;

use async_trait::async_trait;
use hostrix_contracts::events::NoEvents;
use hostrix_contracts::execution::{Queue, Step, Trigger};
use hostrix_core::clock::ManualClock;
use hostrix_database::stores::NewApp;
use hostrix_database::{Database, DatabaseOptions, migrations};

use super::*;

/// A status and a body, or nobody there.
type Told = Result<(u16, String), ()>;

/// An application that answers what it is told to, and 200 after that.
#[derive(Default)]
struct Simulated {
    answers: Mutex<HashMap<String, VecDeque<Told>>>,
    calls: Mutex<Vec<(String, Execution)>>,
    now: Mutex<(usize, usize)>,
    /// Why each fails, whatever it answers.
    failed: Mutex<Option<String>>,
    /// Holds every call until it is told.
    held: Option<tokio::sync::Semaphore>,
}

impl Simulated {
    fn will(&self, path: &str, answers: &[Result<(u16, &str), ()>]) {
        let answers = answers.iter().map(|a| a.map(|(s, b)| (s, b.to_owned())));
        lock(&self.answers).insert(path.into(), answers.collect());
    }

    fn paths(&self) -> Vec<String> {
        lock(&self.calls).iter().map(|(p, _)| p.clone()).collect()
    }
}

#[async_trait]
impl Caller for Simulated {
    async fn call(&self, execution: &Execution) -> HostrixResult<Answer> {
        lock(&self.calls).push((execution.path.clone(), execution.clone()));
        {
            let mut now = lock(&self.now);
            now.0 += 1;
            now.1 = now.1.max(now.0);
        }
        if let Some(held) = &self.held {
            held.acquire().await.unwrap().forget();
        }
        tokio::task::yield_now().await;
        lock(&self.now).0 -= 1;
        let next = lock(&self.answers)
            .get_mut(&execution.path)
            .and_then(VecDeque::pop_front);
        match next {
            Some(Err(())) => Err(HostrixError::Unavailable("nobody there".into())),
            Some(Ok((status, body))) => Ok(Answer {
                status,
                body,
                cut: false,
                failed: lock(&self.failed).clone(),
            }),
            None => Ok(Answer {
                status: 200,
                body: format!("{{\"from\":\"{}\"}}", execution.path),
                cut: false,
                failed: lock(&self.failed).clone(),
            }),
        }
    }
}

struct World {
    _dir: tempfile::TempDir,
    clock: ManualClock,
    stores: Stores,
    caller: Arc<Simulated>,
    executions: Executions,
    app: AppId,
}

impl World {
    /// An application with `triggers` in production.
    async fn new(triggers: Triggers, caller: Simulated) -> World {
        let dir = tempfile::tempdir().unwrap();
        let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        o.sync = false;
        let db = Database::open(o).unwrap();
        migrations::migrate(&db).await.unwrap();
        let clock = ManualClock::default();
        let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
        let caller = Arc::new(caller);
        let app = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
        let executions =
            Executions::new(stores.clone(), Arc::new(NoEvents), Arc::clone(&caller) as _);
        let world = World {
            _dir: dir,
            clock,
            stores,
            caller,
            executions,
            app,
        };
        world.release(app, triggers).await;
        world
    }

    /// As if a release of `app` with `triggers` went in production.
    async fn release(&self, app: AppId, triggers: Triggers) {
        let production = self.stores.environments().production(app).await.unwrap();
        lock(&self.executions.0.known).insert(
            app,
            Known {
                release: ReleaseId::new(),
                since: self.stores.now(),
                triggers: Arc::new(triggers),
            },
        );
        let release = lock(&self.executions.0.known)[&app].release;
        self.stores
            .environments()
            .set_current_release(production.id, release)
            .await
            .unwrap();
    }

    /// Makes what is due, and what comes of it, now.
    async fn turn(&self) {
        loop {
            let started = self.executions.turn().await.unwrap();
            if started.is_empty() {
                return;
            }
            for one in started {
                let _ = one.await;
            }
        }
    }

    fn advance(&self, by: TimeDelta) {
        self.clock.advance(by.to_std().unwrap());
    }

    async fn state(&self, id: ExecutionId) -> (ExecutionState, i32) {
        let (e, _) = self.executions.get(self.app, id).await.unwrap();
        (e.state, e.attempts)
    }
}

fn queue(path: &str, concurrency: u16, attempts: u32) -> Queue {
    Queue {
        path: path.into(),
        concurrency: Some(concurrency),
        attempts: Some(attempts),
        timeout_secs: None,
        backoff_secs: None,
    }
}

fn trigger(event: Option<&str>, schedule: Option<&str>, path: &str) -> Trigger {
    Trigger {
        event: event.map(Into::into),
        schedule: schedule.map(Into::into),
        path: path.into(),
        command: None,
        attempts: None,
        timeout_secs: None,
        backoff_secs: None,
    }
}

fn step(name: &str, after: &[&str]) -> Step {
    Step {
        name: name.into(),
        path: format!("/{name}"),
        after: after.iter().map(|a| (*a).to_owned()).collect(),
        attempts: Some(2),
        timeout_secs: None,
        backoff_secs: None,
    }
}

fn payload(text: &str) -> Asked {
    Asked {
        payload: text.into(),
        ..Asked::default()
    }
}

#[tokio::test]
async fn a_message_is_tried_again_later_each_time() {
    let triggers = Triggers {
        queues: BTreeMap::from([("emails".into(), queue("/emails", 2, 3))]),
        ..Triggers::default()
    };
    let w = World::new(triggers, Simulated::default()).await;
    w.caller
        .will("/emails", &[Err(()), Ok((503, "later")), Ok((201, "sent"))]);
    let sent = w
        .executions
        .send(w.app, "emails", payload("hi"))
        .await
        .unwrap();
    w.turn().await;
    assert_eq!(w.state(sent.id).await, (ExecutionState::Waiting, 1));
    // Ten seconds, then twenty.
    w.advance(TimeDelta::seconds(9));
    w.turn().await;
    assert_eq!(w.state(sent.id).await.1, 1);
    w.advance(TimeDelta::seconds(1));
    w.turn().await;
    let (seen, _) = w.executions.get(w.app, sent.id).await.unwrap();
    assert_eq!(seen.error.as_deref(), Some("answered 503"));
    assert_eq!(seen.due_at - w.stores.now(), TimeDelta::seconds(20));
    w.advance(TimeDelta::seconds(20));
    w.turn().await;
    let (seen, _) = w.executions.get(w.app, sent.id).await.unwrap();
    assert_eq!(seen.state, ExecutionState::Succeeded);
    assert_eq!(
        (seen.status, seen.answer.as_deref()),
        (Some(201), Some("sent"))
    );
    assert_eq!(seen.error, None);
    // Unknown queues are said to be.
    let unknown = w.executions.send(w.app, "sms", payload("hi")).await;
    assert_eq!(unknown.unwrap_err().kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn what_would_fail_the_same_is_not_tried_again() {
    let w = World::new(Triggers::default(), Simulated::default()).await;
    w.caller.will(
        "/a",
        &[
            Ok((422, "no")),
            Ok((500, "")),
            Ok((500, "")),
            Ok((200, "ok")),
        ],
    );
    let tried = Attempts {
        attempts: 2,
        ..Attempts::default()
    };
    let asked = w
        .executions
        .ask(w.app, "/a", tried, payload("{}"))
        .await
        .unwrap();
    w.turn().await;
    assert_eq!(w.state(asked.id).await, (ExecutionState::Failed, 1));
    // By hand, with all its attempts again.
    w.executions.retry(w.app, asked.id).await.unwrap();
    w.turn().await;
    assert_eq!(w.state(asked.id).await, (ExecutionState::Waiting, 1));
    w.advance(TimeDelta::seconds(10));
    w.turn().await;
    assert_eq!(w.state(asked.id).await, (ExecutionState::Failed, 2));
    w.executions.retry(w.app, asked.id).await.unwrap();
    w.turn().await;
    assert_eq!(w.state(asked.id).await, (ExecutionState::Succeeded, 1));
    let done = w.executions.retry(w.app, asked.id).await.unwrap_err();
    assert_eq!(done.kind(), ErrorKind::Conflict);
}

#[tokio::test]
async fn a_queue_gives_a_few_at_a_time_and_holds_no_other() {
    let triggers = Triggers {
        queues: BTreeMap::from([
            ("slow".into(), queue("/slow", 2, 1)),
            ("other".into(), queue("/other", 1, 1)),
        ]),
        ..Triggers::default()
    };
    let caller = Simulated {
        held: Some(tokio::sync::Semaphore::new(0)),
        ..Simulated::default()
    };
    let w = World::new(triggers, caller).await;
    for i in 0..100 {
        let one = payload(&i.to_string());
        w.executions.send(w.app, "slow", one).await.unwrap();
    }
    w.executions
        .send(w.app, "other", payload("1"))
        .await
        .unwrap();
    let started = w.executions.turn().await.unwrap();
    assert_eq!(started.len(), 3);
    assert!(w.executions.turn().await.unwrap().is_empty());
    let held = w.caller.held.as_ref().unwrap();
    held.add_permits(200);
    for one in started {
        one.await.unwrap();
    }
    w.turn().await;
    assert_eq!(w.caller.paths().len(), 101);
    assert!(lock(&w.caller.now).1 <= 3);
    let done = w
        .stores
        .executions()
        .count(w.app, ExecutionState::Succeeded, None)
        .await
        .unwrap();
    assert_eq!(done, 101);
}

#[tokio::test]
async fn asked_twice_with_the_same_key_it_is_made_once() {
    let w = World::new(Triggers::default(), Simulated::default()).await;
    let keyed = || Asked {
        key: Some("order-1".into()),
        delay_secs: 30,
        ..Asked::default()
    };
    let tried = Attempts::default();
    let first = w.executions.ask(w.app, "/a", tried, keyed()).await.unwrap();
    let second = w.executions.ask(w.app, "/a", tried, keyed()).await.unwrap();
    assert_eq!(first.id, second.id);
    // Without a key, twice.
    w.executions
        .ask(w.app, "/b", tried, payload("1"))
        .await
        .unwrap();
    w.executions
        .ask(w.app, "/b", tried, payload("1"))
        .await
        .unwrap();
    w.turn().await;
    assert_eq!(w.caller.paths(), ["/b", "/b"]);
    w.advance(TimeDelta::seconds(30));
    w.turn().await;
    assert_eq!(w.caller.paths(), ["/b", "/b", "/a"]);
    let too_much = payload(&"x".repeat(MAX_BODY + 1));
    let refused = w.executions.ask(w.app, "/b", tried, too_much).await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::LimitExceeded);
}

#[tokio::test]
async fn a_workflow_gives_each_step_what_those_before_answered() {
    let order = Workflow {
        steps: vec![
            step("pay", &[]),
            step("ship", &["pay"]),
            step("tell", &["pay"]),
            step("close", &["ship", "tell"]),
        ],
    };
    let triggers = Triggers {
        workflows: BTreeMap::from([("order".into(), order)]),
        ..Triggers::default()
    };
    let w = World::new(triggers, Simulated::default()).await;
    let run = w
        .executions
        .start(w.app, "order", payload("{\"id\":7}"))
        .await
        .unwrap();
    // What is deployed meanwhile changes nothing to it.
    w.release(w.app, Triggers::default()).await;
    w.turn().await;
    let (seen, steps) = w.executions.get(w.app, run.id).await.unwrap();
    assert_eq!(seen.state, ExecutionState::Succeeded);
    assert_eq!(steps.len(), 4);
    let paths = w.caller.paths();
    assert_eq!((paths[0].as_str(), paths[3].as_str()), ("/pay", "/close"));
    let closing: Value = serde_json::from_str(&lock(&w.caller.calls)[3].1.payload).unwrap();
    assert_eq!(closing["input"]["id"], 7);
    assert_eq!(closing["results"]["ship"]["from"], "/ship");
    assert_eq!(closing["results"].as_object().unwrap().len(), 2);
    // The steps are seen with their run, not beside it.
    let listed = w
        .executions
        .list(
            w.app,
            &Which {
                limit: 10,
                ..Which::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
}

#[tokio::test]
async fn a_step_that_fails_fails_the_run_which_goes_on_from_there() {
    let order = Workflow {
        steps: vec![step("pay", &[]), step("ship", &["pay"])],
    };
    let triggers = Triggers {
        workflows: BTreeMap::from([("order".into(), order)]),
        ..Triggers::default()
    };
    let w = World::new(triggers, Simulated::default()).await;
    w.caller.will("/ship", &[Ok((400, "no address"))]);
    let run = w
        .executions
        .start(w.app, "order", payload(""))
        .await
        .unwrap();
    w.turn().await;
    let (seen, _) = w.executions.get(w.app, run.id).await.unwrap();
    assert_eq!(seen.state, ExecutionState::Failed);
    assert_eq!(
        seen.error.as_deref(),
        Some("the step ship failed: answered 400")
    );
    w.executions.retry(w.app, run.id).await.unwrap();
    w.turn().await;
    assert_eq!(w.state(run.id).await, (ExecutionState::Succeeded, 2));
    // What succeeded is not done again.
    assert_eq!(w.caller.paths(), ["/pay", "/ship", "/ship"]);
}

#[tokio::test]
async fn one_cancelled_is_stopped_and_one_cut_short_made_again() {
    let caller = Simulated {
        held: Some(tokio::sync::Semaphore::new(0)),
        ..Simulated::default()
    };
    let w = World::new(Triggers::default(), caller).await;
    let tried = Attempts::default();
    let one = w
        .executions
        .ask(w.app, "/a", tried, payload(""))
        .await
        .unwrap();
    let started = w.executions.turn().await.unwrap();
    tokio::task::yield_now().await;
    w.executions.cancel(w.app, one.id).await.unwrap();
    for task in started {
        assert!(task.await.unwrap_err().is_cancelled());
    }
    assert_eq!(w.state(one.id).await.0, ExecutionState::Cancelled);
    assert!(lock(&w.executions.0.lanes).is_empty());
    assert!(w.executions.cancel(w.app, one.id).await.is_err());

    // HOSTRIX stopped in the middle of the next one.
    let two = w
        .executions
        .ask(w.app, "/b", tried, payload(""))
        .await
        .unwrap();
    for task in w.executions.turn().await.unwrap() {
        task.abort();
        let _ = task.await;
    }
    assert_eq!(w.state(two.id).await, (ExecutionState::Running, 1));
    assert_eq!(w.executions.resume().await.unwrap(), 1);
    w.caller.held.as_ref().unwrap().add_permits(10);
    w.turn().await;
    assert_eq!(w.state(two.id).await, (ExecutionState::Succeeded, 1));
}

#[tokio::test]
async fn hours_call_once_each_even_late() {
    let triggers = Triggers {
        triggers: vec![trigger(None, Some("*/10 * * * *"), "/clean")],
        ..Triggers::default()
    };
    let w = World::new(triggers, Simulated::default()).await;
    let next = w.executions.hours().await.unwrap().unwrap();
    assert!(next > w.stores.now());
    w.turn().await;
    assert!(
        w.caller.paths().is_empty(),
        "nothing from before its release"
    );
    w.advance(next - w.stores.now());
    w.executions.hours().await.unwrap();
    w.executions.hours().await.unwrap();
    w.turn().await;
    assert_eq!(w.caller.paths(), ["/clean"]);
    // Three missed: made up for once. Another HOSTRIX, the same database:
    // the hours already called are not called again.
    w.advance(TimeDelta::minutes(35));
    w.executions.hours().await.unwrap();
    *lock(&w.executions.0.looked) = w.stores.now() - LATE;
    w.executions.hours().await.unwrap();
    w.turn().await;
    assert_eq!(w.caller.paths().len(), 2);
}

#[tokio::test]
async fn an_hour_runs_a_command_once() {
    let mut nightly = trigger(None, Some("*/10 * * * *"), "");
    nightly.command = Some("python manage.py clean".into());
    let triggers = Triggers {
        triggers: vec![nightly],
        ..Triggers::default()
    };
    assert_eq!(triggers.problems(), Vec::<String>::new());
    let caller = Simulated::default();
    let named = "$ python manage.py clean";
    caller.will(named, &[Err(()), Ok((200, "v1: done"))]);
    let w = World::new(triggers, caller).await;
    let next = w.executions.hours().await.unwrap().unwrap();
    w.advance(next - w.stores.now());
    w.executions.hours().await.unwrap();
    w.turn().await;
    let made = lock(&w.caller.calls)[0].1.clone();
    assert_eq!((made.max_attempts, made.timeout_secs), (1, 900));
    // It failed: it is not run again by itself, but at its next hour.
    w.advance(TimeDelta::minutes(5));
    w.turn().await;
    assert_eq!(w.caller.paths().len(), 1);
    // Cut short by a stop of HOSTRIX, no more: what it did is not known.
    let mut cut = w.stores.executions().get(w.app, made.id).await.unwrap();
    let was = cut.state;
    cut.state = ExecutionState::Running;
    assert!(w.stores.executions().change(&cut, was).await.unwrap());
    assert_eq!(w.executions.resume().await.unwrap(), 0);
    w.turn().await;
    let seen = w.stores.executions().get(w.app, made.id).await.unwrap();
    assert_eq!(seen.state, ExecutionState::Failed);
    assert!(seen.error.unwrap().contains("stopped"));
    assert_eq!(w.caller.paths().len(), 1);
}

#[tokio::test]
async fn a_command_asked_for_runs_once_and_says_what_it_wrote() {
    let w = World::new(Triggers::default(), Simulated::default()).await;
    let once = Attempts::of_command(None, None, None);
    let run = async |command: &str, asked: Asked| {
        let done = w.executions.run_once(w.app, command, once, asked).await;
        done.map_err(|error| error.to_string())
    };
    let one = run("rake db:seed", Asked::default()).await.unwrap();
    assert_eq!(
        (one.source, one.name.as_str(), one.path.as_str()),
        (Source::Asked, "rake db:seed", "$ rake db:seed")
    );
    assert_eq!((one.max_attempts, one.timeout_secs), (1, 900));
    *lock(&w.caller.failed) = Some("it ended with an error".into());
    w.turn().await;
    let seen = w.stores.executions().get(w.app, one.id).await.unwrap();
    assert_eq!((seen.state, seen.status), (ExecutionState::Failed, None));
    assert_eq!(seen.error.as_deref(), Some("it ended with an error"));
    assert!(seen.answer.unwrap().contains("rake"), "what it wrote stays");
    // It is not run again by itself.
    w.advance(TimeDelta::minutes(5));
    w.turn().await;
    assert_eq!(w.caller.paths().len(), 1);
    // What is not a command, or would be lost.
    assert!(run("  ", Asked::default()).await.is_err());
    assert!(run("a\nb", Asked::default()).await.is_err());
    let with = Asked {
        payload: "1".into(),
        ..Asked::default()
    };
    assert!(run("true", with).await.unwrap_err().contains("nothing"));
}

#[tokio::test]
async fn events_reach_who_asks_for_them() {
    let on = |event: &str, path: &str| Triggers {
        triggers: vec![trigger(Some(event), None, path)],
        ..Triggers::default()
    };
    let w = World::new(on("deployment_succeeded", "/warm"), Simulated::default()).await;
    let clock = w.clock.clone();
    let event = Event::new(
        &clock,
        Some(w.app),
        EventKind::DeploymentSucceeded {
            deployment: DeploymentId::new(),
            release: ReleaseId::new(),
        },
    );
    assert_eq!(w.executions.event(&event).await.unwrap().len(), 1);
    // The same event, seen twice.
    w.executions.event(&event).await.unwrap();
    w.turn().await;
    assert_eq!(w.caller.paths(), ["/warm"]);
    assert_eq!(lock(&w.caller.calls)[0].1.name, "deployment_succeeded");

    // Those of applications go to the project, and no further.
    let organizations = w.stores.organizations();
    let acme = organizations.create("acme", "Acme", None).await.unwrap();
    let project = organizations
        .create_project(acme.id, "web", None)
        .await
        .unwrap();
    for (name, inside) in [("mail", true), ("else", false)] {
        let app = w.stores.apps().create(NewApp::new(name)).await.unwrap().id;
        w.release(app, on("order.paid", &format!("/{name}"))).await;
        if inside {
            organizations.put(app, Some(project.id)).await.unwrap();
        }
    }
    organizations.put(w.app, Some(project.id)).await.unwrap();
    let told = w
        .executions
        .emit(w.app, "order.paid", payload("{}"))
        .await
        .unwrap();
    assert_eq!(
        told.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        ["/mail"]
    );
    assert!(
        w.executions
            .emit(w.app, "alert", payload("{}"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn what_ended_long_ago_is_forgotten() {
    let w = World::new(Triggers::default(), Simulated::default()).await;
    let tried = Attempts::default();
    w.executions
        .ask(w.app, "/a", tried, payload(""))
        .await
        .unwrap();
    w.turn().await;
    let late = Asked {
        delay_secs: MAX_DELAY_SECS,
        ..Asked::default()
    };
    w.executions.ask(w.app, "/b", tried, late).await.unwrap();
    w.advance(TimeDelta::days(KEPT_DAYS + 1));
    assert_eq!(w.executions.prune().await.unwrap(), 1);
    let left = w
        .executions
        .list(
            w.app,
            &Which {
                limit: 10,
                ..Which::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].state, ExecutionState::Waiting);
}

#[tokio::test]
async fn it_runs_by_itself_and_calls_over_http() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    struct Here(u16);
    #[async_trait]
    impl Places for Here {
        fn port(&self, _app: AppId) -> Option<u16> {
            Some(self.0)
        }
        async fn token(&self, _app: AppId) -> HostrixResult<Option<Secret<String>>> {
            Ok(Some(Secret::new("between-us".into())))
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut got = String::new();
        while !got.ends_with("hello") {
            let mut buffer = [0; 1024];
            let n = stream.read(&mut buffer).await.unwrap();
            got.push_str(std::str::from_utf8(&buffer[..n]).unwrap());
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\ndone")
            .await
            .unwrap();
        tx.send(got).unwrap();
    });
    let w = World::new(Triggers::default(), Simulated::default()).await;
    let executions = Executions::new(
        w.stores.clone(),
        Arc::new(NoEvents),
        Arc::new(Http::new(Here(port)).unwrap()),
    );
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(executions.clone().run(EventBus::new(16, 16), stopped));
    let asked = executions
        .ask(w.app, "/hi?x=1", Attempts::default(), payload("hello"))
        .await
        .unwrap();
    let got = rx.await.unwrap();
    assert!(got.starts_with("POST /hi?x=1 HTTP/1.1"), "{got}");
    assert!(got.contains(&format!("x-hostrix-execution: {}", asked.id)));
    assert!(got.contains("x-hostrix-attempt: 1"));
    assert!(got.contains("x-hostrix-source: asked"));
    assert!(got.contains("x-hostrix-token: between-us"));
    for _ in 0..200 {
        if w.state(asked.id).await.0 == ExecutionState::Succeeded {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(w.state(asked.id).await.0, ExecutionState::Succeeded);
    stop.send(true).unwrap();
    running.await.unwrap();
}
