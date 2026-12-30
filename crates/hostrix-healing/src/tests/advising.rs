//! What is recommended, answered, applied and judged.

use hostrix_contracts::cloud::{NewResource, Operation, ResourceKind, ResourceStore as _};
use hostrix_contracts::model::Spread;
use hostrix_contracts::usage::{Cost, Costing, Quantities, Spent, day_of};
use hostrix_database::models::{IncidentRecord, InstancePeak, RecommendationRecord};
use hostrix_nodes::placement::{Candidate, Request};
use hostrix_nodes::simulate::{Added, Running, Scenario};

use super::*;
use crate::advisor::{Order, misplaced, result, stage};
use crate::foresight::pattern;

const MIB: i64 = 1 << 20;

struct Machine;

impl hostrix_metrics::Probe for Machine {
    fn host(&mut self, _: &std::path::Path) -> hostrix_metrics::HostSample {
        hostrix_metrics::HostSample {
            at: Utc::now(),
            cpu_percent: 50.0,
            load: [0.0; 3],
            memory_used: 0,
            memory_total: 1024 << 20,
            swap_used: 0,
            swap_total: 0,
            disk_used: 0,
            disk_total: 0,
            net_rx_per_sec: 0,
            net_tx_per_sec: 0,
        }
    }

    fn processes(
        &mut self,
        _: &[u32],
    ) -> std::collections::HashMap<u32, hostrix_metrics::ProcessUse> {
        std::collections::HashMap::new()
    }
}

/// A thousandth of a CPU for an hour is a millionth, a MiB too, and what
/// was spent is what is said.
#[derive(Default)]
struct Till {
    spent: Mutex<Vec<Spent>>,
    fails: Mutex<bool>,
}

#[async_trait::async_trait]
impl Costing for Till {
    async fn price(&self, _: &str, much: Quantities) -> HostrixResult<Option<Cost>> {
        let secs = much.cpu_milli_secs + much.memory_mib_secs + much.disk_mib_secs;
        Ok(Some(Cost {
            amount: secs / 3600,
            currency: "EUR".into(),
        }))
    }

    async fn spent(&self, from: DateTime<Utc>) -> HostrixResult<Vec<Spent>> {
        if *self.fails.lock().unwrap() {
            return Err(HostrixError::Unavailable("not now".into()));
        }
        let all = self.spent.lock().unwrap().clone();
        Ok(all.into_iter().filter(|one| one.day >= from).collect())
    }
}

struct Advised {
    k: Kept,
    advisor: Advisor,
    till: Arc<Till>,
    who: UserId,
}

impl Advised {
    /// `instances` of so much each run in production.
    async fn given(&self, instances: u16, memory: u32, cpu: u32) {
        let stores = &self.k.w.stores;
        let mut config = config_of(self.k.build);
        config["instances"] = instances.into();
        config["limits"]["memory_mib"] = memory.into();
        config["limits"]["cpu_millis"] = cpu.into();
        let release = stores.releases();
        let release = release.create(self.k.production, self.k.build, &config);
        let release = release.await.unwrap().id;
        let environments = stores.environments();
        let live = environments.set_current_release(self.k.production, release);
        live.await.unwrap();
    }

    /// Each hour of the last `days` whole days, and of today, measured:
    /// `memory` says the highest of a day, from how many days ago it is.
    async fn measured(&self, days: i64, memory: impl Fn(i64) -> i64) {
        let now = self.k.w.clock.now();
        let from = day_of(now) - chrono::Duration::days(days);
        let mut hour = from;
        while hour <= now {
            let ago = (day_of(now) - day_of(hour)).num_days();
            self.hour(hour, memory(ago)).await;
            hour += chrono::Duration::hours(4);
        }
    }

    async fn hour(&self, hour: DateTime<Utc>, memory: i64) {
        let peak = InstancePeak {
            samples: 4,
            instance_samples: 4,
            instances_max: 1,
            cpu_milli_sum: 4 * 40,
            cpu_milli_peak: 100,
            memory_sum: 4 * memory / 2 * MIB,
            memory_peak: memory * MIB,
            ..InstancePeak::nothing(self.k.app, self.k.production, hour)
        };
        self.k.w.stores.peaks().add(&peak).await.unwrap();
    }

    async fn open(&self) -> Vec<RecommendationRecord> {
        let store = self.k.w.stores.recommendations();
        store.in_states(&[stage::OPEN]).await.unwrap()
    }

