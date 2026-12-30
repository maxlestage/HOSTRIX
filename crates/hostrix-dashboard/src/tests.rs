use crate::notify::Here;
use std::collections::HashMap;

use super::*;

mod manage;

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
    preferences: Mutex<HashMap<String, String>>,
    language: Mutex<Option<String>>,
    page: Mutex<Option<(bool, Lang)>>,
    left: Mutex<Option<(String, String)>>,
    posted: Mutex<Option<[String; 4]>>,
    arrival: Mutex<Option<Arrival>>,
    door: Mutex<Option<crate::Door>>,
    gone: Mutex<Option<String>>,
    link: Mutex<Option<crate::welcome::Link>>,
    clock: Mutex<i64>,
    /// Whether nothing reaches the server.
    cut: Mutex<bool>,
    /// How the browser stands with notifications; none: it cannot.
    here: Mutex<Option<Here>>,
    /// What it answers once asked to show them, and the key it was given.
    asked_to_show: Mutex<(Option<Here>, Option<String>)>,
    opened: Mutex<Option<String>>,
    /// The files chosen, and whether some can be.
    chosen: Mutex<Option<crate::files::Chosen>>,
    choosing: Mutex<crate::files::Choosing>,
    /// Where touching chooses them.
    choose_at: Mutex<Option<egui::Rect>>,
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
        for (route, schema) in [
            ("/v1/nodes", "Node"),
            ("/v1/regions", "Region"),
            ("/v1/clusters", "Cluster"),
            ("/v1/uplink", "Uplink"),
            ("/v1/quorum", "Quorum"),
            ("/v1/edges", "Edge"),
            ("/v1/service-accounts", "ServiceAccount"),
            ("/v1/access-rules", "AccessRule"),
            ("/v1/keys", "ServerKey"),
            ("/v1/compliance", "ComplianceRule"),
            ("/v1/anomalies?open=true", "Anomaly"),
            ("/v1/security-incidents?open=true", "SecurityIncident"),
            ("/v1/apps/shop/edge", "AppEdge"),
            ("/v1/apps/shop/vulnerabilities", "AppVulnerabilities"),
            ("/v1/apps/shop/vulnerabilities/look", "AppVulnerabilities"),
            ("/v1/organizations", "Organization"),
            ("/v1/machine-images", "MachineImage"),
            ("/v1/organizations/acme/machines", "VirtualMachine"),
            ("/v1/database-engines", "DatabaseEngine"),
            ("/v1/organizations/acme/databases", "ManagedDatabase"),
            ("/v1/catalog", "Catalog"),
            ("/v1/catalog/notes", "CatalogEdition"),
            ("/v1/organizations/acme/installations", "Installation"),
            (
                "/v1/organizations/acme/installations/mine",
                "WholeInstallation",
            ),
            ("/v1/organizations/acme/buckets", "Bucket"),
            ("/v1/organizations/acme/object-keys", "ObjectKey"),
            ("/v1/incidents?limit=50", "Incident"),
            ("/v1/runtimes", "RuntimeInfo"),
            ("/v1/database", "DatabaseInfo"),
            ("/v1/alerts/test", "Delivery"),
            ("/v1/approvals", "Approval"),
            ("/v1/repairs?limit=20", "Repair"),
            ("/v1/me/sessions", "Session"),
            ("/v1/tokens", "Token"),
            ("/v1/me/push", "Push"),
            ("/v1/me/push/test", "PushTested"),
            ("/v1/organizations/acme/members", "Member"),
            ("/v1/organizations/acme/invitations", "Invitation"),
            ("/v1/organizations/acme/status-pages", "StatusPages"),
            ("/v1/organizations/acme/status-pages/acme", "StatusPages"),
            ("/v1/audit?limit=50", "AuditEntry"),
            ("/v1/audit/integrity", "AuditIntegrity"),
            ("/v1/plugins", "Plugins"),
            ("/v1/plugin-offers", "PluginOffer"),
            ("/v1/updates", "Updates"),
            ("/v1/clusters/paris", "ClusterDetail"),
            ("/v1/apps/shop/autoscaling", "AutoscalePolicy"),
            ("/v1/apps/shop/canary", "Canary"),
            ("/v1/apps/shop/needs", "Needs"),
            ("/v1/apps/shop/previews", "Preview"),
            ("/v1/apps/shop/volumes", "Volumes"),
        ] {
            if path == route {
                match json.as_array() {
                    Some(items) => items.iter().for_each(|item| fits(schema, item)),
                    None => fits(schema, &json),
                }
            }
        }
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

/// Whether the API answers `call`, by its document: the server of these tests
/// answers anything it was told to.
fn answered(call: &Call) -> bool {
    static KNOWN: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    let known = KNOWN
        .get_or_init(|| serde_json::from_str(include_str!("../../../docs/openapi.json")).unwrap());
    let path = call.path.split('?').next().unwrap();
    let parts: Vec<&str> = path.split('/').collect();
    let is = |template: &str| {
        let template: Vec<&str> = template.split('/').collect();
        template.len() == parts.len()
            && template
                .iter()
                .zip(&parts)
                .all(|(one, part)| one.starts_with('{') || one == part)
    };
    known["paths"]
        .as_object()
        .unwrap()
        .iter()
        .any(|(template, does)| is(template) && does.get(call.method.to_lowercase()).is_some())
}

impl Platform for Fake {
    fn call(&self, call: Call, done: Done) {
        assert!(answered(&call), "no route: {} {}", call.method, call.path);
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
        done(if *self.cut.lock().unwrap() {
            Err(Failure::network("the network failed"))
        } else {
            answer
        });
    }

    fn choosing(&self) -> crate::files::Choosing {
        *self.choosing.lock().unwrap()
    }

