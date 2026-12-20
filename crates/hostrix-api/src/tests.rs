use std::sync::Arc;
use std::time::Duration;

use hostrix_core::clock::ManualClock;
use hostrix_database::{Database, DatabaseOptions, migrations};
use paquets::test::TestClient;
use serde_json::Value;

use hostrix_database::models::Role;

use super::*;

async fn client() -> (tempfile::TempDir, ManualClock, TestClient) {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::default();
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    let mut state = ApiState::new(stores);
    state.public_url = Some("https://hostrix.example.com".into());
    (dir, clock, TestClient::new(app(state)))
}

#[tokio::test]
async fn health_says_the_database_answers() {
    let (_dir, _clock, client) = client().await;
    let res = client.get("/health").await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.header(VERSION_HEADER), Some("v1"));
    let body: Value = res.json();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["database"], "ok");
}

#[tokio::test]
async fn info_gives_the_versions_and_the_uptime() {
    let (_dir, clock, client) = client().await;
    clock.advance(Duration::from_secs(90));
    let res = client.get("/v1/info").await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json();
    assert_eq!(body["name"], "HOSTRIX");
    assert_eq!(body["version"], hostrix_core::version());
    assert_eq!(body["api"]["version"], "v1");
    assert_eq!(body["api"]["supported"], serde_json::json!(["v1"]));
    assert_eq!(body["uptime_secs"], 90);
    assert_eq!(body["started_at"], "2026-01-01T00:00:00Z");
    assert_eq!(body["public_url"], "https://hostrix.example.com");
}

#[tokio::test]
async fn errors_are_problem_details_with_a_code() {
    let (_dir, _clock, client) = client().await;
    let res = client.get("/v1/nothing").await;
    assert_eq!(res.status(), 404);
    assert!(
        res.header("content-type")
            .is_some_and(|c| c.starts_with("application/problem+json")),
        "{:?}",
        res.header("content-type")
    );
    assert_eq!(res.header(VERSION_HEADER), Some("v1"));
    let body: Value = res.json();
    assert_eq!(body["status"], 404);
    assert_eq!(body["code"], "not_found");
    assert_eq!(body["instance"], "/v1/nothing");

    let res = client.get("/v2/info").await;
    assert_eq!(res.status(), 404);
    let body: Value = res.json();
    assert_eq!(body["code"], "unsupported_version");
    assert_eq!(body["supported"], serde_json::json!(["v1"]));
    assert!(
        body["detail"]
            .as_str()
            .unwrap()
            .contains("does not serve the API v2")
    );

    let res = client.post("/v1/info").await;
    assert_eq!(res.status(), 405);
    let body: Value = res.json();
    assert_eq!(body["code"], "method_not_allowed");
}

#[tokio::test]
async fn the_shield_stands_in_front() {
    let (_dir, _clock, client) = client().await;
    let res = client.get("/v1/info").await;
    assert!(
        res.header("x-request-id").is_some(),
        "every response has a request id"
    );
    assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    let attack = client.get("/v1/info?q=1%27%20OR%20%271%27=%271").await;
    assert_eq!(attack.status(), 403, "the WAF stops an SQL injection");
}

#[tokio::test]
async fn hostrix_errors_keep_their_status_and_code() {
    let mut app = App::new();
    app.get("/:case", |req: Request| async move {
        let error = match req.param("case").unwrap_or_default() {
            "missing" => HostrixError::not_found("application", "shop"),
            "taken" => HostrixError::Conflict("taken".into()),
            "bad" => HostrixError::invalid("bad name"),
            "busy" => HostrixError::Unavailable("busy".into()),
            _ => HostrixError::other("secret detail"),
        };
        Err::<Json<()>, _>(ApiError(error))
    });
    let client = TestClient::new(app);
    for (case, status, code) in [
        ("missing", 404, "not_found"),
        ("taken", 409, "conflict"),
        ("bad", 400, "invalid_input"),
        ("busy", 503, "unavailable"),
        ("boom", 500, "internal"),
    ] {
        let res = client.get(&format!("/{case}")).await;
        assert_eq!(res.status(), status);
        let body = res.text();
        let json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["code"], code, "{body}");
        assert!(
            !body.contains("secret detail"),
            "internal details stay in the logs: {body}"
        );
    }
}