    async fn get(&self, id: i64) -> RecommendationRecord {
        self.k.w.stores.recommendations().get(id).await.unwrap()
    }

    async fn yes(&self, one: &RecommendationRecord) -> HostrixResult<RecommendationRecord> {
        let answer = self
            .advisor
            .answer(one.id, self.who, true, &one.conditions, None);
        answer.await
    }

    fn asked(&self) -> Vec<EventKind> {
        let (all, _) = self.k.w.bus.replay_and_subscribe(Filter::default());
        let all = all.into_iter().map(|event| event.kind.clone());
        all.filter(|kind| {
            matches!(
                kind,
                EventKind::ScaleRequested { .. } | EventKind::RestartRequested { .. }
            )
        })
        .collect()
    }

    fn passes(&self, hours: u64) {
        self.k.w.clock.advance(Duration::from_secs(hours * 3600));
    }
}

async fn advised() -> Advised {
    let k = kept().await;
    // On a day of its own, at noon: the days are whole.
    let at = k.w.clock.now();
    let noon = day_of(at) + chrono::Duration::hours(36);
    k.w.clock.advance((noon - at).to_std().unwrap());
    let stores = k.w.stores.clone();
    let metrics = hostrix_metrics::Metrics::new(
        Box::new(Machine),
        k.instances.clone(),
        None,
        None,
        k.w._dir.path(),
    );
    let metrics = metrics.with_history(stores.clone(), 100_000);
    metrics.sample().await;
    let till = Arc::new(Till::default());
    let role = hostrix_database::models::Role::Owner;
    let who = stores.users();
    let hash = "$argon2id$v=19$m=8,t=1,p=1$c2FsdA$aGFzaA".to_owned();
    let who = who.create("ana@example.com", "Ana", role, hash);
    let who = who.await.unwrap().id;
    Advised {
        advisor: Advisor {
            stores,
            metrics: Some(Arc::new(metrics)),
            instances: Some(k.instances.clone()),
            nodes: None,
            costs: till.clone(),
            events: k.w.bus.clone(),
            valid: chrono::Duration::days(7),
            deciding: tokio::sync::Mutex::default(),
        },
        till,
        who,
        k,
    }
}

#[tokio::test]
async fn what_is_given_too_much_is_said_approved_followed_and_judged() {
    let a = advised().await;
    a.given(1, 1024, 1000).await;
    a.measured(7, |_| 100).await;
    assert_eq!(a.advisor.look().await.unwrap(), 1);
    let one = a.open().await.remove(0);
    assert_eq!(
        (one.kind.as_str(), one.risk.as_str()),
        ("oversized", "interrupts")
    );
    assert_eq!(one.subject, "shop, production");
    assert!(one.rollback.contains("1024 MiB"), "{}", one.rollback);
    // It pays for what it takes: nothing changes, and it is said so.
    assert_eq!((one.cost, one.currency.as_deref()), (Some(0), Some("EUR")));
    assert!(one.evidence.contains("pays for what it takes"));
    assert!(one.expires_at > one.created_at);

    // Looked at again: the same one, not another.
    assert_eq!(a.advisor.look().await.unwrap(), 1);
    assert_eq!(a.open().await, std::slice::from_ref(&one));

    // Another than the one read is not applied.
    let other = a
        .advisor
        .answer(one.id, a.who, true, "something else", None);
    assert!(matches!(other.await, Err(HostrixError::Conflict(_))));
    assert!(a.asked().is_empty());

    let applying = a.yes(&one).await.unwrap();
    assert_eq!(applying.state, stage::APPLYING);
    let asked = a.asked();
    let EventKind::ScaleRequested {
        instances,
        memory_mib,
        cpu_millis,
        ..
    } = &asked[0]
    else {
        panic!("{asked:?}");
    };
    assert_eq!(
        (*instances, *memory_mib, *cpu_millis),
        (None, Some(144), Some(150))
    );
    // Once is enough.
    assert!(matches!(a.yes(&one).await, Err(HostrixError::Conflict(_))));
    a.advisor.look().await.unwrap();
    assert_eq!((a.asked().len(), a.open().await.len()), (1, 0));

    a.advisor.follow().await.unwrap();
    assert_eq!(a.get(one.id).await.state, stage::APPLYING, "not there yet");
    a.given(1, 144, 150).await;
    a.advisor.follow().await.unwrap();
    assert_eq!(a.get(one.id).await.state, stage::DONE);

    // A day later, it held.
    for _ in 0..30 {
        a.passes(1);
        a.hour(hostrix_metrics::usage::hour_of(a.k.w.clock.now()), 100)
            .await;
    }
    a.advisor.look().await.unwrap();
    let judged = a.get(one.id).await;
    assert_eq!(judged.result.as_deref(), Some(result::HELD), "{judged:?}");
    assert_eq!(judged.decided_by, Some(a.who));
}

