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
    device: Mutex<Option<String>>,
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

    fn keep_device(&self, token: &str) {
        *self.device.lock().unwrap() = Some(token.to_owned());
    }

    fn device(&self) -> Option<String> {
        self.device.lock().unwrap().clone()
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
fn the_device_says_it_is_known_at_its_next_sign_in() {
    let fake = server();
    let user = serde_json::json!({"id": "usr_1", "email": "max@example.com", "name": "Max", "role": "owner"});
    fake.ok(
        "/v1/auth/sign-in",
        serde_json::json!({"token": "hxs_1", "user": user, "device_token": "hxd_mine"}),
    );
    fake.ok(
        "/v1/auth/sign-in",
        serde_json::json!({"token": "hxs_2", "user": user}),
    );
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    for _ in 0..2 {
        dashboard.sign_in();
        frame(&ctx, &mut dashboard);
        assert!(dashboard.signed_in());
        dashboard.sign_out();
    }
    let sent: Vec<serde_json::Value> = fake
        .asked
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.path == "/v1/auth/sign-in")
        .map(|c| serde_json::from_str(c.body.as_deref().unwrap()).unwrap())
        .collect();
    assert!(sent[0].get("device").is_none());
    assert_eq!(sent[1]["device"], "hxd_mine", "kept after the sign-out");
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

/// Signed in, the application `shop` shown.
fn on_shop(fake: &Arc<Fake>) -> (Dashboard, egui::Context) {
    signed(fake);
    fake.ok(
        "/v1/apps/shop",
        serde_json::json!({
            "id": "app_1", "name": "shop", "repository": null, "branch": "main", "mode": null,
            "environments": [], "domains": []
        }),
    );
    fake.ok("/v1/apps/shop/deployments?limit=10", serde_json::json!([]));
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    dashboard.form.email = "max@example.com".into();
    dashboard.form.password = "x".into();
    dashboard.sign_in();
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    dashboard.open(Screen::App("shop".into()));
    frame(&ctx, &mut dashboard);
    (dashboard, ctx)
}

fn last_call(fake: &Fake, path_start: &str) -> Call {
    fake.asked
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| c.path.starts_with(path_start))
        .cloned()
        .unwrap_or_else(|| panic!("{path_start} was not asked"))
}

#[test]
fn logs_are_searched_then_followed_live() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let line = |seq: u64, text: &str| serde_json::json!({"seq": seq, "at": "2026-12-20T18:00:01Z", "instance": "ins_1", "line": text});
    fake.ok(
        "/v1/apps/shop/logs?limit=200&q=GET%20%2Fpay",
        serde_json::json!([line(4, "GET /pay 500")]),
    );
    d.log_query = "GET /pay".into();
    d.open_tab(AppTab::Logs);
    frame(&ctx, &mut d);
    assert!(matches!(&d.logs, Load::Loaded(l) if l[0].line == "GET /pay 500"));

    // Live: the last lines, then what comes after.
    fake.ok(
        "/v1/apps/shop/logs?limit=200",
        serde_json::json!([line(1, "ready"), line(2, "GET / 200")]),
    );
    fake.ok(
        "/v1/apps/shop/logs/follow?after=2&wait=25",
        serde_json::json!([line(3, "GET /cart 200")]),
    );
    d.set_following(true);
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    let Load::Loaded(lines) = &d.logs else {
        panic!()
    };
    assert_eq!(lines.iter().map(|l| l.seq).collect::<Vec<_>>(), [1, 2, 3]);
    // And it keeps following.
    assert_eq!(
        last_call(&fake, "/v1/apps/shop/logs/follow").path,
        "/v1/apps/shop/logs/follow?after=3&wait=25"
    );
    // Leaving the tab stops it.
    d.open_tab(AppTab::Overview);
    assert!(!d.following);
}