#[test]
fn versions_are_read_from_the_path() {
    assert_eq!(path_version("/v1/info"), Some("v1"));
    assert_eq!(path_version("/v12"), Some("v12"));
    assert_eq!(path_version("/video/1"), None);
    assert_eq!(path_version("/health"), None);
    assert_eq!(path_version("/v/1"), None);
    assert_eq!(code_for_status(413), "payload_too_large");
    assert_eq!(code_for_status(502), "internal");
}

const PASSWORD: &str = "correct horse battery staple";

async fn client_with_owner() -> (tempfile::TempDir, TestClient) {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let state = ApiState::new(stores);
    state
        .auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    (dir, TestClient::new(app(state)))
}

async fn sign_in(client: &TestClient) -> String {
    let res = client
        .post("/v1/auth/sign-in")
        .json(&serde_json::json!({ "email": "max@example.com", "password": PASSWORD }))
        .await;
    assert_eq!(res.status(), 201, "{}", res.text());
    res.json::<Value>()["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn sign_in_me_and_sign_out() {
    let (_dir, client) = client_with_owner().await;
    let res = client.get("/v1/me").await;
    assert_eq!(res.status(), 401);
    assert_eq!(res.json::<Value>()["code"], "unauthenticated");

    let wrong = client
        .post("/v1/auth/sign-in")
        .json(&serde_json::json!({ "email": "max@example.com", "password": "nope nope nope" }))
        .await;
    assert_eq!(wrong.status(), 401);
    let bad = client
        .post("/v1/auth/sign-in")
        .json(&serde_json::json!({ "email": "max@example.com" }))
        .await;
    assert_eq!(bad.status(), 400);
    assert_eq!(bad.json::<Value>()["code"], "invalid_input");

    let token = sign_in(&client).await;
    let bearer = format!("Bearer {token}");
    let me = client.get("/v1/me").header("authorization", &bearer).await;
    assert_eq!(me.status(), 200);
    let body: Value = me.json();
    assert_eq!(body["user"]["email"], "max@example.com");
    assert_eq!(body["user"]["role"], "owner");
    assert_eq!(body["via"], "session");
    assert!(body["user"].get("password_hash").is_none());

    let out = client
        .post("/v1/auth/sign-out")
        .header("authorization", &bearer)
        .await;
    assert_eq!(out.status(), 204);
    let after = client.get("/v1/me").header("authorization", &bearer).await;
    assert_eq!(after.status(), 401);
}

#[tokio::test]
async fn api_tokens_through_the_api() {
    let (_dir, client) = client_with_owner().await;
    let session = format!("Bearer {}", sign_in(&client).await);
    let made = client
        .post("/v1/tokens")
        .header("authorization", &session)
        .json(&serde_json::json!({ "name": "CI", "valid_for_days": 30 }))
        .await;
    assert_eq!(made.status(), 201, "{}", made.text());
    let made: Value = made.json();
    let token = made["token"].as_str().unwrap().to_string();
    assert!(token.starts_with("hxt_"));
    assert!(made["expires_at"].is_string());

    let with_token = format!("Bearer {token}");
    let me = client
        .get("/v1/me")
        .header("authorization", &with_token)
        .await;
    assert_eq!(me.json::<Value>()["via"], "token");
    let out = client
        .post("/v1/auth/sign-out")
        .header("authorization", &with_token)
        .await;
    assert_eq!(out.status(), 400, "a token is revoked, not signed out");

    let listed = client
        .get("/v1/tokens")
        .header("authorization", &session)
        .await;
    let listed: Value = listed.json();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["name"], "CI");
    assert!(listed[0].get("token").is_none() && listed[0].get("token_hash").is_none());

    let id = made["id"].as_str().unwrap();
    let gone = client
        .delete(&format!("/v1/tokens/{id}"))
        .header("authorization", &session)
        .await;
    assert_eq!(gone.status(), 204);
    let me = client
        .get("/v1/me")
        .header("authorization", &with_token)
        .await;
    assert_eq!(me.status(), 401);
    let again = client
        .delete(&format!("/v1/tokens/{id}"))
        .header("authorization", &session)
        .await;
    assert_eq!(again.status(), 404);
    let junk = client
        .delete("/v1/tokens/nope")
        .header("authorization", &session)
        .await;
    assert_eq!(junk.status(), 404);
}