#[tokio::test]
async fn what_did_not_hold_makes_the_next_one_less_sure() {
    let a = advised().await;
    a.given(1, 1024, 150).await;
    a.measured(7, |_| 100).await;
    a.advisor.look().await.unwrap();
    let one = a.open().await.remove(0);
    a.yes(&one).await.unwrap();
    a.given(1, 144, 150).await;
    a.advisor.follow().await.unwrap();
    // It is stopped for lack of memory: given back what it had, by hand.
    a.passes(2);
    let down = IncidentRecord {
        fault: "memory".into(),
        ..incident(&a, a.k.w.clock.now())
    };
    a.k.w.stores.incidents().create(down).await.unwrap();
    a.passes(26);
    a.given(1, 1024, 150).await;
    a.advisor.look().await.unwrap();
    let judged = a.get(one.id).await;
    assert_eq!(judged.result.as_deref(), Some(result::NOT_HELD));
    assert!(judged.result_note.unwrap().contains("memory went wrong"));

    a.advisor.look().await.unwrap();
    let next = a.open().await.remove(0);
    assert_eq!(next.kind, "oversized");
    assert!(next.confidence <= one.confidence - 20);
    assert!(next.evidence.contains("the last time, it did not hold"));
}

#[tokio::test]
async fn what_changed_since_it_was_read_is_not_applied() {
    let a = advised().await;
    a.given(1, 1024, 150).await;
    a.measured(7, |_| 100).await;
    a.advisor.look().await.unwrap();
    let one = a.open().await.remove(0);
    // It took more a moment ago; nobody looked since.
    a.hour(a.k.w.clock.now() - chrono::Duration::hours(1), 400)
        .await;
    let refused = a.yes(&one).await.unwrap_err();
    assert!(refused.to_string().contains("read it again"), "{refused}");
    let now = a.open().await.remove(0);
    assert_eq!(now.id, one.id);
    assert_ne!(now.conditions, one.conditions, "the one to read now");
    // Then it fits: it no longer holds.
    a.given(1, 528, 150).await;
    let gone = a.yes(&now).await.unwrap_err();
    assert!(gone.to_string().contains("no longer holds"), "{gone}");
    assert_eq!(a.get(one.id).await.state, stage::OBSOLETE);
    assert!(a.asked().is_empty());

    // Nobody answers: no is the answer, and it is asked again after.
    a.given(1, 2048, 150).await;
    a.advisor.look().await.unwrap();
    let late = a.open().await.remove(0);
    a.passes(7 * 24);
    a.measured(7, |_| 100).await;
    assert!(a.yes(&late).await.is_err());
    assert_eq!(a.get(late.id).await.state, stage::EXPIRED);
}

#[tokio::test]
async fn a_refusal_is_kept_to_until_something_changes() {
    let a = advised().await;
    a.given(1, 1024, 150).await;
    a.measured(7, |_| 100).await;
    a.advisor.look().await.unwrap();
    let one = a.open().await.remove(0);
    let no = a
        .advisor
        .answer(one.id, a.who, false, "", Some("for the sales".into()));
    assert_eq!(no.await.unwrap().note.as_deref(), Some("for the sales"));
    a.advisor.look().await.unwrap();
    assert!(a.open().await.is_empty(), "said once");
    // Something else is another question.
    a.given(1, 2048, 150).await;
    a.advisor.look().await.unwrap();
    assert_eq!(a.open().await.len(), 1);
}

#[tokio::test]
async fn what_is_not_in_place_an_hour_later_failed() {
    let a = advised().await;
    a.given(1, 1024, 150).await;
    a.measured(7, |_| 100).await;
    a.advisor.look().await.unwrap();
    let one = a.open().await.remove(0);
    a.yes(&one).await.unwrap();
    a.passes(2);
    a.advisor.follow().await.unwrap();
    let failed = a.get(one.id).await;
    assert_eq!(failed.state, stage::FAILED);
    assert_eq!(a.asked().len(), 1, "never asked twice");
    // It still holds: a person is asked again.
    a.advisor.look().await.unwrap();
    assert_eq!(a.open().await.len(), 1);
}