    fn choose_at(&self, place: Option<(egui::Rect, &'static str)>) {
        *self.choose_at.lock().unwrap() = place.map(|(place, _)| place);
    }

    fn chosen(&self) -> Option<crate::files::Chosen> {
        self.chosen.lock().unwrap().clone()
    }

    fn forget_chosen(&self) {
        *self.chosen.lock().unwrap() = None;
    }

    fn send_chosen(&self, call: Call, done: Done) {
        assert!(self.chosen.lock().unwrap().is_some());
        self.call(call, done);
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

    fn clock(&self) -> i64 {
        *self.clock.lock().unwrap()
    }

    fn address(&self) -> Option<String> {
        Some("https://paas.example.com".into())
    }

    fn link(&self) -> Option<crate::welcome::Link> {
        self.link.lock().unwrap().take()
    }

    fn keep(&self, key: &str, value: Option<&str>) {
        let mut preferences = self.preferences.lock().unwrap();
        match value {
            Some(value) => preferences.insert(key.to_owned(), value.to_owned()),
            None => preferences.remove(key),
        };
    }

    fn kept(&self, key: &str) -> Option<String> {
        self.preferences.lock().unwrap().get(key).cloned()
    }

    fn language(&self) -> Option<String> {
        self.language.lock().unwrap().clone()
    }

    fn leave(&self, url: &str, ticket: &str) {
        *self.left.lock().unwrap() = Some((url.to_owned(), ticket.to_owned()));
    }

    fn post_away(&self, url: &str, name: &str, value: &str, ticket: &str) {
        *self.posted.lock().unwrap() = Some([url, name, value, ticket].map(str::to_owned));
    }

    fn arrival(&self) -> Option<Arrival> {
        self.arrival.lock().unwrap().take()
    }

    fn door(&self) -> Option<crate::Door> {
        self.door.lock().unwrap().clone()
    }

    fn door_open(&self, url: Option<&str>) {
        *self.door.lock().unwrap() = None;
        *self.gone.lock().unwrap() = url.map(str::to_owned);
    }

    fn notices(&self, on: crate::notify::OnHere) {
        on(self.here.lock().unwrap().clone().unwrap_or(Here::Cannot));
    }

    fn show_notices(&self, key: &str, on: crate::notify::OnHere) {
        let mut asked = self.asked_to_show.lock().unwrap();
        asked.1 = Some(key.to_owned());
        let here = asked.0.clone().unwrap_or(Here::Cannot);
        *self.here.lock().unwrap() = Some(here.clone());
        on(here);
    }

    fn hide_notices(&self) {
        *self.here.lock().unwrap() = Some(Here::Off);
    }

    fn opened(&self) -> Option<String> {
        self.opened.lock().unwrap().take()
    }

    fn page(&self, light: bool, lang: Lang) {
        *self.page.lock().unwrap() = Some((light, lang));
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
fn a_sign_in_with_the_provider_and_its_way_back() {
    let ctx = egui::Context::default();
    let last = |fake: &Fake| {
        let asked = fake.asked.lock().unwrap();
        let mut sent = asked.iter().rev();
        let call = sent.find(|c| c.path == "/v1/auth/oidc/finish").unwrap();
        serde_json::from_str::<serde_json::Value>(call.body.as_deref().unwrap()).unwrap()
    };
    let refuse = |fake: &Fake, detail: &str| {
        let message = serde_json::json!({ "detail": detail }).to_string();
        let failure = Failure {
            status: 401,
            message,
        };
        fake.answer("/v1/auth/oidc/finish", Err(failure));
    };
    let back = |code: Option<&str>| {
        let fake = server();
        *fake.arrival.lock().unwrap() = Some(Arrival {
            ticket: "ticket-1".into(),
            state: "state-1".into(),
            code: code.map(str::to_owned),
        });
        fake
    };

    // Going there: the page is left, with the ticket kept.
    let fake = server();
    fake.ok(
        "/v1/auth/oidc/start",
        serde_json::json!({ "url": "https://sso.example.com/?x", "ticket": "ticket-1" }),
    );
    let mut dashboard = Dashboard::new(fake.clone());
    dashboard.sign_in_with_provider();
    frame(&ctx, &mut dashboard);
    assert_eq!(
        fake.left.lock().unwrap().clone().unwrap(),
        ("https://sso.example.com/?x".into(), "ticket-1".into())
    );
    assert!(dashboard.form.sending);

    // Back: the account asks for a code, then the session opens.
    let fake = back(Some("code-1"));
    fake.device.lock().unwrap().replace("hxd_mine".into());
    refuse(&fake, "a code from the authenticator app is required");
    signed(&fake);
    let mut dashboard = Dashboard::new(fake.clone());
    assert_eq!(
        last(&fake),
        serde_json::json!({ "ticket": "ticket-1", "state": "state-1",
            "authorization_code": "code-1", "device": "hxd_mine" })
    );
    frame(&ctx, &mut dashboard);
    assert!(dashboard.form.needs_code && !dashboard.signed_in());
    fake.ok(
        "/v1/auth/oidc/finish",
        serde_json::json!({ "token": "hxs_secret",
            "session": {"id": "ses_1", "expires_at": "2026-12-21T00:00:00Z"},
            "user": {"id": "usr_1", "email": "max@example.com", "name": "Max",
                "role": "owner", "created_at": "2026-01-01T00:00:00Z"} }),
    );
    dashboard.form.code = " 123456 ".into();
    dashboard.finish_with_code();
    assert_eq!(
        last(&fake),
        serde_json::json!({ "ticket": "ticket-1", "code": "123456", "device": "hxd_mine" })
    );
    frame(&ctx, &mut dashboard);
    assert!(dashboard.signed_in());
    assert_eq!(dashboard.form.ticket, None);

    // Refused: what it says, and the password again.
    let fake = back(Some("code-1"));
    refuse(&fake, "ask an admin for an account");
    let mut dashboard = Dashboard::new(fake.clone());
    frame(&ctx, &mut dashboard);
    let form = &dashboard.form;
    assert_eq!(form.error.as_deref(), Some("ask an admin for an account"));
    assert!(form.ticket.is_none() && !form.needs_code && !form.sending);

    // Nobody signed in there: nothing is asked of the server.
    let fake = back(None);
    let dashboard = Dashboard::new(fake.clone());
    assert!(dashboard.form.error.is_some());
    assert!(fake.paths().is_empty());

    // Signed in already: taken out of the address, and not used.
    let fake = back(Some("code-1"));
    fake.kept.lock().unwrap().replace("hxs_secret".into());
    let _dashboard = Dashboard::new(fake.clone());
    assert!(fake.arrival.lock().unwrap().is_none());
    assert!(!fake.paths().contains(&"/v1/auth/oidc/finish".to_owned()));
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
            "environments": [{ "name": "production" }, { "name": "staging" }], "domains": []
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
fn an_application_is_the_files_of_this_device() {
    use crate::files::{Choosing, Chosen};

    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let archive = |name: &str| {
        Some(Chosen {
            names: vec![name.to_owned()],
            bytes: 2_621_440,
        })
    };
    let fits_all = |d: &mut Dashboard| {
        for lang in Lang::ALL {
            d.set_lang(lang);
            frame_at(&ctx, d, 320.0);
            let used = frame_at(&ctx, d, 320.0);
            assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
        }
        d.set_lang(Lang::En);
    };
    // A new one: made, then sent, then deployed.
    let none = serde_json::json!({ "connected": false, "app": null, "install_url": null,
        "obstacle": null, "from": null });
    fake.ok("/v1/github", none);
    fake.ok("/v1/repositories/servers", serde_json::json!([]));
    *fake.choosing.lock().unwrap() = Choosing::Touch;
    d.open(Screen::Github);
    fits_all(&mut d);
    *fake.chosen.lock().unwrap() = archive("My_Shop-main.zip");
    fits_all(&mut d);
    fake.ok("/v1/apps", serde_json::json!({}));
    let received = serde_json::json!({ "files": 12, "bytes": 2_600_000,
        "left_out": [".env", "node_modules"] });
    fake.ok("/v1/files/my-shop", received);
    let deploy = "/v1/apps/my-shop/environments/production/deploy";
    fake.ok(deploy, serde_json::json!({}));
    d.create_app_of_files();
    assert!(d.files_form.sending);
    for _ in 0..4 {
        frame_at(&ctx, &mut d, 320.0);
    }
    assert_eq!(
        sent_to(&fake, "POST", "/v1/apps"),
        [serde_json::json!({ "name": "my-shop" })]
    );
    let asked = fake.paths();
    let at = |path: &str| asked.iter().position(|one| one == path);
    let (made, sent) = (at("/v1/apps"), at("/v1/files/my-shop"));
    let deployed = at(deploy);
    assert!(
        made < sent && sent < deployed && made.is_some(),
        "{asked:?}"
    );
    assert!(!d.files_form.sending && fake.chosen.lock().unwrap().is_none());
    assert_eq!(d.screen, Screen::App("my-shop".into()));
    let (good, said) = d.said.clone().unwrap();
    assert!(good && said.contains(".env, node_modules"), "{said}");

    // Others, for one that is there.
    let shop = serde_json::json!({
        "id": "app_1", "name": "shop", "repository": null, "branch": "main", "mode": null,
        "environments": [{ "name": "production" }], "domains": [],
        "files": { "name": "shop.zip", "commit": "a".repeat(40), "files": 12, "bytes": 2_600_000,
            "sent_at": "2026-12-28T10:00:00Z" }
    });
    fits("AppFiles", &shop["files"]);
    fake.ok("/v1/apps/shop", shop);
    d.open(Screen::App("shop".into()));
    frame_at(&ctx, &mut d, 320.0);
    d.open_tab(AppTab::Settings);
    fits_all(&mut d);
    assert!(fake.choose_at.lock().unwrap().is_some());
    *fake.chosen.lock().unwrap() = archive("shop.tar.gz");
    // Refused: they stay chosen, to try again.
    let refused = serde_json::json!({ "detail": "it holds nothing" }).to_string();
    fake.answer(
        "/v1/files/shop",
        Err(Failure {
            status: 400,
            message: refused,
        }),
    );
    d.send_files("shop");
    fits_all(&mut d);
    assert!(!d.files_form.sending && fake.chosen.lock().unwrap().is_some());
    assert_eq!(d.said, Some((false, "it holds nothing".to_owned())));
    d.open(Screen::Apps);
    frame_at(&ctx, &mut d, 320.0);
    // Nothing is left that chooses on another page.
    assert!(fake.choose_at.lock().unwrap().is_none());
    assert!(fake.chosen.lock().unwrap().is_none());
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
fn a_request_that_failed_is_found_with_what_was_written_about_it() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let (trace, long) = ("a".repeat(32), "/pay/".repeat(30));
    let asked = |path: &str, status: u16, unanswered: bool, took: f64| {
        serde_json::json!({
            "trace_id": trace, "span_id": "b", "parent_span_id": null, "method": "POST",
            "host": "shop.example.com", "path": path, "status": status, "unanswered": unanswered,
            "started_at": "2026-12-20T18:00:01Z", "took_ms": took, "upstream": null,
            "request_id": null
        })
    };
    let all = "/v1/apps/shop/traces?limit=100";
    let shown = [
        asked("/pay", 500, false, 12.4),
        asked(&long, 502, true, 30_010.0),
    ];
    fake.ok(all, serde_json::json!(shown));
    d.open_tab(AppTab::Requests);
    frame(&ctx, &mut d);
    assert!(matches!(&d.requests.all, Load::Loaded(all) if all.len() == 2));

    fake.ok(
        "/v1/apps/shop/traces?limit=100&failed=true&path=%2Fpay",
        serde_json::json!(shown[..1]),
    );
    d.requests.which = requests::Which::Failed;
    d.requests.path = " /pay ".into();
    d.ask_requests();
    frame(&ctx, &mut d);
    assert!(matches!(&d.requests.all, Load::Loaded(all) if all[0].status == 500));

    let line = serde_json::json!({
        "seq": 1, "at": "2026-12-20T18:00:01Z", "instance": null, "line": long
    });
    let one = format!("/v1/apps/shop/traces/{trace}");
    fake.ok(
        &one,
        serde_json::json!({ "trace_id": trace, "spans": shown, "logs": [line] }),
    );
    let listed = d.requests.all.clone();
    d.follow_request(&trace);
    for lang in Lang::ALL {
        d.set_lang(lang);
        frame_at(&ctx, &mut d, 320.0);
        let used = frame_at(&ctx, &mut d, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
    }
    assert!(matches!(&d.requests.one, Load::Loaded(one) if one.logs.len() == 1));
    // Back to the list, as it was.
    d.requests.one = Load::NotAsked;
    assert_eq!(d.requests.all, listed);
    for lang in Lang::ALL {
        d.set_lang(lang);
        let used = frame_at(&ctx, &mut d, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
    }
    assert_eq!(
        [requests::took(12.4), requests::took(2430.0)],
        ["12 ms", "2.4 s"]
    );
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
fn the_backups_of_an_application_and_how_far_it_is_from_its_objectives() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let backups = |health: &str, error: Option<&str>| {
        serde_json::json!({
            "health": health,
            "policy": { "enabled": true, "every_hours": 6, "keep_last": 7, "keep_daily": 7,
                "keep_weekly": 4, "keep_monthly": 3, "destinations": [] },
            "destinations": ["folder", "bucket"], "next_at": "2026-12-20T21:00:00Z",
            "running": false, "error": error,
            "backups": [{ "name": "app_1-20261220T150000Z-snp_1.hxb",
                "taken_at": "2026-12-20T15:00:00Z", "took_secs": 3, "bytes": 5_242_880,
                "destinations": ["folder", "bucket"] }],
            "restores": [],
            "checks": [{ "backup": "app_1-20261220T150000Z-snp_1.hxb", "destination": "bucket",
                "checked_at": "2026-12-20T16:00:00Z", "took_secs": 9, "volumes": 1, "files": 40,
                "outcome": "passed", "error": null, "held": true }]
        })
    };
    let recovery = serde_json::json!({
        "app": "shop", "days": 30, "last": null,
        "rpo": { "objective_hours": 8, "own": true, "every_hours": 6, "now_secs": 10_800,
            "worst_secs": 90_000, "met": true },
        "rto": { "objective_minutes": 5, "own": true, "last_secs": 540,
            "measured_at": "2026-12-20T16:00:00Z", "by": "check", "worst_secs": 540, "met": false }
    });
    fake.ok("/v1/apps/shop/backups", backups("fine", None));
    fake.ok("/v1/apps/shop/recovery", recovery);
    d.open_tab(AppTab::Backups);
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    let Load::Loaded(known) = &d.backups else {
        panic!("{:?}", d.backups)
    };
    assert_eq!(known.backups.len(), 1);
    let Load::Loaded(recovery) = &d.recovery else {
        panic!("{:?}", d.recovery)
    };
    assert_eq!(
        crate::backups::lost_line(&recovery.rpo),
        "Would be lost now: 3 h 0 min · at worst over 30 days: 1 d 1 h · allowed: 8 h"
    );
    assert_eq!(
        crate::backups::back_line(&recovery.rto),
        "Time to be back: 9 min, at the last restore · allowed: 5 min"
    );

    // Made, or checked, when asked: how it goes is followed.
    let mut making = backups("fine", None);
    making["running"] = true.into();
    fake.ok("/v1/apps/shop/backups", making);
    d.back_up(false);
    frame(&ctx, &mut d);
    assert!(matches!(&d.backups, Load::Loaded(b) if b.running));
    fake.ok("/v1/apps/shop/backups", backups("fine", None));
    d.ask_backups("shop");
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert!(matches!(&d.backups, Load::Loaded(b) if !b.running));
    fake.ok(
        "/v1/apps/shop/backups/check",
        serde_json::json!({ "backup": "x" }),
    );
    d.back_up(true);
    frame(&ctx, &mut d);
    assert!(matches!(&d.said, Some((true, said)) if said.contains("restored aside")));
    assert_eq!(
        last_call(&fake, "/v1/apps/shop/backups/check").method,
        "POST"
    );

    // Every state is drawn; a server without a destination says so.
    for health in [
        "off", "empty", "waiting", "partial", "late", "broken", "failed",
    ] {
        fake.ok("/v1/apps/shop/backups", backups(health, Some("why")));
        d.open_tab(AppTab::Backups);
        frame(&ctx, &mut d);
        assert!(matches!(&d.backups, Load::Loaded(b) if b.health == health));
    }
    for path in ["/v1/apps/shop/backups", "/v1/apps/shop/recovery"] {
        fake.answer(
            path,
            Err(Failure {
                status: 503,
                message: "no backup destination is configured".into(),
            }),
        );
    }
    d.open_tab(AppTab::Backups);
    frame(&ctx, &mut d);
    assert!(matches!(&d.backups, Load::Failed(why) if why.contains("no backup destination")));
    assert_eq!(d.recovery, Load::NotAsked);
}

#[test]
fn the_vulnerabilities_are_shown_looked_up_and_accepted() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let waiver = serde_json::json!({
        "advisory": "GHSA-1", "reason": "never reached", "until": "2027-01-01T00:00:00Z",
        "created_by": null
    });
    let one = |rating: &str, fixed: Option<&str>, waived: serde_json::Value| {
        serde_json::json!({
            "part": { "from": "npm", "name": "minimist", "version": "1.2.5" },
            "advisory": { "id": "GHSA-1", "aliases": ["CVE-1"], "summary": "Prototype pollution",
                "rating": rating, "url": "https://osv.dev/GHSA-1" },
            "fixed": fixed, "since": "2026-12-01T00:00:00Z", "waived": waived
        })
    };
    let run = |parts: Option<usize>, at: Option<&str>, found: Vec<serde_json::Value>| {
        serde_json::json!({
            "environment": format!("{parts:?} {at:?}"), "build": "bld_1", "parts": parts,
            "files": [], "looked_at": at, "vulnerabilities": found
        })
    };
    let at = Some("2026-12-24T04:23:00Z");
    let null = serde_json::Value::Null;
    let found = vec![
        one("critical", Some("1.2.6"), null.clone()),
        one("medium", None, null),
        one("low", None, waiver.clone()),
    ];
    let path = "/v1/apps/shop/vulnerabilities";
    let environments = [
        run(None, None, vec![]),
        run(Some(0), None, vec![]),
        run(Some(3), None, vec![]),
        run(Some(4), at, vec![]),
        run(Some(5), at, found),
    ];
    for (source, environments) in [(None, vec![]), (Some("osv"), environments.to_vec())] {
        let all = serde_json::json!({
            "source": source, "environments": environments, "waivers": [waiver]
        });
        fake.ok(path, all.clone());
        fake.ok("/v1/apps/shop/vulnerabilities/look", all);
        d.open_tab(AppTab::Security);
        frame(&ctx, &mut d);
        frame(&ctx, &mut d);
    }
    assert!(matches!(&d.vulnerabilities, Load::Loaded(v) if v.environments.len() == 5));
    d.waiving = Some(("GHSA-1".into(), "never reached".into()));
    frame(&ctx, &mut d);

    d.look_vulnerabilities_up();
    frame(&ctx, &mut d);
    assert_eq!(d.said, None);
    let waivers = "/v1/apps/shop/vulnerabilities/waivers/GHSA-1";
    fake.answer(waivers, Ok(waiver.to_string()));
    d.waive_vulnerability("GHSA-1", Some("never reached"));
    let call = last_call(&fake, waivers);
    assert_eq!(call.method, "PUT");
    let body: serde_json::Value = serde_json::from_str(call.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "reason": "never reached", "days": 90 })
    );
    frame(&ctx, &mut d);
    assert_eq!(fake.paths().last().map(String::as_str), Some(path));
    // Refused, it is said.
    d.waive_vulnerability("GHSA-1", None);
    assert_eq!(last_call(&fake, waivers).method, "DELETE");
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert!(matches!(&d.said, Some((false, _))), "{:?}", d.said);
}

fn edge_hour(requests: u64) -> serde_json::Value {
    serde_json::json!({
        "requests": requests, "errors": 1, "p50_ms": 25, "p95_ms": 100,
        "cache": { "hits": 8, "stale": 1, "misses": 3, "passed": 0, "refused": 2, "bytes": 4096 }
    })
}

#[test]
fn what_answers_before_an_application_is_shown_and_emptied() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let shown = |policy: serde_json::Value| {
        serde_json::json!({
            "policy": policy, "here": edge_hour(1)["cache"],
            "regions": [{ "region": "paris", "edges": ["p 1"], "hour": edge_hour(12) }]
        })
    };
    // Nothing asked for, then a cache.
    for policy in [serde_json::json!({}), serde_json::json!({ "cache": true })] {
        fake.ok("/v1/apps/shop/edge", shown(policy));
        d.open_tab(AppTab::Metrics);
        frame(&ctx, &mut d);
        frame(&ctx, &mut d);
    }
    assert!(matches!(&d.app_edge, Load::Loaded(e) if e.regions[0].hour.requests == 12));

    let purge = "/v1/apps/shop/edge/purge";
    for (waiting, done) in [(vec![], true), (vec!["p 1"], false)] {
        fake.ok(
            purge,
            serde_json::json!({ "removed": 9, "waiting": waiting }),
        );
        d.empty_cache();
        let call = last_call(&fake, purge);
        assert_eq!(call.method, "POST");
        assert_eq!(call.body.as_deref(), Some(r#"{"everything":true}"#));
        frame(&ctx, &mut d);
        assert!(
            matches!(&d.said, Some((ok, _)) if *ok == done),
            "{:?}",
            d.said
        );
    }
    fake.answer(
        purge,
        Err(Failure {
            status: 403,
            message: "you may not".into(),
        }),
    );
    d.empty_cache();
    frame(&ctx, &mut d);
    assert!(matches!(&d.said, Some((false, why)) if why.contains("may not")));
}

#[test]
fn what_is_called_of_an_application_is_shown_tried_again_and_stopped() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let one = |id: &str, state: &str| {
        serde_json::json!({
            "id": id, "source": "queue", "name": "emails", "path": "/emails", "state": state,
            "attempts": 2, "max_attempts": 5, "timeout_secs": 60,
            "created_at": "2026-12-24T07:00:00Z", "due_at": "2026-12-24T07:01:00Z",
            "started_at": null, "finished_at": null, "status": 503, "error": "answered 503"
        })
    };
    let states = ["waiting", "running", "succeeded", "failed", "cancelled"];
    let all: Vec<_> = states.iter().map(|state| one(state, state)).collect();
    fake.ok("/v1/apps/shop/executions?limit=50", serde_json::json!(all));
    fake.ok(
        "/v1/apps/shop/triggers",
        serde_json::json!({
            "queues": { "emails": { "path": "/emails", "waiting": 3, "running": 1 } },
            "triggers": [{ "schedule": "@hourly", "path": "/clean" }],
            "workflows": { "order": { "steps": [{ "name": "pay", "path": "/pay" }] } }
        }),
    );
    d.open_tab(AppTab::Executions);
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert!(matches!(&d.executions, Load::Loaded(all) if all.len() == 5));
    assert!(matches!(&d.triggers, Load::Loaded(t) if t.queues["emails"].waiting == 3));

    let mut whole = one("failed", "failed");
    whole["payload"] = "é".repeat(5000).into();
    whole["answer"] = "no".into();
    let mut step = one("s", "succeeded");
    step["step"] = "pay".into();
    step["payload"] = "{}".into();
    step["answer"] = serde_json::Value::Null;
    whole["steps"] = serde_json::json!([step]);
    fake.ok("/v1/apps/shop/executions/failed", whole);
    d.open_execution("failed");
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert!(matches!(&d.execution, Load::Loaded(w) if w.steps.len() == 1));

    fake.ok("/v1/apps/shop/executions/failed", one("failed", "waiting"));
    d.change_execution("failed", "retry");
    let call = last_call(&fake, "/v1/apps/shop/executions/failed");
    assert_eq!(call.method, "POST");
    frame(&ctx, &mut d);
    assert!(matches!(&d.said, Some((true, _))));
    fake.answer(
        "/v1/apps/shop/executions/failed",
        Err(Failure {
            status: 409,
            message: "this execution is succeeded".into(),
        }),
    );
    d.change_execution("failed", "retry");
    frame(&ctx, &mut d);
    assert!(matches!(&d.said, Some((false, why)) if why.contains("succeeded")));
}

#[test]
fn a_command_is_run_once_and_followed_to_its_end() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let one = |state: &str| {
        serde_json::json!({
            "id": "exe_1", "source": "asked", "name": "rake db:seed", "path": "$ rake db:seed",
            "state": state, "attempts": 1, "max_attempts": 1, "timeout_secs": 900,
            "created_at": "2026-12-24T07:00:00Z", "due_at": null, "started_at": null,
            "finished_at": null, "status": null, "error": null, "payload": "",
            "answer": (state == "succeeded").then_some("v3: done in 2 s\n12 rows")
        })
    };
    let all = "/v1/apps/shop/executions?limit=50";
    fake.ok(all, serde_json::json!([]));
    d.open_tab(AppTab::Executions);
    frame(&ctx, &mut d);
    // Nothing typed, nothing sent.
    d.run_once();
    let ask = "/v1/apps/shop/executions";
    let sent = |fake: &Fake| {
        let asked = fake.asked.lock().unwrap();
        asked.iter().filter(|call| call.path == ask).count()
    };
    assert_eq!(sent(&fake), 0);
    fake.ok(ask, serde_json::json!([one("waiting")]));
    fake.ok(all, serde_json::json!([one("running")]));
    let path = "/v1/apps/shop/executions/exe_1";
    fake.ok(path, one("running"));
    d.once.command = " rake db:seed ".into();
    d.run_once();
    d.run_once();
    assert_eq!(sent(&fake), 1, "once");
    let body = last_call(&fake, ask).body.unwrap();
    assert_eq!(body, r#"{"command":"rake db:seed"}"#);
    for lang in Lang::ALL {
        d.set_lang(lang);
        frame_at(&ctx, &mut d, 320.0);
        let used = frame_at(&ctx, &mut d, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
    }
    assert_eq!(d.once.followed.as_deref(), Some("exe_1"));
    assert!(d.once.command.is_empty());
    // Two seconds later, it is over: what it wrote is there, and it is left.
    fake.ok(path, one("succeeded"));
    *fake.now.lock().unwrap() += 2.0;
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert!(
        matches!(&d.execution, Load::Loaded(w) if w.answer.as_deref().unwrap().contains("12 rows"))
    );
    assert!(matches!(&d.executions, Load::Loaded(all) if all[0].state == "succeeded"));
    assert_eq!(d.once.followed, None);
    // Refused, it is said, and stays typed.
    let why = "one of your roles does not allow it";
    let refused = Failure {
        status: 403,
        message: why.into(),
    };
    fake.answers.lock().unwrap().remove(ask);
    fake.answer(ask, Err(refused));
    d.once.command = "env".into();
    d.run_once();
    frame(&ctx, &mut d);
    assert!(matches!(&d.said, Some((false, said)) if said.contains(why)));
    assert_eq!((d.once.command.as_str(), d.once.sending), ("env", false));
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
    // `www` in one touch, that leads to it; the other way round, then alone.
    let one = |hostname: &str, to: Option<&str>| {
        let mut one = domain(true, "active");
        one["id"] = hostname.into();
        one["hostname"] = hostname.into();
        one["forwards_to"] = to.into();
        one
    };
    let all = "/v1/apps/shop/domains";
    let long = "a-very-long-name-for-a-shop-that-sells-many-things.example.com";
    fake.ok(
        all,
        serde_json::json!([one("shop.com", None), one(long, None)]),
    );
    d.open_tab(AppTab::Domains);
    frame(&ctx, &mut d);
    for lang in Lang::ALL {
        d.set_lang(lang);
        frame_at(&ctx, &mut d, 320.0);
        let used = frame_at(&ctx, &mut d, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
    }
    let named = |name: &str| {
        let one: crate::model::Domain = serde_json::from_value(one(name, None)).unwrap();
        one.with_www()
    };
    assert_eq!(named("shop.com").as_deref(), Some("www.shop.com"));
    assert_eq!(named("shop.co.uk").as_deref(), Some("www.shop.co.uk"));
    for other in [
        "www.shop.com",
        "blog.shop.com",
        "*.shop.com",
        "a.b.shop.com",
    ] {
        assert_eq!(named(other), None, "{other}");
    }
    let Load::Loaded(list) = d.domains.clone() else {
        panic!("{:?}", d.domains);
    };
    d.add_www("www.shop.com", &list[0]);
    let body = serde_json::json!({ "hostname": "www.shop.com", "forward_to": "shop.com" });
    let posts = |fake: &Fake| {
        let asked = fake.asked.lock().unwrap();
        let posts = asked.iter().filter(|c| c.method == "POST" && c.path == all);
        posts.filter_map(|c| c.body.clone()).collect::<Vec<_>>()
    };
    let last: serde_json::Value = serde_json::from_str(posts(&fake).last().unwrap()).unwrap();
    assert_eq!(last, body);
    let forward = "/v1/apps/shop/domains/www.shop.com/forward";
    fake.ok(forward, one("www.shop.com", Some("shop.com")));
    d.forward_domain("www.shop.com", Some("shop.com"));
    let call = last_call(&fake, forward);
    assert_eq!(
        (call.method, call.body.as_deref()),
        ("PUT", Some(r#"{"to":"shop.com"}"#))
    );
    fake.ok(
        all,
        serde_json::json!([one("shop.com", None), one("www.shop.com", Some("shop.com"))]),
    );
    for _ in 0..3 {
        frame_at(&ctx, &mut d, 320.0);
    }
    fake.answer(forward, Ok(String::new()));
    d.forward_domain("www.shop.com", None);
    assert_eq!(last_call(&fake, forward).method, "DELETE");
    frame(&ctx, &mut d);
    // For another environment, once it is chosen.
    d.domain_env = "staging".into();
    d.new_domain = "next.shop.com".into();
    d.add_domain();
    let body = serde_json::json!({ "hostname": "next.shop.com", "environment": "staging" });
    assert!(fake.asked.lock().unwrap().iter().any(|c| {
        c.body.as_deref().and_then(|b| serde_json::from_str(b).ok()) == Some(body.clone())
    }));
}

#[test]
fn variables_are_written_here() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let production = "/v1/apps/shop/environments/production/variables";
    let staging = "/v1/apps/shop/environments/staging/variables";
    let view = |environment: &str, pending: bool| {
        serde_json::json!({ "environment": environment, "pending": pending, "variables": [
            { "name": "API_TOKEN", "value": null, "secret": true, "inherited": environment != "production", "shared": false, "revoked": false },
            { "name": "A_VARIABLE_WITH_QUITE_A_LONG_NAME_INDEED", "value": "https://example.com/".repeat(20), "secret": false, "inherited": false, "shared": true, "revoked": false },
            { "name": "OLD_KEY", "value": null, "secret": true, "inherited": false, "shared": false, "revoked": true }
        ]})
    };
    let changed = |environment: &str, applied: bool, ignored: &[&str]| {
        let mut answer = view(environment, !applied);
        for (name, value) in [
            ("set", serde_json::json!(["A"])),
            ("unset", serde_json::json!([])),
            ("ignored", serde_json::json!(ignored)),
            ("applied", applied.into()),
        ] {
            answer[name] = value;
        }
        answer
    };
    let sent = |fake: &Fake, path: &str| {
        let call = last_call(fake, path);
        assert_eq!(call.method, "PATCH");
        serde_json::from_str::<serde_json::Value>(call.body.as_deref().unwrap()).unwrap()
    };
    fake.ok(production, view("production", false));
    d.open_tab(AppTab::Variables);
    frame(&ctx, &mut d);
    assert!(matches!(&d.variables, Load::Loaded(v) if v.variables.len() == 3));

    // One, said to be secret.
    fake.ok(production, changed("production", false, &[]));
    d.variable_form.name = " FEED ".into();
    d.variable_form.value = "x=1".into();
    d.variable_form.secret = true;
    d.save_variables(false);
    assert!(d.variable_form.sending);
    frame(&ctx, &mut d);
    assert_eq!(
        sent(&fake, production),
        serde_json::json!({ "set": { "FEED": "x=1" }, "secret": ["FEED"], "apply": false })
    );
    assert!(d.variable_form.name.is_empty() && !d.variable_form.sending);
    assert_eq!(
        d.said,
        Some((true, "Saved: used from the next deployment.".into()))
    );
    assert!(matches!(&d.variables, Load::Loaded(v) if v.pending));

    // A file, applied at once; refused first: what was pasted stays.
    d.variable_form.pasting = true;
    d.variable_form.dotenv = "PORT=1\nA=2".into();
    let refused = Failure {
        status: 400,
        message: r#"{"detail": "line 1 of the .env: no"}"#.into(),
    };
    fake.answer(production, Err(refused));
    d.save_variables(true);
    frame(&ctx, &mut d);
    assert_eq!(d.said, Some((false, "line 1 of the .env: no".into())));
    assert_eq!(d.variable_form.dotenv, "PORT=1\nA=2");
    fake.ok(production, changed("production", true, &["PORT"]));
    d.save_variables(true);
    frame(&ctx, &mut d);
    assert_eq!(
        sent(&fake, production),
        serde_json::json!({ "dotenv": "PORT=1\nA=2", "apply": true })
    );
    let (fine, said) = d.said.clone().unwrap();
    assert!(fine && said.contains("Being deployed") && said.contains("PORT"));
    assert!(d.variable_form.dotenv.is_empty());

    // Another environment, which has its own.
    fake.ok(staging, view("staging", true));
    d.show_variables_of("staging");
    frame(&ctx, &mut d);
    fake.ok(staging, changed("staging", false, &[]));
    d.unset_variable("OLD_KEY");
    frame(&ctx, &mut d);
    assert_eq!(
        sent(&fake, staging),
        serde_json::json!({ "unset": ["OLD_KEY"] })
    );
    fake.ok(staging, changed("staging", true, &[]));
    d.apply_variables();
    assert_eq!(sent(&fake, staging), serde_json::json!({ "apply": true }));
    frame(&ctx, &mut d);

    // What its project gives to all its applications.
    let project = "/v1/organizations/acme/projects/web/variables";
    let Load::Loaded(detail) = &mut d.app else {
        panic!("not loaded")
    };
    (detail.organization, detail.project) = (Some("acme".into()), Some("web".into()));
    let theirs = |applied: Option<bool>| {
        let mut answer = changed("production", applied == Some(true), &[]);
        let answer_is = answer.as_object_mut().unwrap();
        answer_is.remove("environment");
        if applied.is_none() {
            for name in ["set", "unset", "ignored", "applied"] {
                answer_is.remove(name);
            }
        }
        answer["project"] = "web".into();
        answer["apps"] = serde_json::json!(["shop", "an-application-with-a-long-name-indeed"]);
        answer
    };
    fake.ok(project, theirs(None));
    d.show_variables_of(crate::variables::OF_PROJECT);
    frame(&ctx, &mut d);
    assert!(matches!(&d.variables, Load::Loaded(v) if v.apps.len() == 2));
    fake.ok(project, theirs(Some(true)));
    d.variable_form.name = "API_URL".into();
    d.variable_form.value = "https://api.shop.com".into();
    d.save_variables(true);
    frame(&ctx, &mut d);
    assert_eq!(
        sent(&fake, project),
        serde_json::json!({ "set": { "API_URL": "https://api.shop.com" }, "apply": true })
    );

    // On a phone, in every language, whatever the form shows.
    for lang in Lang::ALL {
        d.set_lang(lang);
        for (pasting, from) in [false, true, false, true].into_iter().zip([0, 0, 1, 1]) {
            d.variable_form.pasting = pasting;
            d.variables_env = ["production", crate::variables::OF_PROJECT][from].to_owned();
            frame_at(&ctx, &mut d, 320.0);
            let used = frame_at(&ctx, &mut d, 320.0);
            assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
        }
    }
    d.set_lang(Lang::En);
    d.sign_out();
    assert_eq!(d.variables, Load::NotAsked);
}

/// The first secret shown.
fn listed_now(d: &Dashboard) -> model::SecretInfo {
    let Load::Loaded(listed) = &d.secrets else {
        panic!("not loaded: {:?}", d.secrets);
    };
    listed[0].clone()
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
    let first = listed_now(&d);
    assert!(first.revoked);
    assert_eq!(model::secret_line(&first), "v1 · 1 kept");
    // An older server says neither: nothing is added.
    let older: model::SecretInfo =
        serde_json::from_value(serde_json::json!({"name": "A", "version": 2, "versions": 2}))
            .unwrap();
    assert_eq!(model::secret_line(&older), "v2 · 2 kept");
    // One that leaked: what still holds it is said.
    fake.ok(
        "/v1/apps/shop/secrets/API_TOKEN/revoke",
        serde_json::json!({"name": "API_TOKEN", "versions": [1], "held_by": ["production"]}),
    );
    d.revoke_secret("API_TOKEN", true);
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    let sent = last_call(&fake, "/v1/apps/shop/secrets/API_TOKEN/revoke");
    let sent = (sent.method, sent.body.as_deref().map(str::to_owned));
    assert_eq!(sent, ("POST", Some(r#"{"older":true}"#.to_owned())));
    assert!(matches!(&d.said, Some((false, text)) if text.contains("production")));
    // A wrong value was set: the one before comes back.
    fake.ok(
        "/v1/apps/shop/secrets/API_TOKEN/restore",
        serde_json::json!({"name": "API_TOKEN", "version": 2, "at": ["run"]}),
    );
    d.bring_secret_back("API_TOKEN");
    let back = last_call(&fake, "/v1/apps/shop/secrets/API_TOKEN/restore");
    assert_eq!((back.method, back.body.as_deref()), ("POST", Some("{}")));
    frame(&ctx, &mut d);
    // For the instances alone; then those that the project gives to all.
    d.give_secret(&first, "build", false);
    let sent = last_call(&fake, "/v1/apps/shop/secrets/API_TOKEN").body;
    assert_eq!(sent.as_deref(), Some(r#"{"at":["run"]}"#));
    let Load::Loaded(detail) = &mut d.app else {
        panic!("not loaded")
    };
    (detail.organization, detail.project) = (Some("acme".into()), Some("a-long-name".into()));
    let project = "/v1/organizations/acme/projects/a-long-name/secrets";
    let theirs = serde_json::json!([{"name": "THE_TOKEN_OF_A_PRIVATE_REGISTRY", "version": 3,
        "versions": 3, "replaced": 2, "updated_at": "2026-12-20T18:00:00Z", "updated_by": null,
        "at": ["run"], "revoked": false}]);
    fake.ok(project, theirs);
    d.show_secrets_of(true);
    frame(&ctx, &mut d);
    let one = listed_now(&d);
    d.give_secret(&one, "build", true);
    let sent = last_call(&fake, &format!("{project}/{}", one.name));
    assert_eq!(sent.body.as_deref(), Some(r#"{"at":["run","build"]}"#));
    for lang in Lang::ALL {
        d.set_lang(lang);
        frame_at(&ctx, &mut d, 320.0);
        let used = frame_at(&ctx, &mut d, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
    }
    d.set_lang(Lang::En);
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
    // Two fields that are one for it: what is typed goes to either.
    let twice = output.shapes.iter().find_map(|one| match &one.shape {
        egui::Shape::Text(text) => {
            let text = text.galley.text();
            (text.contains("use of ") && text.contains(" ID ")).then(|| text.to_owned())
        }
        _ => None,
    });
    assert_eq!(twice, None, "{:?}", dashboard.screen);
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

/// The texts given to `t(…)`, `n(…)` in `source`.
fn texts_of(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(next) = source[at..].find("(") {
        let open = at + next;
        at = open + 1;
        // `t(` or `n(`, and not the end of a longer name.
        let Some(name) = open.checked_sub(1).map(|i| bytes[i]) else {
            continue;
        };
        let before = open.checked_sub(2).map(|i| bytes[i]);
        if !matches!(name, b't' | b'n')
            || before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            continue;
        }
        let rest = source[at..].trim_start();
        let Some(rest) = rest.strip_prefix('"') else {
            continue;
        };
        let mut text = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => text.extend(chars.next()),
                c => text.push(c),
            }
        }
        found.push(text);
    }
    found
}

#[test]
fn every_text_has_its_french_and_its_spanish() {
    use crate::i18n::{TEXTS, WORDS};
    let sources = [
        include_str!("backups.rs"),
        include_str!("edge.rs"),
        include_str!("security.rs"),
        include_str!("identities.rs"),
        include_str!("executions.rs"),
        include_str!("lib.rs"),
        include_str!("model.rs"),
        include_str!("more.rs"),
        include_str!("pages.rs"),
        include_str!("ui.rs"),
        include_str!("ui_more.rs"),
        include_str!("ui_pages.rs"),
        include_str!("variables.rs"),
        include_str!("github.rs"),
        include_str!("machines.rs"),
        include_str!("copies.rs"),
        include_str!("address.rs"),
        include_str!("restore.rs"),
        include_str!("channels.rs"),
        include_str!("destination.rs"),
        include_str!("supply.rs"),
        include_str!("joining.rs"),
        include_str!("people.rs"),
        include_str!("places.rs"),
        include_str!("closed.rs"),
        include_str!("provider.rs"),
        include_str!("advice.rs"),
        include_str!("bills.rs"),
        include_str!("disks.rs"),
        include_str!("networks.rs"),
        include_str!("requests.rs"),
        include_str!("gone.rs"),
        include_str!("buckets.rs"),
        include_str!("databases.rs"),
        include_str!("regions.rs"),
        include_str!("registries.rs"),
        include_str!("files.rs"),
        include_str!("images.rs"),
        include_str!("status_pages.rs"),
        include_str!("services.rs"),
        include_str!("approvals.rs"),
        include_str!("cluster.rs"),
        include_str!("deploy.rs"),
        include_str!("extensions.rs"),
        include_str!("incident.rs"),
        include_str!("journal.rs"),
        include_str!("manage.rs"),
        include_str!("me.rs"),
        include_str!("notify.rs"),
        include_str!("offline.rs"),
        include_str!("organizations.rs"),
        include_str!("sending.rs"),
        include_str!("settings.rs"),
        include_str!("welcome.rs"),
        include_str!("web.rs"),
        include_str!("connect.rs"),
        include_str!("../../../apps/hostrix-app/src/lib.rs"),
        include_str!("../../../apps/hostrix-app/src/native.rs"),
    ];
    let used: std::collections::BTreeSet<String> =
        sources.iter().flat_map(|s| texts_of(s)).collect();
    assert!(
        used.len() > 150,
        "the sources were not read: {}",
        used.len()
    );
    assert!(used.contains("Overview") && used.contains("{} selected:"));
    let known: std::collections::BTreeSet<&str> = TEXTS.iter().map(|row| row.0).collect();
    assert_eq!(known.len(), TEXTS.len(), "a text is there twice");
    let missing: Vec<&String> = used
        .iter()
        .filter(|text| !known.contains(text.as_str()))
        .collect();
    assert!(missing.is_empty(), "not translated: {missing:?}");
    let unused: Vec<&&str> = known.iter().filter(|text| !used.contains(**text)).collect();
    assert!(unused.is_empty(), "translated and not used: {unused:?}");
    for (english, french, spanish) in TEXTS.iter().chain(WORDS) {
        assert!(!french.is_empty() && !spanish.is_empty(), "{english}");
        // What is filled in is filled in every language.
        let holes = |text: &str| text.matches("{}").count();
        assert_eq!(holes(english), holes(french), "{english}");
        assert_eq!(holes(english), holes(spanish), "{english}");
        // What is in brackets is a name of the configuration: kept.
        for kept in ["[cluster]", "[alerts]", "[backups]", "HOSTRIX", "API_TOKEN"] {
            if english.contains(kept) {
                assert!(french.contains(kept) && spanish.contains(kept), "{english}");
            }
        }
    }
    assert_eq!(i18n::fill("{} of {}: {}", &["3", "19"]), "3 of 19: ");
    assert_eq!(Lang::from_tag("fr-FR"), Some(Lang::Fr));
    assert_eq!(Lang::from_tag("es_MX"), Some(Lang::Es));
    assert_eq!(Lang::from_tag("EN"), Some(Lang::En));
    assert_eq!(Lang::from_tag("de-DE"), None);
}

#[test]
fn the_language_and_the_colors_are_those_of_the_person() {
    let fake = server();
    // The browser asks for French: French, before anyone chose.
    *fake.language.lock().unwrap() = Some("fr-CA".into());
    let mut dashboard = Dashboard::new(fake.clone());
    assert_eq!(dashboard.lang, Lang::Fr);
    assert!(!dashboard.light);
    let ctx = egui::Context::default();
    frame(&ctx, &mut dashboard);
    assert_eq!(i18n::t("Sign in"), "Se connecter");
    assert_eq!(i18n::tw("owner"), "propriétaire");
    assert_eq!(i18n::tw("a word of the server"), "a word of the server");
    assert_eq!(uptime(90_000), "1 j 1 h");
    assert_eq!(ctx.theme(), egui::Theme::Dark);

    // Chosen: kept by the browser, beyond the tab and the session.
    dashboard.set_lang(Lang::Es);
    dashboard.set_light(true);
    frame(&ctx, &mut dashboard);
    assert_eq!(i18n::t("Sign in"), "Iniciar sesión");
    assert_eq!(ctx.theme(), egui::Theme::Light);
    assert_ne!(ui::muted(), egui::Color32::from_rgb(148, 163, 184));
    // The page around follows, and the whole screen is painted: under the
    // rest, in the colors of the style sheet.
    assert_eq!(*fake.page.lock().unwrap(), Some((true, Lang::Es)));
    let style = include_str!("../web/dashboard.css");
    for (light, hex) in [(false, "#0b1120"), (true, "#f8fafc")] {
        dashboard.set_light(light);
        assert_eq!(first_fill(&ctx, &mut dashboard), hex);
        assert!(style.contains(&format!("background: {hex};")), "{hex}");
    }
    let again = Dashboard::new(fake.clone());
    assert_eq!((again.lang, again.light), (Lang::Es, true));
    assert_eq!(fake.kept("hostrix.lang").as_deref(), Some("es"));
    assert_eq!(fake.kept("hostrix.theme").as_deref(), Some("light"));
    assert!(
        fake.kept.lock().unwrap().is_none(),
        "no credential among them"
    );

    // Back to dark, in English: what the tests of this thread expect.
    dashboard.set_light(false);
    dashboard.set_lang(Lang::En);
    frame(&ctx, &mut dashboard);
    assert_eq!(ctx.theme(), egui::Theme::Dark);
    assert_eq!(i18n::t("Sign in"), "Sign in");
    assert_eq!(ui::muted(), egui::Color32::from_rgb(148, 163, 184));
    // Every letter of every language is in the fonts the page carries. (Its
    // signs, ★ ☆ ● ←, are not: there the browser draws them itself.)
    for (english, french, spanish) in i18n::TEXTS.iter().chain(i18n::WORDS) {
        for text in [english, french, spanish] {
            let font = egui::FontId::proportional(16.0);
            let drawn = ctx.fonts_mut(|fonts| fonts.has_glyphs(&font, text));
            assert!(drawn, "a letter of {text:?} cannot be drawn");
        }
    }
}

/// The color of the first shape of a frame, when it covers the screen.
fn first_fill(ctx: &egui::Context, dashboard: &mut Dashboard) -> String {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 640.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        ..egui::RawInput::default()
    };
    let mut output = ctx.run_ui(input, |ui| dashboard.show(ui));
    output.textures_delta.clear();
    match &output.shapes[0].shape {
        egui::Shape::Rect(rect) if rect.rect.contains_rect(screen) => {
            let [r, g, b, a] = rect.fill.to_array();
            assert_eq!(a, 255, "the page is opaque");
            format!("#{r:02x}{g:02x}{b:02x}")
        }
        other => panic!("the screen is not painted first: {other:?}"),
    }
}

/// Signed in, with three applications.
fn with_apps(fake: &Arc<Fake>) -> (Dashboard, egui::Context) {
    signed(fake);
    fake.ok(
        "/v1/apps",
        serde_json::json!([
            {"id": "app_1", "name": "shop", "repository": "max/shop", "branch": "main", "mode": "native"},
            {"id": "app_2", "name": "blog", "repository": null, "branch": "main", "mode": null},
            {"id": "app_3", "name": "api", "repository": "max/backend", "branch": "release", "mode": null}
        ]),
    );
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    dashboard.form.email = "max@example.com".into();
    dashboard.form.password = "x".into();
    dashboard.sign_in();
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    (dashboard, ctx)
}

#[test]
fn favorites_come_first_and_several_applications_are_acted_on_at_once() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    dashboard.open(Screen::Apps);
    frame(&ctx, &mut dashboard);
    let names = |d: &Dashboard| -> Vec<String> {
        d.apps_in_order().iter().map(|a| a.name.clone()).collect()
    };
    assert_eq!(names(&dashboard), ["api", "blog", "shop"]);
    dashboard.toggle_favorite("shop");
    assert_eq!(names(&dashboard), ["shop", "api", "blog"]);
    assert!(dashboard.is_favorite("shop") && !dashboard.is_favorite("blog"));
    assert_eq!(fake.kept("hostrix.favorites").as_deref(), Some("shop"));
    // Kept by the browser: there at the next visit.
    assert!(Dashboard::new(fake.clone()).is_favorite("shop"));
    dashboard.toggle_favorite("blog");
    assert_eq!(fake.kept("hostrix.favorites").as_deref(), Some("blog,shop"));
    dashboard.toggle_favorite("blog");
    dashboard.toggle_favorite("shop");
    assert_eq!(fake.kept("hostrix.favorites"), None);

    // Two ticked, restarted together: one accepted, one refused.
    dashboard.act_on_selected("restart");
    assert!(dashboard.grouped_progress().is_none(), "nothing is ticked");
    dashboard.toggle_selected("shop");
    dashboard.toggle_selected("blog");
    dashboard.toggle_selected("api");
    dashboard.toggle_selected("api");
    fake.ok("/v1/apps/shop/restart", serde_json::json!({"version": 3}));
    fake.answer(
        "/v1/apps/blog/restart",
        Err(Failure {
            status: 409,
            message: r#"{"detail": "nothing is deployed"}"#.into(),
        }),
    );
    dashboard.act_on_selected("restart");
    assert_eq!(dashboard.grouped_progress(), Some(("restart", 2)));
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.grouped_progress(), None);
    assert_eq!(
        dashboard.said,
        Some((
            false,
            "1 restart(s) asked. Refused: blog: nothing is deployed".into()
        ))
    );
    assert!(dashboard.selected.is_empty());
    assert_eq!(last_call(&fake, "/v1/apps/shop/restart").method, "POST");

    // All of them, deployed.
    dashboard.select_all();
    assert_eq!(dashboard.selected.len(), 3);
    for name in ["shop", "blog", "api"] {
        fake.ok(
            &format!("/v1/apps/{name}/environments/production/deploy"),
            serde_json::json!({"status": "queued"}),
        );
    }
    dashboard.act_on_selected("deploy");
    frame(&ctx, &mut dashboard);
    assert_eq!(
        dashboard.said,
        Some((true, "3 deployment(s) asked.".into()))
    );
    let call = last_call(&fake, "/v1/apps/api/environments/production/deploy");
    assert_eq!((call.method, call.body.as_deref()), ("POST", Some("{}")));
    assert_eq!(call.token.as_deref(), Some("hxs_secret"));
    dashboard.select_all();
    dashboard.select_all();
    assert!(dashboard.selected.is_empty(), "all ticked, then none");
}

#[test]
fn everything_is_searched_from_one_field() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    fake.ok(
        "/v1/nodes",
        serde_json::json!([
            {"name": "paris-1", "state": "online", "instances": 2, "held": null,
             "software": "0.9.0", "last_seen_at": "2026-12-20T18:00:00Z", "labels": {},
             "capacity": {}, "protocol": 1, "registered_at": "2026-12-01T00:00:00Z"}
        ]),
    );
    assert!(dashboard.found().is_empty(), "nothing is searched yet");
    dashboard.search = "sho".into();
    // On the overview, the applications were not asked yet: they are, once.
    dashboard.search_changed();
    dashboard.search_changed();
    frame(&ctx, &mut dashboard);
    assert_eq!(fake.paths().iter().filter(|p| *p == "/v1/apps").count(), 1);
    let found = dashboard.found();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].label.as_str(), found[0].kind, &found[0].screen),
        ("shop", "Application", &Screen::App("shop".into()))
    );
    // By repository or branch, whatever the case; nodes and pages too.
    dashboard.search = "BACKEND".into();
    assert_eq!(dashboard.found()[0].label, "api");
    dashboard.search = "paris".into();
    assert_eq!(dashboard.found()[0].screen, Screen::Nodes);
    dashboard.search = "nuage".into();
    assert_eq!(dashboard.found()[0].screen, Screen::Database);
    dashboard.search = "a".into();
    let kinds: Vec<&str> = dashboard.found().iter().map(|f| f.kind).collect();
    assert_eq!(
        kinds,
        [
            "Application",
            "Application",
            "Application",
            "Node",
            "Page",
            "Page",
            "Page",
            "Page",
            "Page",
            "Page",
            "Page",
            "Page",
            "Page",
            "Page",
            "Page"
        ],
        "applications first, then nodes, then pages"
    );
    // A page is found by its title in the language shown, or in English.
    dashboard.set_lang(Lang::Fr);
    for wanted in ["nœud", "nodes"] {
        dashboard.search = wanted.into();
        let found = dashboard.found();
        assert_eq!(found.last().unwrap().screen, Screen::Nodes, "{wanted}");
        assert_eq!(found.last().unwrap().label, "Nœuds");
    }
    dashboard.set_lang(Lang::En);
    dashboard.search = "zzz".into();
    frame(&ctx, &mut dashboard);
    assert!(dashboard.found().is_empty());
    // Opening what was found ends the search.
    dashboard.search = "run".into();
    let screen = dashboard.found()[0].screen.clone();
    dashboard.open(screen);
    assert_eq!(dashboard.screen, Screen::Runtimes);
    assert!(dashboard.search.is_empty());
}

#[test]
fn the_regions_and_their_machines_are_managed_from_their_page() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let node = |name: &str, machine: serde_json::Value| {
        serde_json::json!({
            "name": name, "state": "online", "held": null, "instances": 2, "machine": machine,
            "capacity": {"cpu_millis": 3000, "memory_mib": 6144, "disk_mib": 40960, "ports": 900}
        })
    };
    let made = serde_json::json!({
        "cpu": "AMD EPYC", "cores": 4, "memory_mib": 8192, "disk_mib": 81920,
        "system": "Debian GNU/Linux 13", "kernel": "6.12"
    });
    let region = |name: &str, state: &str, zones: serde_json::Value| {
        serde_json::json!({
            "id": format!("reg_{name}"), "name": name, "title": "", "country": null,
            "state": state, "version": 3, "zones": zones,
            "free": {"cpu_millis": 3000, "memory_mib": 6144, "disk_mib": 40960, "ports": 900},
            "elsewhere": [node("loose-1", serde_json::Value::Null)]
        })
    };
    let zone = |name: &str, server: bool, nodes: Vec<serde_json::Value>| {
        serde_json::json!({
            "id": format!("zon_{name}"), "name": name, "title": "", "state": "active",
            "version": 1, "server": server, "nodes": nodes,
            "free": {"cpu_millis": 0, "memory_mib": 0, "disk_mib": 0, "ports": 0}
        })
    };
    let all = serde_json::json!([
        region(
            "local",
            "active",
            serde_json::json!([zone("local-a", true, vec![])])
        ),
        region(
            "paris",
            "draining",
            serde_json::json!([zone("a", false, vec![node("p 1", made)])])
        )
    ]);
    fake.ok("/v1/regions", all.clone());
    let edge = |connected: bool, synchronized: bool| {
        serde_json::json!({
            "node": "p 1", "region": "paris", "country": "FR", "connected": connected,
            "synchronized": synchronized, "synchronized_at": null,
            "problems": ["shop.com: no certificate"], "hour": edge_hour(12)
        })
    };
    // The last asked is that shown.
    for one in [edge(false, false), edge(true, false), edge(true, true)] {
        fake.ok("/v1/regions", all.clone());
        fake.ok("/v1/edges", serde_json::json!([one]));
        dashboard.open(Screen::Regions);
        frame(&ctx, &mut dashboard);
    }
    assert!(dashboard.edges[0].synchronized, "{:?}", dashboard.edges);
    let Load::Loaded(regions) = dashboard.regions.clone() else {
        panic!("{:?}", dashboard.regions)
    };
    assert_eq!(
        regions[1].zones[0].nodes[0].machine.as_ref().unwrap().cores,
        4
    );

    let sent = |path: &str| {
        let call = last_call(&fake, path);
        let body = call.body.as_deref().unwrap_or("null");
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        (call.method, body)
    };
    // The country of this server, typed in lowercase.
    dashboard.region_form.editing = Some(("local".into(), "fr ".into(), "b".into()));
    frame(&ctx, &mut dashboard);
    fake.answer("/v1/regions/local", Ok("{}".into()));
    fake.ok("/v1/regions", all.clone());
    dashboard.say_country(&regions[0]);
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.said, Some((true, "Saved.".into())));
    let said = serde_json::json!({"title": "", "country": "FR", "version": 3});
    assert_eq!(sent("/v1/regions/local"), ("PUT", said));
    assert!(dashboard.region_form.editing.is_none());

    // A machine is said to be in a zone.
    dashboard.region_form.moving = Some("p 1".into());
    frame(&ctx, &mut dashboard);
    fake.answer("/v1/nodes/p%201/zone", Ok("{}".into()));
    fake.ok("/v1/regions", all.clone());
    dashboard.move_node("local", "local-a");
    frame(&ctx, &mut dashboard);
    let said = serde_json::json!({"region": "local", "zone": "local-a"});
    assert_eq!(sent("/v1/nodes/p%201/zone"), ("PUT", said));

    // Back in placement; sent twice, asked once; refused, it says why.
    let refused = Failure {
        status: 409,
        message: r#"{"detail": "it takes instances already"}"#.into(),
    };
    fake.answer("/v1/regions/paris/reintegrate", Err(refused));
    dashboard.drain_region("paris", false);
    dashboard.drain_region("paris", false);
    frame(&ctx, &mut dashboard);
    let why = "it takes instances already".to_owned();
    assert_eq!(dashboard.said, Some((false, why)));
    let asked = fake.paths();
    let times = asked.iter().filter(|p| p.ends_with("/reintegrate"));
    assert_eq!(times.count(), 1);
    assert!(!dashboard.region_form.sending);

    // A new region, and a zone in it.
    dashboard.region_form.name = " milan ".into();
    fake.answer("/v1/regions", Ok("{}".into()));
    fake.ok("/v1/regions", all.clone());
    dashboard.create_region();
    dashboard.receive();
    let calls = fake.asked.lock().unwrap();
    let made = calls
        .iter()
        .rfind(|c| c.path == "/v1/regions" && c.method == "POST");
    let body = made.unwrap().body.clone().unwrap();
    drop(calls);
    assert!(body.contains(r#""name":"milan""#) && body.contains(r#""country":null"#));
    dashboard.region_form.editing = Some(("milan".into(), String::new(), " a ".into()));
    fake.answer("/v1/regions/milan/zones", Ok("{}".into()));
    dashboard.create_zone();
    dashboard.receive();
    let zone = serde_json::json!({"name": "a"});
    assert_eq!(sent("/v1/regions/milan/zones"), ("POST", zone));
}

#[test]
fn the_servers_of_the_regions_and_the_link_are_shown() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let region = serde_json::json!([{
        "id": "reg_1", "name": "france", "title": "", "country": "FR", "state": "active",
        "version": 1, "zones": [], "elsewhere": [],
        "free": {"cpu_millis": 0, "memory_mib": 0, "disk_mib": 0, "ports": 0}
    }]);
    let clusters = serde_json::json!([{
        "name": "paris", "region": "france", "state": "online", "connected": true,
        "software": "0.2.0", "protocol": 1, "orders": false, "apps": 3, "nodes": [],
        "capacity": {"cpu_millis": 0, "memory_mib": 0, "disk_mib": 0, "ports": 0},
        "registered_at": "2026-12-01T00:00:00Z", "last_seen_at": "2026-12-20T18:00:00Z",
        "reported_at": "2026-12-20T18:00:00Z"
    }]);
    let link = serde_json::json!({"link": {
        "cluster": "lyon", "region": "france", "control": "cloud.example.com:7443",
        "state": "alone", "since": "2026-12-20T18:00:00Z", "why": "does not answer",
        "waiting": 12, "orders": true
    }});
    fake.ok("/v1/regions", region.clone());
    fake.ok("/v1/clusters", clusters);
    fake.ok("/v1/uplink", link);
    let server = |id: u64, reached: bool| {
        serde_json::json!({
            "id": id, "name": format!("cloud-{id}"), "address": format!("cloud-{id}:7444"),
            "votes": true, "behind": 0, "reached": reached,
        })
    };
    let quorum = serde_json::json!({"quorum": {
        "id": 1, "role": "leader", "term": 3, "leader": 1, "applied": 12, "fence": 9, "spare": 0,
        "members": [server(1, true), server(2, true), server(3, false)],
    }});
    fake.ok("/v1/quorum", quorum);
    dashboard.open(Screen::Regions);
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.clusters[0].apps, 3);
    assert_eq!(dashboard.link.as_ref().unwrap().waiting, 12);
    assert_eq!(dashboard.quorum.as_ref().unwrap().members.len(), 3);
    assert_eq!(dashboard.said, None);
    frame(&ctx, &mut dashboard);
    // The lead is given to another one, once confirmed.
    dashboard.region_form.leading = Some("cloud-2".into());
    frame(&ctx, &mut dashboard);
    fake.answer("/v1/quorum/servers/cloud-2/lead", Ok(String::new()));
    dashboard.give_the_lead();
    dashboard.receive();
    let calls = fake.asked.lock().unwrap();
    let given = calls.iter().rfind(|c| c.path.ends_with("/lead")).unwrap();
    assert_eq!(given.method, "POST");
    drop(calls);

    // A server without `[cluster]`: nothing said, nothing wrong.
    let none = Failure {
        status: 503,
        message: "{}".into(),
    };
    let (mut dashboard, ctx) = with_apps(&fake);
    fake.ok("/v1/regions", region);
    fake.answer("/v1/clusters", Err(none));
    fake.ok("/v1/uplink", serde_json::json!({"link": null}));
    dashboard.open(Screen::Regions);
    frame(&ctx, &mut dashboard);
    assert!(dashboard.clusters.is_empty() && dashboard.link.is_none());
    assert_eq!(dashboard.said, None);
}

#[test]
fn the_disks_are_under_the_machines() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let disk = |name: &str, machine: Option<&str>, attached: bool| {
        serde_json::json!({
            "id": "vol_1", "name": name, "state": "active", "version": 4, "size_mib": 2048,
            "machine": machine, "attached": attached, "host": "server", "note": null,
            "device": format!("/dev/disk/by-id/virtio-{name}"),
            "created_at": "2026-12-23T18:00:00Z",
        })
    };
    let disks = "/v1/organizations/acme/disks";
    let show = |all: serde_json::Value| fake.ok(disks, all);
    let organization = serde_json::json!([{
        "id": "org_1", "name": "acme", "title": "acme", "created_at": "2026-12-23T18:00:00Z",
        "quotas": {}
    }]);
    fake.ok("/v1/organizations", organization);
    fake.ok("/v1/machine-images", serde_json::json!([]));
    fake.ok("/v1/machine-hosts", serde_json::json!([]));
    fake.ok("/v1/organizations/acme/machines", serde_json::json!([]));
    show(serde_json::json!([
        disk("data", None, false),
        disk("logs", Some("web"), true)
    ]));
    dashboard.open(Screen::Machines);
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    let Load::Loaded(all) = dashboard.machines.disks.clone() else {
        panic!("{:?}", dashboard.machines.disks)
    };
    assert!(all.iter().all(crate::disks::Disk::settled));
    let sent = |path: &str| {
        let call = last_call(&fake, path);
        let body = call.body.as_deref().unwrap_or("null");
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        (call.method, body)
    };

    dashboard.machines.disk.attaching = Some("data".into());
    frame(&ctx, &mut dashboard);
    let attach = format!("{disks}/data/attach");
    fake.answer(&attach, Ok("{}".into()));
    show(serde_json::json!([disk("data", Some("web"), false)]));
    dashboard.attach_disk("web");
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    let body = serde_json::json!({ "machine": "web" });
    assert_eq!(sent(&attach), ("POST", body));
    assert!(dashboard.machines.disk.attaching.is_none());
    let Load::Loaded(now) = dashboard.machines.disks.clone() else {
        panic!("{:?}", dashboard.machines.disks)
    };
    assert!(!now[0].settled(), "it is read again until it is there");

    let one = format!("{disks}/data");
    dashboard.machines.disk.growing = Some(("data".into(), "3,5".into()));
    frame(&ctx, &mut dashboard);
    fake.answer(&one, Ok("{}".into()));
    dashboard.grow_disk(&all[0]);
    frame(&ctx, &mut dashboard);
    let body = serde_json::json!({ "size_mib": 3584, "version": 4 });
    assert_eq!(sent(&one), ("PUT", body));

    let detach = format!("{disks}/data/detach");
    fake.answer(&detach, Ok("{}".into()));
    dashboard.ask_disk("data", "detach");
    frame(&ctx, &mut dashboard);
    assert_eq!(sent(&detach).0, "POST");

    // Its snapshots, not those of a machine of the same name.
    let kept = format!("{one}/snapshots");
    let taken = serde_json::json!([{ "name": "first", "taken_at": "2026-12-23T18:00:00Z" }]);
    fake.ok(&kept, taken);
    dashboard.open_disk_snapshots("data");
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    let open = dashboard.machines.snapshots.as_mut().unwrap();
    assert!(matches!(&open.all, Load::Loaded(all) if all.len() == 1));
    open.restoring = Some("first".into());
    let back = format!("{kept}/first/restore");
    fake.answer(&back, Ok(String::new()));
    dashboard.restore_snapshot();
    frame(&ctx, &mut dashboard);
    assert_eq!(sent(&back).0, "POST");

    dashboard.machines.snapshots = None;
    dashboard.machines.disk.removing = Some("data".into());
    frame(&ctx, &mut dashboard);
    fake.answer(&one, Ok("{}".into()));
    dashboard.remove_disk();
    dashboard.receive();
    assert_eq!(sent(&one).0, "DELETE");

    dashboard.machines.disk.name = " more ".into();
    dashboard.machines.disk.size = "2".into();
    fake.answer(disks, Ok("{}".into()));
    dashboard.create_disk();
    dashboard.receive();
    let calls = fake.asked.lock().unwrap();
    let made = calls
        .iter()
        .rfind(|c| c.path == disks && c.method == "POST");
    let body: serde_json::Value =
        serde_json::from_str(made.unwrap().body.as_deref().unwrap()).unwrap();
    let expected = serde_json::json!({ "name": "more", "size_mib": 2048, "machine": null });
    assert_eq!(body, expected);
}

#[test]
fn the_private_networks_are_under_the_machines() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let organization = serde_json::json!([{
        "id": "org_1", "name": "acme", "title": "acme", "created_at": "2026-12-23T18:00:00Z",
        "quotas": {}
    }]);
    let subnets =
        serde_json::json!([{ "name": "main", "range": "10.0.0.0/24", "router": "10.0.0.1" }]);
    let network = |members: serde_json::Value| {
        serde_json::json!([{
            "id": "net_1", "name": "office", "state": "active", "version": 7,
            "range": "10.0.0.0/16", "subnets": subnets, "routes": [], "members": members,
            "names": [{ "name": "api", "to": "web" }],
            "peers": [{ "name": "phone", "address": "10.0.0.9", "groups": ["default"],
                "key": "k", "endpoint": null, "heard_secs": 5, "from": "192.0.2.7:9" }],
            "vpn": { "link": "k@paris.example.com:51820/10.0.0.0/16", "open": true, "note": null },
            "entrances": [{ "name": "ssh", "listen": "0.0.0.0:20022", "protocol": "tcp",
                "to": "web", "port": 22, "from": [], "open": true, "note": null,
                "machines": [{ "machine": "web", "answers": false }] }],
            "groups": [{ "name": "default",
                "inbound": [{ "protocol": "any", "ports": null, "with": "group:default" }],
                "outbound": [{ "protocol": "any", "ports": null, "with": "any" }] }],
        }])
    };
    let all = "/v1/organizations/acme/networks";
    let web = serde_json::json!([{
        "machine": "web", "address": "10.0.0.2", "subnet": "main", "groups": ["default"],
        "name": "web.internal", "plugged": false, "note": "on its way",
    }]);
    fake.ok("/v1/organizations", organization);
    for none in ["machine-images", "machine-hosts"] {
        fake.ok(&format!("/v1/{none}"), serde_json::json!([]));
    }
    for none in ["machines", "disks"] {
        let path = format!("/v1/organizations/acme/{none}");
        fake.ok(&path, serde_json::json!([]));
    }
    fake.ok(all, network(web.clone()));
    dashboard.open(Screen::Machines);
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    let Load::Loaded(read) = dashboard.machines.networks.clone() else {
        panic!("{:?}", dashboard.machines.networks)
    };
    assert_eq!(read[0].members[0].name, "web.internal");
    let sent = |path: &str| {
        let call = last_call(&fake, path);
        let body = call.body.as_deref().unwrap_or("null");
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        (call.method, body)
    };

    // A rule more: the rest is sent as it was read, with its version.
    let one = format!("{all}/office");
    dashboard.machines.network.ruling = Some(("office".into(), "default".into()));
    dashboard.machines.network.rule = "tcp:443".into();
    frame(&ctx, &mut dashboard);
    let mut changed = read[0].clone();
    let rule = crate::networks::Rule::typed("tcp:443").unwrap();
    changed.groups[0].inbound.push(rule);
    let entrance = crate::networks::Entrance {
        name: "web".into(),
        listen: "0.0.0.0:20080".into(),
        ..read[0].entrances[0].clone()
    };
    dashboard.machines.network.opening = Some(("office".into(), entrance.clone()));
    frame(&ctx, &mut dashboard);
    changed.entrances.push(entrance);
    fake.answer(&one, Ok("{}".into()));
    dashboard.change_network(&changed);
    dashboard.receive();
    let (method, body) = sent(&one);
    assert_eq!((method, &body["version"]), ("PUT", &7.into()));
    assert_eq!(body["subnets"], subnets);
    let rule = serde_json::json!({ "protocol": "tcp", "ports": "443", "with": "any" });
    assert_eq!(body["groups"][0]["inbound"][1], rule);
    let entrance = serde_json::json!({
        "name": "web", "listen": "0.0.0.0:20080", "protocol": "tcp", "to": "web", "port": 22,
        "from": [],
    });
    assert_eq!(body["entrances"][1], entrance);
    assert_eq!(body["names"][0]["to"], "web");
    assert!(dashboard.machines.network.ruling.is_none());

    let member = format!("{one}/members/web");
    for (is_in, method) in [(true, "PUT"), (false, "DELETE")] {
        dashboard.machines.network.joining = Some("office".into());
        frame(&ctx, &mut dashboard);
        fake.answer(&member, Ok("{}".into()));
        dashboard.member("office", "web", is_in);
        dashboard.receive();
        assert_eq!(sent(&member).0, method);
    }

    // Another network, then a phone: what is for it is shown until closed.
    let peers = format!("{one}/peers");
    let link = "k@tokyo.example.com:51820/10.2.0.0/16";
    let file = "[Interface]\nPrivateKey = abc\n";
    for (name, linked, answer) in [
        ("tokyo", true, "{\"file\":null}".to_owned()),
        (
            "laptop",
            false,
            serde_json::json!({ "file": file }).to_string(),
        ),
    ] {
        let form = &mut dashboard.machines.network;
        form.welcoming = Some(("office".into(), linked));
        form.peer = format!(" {name} ");
        form.link = link.into();
        frame(&ctx, &mut dashboard);
        fake.answer(&peers, Ok(answer));
        dashboard.welcome();
        dashboard.receive();
        let mut expected = serde_json::json!({ "name": name });
        if linked {
            expected["link"] = link.into();
        }
        assert_eq!(sent(&peers), ("POST", expected));
        let shown = (!linked).then(|| (name.to_owned(), file.to_owned()));
        assert_eq!(dashboard.machines.network.given, shown);
        assert!(dashboard.machines.network.welcoming.is_none());
    }
    frame(&ctx, &mut dashboard);
    let phone = format!("{peers}/phone");
    fake.answer(&phone, Ok("{}".into()));
    dashboard.dismiss("office", "phone");
    dashboard.receive();
    assert_eq!(sent(&phone).0, "DELETE");
    assert!(dashboard.machines.network.given.is_some());

    dashboard.machines.network.removing = Some("office".into());
    frame(&ctx, &mut dashboard);
    fake.answer(&one, Ok("{}".into()));
    dashboard.remove_network();
    dashboard.receive();
    assert_eq!(sent(&one).0, "DELETE");

    dashboard.machines.network.name = " more ".into();
    fake.answer(all, Ok("{}".into()));
    dashboard.create_network();
    dashboard.receive();
    let calls = fake.asked.lock().unwrap();
    let mut calls = calls.iter();
    let made = calls.rfind(|c| c.path == all && c.method == "POST");
    let body = made.unwrap().body.as_deref().unwrap();
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    let expected = serde_json::json!({ "name": "more", "range": "10.0.0.0/16" });
    assert_eq!(body, expected);
}

#[test]
fn a_rule_is_read_as_it_is_told() {
    use crate::networks::Rule;
    for rule in [
        "tcp:443",
        "udp:8000-8100 group:web",
        "icmp 10.0.1.0/24",
        "any",
    ] {
        assert_eq!(Rule::typed(rule).unwrap().told(), rule);
    }
    for wrong in ["", "gre", "tcp:443 a b"] {
        assert!(Rule::typed(wrong).is_none(), "{wrong}");
    }
}

#[test]
fn a_copy_is_made_then_put_back() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let at = ["2026-12-23T18:00:00Z", "2026-12-22T18:00:00Z"];
    let copies = |doing: Option<&str>| {
        let of = |id: &str, kind: &str, name: &str| {
            serde_json::json!({
                "id": id, "kind": kind, "name": name, "bytes": 2048,
                "copies": [{ "at": at[0], "places": ["near"] }, { "at": at[1], "places": ["near"] }],
                "same_at": at[0], "doing": doing, "error": null, "proved_at": at[0],
                "proof_error": null, "restored_at": null, "restore_error": "no room",
            })
        };
        serde_json::json!([of("vol_1", "disk", "data"), of("bkt_1", "bucket", "photos")])
    };
    let organization = serde_json::json!([{
        "id": "org_1", "name": "acme", "title": "acme", "created_at": "2026-12-23T18:00:00Z",
        "quotas": {}
    }]);
    let all = "/v1/organizations/acme/copies";
    // Asked by each of the two pages.
    fake.ok("/v1/organizations", organization.clone());
    fake.ok("/v1/organizations", organization);
    for none in ["machine-images", "machine-hosts"] {
        fake.ok(&format!("/v1/{none}"), serde_json::json!([]));
    }
    for none in ["machines", "disks", "networks", "buckets", "object-keys"] {
        let path = format!("/v1/organizations/acme/{none}");
        fake.ok(&path, serde_json::json!([]));
    }
    fake.ok(all, copies(None));
    dashboard.open(Screen::Machines);
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    assert!(matches!(&dashboard.copies.all, Load::Loaded(all) if all.len() == 2));

    let one = format!("{all}/vol_1");
    fake.answer(&one, Ok("{}".into()));
    fake.ok(all, copies(Some("copying")));
    dashboard.copy_now("vol_1");
    frame(&ctx, &mut dashboard);
    assert_eq!(last_call(&fake, &one).method, "POST");
    frame(&ctx, &mut dashboard);
    let Load::Loaded(now) = &dashboard.copies.all else {
        panic!("{:?}", dashboard.copies.all)
    };
    assert_eq!(now[0].doing.as_deref(), Some("copying"));

    // The one of the day before.
    dashboard.copies.restoring = Some(("vol_1".into(), Some(at[1].into())));
    frame(&ctx, &mut dashboard);
    let back = format!("{one}/restore");
    fake.answer(&back, Ok("{}".into()));
    dashboard.restore_copy();
    frame(&ctx, &mut dashboard);
    let sent = last_call(&fake, &back).body.unwrap();
    let sent: serde_json::Value = serde_json::from_str(&sent).unwrap();
    assert_eq!(sent, serde_json::json!({ "at": at[1] }));
    assert!(dashboard.copies.restoring.is_none());

    // Under the buckets too; and said when nothing is copied.
    let off = Failure {
        status: 503,
        message: "nothing is copied elsewhere".into(),
    };
    for _ in 0..3 {
        fake.answer(all, Err(off.clone()));
    }
    dashboard.open(Screen::Buckets);
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    assert!(dashboard.copies.off);
}

#[test]
fn a_service_is_read_installed_updated_and_removed_on_its_page() {
    use crate::services::Purpose;
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let organization = serde_json::json!([{
        "id": "org_1", "name": "acme", "title": "acme", "created_at": "2026-12-23T18:00:00Z",
        "quotas": {}
    }]);
    let words = |text: &str| serde_json::json!({ "en": text, "fr": text, "es": text });
    let service = |version: &str| {
        serde_json::json!({
            "format": 1, "name": "notes", "version": version, "title": "Notes",
            "category": "notes", "about": words("Keeps notes"), "site": "https://example.org",
            "licence": "MIT", "databases": [{ "engine": "postgresql", "secret": "DATABASE_URL" }],
            "settings": [
                { "name": "THEME", "about": words("Colours"), "default": "dark" },
                { "name": "KEY", "about": words("A key"), "generate": 32 },
                { "name": "SITE", "about": words("Where"), "fill": "url" },
                { "name": "MAIL", "about": words("Whose") }
            ],
            "first": words("Open it"), "publisher": "acme", "versions": [version]
        })
    };
    let catalog = serde_json::json!({
        "services": [service("1.1.0")],
        "infrastructures": [{
            "format": 1, "name": "team", "title": words("A team"), "about": words("Several"),
            "parts": [{ "name": "notes", "service": "notes" }]
        }],
        "troubles": { "other": "it does not answer" }
    });
    let read = |version: &str| {
        let mut read = service(version);
        read["digest"] = "d1".into();
        read["files"] = serde_json::json!({ "Dockerfile": "FROM x" });
        read["report"] = serde_json::json!({ "refused": [], "points": [
            { "kind": "image", "image": "docker.io/acme/notes" },
            { "kind": "runs", "command": "make" },
            { "kind": "keeps", "volume": "data", "path": "/data" },
            { "kind": "database", "engine": "postgresql" },
            { "kind": "memory", "mib": 128 }, { "kind": "called" }
        ] });
        read
    };
    let one = |state: &str| {
        let before = serde_json::json!({ "version": "0.9.0", "at": "2026-12-23T18:00:00Z" });
        serde_json::json!({
            "id": "inl_1", "name": "mine", "app": "app_1", "service": "notes", "title": "Notes",
            "infrastructure": null, "publisher": "acme", "version": "1.0.0", "newer": "1.1.0",
            "state": state, "error": "1.0.1 did not start", "databases": [], "before": before,
            "url": "https://mine.example.org", "created_at": "2026-12-23T18:00:00Z"
        })
    };
    let all = "/v1/organizations/acme/installations";
    fake.ok("/v1/catalog", catalog);
    fake.answer("/v1/organizations", Ok(organization.to_string()));
    let projects = r#"[{"name": "tools"}, {"name": "web"}]"#;
    fake.answer("/v1/organizations/acme/projects", Ok(projects.into()));
    fake.answer(all, Ok("[]".into()));
    dashboard.open(Screen::Services);
    let frames = |dashboard: &mut Dashboard| (0..3).for_each(|_| frame(&ctx, dashboard));
    frames(&mut dashboard);
    let sent = |path: &str, method: &str| -> serde_json::Value {
        let calls = fake.asked.lock().unwrap();
        let mut calls = calls.iter().rev();
        let call = calls.find(|c| c.path == path && c.method == method);
        let call = call.unwrap_or_else(|| panic!("{method} {path}"));
        serde_json::from_str(call.body.as_deref().unwrap_or("null")).unwrap()
    };

    // Read, then installed: that very one.
    fake.ok("/v1/catalog/notes", read("1.1.0"));
    dashboard.read_service("notes", Purpose::Install);
    frames(&mut dashboard);
    dashboard.services.form.name = " mine ".into();
    let typed = &mut dashboard.services.form.settings;
    typed.insert("MAIL".into(), "ada@example.org".into());
    let mut made = one("preparing");
    made["told"] = serde_json::json!({ "KEY": "made" });
    fake.answer(all, Ok(serde_json::json!([made]).to_string()));
    fake.ok(all, serde_json::json!([one("preparing")]));
    dashboard.accept_service();
    assert_eq!(
        sent(all, "POST"),
        serde_json::json!({
            "service": "notes", "version": "1.1.0", "digest": "d1", "name": "mine",
            "project": "tools", "settings": { "MAIL": "ada@example.org" }
        })
    );
    frames(&mut dashboard);
    let settled = |dashboard: &Dashboard, state: &str| matches!(&dashboard.services.all, Load::Loaded(all) if all[0].state == state);
    assert!(settled(&dashboard, "preparing"));
    assert_eq!(dashboard.services.told, [["mine", "KEY", "made"]]);
    assert!(
        dashboard.services.form.settings.is_empty(),
        "nothing typed is kept"
    );

    // Updated, then back with its data.
    let changed = |dashboard: &mut Dashboard, path: &str| {
        fake.answer(path, Ok("{}".into()));
        fake.ok(all, serde_json::json!([one("running")]));
        dashboard.services.form.sending = false;
    };
    fake.ok("/v1/catalog/notes", read("1.1.0"));
    dashboard.read_service("notes", Purpose::Update("mine".into()));
    frames(&mut dashboard);
    let update = format!("{all}/mine/update");
    changed(&mut dashboard, &update);
    dashboard.accept_service();
    let asked = serde_json::json!({ "version": "1.1.0", "digest": "d1" });
    assert_eq!(sent(&update, "POST"), asked);
    frames(&mut dashboard);
    assert!(settled(&dashboard, "running"));
    dashboard.services.form.back = Some(("mine".into(), true));
    frame(&ctx, &mut dashboard);
    let back = format!("{all}/mine/rollback");
    changed(&mut dashboard, &back);
    dashboard.go_back_service();
    assert_eq!(sent(&back, "POST"), serde_json::json!({ "data": true }));
    frames(&mut dashboard);
    let retry = format!("{all}/mine/retry");
    changed(&mut dashboard, &retry);
    dashboard.retry_service("mine");
    sent(&retry, "POST");
    frames(&mut dashboard);

    // Removed, once what goes with it was read.
    let mut whole = one("failed");
    whole["removal"] = serde_json::json!({
        "domains": ["mine.example.org"], "volumes": [{ "name": "data", "bytes": 2048 }],
        "databases": [
            { "engine": "postgresql", "secret": "A", "id": "dbs_1", "name": "mine-db" },
            { "engine": "valkey", "secret": "B", "id": "dbs_2", "name": "shared" }
        ],
        "shared": ["shared"]
    });
    fake.ok(&format!("{all}/mine"), whole);
    dashboard.leave_service("mine");
    frames(&mut dashboard);
    let goes = &dashboard.services.form.removing;
    assert!(matches!(goes, Some((_, Load::Loaded(goes), false)) if goes.volumes.len() == 1));
    let gone = format!("{all}/mine?confirm=mine&keep_data=false");
    fake.answer(
        &gone,
        Err(Failure {
            status: 409,
            message: "it is being removed already".into(),
        }),
    );
    dashboard.remove_service();
    sent(&gone, "DELETE");
    frames(&mut dashboard);
    assert!(matches!(&dashboard.said, Some((false, why)) if why.contains("already")));

    // Several at once.
    let Load::Loaded(catalog) = &dashboard.services.catalog else {
        panic!("the catalogue was read");
    };
    dashboard.services.form.infrastructure = Some(catalog.infrastructures[0].clone());
    dashboard.services.form.name = "office".into();
    frame(&ctx, &mut dashboard);
    changed(&mut dashboard, all);
    dashboard.accept_service();
    assert_eq!(
        sent(all, "POST"),
        serde_json::json!({ "infrastructure": "team", "name": "office", "project": "tools" })
    );
}

#[test]
fn the_databases_have_their_page() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let organization = serde_json::json!([{
        "id": "org_1", "name": "acme", "title": "acme", "created_at": "2026-12-23T18:00:00Z",
        "quotas": {}
    }]);
    let engines = serde_json::json!([{
        "engine": "postgresql", "title": "PostgreSQL", "secret": "DATABASE_URL",
        "series": [{"name": "18", "newest": "18.7"}, {"name": "17", "newest": "17.12"}],
        "min_memory_mib": 256, "min_disk_mib": 1024
    }]);
    let database = |given: bool| {
        let shop = serde_json::json!({
            "app": "app_1", "name": "shop", "secret": "DATABASE_URL", "given": true
        });
        serde_json::json!([{
            "id": "dbs_1", "name": "store", "engine": "postgresql", "engine_version": "17.12",
            "running_version": "17.12", "state": "active", "version": 4,
            "capacity": {"cpu_millis": 1000, "memory_mib": 768, "disk_mib": 5120, "gpus": 0},
            "power": "on", "ready": true, "host": "local-a", "port": 40001, "note": null,
            "apps": if given { vec![shop] } else { Vec::new() },
            "unsaved": "no room left", "newer": ["18.7"],
            "updated": {"from": "17.12", "to": "18.7", "at": "2026-12-23T18:00:00Z",
                "error": "it does not start"},
            "restored": {"to": null, "at": "2026-12-23T18:00:00Z", "error": "damaged"},
            "importing": null, "exported": null,
            "imported": {"from": "a-quite-long-name.eu-central-1.example.com/shop", "at": "2026-12-23T18:00:00Z",
                "tables": 0, "left_out": [], "error": "nobody answers there"},
            "standbys": 1,
            "following": [
                {"server": "node-1", "whole": true, "behind_secs": 1, "at": null, "note": null},
                {"server": "node-2", "whole": true, "behind_secs": null, "at": null, "note": null},
                {"server": "node-3", "whole": false, "behind_secs": null, "at": null, "note": null}
            ],
            "switched": {"from": "local-a", "to": null, "at": "2026-12-23T18:00:00Z",
                "asked": true, "error": "no copy is near"},
            "created_at": "2026-12-23T18:00:00Z"
        }])
    };
    let all = "/v1/organizations/acme/databases";
    fake.answer("/v1/organizations", Ok(organization.to_string()));
    fake.ok("/v1/database-engines", engines);
    fake.answer(all, Ok("[]".into()));
    dashboard.open(Screen::Databases);
    let frames = |dashboard: &mut Dashboard| (0..3).for_each(|_| frame(&ctx, dashboard));
    frames(&mut dashboard);
    assert_eq!(dashboard.databases.engines.len(), 1);
    let sent = |path: &str, method: &str| -> serde_json::Value {
        let calls = fake.asked.lock().unwrap();
        let mut calls = calls.iter().rev();
        let call = calls.find(|c| c.path == path && c.method == method);
        let call = call.unwrap_or_else(|| panic!("{method} {path}"));
        serde_json::from_str(call.body.as_deref().unwrap_or("null")).unwrap()
    };
    dashboard.databases.form.name = " store ".into();
    dashboard.databases.form.series = 1;
    fake.answer(all, Ok("{}".into()));
    fake.ok(all, database(false));
    dashboard.create_database();
    assert_eq!(
        sent(all, "POST"),
        serde_json::json!({
            "name": "store", "engine": "postgresql", "engine_version": "17",
            "size": {"cpu_millis": 1000, "memory_mib": 768, "disk_mib": 5120}
        })
    );
    frames(&mut dashboard);
    assert!(matches!(&dashboard.databases.all, Load::Loaded(all) if all[0].ready));

