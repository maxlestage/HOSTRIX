use std::collections::HashMap;

use super::*;

/// A server that answers by path, keeps what it was asked, and lets the
/// test speak on the live stream.
#[derive(Default)]
struct Fake {
    answers: Mutex<HashMap<String, Vec<Answer>>>,
    asked: Mutex<Vec<Call>>,
    live: Mutex<Option<OnLive>>,
    live_path: Mutex<Option<String>>,
    kept: Mutex<Option<String>>,
    now: Mutex<f64>,
}

impl Fake {
    fn answer(&self, path: &str, answer: Answer) {
        self.answers
            .lock()
            .unwrap()
            .entry(path.to_owned())
            .or_default()
            .push(answer);
    }

    fn ok(&self, path: &str, json: serde_json::Value) {
        self.answer(path, Ok(json.to_string()));
    }

    fn say(&self, live: Live) {
        (self.live.lock().unwrap().as_ref().unwrap())(live);
    }

    fn paths(&self) -> Vec<String> {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.path.clone())
            .collect()
    }
}

impl Platform for Fake {
    fn call(&self, call: Call, done: Done) {
        let answer = {
            let mut answers = self.answers.lock().unwrap();
            match answers.get_mut(&call.path) {
                Some(list) if !list.is_empty() => list.remove(0),
                _ => Err(Failure {
                    status: 404,
                    message: "not found".into(),
                }),
            }
        };
        self.asked.lock().unwrap().push(call);
        done(answer);
    }

    fn live(&self, path: &str, on: OnLive) {
        *self.live_path.lock().unwrap() = Some(path.to_owned());
        *self.live.lock().unwrap() = Some(on);
    }

    fn remember(&self, token: Option<&str>) {
        *self.kept.lock().unwrap() = token.map(str::to_owned);
    }

    fn recall(&self) -> Option<String> {
        self.kept.lock().unwrap().clone()
    }

    fn now(&self) -> f64 {
        *self.now.lock().unwrap()
    }
}

/// Draws one frame of `dashboard`.
fn frame(ctx: &egui::Context, dashboard: &mut Dashboard) {
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| dashboard.show(ui));
    // No renderer here to take the textures.
    output.textures_delta.clear();
}

fn server() -> Arc<Fake> {
    let fake = Arc::new(Fake::default());
    fake.ok(
        "/v1/info",
        serde_json::json!({"name": "HOSTRIX", "version": "0.9.0", "uptime_secs": 60}),
    );
    fake
}

fn signed(fake: &Fake) {
    fake.ok(
        "/v1/auth/sign-in",
        serde_json::json!({
            "token": "hxs_secret",
            "session": {"id": "ses_1", "expires_at": "2026-12-21T00:00:00Z"},
            "user": {"id": "usr_1", "email": "max@example.com", "name": "Max", "role": "owner", "created_at": "2026-01-01T00:00:00Z"}
        }),
    );
    fake.ok(
        "/v1/status",
        serde_json::json!({"at": "2026-12-20T18:00:00Z", "level": "warning", "checks": [
            {"subject": "backups", "app": null, "level": "warning", "message": "no backup destination is configured"},
            {"subject": "app shop", "app": "app_1", "level": "ok", "message": "v3: 1 instance(s) running"}
        ]}),
    );
    fake.ok(
        "/v1/events/ticket",
        serde_json::json!({"ticket": "hxk_once"}),
    );
}

#[test]
fn the_server_is_shown_before_signing_in() {
    let fake = server();
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    Dashboard::style(&ctx);
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    assert!(!dashboard.signed_in());
    assert!(matches!(&dashboard.info, Load::Loaded(i) if i.version == "0.9.0"));
    assert_eq!(
        fake.paths(),
        ["/v1/info"],
        "asked once, nothing else before signing in"
    );
}