#[tokio::test]
async fn what_will_lack_is_said_before_it_does() {
    let a = advised().await;
    a.given(1, 400, 150).await;
    // Ten more MiB a day, 330 yesterday.
    a.measured(20, |ago| 340 - ago * 10).await;
    a.advisor.look().await.unwrap();
    let all = a.open().await;
    let one = all.iter().find(|one| one.kind == "growth").unwrap();
    assert_eq!(one.risk, "safe");
    let order: Order = serde_json::from_str(&one.action).unwrap();
    // 330 + 30 days of 10, and the margin.
    let wanted = Order::Scale {
        instances: None,
        memory_mib: Some(832),
        cpu_millis: None,
    };
    assert_eq!(order, wanted);
    assert!(one.evidence.contains("in 7 day(s)"), "{}", one.evidence);
    assert_eq!(one.cost, Some((832 - 400) * 730), "all it may take more");

    let environment =
        a.k.w
            .stores
            .environments()
            .get(a.k.production)
            .await
            .unwrap();
    let outlook = a.advisor.outlook(&environment).await.unwrap();
    let memory = &outlook[0];
    assert!(memory.grows && memory.days.len() == 20, "today is not over");
    assert_eq!(memory.in_30_days, Some(630));
    let today = day_of(a.k.w.clock.now());
    assert_eq!(
        memory.reaches_limit_on,
        Some(today + chrono::Duration::days(6))
    );
    assert!(!outlook[1].grows && outlook[1].reaches_limit_on.is_none());

    // The server has 1024 MiB: two such instances fill it within a month.
    a.given(2, 400, 150).await;
    a.advisor.look().await.unwrap();
    let all = a.open().await;
    let full = all.iter().find(|one| one.kind == "capacity").unwrap();
    assert!(
        full.evidence.contains("660 MiB at their highest, of 1024"),
        "{}",
        full.evidence
    );
}

#[tokio::test]
async fn what_grows_is_not_lowered() {
    let a = advised().await;
    a.given(1, 400, 150).await;
    a.measured(20, |ago| 220 - ago * 10).await;
    a.advisor.look().await.unwrap();
    assert!(a.open().await.is_empty(), "{:?}", a.open().await);
}

fn incident(a: &Advised, at: DateTime<Utc>) -> IncidentRecord {
    IncidentRecord {
        id: 0,
        subject: "app shop".into(),
        app: Some(a.k.app),
        node: "this server".into(),
        fault: "process".into(),
        symptom: "stopped".into(),
        level: "critical".into(),
        message: "none runs".into(),
        confidence: 90,
        suggested: "[]".into(),
        timeline: "[]".into(),
        metrics: "{}".into(),
        logs: "[]".into(),
        times: 1,
        started_at: at,
        ended_at: Some(at + chrono::Duration::minutes(5)),
        how: Some("repair".into()),
        outcome: None,
    }
}

#[tokio::test]
async fn what_comes_back_is_told_with_what_it_has_in_common() {
    let a = advised().await;
    let now = a.k.w.clock.now();
    let midnight = day_of(now);
    let at = |days: i64, minutes: i64| {
        incident(
            &a,
            midnight - chrono::Duration::days(days) + chrono::Duration::minutes(minutes),
        )
    };
    // Around midnight, on both sides of it.
    let nights = [at(3, -20), at(2, 10), at(1, 5)];
    let seen = |all: &[IncidentRecord], releases: &[DateTime<Utc>]| {
        pattern(&all.iter().collect::<Vec<_>>(), releases)
    };
    let found = seen(&nights, &[]).unwrap();
    assert_eq!((found.times, found.repaired), (3, 3));
    assert_eq!(found.around, Some(5), "in the middle of them");
    let scattered = [at(3, 100), at(2, 700), at(1, 1200)];
    assert_eq!(seen(&scattered, &[]).unwrap().around, None);
    let released: Vec<_> = scattered
        .iter()
        .map(|one| one.started_at - chrono::Duration::minutes(10))
        .collect();
    assert_eq!(seen(&scattered, &released).unwrap().after_releases, 3);
    assert_eq!(seen(&nights[..2], &[]), None);
    let often = IncidentRecord {
        times: 3,
        ..at(1, 0)
    };
    assert_eq!(seen(&[often], &[]).unwrap().times, 3, "one that came back");

    for one in nights {
        a.k.w.stores.incidents().create(one).await.unwrap();
    }
    a.advisor.look().await.unwrap();
    let one = a.open().await.remove(0);
    assert_eq!((one.kind.as_str(), one.app), ("recurring", Some(a.k.app)));
    assert!(
        one.cause.contains("always at the same time"),
        "{}",
        one.cause
    );
    assert!(one.evidence.contains("00:05 UTC"), "{}", one.evidence);
    // A person takes it up: nothing is done for them, and it is not said
    // again until it is known whether it came back.
    let done = a.yes(&one).await.unwrap();
    assert_eq!((done.state.as_str(), a.asked().len()), (stage::DONE, 0));
    a.advisor.look().await.unwrap();
    assert!(a.open().await.is_empty());
    a.passes(8 * 24);
    a.advisor.look().await.unwrap();
    assert_eq!(a.get(one.id).await.result.as_deref(), Some(result::HELD));
}

