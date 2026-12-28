//! Notifications on the devices of people: to each what they may see, and
//! nothing any more once their session is ended.

use std::sync::Mutex;

use hostrix_alerts::push::{Device, Message, Post, SERVICES, Sent, check_endpoint};
use hostrix_core::clock::SystemClock;
use serde_json::json;

use super::given_roles::{World, world_with};
use super::*;
use crate::push::{Push, tell};

const KEY: &str =
    "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";

/// A push service in memory.
#[derive(Debug, Default)]
struct Service {
    left: Mutex<Vec<(String, Message)>>,
    /// The devices whose browser is gone.
    gone: Mutex<Vec<String>>,
    /// How many times it fails first.
    failing: Mutex<usize>,
}

#[async_trait::async_trait]
impl Post for Service {
    fn key(&self) -> String {
        "the-key".into()
    }

    fn check(&self, endpoint: &str) -> HostrixResult<()> {
        check_endpoint(endpoint, &SERVICES.map(str::to_owned)).map(drop)
    }

    async fn send(&self, device: &Device, message: &Message) -> HostrixResult<Sent> {
        let name = device.endpoint.rsplit('/').next().unwrap().to_owned();
        let failing = {
            let mut failing = self.failing.lock().unwrap();
            let left = *failing;
            *failing = left.saturating_sub(1);
            left > 0
        };
        if failing {
            return Err(HostrixError::Unavailable("the push service: busy".into()));
        }
        if self.gone.lock().unwrap().contains(&name) {
            return Ok(Sent::Gone);
        }
        self.left.lock().unwrap().push((name, message.clone()));
        Ok(Sent::Taken)
    }
}

impl Service {
    /// Who was told since the last time, by name, and what.
    fn told(&self) -> Vec<(String, Message)> {
        let mut told = std::mem::take(&mut *self.left.lock().unwrap());
        told.sort_by(|a, b| a.0.cmp(&b.0));
        told
    }

    fn names(&self) -> Vec<String> {
        self.told().into_iter().map(|(name, _)| name).collect()
    }
}

struct Phones {
    world: World,
    service: Arc<Service>,
    push: Push,
    state: ApiState,
}

impl Phones {
    async fn new(cooldown: Duration) -> Phones {
        let service = Arc::new(Service::default());
        let push = Push::new(service.clone(), "vps-1", cooldown).retrying_after(Duration::ZERO);
        let mut kept = None;
        let world = world_with(|state, _| {
            state.push = Some(push.clone());
            kept = Some(state.clone());
        })
        .await;
        Phones {
            world,
            service,
            push,
            state: kept.unwrap(),
        }
    }

    /// `auth` turns the notifications on, on a phone called `name`.
    async fn on(&self, name: &str, auth: &str, level: &str, lang: &str) -> Value {
        let body = json!({
            "endpoint": format!("https://web.push.apple.com/{name}"),
            "p256dh": KEY, "auth": AUTH, "level": level, "lang": lang,
        });
        let (status, device) = self.world.call("POST", "/v1/me/push", auth, body).await;
        assert_eq!(status, 201, "{device}");
        device
    }

    async fn happens(&self, app: Option<AppId>, kind: EventKind) -> usize {
        let event = Event::new(&SystemClock, app, kind);
        tell(&self.state, &self.push, &event).await.unwrap()
    }

    fn alert(severity: Severity, message: &str) -> EventKind {
        EventKind::Alert {
            severity,
            message: message.into(),
        }
    }
}