#[test]
fn what_an_application_uses_and_the_requests_for_it() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    fake.ok(
        "/v1/apps/shop/metrics?window=1h",
        serde_json::json!({"latest": null, "points": []}),
    );
    let point = |requests: u64, errors: u64| {
        serde_json::json!({
            "at": "2026-12-20T18:00:00Z", "seconds": 15.0, "requests": requests,
            "requests_per_sec": requests as f64 / 15.0, "by_class": [0, requests - errors, 0, 0, errors],
            "errors": errors, "unanswered": errors.min(1),
            "error_percent": errors as f64 * 100.0 / requests as f64,
            "availability_percent": 100.0 - errors as f64 * 100.0 / requests as f64,
            "p50_ms": 25, "p95_ms": 1500, "p99_ms": 10_001, "under_way": 2, "upgraded": 1
        })
    };
    fake.ok(
        "/v1/apps/shop/traffic?window=1h",
        serde_json::json!({"latest": point(30, 0), "window": point(60, 3), "points": [point(30, 3), point(30, 0)]}),
    );
    let day = |at: &str, samples: u64, cpu: f64| {
        serde_json::json!({
            "at": at, "hours": 24, "samples": samples, "instances_avg": 1.0, "instances_max": 1,
            "cpu_percent_avg": cpu, "cpu_percent_max": cpu * 4.0, "memory_bytes_avg": 314_572_800u64,
            "memory_bytes_max": 536_870_912u64, "disk_bytes": 1_288_490_189u64,
            "net_rx_bytes": 3_145_728, "net_tx_bytes": 41_943_040, "requests": 1200, "errors": 6,
            "unanswered": 1, "availability_percent": 99.5, "p50_ms": 25, "p95_ms": 200, "p99_ms": 500
        })
    };
    fake.ok(
        "/v1/apps/shop/usage?days=7&by=day",
        serde_json::json!({"by": "day", "since": "2026-12-14T00:00:00Z", "until": "2026-12-20T19:00:00Z",
            "total": day("2026-12-14T00:00:00Z", 11520, 12.0),
            "points": [day("2026-12-19T00:00:00Z", 5760, 10.0), day("2026-12-20T00:00:00Z", 5760, 14.0)]}),
    );
    d.open_tab(AppTab::Metrics);
    // Nothing runs, and the requests are shown all the same.
    frame(&ctx, &mut d);
    let Load::Loaded(usage) = &d.app_usage else {
        panic!("{:?}", d.app_usage)
    };
    let total = usage.total.as_ref().unwrap();
    assert_eq!(
        model::used_line(total),
        "CPU 12 % (at most 48 %) · memory 300 MiB (at most 512 MiB) · volumes 1.2 GiB"
    );
    assert_eq!(
        model::asked_line(total),
        "1200 request(s) · 99.5 % available · 6 failed · network in 3.0 MiB, out 40 MiB"
    );
    assert_eq!(usage.points.len(), 2);
    let idle = model::UsagePoint {
        samples: 0,
        requests: 0,
        errors: 0,
        availability_percent: None,
        net_rx_bytes: 0,
        net_tx_bytes: 0,
        ..total.clone()
    };
    assert_eq!(model::used_line(&idle), "Nothing ran.");
    assert_eq!(model::asked_line(&idle), "0 request(s)");
    let Load::Loaded(traffic) = &d.app_traffic else {
        panic!("{:?}", d.app_traffic)
    };
    let window = traffic.window.as_ref().unwrap();
    assert_eq!(
        model::traffic_line(window),
        "4.0 req/s · 95.0 % available · 3 failed (1 unanswered)"
    );
    assert_eq!(
        [window.p50_ms, window.p95_ms, window.p99_ms].map(model::latency),
        ["25 ms", "1.5 s", "> 10 s"]
    );
    assert_eq!(model::latency(None), "—");
    assert_eq!(traffic.points.len(), 2);
    let quiet: model::TrafficPoint = serde_json::from_value(serde_json::json!({
        "at": "2026-12-20T18:00:00Z", "seconds": 15.0, "requests": 0, "requests_per_sec": 0.0,
        "by_class": [0, 0, 0, 0, 0], "errors": 0, "unanswered": 0, "error_percent": null,
        "availability_percent": null, "p50_ms": null, "p95_ms": null, "p99_ms": null,
        "under_way": 0, "upgraded": 0
    }))
    .unwrap();
    assert_eq!(model::traffic_line(&quiet), "0.0 req/s · no request");

    // A server that does not count them: said, the rest stays.
    fake.ok(
        "/v1/apps/shop/metrics?window=1h",
        serde_json::json!({"latest": null, "points": []}),
    );
    fake.answer(
        "/v1/apps/shop/traffic?window=1h",
        Err(Failure {
            status: 503,
            message: "this server does not count the requests of its proxy".into(),
        }),
    );
    d.open_tab(AppTab::Metrics);
    frame(&ctx, &mut d);
    assert!(matches!(&d.app_metrics, Load::Loaded(_)));
    assert!(matches!(&d.app_traffic, Load::Failed(why) if why.contains("does not count")));
    // An older server does not know the days: said too.
    assert!(matches!(&d.app_usage, Load::Failed(_)));
}