    // Given, taken back.
    let given = format!("{all}/store/apps/shop");
    dashboard.databases.form.giving = Some(("store".into(), " shop ".into()));
    fake.answer(&given, Ok("{}".into()));
    fake.ok(all, database(true));
    dashboard.give_database();
    frames(&mut dashboard);
    assert_eq!(sent(&given, "PUT"), serde_json::json!({}));
    assert!(matches!(&dashboard.databases.all, Load::Loaded(all) if all[0].apps.len() == 1));
    // To one of its environments alone.
    dashboard.databases.form.giving = Some(("store".into(), "shop".into()));
    dashboard.databases.form.environment = " staging ".into();
    frames(&mut dashboard);
    fake.answer(&given, Ok("{}".into()));
    fake.ok(all, database(true));
    dashboard.give_database();
    frames(&mut dashboard);
    assert_eq!(
        sent(&given, "PUT"),
        serde_json::json!({ "environment": "staging" })
    );
    // A copy, to try things on.
    let copy = format!("{all}/store/copy");
    dashboard.databases.form.copying = Some(("store".into(), "store-copy ".into()));
    frames(&mut dashboard);
    fake.answer(&copy, Ok("{}".into()));
    fake.ok(all, database(true));
    dashboard.copy_database();
    frames(&mut dashboard);
    assert_eq!(
        sent(&copy, "POST"),
        serde_json::json!({ "name": "store-copy" })
    );
    assert!(dashboard.databases.form.copying.is_none());
    fake.answer(&given, Ok("{}".into()));
    fake.ok(all, database(false));
    dashboard.take_database_back("store", "shop");
    frames(&mut dashboard);
    sent(&given, "DELETE");