#[tokio::test]
async fn each_person_is_told_what_they_may_see() {
    let p = Phones::new(Duration::ZERO).await;
    let (ana, ben) = (p.world.ana.1.clone(), p.world.ben.1.clone());
    let owner = p.world.of(Role::Owner).to_owned();
    p.on("ana", &ana, "info", "fr").await;
    p.on("ben", &ben, "info", "en").await;
    p.on("owner", &owner, "warning", "es").await;
    let shop = Some(p.world.shop);

    // Guests with no role see nothing: only the owner is told.
    p.happens(
        shop,
        Phones::alert(Severity::Warning, "the disk is nearly full"),
    )
    .await;
    assert_eq!(p.service.names(), ["owner"]);

    // Ana works on the shop now: she is told of it, not of the server.
    let give = json!({ "role": "developer" });
    let path = "/v1/apps/shop/access/ana@example.com";
    assert_eq!(p.world.status("PUT", path, &owner, give).await, 200);
    let failed = || EventKind::DeploymentFailed {
        deployment: DeploymentId::new(),
        error: "error: DATABASE_URL=postgres://shop:hunter2@db is refused".into(),
    };
    p.happens(shop, failed()).await;
    let told = p.service.told();
    assert_eq!(told.len(), 2);
    assert_eq!(told[0].0, "ana");
    assert_eq!(told[0].1.title, "shop");
    assert_eq!(told[0].1.open, "app/shop");
    assert!(told[0].1.body.starts_with("Le déploiement a échoué"));
    assert!(told[1].1.body.starts_with("El despliegue ha fallado"));
    // Never why: that may hold anything.
    assert!(!format!("{told:?}").contains("hunter2"));
    p.happens(
        None,
        Phones::alert(Severity::Critical, "the server is full"),
    )
    .await;
    let told = p.service.told();
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].1.title, "⚠ vps-1");
    assert_eq!(told[0].1.open, "alerts");

    // From the severity each asked for.
    let live = EventKind::DeploymentSucceeded {
        deployment: DeploymentId::new(),
        release: ReleaseId::new(),
    };
    p.happens(shop, live).await;
    assert_eq!(p.service.names(), ["ana"]);

    // The role taken back, she is told nothing more.
    let taken = p.world.status("DELETE", path, &owner, Value::Null).await;
    assert!(taken < 300, "{taken}");
    p.happens(shop, failed()).await;
    assert_eq!(p.service.names(), ["owner"]);

    // An account that is disabled neither.
    let me = p.world.get("/v1/me", &owner).await.1["user"]["id"].clone();
    let me: UserId = me.as_str().unwrap().parse().unwrap();
    let other = signed_as(&p.state, "eve@example.com", Role::Owner).await;
    p.on("eve", &other.1, "warning", "en").await;
    let mut user = p.world.stores.users().get(me).await.unwrap();
    user.disabled = true;
    p.world.stores.users().update(user).await.unwrap();
    p.happens(shop, failed()).await;
    assert_eq!(p.service.names(), ["eve"]);
}

#[tokio::test]
async fn a_question_goes_to_who_may_answer() {
    let p = Phones::new(Duration::ZERO).await;
    for (role, name) in [(Role::Owner, "owner"), (Role::Viewer, "viewer")] {
        p.on(name, p.world.of(role), "info", "en").await;
    }
    let repair = p
        .world
        .stores
        .repairs()
        .create(hostrix_database::models::RepairRecord {
            id: 0,
            subject: "app shop".into(),
            app: Some(p.world.shop),
            fault: "process".into(),
            symptom: "stopped".into(),
            since: p.world.stores.now(),
            confidence: 90,
            evidence: "[]".into(),
            action: "restart".into(),
            state: "asked".into(),
            created_at: p.world.stores.now(),
            decided_by: None,
            started_at: None,
            ended_at: None,
            outcome: None,
        })
        .await
        .unwrap();
    let asked = |state: &str| EventKind::RepairChanged {
        repair: repair.id,
        subject: "app shop".into(),
        action: "restart".into(),
        state: state.into(),
    };
    p.happens(Some(p.world.shop), asked("asked")).await;
    let told = p.service.told();
    assert_eq!(told.len(), 1);
    assert_eq!(
        (told[0].0.as_str(), told[0].1.open.as_str()),
        ("owner", "approvals")
    );
    assert_eq!(p.happens(Some(p.world.shop), asked("done")).await, 0);
}