#[test]
fn domains_are_added_with_what_to_do() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let domain = |verified: bool, tls: &str| serde_json::json!({"id": "dom_1", "hostname": "shop.com", "verified": verified, "tls": tls, "environment": "env_1", "tls_expires_at": "2027-03-01T00:00:00Z"});
    fake.ok("/v1/apps/shop/domains", serde_json::json!([]));
    d.open_tab(AppTab::Domains);
    frame(&ctx, &mut d);
    assert!(matches!(&d.domains, Load::Loaded(l) if l.is_empty()));

    fake.ok("/v1/apps/shop/domains", serde_json::json!({
        "domain": domain(false, "none"),
        "verification": {"hostname": "shop.com", "verified": false, "expected": ["203.0.113.7"], "found": [], "hint": "shop.com does not resolve: add the record A 203.0.113.7 to it"}
    }));
    fake.ok(
        "/v1/apps/shop/domains",
        serde_json::json!([domain(false, "none")]),
    );
    d.new_domain = " shop.com ".into();
    d.add_domain();
    frame(&ctx, &mut d);
    let sent = last_call(&fake, "/v1/apps/shop/domains");
    assert_eq!(sent.method, "GET", "the list asked again after the POST");
    let post = fake
        .asked
        .lock()
        .unwrap()
        .iter()
        .find(|c| c.method == "POST" && c.path == "/v1/apps/shop/domains")
        .cloned()
        .unwrap();
    assert_eq!(post.body.as_deref(), Some(r#"{"hostname":"shop.com"}"#));
    assert!(
        d.said.as_ref().unwrap().1.contains("A 203.0.113.7"),
        "{:?}",
        d.said
    );
    frame(&ctx, &mut d);
    assert!(matches!(&d.domains, Load::Loaded(l) if l.len() == 1));
    assert!(d.new_domain.is_empty());

    fake.answer(
        "/v1/apps/shop/domains/shop.com",
        Err(Failure {
            status: 409,
            message: r#"{"detail":"the domain is used"}"#.into(),
        }),
    );
    d.remove_domain("shop.com");
    frame(&ctx, &mut d);
    assert_eq!(d.said, Some((false, "the domain is used".into())));
    assert_eq!(
        last_call(&fake, "/v1/apps/shop/domains/shop.com").method,
        "DELETE"
    );
}

#[test]
fn secrets_are_set_and_their_value_is_not_kept() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    fake.ok("/v1/apps/shop/secrets", serde_json::json!([]));
    d.open_tab(AppTab::Secrets);
    frame(&ctx, &mut d);
    fake.ok(
        "/v1/apps/shop/secrets/API_TOKEN",
        serde_json::json!({"name": "API_TOKEN", "version": 1}),
    );
    fake.ok("/v1/apps/shop/secrets", serde_json::json!([{"name": "API_TOKEN", "version": 1, "versions": 1, "updated_at": "2026-12-20T18:00:00Z", "updated_by": null, "at": ["build", "run"], "revoked": true}]));
    d.secret_form = ("API_TOKEN".into(), "tok-123".into());
    d.set_secret();
    assert!(
        d.secret_form.1.is_empty(),
        "the value left the form at once"
    );
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    let put = last_call(&fake, "/v1/apps/shop/secrets/API_TOKEN");
    assert_eq!(
        (put.method, put.body.as_deref()),
        ("PUT", Some(r#"{"value":"tok-123"}"#))
    );
    assert!(matches!(&d.secrets, Load::Loaded(l) if l[0].name == "API_TOKEN"));
    let Load::Loaded(listed) = &d.secrets else {
        panic!("not loaded");
    };
    assert!(listed[0].revoked);
    assert_eq!(model::secret_line(&listed[0]), "v1 · 1 kept · build, run");
    // An older server says neither: nothing is added.
    let older: model::SecretInfo =
        serde_json::from_value(serde_json::json!({"name": "A", "version": 2, "versions": 2}))
            .unwrap();
    assert_eq!(model::secret_line(&older), "v2 · 2 kept");
    // Nothing to send without a value.
    d.secret_form = ("OTHER".into(), String::new());
    let before = fake.asked.lock().unwrap().len();
    d.set_secret();
    assert_eq!(fake.asked.lock().unwrap().len(), before);
}

#[test]
fn the_server_and_the_users() {
    let fake = server();
    signed(&fake);
    let mut d = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    d.form.email = "max@example.com".into();
    d.form.password = "x".into();
    d.sign_in();
    frame(&ctx, &mut d);
    fake.ok("/v1/status", serde_json::json!({"at": "2026-12-20T18:00:00Z", "level": "ok", "checks": [
        {"subject": "backups", "app": null, "level": "ok", "message": "last made 2026-12-20 03:00 UTC, proved to restore"}
    ]}));
    let sample = serde_json::json!({"at": "2026-12-20T18:00:00Z", "cpu_percent": 12.5, "load": [0.1, 0.2, 0.3],
        "memory_used": 1_073_741_824u64, "memory_total": 4_294_967_296u64, "swap_used": 0, "swap_total": 0,
        "disk_used": 10, "disk_total": 100, "net_rx_per_sec": 2048, "net_tx_per_sec": 1024});
    fake.ok(
        "/v1/metrics?window=1h",
        serde_json::json!({"latest": sample, "points": [sample, sample]}),
    );
    d.open(Screen::Server);
    frame(&ctx, &mut d);
    assert!(
        matches!(&d.host_metrics, Load::Loaded(h) if h.points.len() == 2 && h.latest.as_ref().unwrap().cpu_percent == 12.5)
    );

    let user = |email: &str| serde_json::json!({"id": "usr_1", "email": email, "name": "Ana", "role": "developer", "created_at": "2026-12-20T18:00:00Z"});
    fake.ok("/v1/users", serde_json::json!([user("max@example.com")]));
    d.open(Screen::Users);
    frame(&ctx, &mut d);
    fake.ok("/v1/users", serde_json::json!(user("ana@example.com")));
    fake.ok(
        "/v1/users",
        serde_json::json!([user("max@example.com"), user("ana@example.com")]),
    );
    d.user_form = UserForm {
        email: "ana@example.com".into(),
        name: "Ana".into(),
        role: "viewer".into(),
        password: "a long first password".into(),
    };
    d.create_user();
    assert!(d.user_form.password.is_empty(), "not kept");
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    let post = fake
        .asked
        .lock()
        .unwrap()
        .iter()
        .find(|c| c.method == "POST" && c.path == "/v1/users")
        .cloned()
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(post.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        (body["role"].as_str(), body["password"].as_str()),
        (Some("viewer"), Some("a long first password"))
    );
    assert!(matches!(&d.users, Load::Loaded(l) if l.len() == 2));
    assert_eq!(d.said, Some((true, "The user was created.".into())));

    // A page answered 401: the session is over.
    fake.answer(
        "/v1/users",
        Err(Failure {
            status: 401,
            message: "{}".into(),
        }),
    );
    d.open(Screen::Users);
    frame(&ctx, &mut d);
    assert!(!d.signed_in());
}

#[test]
fn sizes_and_queries_read_well() {
    use crate::model::{bytes, encode};
    assert_eq!(bytes(800), "800 B");
    assert_eq!(bytes(1536), "1.5 KiB");
    assert_eq!(bytes(320 * 1024 * 1024), "320 MiB");
    assert_eq!(encode("GET /pay?x=1"), "GET%20%2Fpay%3Fx%3D1");
}

/// Draws one frame `width` points wide; answers the rectangle used.
fn frame_at(ctx: &egui::Context, dashboard: &mut Dashboard, width: f32) -> egui::Rect {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 640.0),
        )),
        ..egui::RawInput::default()
    };
    let mut output = ctx.run_ui(input, |ui| dashboard.show(ui));
    output.textures_delta.clear();
    ctx.globally_used_rect()
}

#[test]
fn made_for_fingers_and_small_screens() {
    let fake = server();
    signed(&fake);
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    Dashboard::style(&ctx);
    let style = ctx.style_of(egui::Theme::Dark);
    assert!(style.spacing.interact_size.y >= TOUCH);
    assert_eq!(style.text_styles[&egui::TextStyle::Body].size, 16.0);
    // The sign-in, then the overview, fit in 320 points: nothing sideways.
    for _ in 0..3 {
        let used = frame_at(&ctx, &mut dashboard, 320.0);
        assert!(used.max.x <= 320.5, "{used:?}");
    }
    dashboard.form.email = "max@example.com".into();
    dashboard.form.password = "x".into();
    dashboard.sign_in();
    for _ in 0..3 {
        let used = frame_at(&ctx, &mut dashboard, 320.0);
        assert!(used.max.x <= 320.5, "{used:?}");
    }
    assert!(dashboard.signed_in());
}