#[tokio::test]
async fn two_factor_authentication_through_the_api() {
    let (_dir, client) = client_with_owner().await;
    let session = format!("Bearer {}", sign_in(&client).await);
    let setup: Value = client
        .post("/v1/me/totp/setup")
        .header("authorization", &session)
        .await
        .json();
    let secret = setup["secret"].as_str().unwrap().to_string();
    assert!(
        setup["uri"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/")
    );

    let key = hostrix_auth::totp::base32_decode(&secret).unwrap();
    // The clock of the stores is stopped on 2026-01-01.
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .unwrap()
        .timestamp();
    let code = format!(
        "{:06}",
        hostrix_auth::totp::code_at(&key, hostrix_auth::totp::step_of(now))
    );
    let enabled = client
        .post("/v1/me/totp/enable")
        .header("authorization", &session)
        .json(&serde_json::json!({ "secret": secret, "code": code }))
        .await;
    assert_eq!(enabled.status(), 200, "{}", enabled.text());
    let codes = enabled.json::<Value>()["recovery_codes"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(codes.len(), 10);

    let needs = client
        .post("/v1/auth/sign-in")
        .json(&serde_json::json!({ "email": "max@example.com", "password": PASSWORD }))
        .await;
    assert_eq!(needs.status(), 401);
    assert_eq!(needs.json::<Value>()["code"], "totp_required");
    let with_code = client
        .post("/v1/auth/sign-in")
        .json(&serde_json::json!({ "email": "max@example.com", "password": PASSWORD, "code": codes[0] }))
        .await;
    assert_eq!(with_code.status(), 201, "{}", with_code.text());

    // An API token cannot turn it off.
    let token: Value = client
        .post("/v1/tokens")
        .header("authorization", &session)
        .json(&serde_json::json!({ "name": "ci" }))
        .await
        .json();
    let off = client
        .post("/v1/me/totp/disable")
        .header(
            "authorization",
            &format!("Bearer {}", token["token"].as_str().unwrap()),
        )
        .json(&serde_json::json!({ "password": PASSWORD }))
        .await;
    assert_eq!(off.status(), 403);
    let off = client
        .post("/v1/me/totp/disable")
        .header("authorization", &session)
        .json(&serde_json::json!({ "password": PASSWORD }))
        .await;
    assert_eq!(off.status(), 204);
}

/// An API with one signed-in user of each role; their session headers, lowest role first.
async fn client_with_every_role() -> (tempfile::TempDir, TestClient, Vec<(Role, String)>) {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let mut state = ApiState::new(stores);
    // A few hundred requests from one address: above the default limit.
    state.rate_limit = (10_000, 10_000);
    state
        .auth
        .bootstrap_owner("owner@example.com", "Owner", PASSWORD)
        .await
        .unwrap();
    for (email, role) in [
        ("viewer@example.com", Role::Viewer),
        ("dev@example.com", Role::Developer),
        ("admin@example.com", Role::Admin),
    ] {
        state
            .auth
            .create_user(email, "Someone", role, PASSWORD)
            .await
            .unwrap();
    }
    let mut sessions = Vec::new();
    for (email, role) in [
        ("viewer@example.com", Role::Viewer),
        ("dev@example.com", Role::Developer),
        ("admin@example.com", Role::Admin),
        ("owner@example.com", Role::Owner),
    ] {
        let opened = state
            .auth
            .sign_in(hostrix_auth::SignIn::new(email, PASSWORD))
            .await
            .unwrap();
        sessions.push((role, format!("Bearer {}", opened.token.expose())));
    }
    (dir, TestClient::new(app(state)), sessions)
}

fn concrete(path: &str) -> String {
    if path.starts_with("/v1/tokens/") {
        path.replace(":id", &ApiTokenId::new().to_string())
    } else {
        path.replace(":id", &UserId::new().to_string())
    }
}

async fn call(client: &TestClient, spec: &RouteSpec, auth: Option<&str>) -> u16 {
    let method: paquets::vitesse::http::Method = spec.method.parse().unwrap();
    let mut req = client.request(method, &concrete(spec.path));
    if let Some(auth) = auth {
        req = req.header("authorization", auth);
    }
    if spec.method != "GET" {
        req = req.json(&serde_json::json!({}));
    }
    req.await.status().as_u16()
}

#[tokio::test]
async fn every_route_says_who_may_use_it() {
    let (_dir, client, sessions) = client_with_every_role().await;
    for spec in ROUTES {
        let anonymous = call(&client, spec, None).await;
        match spec.access {
            Access::Public => assert_ne!(anonymous, 401, "{spec:?}"),
            Access::Signed | Access::Needs(_) => assert_eq!(anonymous, 401, "{spec:?}"),
        }
        if let Access::Needs(permission) = spec.access {
            for (role, auth) in &sessions {
                let status = call(&client, spec, Some(auth)).await;
                if hostrix_permissions::allows(*role, permission) {
                    assert!(
                        ![401, 403, 405].contains(&status),
                        "{role:?} {spec:?}: {status}"
                    );
                } else {
                    assert_eq!(status, 403, "{role:?} {spec:?}");
                }
            }
        }
        // The route exists: the owner never gets "no such route" (signing
        // out would end the session the rest of the test uses).
        if spec.path == "/v1/auth/sign-out" {
            continue;
        }
        let (_, owner) = sessions.last().unwrap();
        let status = call(&client, spec, Some(owner)).await;
        assert_ne!(status, 405, "{spec:?}");
        if !spec.path.contains(":id") {
            assert_ne!(status, 404, "{spec:?}");
        }
    }
}

#[tokio::test]
async fn admins_manage_users_within_their_reach() {
    let (_dir, client, sessions) = client_with_every_role().await;
    let admin = &sessions[2].1;
    let dev = &sessions[1].1;

    let made = client
        .post("/v1/users")
        .header("authorization", admin)
        .json(&serde_json::json!({
            "email": "new@example.com", "name": "New", "role": "developer", "password": PASSWORD
        }))
        .await;
    assert_eq!(made.status(), 201, "{}", made.text());
    let made: Value = made.json();
    assert_eq!(made["role"], "developer");

    let owner = client
        .post("/v1/users")
        .header("authorization", admin)
        .json(&serde_json::json!({
            "email": "boss@example.com", "name": "Boss", "role": "owner", "password": PASSWORD
        }))
        .await;
    assert_eq!(owner.status(), 403);

    let id = made["id"].as_str().unwrap();
    let promoted = client
        .patch(&format!("/v1/users/{id}"))
        .header("authorization", admin)
        .json(&serde_json::json!({ "role": "admin" }))
        .await;
    assert_eq!(promoted.json::<Value>()["role"], "admin");

    // Disabling a user ends their sessions at once.
    let users: Value = client
        .get("/v1/users")
        .header("authorization", admin)
        .await
        .json();
    let dev_id = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["email"] == "dev@example.com")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let disabled = client
        .patch(&format!("/v1/users/{dev_id}"))
        .header("authorization", admin)
        .json(&serde_json::json!({ "disabled": true }))
        .await;
    assert_eq!(disabled.status(), 200, "{}", disabled.text());
    assert_eq!(
        client
            .get("/v1/me")
            .header("authorization", dev)
            .await
            .status(),
        401
    );

    let me: Value = client
        .get("/v1/me")
        .header("authorization", admin)
        .await
        .json();
    let own = client
        .patch(&format!("/v1/users/{}", me["user"]["id"].as_str().unwrap()))
        .header("authorization", admin)
        .json(&serde_json::json!({ "disabled": true }))
        .await;
    assert_eq!(own.status(), 400);

    let audit: Value = client
        .get("/v1/audit?limit=5&action=user.")
        .header("authorization", admin)
        .await
        .json();
    let actions: Vec<&str> = audit
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert_eq!(actions[..3], ["user.update", "user.update", "user.create"]);
    assert!(audit[0]["actor"]["user"].is_string());
    assert_eq!(audit[0]["details"]["disabled"]["to"], true);
    let bad = client
        .get("/v1/audit?limit=oops")
        .header("authorization", admin)
        .await;
    assert_eq!(bad.status(), 400);
}

#[tokio::test]
async fn too_many_requests_are_slowed_down() {
    let (_dir, _clock, client) = client().await;
    let mut statuses = Vec::new();
    for _ in 0..60 {
        statuses.push(client.get("/v1/info").await.status().as_u16());
    }
    assert_eq!(statuses[0], 200);
    assert_eq!(*statuses.last().unwrap(), 429, "past the burst of 50");
}

#[tokio::test]
async fn guessing_passwords_gets_a_429_with_retry_after() {
    let (_dir, client) = client_with_owner().await;
    for _ in 0..5 {
        let res = client
            .post("/v1/auth/sign-in")
            .json(&serde_json::json!({ "email": "max@example.com", "password": "a wrong guess!!" }))
            .await;
        assert_eq!(res.status(), 401);
    }
    let res = client
        .post("/v1/auth/sign-in")
        .json(&serde_json::json!({ "email": "max@example.com", "password": PASSWORD }))
        .await;
    assert_eq!(res.status(), 429);
    assert_eq!(res.header("retry-after"), Some("60"));
    let body: Value = res.json();
    assert_eq!(body["code"], "limit_exceeded");
    assert_eq!(body["retryable"], true);
}

#[tokio::test]
async fn responses_carry_the_security_headers() {
    let (_dir, _clock, client) = client().await;
    for path in ["/health", "/v1/info", "/v1/nothing"] {
        let res = client.get(path).await;
        assert_eq!(
            res.header("x-content-type-options"),
            Some("nosniff"),
            "{path}"
        );
        assert_eq!(res.header("referrer-policy"), Some("no-referrer"), "{path}");
        assert_eq!(res.header("cache-control"), Some("no-store"), "{path}");
        let csp = res.header("content-security-policy").unwrap_or_default();
        assert!(
            csp.contains("default-src 'none'") && csp.contains("frame-ancestors 'none'"),
            "{path}: {csp}"
        );
    }
}

#[tokio::test]
async fn behind_a_trusted_proxy_each_client_is_counted_apart() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let mut state = ApiState::new(stores);
    state.trust_proxy = true;
    state
        .auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let client = TestClient::new(app(state));
    let attempt = |from: &'static str, email: String, password: &'static str| {
        client
            .post("/v1/auth/sign-in")
            .header("x-forwarded-for", from)
            .json(&serde_json::json!({ "email": email, "password": password }))
    };
    // One address tries twenty accounts and is stopped...
    for n in 0..20 {
        let res = attempt(
            "203.0.113.7",
            format!("guess{n}@example.com"),
            "a wrong guess!!",
        )
        .await;
        assert_eq!(res.status(), 401);
    }
    let res = attempt("203.0.113.7", "max@example.com".into(), PASSWORD).await;
    assert_eq!(res.status(), 429);
    // ...while another one, behind the same proxy, still signs in.
    let res = attempt("198.51.100.4", "max@example.com".into(), PASSWORD).await;
    assert_eq!(res.status(), 201, "{}", res.text());
}