#[tokio::test]
async fn the_same_is_not_told_twice_in_a_row() {
    let p = Phones::new(Duration::from_secs(900)).await;
    p.on("owner", p.world.of(Role::Owner), "info", "en").await;
    let shop = Some(p.world.shop);
    let slow = || Phones::alert(Severity::Warning, "shop answers slowly");
    assert_eq!(p.happens(shop, slow()).await, 1);
    assert_eq!(p.happens(shop, slow()).await, 0);
    let worse = Phones::alert(Severity::Critical, "shop answers slowly");
    assert_eq!(p.happens(shop, worse).await, 1);
    // Two deployments that fail are two things.
    for _ in 0..2 {
        let failed = EventKind::DeploymentFailed {
            deployment: DeploymentId::new(),
            error: "no".into(),
        };
        assert_eq!(p.happens(shop, failed).await, 1);
    }
    let long = Phones::alert(Severity::Warning, &"very long ".repeat(100));
    p.service.told();
    p.happens(shop, long).await;
    let told = p.service.told();
    assert_eq!(told[0].1.body.chars().count(), 180);
}

#[tokio::test]
async fn a_device_is_turned_on_tested_and_off() {
    let p = Phones::new(Duration::ZERO).await;
    let owner = p.world.of(Role::Owner).to_owned();
    let ana = p.world.ana.1.clone();
    let (_, before) = p.world.get("/v1/me/push", &owner).await;
    assert_eq!(before, json!({ "key": "the-key", "devices": [] }));

    let phone = p.on("phone", &owner, "warning", "fr").await;
    assert_eq!(phone["current"], true);
    assert_eq!(phone["level"], "warning");
    // Again, it is the same one, changed.
    let again = p.on("phone", &owner, "critical", "fr").await;
    assert_eq!(again["id"], phone["id"]);
    let (_, listed) = p.world.get("/v1/me/push", &owner).await;
    assert_eq!(listed["devices"].as_array().unwrap().len(), 1);
    assert_eq!(listed["devices"][0]["level"], "critical");
    // Neither its address nor its keys are given back.
    assert!(!listed.to_string().contains("apple"), "{listed}");
    assert!(!listed.to_string().contains(AUTH));

    let test = "/v1/me/push/test";
    let (status, tested) = p.world.call("POST", test, &owner, Value::Null).await;
    assert_eq!((status, &tested[0]["error"]), (200, &Value::Null));
    assert!(p.service.told()[0].1.body.contains("cet appareil"));
    // It is tried again, three times at most.
    *p.service.failing.lock().unwrap() = 2;
    let (_, tested) = p.world.call("POST", test, &owner, Value::Null).await;
    assert_eq!(tested[0]["error"], Value::Null);
    *p.service.failing.lock().unwrap() = 3;
    let (_, tested) = p.world.call("POST", test, &owner, Value::Null).await;
    assert!(tested[0]["error"].as_str().unwrap().contains("busy"));
    let (_, listed) = p.world.get("/v1/me/push", &owner).await;
    assert!(listed["devices"][0]["trouble"].is_string());

    // Another's device is not hers to forget, nor to know of.
    let path = format!("/v1/me/push/{}", phone["id"]);
    let off = |auth: String| {
        let path = path.clone();
        let world = &p.world;
        async move { world.status("DELETE", &path, &auth, Value::Null).await }
    };
    assert_eq!(off(ana.clone()).await, 404);
    assert_eq!(off(owner.clone()).await, 204);
    assert_eq!(off(owner.clone()).await, 404);
    let log = p
        .world
        .stores
        .audit()
        .list(&Default::default())
        .await
        .unwrap();
    let actions: Vec<&str> = log.iter().map(|entry| entry.action.as_str()).collect();
    assert!(actions.contains(&"user.push_on") && actions.contains(&"user.push_off"));

    // A browser that is gone is forgotten.
    p.on("old", &owner, "warning", "en").await;
    p.service.gone.lock().unwrap().push("old".into());
    p.happens(None, Phones::alert(Severity::Critical, "x"))
        .await;
    let (_, listed) = p.world.get("/v1/me/push", &owner).await;
    assert_eq!(listed["devices"], json!([]));

    // Who signs in there next takes the device over.
    p.on("shared", &owner, "info", "en").await;
    p.on("shared", &ana, "info", "en").await;
    let (_, listed) = p.world.get("/v1/me/push", &owner).await;
    assert_eq!(listed["devices"], json!([]));
}