    let usage = format!("{all}/store/usage");
    let now = serde_json::json!({
        "cpu_percent": 3.0, "memory_bytes": 1, "disk_bytes": 1, "connections": 2,
        "max_connections": 96, "queries": 5, "up_secs": 60, "at": "2026-12-23T18:00:00Z"
    });
    fake.ok(&usage, serde_json::json!({"now": now, "history": []}));
    dashboard.measure_database("store");
    frames(&mut dashboard);
    let used = dashboard.databases.used.clone().unwrap().1;
    assert!(matches!(used, Load::Loaded(used) if used.connections == Some(2)));

    // Its data, taken away: a file, once it is there.
    let export = format!("{all}/store/export");
    let taken = |bytes: Option<u64>| {
        let mut one = database(false);
        one[0]["exported"] = serde_json::json!({
            "at": "2026-12-30T05:00:00Z", "bytes": bytes, "error": null,
            "until": "2026-12-31T05:00:00Z",
        });
        one
    };
    fake.answer(&export, Ok("{}".into()));
    fake.ok(all, taken(None));
    dashboard.ask_of_database("store", "export");
    frames(&mut dashboard);
    sent(&export, "POST");
    fake.ok(all, taken(Some(12_000_000)));
    dashboard.databases.form.asked_at = -60.0;
    frames(&mut dashboard);
    assert!(
        matches!(&dashboard.databases.all, Load::Loaded(all) if all[0].exported.as_ref().unwrap().bytes.is_some())
    );
    let link = format!("{export}/link");
    fake.ok(
        &link,
        serde_json::json!({
            "path": "/v1/downloads/hxf_1", "url": null, "name": "store.sql.gz",
            "until": "2026-12-30T06:00:00Z",
        }),
    );
    dashboard.take_database_file("store");
    dashboard.receive();
    let at = dashboard.to_open.clone().unwrap();
    assert!(at.ends_with("/v1/downloads/hxf_1"), "{at}");
    frames(&mut dashboard);
    assert_eq!(dashboard.to_open, None);