#[tokio::test]
async fn applications_are_created_listed_changed_and_deleted() {
    let (_dir, client, sessions) = client_with_every_role().await;
    let (viewer, dev, admin) = (&sessions[0].1, &sessions[1].1, &sessions[2].1);

    let made = client
        .post("/v1/apps")
        .header("authorization", dev)
        .json(&serde_json::json!({ "name": "shop", "repository": "max/shop" }))
        .await;
    assert_eq!(made.status(), 201, "{}", made.text());
    let location = made.header("location").unwrap().to_string();
    let made: Value = made.json();
    assert_eq!(made["branch"], "main");
    assert_eq!(made["auto_deploy"], true);
    assert_eq!(
        location,
        format!("/v1/apps/{}", made["id"].as_str().unwrap())
    );

    let again = client
        .post("/v1/apps")
        .header("authorization", dev)
        .json(&serde_json::json!({ "name": "shop" }))
        .await;
    assert_eq!(again.status(), 409);
    let bad = client
        .post("/v1/apps")
        .header("authorization", dev)
        .json(&serde_json::json!({ "name": "Shop!" }))
        .await;
    assert_eq!(bad.status(), 400);

    // Viewers see it, by id or by name, with its production environment.
    let by_name: Value = client
        .get("/v1/apps/shop")
        .header("authorization", viewer)
        .await
        .json();
    assert_eq!(by_name["id"], made["id"]);
    assert_eq!(by_name["environments"][0]["name"], "production");
    assert_eq!(by_name["domains"], serde_json::json!([]));
    let by_id = client.get(&location).header("authorization", viewer).await;
    assert_eq!(by_id.status(), 200);
    let list: Value = client
        .get("/v1/apps")
        .header("authorization", viewer)
        .await
        .json();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(
        client
            .get("/v1/apps/nothing")
            .header("authorization", viewer)
            .await
            .status(),
        404
    );

    // Changes: renamed, branch, mode set, repository cleared.
    let changed = client
        .patch("/v1/apps/shop")
        .header("authorization", dev)
        .json(&serde_json::json!({
            "name": "store", "branch": "release", "mode": "container", "repository": null,
            "auto_deploy": false
        }))
        .await;
    assert_eq!(changed.status(), 200, "{}", changed.text());
    let changed: Value = changed.json();
    assert_eq!(changed["name"], "store");
    assert_eq!(changed["mode"], "container");
    assert_eq!(changed["repository"], Value::Null);
    assert_eq!(changed["auto_deploy"], false);
    let unknown = client
        .patch("/v1/apps/store")
        .header("authorization", dev)
        .json(&serde_json::json!({ "stack": "rust" }))
        .await;
    assert_eq!(unknown.status(), 400);

    // Deleting takes an admin and the name repeated.
    assert_eq!(
        client
            .delete("/v1/apps/store?confirm=store")
            .header("authorization", dev)
            .await
            .status(),
        403
    );
    assert_eq!(
        client
            .delete("/v1/apps/store?confirm=shop")
            .header("authorization", admin)
            .await
            .status(),
        400
    );
    assert_eq!(
        client
            .delete("/v1/apps/store?confirm=store")
            .header("authorization", admin)
            .await
            .status(),
        204
    );
    assert_eq!(
        client
            .get("/v1/apps/store")
            .header("authorization", viewer)
            .await
            .status(),
        404
    );

    // Each change is in the audit log, with what changed.
    let log: Value = client
        .get("/v1/audit?action=app.")
        .header("authorization", admin)
        .await
        .json();
    let actions: Vec<&str> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert_eq!(actions, ["app.delete", "app.update", "app.create"]);
    assert_eq!(
        log[1]["details"]["name"],
        serde_json::json!({ "from": "shop", "to": "store" })
    );
    assert_eq!(log[1]["app"], made["id"]);
}