#[tokio::test]
async fn what_makes_no_sense_is_refused() {
    let p = Phones::new(Duration::ZERO).await;
    let owner = p.world.of(Role::Owner).to_owned();
    let good = json!({
        "endpoint": "https://fcm.googleapis.com/fcm/send/x", "p256dh": KEY, "auth": AUTH,
    });
    for (field, bad) in [
        ("endpoint", "https://169.254.169.254/latest/meta-data"),
        ("endpoint", "http://127.0.0.1:7070/v1/info"),
        ("p256dh", "AAAA"),
        ("auth", "AAAA"),
        ("level", "loud"),
        ("lang", "xx"),
    ] {
        let mut body = good.clone();
        body[field] = bad.into();
        let status = p.world.status("POST", "/v1/me/push", &owner, body).await;
        assert_eq!(status, 400, "{field} {bad}");
    }
    // An API token turns nothing on: what it gives outlives it.
    let token = json!({ "name": "ci" });
    let (_, token) = p.world.call("POST", "/v1/tokens", &owner, token).await;
    let token = format!("Bearer {}", token["token"].as_str().unwrap());
    assert_eq!(
        p.world.status("POST", "/v1/me/push", &token, good).await,
        403
    );

    for n in 0..20 {
        p.on(&format!("phone-{n}"), &owner, "warning", "en").await;
    }
    let more =
        json!({ "endpoint": "https://web.push.apple.com/more", "p256dh": KEY, "auth": AUTH });
    let status = p.world.status("POST", "/v1/me/push", &owner, more).await;
    assert_eq!(status, 429);
}

#[tokio::test]
async fn a_session_that_a_person_ends_silences_its_device() {
    let p = Phones::new(Duration::ZERO).await;
    let again = || async {
        let attempt = hostrix_auth::SignIn::new("ana@example.com", PASSWORD);
        let opened = p.state.auth.sign_in(attempt).await.unwrap();
        (
            opened.session.id,
            format!("Bearer {}", opened.token.expose()),
        )
    };
    let devices = || async { p.world.stores.push().all().await.unwrap() };
    let named = |devices: Vec<hostrix_database::models::PushDevice>| -> Vec<String> {
        let name = |d: &hostrix_database::models::PushDevice| {
            d.endpoint.rsplit('/').next().unwrap().to_owned()
        };
        devices.iter().map(name).collect()
    };
    let (_, computer) = again().await;
    let (lost, phone) = again().await;
    let (_, tablet) = again().await;
    for (name, auth) in [
        ("computer", &computer),
        ("phone", &phone),
        ("tablet", &tablet),
    ] {
        p.on(name, auth, "warning", "en").await;
    }
    // The phone is lost: its session is ended from the computer.
    let path = format!("/v1/me/sessions/{lost}");
    assert_eq!(
        p.world
            .status("DELETE", &path, &computer, Value::Null)
            .await,
        204
    );
    assert_eq!(named(devices().await), ["computer", "tablet"]);
    // Everywhere else.
    let path = "/v1/me/sessions/end-others";
    assert_eq!(
        p.world.status("POST", path, &computer, Value::Null).await,
        200
    );
    assert_eq!(named(devices().await), ["computer"]);
    // Signing out.
    let path = "/v1/auth/sign-out";
    assert!(p.world.status("POST", path, &computer, Value::Null).await < 300);
    assert!(devices().await.is_empty());
}

#[tokio::test]
async fn a_server_without_an_address_says_so() {
    let w = world_with(|_, _| {}).await;
    let owner = w.of(Role::Owner);
    let (status, listed) = w.get("/v1/me/push", owner).await;
    assert_eq!((status, &listed["key"]), (200, &Value::Null));
    let body = json!({
        "endpoint": "https://web.push.apple.com/x", "p256dh": KEY, "auth": AUTH,
    });
    let (status, said) = w.call("POST", "/v1/me/push", owner, body).await;
    assert_eq!(status, 503);
    assert!(said.to_string().contains("api.public_url"), "{said}");
}