#[tokio::test]
async fn a_day_that_costs_far_more_is_told_once_a_step() {
    let a = advised().await;
    let today = day_of(a.k.w.clock.now());
    let day = |ago: i64, traffic: i64| Spent {
        resource: a.k.app.to_string(),
        kind: "application".into(),
        name: "shop".into(),
        organization: None,
        project: None,
        day: today - chrono::Duration::days(ago),
        parts: vec![("cpu", 900_000), ("traffic", traffic)],
        currency: "EUR".into(),
    };
    let set = |yesterday: i64| {
        let mut days: Vec<Spent> = (2..=12).map(|ago| day(ago, 100_000)).collect();
        days.push(day(1, yesterday));
        // Today is not over: it says nothing.
        days.push(day(0, 90_000_000));
        *a.till.spent.lock().unwrap() = days;
    };
    set(300_000);
    a.advisor.look().await.unwrap();
    assert!(a.open().await.is_empty(), "a little more is nothing");
    set(1_500_000);
    a.advisor.look().await.unwrap();
    let one = a.open().await.remove(0);
    assert_eq!((one.kind.as_str(), one.app), ("cost", Some(a.k.app)));
    assert!(
        one.cause.contains("2.40 EUR") && one.cause.contains("1.00 EUR a day"),
        "{}",
        one.cause
    );
    assert!(one.cause.ends_with("mostly for traffic"));
    assert_eq!(one.cost, Some(1_400_000 * 30));
    let no = a.advisor.answer(one.id, a.who, false, "", None);
    no.await.unwrap();
    set(1_800_000);
    a.advisor.look().await.unwrap();
    assert!(a.open().await.is_empty(), "it was refused");
    set(6_000_000);
    a.advisor.look().await.unwrap();
    let more = a.open().await.remove(0);
    assert_ne!(more.id, one.id);

    // What cannot be looked at is left as it was.
    *a.till.fails.lock().unwrap() = true;
    a.advisor.look().await.unwrap();
    assert_eq!(a.open().await.len(), 1);
    *a.till.fails.lock().unwrap() = false;
    set(100_000);
    a.advisor.look().await.unwrap();
    assert!(a.open().await.is_empty(), "over by itself");
}

#[tokio::test]
async fn a_disk_nobody_has_is_told_after_two_weeks() {
    use hostrix_contracts::cloud::{Capacity, VolumeSpec};
    let a = advised().await;
    let stores = &a.k.w.stores;
    let disk = NewResource::new(ResourceKind::Volume, "old").taking(Capacity {
        disk_mib: 1000,
        ..Capacity::default()
    });
    let disk = disk.spec(&VolumeSpec::default()).unwrap();
    let store = stores.resources();
    store.apply(&Operation::create("a", disk)).await.unwrap();
    a.passes(13 * 24);
    a.advisor.look().await.unwrap();
    assert!(a.open().await.is_empty());
    a.passes(2 * 24);
    a.advisor.look().await.unwrap();
    let one = a.open().await.remove(0);
    assert_eq!(
        (one.kind.as_str(), one.subject.as_str()),
        ("unused", "volume old")
    );
    assert_eq!(one.cost, Some(-1000 * 730), "what is no longer paid");
}