mod live {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMessage;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    use super::*;

    type Socket = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    /// A real server on a free port, its address, the owner's token and the bus.
    async fn serve(
        public_url: Option<&str>,
        recheck: Duration,
    ) -> (
        tempfile::TempDir,
        SocketAddr,
        String,
        Arc<EventBus>,
        ManualClock,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        o.sync = false;
        let db = Database::open(o).unwrap();
        migrations::migrate(&db).await.unwrap();
        let clock = ManualClock::default();
        let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
        let mut state = ApiState::new(stores);
        state.public_url = public_url.map(str::to_string);
        state.rate_limit = (10_000, 10_000);
        state.recheck_every = recheck;
        state
            .auth
            .bootstrap_owner("max@example.com", "Max", PASSWORD)
            .await
            .unwrap();
        let session = state
            .auth
            .sign_in(hostrix_auth::SignIn::new("max@example.com", PASSWORD))
            .await
            .unwrap();
        let bus = Arc::clone(&state.events);
        let server = bind(app(state), "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let addr = server.local_addr();
        tokio::spawn(server.with_graceful_shutdown(std::future::pending::<()>()));
        (
            dir,
            addr,
            format!("Bearer {}", session.token.expose()),
            bus,
            clock,
        )
    }

    async fn open(url: String, headers: &[(&str, &str)]) -> Result<Socket, u16> {
        let mut req = url.into_client_request().unwrap();
        for (name, value) in headers {
            let name: tokio_tungstenite::tungstenite::http::HeaderName = name.parse().unwrap();
            req.headers_mut().insert(name, value.parse().unwrap());
        }
        match tokio_tungstenite::connect_async(req).await {
            Ok((socket, _)) => Ok(socket),
            Err(tokio_tungstenite::tungstenite::Error::Http(res)) => Err(res.status().as_u16()),
            Err(e) => panic!("{e}"),
        }
    }

    async fn next_json(socket: &mut Socket) -> Value {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
                .await
                .expect("an event in time")
                .unwrap()
                .unwrap();
            if let WsMessage::Text(text) = message {
                return serde_json::from_str(&text).unwrap();
            }
        }
    }