    // The data of another one, by its address.
    let import = format!("{all}/store/import");
    let address = "postgresql://u:p@db.example.com/shop";
    dashboard.databases.form.importing = Some(("store".into(), format!(" {address}\n")));
    frames(&mut dashboard);
    fake.answer(&import, Ok("{}".into()));
    let mut arrives = database(false);
    arrives[0]["importing"] = "db.example.com/shop".into();
    fake.ok(all, arrives);
    dashboard.import_database();
    frames(&mut dashboard);
    assert_eq!(
        sent(&import, "POST"),
        serde_json::json!({ "from": address })
    );
    assert!(dashboard.databases.form.importing.is_none());
    let read = |list: &Load<Vec<crate::databases::Database>>| match list {
        Load::Loaded(all) => all[0].importing.clone(),
        other => panic!("{other:?}"),
    };
    let arriving = read(&dashboard.databases.all);
    assert_eq!(arriving.as_deref(), Some("db.example.com/shop"));
    // The page looks again by itself, until it is there.
    fake.ok(all, database(false));
    dashboard.databases.form.asked_at = -60.0;
    frames(&mut dashboard);
    assert_eq!(read(&dashboard.databases.all), None);

    // Another version, once confirmed.
    let update = format!("{all}/store/update");
    dashboard.databases.form.updating = Some(("store".into(), "18.7".into()));
    frames(&mut dashboard);
    fake.answer(&update, Ok("{}".into()));
    fake.ok(all, database(false));
    dashboard.update_database();
    frames(&mut dashboard);
    assert_eq!(
        sent(&update, "POST"),
        serde_json::json!({"engine_version": "18.7"})
    );
    assert!(dashboard.databases.form.updating.is_none());

    // Followed on another server, then there.
    let standbys = format!("{all}/store/standbys");
    fake.answer(&standbys, Ok("{}".into()));
    fake.ok(all, database(false));
    dashboard.follow_database("store", 2);
    frames(&mut dashboard);
    assert_eq!(sent(&standbys, "PUT"), serde_json::json!({"count": 2}));
    let switch = format!("{all}/store/switch");
    dashboard.databases.form.switching = Some(("store".into(), "node-1".into()));
    frames(&mut dashboard);
    fake.answer(&switch, Ok("{}".into()));
    fake.ok(all, database(false));
    dashboard.switch_database();
    frames(&mut dashboard);
    assert_eq!(sent(&switch, "POST"), serde_json::json!({"to": "node-1"}));
    assert!(dashboard.databases.form.switching.is_none());

    // Put back as it was at a date, once it is one.
    let backups = format!("{all}/store/backups");
    fake.ok(
        &backups,
        serde_json::json!({
            "spans": [{"from": "2026-12-20T00:00:00Z", "to": null}],
            "bases": [], "bytes": 4096
        }),
    );
    dashboard.choose_database_backup("store");
    frames(&mut dashboard);
    let kept = dashboard.databases.backups.clone().unwrap().1;
    assert!(matches!(kept, Load::Loaded(kept) if kept.spans.len() == 1));
    let restore = format!("{all}/store/restore");
    let typed = |dashboard: &mut Dashboard, at: &str| {
        dashboard.databases.form.restoring = Some(("store".into(), at.into()));
        dashboard.restore_database();
        dashboard.databases.form.sending
    };
    assert!(!typed(&mut dashboard, "yesterday"));
    fake.answer(&restore, Ok("{}".into()));
    fake.ok(all, database(false));
    assert!(typed(&mut dashboard, " 2026-12-22 03:15 "));
    assert_eq!(
        sent(&restore, "POST"),
        serde_json::json!({"at": "2026-12-22T03:15:00Z", "confirm": "store"})
    );
    frames(&mut dashboard);
    assert!(dashboard.databases.form.restoring.is_none());

    // Its address: on the page until something else is done, nowhere else.
    let address = format!("{all}/store/address");
    fake.ok(
        &address,
        serde_json::json!({"address": "postgresql://hush"}),
    );
    dashboard.show_database_address("store");
    frames(&mut dashboard);
    assert!(dashboard.databases.address.is_some());
    assert!(!format!("{:?}", dashboard.databases).contains("hush"));
    fake.answer(&format!("{all}/store/password"), Ok("{}".into()));
    fake.ok(all, database(false));
    dashboard.ask_of_database("store", "password");
    frames(&mut dashboard);
    assert!(dashboard.databases.address.is_none());

    dashboard.databases.form.removing = Some("store".into());
    fake.answer(&format!("{all}/store"), Ok("{}".into()));
    fake.answer(all, Ok("[]".into()));
    dashboard.remove_database();
    frames(&mut dashboard);
    assert!(dashboard.databases.form.removing.is_none());

    // Without databases, the page says how to have some.
    let off = Failure {
        status: 503,
        message: "{}".into(),
    };
    fake.answer("/v1/organizations", Ok(organization.to_string()));
    fake.answer("/v1/database-engines", Err(off.clone()));
    fake.answer(all, Err(off));
    dashboard.open(Screen::Databases);
    frames(&mut dashboard);
    assert!(dashboard.databases.off);
}

#[test]
fn the_buckets_have_their_page() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let organization = serde_json::json!([{
        "id": "org_1", "name": "acme", "title": "acme", "created_at": "2026-12-23T18:00:00Z",
        "quotas": {}
    }]);
    let bucket = |objects: u64| {
        serde_json::json!([{
            "id": "bkt_1", "name": "photos", "version": 1, "url": "https://s3.test/photos",
            "limit_mib": 1024, "settings": {"public": true, "versions": true, "keep_days": 7},
            "held": {"objects": objects, "bytes": 2048, "arriving": 0},
            "broken": [{"key": "a.txt", "version": "null", "why": "altered"}],
            "created_at": "2026-12-23T18:00:00Z"
        }])
    };
    let key = serde_json::json!([{
        "id": "HXK1", "name": "backup", "bucket": null, "write": true,
        "created_at": "2026-12-23T18:00:00Z"
    }]);
    let (all, keys) = (
        "/v1/organizations/acme/buckets",
        "/v1/organizations/acme/object-keys",
    );
    fake.answer("/v1/organizations", Ok(organization.to_string()));
    fake.answer(all, Ok("[]".into()));
    fake.answer(keys, Ok("[]".into()));
    dashboard.open(Screen::Buckets);
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    assert_eq!(dashboard.buckets.organization, "acme");
    assert!(dashboard.buckets.sees_keys);
    let sent = |path: &str, method: &str| -> serde_json::Value {
        let calls = fake.asked.lock().unwrap();
        let call = calls
            .iter()
            .rfind(|c| c.path == path && c.method == method)
            .unwrap_or_else(|| panic!("{method} {path}"));
        let body = call.body.as_deref().unwrap_or("null");
        serde_json::from_str(body).unwrap()
    };
    dashboard.buckets.form.name = " photos ".into();
    dashboard.buckets.form.limit = "1".into();
    fake.answer(all, Ok("{}".into()));
    fake.ok(all, bucket(3));
    fake.ok(keys, key.clone());
    dashboard.create_bucket();
    assert_eq!(
        sent(all, "POST"),
        serde_json::json!({
            "name": "photos", "limit_mib": 1024,
            "settings": {"public": false, "versions": true}
        })
    );
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    assert!(matches!(&dashboard.buckets.all, Load::Loaded(all) if all[0].held.objects == 3));

    // Into a folder, page after page, and a link to what is there.
    let listing = |key: &str, next: Option<&str>| {
        serde_json::json!({
            "objects": [{
                "key": key, "version": "v1", "latest": true, "deleted": false, "size": 1500,
                "etag": "e", "content_type": null, "written_at": "2026-12-23T18:00:00Z"
            }],
            "folders": ["a b/c/"], "next": next, "next_version": null
        })
    };
    let folder = format!("{all}/photos/objects?prefix=a%20b%2F");
    fake.ok(&folder, listing("a b/1", Some("a b/1")));
    dashboard.open_bucket("photos", "a b/");
    frame(&ctx, &mut dashboard);
    fake.ok(&format!("{folder}&after=a%20b%2F1"), listing("a b/2", None));
    dashboard.turn_folder(Some("a b/1".into()));
    frame(&ctx, &mut dashboard);
    let links = format!("{all}/photos/links");
    let link =
        serde_json::json!({"url": "https://s3.test/x", "expires_at": "2026-12-23T19:00:00Z"});
    fake.ok(&links, link);
    dashboard.link_object("a b/2");
    assert_eq!(
        sent(&links, "POST"),
        serde_json::json!({"key": "a b/2", "does": "read"})
    );
    frame(&ctx, &mut dashboard);
    let open = dashboard.buckets.open.as_mut().unwrap();
    assert_eq!(open.pages, ["a b/1"]);
    let link = open.link.clone().unwrap();
    assert_eq!(link, ("a b/2".to_owned(), "https://s3.test/x".to_owned()));
    open.deleting = Some("a b/2".into());
    let object = format!("{all}/photos/objects?key=a%20b%2F2");
    fake.answer(&object, Ok(String::new()));
    fake.ok(&format!("{folder}&after=a%20b%2F1"), listing("a b/3", None));
    fake.ok(all, bucket(2));
    fake.ok(keys, key.clone());
    dashboard.delete_object();
    sent(&object, "DELETE");
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    let open = dashboard.buckets.open.as_ref().unwrap();
    assert!(matches!(&open.listing, Load::Loaded(l) if l.objects[0].key == "a b/3"));

    // A key: its secret on the page until it is closed, and nowhere else.
    dashboard.buckets.form.key = "backup".into();
    let made = serde_json::json!({
        "id": "HXK1", "name": "backup", "bucket": null, "write": true, "secret": "hush",
        "endpoint": "https://s3.test", "created_at": "2026-12-23T18:00:00Z"
    });
    fake.answer(keys, Ok(made.to_string()));
    fake.ok(all, bucket(2));
    fake.ok(keys, key);
    dashboard.create_bucket_key();
    frame(&ctx, &mut dashboard);
    let made = dashboard.buckets.made.clone().unwrap();
    assert_eq!(made.secret, "hush");
    assert!(!format!("{made:?}").contains("hush"));

    // Without buckets, the page says how to have some.
    fake.answer("/v1/organizations", Ok(organization.to_string()));
    let off = Failure {
        status: 503,
        message: "{}".into(),
    };
    fake.answer(all, Err(off.clone()));
    fake.answer(keys, Err(off));
    dashboard.open(Screen::Buckets);
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    assert!(dashboard.buckets.off);
}