#[test]
fn signing_in_opens_the_overview_and_the_live_stream() {
    let fake = server();
    signed(&fake);
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    frame(&ctx, &mut dashboard);
    dashboard.form.email = " max@example.com ".into();
    dashboard.form.password = "correct horse".into();
    dashboard.sign_in();
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    assert!(dashboard.signed_in());
    assert_eq!(
        fake.recall().as_deref(),
        Some("hxs_secret"),
        "kept for the tab"
    );
    assert!(
        dashboard.form.password.is_empty(),
        "the password is not kept"
    );
    let sent = fake
        .asked
        .lock()
        .unwrap()
        .iter()
        .find(|c| c.path == "/v1/auth/sign-in")
        .cloned()
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(sent.body.as_deref().unwrap()).unwrap();
    assert_eq!(body["email"], "max@example.com");
    assert!(body.get("code").is_none());
    assert!(matches!(&dashboard.me, Load::Loaded(u) if u.name == "Max"));
    assert!(matches!(&dashboard.status, Load::Loaded(s) if s.checks.len() == 2));
    // Every call after signing in carries the token.
    let after: Vec<Call> = fake
        .asked
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.path == "/v1/status")
        .cloned()
        .collect();
    assert_eq!(after[0].token.as_deref(), Some("hxs_secret"));
    // The live stream, with the ticket.
    let path = fake.live_path.lock().unwrap().clone().unwrap();
    assert!(
        path.starts_with("/v1/events?ticket=hxk_once&replay=true&kinds=deployment_queued"),
        "{path}"
    );
    assert_eq!(dashboard.live_state, LiveState::Connecting);
    fake.say(Live::Opened);
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.live_state, LiveState::On);
}

#[test]
fn a_wrong_password_and_the_code_of_two_factor_authentication() {
    let fake = server();
    fake.answer(
        "/v1/auth/sign-in",
        Err(Failure {
            status: 401,
            message: r#"{"title":"Unauthorized","detail":"the e-mail or the password is wrong"}"#
                .into(),
        }),
    );
    fake.answer(
        "/v1/auth/sign-in",
        Err(Failure {
            status: 401,
            message: r#"{"detail":"a code of two-factor authentication is needed"}"#.into(),
        }),
    );
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    dashboard.form.email = "max@example.com".into();
    dashboard.form.password = "nope".into();
    dashboard.sign_in();
    frame(&ctx, &mut dashboard);
    assert_eq!(
        dashboard.form.error.as_deref(),
        Some("the e-mail or the password is wrong")
    );
    assert!(!dashboard.form.needs_code);
    dashboard.form.password = "right".into();
    dashboard.sign_in();
    frame(&ctx, &mut dashboard);
    assert!(dashboard.form.needs_code, "the form asks the code now");
    assert!(!dashboard.signed_in());

    signed(&fake);
    dashboard.form.password = "right".into();
    dashboard.form.code = " 123456 ".into();
    dashboard.sign_in();
    frame(&ctx, &mut dashboard);
    let last = fake
        .asked
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| c.path == "/v1/auth/sign-in")
        .cloned()
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(last.body.as_deref().unwrap()).unwrap();
    assert_eq!(body["code"], "123456");
    assert!(dashboard.signed_in());
}

#[test]
fn applications_and_their_deployments_followed_live() {
    let fake = server();
    signed(&fake);
    fake.ok("/v1/apps", serde_json::json!([
        {"id": "app_1", "name": "shop", "repository": "max/shop", "branch": "main", "mode": "native"}
    ]));
    fake.ok("/v1/apps/shop", serde_json::json!({
        "id": "app_1", "name": "shop", "repository": "max/shop", "branch": "main", "mode": null,
        "environments": [], "domains": [{"id": "dom_1", "hostname": "shop.com", "verified": true, "tls": "active", "environment": "env_1", "tls_expires_at": null}]
    }));
    let deployments = serde_json::json!([
        {"id": "dep_1", "commit": "a".repeat(40), "trigger": "push", "status": "failed", "step": 8, "release": null,
         "error": "the tests failed", "created_at": "2026-12-20T17:00:00Z", "finished_at": null}
    ]);
    fake.ok("/v1/apps/shop/deployments?limit=10", deployments.clone());
    fake.ok("/v1/apps/shop/deployments?limit=10", deployments);
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    dashboard.form.email = "max@example.com".into();
    dashboard.form.password = "x".into();
    dashboard.sign_in();
    frame(&ctx, &mut dashboard);
    // The ticket's answer is taken at the next frame.
    frame(&ctx, &mut dashboard);
    fake.say(Live::Opened);

    dashboard.open(Screen::Apps);
    frame(&ctx, &mut dashboard);
    assert!(matches!(&dashboard.apps, Load::Loaded(list) if list[0].name == "shop"));
    dashboard.open(Screen::App("shop".into()));
    frame(&ctx, &mut dashboard);
    assert!(matches!(&dashboard.app, Load::Loaded(a) if a.domains[0].hostname == "shop.com"));
    assert!(
        matches!(&dashboard.deployments, Load::Loaded(d) if d[0].error.as_deref() == Some("the tests failed"))
    );

    // A push: queued, steps, live.
    for event in [
        serde_json::json!({"type": "deployment_queued", "app": "app_1", "deployment": "dep_2", "commit": "b".repeat(40)}),
        serde_json::json!({"type": "deployment_step", "app": "app_1", "deployment": "dep_2", "step": 1, "name": "turn", "status": "succeeded"}),
        serde_json::json!({"type": "deployment_step", "app": "app_1", "deployment": "dep_2", "step": 7, "name": "build", "status": "running"}),
        serde_json::json!({"type": "instance_changed", "app": "app_1"}),
    ] {
        fake.say(Live::Message(event.to_string()));
    }
    frame(&ctx, &mut dashboard);
    let live = &dashboard.live["dep_2"];
    assert_eq!((live.reached(), live.current()), (7, "build"));
    assert_eq!(live.done, None);
    let asked_before = fake.paths().len();
    fake.say(Live::Message(
        serde_json::json!({"type": "deployment_succeeded", "app": "app_1", "deployment": "dep_2", "release": "rel_3"}).to_string(),
    ));
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.live["dep_2"].done, Some(true));
    assert_eq!(
        fake.paths().len(),
        asked_before + 1,
        "the list is asked again"
    );
    assert!(
        fake.paths()
            .last()
            .unwrap()
            .ends_with("/deployments?limit=10")
    );
}