#[tokio::test]
async fn what_it_would_cost_is_known_before() {
    let a = advised().await;
    let stores = &a.k.w.stores;
    let shop = stores.apps().get(a.k.app).await.unwrap();
    let production = async || stores.environments().get(a.k.production).await.unwrap();
    let estimate = async |instances, memory, cpu| {
        let environment = production().await;
        let made = a
            .advisor
            .estimate(&shop, &environment, instances, memory, cpu);
        made.await.unwrap()
    };
    // Nothing runs: only the most it can cost is known.
    let made = estimate(Some(2), Some(100), Some(200));
    let first = made.await;
    assert_eq!(
        (first.given, first.now, first.measured),
        (None, None, false)
    );
    assert_eq!(first.then.usual, None);
    assert_eq!(first.then.most, Some(2 * 300 * 730));
    assert!(first.room.unwrap().fits);

    a.given(1, 200, 100).await;
    a.measured(7, |_| 100).await;
    let made = estimate(Some(3), None, None);
    let more = made.await;
    // 40 thousandths and 50 MiB on average: the same work for three, and
    // three times the memory.
    assert_eq!(more.now.unwrap().usual, Some((40 + 50) * 730));
    assert_eq!(more.then.usual, Some((40 + 150) * 730));
    assert_eq!(more.then.most, Some(3 * 300 * 730));
    // More than there is.
    let made = estimate(Some(9), None, None);
    let room = made.await.room.unwrap();
    assert!(
        !room.fits && room.refused[1].contains("MiB of memory left"),
        "{room:?}"
    );

    // Another server in place of this one takes what it can.
    let scenario = Scenario {
        lose: vec!["this-server".into()],
        add: vec![Added {
            count: 1,
            memory_mib: 4096,
            cpu_millis: 4000,
            labels: std::collections::BTreeMap::new(),
        }],
        place: None,
    };
    let after = a.advisor.simulate(&scenario).await.unwrap();
    assert_eq!(
        (after.moved.len(), after.left.len()),
        (0, 1),
        "no instance alive"
    );
    let nowhere = Scenario {
        lose: vec!["n9".into()],
        ..Scenario::default()
    };
    let error = a.advisor.simulate(&nowhere).await.unwrap_err();
    assert!(error.to_string().contains("n9 is not a node"), "{error}");
}

#[test]
fn instances_in_one_place_are_spread_when_there_is_another() {
    use std::collections::BTreeMap;
    let node = |name: &str, zone: &str, memory_mib: u64| Candidate {
        name: name.into(),
        state: "online".into(),
        held: None,
        labels: BTreeMap::from([
            ("region".to_owned(), "eu".to_owned()),
            ("zone".to_owned(), zone.to_owned()),
        ]),
        country: None,
        capacity: hostrix_agent_protocol::Capacity {
            cpu_millis: 4000,
            memory_mib,
            disk_mib: 0,
            ports: 10,
        },
    };
    let on = |nodes: &[(&str, u16)]| Running {
        name: "shop".into(),
        request: Request {
            instances: 2,
            memory_mib: 100,
            ..Request::default()
        },
        nodes: nodes.iter().map(|(n, c)| ((*n).to_owned(), *c)).collect(),
    };
    // The first is full, but for the room its own instances take.
    let mut nodes = vec![node("a", "1", 0), node("b", "1", 150), node("c", "2", 50)];
    let (why, better) = misplaced(&on(&[("a", 2)]), &nodes).unwrap();
    assert!(why[0].contains("all in one place: a"));
    assert_eq!(better.len(), 2);
    assert_eq!(misplaced(&on(&[("a", 1), ("b", 1)]), &nodes), None);
    // Apart by zone, two nodes of one zone are one place.
    let mut zones = on(&[("a", 1), ("b", 1)]);
    zones.request.placement.spread = Spread::Zone;
    assert_eq!(misplaced(&zones, &nodes), None, "the other zone is full");
    nodes[2].capacity.memory_mib = 500;
    assert!(misplaced(&zones, &nodes).is_some());
    // One that is to be emptied; its data would not follow.
    nodes[0].held = Some("drained".into());
    let (why, better) = misplaced(&on(&[("a", 1)]), &nodes).unwrap();
    assert!(why[0].contains("drained") && !better.contains_key("a"));
    let mut data = on(&[("a", 1)]);
    data.request.volumes = vec!["files".into()];
    assert_eq!(misplaced(&data, &nodes), None);
    // Nowhere else to go: nothing is said.
    let alone = [nodes[0].clone()];
    assert_eq!(misplaced(&on(&[("a", 1)]), &alone), None);
}