    async fn http(
        addr: SocketAddr,
        method: &str,
        path: &str,
        auth: &str,
        body: &str,
    ) -> (u16, Value) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nhost: {addr}\r\nauthorization: {auth}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).await.unwrap();
        let status = out[9..12].parse().unwrap();
        let json = out
            .split_once("\r\n\r\n")
            .and_then(|(_, b)| serde_json::from_str(b).ok())
            .unwrap_or(Value::Null);
        (status, json)
    }

    #[tokio::test]
    async fn the_socket_streams_the_events_asked_for() {
        let (_dir, addr, owner, bus, clock) = serve(None, Duration::from_secs(60)).await;
        let url = format!("ws://{addr}/v1/events?kinds=app_created,alert");
        let mut socket = open(url, &[("authorization", &owner)]).await.unwrap();

        // An application made through the API reaches the socket...
        let (status, made) = http(addr, "POST", "/v1/apps", &owner, r#"{"name":"shop"}"#).await;
        assert_eq!(status, 201);
        let event = next_json(&mut socket).await;
        assert_eq!(event["type"], "app_created");
        assert_eq!(event["app"], made["id"]);

        // ...a kind not asked for does not, an alert does.
        bus.publish(Event::new(
            &clock,
            None,
            EventKind::BuildLog {
                build: BuildId::new(),
                line: "x".into(),
            },
        ));
        bus.publish(Event::new(
            &clock,
            None,
            EventKind::Alert {
                severity: Severity::Warning,
                message: "disk".into(),
            },
        ));
        assert_eq!(next_json(&mut socket).await["type"], "alert");

        // One application only, with what happened before.
        let url = format!("ws://{addr}/v1/events?app=shop&replay=true");
        let mut shop = open(url, &[("authorization", &owner)]).await.unwrap();
        let first = next_json(&mut shop).await;
        assert_eq!(first["type"], "app_created");
        assert_eq!(first["app"], made["id"]);
        socket.send(WsMessage::Close(None)).await.unwrap();
    }

    #[tokio::test]
    async fn the_socket_checks_who_opens_it() {
        let (_dir, addr, owner, _bus, _clock) =
            serve(Some("https://hostrix.example.com"), Duration::from_secs(60)).await;
        let url = format!("ws://{addr}/v1/events");
        assert_eq!(open(url.clone(), &[]).await.err(), Some(401));
        assert_eq!(
            open(format!("{url}?kinds=nothing"), &[("authorization", &owner)])
                .await
                .err(),
            Some(400)
        );
        assert_eq!(
            open(format!("{url}?app=nothing"), &[("authorization", &owner)])
                .await
                .err(),
            Some(404)
        );
        // A page of another site is refused, the dashboard is let in.
        let evil = [
            ("authorization", owner.as_str()),
            ("origin", "https://evil.example"),
        ];
        assert_eq!(open(url.clone(), &evil).await.err(), Some(403));
        let dashboard = [
            ("authorization", owner.as_str()),
            ("origin", "https://hostrix.example.com"),
        ];
        assert!(open(url.clone(), &dashboard).await.is_ok());

        // A browser uses a ticket, once.
        let (status, ticket) = http(addr, "POST", "/v1/events/ticket", &owner, "").await;
        assert_eq!(status, 201);
        assert_eq!(ticket["expires_in"], 30);
        let ticket = ticket["ticket"].as_str().unwrap();
        let with_ticket = format!("{url}?ticket={ticket}");
        let origin = [("origin", "https://hostrix.example.com")];
        assert!(open(with_ticket.clone(), &origin).await.is_ok());
        assert_eq!(open(with_ticket, &origin).await.err(), Some(401));

        // A plain request is told to upgrade.
        let (status, _) = http(addr, "GET", "/v1/events", &owner, "").await;
        assert_eq!(status, 426);
    }

    #[tokio::test]
    async fn a_revoked_session_is_disconnected() {
        let (_dir, addr, owner, _bus, _clock) = serve(None, Duration::from_millis(200)).await;
        let mut socket = open(
            format!("ws://{addr}/v1/events"),
            &[("authorization", &owner)],
        )
        .await
        .unwrap();
        let (status, _) = http(addr, "POST", "/v1/auth/sign-out", &owner, "").await;
        assert_eq!(status, 204);
        let closed = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap();
        match closed {
            Some(Ok(WsMessage::Close(Some(frame)))) => assert_eq!(u16::from(frame.code), 4401),
            other => panic!("expected a close, got {other:?}"),
        }
    }
}