#[test]
fn the_live_stream_comes_back_and_an_ended_session_signs_out() {
    let fake = server();
    signed(&fake);
    fake.ok(
        "/v1/events/ticket",
        serde_json::json!({"ticket": "hxk_twice"}),
    );
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    dashboard.form.email = "max@example.com".into();
    dashboard.form.password = "x".into();
    dashboard.sign_in();
    frame(&ctx, &mut dashboard);
    // The ticket's answer is taken at the next frame.
    frame(&ctx, &mut dashboard);
    fake.say(Live::Opened);
    *fake.now.lock().unwrap() = 100.0;
    fake.say(Live::Closed);
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.live_state, LiveState::Closed(100.0));
    *fake.now.lock().unwrap() = 101.0;
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.live_state, LiveState::Closed(100.0), "not yet");
    *fake.now.lock().unwrap() = 104.0;
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    assert!(
        fake.live_path
            .lock()
            .unwrap()
            .as_deref()
            .unwrap()
            .contains("hxk_twice"),
        "a new ticket"
    );

    // The session ends on the server: back to the sign-in, said.
    fake.answer(
        "/v1/apps",
        Err(Failure {
            status: 401,
            message: "{}".into(),
        }),
    );
    dashboard.open(Screen::Apps);
    frame(&ctx, &mut dashboard);
    assert!(!dashboard.signed_in());
    assert_eq!(fake.recall(), None, "forgotten by the tab");
    assert!(
        dashboard
            .notice
            .as_deref()
            .unwrap()
            .contains("session ended")
    );
}

#[test]
fn a_session_kept_by_the_tab_is_checked() {
    let fake = server();
    *fake.kept.lock().unwrap() = Some("hxs_kept".into());
    fake.ok("/v1/me", serde_json::json!({"user": {"id": "usr_1", "email": "max@example.com", "name": "Max", "role": "admin", "created_at": "2026-01-01T00:00:00Z"}, "via": "session"}));
    fake.ok(
        "/v1/status",
        serde_json::json!({"at": "2026-12-20T18:00:00Z", "level": "ok", "checks": []}),
    );
    fake.ok(
        "/v1/events/ticket",
        serde_json::json!({"ticket": "hxk_once"}),
    );
    let mut dashboard = Dashboard::new(fake.clone());
    assert!(dashboard.signed_in());
    let ctx = egui::Context::default();
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    assert!(matches!(&dashboard.me, Load::Loaded(u) if u.role == "admin"));
    assert!(matches!(&dashboard.status, Load::Loaded(s) if s.level == "ok"));
    dashboard.sign_out();
    frame(&ctx, &mut dashboard);
    assert!(!dashboard.signed_in());
    assert!(fake.paths().contains(&"/v1/auth/sign-out".to_owned()));
}

#[test]
fn uptimes_read_well() {
    assert_eq!(uptime(42), "42 s");
    assert_eq!(uptime(125), "2 min");
    assert_eq!(uptime(3 * 3600 + 120), "3 h 2 min");
    assert_eq!(uptime(2 * 86_400 + 5 * 3600), "2 d 5 h");
    assert_eq!(uptime(-5), "0 s");
}