#[test]
fn the_virtual_machines_have_their_page() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let machine = |version: u64, state: &str, running: bool| {
        serde_json::json!([{
            "id": "ins_1", "name": "web", "image": "debian-13", "user": "debian",
            "state": state, "version": version, "power": "on", "running": running,
            "capacity": {"cpu_millis": 1000, "memory_mib": 1536, "disk_mib": 10240, "gpus": 0},
            "ssh": running.then_some("cloud.example.com:42000"), "host": "server",
            "note": null, "keys": [], "created_at": "2026-12-23T18:00:00Z"
        }])
    };
    let acme = serde_json::json!([{
        "id": "org_1", "name": "acme", "title": "acme", "created_at": "2026-12-23T18:00:00Z",
        "quotas": {}
    }]);
    let images = serde_json::json!([{
        "name": "debian-13", "title": "Debian 13", "arch": "x86_64", "url": "https://d.test/i",
        "checksum": {"listed": "https://d.test/s"}, "user": "debian", "min_memory_mib": 256,
        "min_disk_mib": 3072
    }]);
    // Nobody has an organisation yet: the first one is made here.
    fake.answer("/v1/organizations", Ok("[]".into()));
    fake.ok("/v1/machine-images", images.clone());
    let refused = Failure {
        status: 403,
        message: "{}".into(),
    };
    fake.answer("/v1/machine-hosts", Err(refused));
    dashboard.open(Screen::Machines);
    frame(&ctx, &mut dashboard);
    dashboard.organizations.name = " acme ".into();
    frame(&ctx, &mut dashboard);
    fake.answer("/v1/organizations", Ok("{}".into()));
    fake.answer("/v1/organizations", Ok(acme.to_string()));
    fake.ok("/v1/machine-images", images);
    let host = |name: &str, paid: bool| {
        serde_json::json!({
            "name": name, "about": "what it is", "paid": paid, "offers": null, "trouble": null,
            "used": {"cpu_millis": 0, "memory_mib": 0, "disk_mib": 0, "gpus": 0}, "machines": 0
        })
    };
    let hosts = serde_json::json!([host("server", false), host("cloud", true)]);
    fake.ok("/v1/machine-hosts", hosts);
    fake.answer("/v1/organizations/acme/machines", Ok("[]".into()));
    dashboard.make_organization();
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    assert_eq!(dashboard.machines.organization, "acme");
    assert_eq!(dashboard.machines.form.image, "debian-13");

    let sent = |path: &str, method: &str| {
        let calls = fake.asked.lock().unwrap();
        let call = calls
            .iter()
            .rfind(|c| c.path == path && c.method == method)
            .unwrap();
        call.body.clone()
    };
    let all = "/v1/organizations/acme/machines";
    let form = &mut dashboard.machines.form;
    form.name = "web".into();
    form.size.memory = "1,5".into();
    form.keys = "ssh-ed25519 AAAA me\n\n".into();
    fake.answer(all, Ok("{}".into()));
    fake.ok(all, machine(1, "pending", false));
    dashboard.create_machine();
    let body: serde_json::Value = serde_json::from_str(&sent(all, "POST").unwrap()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "name": "web", "image": "debian-13", "keys": ["ssh-ed25519 AAAA me"],
            "size": {"cpus": 1, "memory_mib": 1536, "disk_mib": 10240}
        })
    );
    // Asked at a provider by name, once: the next one is not.
    dashboard.receive();
    assert_eq!(dashboard.machines.hosts.len(), 2);
    dashboard.machines.form.host = Some("cloud".into());
    frame(&ctx, &mut dashboard);
    fake.answer(all, Ok("{}".into()));
    fake.ok(all, machine(1, "pending", false));
    dashboard.create_machine();
    let body = sent(all, "POST").unwrap();
    assert!(body.contains(r#""host":"cloud""#), "{body}");
    dashboard.receive();
    assert_eq!(dashboard.machines.form.host, None);
    // On its way: the page is read again by itself.
    fake.ok(all, machine(3, "active", true));
    dashboard.receive();
    dashboard.machines.form.asked_at = -10.0;
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    let Load::Loaded(machines) = dashboard.machines.all.clone() else {
        panic!("{:?}", dashboard.machines.all)
    };
    let web = &machines[0];
    assert!(web.settled());
    let command = web.command().unwrap();
    assert_eq!(command, "ssh -p 42000 debian@cloud.example.com");

    // Another size, decided on the version read.
    let one = format!("{all}/web");
    let size = crate::machines::Typed {
        cpus: "2".into(),
        memory: "2".into(),
        disk: "20".into(),
    };
    dashboard.machines.form.resizing = Some(("web".into(), size));
    frame(&ctx, &mut dashboard);
    let changed = Failure {
        status: 409,
        message: r#"{"detail":"it changed in the meantime"}"#.into(),
    };
    fake.answer(&one, Err(changed));
    dashboard.resize_machine(web);
    dashboard.receive();
    let body = sent(&one, "PUT").unwrap();
    assert!(body.contains(r#""version":3"#) && body.contains(r#""cpus":2"#));
    assert!(matches!(&dashboard.said, Some((false, why)) if why.contains("in the meantime")));
    dashboard.machines.form.resizing = None;

    let used = serde_json::json!({
        "cpu_percent": 12.4, "cpu_secs": 3.0, "memory_bytes": 512 << 20, "disk_bytes": 1 << 30
    });
    fake.ok(&format!("{one}/usage"), used);
    dashboard.measure_machine("web");
    dashboard.receive();
    frame(&ctx, &mut dashboard);
    assert!(matches!(&dashboard.machines.used, Some((_, Load::Loaded(u))) if u.cpu_percent > 12.0));
    // Its console: read again and again, until it is closed.
    let console = |after: u64| format!("{one}/console?after={after}");
    let said = |text: &str, next: u64| serde_json::json!({ "text": text, "next": next });
    fake.ok(&console(0), said("web login: ", 11));
    fake.ok(&console(11), said("é".repeat(40_000).as_str(), 80_011));
    fake.answer(
        &console(80_011),
        Err(Failure {
            status: 501,
            message: "{}".into(),
        }),
    );
    dashboard.open_console("web");
    for _ in 0..3 {
        dashboard.receive();
    }
    let open = dashboard.machines.console.as_mut().unwrap();
    assert!(open.text.len() <= 65_536 && open.text.ends_with('é'));
    assert!(open.ended.is_some());
    open.line = "root".into();
    frame(&ctx, &mut dashboard);
    fake.answer(&format!("{one}/console"), Ok(String::new()));
    dashboard.type_line();
    dashboard.receive();
    let typed = sent(&format!("{one}/console"), "POST").unwrap();
    assert_eq!(typed, r#"{"text":"root\n"}"#);
    // Closed, then opened again: what the first one still says is not mixed.
    dashboard.machines.console = None;

    // Its snapshots: taken, gone back to, let go.
    let kept = format!("{one}/snapshots");
    let before = serde_json::json!([{ "name": "before", "taken_at": "2026-12-23T18:00:00Z" }]);
    fake.answer(&kept, Ok("[]".into()));
    dashboard.open_snapshots("web");
    frame(&ctx, &mut dashboard);
    let open = dashboard.machines.snapshots.as_mut().unwrap();
    open.name = " before ".into();
    fake.ok(&kept, before.clone());
    fake.ok(&kept, before.clone());
    fake.ok(all, machine(3, "active", true));
    dashboard.take_snapshot();
    dashboard.receive();
    dashboard.receive();
    assert_eq!(sent(&kept, "POST").unwrap(), r#"{"name":"before"}"#);
    let open = dashboard.machines.snapshots.as_mut().unwrap();
    assert!(matches!(&open.all, Load::Loaded(all) if all[0].name == "before"));
    assert_eq!(open.name, "");
    frame(&ctx, &mut dashboard);
    dashboard.machines.snapshots.as_mut().unwrap().restoring = Some("before".into());
    frame(&ctx, &mut dashboard);
    fake.answer(&format!("{kept}/before/restore"), Ok(String::new()));
    fake.ok(&kept, before);
    fake.ok(all, machine(3, "active", true));
    dashboard.restore_snapshot();
    dashboard.receive();
    dashboard.receive();
    assert_eq!(sent(&format!("{kept}/before/restore"), "POST"), None);
    fake.answer(&format!("{kept}/before"), Ok(String::new()));
    fake.answer(&kept, Ok("[]".into()));
    fake.ok(all, machine(3, "active", true));
    dashboard.forget_snapshot("before");
    dashboard.receive();
    dashboard.receive();
    assert_eq!(sent(&format!("{kept}/before"), "DELETE"), None);
    dashboard.machines.snapshots = None;

    fake.answer(&format!("{one}/stop"), Ok("{}".into()));
    fake.ok(all, machine(4, "active", true));
    dashboard.ask_machine("web", "stop");
    dashboard.receive();
    dashboard.machines.form.removing = Some("web".into());
    frame(&ctx, &mut dashboard);
    fake.answer(&one, Ok("{}".into()));
    fake.answer(all, Ok("[]".into()));
    dashboard.remove_machine();
    dashboard.receive();
    assert_eq!(sent(&one, "DELETE"), None);
    assert_eq!(dashboard.machines.form.removing, None);

    // A server that makes none says how to have some.
    let none = Failure {
        status: 503,
        message: "{}".into(),
    };
    fake.answer("/v1/organizations", Ok(acme.to_string()));
    fake.answer("/v1/machine-images", Err(none.clone()));
    fake.answer(all, Err(none));
    dashboard.open(Screen::Machines);
    frame(&ctx, &mut dashboard);
    assert!(dashboard.machines.off);
}

#[test]
fn the_nodes_the_alerts_the_runtimes_and_the_database_have_their_pages() {
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);

    // One server, no cluster: said plainly, not as an error.
    fake.answer(
        "/v1/nodes",
        Err(Failure {
            status: 503,
            message: r#"{"detail": "this server has no cluster"}"#.into(),
        }),
    );
    dashboard.open(Screen::Nodes);
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.nodes, Load::Loaded(Vec::new()));
    // A cluster: its nodes, drained and taken back.
    let nodes = serde_json::json!([
        {"name": "paris-1", "state": "online", "instances": 2, "held": null,
             "software": "0.9.0", "last_seen_at": "2026-12-20T18:00:00Z", "labels": {},
             "capacity": {}, "protocol": 1, "registered_at": "2026-12-01T00:00:00Z"},
        {"name": "lyon 2", "state": "lost", "instances": 0, "held": "drained",
         "software": null, "last_seen_at": null, "labels": {}, "capacity": {},
         "protocol": null, "registered_at": "2026-12-01T00:00:00Z"}
    ]);
    fake.ok("/v1/nodes", nodes.clone());
    dashboard.open(Screen::Nodes);
    frame(&ctx, &mut dashboard);
    let Load::Loaded(list) = &dashboard.nodes else {
        panic!("{:?}", dashboard.nodes)
    };
    assert_eq!(list[1].held.as_deref(), Some("drained"));
    fake.ok("/v1/nodes/paris-1/drain", serde_json::json!({}));
    fake.ok("/v1/nodes", nodes.clone());
    dashboard.drain_node("paris-1");
    frame(&ctx, &mut dashboard);
    assert_eq!(
        dashboard.said,
        Some((true, "Asked: the node follows.".into()))
    );
    assert_eq!(last_call(&fake, "/v1/nodes/paris-1/drain").method, "POST");
    fake.answer(
        "/v1/nodes/lyon%202/reintegrate",
        Err(Failure {
            status: 409,
            message: r#"{"detail": "it is revoked"}"#.into(),
        }),
    );
    dashboard.reintegrate_node("lyon 2");
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.said, Some((false, "it is revoked".into())));

    // The incidents, and the channels when the account may see them.
    fake.ok(
        "/v1/incidents?limit=50",
        serde_json::json!([
            {"id": 2, "subject": "app shop", "app": "app_1", "node": "local", "fault": "crash",
             "symptom": "crash_loop", "level": "critical", "message": "3 restarts in a minute",
             "confidence": 90, "times": 1, "started_at": "2026-12-20T17:58:00Z",
             "ended_at": null, "lasted_secs": null, "how": null, "outcome": null,
             "taken_by": null, "taken_by_name": null, "taken_at": null},
            {"id": 1, "subject": "disk", "app": null, "node": "local", "fault": "disk",
             "symptom": "disk_full", "level": "warning", "message": "91 % used",
             "confidence": 100, "times": 2, "started_at": "2026-12-19T10:00:00Z",
             "ended_at": "2026-12-19T10:30:00Z", "lasted_secs": 1800, "how": "repair",
             "outcome": "12 GiB freed",
             "taken_by": null, "taken_by_name": null, "taken_at": null}
        ]),
    );
    fake.answer(
        "/v1/alerts",
        Err(Failure {
            status: 403,
            message: r#"{"detail": "this takes manage_settings"}"#.into(),
        }),
    );
    dashboard.open(Screen::Alerts);
    frame(&ctx, &mut dashboard);
    let Load::Loaded(incidents) = &dashboard.incidents else {
        panic!("{:?}", dashboard.incidents)
    };
    assert_eq!((incidents.len(), incidents[1].lasted_secs), (2, Some(1800)));
    assert_eq!(
        dashboard.alerts,
        Load::Loaded(model::Alerts::default()),
        "not theirs to see: nothing shown, no error"
    );
    fake.ok("/v1/incidents?limit=50", serde_json::json!([]));
    let alerts = serde_json::json!({
        "channels": ["email", "webhook ops"],
        "deliveries": [
            {"at": "2026-12-20T18:00:00Z", "channel": "email", "error": null,
             "notification": {"title": "shop is down"}},
            {"at": "2026-12-20T18:00:00Z", "channel": "webhook ops",
             "error": "the server answered 500", "notification": {"title": "shop is down"}}
        ]
    });
    fake.ok("/v1/alerts", alerts.clone());
    dashboard.open(Screen::Alerts);
    frame(&ctx, &mut dashboard);
    assert!(matches!(&dashboard.alerts, Load::Loaded(a) if a.channels.len() == 2));
    fake.ok("/v1/alerts/test", alerts["deliveries"].clone());
    fake.ok("/v1/alerts", alerts);
    dashboard.test_alerts();
    frame(&ctx, &mut dashboard);
    assert_eq!(
        dashboard.said,
        Some((false, "1 channel(s) failed: see below.".into()))
    );

    // The runtimes and the database.
    fake.ok(
        "/v1/runtimes",
        serde_json::json!([
            {"runtime": "node", "installs": true, "versions": ["22.11.0", "20.18.0"], "tools": ["node", "npm", "npx"]},
            {"runtime": "go", "installs": true, "versions": [], "tools": ["go"]},
            {"runtime": "php", "installs": false, "versions": [], "tools": ["php"]}
        ]),
    );
    dashboard.open(Screen::Runtimes);
    frame(&ctx, &mut dashboard);
    assert!(matches!(&dashboard.runtimes, Load::Loaded(r) if r[0].versions[0] == "22.11.0"));
    fake.ok(
        "/v1/database",
        serde_json::json!({
            "nuage": "0.4.2", "memoire": "0.3.1",
            "capabilities": ["transactions", "integrity", "durability", "encryption", "snapshots"],
            "encrypted": true, "tables": 31, "size_mib": 12,
            "backup": {"configured": true, "last_at": "2026-12-20T17:00:00Z",
                       "last_snapshot_at": null, "last_error": null, "restored": false}
        }),
    );
    dashboard.open(Screen::Database);
    frame(&ctx, &mut dashboard);
    assert!(
        matches!(&dashboard.database, Load::Loaded(db) if db.tables == 31 && db.backup.configured)
    );

    // Every page, in every language and both colors, fits a phone: nothing
    // sideways. The search too.
    fake.ok("/v1/nodes", nodes);
    dashboard.open(Screen::Nodes);
    for lang in Lang::ALL {
        dashboard.set_lang(lang);
        for light in [false, true] {
            dashboard.set_light(light);
            for (screen, _) in more::PAGES {
                // Shown with what is already loaded: nothing is asked again.
                dashboard.screen = screen.clone();
                dashboard.search.clear();
                frame_at(&ctx, &mut dashboard, 320.0);
                let used = frame_at(&ctx, &mut dashboard, 320.0);
                assert!(used.max.x <= 320.5, "{lang:?} {screen:?}: {used:?}");
            }
            dashboard.search = "a".into();
            frame_at(&ctx, &mut dashboard, 320.0);
            let used = frame_at(&ctx, &mut dashboard, 320.0);
            assert!(used.max.x <= 320.5, "{lang:?} search: {used:?}");
        }
    }
    dashboard.set_lang(Lang::En);
    dashboard.set_light(false);
    frame(&ctx, &mut dashboard);

    // Signing out forgets what was shown, not what the person prefers.
    dashboard.toggle_favorite("shop");
    dashboard.sign_out();
    assert_eq!(dashboard.nodes, Load::NotAsked);
    assert_eq!(dashboard.database, Load::NotAsked);
    assert!(dashboard.selected.is_empty() && dashboard.search.is_empty());
    assert!(dashboard.is_favorite("shop"));
}

#[test]
fn github_is_connected_then_a_repository_deployed_from_a_phone() {
    let ctx = egui::Context::default();
    let none = serde_json::json!({ "connected": false, "from": null, "app": null,
        "install_url": null, "obstacle": null });
    let made = serde_json::json!({ "connected": true, "from": "dashboard",
        "app": { "id": 7, "slug": "hostrix-max", "name": "HOSTRIX max",
            "html_url": "https://github.com/apps/hostrix-max", "owner": "max" },
        "install_url": "https://github.com/apps/hostrix-max/installations/new",
        "obstacle": null });
    let repositories = serde_json::json!([
        { "installation": 1, "full_name": "max/My_Shop", "default_branch": "trunk",
          "private": true, "archived": false, "apps": [] },
        { "installation": 1, "full_name": "max/old", "default_branch": "main",
          "private": false, "archived": true, "apps": ["old"] }
    ]);
    let sent = |fake: &Fake, path: &str| {
        let asked = fake.asked.lock().unwrap();
        let call = asked.iter().rev().find(|c| c.path == path).unwrap();
        serde_json::from_str::<serde_json::Value>(call.body.as_deref().unwrap()).unwrap()
    };

    // Not connected: the form goes to GitHub, the page is left.
    let fake = server();
    fake.kept.lock().unwrap().replace("hxs_secret".into());
    fake.ok("/v1/github", none.clone());
    fake.ok(
        "/v1/github/connect",
        serde_json::json!({ "url": "https://github.com/organizations/acme/settings/apps/new?state=s",
            "manifest": "{}" }),
    );
    let mut dashboard = Dashboard::new(fake.clone());
    frame(&ctx, &mut dashboard);
    dashboard.open(Screen::Github);
    for lang in Lang::ALL {
        dashboard.set_lang(lang);
        frame_at(&ctx, &mut dashboard, 320.0);
        let used = frame_at(&ctx, &mut dashboard, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
    }
    dashboard.set_lang(Lang::En);
    dashboard.github_form.organization = " acme ".into();
    dashboard.connect_github();
    frame(&ctx, &mut dashboard);
    assert_eq!(
        sent(&fake, "/v1/github/connect"),
        serde_json::json!({ "organization": "acme" })
    );
    let posted = fake.posted.lock().unwrap().clone().unwrap();
    assert_eq!(posted[1..], ["manifest", "{}", "github"]);

    // Or any repository by its address; private, with a token of its server.
    let fake = server();
    fake.kept.lock().unwrap().replace("hxs_secret".into());
    fake.ok("/v1/github", none);
    fake.ok("/v1/repositories/servers", serde_json::json!([]));
    let hub = serde_json::json!({ "registry": "docker.io", "user": "acme" });
    fake.ok("/v1/registries", serde_json::json!([hub]));
    let mut dashboard = Dashboard::new(fake.clone());
    frame(&ctx, &mut dashboard);
    dashboard.open(Screen::Github);
    frame(&ctx, &mut dashboard);
    let look = "/v1/repositories/look?address=https%3A%2F%2Fgitlab.com%2Facme%2FMy_Shop";
    let refused = serde_json::json!({ "detail": "nobody reads it" }).to_string();
    fake.answer(
        look,
        Err(Failure {
            status: 400,
            message: refused,
        }),
    );
    dashboard.github_form.address = " https://gitlab.com/acme/My_Shop ".into();
    dashboard.look_at_address();
    for lang in Lang::ALL {
        dashboard.set_lang(lang);
        frame_at(&ctx, &mut dashboard, 320.0);
        let used = frame_at(&ctx, &mut dashboard, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
    }
    dashboard.set_lang(Lang::En);
    assert!(dashboard.github_form.unread);
    let reading = serde_json::json!([{ "server": "gitlab.com", "apps": [] }]);
    fake.ok("/v1/repositories/token", reading);
    fake.ok(
        look,
        serde_json::json!({ "repository": "gitlab.com/acme/My_Shop", "default_branch": "trunk", "branches": ["trunk"] }),
    );
    dashboard.github_form.token = " glpat-1 ".into();
    dashboard.give_repository_token();
    for _ in 0..3 {
        frame_at(&ctx, &mut dashboard, 320.0);
    }
    assert_eq!(
        sent(&fake, "/v1/repositories/token"),
        serde_json::json!({ "address": "https://gitlab.com/acme/My_Shop", "token": "glpat-1" })
    );
    let new = dashboard.github_form.new_app.clone().unwrap();
    assert_eq!(
        (
            new.repository.as_str(),
            new.branch.as_str(),
            new.name.as_str()
        ),
        ("gitlab.com/acme/My_Shop", "trunk", "my-shop")
    );
    dashboard.github_form.new_app = None;
    let used = frame_at(&ctx, &mut dashboard, 320.0);
    assert!(used.max.x <= 320.5, "{used:?}");
    // An image already built, named after it.
    dashboard.image_form.image = " ghcr.io/acme/My_Shop:1 ".into();
    dashboard.image_form.folders = "/data /files".into();
    dashboard.image_form.port = "8080".into();
    fake.answer(
        "/v1/apps",
        Err(Failure {
            status: 400,
            message: serde_json::json!({ "detail": "not found" }).to_string(),
        }),
    );
    dashboard.create_app_of_image();
    frame_at(&ctx, &mut dashboard, 320.0);
    let asked = serde_json::json!({ "name": "my-shop", "image": {
        "image": "ghcr.io/acme/My_Shop:1", "folders": ["/data", "/files"], "port": 8080
    }, "auto_deploy": false });
    assert_eq!(sent(&fake, "/v1/apps"), asked);
    assert!(!dashboard.image_form.image.is_empty() && !dashboard.github_form.sending);
    // The account that reads the images of a registry.
    let form = &mut dashboard.registry_form;
    assert!(matches!(&form.known, Load::Loaded(known) if known.len() == 1));
    let typed = [" ghcr.io/acme/base:1", "ada ", " ghp_1 "].map(str::to_owned);
    [form.image, form.user, form.token] = typed;
    let ours = serde_json::json!({ "registry": "ghcr.io", "user": "ada" });
    fake.ok("/v1/registries", serde_json::json!([hub, ours]));
    dashboard.give_registry_account();
    assert!(dashboard.registry_form.token.is_empty());
    frame_at(&ctx, &mut dashboard, 320.0);
    assert_eq!(
        sent(&fake, "/v1/registries"),
        serde_json::json!({ "image": "ghcr.io/acme/base:1", "user": "ada", "token": "ghp_1" })
    );
    assert!(dashboard.registry_form.image.is_empty());
    for lang in Lang::ALL {
        dashboard.set_lang(lang);
        frame_at(&ctx, &mut dashboard, 320.0);
        let used = frame_at(&ctx, &mut dashboard, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
    }
    dashboard.set_lang(Lang::En);

    // Back with the code: connected, and its page is shown first.
    let fake = server();
    fake.kept.lock().unwrap().replace("hxs_secret".into());
    *fake.arrival.lock().unwrap() = Some(Arrival {
        ticket: github::TICKET.into(),
        state: "s".into(),
        code: Some("good".into()),
    });
    fake.ok("/v1/github/finish", made.clone());
    fake.ok("/v1/github", made);
    fake.ok("/v1/github/repositories", repositories.clone());
    fake.ok("/v1/github/repositories", repositories);
    let mut dashboard = Dashboard::new(fake.clone());
    for _ in 0..4 {
        frame_at(&ctx, &mut dashboard, 320.0);
    }
    assert_eq!(dashboard.screen, Screen::Github);
    assert_eq!(
        sent(&fake, "/v1/github/finish"),
        serde_json::json!({ "state": "s", "code": "good" })
    );
    let Load::Loaded(list) = dashboard.repositories.clone() else {
        panic!("{:?}", dashboard.repositories);
    };
    let used = frame_at(&ctx, &mut dashboard, 320.0);
    assert!(used.max.x <= 320.5, "{used:?}");

    // Its pushes go to a server that is no longer there: one touch.
    let Load::Loaded(github) = &mut dashboard.github else {
        panic!("{:?}", dashboard.github);
    };
    github.sends_to = Some("https://old.example.com/v1/webhooks/github".into());
    for lang in Lang::ALL {
        dashboard.set_lang(lang);
        frame_at(&ctx, &mut dashboard, 320.0);
        let used = frame_at(&ctx, &mut dashboard, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
    }
    dashboard.set_lang(Lang::En);

    // An application from the first: refused once, then made and deployed.
    dashboard.new_app_from(&list[0]);
    frame_at(&ctx, &mut dashboard, 320.0);
    let used = frame_at(&ctx, &mut dashboard, 320.0);
    assert!(used.max.x <= 320.5, "{used:?}");
    let taken = serde_json::json!({ "detail": "this name is taken" }).to_string();
    fake.answer(
        "/v1/apps",
        Err(Failure {
            status: 409,
            message: taken,
        }),
    );
    dashboard.create_app();
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.said, Some((false, "this name is taken".into())));
    let new = dashboard.github_form.new_app.as_mut().unwrap();
    assert!(!new.sending);
    new.name = "shop-2".into();
    fake.ok("/v1/apps", serde_json::json!({}));
    dashboard.create_app();
    frame(&ctx, &mut dashboard);
    assert_eq!(
        sent(&fake, "/v1/apps"),
        serde_json::json!({ "name": "shop-2", "repository": "max/My_Shop", "branch": "trunk" })
    );
    assert_eq!(dashboard.screen, Screen::App("shop-2".into()));
    assert!(
        fake.paths()
            .contains(&"/v1/apps/shop-2/environments/production/deploy".to_owned())
    );

    // Forgotten only when asked twice.
    dashboard.forget_github();
    let forgets = |fake: &Fake| {
        let asked = fake.asked.lock().unwrap();
        asked.iter().filter(|c| c.method == "DELETE").count()
    };
    assert_eq!(forgets(&fake), 0);
    dashboard.forget_github();
    assert_eq!(forgets(&fake), 1);

    // Without a session, nothing is sent.
    let fake = server();
    *fake.arrival.lock().unwrap() = Some(Arrival {
        ticket: github::TICKET.into(),
        state: "s".into(),
        code: Some("good".into()),
    });
    let dashboard = Dashboard::new(fake.clone());
    assert!(dashboard.notice.is_some() && fake.paths().is_empty());
}

#[test]
fn installed_it_opens_without_the_network() {
    let worker = include_str!("../web/sw.js");
    let start = include_str!("../web/start.js");
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../web/manifest.webmanifest")).unwrap();
    let build = include_str!("../../../scripts/build-dashboard.sh");
    let page = include_str!("../web/index.html");
    assert!(start.contains(r#"navigator.serviceWorker.register("sw.js")"#));
    assert!(page.contains(r#"<link rel="manifest" href="manifest.webmanifest">"#));
    // What a browser asks of an application it installs.
    assert_eq!(manifest["id"], "/");
    assert_eq!(manifest["start_url"], "/");
    assert_eq!(manifest["display"], "standalone");
    let icons = manifest["icons"].as_array().unwrap();
    for size in ["192x192", "512x512"] {
        assert!(icons.iter().any(|i| i["sizes"] == size), "{size}");
    }
    assert!(icons.iter().any(|i| i["purpose"] == "maskable"));
    // Every file kept is one the build puts in the folder.
    let files = worker
        .split_once("const FILES = [")
        .and_then(|(_, rest)| rest.split_once("];"))
        .map(|(list, _)| list)
        .unwrap();
    let kept: Vec<&str> = files
        .split(',')
        .map(|f| f.trim().trim_matches('"'))
        .filter(|f| !f.is_empty())
        .collect();
    assert!(kept.contains(&"./") && kept.contains(&"hostrix_dashboard_bg.wasm"));
    for file in kept {
        let built = match file {
            // The page; what wasm-bindgen writes from the name of the crate.
            "./" => build.contains("web/index.html"),
            "hostrix_dashboard.js" | "hostrix_dashboard_bg.wasm" => {
                build.contains("hostrix_dashboard.wasm")
            }
            file => build.contains(file.rsplit('/').next().unwrap()),
        };
        assert!(built, "{file} is kept and not built");
    }
    assert!(build.contains("web/sw.js"));
    // Only what is read is kept, and nothing of the API.
    assert!(worker.contains(r#"request.method !== "GET""#));
    assert!(worker.contains("ofTheApi(url.pathname)"));
}

/// The contract of the API, as it is published.
fn contract() -> serde_json::Value {
    serde_json::from_str(include_str!("../../../docs/openapi.json")).unwrap()
}

/// Checks that `value` is one the API can answer as `schema`: its fields,
/// all of them, and the values they can take.
fn fits(schema: &str, value: &serde_json::Value) {
    let contract = contract();
    let schema_of = &contract["components"]["schemas"][schema];
    let properties = schema_of["properties"].as_object().unwrap();
    let value = value.as_object().unwrap();
    for required in schema_of["required"].as_array().unwrap() {
        let field = required.as_str().unwrap();
        assert!(value.contains_key(field), "{schema}: no {field}");
    }
    for (field, given) in value {
        let property = properties
            .get(field)
            .unwrap_or_else(|| panic!("{schema}: {field} does not exist"));
        if let Some(allowed) = property["enum"].as_array() {
            assert!(allowed.contains(given), "{schema}.{field}: {given}");
        }
    }
}

#[test]
fn the_words_of_the_server_are_those_of_its_contract() {
    let contract = contract();
    let schemas = &contract["components"]["schemas"];
    // Every word the pages show translated, for every value it can take.
    for (schema, field) in [
        ("Node", "state"),
        ("Deployment", "status"),
        ("Deployment", "trigger"),
        ("Incident", "how"),
        ("User", "role"),
        ("DatabaseInfo", "capabilities"),
    ] {
        let property = &schemas[schema]["properties"][field];
        let words = property["enum"]
            .as_array()
            .or_else(|| property["items"]["enum"].as_array())
            .unwrap_or_else(|| panic!("{schema}.{field} lists no values"));
        for word in words.iter().filter_map(|w| w.as_str()) {
            assert!(
                i18n::TEXTS
                    .iter()
                    .chain(i18n::WORDS)
                    .any(|row| row.0 == word),
                "{schema}.{field} can be {word:?}: not translated"
            );
        }
    }
}

#[test]
fn the_programs_and_the_rules_are_under_the_users() {
    let fake = server();
    signed(&fake);
    let mut d = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    d.form.email = "max@example.com".into();
    d.form.password = "x".into();
    d.sign_in();
    frame(&ctx, &mut d);
    let token = |name: &str| {
        serde_json::json!({
            "id": "tok_1", "name": name, "prefix": "hx_abc", "created_at": "2026-12-20T18:00:00Z",
            "last_used_at": null, "expires_at": "2027-03-20T18:00:00Z", "role": "viewer",
            "on": { "app": "shop" }
        })
    };
    let program = serde_json::json!({
        "id": "usr_2", "name": "ci", "email": "ci@services.hostrix.internal",
        "description": "The CI", "role": "developer", "disabled": false,
        "created_at": "2026-12-20T18:00:00Z", "created_by": "usr_1",
        "last_used_at": "2026-12-20T18:00:00Z", "keys": [token("key-2")],
        "trusts": [{
            "id": 1, "issuer": "https://ci.example.com", "subject": "shop", "audience": "hostrix",
            "created_at": "2026-12-20T18:00:00Z"
        }]
    });
    let rule = |enabled: bool| {
        serde_json::json!({
            "name": "office", "description": "", "enabled": enabled, "roles": ["developer"],
            "users": [], "kinds": ["session"], "permissions": ["delete_apps"],
            "on": { "app": "shop" }, "never": false, "networks": ["203.0.113.0/24"],
            "hours": { "days": ["mon"], "from": "08:00", "to": "19:00", "zone": "Europe/Paris" },
            "two_factor": true, "session_minutes": 15, "created_at": "2026-12-20T18:00:00Z",
            "created_by": "usr_1", "updated_at": "2026-12-20T18:00:00Z"
        })
    };
    let again = |enabled: bool| {
        fake.ok("/v1/service-accounts", serde_json::json!([program.clone()]));
        fake.ok("/v1/access-rules", serde_json::json!([rule(enabled)]));
        let key = |what: &str, state: &str| {
            serde_json::json!({
                "key": what, "id": "0123456789abcdef", "state": state,
                "since": "2026-12-20T18:00:00Z", "wraps": 3, "rotates": state == "active",
                "ends": null, "awaited": if state == "next" { vec!["lyon"] } else { vec![] }
            })
        };
        fake.ok(
            "/v1/keys",
            serde_json::json!([
                key("secrets", "active"),
                key("secrets", "retired"),
                key("identities", "active"),
                key("database", "active"),
                key("backups", "active"),
                key("nodes", "active"),
                key("nodes", "next"),
            ]),
        );
    };
    fake.ok("/v1/users", serde_json::json!([]));
    again(true);
    let rules = [
        ("second_factor", "failing"),
        ("tokens", "unknown"),
        ("backups", "ok"),
        ("vulnerabilities", "ok"),
        ("audit", "ok"),
    ];
    let rules = rules.map(|(rule, state)| {
        serde_json::json!({
            "rule": rule, "wanted": "w", "state": state, "since": null,
            "findings": [{ "subject": "ada", "why": "none", "sure": state == "failing" }]
        })
    });
    fake.ok("/v1/compliance", serde_json::json!(rules));
    let mut id = 0;
    let kinds = [
        ("guessing", "warning"),
        ("guessed", "critical"),
        ("new_place", "warning"),
        ("odd_hour", "info"),
        ("takeover", "critical"),
        ("many_removed", "critical"),
        ("new_action", "warning"),
    ];
    let unusual = kinds.map(|(kind, level)| {
        id += 1;
        serde_json::json!({
            "id": id, "kind": kind, "level": level, "message": "seen", "user": null,
            "ip": null, "entries": [4], "at": "2026-12-24T09:00:00Z", "state": "open",
            "incident": null, "decided_by": null, "decided_at": null
        })
    });
    let measures = [
        ("close_sessions", "asked"),
        ("revoke_tokens", "refused"),
        ("lock_account", "done"),
    ];
    let measures = measures.map(|(measure, state)| {
        serde_json::json!({
            "id": 7, "measure": measure, "why": "w", "costs": "c", "undone": "u", "state": state,
            "asked_at": "2026-12-24T09:00:00Z", "expires_at": "2026-12-25T09:00:00Z",
            "decided_by": null, "decided_at": null, "outcome": null
        })
    });
    let incident = serde_json::json!([{
        "id": 4, "title": "guessed", "user": null, "account": "ada@example.com", "state": "open",
        "confidence": 70, "timeline": [], "measures": measures,
        "opened_at": "2026-12-24T09:00:00Z", "opened_by": null, "closed_at": null,
        "closed_by": null, "cause": null
    }]);
    fake.ok("/v1/security-incidents?open=true", incident);
    fake.ok("/v1/anomalies?open=true", serde_json::json!(unusual));
    d.open(Screen::Users);
    for lang in Lang::ALL {
        d.set_lang(lang);
        frame(&ctx, &mut d);
    }
    let Load::Loaded(rules) = d.identities.rules.clone() else {
        panic!("{:?}", d.identities.rules)
    };
    assert!(matches!(&d.identities.unusual, Load::Loaded(seen) if seen.len() == 7));

    // A key is shown until it is closed; the page is asked again.
    again(true);
    let mut made = token("key-3");
    made["token"] = "hx_secret".into();
    fake.ok("/v1/service-accounts/ci/keys", made);
    d.add_program_key("ci", "key-3");
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert_eq!(d.identities.made.as_deref(), Some("hx_secret"));

    again(false);
    fake.ok("/v1/access-rules/office", rule(false));
    d.enable_rule(&rules[0], false);
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert!(matches!(&d.identities.rules, Load::Loaded(r) if !r[0].enabled));
    d.identities.rule = crate::identities::RuleForm {
        name: "home".into(),
        role: "admin".into(),
        networks: "192.0.2.1, 192.0.2.2".into(),
        two_factor: false,
    };
    again(true);
    fake.ok("/v1/access-rules/home", rule(true));
    d.write_rule();
    frame(&ctx, &mut d);
    assert_eq!(d.identities.rule, Default::default());
    again(true);
    // Someone allows a measure, then says what it was.
    let answered = "/v1/security-incidents/4/measures/7";
    fake.ok(answered, serde_json::json!({}));
    d.answer_measure(4, 7, "approve");
    frame(&ctx, &mut d);
    again(true);
    let over = "/v1/security-incidents/4/close";
    fake.ok(over, serde_json::json!({}));
    d.identities.cause = " a password used elsewhere ".into();
    d.close_incident(4);
    frame(&ctx, &mut d);
    {
        let asked = fake.asked.lock().unwrap();
        let said = |path: &str| {
            let call = asked.iter().find(|c| c.path == path).unwrap();
            call.body.clone().unwrap()
        };
        assert_eq!(said(answered), r#"{"decision":"approve"}"#);
        assert_eq!(said(over), r#"{"cause":"a password used elsewhere"}"#);
    }
    again(true);
    // Someone knows why.
    fake.ok("/v1/anomalies/3", serde_json::json!({}));
    d.expect_anomaly(3);
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    {
        let asked = fake.asked.lock().unwrap();
        let said = asked.iter().find(|c| c.path == "/v1/anomalies/3").unwrap();
        assert_eq!(said.body.as_deref(), Some(r#"{"expected":true}"#));
    }
    again(true);
    let done = serde_json::json!({ "key": "secrets", "id": "a", "before": "b", "wrapped": 3, "awaited": [] });
    fake.ok("/v1/keys/rotate", done);
    d.replace_key("secrets");
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert!(matches!(&d.identities.server, Load::Loaded(keys) if keys.len() == 7));
    let asked = fake.asked.lock().unwrap();
    let sent = |path: &str| -> serde_json::Value {
        let call = asked.iter().find(|c| c.method == "PUT" && c.path == path);
        serde_json::from_str(call.unwrap().body.as_deref().unwrap()).unwrap()
    };
    // What the rule was about goes back whole, without what the API adds.
    let mut whole = rule(false);
    for added in ["name", "created_at", "created_by", "updated_at"] {
        whole.as_object_mut().unwrap().remove(added);
    }
    assert_eq!(sent("/v1/access-rules/office"), whole);
    let home = sent("/v1/access-rules/home");
    assert_eq!(
        home["networks"],
        serde_json::json!(["192.0.2.1", "192.0.2.2"])
    );
    assert_eq!(home["roles"], serde_json::json!(["admin"]));
}

#[test]
fn whoever_came_from_an_application_goes_back_to_it() {
    let ask = "0123456789abcdef0123456789abcdef";
    let door = crate::Door {
        url: "https://shop.example.com/orders?page=2".into(),
        ask: ask.into(),
    };
    let ctx = egui::Context::default();
    // Not signed in: told why, then sent back once they are.
    let fake = server();
    signed(&fake);
    *fake.door.lock().unwrap() = Some(door.clone());
    let mut d = Dashboard::new(fake.clone());
    let why = "Sign in to open shop.example.com.";
    assert_eq!(d.sent_by().as_deref(), Some(why));
    d.form.email = "max@example.com".into();
    d.form.password = "x".into();
    let back = "https://shop.example.com/.hostrix/enter?pass=a.b.c";
    fake.ok("/v1/doors", serde_json::json!({ "url": back }));
    d.sign_in();
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert_eq!(fake.gone.lock().unwrap().as_deref(), Some(back));
    let asked = fake.asked.lock().unwrap();
    let call = asked.iter().find(|c| c.path == "/v1/doors").unwrap();
    let body: serde_json::Value = serde_json::from_str(call.body.as_deref().unwrap()).unwrap();
    assert_eq!(body, serde_json::json!({ "url": door.url, "ask": ask }));
    drop(asked);

    // Signed in already; the application is not there.
    let fake = server();
    fake.kept.lock().unwrap().replace("hxs_secret".into());
    *fake.door.lock().unwrap() = Some(door);
    fake.answer(
        "/v1/doors",
        Err(Failure {
            status: 404,
            message: r#"{"detail":"domain not found: shop.example.com"}"#.into(),
        }),
    );
    let mut d = Dashboard::new(fake.clone());
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert!(fake.gone.lock().unwrap().is_none());
    assert!(fake.door.lock().unwrap().is_none(), "not asked again");
    assert!(
        matches!(&d.said, Some((false, why)) if why.contains("not found")),
        "{:?}",
        d.said
    );
}

#[test]
fn what_is_recommended_is_read_then_answered_in_two_taps() {
    for word in [
        "oversized",
        "tight",
        "growth",
        "placement",
        "cost",
        "recurring",
        "unused",
        "capacity",
        "open",
        "applying",
        "done",
        "failed",
        "refused",
        "expired",
        "obsolete",
        "held",
        "not_held",
        "unknown",
    ] {
        let known = crate::i18n::WORDS
            .iter()
            .any(|(known, _, _)| *known == word);
        assert!(known, "{word}");
    }
    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let found = |id: i64, state: &str| {
        serde_json::json!({
            "id": id, "kind": "oversized", "subject": "shop, production", "cause": "too much",
            "evidence": ["at most 100 MiB in 7 days"], "confidence": 74,
            "action": { "do": "scale", "instances": null, "memory_mib": 144, "cpu_millis": null },
            "conditions": "a > b", "risk": "interrupts", "monthly_cost": -3_200_000,
            "currency": "EUR", "rollback": "scale it back", "needs": "deploy", "answerable": true,
            "state": state, "expires_at": "2027-01-02T00:00:00Z",
            "decided_at": (state != "open").then_some("2026-12-27T00:00:00Z"), "note": "seen",
            "outcome": null, "result": (state == "done").then_some("held"), "result_note": "fine",
        })
    };
    let open = "/v1/recommendations?state=open";
    fake.ok(open, serde_json::json!([found(3, "open")]));
    dashboard.open(Screen::Advice);
    for _ in 0..2 {
        frame(&ctx, &mut dashboard);
    }
    let Load::Loaded(all) = dashboard.advice.found.clone() else {
        panic!("{:?}", dashboard.advice.found)
    };
    assert_eq!(all[0].does(), "Runs it with 144 MiB of memory each");
    // Nothing was tapped: nothing is sent.
    dashboard.answer_advice(&all[0]);
    assert!(!dashboard.advice.sending);
    dashboard.advice.answering = Some((3, true));
    dashboard.advice.note = " fine ".into();
    frame_at(&ctx, &mut dashboard, 320.0);
    let used = frame_at(&ctx, &mut dashboard, 320.0);
    assert!(used.max.x <= 320.5, "{used:?}");
    let path = "/v1/recommendations/3";
    fake.ok(path, found(3, "applying"));
    fake.ok(open, serde_json::json!([found(3, "applying")]));
    dashboard.answer_advice(&all[0]);
    let sent: serde_json::Value =
        serde_json::from_str(last_call(&fake, path).body.as_deref().unwrap()).unwrap();
    let wanted =
        serde_json::json!({ "decision": "approve", "conditions": "a > b", "note": "fine" });
    assert_eq!(sent, wanted);
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    assert!(
        matches!(&dashboard.said, Some((true, _))),
        "{:?}",
        dashboard.said
    );
    assert!(matches!(&dashboard.advice.found, Load::Loaded(all) if all[0].state == "applying"));

    // Those of before, with what they gave, on a phone.
    let every = serde_json::json!([found(3, "done"), found(2, "refused")]);
    fake.ok("/v1/recommendations?state=all", every);
    dashboard.advice.all = true;
    dashboard.ask_advice();
    for lang in Lang::ALL {
        dashboard.set_lang(lang);
        frame_at(&ctx, &mut dashboard, 320.0);
        let used = frame_at(&ctx, &mut dashboard, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
    }
    assert!(matches!(&dashboard.advice.found, Load::Loaded(all) if all.len() == 2));
}

#[test]
fn an_organisation_sees_its_months_its_budget_and_its_invoices() {
    use crate::bills::{money, typed};
    assert_eq!(money(1_005_000, "EUR"), "1.01 EUR");
    assert_eq!(money(-12_340_000, "EUR"), "-12.34 EUR");
    assert_eq!(money(1_234_500, "KWD"), "1.235 KWD");
    assert_eq!(
        (typed(" 12,5 "), typed("0.02")),
        (Some(12_500_000), Some(20_000))
    );
    for wrong in ["", "0", "-1", "a", "1.2.3", ".5", "99999999999999"] {
        assert_eq!(typed(wrong), None, "{wrong}");
    }

    let fake = server();
    let (mut dashboard, ctx) = with_apps(&fake);
    let organization = serde_json::json!([{
        "id": "org_1", "name": "acme", "title": "acme", "created_at": "2026-12-23T18:00:00Z",
        "quotas": {}
    }]);
    let month = |month: &str, number: Option<&str>| {
        serde_json::json!({
            "month": month, "currency": "EUR", "usage": 40_000_000, "included": 25_000_000,
            "subscription": 20_000_000, "discount": 0, "credit": 0, "net": 35_000_000,
            "tax": 7_000_000, "total": 42_000_000, "number": number,
        })
    };
    let bill = |of: &str, number: Option<&str>| {
        let mut bill = month(of, number);
        let more = serde_json::json!({
            "organization": "acme", "priced": true, "discount_percent": 0, "tax_bps": 2000,
            "plan": { "name": "small", "monthly": 20_000_000, "included": 25_000_000 },
            "issued_at": number.map(|_| "2026-12-02T00:10:00Z"),
            "lines": [{ "resource": "vm_1", "kind": "machine", "name": "db-1", "project": null,
                "cpu": 40_000_000, "memory": 0, "disk": 0, "traffic": 0, "requests": 0,
                "amount": 40_000_000 }],
            "forecast": number.is_none().then(|| serde_json::json!({
                "days": 12, "total": 90_000_000, "net": 75_000_000, "low": 80_000_000,
                "high": 99_000_000,
            })),
        });
        let bill_of = bill.as_object_mut().unwrap();
        bill_of.extend(more.as_object().unwrap().clone());
        bill
    };
    let quantities = serde_json::json!({
        "cpu_hours": 40.0, "memory_gib_hours": 8.0, "disk_gib_hours": 100.0,
        "tx_bytes": 2048, "requests": 7,
    });
    let used = serde_json::json!({ "total": quantities, "days": [quantities, quantities] });
    let terms = |budget: Option<i64>| {
        serde_json::json!({
            "currency": "EUR", "subscriptions": [], "discounts": [], "credits": [],
            "budget": budget, "reached": budget.map(|_| 80), "foretold": true,
        })
    };
    // What a bill calls each thing is said by the server.
    for kind in [
        "application",
        "machine",
        "database",
        "volume",
        "bucket",
        "backups",
    ] {
        let known = crate::i18n::WORDS.iter().any(|(word, _, _)| *word == kind);
        assert!(known, "{kind}");
    }
    let of = |what: &str| format!("/v1/organizations/acme/{what}");
    fake.ok("/v1/organizations", organization);
    let both = serde_json::json!([month("2026-12", None), month("2026-11", Some("2026-00001")),]);
    fake.ok(&of("bills"), both);
    fake.ok(&of("billing"), terms(None));
    fake.ok(&of("bill"), bill("2026-12", None));
    fake.ok(&of("consumption"), used.clone());
    dashboard.open(Screen::Bills);
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    assert!(!dashboard.bills.waiting());
    assert!(matches!(&dashboard.bills.months, Load::Loaded(all) if all.len() == 2));
    let Load::Loaded(shown) = &dashboard.bills.bill else {
        panic!("{:?}", dashboard.bills.bill)
    };
    assert_eq!(shown.forecast.as_ref().unwrap().total, 90_000_000);

    // A budget that is not one is not sent.
    dashboard.bills.typed = Some("a lot".into());
    dashboard.set_budget();
    frame(&ctx, &mut dashboard);
    assert!(!dashboard.bills.sending);
    fake.ok(&of("budget"), terms(Some(50_000_000)));
    dashboard.bills.typed = Some("50".into());
    dashboard.set_budget();
    frame(&ctx, &mut dashboard);
    let sent = last_call(&fake, &of("budget"));
    assert_eq!(sent.method, "PUT");
    assert_eq!(sent.body.as_deref(), Some("{\"amount\":50000000}"));
    frame(&ctx, &mut dashboard);
    assert!(dashboard.bills.typed.is_none());
    assert!(
        matches!(&dashboard.bills.terms, Load::Loaded(t) if t.budget == Some(50_000_000) && t.reached == Some(80))
    );

    // A month that is over, and its invoice.
    fake.ok(
        &of("bill?month=2026-11"),
        bill("2026-11", Some("2026-00001")),
    );
    fake.ok(&of("consumption?month=2026-11"), used);
    dashboard.show_month("2026-11");
    for _ in 0..2 {
        frame(&ctx, &mut dashboard);
    }
    assert!(matches!(&dashboard.bills.bill, Load::Loaded(b) if b.month == "2026-11"));
    let invoice = of("invoices/2026-00001?format=csv");
    fake.answer(&invoice, Ok("what,name".into()));
    dashboard.take_invoice("2026-00001", "csv", "csv");
    frame(&ctx, &mut dashboard);
    assert_eq!(last_call(&fake, &invoice).method, "GET");
    frame(&ctx, &mut dashboard);
    assert!(dashboard.said.is_none());
}

fn this_phone() -> Here {
    Here::On(crate::notify::Given {
        endpoint: "https://web.push.apple.com/x".into(),
        keys: crate::notify::GivenKeys {
            p256dh: "BPub=".into(),
            auth: "aut".into(),
        },
    })
}

fn one_device(level: &str) -> serde_json::Value {
    serde_json::json!({
        "id": 7, "current": true, "name": "Safari on iPhone", "lang": "en", "level": level,
        "created_at": "2026-12-28T08:00:00Z", "sent_at": null, "trouble": null
    })
}

/// Someone signed in, on their account.
fn on_my_account(fake: &Arc<Fake>) -> (egui::Context, Dashboard) {
    signed(fake);
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    frame(&ctx, &mut dashboard);
    dashboard.sign_in();
    frame(&ctx, &mut dashboard);
    fake.ok("/v1/me/sessions", serde_json::json!([]));
    fake.ok("/v1/tokens", serde_json::json!([]));
    dashboard.open(Screen::Me);
    frame(&ctx, &mut dashboard);
    (ctx, dashboard)
}

fn sent_to(fake: &Fake, method: &str, path: &str) -> Vec<serde_json::Value> {
    let asked = fake.asked.lock().unwrap();
    let calls = asked
        .iter()
        .filter(|c| c.method == method && c.path == path);
    calls
        .map(|c| serde_json::from_str(c.body.as_deref().unwrap_or("null")).unwrap())
        .collect()
}

#[test]
fn a_phone_shows_notifications_once_asked() {
    let fake = server();
    *fake.here.lock().unwrap() = Some(Here::Off);
    let nobody = serde_json::json!({ "key": "the-key", "devices": [] });
    let mine = |level| serde_json::json!({ "key": "the-key", "devices": [one_device(level)] });
    fake.ok("/v1/me/push", nobody.clone());
    let (ctx, mut dashboard) = on_my_account(&fake);
    assert_eq!(dashboard.notify.here, Some(Here::Off));

    // Refused by the person: nothing goes to the server.
    fake.asked_to_show.lock().unwrap().0 = Some(Here::Refused);
    dashboard.turn_notices_on();
    frame(&ctx, &mut dashboard);
    assert!(!dashboard.notify.sending);
    assert!(sent_to(&fake, "POST", "/v1/me/push").is_empty());

    fake.asked_to_show.lock().unwrap().0 = Some(this_phone());
    dashboard.notify.level = "critical".into();
    fake.answer("/v1/me/push", Ok(one_device("critical").to_string()));
    fake.ok("/v1/me/push", mine("critical"));
    dashboard.turn_notices_on();
    for _ in 0..3 {
        frame(&ctx, &mut dashboard);
    }
    assert_eq!(
        fake.asked_to_show.lock().unwrap().1.as_deref(),
        Some("the-key")
    );
    let sent = sent_to(&fake, "POST", "/v1/me/push");
    assert_eq!(
        sent,
        [serde_json::json!({
            "endpoint": "https://web.push.apple.com/x", "p256dh": "BPub", "auth": "aut",
            "level": "critical", "lang": "en",
        })]
    );
    let kept = fake.kept("hostrix.push").unwrap();
    assert!(kept.contains("usr_1") && !kept.contains("apple"), "{kept}");

    fake.ok(
        "/v1/me/push/test",
        serde_json::json!([{ "id": 7, "name": "Safari on iPhone", "error": null }]),
    );
    fake.ok("/v1/me/push", mine("critical"));
    dashboard.test_notices();
    frame(&ctx, &mut dashboard);
    assert!(
        matches!(&dashboard.said, Some((true, _))),
        "{:?}",
        dashboard.said
    );
    frame(&ctx, &mut dashboard);

    fake.answer("/v1/me/push/7", Ok(String::new()));
    fake.ok("/v1/me/push", nobody);
    dashboard.turn_notices_off();
    frame(&ctx, &mut dashboard);
    assert_eq!(sent_to(&fake, "DELETE", "/v1/me/push/7").len(), 1);
    assert_eq!(fake.kept("hostrix.push"), None);
    assert_eq!(*fake.here.lock().unwrap(), Some(Here::Off));
}

#[test]
fn a_phone_is_told_again_once_its_owner_is_back() {
    let kept = r#"{"who":"usr_1","level":"critical","id":7}"#;
    // The same person: the server is told where this phone is.
    let fake = server();
    fake.keep("hostrix.push", Some(kept));
    *fake.here.lock().unwrap() = Some(this_phone());
    fake.answer("/v1/me/push", Ok(one_device("critical").to_string()));
    let _ = on_my_account(&fake);
    let sent = sent_to(&fake, "POST", "/v1/me/push");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["level"], "critical");

    // Someone else: the phone shows them nothing of the one before.
    let fake = server();
    fake.keep("hostrix.push", Some(&kept.replace("usr_1", "usr_2")));
    *fake.here.lock().unwrap() = Some(this_phone());
    let _ = on_my_account(&fake);
    assert!(sent_to(&fake, "POST", "/v1/me/push").is_empty());
    assert_eq!(fake.kept("hostrix.push"), None);
    assert_eq!(*fake.here.lock().unwrap(), Some(Here::Off));
}

#[test]
fn a_notification_opens_the_page_it_is_about() {
    let fake = server();
    signed(&fake);
    let mut dashboard = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    // Touched before signing in: it waits.
    *fake.opened.lock().unwrap() = Some("app/shop".into());
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.screen, Screen::Overview);
    dashboard.sign_in();
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.screen, Screen::App("shop".into()));
    // While it is open.
    *fake.opened.lock().unwrap() = Some("approvals".into());
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.screen, Screen::Approvals);
    // What is not a page leaves where one is.
    for odd in ["", "app/", "app/../x", "app/Shop", "https://example.com"] {
        *fake.opened.lock().unwrap() = Some(odd.into());
        frame(&ctx, &mut dashboard);
        assert_eq!(dashboard.screen, Screen::Approvals, "{odd}");
    }
}

/// Every state of the browser is drawn, in the three languages.
#[test]
fn how_the_browser_stands_is_said() {
    for here in [
        Here::Cannot,
        Here::ToInstall,
        Here::Refused,
        Here::Off,
        this_phone(),
        Here::Failed("no".into()),
    ] {
        for lang in [Lang::En, Lang::Fr, Lang::Es] {
            let fake = server();
            *fake.here.lock().unwrap() = Some(here.clone());
            fake.ok(
                "/v1/me/push",
                serde_json::json!({ "key": "the-key", "devices": [one_device("warning")] }),
            );
            let (ctx, mut dashboard) = on_my_account(&fake);
            dashboard.lang = lang;
            frame(&ctx, &mut dashboard);
            assert_eq!(dashboard.notify.here, Some(here.clone()));
        }
    }
}

/// A page that needs an organisation makes the first one itself, and goes on.
#[test]
fn the_first_organization_is_made_where_it_is_needed() {
    let acme = serde_json::json!([{
        "id": "org_1", "name": "acme", "title": "acme", "created_at": "2026-12-23T18:00:00Z",
        "quotas": {}
    }]);
    for screen in [
        Screen::Services,
        Screen::Databases,
        Screen::Buckets,
        Screen::Bills,
        Screen::Machines,
    ] {
        let fake = server();
        fake.kept.lock().unwrap().replace("hxs_secret".into());
        let ctx = egui::Context::default();
        let mut dashboard = Dashboard::new(fake.clone());
        frame(&ctx, &mut dashboard);
        fake.answer("/v1/organizations", Ok("[]".into()));
        dashboard.open(screen.clone());
        frame(&ctx, &mut dashboard);
        dashboard.organizations.name = " acme ".into();
        for lang in Lang::ALL {
            dashboard.set_lang(lang);
            frame_at(&ctx, &mut dashboard, 320.0);
            let used = frame_at(&ctx, &mut dashboard, 320.0);
            assert!(used.max.x <= 320.5, "{screen:?} {lang:?}: {used:?}");
        }
        let asked = || {
            let calls = fake.asked.lock().unwrap();
            let to = calls.iter().filter(|c| c.path == "/v1/organizations");
            to.map(|c| c.method).collect::<Vec<_>>()
        };
        let before = asked().len();
        fake.answer("/v1/organizations", Ok("{}".into()));
        fake.answer("/v1/organizations", Ok(acme.to_string()));
        dashboard.make_organization();
        frame(&ctx, &mut dashboard);
        let given = {
            let calls = fake.asked.lock().unwrap();
            let post = calls.iter().rfind(|c| c.method == "POST").unwrap();
            assert_eq!(post.path, "/v1/organizations");
            post.body.clone().unwrap()
        };
        assert_eq!(given, serde_json::json!({ "name": "acme" }).to_string());
        assert_eq!(asked()[before..], ["POST", "GET"], "{screen:?}");
    }
}

/// Every button is as high as a finger: the small ones of egui are not.
#[test]
fn no_button_is_too_small_to_touch() {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for file in std::fs::read_dir(here).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|kind| kind != "rs") || path.ends_with("tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("small_button("), "{}", path.display());
        for (at, _) in text.match_indices("Button::new(") {
            // Its end: where its parenthesis closes.
            let mut depth = 0;
            let end = text[at..].find(|c: char| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                c == ')' && depth == 0
            });
            let after = text[at + end.unwrap() + 1..].trim_start();
            let line = text[..at].lines().count();
            assert!(!after.starts_with(".small()"), "{}:{line}", path.display());
        }
    }
}

/// What an application deleted had is given to the one made again, from its
/// page or from that of the backups.
#[test]
fn the_data_of_a_deleted_application_is_given_back() {
    let fake = server();
    fake.kept.lock().unwrap().replace("hxs_secret".into());
    let ctx = egui::Context::default();
    let mut dashboard = Dashboard::new(fake.clone());
    frame(&ctx, &mut dashboard);
    let aside = serde_json::json!([
        { "id": "app_1-5", "app": "app_1", "name": "shop", "deleted_at": "2026-12-20T18:00:00Z",
          "until": "2027-01-19T18:00:00Z",
          "volumes": [{ "name": "data", "bytes": 4096, "files": 2 }] },
        { "id": "app_2-6", "app": "app_2", "name": "notes", "deleted_at": "2026-12-19T18:00:00Z",
          "until": null, "volumes": [{ "name": "files", "bytes": 10, "files": 1 }] }
    ]);
    let all = "/v1/volumes/deleted";
    fake.answer(all, Ok(aside.to_string()));
    dashboard.open(Screen::Backups);
    for lang in Lang::ALL {
        dashboard.set_lang(lang);
        for giving in [None, Some(("app_1-5".to_owned(), "shop".to_owned()))] {
            dashboard.gone.giving = giving;
            frame_at(&ctx, &mut dashboard, 320.0);
            let used = frame_at(&ctx, &mut dashboard, 320.0);
            assert!(used.max.x <= 320.5, "{lang:?}: {used:?}");
        }
    }
    let Load::Loaded(shown) = &dashboard.gone.all else {
        panic!("{:?}", dashboard.gone.all)
    };
    assert_eq!((shown.len(), shown[1].until.as_ref()), (2, None));

    let give = format!("{all}/app_1-5/give");
    fake.answer(&give, Ok("[]".into()));
    fake.answer(all, Ok("[]".into()));
    dashboard.give_gone("app_1-5", " shop ");
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    let calls = fake.asked.lock().unwrap();
    let post = calls.iter().find(|c| c.path == give).unwrap();
    assert_eq!(post.method, "POST");
    let body = post.body.clone().unwrap();
    assert_eq!(body, serde_json::json!({ "app": "shop" }).to_string());
    drop(calls);
    assert_eq!(dashboard.gone.all, Load::Loaded(Vec::new()));
}
