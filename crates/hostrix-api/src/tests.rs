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
    assert_eq!(body["api"]["supported"], serde_json::json!(["v1", "v2"]));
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
    assert_eq!(body["supported"], serde_json::json!(["v1", "v2"]));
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
        .json(&serde_json::json!({ "password": PASSWORD, "secret": secret, "code": code }))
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
    assert_eq!(off.status(), 401);
    assert_eq!(off.json::<Value>()["code"], "totp_required");
    let me: Value = client
        .get("/v1/me")
        .header("authorization", &session)
        .await
        .json();
    assert_eq!(me["user"]["two_factor"], true);
    let off = client
        .post("/v1/me/totp/disable")
        .header("authorization", &session)
        .json(&serde_json::json!({ "password": PASSWORD, "code": codes[1] }))
        .await;
    assert_eq!(off.status(), 204);
}

#[tokio::test]
async fn sessions_and_devices_through_the_api() {
    let (_dir, client) = client_with_owner().await;
    let here = format!("Bearer {}", sign_in(&client).await);
    let opened = client
        .post("/v1/auth/sign-in")
        .header("user-agent", "Mozilla/5.0 (Android 15) Firefox/132.0")
        .json(&serde_json::json!({ "email": "max@example.com", "password": PASSWORD }))
        .await
        .json::<Value>();
    assert_eq!(opened["new_device"], true);
    let kept = opened["device_token"].as_str().unwrap();
    let phone = format!("Bearer {}", opened["token"].as_str().unwrap());
    let known = client
        .post("/v1/auth/sign-in")
        .header("user-agent", "Mozilla/5.0 (Android 15) Firefox/133.0")
        .json(&serde_json::json!({ "email": "max@example.com", "password": PASSWORD, "device": kept }))
        .await
        .json::<Value>();
    assert_eq!(known["new_device"], false);
    assert!(known.get("device_token").is_none());

    let sessions = client
        .get("/v1/me/sessions")
        .header("authorization", &here)
        .await;
    assert!(!sessions.text().contains("hash"), "{}", sessions.text());
    let sessions: Vec<Value> = sessions.json();
    assert_eq!(sessions.len(), 3);
    assert_eq!(sessions.iter().filter(|s| s["current"] == true).count(), 1);
    let devices: Vec<Value> = client
        .get("/v1/me/devices")
        .header("authorization", &here)
        .await
        .json();
    assert_eq!(devices.len(), 2);
    let phone_id = devices
        .iter()
        .find(|d| d["name"] == "Firefox on Android")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let revoked: Value = client
        .delete(&format!("/v1/me/devices/{phone_id}"))
        .header("authorization", &here)
        .await
        .json();
    assert_eq!(revoked["sessions"], 2);
    let after = client.get("/v1/me").header("authorization", &phone).await;
    assert_eq!(after.status(), 401);

    // One session, then all the others.
    let mut others = Vec::new();
    for _ in 0..3 {
        others.push(format!("Bearer {}", sign_in(&client).await));
    }
    let sessions: Vec<Value> = client
        .get("/v1/me/sessions")
        .header("authorization", &others[0])
        .await
        .json();
    let first = sessions.iter().find(|s| s["current"] == true).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let ended = client
        .delete(&format!("/v1/me/sessions/{first}"))
        .header("authorization", &here)
        .await;
    assert_eq!(ended.status(), 204);
    let ended: Value = client
        .post("/v1/me/sessions/end-others")
        .header("authorization", &here)
        .await
        .json();
    assert_eq!(ended["sessions"], 2);

    // The password, from the session that stays.
    let changed = client
        .post("/v1/me/password")
        .header("authorization", &here)
        .json(&serde_json::json!({ "password": PASSWORD, "new": "a brand new passphrase" }))
        .await;
    assert_eq!(changed.status(), 204, "{}", changed.text());
    let still = client.get("/v1/me").header("authorization", &here).await;
    assert_eq!(still.status(), 200);

    // Not with an API token.
    let token: Value = client
        .post("/v1/tokens")
        .header("authorization", &here)
        .json(&serde_json::json!({ "name": "ci" }))
        .await
        .json();
    let token = format!("Bearer {}", token["token"].as_str().unwrap());
    let refused = client
        .get("/v1/me/sessions")
        .header("authorization", &token)
        .await;
    assert_eq!(refused.status(), 403);
}

#[tokio::test]
async fn a_lost_second_factor_is_reset_by_someone_above() {
    let (_dir, state, sessions) = state_with_every_role().await;
    let stores = state.stores.clone();
    let client = TestClient::new(app(state));
    let of = |role: Role| &sessions.iter().find(|(r, _)| *r == role).unwrap().1;
    let mut ids = std::collections::HashMap::new();
    for mut user in stores.users().list().await.unwrap() {
        user.totp_secret = Some("JBSWY3DPEHPK3PXP".into());
        ids.insert(user.role, user.id);
        stores.users().update(user).await.unwrap();
    }
    let reset = async |by: Role, whom: Role| {
        client
            .post(&format!("/v1/users/{}/totp/reset", ids[&whom]))
            .header("authorization", of(by))
            .await
            .status()
            .as_u16()
    };
    assert_eq!(reset(Role::Developer, Role::Viewer).await, 403);
    assert_eq!(reset(Role::Admin, Role::Owner).await, 403);
    assert_eq!(reset(Role::Admin, Role::Admin).await, 400, "one's own");
    assert_eq!(reset(Role::Admin, Role::Developer).await, 204);
    assert_eq!(
        reset(Role::Admin, Role::Developer).await,
        409,
        "off already"
    );
    let developer = stores.users().get(ids[&Role::Developer]).await.unwrap();
    assert!(developer.totp_secret.is_none());
    let ended = client
        .get("/v1/me")
        .header("authorization", of(Role::Developer))
        .await;
    assert_eq!(ended.status(), 401);
}

/// An API with one signed-in user of each role; their session headers: viewer,
/// developer, admin and owner first, then the other roles.
async fn client_with_every_role() -> (tempfile::TempDir, TestClient, Vec<(Role, String)>) {
    let (dir, state, sessions) = state_with_every_role().await;
    (dir, TestClient::new(app(state)), sessions)
}

async fn state_with_every_role() -> (tempfile::TempDir, ApiState, Vec<(Role, String)>) {
    state_with_every_role_at(ManualClock::default()).await
}

async fn state_with_every_role_at(
    clock: ManualClock,
) -> (tempfile::TempDir, ApiState, Vec<(Role, String)>) {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(clock));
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
    for (email, role) in [
        ("guest@example.com", Role::Guest),
        ("billing@example.com", Role::Billing),
        ("operator@example.com", Role::Operator),
        ("security@example.com", Role::Security),
    ] {
        sessions.push((role, signed_as(&state, email, role).await.1));
    }
    assert_eq!(sessions.len(), hostrix_permissions::ROLES.len());
    (dir, state, sessions)
}

/// Someone of `role` beside the others, signed in: their id and their header.
async fn signed_as(state: &ApiState, email: &str, role: Role) -> (UserId, String) {
    let user = state
        .auth
        .create_user(email, "Someone", role, PASSWORD)
        .await
        .unwrap();
    let opened = state
        .auth
        .sign_in(hostrix_auth::SignIn::new(email, PASSWORD))
        .await
        .unwrap();
    (user.id, format!("Bearer {}", opened.token.expose()))
}

fn concrete(path: &str) -> String {
    if path.contains("/me/sessions/:id") {
        path.replace(":id", &SessionId::new().to_string())
    } else if path.contains("/me/devices/:id") {
        path.replace(":id", &DeviceId::new().to_string())
    } else if path.contains("/repairs/") || path.contains("/incidents/") {
        path.replace(":id", "1")
    } else if path.starts_with("/v1/nodes/") {
        path.replace(":name", "paris-1")
    } else if path.contains("/templates/") {
        path.replace(":name", "rust-api")
    } else if path.starts_with("/v1/tokens/") || path.starts_with("/api/v2/tokens/") {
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
        let (_, owner) = &sessions[3];
        let status = call(&client, spec, Some(owner)).await;
        assert_ne!(status, 405, "{spec:?}");
        if !spec.path.contains(':') {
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
async fn only_the_proxy_of_hostrix_says_who_the_client_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let mut state = ApiState::new(Stores::new(Arc::new(db), Arc::new(ManualClock::default())));
    state.proxy_proof = Some(Secret::new("of this start".to_owned()));
    let client = TestClient::new(app(state));
    let guess = |n: usize, proof: &'static str, from: String| {
        client
            .post("/v1/auth/sign-in")
            .header("x-hostrix-proxy", proof)
            .header("x-forwarded-for", &from)
            .json(&serde_json::json!({
                "email": format!("guess{n}@example.com"),
                "password": "a wrong guess!!"
            }))
    };
    // Through the proxy, each client is counted apart.
    for n in 0..25 {
        let res = guess(n, "of this start", format!("203.0.113.{n}")).await;
        assert_eq!(res.status(), 401, "{n}");
    }
    // Someone else who changes of address at each try stays the same one.
    let mut last = 0;
    for n in 0..25 {
        last = guess(n, "of another one", format!("198.51.100.{n}"))
            .await
            .status()
            .as_u16();
    }
    assert_eq!(last, 429);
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
    async fn the_socket_shows_what_one_may_see() {
        let (_dir, addr, owner, bus, clock) = serve(None, Duration::from_millis(200)).await;
        let (_, shop) = http(addr, "POST", "/v1/apps", &owner, r#"{"name":"shop"}"#).await;
        let (_, blog) = http(addr, "POST", "/v1/apps", &owner, r#"{"name":"blog"}"#).await;
        let ana = serde_json::json!({
            "email": "ana@example.com", "name": "Ana", "role": "guest", "password": PASSWORD
        });
        let (status, _) = http(addr, "POST", "/v1/users", &owner, &ana.to_string()).await;
        assert_eq!(status, 201);
        let ana = serde_json::json!({ "email": "ana@example.com", "password": PASSWORD });
        let (status, signed) =
            http(addr, "POST", "/v1/auth/sign-in", "none", &ana.to_string()).await;
        assert_eq!(status, 201, "{signed}");
        let ana = format!("Bearer {}", signed["token"].as_str().unwrap());
        let url = format!("ws://{addr}/v1/events");
        let hers = [("authorization", ana.as_str())];
        assert_eq!(open(url.clone(), &hers).await.err(), Some(403));

        let on_shop = "/v1/apps/shop/access/ana@example.com";
        let (status, _) = http(addr, "PUT", on_shop, &owner, r#"{"role":"viewer"}"#).await;
        assert_eq!(status, 200);
        // Another application, and one that does not exist: refused alike.
        for other in ["blog", "nothing"] {
            assert_eq!(
                open(format!("{url}?app={other}"), &hers).await.err(),
                Some(403)
            );
        }
        let mut socket = open(url, &hers).await.unwrap();
        let of = |made: &Value| made["id"].as_str().unwrap().parse::<AppId>().ok();
        let line = |app, line: &str| {
            let kind = EventKind::BuildLog {
                build: BuildId::new(),
                line: line.into(),
            };
            bus.publish(Event::new(&clock, app, kind));
        };
        // The server itself, the blog, then the shop: only the last is hers.
        line(None, "server");
        line(of(&blog), "blog");
        line(of(&shop), "shop");
        let event = next_json(&mut socket).await;
        assert_eq!(
            (&event["line"], &event["app"]),
            (&"shop".into(), &shop["id"])
        );

        // The role is taken back: the socket closes at the next check.
        let (status, _) = http(addr, "DELETE", on_shop, &owner, "").await;
        assert_eq!(status, 204);
        let closed = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap();
        match closed {
            Some(Ok(WsMessage::Close(Some(frame)))) => assert_eq!(u16::from(frame.code), 4401),
            other => panic!("expected a close, got {other:?}"),
        }
    }

    /// The key of a socket is random: one in some twenty thousand looks like
    /// an attribute of an attack (`/on…=`) to the shield.
    #[tokio::test]
    async fn no_key_of_a_socket_looks_like_an_attack() {
        let (_dir, addr, owner, _bus, _clock) = serve(None, Duration::from_secs(60)).await;
        let url = format!("ws://{addr}/v1/events");
        let key = ("sec-websocket-key", "AAAA/onABCDEFGHIJKLMNw==");
        assert_eq!(open(url.clone(), &[key]).await.err(), Some(401));
        assert!(open(url, &[("authorization", &owner), key]).await.is_ok());
        // What an attack looks like is still refused elsewhere.
        let attack = [("authorization", owner.as_str()), ("x-any", "' onerror='")];
        let url = format!("ws://{addr}/v1/events");
        assert_eq!(open(url, &attack).await.err(), Some(403));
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
        // Through a tunnel too: a page of this very computer.
        let here = format!("http://{addr}");
        let tunnel = [("authorization", owner.as_str()), ("origin", here.as_str())];
        assert!(open(url.clone(), &tunnel).await.is_ok());

        // A browser uses a ticket, once.
        let (status, ticket) = http(addr, "POST", "/v1/events/ticket", &owner, "").await;
        assert_eq!(status, 201);
        assert_eq!(ticket["expires_in"], 30);
        let ticket = ticket["ticket"].as_str().unwrap();
        let with_ticket = format!("{url}?ticket={ticket}");
        let origin = [("origin", "https://hostrix.example.com")];
        let first = open(with_ticket.clone(), &origin).await;
        assert!(first.is_ok(), "the ticket was refused: {:?}", first.err());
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

    /// A real server that keeps logs and measures, with an application
    /// `shop`: its address, the owner's token, a guest's.
    struct Watched {
        _dir: tempfile::TempDir,
        addr: SocketAddr,
        owner: String,
        guest: String,
        app: AppId,
        logs: hostrix_logs::LogStore,
        metrics: Arc<hostrix_metrics::Metrics>,
    }

    async fn watched(recheck: Duration) -> Watched {
        let dir = tempfile::tempdir().unwrap();
        let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        o.sync = false;
        let db = Database::open(o).unwrap();
        migrations::migrate(&db).await.unwrap();
        let clock = ManualClock::default();
        let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
        let mut state = ApiState::new(stores.clone());
        state.public_url = Some("https://hostrix.example.com".into());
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
        let (_, guest) = signed_as(&state, "guest@example.com", Role::Guest).await;
        let logs = hostrix_logs::LogStore::new(dir.path().join("logs"));
        state.logs = Some(logs.clone());
        let instances = hostrix_runtime::Instances::new(
            hostrix_runtime::MemoryRuntime::new(),
            hostrix_events::EventBus::new(16, 16),
            Arc::new(clock),
        );
        let metrics = Arc::new(hostrix_metrics::Metrics::new(
            Box::new(Quiet),
            instances,
            None,
            None,
            dir.path(),
        ));
        state.metrics = Some(Arc::clone(&metrics));
        let server = bind(app(state), "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let addr = server.local_addr();
        tokio::spawn(server.with_graceful_shutdown(std::future::pending::<()>()));
        let owner = format!("Bearer {}", session.token.expose());
        let (status, made) = http(addr, "POST", "/v1/apps", &owner, r#"{"name":"shop"}"#).await;
        assert_eq!(status, 201);
        Watched {
            _dir: dir,
            addr,
            owner,
            guest,
            app: made["id"].as_str().unwrap().parse().unwrap(),
            logs,
            metrics,
        }
    }

    /// Nothing more comes on `socket` for a moment.
    async fn silent(socket: &mut Socket) {
        let more = tokio::time::timeout(Duration::from_millis(300), socket.next()).await;
        assert!(more.is_err(), "something more came: {more:?}");
    }

    async fn closed_with(socket: &mut Socket, code: u16) {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
                .await
                .expect("a close in time");
            match message {
                Some(Ok(WsMessage::Close(Some(frame)))) => {
                    assert_eq!(u16::from(frame.code), code);
                    return;
                }
                Some(Ok(WsMessage::Close(None))) | None => panic!("closed without a code"),
                Some(Ok(_)) => {}
                Some(Err(e)) => panic!("{e}"),
            }
        }
    }

    fn lines(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|t| (*t).to_owned()).collect()
    }

    #[tokio::test]
    async fn the_logs_of_an_application_come_as_it_writes_them() {
        let w = watched(Duration::from_secs(60)).await;
        let signed = [("authorization", w.owner.as_str())];
        let url = format!("ws://{}/v1/apps/shop/logs/live", w.addr);
        w.logs
            .append(w.app, None, &lines(&["starting", "listening on 8080"]))
            .unwrap();

        // Only what is written from now on, unless the last lines are asked for.
        let mut live = open(url.clone(), &signed).await.unwrap();
        let mut tailing = open(format!("{url}?tail=1"), &signed).await.unwrap();
        let last = next_json(&mut tailing).await;
        assert_eq!(last["line"], "listening on 8080");
        assert_eq!(last["seq"], 2);
        silent(&mut live).await;
        w.logs
            .append(w.app, None, &lines(&["GET / 200", "GET /cart 500"]))
            .unwrap();
        for socket in [&mut live, &mut tailing] {
            let line = next_json(socket).await;
            assert_eq!(
                (&line["seq"], &line["line"]),
                (&serde_json::json!(3), &serde_json::json!("GET / 200"))
            );
            assert!(
                line["at"].is_string() && line["instance"].is_null(),
                "{line}"
            );
            assert_eq!(next_json(socket).await["line"], "GET /cart 500");
            silent(socket).await;
        }

        // Going on from a line already read: nothing lost, nothing twice.
        let mut resumed = open(format!("{url}?after=1"), &signed).await.unwrap();
        for seq in 2..=4 {
            assert_eq!(next_json(&mut resumed).await["seq"], seq);
        }
        silent(&mut resumed).await;

        // Only the lines containing a text, case ignored; the last of them first.
        let mut errors = open(format!("{url}?q=CART&tail=10"), &signed)
            .await
            .unwrap();
        assert_eq!(next_json(&mut errors).await["seq"], 4);
        w.logs
            .append(w.app, None, &lines(&["GET / 200", "POST /cart 201"]))
            .unwrap();
        assert_eq!(next_json(&mut errors).await["line"], "POST /cart 201");
        silent(&mut errors).await;
        // By its id too.
        assert!(
            open(
                format!("ws://{}/v1/apps/{}/logs/live", w.addr, w.app),
                &signed
            )
            .await
            .is_ok()
        );
    }

    #[tokio::test]
    async fn the_measures_come_as_they_are_taken() {
        let w = watched(Duration::from_secs(60)).await;
        let signed = [("authorization", w.owner.as_str())];
        let url = format!("ws://{}/v1/metrics/live", w.addr);
        // Nothing measured yet: nothing said.
        let mut early = open(url.clone(), &signed).await.unwrap();
        silent(&mut early).await;
        w.metrics.sample().await;
        let first = next_json(&mut early).await;
        assert_eq!(first["type"], "host");
        assert!(first["sample"]["at"].is_string(), "{first}");
        assert!(first["sample"]["cpu_percent"].is_number(), "{first}");
        // The same one is not sent twice (it is looked for every second).
        let more = tokio::time::timeout(Duration::from_millis(1300), early.next()).await;
        assert!(more.is_err(), "{more:?}");

        // Opened later: the last one at once, then each new one.
        let mut late = open(url, &signed).await.unwrap();
        assert_eq!(next_json(&mut late).await["sample"], first["sample"]);
        w.metrics.sample().await;
        for socket in [&mut early, &mut late] {
            let second = next_json(socket).await;
            assert_eq!(second["type"], "host");
            assert_ne!(second["sample"]["at"], first["sample"]["at"]);
        }

        // An application: nothing runs, so nothing is measured, and it stays open.
        let mut shop = open(
            format!("ws://{}/v1/apps/shop/metrics/live", w.addr),
            &signed,
        )
        .await
        .unwrap();
        silent(&mut shop).await;
    }

    #[tokio::test]
    async fn the_live_routes_check_who_opens_them() {
        let w = watched(Duration::from_secs(60)).await;
        let addr = w.addr;
        let routes = [
            "/v1/apps/shop/logs/live",
            "/v1/metrics/live",
            "/v1/apps/shop/metrics/live",
        ];
        for route in routes {
            let url = format!("ws://{addr}{route}");
            assert_eq!(open(url.clone(), &[]).await.err(), Some(401), "{route}");
            // A guest sees neither the logs nor the measures.
            assert_eq!(
                open(url.clone(), &[("authorization", &w.guest)])
                    .await
                    .err(),
                Some(403),
                "{route}"
            );
            // A page of another site is refused.
            let evil = [
                ("authorization", w.owner.as_str()),
                ("origin", "https://evil.example"),
            ];
            assert_eq!(open(url.clone(), &evil).await.err(), Some(403), "{route}");
            // A browser uses a ticket, once.
            let (status, ticket) = http(addr, "POST", "/v1/events/ticket", &w.owner, "").await;
            assert_eq!(status, 201);
            let with_ticket = format!("{url}?ticket={}", ticket["ticket"].as_str().unwrap());
            let origin = [("origin", "https://hostrix.example.com")];
            let first = open(with_ticket.clone(), &origin).await;
            assert!(first.is_ok(), "{route}: {:?}", first.err());
            assert_eq!(open(with_ticket, &origin).await.err(), Some(401), "{route}");
            // A plain request is told to upgrade.
            let (status, _) = http(addr, "GET", route, &w.owner, "").await;
            assert_eq!(status, 426, "{route}");
        }
        // An application that does not exist; one a guest may not know of.
        for route in [
            "/v1/apps/nothing/logs/live",
            "/v1/apps/nothing/metrics/live",
        ] {
            let url = format!("ws://{addr}{route}");
            assert_eq!(
                open(url.clone(), &[("authorization", &w.owner)])
                    .await
                    .err(),
                Some(404),
                "{route}"
            );
            assert_eq!(
                open(url, &[("authorization", &w.guest)]).await.err(),
                Some(403),
                "{route}"
            );
        }
        // What is asked for is checked before the socket opens.
        let signed = [("authorization", w.owner.as_str())];
        for query in ["tail=1001", "tail=many", "after=-1", "instance=odd"] {
            assert_eq!(
                open(
                    format!("ws://{addr}/v1/apps/shop/logs/live?{query}"),
                    &signed
                )
                .await
                .err(),
                Some(400),
                "{query}"
            );
        }
    }

    #[tokio::test]
    async fn a_live_socket_closes_when_its_access_ends() {
        let w = watched(Duration::from_millis(200)).await;
        let signed = [("authorization", w.owner.as_str())];
        let open_all = || async {
            let mut sockets = Vec::new();
            for route in [
                "/v1/apps/shop/logs/live",
                "/v1/apps/shop/metrics/live",
                "/v1/metrics/live",
            ] {
                sockets.push(
                    open(format!("ws://{}{route}", w.addr), &signed)
                        .await
                        .unwrap(),
                );
            }
            sockets
        };
        // The application is deleted: its sockets close, the server's stays.
        let mut sockets = open_all().await;
        let (status, _) = http(w.addr, "DELETE", "/v1/apps/shop?confirm=shop", &w.owner, "").await;
        assert_eq!(status, 204);
        closed_with(&mut sockets[0], 4401).await;
        closed_with(&mut sockets[1], 4401).await;
        silent(&mut sockets[2]).await;
        // The session ends: the last one closes too.
        let (status, _) = http(w.addr, "POST", "/v1/auth/sign-out", &w.owner, "").await;
        assert_eq!(status, 204);
        closed_with(&mut sockets[2], 4401).await;
    }
}

mod documented {
    use super::*;

    fn template(path: &str) -> String {
        path.split('/')
            .map(|part| match part.strip_prefix(':') {
                Some(name) => format!("{{{name}}}"),
                None => part.to_string(),
            })
            .collect::<Vec<_>>()
            .join("/")
    }

    async fn document() -> (tempfile::TempDir, Value) {
        let (dir, _clock, client) = client().await;
        let res = client.get(openapi::PATH).await;
        assert_eq!(res.status(), 200);
        (dir, res.json())
    }

    /// Checks `value` against a JSON Schema of the document (the parts the
    /// API uses: `$ref`, `allOf`, `type`, `enum`, `const`, `required`,
    /// `properties`, `items`).
    /// Panics unless `body`, answered with `status` by `method route`, is
    /// what the document says of it.
    pub(super) fn conforms(doc: &Value, method: &str, route: &str, status: u16, body: &Value) {
        let op = &doc["paths"][template(route)][method.to_lowercase()];
        let answer = &op["responses"][status.to_string()];
        assert!(
            answer.is_object(),
            "{method} {route}: {status} is not documented"
        );
        let schema = &answer["content"]["application/json"]["schema"];
        assert!(schema.is_object(), "{method} {route} {status}: no schema");
        if let Err(e) = validate(doc, schema, body, "body") {
            panic!("{method} {route} {status}: {e}\n{body:#}");
        }
    }

    fn validate(doc: &Value, schema: &Value, value: &Value, at: &str) -> Result<(), String> {
        if let Some(reference) = schema["$ref"].as_str() {
            let name = reference.trim_start_matches("#/components/schemas/");
            let target = &doc["components"]["schemas"][name];
            if target.is_null() {
                return Err(format!("{at}: {reference} does not exist"));
            }
            return validate(doc, target, value, at);
        }
        for part in schema["allOf"].as_array().into_iter().flatten() {
            validate(doc, part, value, at)?;
        }
        if let Some(expected) = schema.get("const")
            && expected != value
        {
            return Err(format!("{at}: {value} is not {expected}"));
        }
        if let Some(options) = schema["enum"].as_array()
            && !options.contains(value)
        {
            return Err(format!("{at}: {value} is not one of {options:?}"));
        }
        let types: Vec<&str> = match &schema["type"] {
            Value::String(t) => vec![t.as_str()],
            Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        let fits = |t: &str| match t {
            "null" => value.is_null(),
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "object" => value.is_object(),
            "array" => value.is_array(),
            _ => false,
        };
        if !types.is_empty() && !types.iter().any(|t| fits(t)) {
            return Err(format!("{at}: {value} is not {types:?}"));
        }
        if let Some(object) = value.as_object() {
            for key in schema["required"].as_array().into_iter().flatten() {
                let key = key.as_str().unwrap_or_default();
                if !object.contains_key(key) {
                    return Err(format!("{at}: `{key}` is missing"));
                }
            }
            if let Some(properties) = schema["properties"].as_object() {
                for (key, property) in properties {
                    if let Some(v) = object.get(key) {
                        validate(doc, property, v, &format!("{at}.{key}"))?;
                    }
                }
            }
        }
        if let (Some(items), Some(list)) = (schema.get("items"), value.as_array()) {
            for (i, item) in list.iter().enumerate() {
                validate(doc, items, item, &format!("{at}[{i}]"))?;
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn every_route_is_documented_with_who_may_call_it() {
        let (_dir, doc) = document().await;
        assert!(doc["openapi"].as_str().unwrap().starts_with("3.1"));
        assert_eq!(doc["info"]["version"], API_VERSION);
        let mut ids = std::collections::BTreeSet::new();
        for spec in ROUTES.iter().filter(|r| r.path != openapi::PATH) {
            let name = format!("{} {}", spec.method, spec.path);
            let op = &doc["paths"][template(spec.path)][spec.method.to_lowercase()];
            assert!(op.is_object(), "{name} is not documented");
            assert!(op["summary"].is_string(), "{name} has no summary");
            assert!(op["tags"][0].is_string(), "{name} has no tag");
            assert!(
                ids.insert(op["operationId"].as_str().unwrap().to_string()),
                "{name}: operationId taken"
            );
            let responses = op["responses"].as_object().unwrap();
            assert!(
                responses.keys().any(|s| s.starts_with('2') || s == "101"),
                "{name} has no success"
            );
            assert!(
                responses.contains_key("429") && responses.contains_key("default"),
                "{name}"
            );
            match spec.access {
                Access::Public => assert_eq!(op["security"], serde_json::json!([]), "{name}"),
                Access::Signed => {
                    assert!(op.get("security").is_none(), "{name}");
                    assert!(responses.contains_key("401"), "{name}");
                }
                Access::Needs(permission) => {
                    assert!(op.get("security").is_none(), "{name}");
                    assert_eq!(op["x-hostrix-permission"], permission.name(), "{name}");
                    assert!(responses.contains_key("403"), "{name}");
                }
            }
        }
        // And nothing is documented that is not served.
        for (path, item) in doc["paths"].as_object().unwrap() {
            for method in item.as_object().unwrap().keys() {
                assert!(
                    ROUTES
                        .iter()
                        .any(|r| template(r.path) == *path && r.method.to_lowercase() == *method),
                    "{method} {path} is documented but not in ROUTES"
                );
            }
        }
        assert_eq!(doc["security"], serde_json::json!([{ "bearer": [] }]));
    }

    #[tokio::test]
    async fn every_reference_resolves() {
        fn walk(doc: &Value, value: &Value, found: &mut usize) {
            match value {
                Value::Object(map) => {
                    if let Some(Value::String(reference)) = map.get("$ref") {
                        let name = reference.trim_start_matches("#/components/schemas/");
                        assert!(
                            doc["components"]["schemas"][name].is_object(),
                            "{reference}"
                        );
                        *found += 1;
                    }
                    map.values().for_each(|v| walk(doc, v, found));
                }
                Value::Array(list) => list.iter().for_each(|v| walk(doc, v, found)),
                _ => {}
            }
        }
        let (_dir, doc) = document().await;
        let mut found = 0;
        walk(&doc, &doc, &mut found);
        assert!(found > 50, "{found}");
    }

    #[tokio::test]
    async fn real_answers_match_the_document() {
        let (_dir, client, sessions) = client_with_every_role().await;
        let doc: Value = client.get(openapi::PATH).await.json();
        let (viewer, owner) = (sessions[0].1.clone(), sessions[3].1.clone());
        let check = |method: &'static str, route: &'static str, status: u16, body: Value| {
            let op = &doc["paths"][template(route)][method.to_lowercase()];
            let answer = &op["responses"][status.to_string()];
            assert!(
                answer.is_object(),
                "{method} {route}: {status} is not documented"
            );
            let content = &answer["content"];
            let media = if status >= 400 {
                "application/problem+json"
            } else {
                "application/json"
            };
            if let Some(schema) = content[media]["schema"].as_object() {
                let schema = Value::Object(schema.clone());
                if let Err(e) = validate(&doc, &schema, &body, "body") {
                    panic!("{method} {route} {status}: {e}\n{body:#}");
                }
            } else {
                assert!(content.is_null() || status == 204, "{method} {route}");
            }
            body
        };
        macro_rules! call {
            ($method:literal, $route:literal, $uri:expr, $auth:expr, $body:expr) => {{
                let m: paquets::vitesse::http::Method = $method.parse().unwrap();
                let mut req = client.request(m, &$uri);
                if let Some(auth) = $auth {
                    req = req.header("authorization", auth);
                }
                if let Some(body) = $body {
                    req = req.json(&body);
                }
                let res = req.await;
                let status = res.status().as_u16();
                let body = if status == 204 {
                    Value::Null
                } else {
                    res.json::<Value>()
                };
                check($method, $route, status, body)
            }};
        }
        let none: Option<Value> = None;
        let me = Some(owner.as_str());
        call!("GET", "/health", "/health", None::<&str>, none.clone());
        call!("GET", "/v1/info", "/v1/info", None::<&str>, none.clone());
        call!("GET", "/v1/me", "/v1/me", None::<&str>, none.clone());
        call!("GET", "/v1/me", "/v1/me", me, none.clone());
        call!("GET", "/v1/users", "/v1/users", me, none.clone());
        call!(
            "GET",
            "/v1/users",
            "/v1/users",
            Some(viewer.as_str()),
            none.clone()
        );
        call!(
            "POST",
            "/v1/tokens",
            "/v1/tokens",
            me,
            Some(serde_json::json!({ "name": "ci" }))
        );
        call!("GET", "/v1/tokens", "/v1/tokens", me, none.clone());
        call!(
            "POST",
            "/v1/me/totp/setup",
            "/v1/me/totp/setup",
            me,
            Some(serde_json::json!({}))
        );
        let app = call!(
            "POST",
            "/v1/apps",
            "/v1/apps",
            me,
            Some(serde_json::json!({ "name": "shop", "repository": "max/shop" }))
        );
        call!(
            "POST",
            "/v1/apps",
            "/v1/apps",
            me,
            Some(serde_json::json!({ "name": "shop" }))
        );
        call!(
            "POST",
            "/v1/apps",
            "/v1/apps",
            me,
            Some(serde_json::json!({}))
        );
        call!("GET", "/v1/apps", "/v1/apps", me, none.clone());
        let id = app["id"].as_str().unwrap().to_string();
        call!(
            "GET",
            "/v1/apps/:id",
            format!("/v1/apps/{id}"),
            me,
            none.clone()
        );
        call!("GET", "/v1/apps/:id", "/v1/apps/nothing", me, none.clone());
        call!(
            "PATCH",
            "/v1/apps/:id",
            "/v1/apps/shop",
            me,
            Some(serde_json::json!({ "mode": "native" }))
        );
        call!(
            "POST",
            "/v1/events/ticket",
            "/v1/events/ticket",
            me,
            Some(serde_json::json!({}))
        );
        call!("GET", "/v1/audit", "/v1/audit?limit=5", me, none.clone());
        call!(
            "DELETE",
            "/v1/apps/:id",
            "/v1/apps/shop?confirm=shop",
            me,
            none.clone()
        );
        call!(
            "POST",
            "/v1/auth/sign-in",
            "/v1/auth/sign-in",
            None::<&str>,
            Some(serde_json::json!({ "email": "owner@example.com", "password": PASSWORD }))
        );
        call!(
            "POST",
            "/v1/auth/sign-in",
            "/v1/auth/sign-in",
            None::<&str>,
            Some(
                serde_json::json!({ "email": "owner@example.com", "password": "not the password" })
            )
        );
    }

    #[tokio::test]
    async fn the_check_of_answers_catches_mistakes() {
        let (_dir, doc) = document().await;
        let user = serde_json::json!({ "$ref": "#/components/schemas/User" });
        let good = serde_json::json!({
            "id": "usr_1", "email": "a@b.c", "name": "A", "two_factor": false, "disabled": false, "role": "admin",
            "service": false, "created_at": "2026-01-01T00:00:00Z"
        });
        assert!(validate(&doc, &user, &good, "body").is_ok());
        let mut missing = good.clone();
        missing.as_object_mut().unwrap().remove("email");
        assert!(
            validate(&doc, &user, &missing, "body")
                .unwrap_err()
                .contains("`email` is missing")
        );
        let mut role = good.clone();
        role["role"] = "king".into();
        assert!(
            validate(&doc, &user, &role, "body")
                .unwrap_err()
                .contains("body.role")
        );
        let mut kind = good;
        kind["name"] = 3.into();
        assert!(validate(&doc, &user, &kind, "body").is_err());
    }

    #[tokio::test]
    async fn the_document_in_the_repository_is_up_to_date() {
        let (_dir, doc) = document().await;
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/openapi.json");
        let fresh = format!("{}\n", serde_json::to_string_pretty(&doc).unwrap());
        if std::env::var_os("HOSTRIX_UPDATE_OPENAPI").is_some() {
            std::fs::write(&path, &fresh).unwrap();
        }
        let kept = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            kept == fresh,
            "docs/openapi.json is not up to date: run `HOSTRIX_UPDATE_OPENAPI=1 cargo test -p hostrix-api`"
        );
    }
}

mod github_webhooks {
    use super::*;

    const SECRET: &str = "s3cr3t";

    async fn setup(secret: Option<&str>) -> (tempfile::TempDir, TestClient, Stores, Arc<EventBus>) {
        let dir = tempfile::tempdir().unwrap();
        let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        o.sync = false;
        let db = Database::open(o).unwrap();
        migrations::migrate(&db).await.unwrap();
        let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
        let mut state = ApiState::new(stores.clone());
        state.webhook_secret = secret.map(|s| Secret::new(s.to_string()));
        let bus = Arc::clone(&state.events);
        (dir, TestClient::new(app(state)), stores, bus)
    }

    async fn client(secret: Option<&str>) -> (tempfile::TempDir, TestClient) {
        let (dir, client, _, _) = setup(secret).await;
        (dir, client)
    }

    async fn deliver(
        client: &TestClient,
        id: &str,
        event: &str,
        body: &[u8],
        signature: Option<String>,
    ) -> (u16, Value) {
        let mut req = client
            .post("/v1/webhooks/github")
            .header("content-type", "application/json")
            .header("user-agent", "GitHub-Hookshot/044aadd")
            .header("x-github-event", event)
            .header("x-github-delivery", id)
            .body(body.to_vec());
        if let Some(signature) = signature {
            req = req.header("x-hub-signature-256", &signature);
        }
        let res = req.await;
        let status = res.status().as_u16();
        (
            status,
            serde_json::from_slice(res.bytes()).unwrap_or(Value::Null),
        )
    }

    /// A push as GitHub sends it, with extra fields.
    fn push_payload(reference: &str, extra: Value) -> Vec<u8> {
        let mut body = serde_json::json!({
            "ref": reference,
            "before": "0".repeat(40),
            "after": "0123456789abcdef0123456789abcdef01234567",
            "repository": { "full_name": "max/shop" },
            "pusher": { "name": "max" },
            "head_commit": null
        });
        if let (Some(body), Value::Object(extra)) = (body.as_object_mut(), extra) {
            body.extend(extra);
        }
        serde_json::to_vec(&body).unwrap()
    }

    fn signed(body: &[u8]) -> Option<String> {
        Some(hostrix_webhooks::sign(SECRET.as_bytes(), body))
    }

    #[tokio::test]
    async fn a_signed_delivery_is_accepted_once() {
        let (_dir, client) = client(Some(SECRET)).await;
        let ping = br#"{"zen":"Design for failure.","hook_id":1}"#;
        let (status, body) = deliver(&client, "aaaa-1", "ping", ping, signed(ping)).await;
        assert_eq!(
            (status, body["status"].as_str()),
            (200, Some("pong")),
            "{body}"
        );

        let push = &push_payload("refs/heads/main", Value::Null);
        let (status, body) = deliver(&client, "aaaa-2", "push", push, signed(push)).await;
        assert_eq!((status, body["status"].as_str()), (202, Some("accepted")));
        assert_eq!(body["event"], "push");

        // The same delivery, played again, is not handled twice, under another
        // identifier either: the signature does not cover it.
        for again in ["aaaa-2", "aaaa-3"] {
            let (status, body) = deliver(&client, again, "push", push, signed(push)).await;
            assert_eq!((status, body["status"].as_str()), (200, Some("duplicate")));
        }
    }

    #[tokio::test]
    async fn an_unsigned_or_forged_delivery_is_refused() {
        let (_dir, client) = client(Some(SECRET)).await;
        let push = &push_payload("refs/heads/main", Value::Null);
        let (status, body) = deliver(&client, "bbbb-1", "push", push, None).await;
        assert_eq!(status, 401);
        assert_eq!(body["code"], "unauthenticated");
        let forged = Some(hostrix_webhooks::sign(b"guess", push));
        assert_eq!(
            deliver(&client, "bbbb-1", "push", push, forged).await.0,
            401
        );
        // A changed body breaks the signature.
        let other = &push_payload("refs/heads/evil", Value::Null);
        assert_eq!(
            deliver(&client, "bbbb-1", "push", other, signed(push))
                .await
                .0,
            401
        );
        // Refused deliveries were not noted: the genuine one still goes through.
        assert_eq!(
            deliver(&client, "bbbb-1", "push", push, signed(push))
                .await
                .0,
            202
        );
        assert_eq!(
            deliver(&client, "", "push", push, signed(push)).await.0,
            400
        );
    }

    #[tokio::test]
    async fn without_an_app_the_route_says_so() {
        let (_dir, client) = client(None).await;
        let push = b"{}";
        let (status, body) = deliver(&client, "cccc-1", "push", push, signed(push)).await;
        assert_eq!(status, 503);
        assert!(body["detail"].as_str().unwrap().contains("no GitHub App"));
    }

    #[tokio::test]
    async fn a_big_push_fits_but_not_elsewhere() {
        let (_dir, client) = client(Some(SECRET)).await;
        let filler = "x".repeat(3 * 1024 * 1024);
        let big = push_payload("refs/heads/main", serde_json::json!({ "filler": filler }));
        assert_eq!(
            deliver(&client, "dddd-1", "push", &big, signed(&big))
                .await
                .0,
            202
        );
        let res = client
            .post("/v1/auth/sign-in")
            .header("content-type", "application/json")
            .header("content-length", &big.len().to_string())
            .body(big.clone())
            .await;
        assert_eq!(res.status(), 413);
    }

    fn drain(sub: &mut hostrix_events::Subscription) -> Vec<Value> {
        std::iter::from_fn(|| sub.try_next())
            .map(|e| serde_json::to_value(e.as_ref()).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn a_push_to_what_everybody_reads_needs_nobody_s_leave() {
        use hostrix_database::stores::NewApp;
        let (_dir, client, stores, _bus) = setup(Some(SECRET)).await;
        let shop = NewApp::new("shop").repository("max/shop");
        stores.apps().create(shop).await.unwrap();
        for (n, (private, told)) in [(Some(true), 0), (None, 0), (Some(false), 1)]
            .into_iter()
            .enumerate()
        {
            let mut repository = serde_json::json!({ "full_name": "max/shop" });
            if let Some(private) = private {
                repository["private"] = private.into();
            }
            let body = serde_json::to_vec(&serde_json::json!({
                "ref": "refs/heads/main", "before": "0".repeat(40), "after": "1".repeat(40),
                "repository": repository, "pusher": { "name": "max" }, "head_commit": null,
            }))
            .unwrap();
            let (status, answer) =
                deliver(&client, &format!("a-{n}"), "push", &body, signed(&body)).await;
            assert_eq!(status, 202, "{answer}");
            let pushes = hostrix_database::audit::AuditQuery {
                action: Some("github.push".into()),
                ..Default::default()
            };
            let pushes = stores.audit().list(&pushes).await.unwrap();
            assert_eq!(pushes.len(), told, "{private:?}");
        }
    }

    #[tokio::test]
    async fn what_github_says_becomes_hostrix_events() {
        use hostrix_database::stores::NewApp;
        let (_dir, client, stores, bus) = setup(Some(SECRET)).await;
        let shop = stores
            .apps()
            .create(NewApp::new("shop").repository("max/shop"))
            .await
            .unwrap();
        let staging = stores
            .apps()
            .create(
                NewApp::new("shop-staging")
                    .repository("max/shop")
                    .branch("staging"),
            )
            .await
            .unwrap();
        for app in [&shop, &staging] {
            stores.apps().give_repository(app).await.unwrap();
        }
        // Whoever named it here was not let read it: they are told nothing.
        let curious = NewApp::new("curious").repository("max/shop");
        stores.apps().create(curious).await.unwrap();
        let mut sub = bus.subscribe(hostrix_events::Filter::all());
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let push = |repo: &str, reference: &str| {
            serde_json::to_vec(&serde_json::json!({
                "ref": reference, "before": "0".repeat(40), "after": commit,
                "deleted": false, "forced": false,
                "repository": { "full_name": repo },
                "pusher": { "name": "max" },
                "head_commit": { "message": "Add the basket\n\nDetails" },
                "installation": { "id": 77 }
            }))
            .unwrap()
        };

        // A push to main deploys the application on main, not the other one.
        let body = push("max/shop", "refs/heads/main");
        let (status, answer) = deliver(&client, "e-1", "push", &body, signed(&body)).await;
        assert_eq!((status, answer["published"].as_u64()), (202, Some(2)));
        // What it sets off is traced back to who pushed, for each
        // application.
        let said = |action: &'static str| {
            let stores = stores.clone();
            async move {
                let query = hostrix_database::audit::AuditQuery {
                    action: Some(action.into()),
                    ..Default::default()
                };
                stores.audit().list(&query).await.unwrap()
            }
        };
        let pushes = said("github.push").await;
        assert_eq!(pushes.len(), 2);
        for entry in &pushes {
            assert_eq!(
                entry.actor(),
                hostrix_database::audit::Actor::Webhook("github".into())
            );
            assert_eq!(entry.target.as_deref(), Some("max/shop"));
            let details: Value = serde_json::from_str(&entry.details).unwrap();
            assert_eq!(details["pusher"], "max");
            assert_eq!(details["commit"], commit);
            assert_eq!(details["branch"], "main");
            assert_eq!(details["deploy"], entry.app == Some(shop.id), "{details}");
        }
        let events = drain(&mut sub);
        assert_eq!(events.len(), 2);
        for event in &events {
            assert_eq!(event["type"], "git_pushed");
            assert_eq!(event["commit"], commit);
            assert_eq!(event["message"], "Add the basket");
            let deploys = event["app"] == serde_json::json!(shop.id);
            assert_eq!(event["deploy"], deploys, "{event}");
        }
        assert!(
            events
                .iter()
                .any(|e| e["app"] == serde_json::json!(staging.id))
        );

        // A repository no application uses: one event, no application.
        let body = push("max/blog", "refs/heads/main");
        deliver(&client, "e-2", "push", &body, signed(&body)).await;
        let events = drain(&mut sub);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["app"], Value::Null);
        assert_eq!(events[0]["deploy"], false);

        // A pull request from a fork, a release published, one edited.
        let pr = serde_json::to_vec(&serde_json::json!({
            "action": "opened",
            "pull_request": {
                "number": 3, "merged": false,
                "head": { "ref": "feature", "sha": commit, "repo": { "full_name": "eve/shop" } },
                "base": { "ref": "main", "sha": commit, "repo": { "full_name": "max/shop" } }
            },
            "repository": { "full_name": "max/shop" }
        }))
        .unwrap();
        deliver(&client, "e-3", "pull_request", &pr, signed(&pr)).await;
        let events = drain(&mut sub);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["type"], "pull_request_changed");
        assert_eq!(events[0]["from_fork"], true);
        let release = |action: &str| {
            serde_json::to_vec(&serde_json::json!({
                "action": action,
                "release": { "tag_name": "v1.0.0", "prerelease": false, "draft": false },
                "repository": { "full_name": "max/shop" }
            }))
            .unwrap()
        };
        let body = release("published");
        deliver(&client, "e-4", "release", &body, signed(&body)).await;
        assert_eq!(drain(&mut sub)[0]["type"], "release_published");
        let body = release("edited");
        let (_, answer) = deliver(&client, "e-5", "release", &body, signed(&body)).await;
        assert_eq!(answer["published"], 0);
        assert!(drain(&mut sub).is_empty());
        // One entry for each application concerned; none for the push to a
        // repository of no application, nor for the release only edited.
        assert_eq!(said("github.push").await.len(), 2);
        assert_eq!(said("github.pull_request").await.len(), 2);
        assert_eq!(said("github.release").await.len(), 2);
        let fork: Value =
            serde_json::from_str(&said("github.pull_request").await[0].details).unwrap();
        assert_eq!(fork["from_fork"], true, "{fork}");

        // The App removed from an account is in the audit log.
        let removed = br#"{"action":"deleted","installation":{"id":77,"account":{"login":"max"}}}"#;
        deliver(&client, "e-6", "installation", removed, signed(removed)).await;
        let log = stores.audit().list(&Default::default()).await.unwrap();
        assert_eq!(log[0].action, "github.installation.deleted");
        assert_eq!(log[0].target.as_deref(), Some("max"));

        // A delivery GitHub would never send is refused, and not noted.
        let odd = br#"{"ref":3}"#;
        assert_eq!(
            deliver(&client, "e-7", "push", odd, signed(odd)).await.0,
            400
        );
    }
}

mod repositories {
    use hostrix_github::testing::{FakeGitHub, answer, issuing};

    use super::*;

    async fn client(with_github: bool) -> (tempfile::TempDir, TestClient, String) {
        client_reading(with_github, None).await
    }

    /// The same, that fetches from `open`: `acme/open` and
    /// `gitlab.com/acme/web/shop`; the others are not there.
    async fn client_reading(
        with_github: bool,
        open: Option<&str>,
    ) -> (tempfile::TempDir, TestClient, String) {
        let dir = tempfile::tempdir().unwrap();
        let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        o.sync = false;
        let db = Database::open(o).unwrap();
        migrations::migrate(&db).await.unwrap();
        let clock = ManualClock::default();
        let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
        let mut state = ApiState::new(stores);
        state.repositories = open.map(|open| {
            let open = open.to_owned();
            crate::repositories::Repositories {
                cache: hostrix_repository::RepositoryCache::new(
                    dir.path().join("repositories"),
                    Arc::new(clock.clone()),
                ),
                url_of: Arc::new(move |name: &str| match name {
                    "acme/open" | "gitlab.com/acme/web/shop" => open.clone(),
                    _ => "file:///nowhere/at/all".to_owned(),
                }),
                github: "https://github.com".to_owned(),
                readers: Arc::new(
                    hostrix_repository::servers::Readers::open(
                        hostrix_github::GitHubApp::waiting(
                            issuing(clock.clone()),
                            Arc::new(clock.clone()),
                        ),
                        &dir.path().join("secrets"),
                    )
                    .unwrap(),
                ),
            }
        });
        if with_github {
            let issued = issuing(clock.clone());
            let repo = |name: &str, branch: &str, archived: bool| serde_json::json!({ "full_name": name, "default_branch": branch, "private": false, "archived": archived });
            let fake = FakeGitHub::new(move |req, n| match req.path.as_str() {
                p if p.ends_with("/access_tokens") => issued.answer_to(req, n),
                "/app/installations?per_page=100&page=1" => answer(
                    200,
                    serde_json::json!([
                        { "id": 1, "account": { "login": "max", "type": "User" }, "repository_selection": "all" }
                    ]),
                ),
                "/installation/repositories?per_page=100&page=1" => answer(
                    200,
                    serde_json::json!({
                        "repositories": [repo("max/shop", "trunk", false), repo("max/old", "main", true)]
                    }),
                ),
                "/repos/max/shop/installation" | "/repos/max/old/installation" => {
                    answer(200, serde_json::json!({ "id": 1 }))
                }
                "/repos/max/shop" => answer(200, repo("max/shop", "trunk", false)),
                "/repos/max/secret/installation" => answer(200, serde_json::json!({ "id": 1 })),
                "/repos/max/secret" => answer(
                    200,
                    serde_json::json!({ "full_name": "max/secret", "default_branch": "main", "private": true, "archived": false }),
                ),
                "/repos/max/old" => answer(200, repo("max/old", "main", true)),
                _ => answer(404, serde_json::json!({ "message": "Not Found" })),
            });
            state.github = Some(hostrix_github::testing::app(fake, &clock));
        }
        state
            .auth
            .bootstrap_owner("max@example.com", "Max", PASSWORD)
            .await
            .unwrap();
        let client = TestClient::new(app(state));
        let token = format!("Bearer {}", sign_in(&client).await);
        (dir, client, token)
    }

    #[tokio::test]
    async fn a_reachable_repository_is_connected_to_an_application() {
        let (_dir, client, owner) = client(true).await;
        let made = client
            .post("/v1/apps")
            .header("authorization", &owner)
            .json(&serde_json::json!({ "name": "shop" }))
            .await;
        assert_eq!(made.status(), 201);

        let list: Value = client
            .get("/v1/github/repositories")
            .header("authorization", &owner)
            .await
            .json();
        let names: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["full_name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["max/old", "max/shop"]);
        assert_eq!(list[1]["apps"], serde_json::json!([]));
        assert_eq!(list[1]["installation"], 1);

        let connect = |body: Value| {
            client
                .put("/v1/apps/shop/repository")
                .header("authorization", &owner)
                .json(&body)
        };
        let res = connect(serde_json::json!({ "repository": "max/shop" })).await;
        assert_eq!(res.status(), 200, "{}", res.text());
        let app: Value = res.json();
        assert_eq!(
            (app["repository"].as_str(), app["branch"].as_str()),
            (Some("max/shop"), Some("trunk"))
        );
        let list: Value = client
            .get("/v1/github/repositories")
            .header("authorization", &owner)
            .await
            .json();
        assert_eq!(list[1]["apps"], serde_json::json!(["shop"]));

        let res =
            connect(serde_json::json!({ "repository": "max/shop", "branch": "release" })).await;
        assert_eq!(res.json::<Value>()["branch"], "release");
        let res = connect(serde_json::json!({ "repository": "max/old" })).await;
        assert_eq!(res.status(), 400);
        assert!(res.text().contains("archived"));
        let res = connect(serde_json::json!({ "repository": "eve/secret" })).await;
        assert_eq!(res.status(), 400);
        assert!(res.text().contains("does not reach eve/secret"));

        let res = client
            .delete("/v1/apps/shop/repository")
            .header("authorization", &owner)
            .await;
        assert_eq!(res.json::<Value>()["repository"], Value::Null);
        let log: Value = client
            .get("/v1/audit?action=app.")
            .header("authorization", &owner)
            .await
            .json();
        let actions: Vec<&str> = log
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["action"].as_str().unwrap())
            .collect();
        assert_eq!(
            actions,
            ["app.disconnect", "app.connect", "app.connect", "app.create"]
        );
        assert_eq!(log[2]["details"]["installation"], 1);
    }

    /// Neither a GitHub App nor GitHub: the address of the repository is all.
    #[tokio::test]
    async fn a_repository_anybody_reads_is_connected_by_its_address() {
        let origin = hostrix_git::testing::origin();
        for with_github in [false, true] {
            let (_dir, client, owner) = client_reading(with_github, Some(&origin.url)).await;
            let look = async |address: &str| {
                let path = format!("/v1/repositories/look?address={address}");
                let answer = client.get(&path).header("authorization", &owner).await;
                (answer.status().as_u16(), answer.json::<Value>())
            };
            let page = "https://gitlab.com/acme/web/shop/-/tree/main";
            assert_eq!(
                look(page).await,
                (
                    200,
                    serde_json::json!({
                        "repository": "gitlab.com/acme/web/shop",
                        "default_branch": "main",
                        "branches": ["feature", "main"]
                    })
                )
            );
            let (status, github) = look("https://github.com/acme/open.git").await;
            assert_eq!((status, &github["repository"]), (200, &"acme/open".into()));
            for wrong in ["shop", "https://me:token@gitlab.com/a/b", "gitlab.com/a/b"] {
                assert_ne!(look(wrong).await.0, 200, "{wrong}");
            }

            // Made from it, or connected to it.
            let new = serde_json::json!({ "name": "shop", "repository": page });
            let made = client.post("/v1/apps").header("authorization", &owner);
            let made = made.json(&new).await;
            assert_eq!(made.status(), 201, "{}", made.text());
            let made: Value = made.json();
            assert_eq!(made["repository"], "gitlab.com/acme/web/shop");
            assert_eq!(made["branch"], "main");
            let connect = async |repository: &str| {
                let to = serde_json::json!({ "repository": repository });
                let path = client.put("/v1/apps/shop/repository");
                let answer = path.header("authorization", &owner).json(&to).await;
                (answer.status().as_u16(), answer.text())
            };
            let (status, said) = connect("https://github.com/acme/open").await;
            assert_eq!(status, 200, "{said}");
            assert!(said.contains("\"acme/open\""), "{said}");
            let (status, said) = connect("gitlab.com/acme/web/shop").await;
            assert_eq!(status, 200, "{said}");
            assert_ne!(connect("gitlab.com/acme/nothing").await.0, 200);

            // The token of its server is tried, kept, and never answered.
            let token = async |address: &str, token: &str| {
                let to = serde_json::json!({ "address": address, "token": token });
                let path = client.put("/v1/repositories/token");
                let answer = path.header("authorization", &owner).json(&to).await;
                (answer.status().as_u16(), answer.text())
            };
            assert_eq!(token("acme/open", "glpat-1").await.0, 409);
            assert_eq!(token(page, "two words").await.0, 400);
            assert_ne!(token("gitlab.com/acme/nothing", "glpat-1").await.0, 200);
            let (status, said) = token(page, " glpat-1 ").await;
            assert_eq!(status, 200, "{said}");
            let kept = serde_json::json!([{ "server": "gitlab.com", "apps": ["shop"] }]);
            assert_eq!(serde_json::from_str::<Value>(&said).unwrap(), kept);
            let forget = async || {
                let path = client.delete("/v1/repositories/servers/gitlab.com");
                path.header("authorization", &owner).await
            };
            assert_eq!(forget().await.json::<Value>(), serde_json::json!([]));
            assert_eq!(forget().await.status(), 404);
        }
    }

    /// Reads what is of `ada`, and nothing else.
    #[derive(Debug, Default)]
    struct Images(std::sync::Mutex<std::collections::BTreeMap<String, String>>);

    #[async_trait::async_trait]
    impl crate::registries::Accounts for Images {
        fn known(&self) -> Vec<(String, String)> {
            self.0.lock().unwrap().clone().into_iter().collect()
        }

        async fn keep(
            &self,
            image: &str,
            user: &str,
            token: &hostrix_core::secret::Secret<String>,
        ) -> hostrix_contracts::prelude::HostrixResult<(String, bool)> {
            if (user, token.expose().as_str()) != ("ada", "ghp-kept") {
                return Err(hostrix_contracts::prelude::HostrixError::invalid(
                    "not read",
                ));
            }
            let registry = image.split('/').next().unwrap().to_owned();
            let before = self.0.lock().unwrap().insert(registry.clone(), user.into());
            Ok((registry, before.is_some()))
        }

        async fn look(
            &self,
            image: &str,
            given: bool,
        ) -> hostrix_contracts::prelude::HostrixResult<()> {
            match image == "ghost:5" || (given && image == "ghcr.io/acme/shop") {
                true => Ok(()),
                false => Err(hostrix_contracts::prelude::HostrixError::invalid(
                    "not found",
                )),
            }
        }

        fn forget(&self, registry: &str) -> hostrix_contracts::prelude::HostrixResult<bool> {
            Ok(self.0.lock().unwrap().remove(registry).is_some())
        }
    }

    #[tokio::test]
    async fn an_account_reads_the_private_images_of_a_registry() {
        let (_dir, mut state, tokens) = state_with_every_role().await;
        state.registries = Some(Arc::new(Images::default()));
        let stores = state.stores.clone();
        let token = |role| {
            let (_, token) = tokens.iter().find(|(one, _)| *one == role).unwrap();
            token.clone()
        };
        let (owner, developer) = (token(Role::Owner), token(Role::Developer));
        let client = TestClient::new(app(state));
        let call = async |method: &str, path: &str, token: &str, body: Value| {
            let request = match method {
                "PUT" => client.put(path),
                "DELETE" => client.delete(path),
                _ => client.get(path),
            };
            let answer = request.header("authorization", token).json(&body).await;
            let said = serde_json::from_str(&answer.text()).unwrap_or(Value::Null);
            (answer.status().as_u16(), said)
        };
        let all = "/v1/registries";
        let one = |image: &str, token: &str| serde_json::json!({ "image": image, "user": "ada", "token": token });
        let good = one("ghcr.io/acme/base:1", "ghp-kept");
        for (path, method) in [
            (all, "GET"),
            (all, "PUT"),
            ("/v1/registries/ghcr.io", "DELETE"),
        ] {
            let refused = call(method, path, &developer, good.clone()).await;
            assert_eq!(refused.0, 403, "{method} {path}");
        }
        assert_eq!(
            call("GET", all, &owner, serde_json::json!({})).await,
            (200, serde_json::json!([]))
        );
        for wrong in [
            one("ghcr.io/acme/base:1", "other"),
            serde_json::json!({ "image": "ghcr.io/acme/base:1" }),
        ] {
            assert_eq!(call("PUT", all, &owner, wrong).await.0, 400);
        }
        let kept = serde_json::json!([{ "registry": "ghcr.io", "user": "ada" }]);
        assert_eq!(call("PUT", all, &owner, good).await, (200, kept.clone()));
        assert_eq!(
            call("GET", all, &owner, serde_json::json!({})).await,
            (200, kept)
        );
        let path = "/v1/registries/ghcr.io";
        assert_eq!(
            call("DELETE", path, &owner, serde_json::json!({})).await,
            (200, serde_json::json!([]))
        );
        assert_eq!(
            call("DELETE", path, &owner, serde_json::json!({})).await.0,
            404
        );
        let log = stores.audit().list(&Default::default()).await.unwrap();
        let noted = log.iter().filter(|e| e.action.starts_with("registry."));
        assert_eq!(noted.count(), 2);
        assert!(log.iter().all(|e| !e.details.contains("ghp-")));
    }

    /// A form as a browser writes it.
    fn form(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (name, content) in files {
            body.extend_from_slice(
                format!(
                    "--part\r\nContent-Disposition: form-data; name=\"file\"; \
                     filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
                )
                .as_bytes(),
            );
            body.extend_from_slice(content);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--part--\r\n");
        body
    }

    #[tokio::test]
    async fn the_files_of_an_application_are_sent() {
        let (dir, mut state, tokens) = state_with_every_role().await;
        let sent = hostrix_artifacts::sent::Sent::new(hostrix_artifacts::ArtifactStore::new(
            dir.path().join("sent"),
            state.stores.clock().clone(),
        ));
        let stores = state.stores.clone();
        let token = |role| {
            let (_, token) = tokens.iter().find(|(one, _)| *one == role).unwrap();
            token.clone()
        };
        let (owner, viewer) = (token(Role::Owner), token(Role::Viewer));
        let without = TestClient::new(app(state.clone()));
        state.sent = Some(sent.clone());
        let client = TestClient::new(app(state));
        let made = client.post("/v1/apps").header("authorization", &owner);
        let made = made.json(&serde_json::json!({ "name": "blog" })).await;
        assert_eq!(made.status(), 201);
        let send = async |client: &TestClient, token: &str, kind: &str, body: Vec<u8>| {
            let request = client.post("/v1/files/blog").header("authorization", token);
            // As a real client: what it weighs is said.
            let request = request.header("content-length", &body.len().to_string());
            let answer = request.header("content-type", kind).body(body).await;
            let said: Value = serde_json::from_str(&answer.text()).unwrap_or(Value::Null);
            (answer.status().as_u16(), said)
        };
        let kind = "multipart/form-data; boundary=part";
        let page = form(&[("Page.html", b"<h1>One</h1>")]);
        assert_eq!(send(&without, &owner, kind, page.clone()).await.0, 503);
        assert_eq!(send(&client, &viewer, kind, page.clone()).await.0, 403);
        assert_eq!(
            send(&client, &owner, "text/plain", page.clone()).await.0,
            415
        );
        for wrong in [form(&[]), form(&[(".env", b"A=1")]), b"--part".to_vec()] {
            assert_eq!(send(&client, &owner, kind, wrong).await.0, 400);
        }
        let deploy = "/v1/apps/blog/environments/production/deploy";
        let deploy = async || {
            let request = client.post(deploy).header("authorization", &owner);
            request.json(&serde_json::json!({})).await.status().as_u16()
        };
        assert_eq!(deploy().await, 400, "nothing to deploy yet");

        let (status, one) = send(&client, &owner, kind, page).await;
        assert_eq!(status, 201, "{one}");
        assert_eq!(
            (&one["name"], &one["files"]),
            (&"Page.html".into(), &1.into())
        );
        // Larger than what any other route takes.
        let large = vec![7; 3 * 1024 * 1024];
        let several = [
            ("index.html", &b"2"[..]),
            (".env", b"A=1"),
            ("large", &large),
        ];
        let (status, two) = send(&client, &owner, kind, form(&several)).await;
        assert_eq!(status, 201, "{two}");
        assert_eq!(two["left_out"], serde_json::json!([".env"]));
        assert_eq!(two["name"], "index.html +2");
        assert_ne!(one["commit"], two["commit"]);
        let shown = client.get("/v1/apps/blog").header("authorization", &viewer);
        let shown: Value = serde_json::from_str(&shown.await.text()).unwrap();
        assert_eq!(shown["files"]["commit"], two["commit"]);
        assert_eq!(
            (&shown["image"], &shown["repository"]),
            (&Value::Null, &Value::Null)
        );
        assert_eq!(deploy().await, 202);
        let id = stores.apps().by_name("blog").await.unwrap().id;
        assert_eq!(sent.store().list(id).await.unwrap().len(), 2);
        let there = std::fs::read_dir(dir.path().join("sent/.incoming")).unwrap();
        assert_eq!(there.count(), 0, "nothing is left of what was received");
        let log = stores.audit().list(&Default::default()).await.unwrap();
        assert_eq!(log.iter().filter(|e| e.action == "app.files").count(), 2);
        // A command typed in the wrong folder does not end its pushes.
        let mut blog = stores.apps().by_name("blog").await.unwrap();
        blog.repository = Some("max/blog".into());
        stores.apps().update(blog).await.unwrap();
        let (status, said) = send(&client, &owner, kind, form(&[("a.html", b"1")])).await;
        assert_eq!(status, 409, "{said}");
    }

    #[tokio::test]
    async fn an_application_is_an_image_already_built() {
        let (_dir, mut state, tokens) = state_with_every_role().await;
        state.registries = Some(Arc::new(Images::default()));
        let stores = state.stores.clone();
        let token = |role| {
            let (_, token) = tokens.iter().find(|(one, _)| *one == role).unwrap();
            token.clone()
        };
        let (owner, viewer) = (token(Role::Owner), token(Role::Viewer));
        let client = TestClient::new(app(state));
        let call = async |method: &str, path: &str, token: &str, body: Value| {
            let request = match method {
                "PUT" => client.put(path),
                "POST" => client.post(path),
                _ => client.get(path),
            };
            let answer = request.header("authorization", token).json(&body).await;
            let said = serde_json::from_str(&answer.text()).unwrap_or(Value::Null);
            (answer.status().as_u16(), said)
        };
        let blog = |image: Value| serde_json::json!({ "name": "blog", "image": image });
        for wrong in [
            serde_json::json!({ "image": "nothing:5" }),
            serde_json::json!({ "image": "ghost:5", "port": 0 }),
            serde_json::json!({ "image": "ghost:5", "folders": ["data"] }),
            serde_json::json!({ "image": "ghost:5", "folders": ["/a/../b"] }),
        ] {
            assert_eq!(call("POST", "/v1/apps", &owner, blog(wrong)).await.0, 400);
        }
        let mut both = blog(serde_json::json!({ "image": "ghost:5" }));
        both["repository"] = "acme/open".into();
        assert_eq!(call("POST", "/v1/apps", &owner, both).await.0, 400);

        let good = serde_json::json!({ "image": " ghost:5 ", "folders": ["/data", " "] });
        let (status, said) = call("POST", "/v1/apps", &owner, blog(good)).await;
        assert_eq!(status, 201, "{said}");
        assert_eq!(said["auto_deploy"], false);
        let shown = call("GET", "/v1/apps/blog", &viewer, Value::Null).await.1;
        assert_eq!(
            shown["image"],
            serde_json::json!({ "image": "ghost:5", "port": null, "folders": ["/data"] })
        );
        let deploy = "/v1/apps/blog/environments/production/deploy";
        let (status, said) = call("POST", deploy, &owner, serde_json::json!({})).await;
        assert_eq!(status, 202, "{said}");

        // Another, that the account kept reads; not by whoever.
        let path = "/v1/apps/blog/image";
        let private = serde_json::json!({ "image": "ghcr.io/acme/shop", "port": 8080 });
        assert_eq!(call("PUT", path, &viewer, private.clone()).await.0, 403);
        assert_eq!(call("PUT", path, &owner, private).await.0, 200);
        let app = stores.apps().by_name("blog").await.unwrap();
        let its = stores
            .installations()
            .image_of(app.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((its.port, its.given), (Some(8080), true));
        stores.apps().delete(app.id).await.unwrap();
        assert!(
            stores
                .installations()
                .image_of(app.id)
                .await
                .unwrap()
                .is_none()
        );
    }

    /// The GitHub App reaches repositories that not everybody here may read:
    /// who has one application must not deploy them in it, to read them.
    #[tokio::test]
    async fn a_private_repository_is_not_for_who_has_one_application() {
        let (_dir, client, owner) = client(true).await;
        let call = async |method: &str, path: &str, token: &str, body: Value| {
            let request = match method {
                "PUT" => client.put(path),
                _ => client.post(path),
            };
            let answer = request.header("authorization", token).json(&body).await;
            (answer.status().as_u16(), answer.text())
        };
        for name in ["shop", "blog"] {
            let new = serde_json::json!({ "name": name });
            assert_eq!(call("POST", "/v1/apps", &owner, new).await.0, 201);
        }
        let ana = serde_json::json!({ "email": "ana@example.com", "name": "Ana", "role": "guest", "password": PASSWORD });
        assert_eq!(call("POST", "/v1/users", &owner, ana).await.0, 201);
        let role = serde_json::json!({ "role": "developer" });
        let path = "/v1/apps/blog/access/ana@example.com";
        let (status, said) = call("PUT", path, &owner, role).await;
        assert!((200..300).contains(&status), "{said}");
        let signing =
            serde_json::json!({ "email": "ana@example.com", "password": PASSWORD }).to_string();
        let signed = client
            .post("/v1/auth/sign-in")
            .header("content-type", "application/json")
            .body(signing)
            .await;
        let signed: Value = signed.json();
        let ana = format!("Bearer {}", signed["token"].as_str().unwrap());

        let secret = || serde_json::json!({ "repository": "max/secret" });
        let connect = "/v1/apps/blog/repository";
        let (status, said) = call("PUT", connect, &ana, secret()).await;
        assert_eq!(status, 400, "{said}");
        assert!(said.contains("does not reach max/secret"), "{said}");
        // As for one that is not there.
        let none = serde_json::json!({ "repository": "max/nothing" });
        let (_, other) = call("PUT", connect, &ana, none).await;
        assert_eq!(said, other.replace("max/nothing", "max/secret"));
        // One that everybody reads, and one that an owner connected.
        let open = serde_json::json!({ "repository": "max/shop" });
        assert_eq!(call("PUT", connect, &ana, open).await.0, 200);
        assert_eq!(call("PUT", connect, &owner, secret()).await.0, 200);
        // Refused for its branch, it keeps the one it had.
        let bad = serde_json::json!({ "repository": "max/shop", "branch": " " });
        assert_eq!(call("PUT", connect, &ana, bad).await.0, 400);
        assert_eq!(call("PUT", connect, &ana, secret()).await.0, 200, "its own");

        // Written in its settings, it is not given; nor by an owner who changes
        // something else.
        let patch = async |token: &str, body: Value| {
            let request = client.patch("/v1/apps/blog").header("authorization", token);
            assert_eq!(request.json(&body).await.status().as_u16(), 200, "{body}");
        };
        patch(&ana, serde_json::json!({ "repository": "max/shop" })).await;
        patch(&ana, secret()).await;
        patch(&owner, serde_json::json!({ "auto_deploy": false })).await;
        let (status, said) = call("PUT", connect, &ana, secret()).await;
        assert_eq!(status, 400, "{said}");
        patch(&owner, secret()).await;
        assert_eq!(call("PUT", connect, &ana, secret()).await.0, 200, "given");
    }

    #[tokio::test]
    async fn the_app_is_made_from_the_dashboard() {
        let dir = tempfile::tempdir().unwrap();
        let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        o.sync = false;
        let db = Database::open(o).unwrap();
        migrations::migrate(&db).await.unwrap();
        let clock = ManualClock::default();
        let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
        let site = dir.path().join("site");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::write(site.join("index.html"), "<!doctype html>").unwrap();
        let pem = hostrix_github::testing::pem();
        let to = std::sync::Mutex::new("https://old.example.com/v1/webhooks/github".to_owned());
        let fake = FakeGitHub::new(move |req, _| match req.path.as_str() {
            "/app-manifests/good/conversions" => answer(
                201,
                serde_json::json!({
                    "id": 7, "slug": "hostrix-max", "name": "HOSTRIX max",
                    "html_url": "https://github.com/apps/hostrix-max",
                    "owner": { "login": "max" }, "pem": pem, "webhook_secret": "whsec-7"
                }),
            ),
            "/app/hook/config" => {
                let mut to = to.lock().unwrap();
                if let Some(body) = &req.body {
                    *to = body["url"].as_str().unwrap().to_owned();
                }
                answer(200, serde_json::json!({ "url": *to }))
            }
            _ => answer(404, serde_json::json!({ "message": "Not Found" })),
        });
        let github = hostrix_github::GitHubApp::waiting(fake, Arc::new(clock.clone()));
        let link = hostrix_github::Link::open(
            github.clone(),
            &dir.path().join("secrets"),
            "https://github.com",
            Some("https://paas.example.com".into()),
        )
        .unwrap();
        let mut state = ApiState::new(stores);
        state.github = Some(github);
        state.github_link = Some(Arc::new(link));
        state.dashboard_dir = Some(site);
        state
            .auth
            .bootstrap_owner("max@example.com", "Max", PASSWORD)
            .await
            .unwrap();
        let client = TestClient::new(app(state));
        let owner = format!("Bearer {}", sign_in(&client).await);
        let post = |path: &str, body: Value| {
            client
                .post(path)
                .header("authorization", &owner)
                .json(&body)
        };

        // The page may send its form to GitHub, and nowhere else.
        let page = client.get("/").await;
        let policy = page.header("content-security-policy").unwrap();
        assert!(
            policy.contains("form-action https://github.com/"),
            "{policy}"
        );

        let shown: Value = client
            .get("/v1/github")
            .header("authorization", &owner)
            .await
            .json();
        assert_eq!(
            (&shown["connected"], &shown["obstacle"]),
            (&Value::Bool(false), &Value::Null)
        );
        let hook = |id: &'static str| {
            let body = br#"{"zen":"Design for failure."}"#;
            client
                .post("/v1/webhooks/github")
                .header("x-github-event", "ping")
                .header("x-github-delivery", id)
                .header(
                    "x-hub-signature-256",
                    &hostrix_webhooks::sign(b"whsec-7", body),
                )
                .header("content-type", "application/json")
                .body(body.to_vec())
        };
        assert_eq!(hook("a").await.status(), 503);

        assert_eq!(
            client
                .post("/v1/github/connect")
                .json(&serde_json::json!({}))
                .await
                .status(),
            401
        );
        let begun = post("/v1/github/connect", serde_json::json!({})).await;
        assert_eq!(begun.status(), 200, "{}", begun.text());
        let begun: Value = begun.json();
        let state = begun["url"]
            .as_str()
            .unwrap()
            .split("state=")
            .nth(1)
            .unwrap();
        let finish = |state: &str, code: &str| {
            post(
                "/v1/github/finish",
                serde_json::json!({ "state": state, "code": code }),
            )
        };
        assert_eq!(finish("another", "good").await.status(), 400);
        let made = finish(state, "good").await;
        assert_eq!(made.status(), 200, "{}", made.text());
        assert!(!made.text().contains("whsec-7") && !made.text().contains("PRIVATE"));
        let made: Value = made.json();
        assert_eq!(made["from"], "dashboard");
        assert_eq!(
            made["install_url"],
            "https://github.com/apps/hostrix-max/installations/new"
        );
        // Its webhooks are taken at once.
        assert_eq!(hook("b").await.status(), 200);
        assert_eq!(
            post("/v1/github/connect", serde_json::json!({}))
                .await
                .status(),
            409
        );

        // Its pushes go to a server that is no longer there: said, put right.
        let sends_to = async || -> Value {
            let shown = client.get("/v1/github").header("authorization", &owner);
            shown.await.json::<Value>()["sends_to"].clone()
        };
        assert_eq!(
            sends_to().await,
            "https://old.example.com/v1/webhooks/github"
        );
        let here = post("/v1/github/here", serde_json::json!({})).await;
        assert_eq!(here.status(), 200, "{}", here.text());
        assert_eq!(sends_to().await, Value::Null);

        let forgotten = client
            .delete("/v1/github")
            .header("authorization", &owner)
            .await;
        assert_eq!(forgotten.status(), 200, "{}", forgotten.text());
        assert_eq!(hook("c").await.status(), 503);
        let log: Value = client
            .get("/v1/audit?action=github.")
            .header("authorization", &owner)
            .await
            .json();
        let actions: Vec<&str> = log
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["action"].as_str().unwrap())
            .collect();
        assert_eq!(
            actions,
            ["github.disconnect", "github.here", "github.connect"]
        );
    }

    #[tokio::test]
    async fn without_a_github_app_the_routes_say_so() {
        let (_dir, client, owner) = client(false).await;
        let res = client
            .get("/v1/github/repositories")
            .header("authorization", &owner)
            .await;
        assert_eq!(res.status(), 503);
        let made = client.post("/v1/apps").header("authorization", &owner);
        let made = made.json(&serde_json::json!({ "name": "shop" })).await;
        assert_eq!(made.status(), 201);
        let res = client
            .put("/v1/apps/shop/repository")
            .header("authorization", &owner)
            .json(&serde_json::json!({ "repository": "max/shop" }))
            .await;
        assert_eq!(res.status(), 503);
    }
}

#[tokio::test]
async fn the_mode_of_an_application_is_explained() {
    use hostrix_contracts::model::{Artifact, ExecutionMode};
    use hostrix_database::stores::NewApp;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let client = TestClient::new(app(state));
    let app_id = stores.apps().create(NewApp::new("shop")).await.unwrap().id;

    let fresh: Value = client
        .get("/v1/apps/shop/mode")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(
        fresh,
        serde_json::json!({ "override": null, "current": null })
    );

    // A release running as a container, chosen by the server.
    let build = stores
        .builds()
        .create(app_id, &"a".repeat(40))
        .await
        .unwrap();
    stores.builds().start(build.id).await.unwrap();
    let artifact = Artifact {
        build: build.id,
        location: "hostrix/shop:1".into(),
        sha256: "0".repeat(64),
        mode: ExecutionMode::Container,
        start_command: None,
    };
    stores
        .builds()
        .finish(build.id, Ok(&artifact))
        .await
        .unwrap();
    let environment = stores.environments().production(app_id).await.unwrap();
    let config = serde_json::json!({
        "mode": "container",
        "mode_decided_by": "server",
        "mode_reasons": ["ruby 3.4.1 cannot be installed natively: a container"]
    });
    let release = stores
        .releases()
        .create(environment.id, build.id, &config)
        .await
        .unwrap();
    stores
        .environments()
        .set_current_release(environment.id, release.id)
        .await
        .unwrap();

    // A person then asks for native: the override shows, the running
    // release still says how it was decided.
    let changed = client
        .patch("/v1/apps/shop")
        .header("authorization", &token)
        .json(&serde_json::json!({ "mode": "native" }))
        .await;
    assert_eq!(changed.status(), 200);
    let res = client
        .get("/v1/apps/shop/mode")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 200);
    let mode: Value = res.json();
    assert_eq!(mode["override"], "native");
    assert_eq!(mode["current"]["mode"], "container");
    assert_eq!(mode["current"]["decided_by"], "server");
    assert_eq!(mode["current"]["version"], 1);
    assert_eq!(
        mode["current"]["reasons"][0],
        "ruby 3.4.1 cannot be installed natively: a container"
    );
    assert_eq!(client.get("/v1/apps/shop/mode").await.status(), 401);
}

#[tokio::test]
async fn switching_the_mode_asks_for_a_redeployment() {
    use hostrix_contracts::model::{Artifact, ExecutionMode};
    use hostrix_database::stores::NewApp;
    use hostrix_events::Filter;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let bus = Arc::clone(&state.events);
    let client = TestClient::new(app(state));
    let app_id = stores.apps().create(NewApp::new("shop")).await.unwrap().id;

    // Nothing runs yet: the mode applies at the next deployment.
    let res = client
        .post("/v1/apps/shop/mode")
        .header("authorization", &token)
        .json(&serde_json::json!({ "mode": "container" }))
        .await;
    assert_eq!(res.status(), 202, "{}", res.text());
    let body: Value = res.json();
    assert_eq!(
        body,
        serde_json::json!({ "override": "container", "redeploying": false, "warnings": [] })
    );

    // With a release running, the switch is published for the deployer.
    let build = stores
        .builds()
        .create(app_id, &"b".repeat(40))
        .await
        .unwrap();
    stores.builds().start(build.id).await.unwrap();
    let artifact = Artifact {
        build: build.id,
        location: "hostrix/shop:1".into(),
        sha256: "0".repeat(64),
        mode: ExecutionMode::Container,
        start_command: None,
    };
    stores
        .builds()
        .finish(build.id, Ok(&artifact))
        .await
        .unwrap();
    let environment = stores.environments().production(app_id).await.unwrap();
    let release = stores
        .releases()
        .create(environment.id, build.id, &serde_json::json!({}))
        .await
        .unwrap();
    stores
        .environments()
        .set_current_release(environment.id, release.id)
        .await
        .unwrap();

    let res = client
        .post("/v1/apps/shop/mode")
        .header("authorization", &token)
        .json(&serde_json::json!({ "mode": "native" }))
        .await;
    assert_eq!(res.status(), 202);
    assert_eq!(res.json::<Value>()["redeploying"], true);
    let published = bus.history(&Filter::all().app(app_id).kind("mode_switch_requested"));
    assert_eq!(published.len(), 1);
    match &published[0].kind {
        EventKind::ModeSwitchRequested { mode, previous } => {
            assert_eq!(
                (*mode, *previous),
                (Some(ExecutionMode::Native), Some(ExecutionMode::Container))
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        stores.apps().get(app_id).await.unwrap().mode,
        Some(ExecutionMode::Native)
    );

    // Whether it goes on the nodes: chosen over hostrix.toml too.
    let nodes = |body: Value| {
        client
            .put("/v1/apps/shop/nodes")
            .header("authorization", &token)
            .json(&body)
    };
    for chosen in [
        serde_json::json!(true),
        serde_json::json!(false),
        Value::Null,
    ] {
        let res = nodes(serde_json::json!({ "nodes": chosen })).await;
        assert_eq!(res.status(), 200, "{}", res.text());
        let seen = client
            .get("/v1/apps/shop/nodes")
            .header("authorization", &token)
            .await
            .json::<Value>();
        assert_eq!((&seen["override"], &seen["online"]), (&chosen, &0.into()));
        let doc: Value = client.get(openapi::PATH).await.json();
        documented::conforms(&doc, "GET", "/v1/apps/:id/nodes", 200, &seen);
    }

    // The strategy: chosen over hostrix.toml, the unavailable refused.
    let strategy = |body: Value| {
        client
            .put("/v1/apps/shop/strategy")
            .header("authorization", &token)
            .json(&body)
    };
    let res = strategy(serde_json::json!({ "strategy": "standard" })).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    assert_eq!(res.json::<Value>()["override"], "standard");
    let res = strategy(serde_json::json!({ "strategy": "canary" })).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let res = strategy(serde_json::json!({ "strategy": "standard" })).await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        strategy(serde_json::json!({ "strategy": "yolo" }))
            .await
            .status(),
        400
    );
    let seen: Value = client
        .get("/v1/apps/shop/strategy")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(seen["override"], "standard");
    assert_eq!(
        seen["running"],
        Value::Null,
        "its configuration was never frozen"
    );
    let res = strategy(serde_json::json!({ "strategy": null })).await;
    assert_eq!(res.json::<Value>()["override"], Value::Null);

    let bad = client
        .post("/v1/apps/shop/mode")
        .header("authorization", &token)
        .json(&serde_json::json!({ "mode": "vm" }))
        .await;
    assert_eq!(bad.status(), 400);
    let back: Value = client
        .post("/v1/apps/shop/mode")
        .header("authorization", &token)
        .json(&serde_json::json!({ "mode": null }))
        .await
        .json();
    assert_eq!(
        back["override"],
        Value::Null,
        "back to the choice of HOSTRIX"
    );

    // A container keeping a volume: never native, nothing changed.
    let config = serde_json::json!({
        "schema": 1, "artifact": artifact, "mode": "container", "mode_decided_by": "server",
        "mode_reasons": [], "stack": "go", "framework": null, "port": null, "instances": 1,
        "health": null, "limits": {"cpu_millis": null, "memory_mib": null, "timeout_secs": null},
        "env": {}, "secrets": [], "volumes": [{"name": "data", "path": "/var/lib/data"}],
        "commit": "b".repeat(40), "branch": "main"
    });
    let with_data = stores
        .releases()
        .create(environment.id, build.id, &config)
        .await
        .unwrap();
    stores
        .environments()
        .set_current_release(environment.id, with_data.id)
        .await
        .unwrap();
    let refused = client
        .post("/v1/apps/shop/mode")
        .header("authorization", &token)
        .json(&serde_json::json!({ "mode": "native" }))
        .await;
    assert_eq!(refused.status(), 409);
    let text = refused.text();
    assert!(
        text.contains("its volumes (data)") && text.contains("nothing is migrated"),
        "{text}"
    );
    assert_eq!(
        stores.apps().get(app_id).await.unwrap().mode,
        None,
        "unchanged"
    );
    // To a container (it is one already): fine.
    let res = client
        .post("/v1/apps/shop/mode")
        .header("authorization", &token)
        .json(&serde_json::json!({ "mode": "container" }))
        .await;
    assert_eq!(res.status(), 202, "{}", res.text());
}

#[tokio::test]
async fn the_releases_of_an_application_are_listed() {
    use hostrix_contracts::model::{Artifact, ExecutionMode};
    use hostrix_database::stores::NewApp;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let client = TestClient::new(app(state));
    let app_id = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let environment = stores.environments().production(app_id).await.unwrap();
    for n in 1..=2 {
        let build = stores
            .builds()
            .create(app_id, &n.to_string().repeat(40))
            .await
            .unwrap();
        stores.builds().start(build.id).await.unwrap();
        let artifact = Artifact {
            build: build.id,
            location: "hostrix/shop:1".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Container,
            start_command: None,
        };
        stores
            .builds()
            .finish(build.id, Ok(&artifact))
            .await
            .unwrap();
        let release = stores
            .releases()
            .create(environment.id, build.id, &serde_json::json!({}))
            .await
            .unwrap();
        stores
            .environments()
            .set_current_release(environment.id, release.id)
            .await
            .unwrap();
    }
    let res = client
        .get("/v1/apps/shop/releases?limit=10")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let list: Value = res.json();
    assert_eq!(list[0]["version"], 2);
    assert_eq!(list[0]["current"], true);
    assert_eq!(list[1]["current"], false);
    assert_eq!(
        list[1]["config"],
        Value::Null,
        "no frozen configuration in these"
    );
    assert_eq!(client.get("/v1/apps/shop/releases").await.status(), 401);
}

#[tokio::test]
async fn a_rollback_is_asked_for_in_one_action() {
    use hostrix_contracts::model::{Artifact, ExecutionMode};
    use hostrix_database::stores::NewApp;
    use hostrix_events::Filter;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let canaries = state.canaries.clone();
    let bus = Arc::clone(&state.events);
    let client = TestClient::new(app(state));
    let app_id = stores.apps().create(NewApp::new("shop")).await.unwrap().id;

    let res = client
        .post("/v1/apps/shop/rollback")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 409, "nothing runs yet: {}", res.text());

    let restart = || {
        client
            .post("/v1/apps/shop/restart")
            .header("authorization", &token)
    };
    assert_eq!(restart().await.status(), 409, "nothing to start again");
    let environment = stores.environments().production(app_id).await.unwrap();
    for n in 1..=2 {
        let commit = n.to_string().repeat(40);
        let build = stores.builds().create(app_id, &commit).await.unwrap();
        stores.builds().start(build.id).await.unwrap();
        let artifact = Artifact {
            build: build.id,
            location: "/a".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("./server".into()),
        };
        stores
            .builds()
            .finish(build.id, Ok(&artifact))
            .await
            .unwrap();
        let config = serde_json::json!({
            "schema": 1, "artifact": artifact, "mode": "native", "mode_decided_by": "server",
            "mode_reasons": [], "stack": "go", "framework": null, "port": null, "instances": 1,
            "health": null, "limits": {"cpu_millis": null, "memory_mib": null, "timeout_secs": null},
            "env": {}, "secrets": [], "volumes": [], "commit": commit, "branch": "main"
        });
        let release = stores
            .releases()
            .create(environment.id, build.id, &config)
            .await
            .unwrap();
        stores
            .environments()
            .set_current_release(environment.id, release.id)
            .await
            .unwrap();
    }
    let res = client
        .post("/v1/apps/shop/rollback")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 202, "{}", res.text());
    let body: Value = res.json();
    assert_eq!(body["to_version"], 1);
    assert_eq!(body["commit"], "1".repeat(40));
    let published = bus.history(&Filter::all().app(app_id).kind("rollback_requested"));
    assert!(matches!(
        published[0].kind,
        EventKind::RollbackRequested {
            to_version: Some(1),
            force: false,
            ..
        }
    ));

    let res = client
        .post("/v1/apps/shop/rollback")
        .header("authorization", &token)
        .json(&serde_json::json!({ "version": 2 }))
        .await;
    assert_eq!(res.status(), 409, "v2 is the one running");
    let res = client
        .post("/v1/apps/shop/rollback")
        .header("authorization", &token)
        .json(&serde_json::json!({ "version": 7 }))
        .await;
    assert_eq!(res.status(), 404);

    // Over a destructive migration: refused with the reason, unless forced.
    let running = stores
        .environments()
        .get(environment.id)
        .await
        .unwrap()
        .current_release
        .unwrap();
    let v2 = stores.releases().get(running).await.unwrap();
    let mut config: Value = serde_json::from_str(&v2.config).unwrap();
    config["migrations"] = serde_json::json!({
        "known": ["migrations/1.sql"],
        "destructive": { "migrations/1.sql": "drops a table" }
    });
    let v3 = stores
        .releases()
        .create(environment.id, v2.build, &config)
        .await
        .unwrap();
    stores
        .environments()
        .set_current_release(environment.id, v3.id)
        .await
        .unwrap();
    let back = |body: Value| {
        client
            .post("/v1/apps/shop/rollback")
            .header("authorization", &token)
            .json(&body)
    };
    let res = back(serde_json::json!({ "version": 2 })).await;
    assert_eq!(res.status(), 409);
    assert!(
        res.text().contains("migrations/1.sql (drops a table)"),
        "{}",
        res.text()
    );
    let listed: Value = client
        .get("/v1/apps/shop/releases")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(listed[0]["reversible"], false);
    assert_eq!(listed[0]["blocked"], Value::Null);
    assert_eq!(listed[1]["blocked"], "migrations/1.sql (drops a table)");
    let res = back(serde_json::json!({ "version": 2, "force": true })).await;
    assert_eq!(res.status(), 202, "{}", res.text());
    let asked = bus.history(&Filter::all().app(app_id).kind("rollback_requested"));
    assert!(matches!(
        asked.last().unwrap().kind,
        EventKind::RollbackRequested {
            to_version: Some(2),
            force: true,
            ..
        }
    ));
    stores
        .environments()
        .set_current_release(environment.id, running)
        .await
        .unwrap();

    let res = restart().await;
    assert_eq!(res.status(), 202, "{}", res.text());
    assert_eq!(res.json::<Value>()["version"], 2);
    assert_eq!(
        bus.history(&Filter::all().app(app_id).kind("restart_requested"))
            .len(),
        1
    );
    // Another environment is started again, and goes back, for itself.
    let staging = stores
        .environments()
        .create(app_id, "staging")
        .await
        .unwrap();
    let at = |what: &str| {
        client
            .post(&format!("/v1/apps/shop/{what}"))
            .header("authorization", &token)
    };
    for (what, status) in [
        ("restart?environment=staging", 409),
        ("rollback?environment=staging", 409),
        ("restart?environment=nowhere", 404),
    ] {
        assert_eq!(at(what).await.status(), status, "{what}");
    }
    stores
        .environments()
        .set_current_release(staging.id, running)
        .await
        .unwrap();
    assert_eq!(at("restart?environment=staging").await.status(), 202);
    let asked = bus.history(&Filter::all().app(app_id).kind("restart_requested"));
    assert!(matches!(
        &asked.last().unwrap().kind,
        EventKind::RestartRequested { environment } if environment == "staging"
    ));

    // A canary: nothing to decide when there is none.
    let decide = |decision: &str| {
        client
            .post("/v1/apps/shop/canary")
            .header("authorization", &token)
            .json(&serde_json::json!({ "decision": decision }))
    };
    assert_eq!(decide("promote").await.status(), 409);
    assert_eq!(decide("maybe").await.status(), 400);
    let (under_way, decided) = canaries.start(environment.id, 4);
    let seen: Value = client
        .get("/v1/apps/shop/canary")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(seen["canary"]["version"], 4);
    let res = decide("promote").await;
    assert_eq!(res.status(), 202, "{}", res.text());
    assert_eq!(*decided.borrow(), Some(true));

    // Going back during a canary: v2 still serves, so back to v2, not v1.
    let before = bus
        .history(&Filter::all().app(app_id).kind("rollback_requested"))
        .len();
    let res = client
        .post("/v1/apps/shop/rollback")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 202, "{}", res.text());
    assert_eq!(res.json::<Value>()["to_version"], 2);
    assert_eq!(*decided.borrow(), Some(false), "the canary is sent back");
    let after = bus
        .history(&Filter::all().app(app_id).kind("rollback_requested"))
        .len();
    assert_eq!(after, before, "and nothing goes one release further");
    drop(under_way);
    let seen: Value = client
        .get("/v1/apps/shop/canary")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(seen["canary"], Value::Null);
}

#[tokio::test]
async fn secrets_go_in_and_never_come_out() {
    use hostrix_database::stores::NewApp;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let without = ApiState::new(stores.clone());
    let mut state = ApiState::new(stores.clone());
    state.secrets = Some(hostrix_secrets::Vault::new(
        stores.clone(),
        hostrix_secrets::Keyring::open(&dir.path().join("secrets")).unwrap(),
    ));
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
    let token = format!("Bearer {}", session.token.expose());
    let client = TestClient::new(app(state));
    stores.apps().create(NewApp::new("shop")).await.unwrap();

    let res = client.get("/v1/apps/shop/secrets").await;
    assert_eq!(res.status(), 401);
    let res = client
        .put("/v1/apps/shop/secrets/API_TOKEN")
        .header("authorization", &token)
        .json(&serde_json::json!({ "value": "tok-0123456789" }))
        .await;
    assert_eq!(res.status(), 201, "{}", res.text());
    assert_eq!(res.json::<Value>()["version"], 1);
    let res = client
        .put("/v1/apps/shop/secrets/API_TOKEN")
        .header("authorization", &token)
        .json(&serde_json::json!({ "value": "tok-9876543210" }))
        .await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.json::<Value>()["version"], 2);

    let res = client
        .get("/v1/apps/shop/secrets")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 200);
    let text = res.text();
    assert!(!text.contains("tok-"), "{text}");
    let listed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(listed[0]["name"], "API_TOKEN");
    assert_eq!(listed[0]["versions"], 2);

    // A bad name, a value that is not text, an unknown field.
    for (path, body) in [
        (
            "/v1/apps/shop/secrets/1BAD",
            serde_json::json!({ "value": "v" }),
        ),
        (
            "/v1/apps/shop/secrets/OK",
            serde_json::json!({ "value": 3 }),
        ),
        (
            "/v1/apps/shop/secrets/OK",
            serde_json::json!({ "value": "v", "other": 1 }),
        ),
    ] {
        let res = client
            .put(path)
            .header("authorization", &token)
            .json(&body)
            .await;
        assert_eq!(res.status(), 400, "{path} {body}: {}", res.text());
    }

    // The audit names the secret, never its value.
    let log = stores.audit().list(&Default::default()).await.unwrap();
    let noted: Vec<_> = log.iter().filter(|e| e.action == "secret.set").collect();
    assert_eq!(noted.len(), 2);
    assert!(log.iter().all(|e| !e.details.contains("tok-")));

    let res = client
        .delete("/v1/apps/shop/secrets/API_TOKEN")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 204);
    let res = client
        .delete("/v1/apps/shop/secrets/API_TOKEN")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 404);
    let res = client
        .get("/v1/apps/nope/secrets")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 404);

    // A server without a keyring says so.
    without
        .auth
        .sign_in(hostrix_auth::SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    let res = TestClient::new(app(without))
        .get("/v1/apps/shop/secrets")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 503);
}

#[tokio::test]
async fn a_secret_has_a_history_and_its_versions_are_revoked() {
    use hostrix_database::stores::NewApp;
    use hostrix_secrets::{Stage, Vault};

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let mut state = ApiState::new(stores.clone());
    let keyring = hostrix_secrets::Keyring::open(&dir.path().join("secrets")).unwrap();
    let vault = Vault::new(stores.clone(), keyring);
    state.secrets = Some(vault.clone());
    let (_, developer) = signed_as(&state, "dev@example.com", Role::Developer).await;
    let (_, viewer) = signed_as(&state, "viv@example.com", Role::Viewer).await;
    let client = TestClient::new(app(state));
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let doc: Value = client.get(openapi::PATH).await.json();
    let call = |method: &'static str, path: &'static str, auth: &str, body: Value| {
        let asked = match method {
            "GET" => client.get(path),
            "PUT" => client.put(path),
            "POST" => client.post(path),
            _ => client.delete(path),
        }
        .header("authorization", auth);
        let asked = if body.is_null() {
            asked
        } else {
            asked.json(&body)
        };
        async move {
            let res = asked.await;
            let text = res.text();
            assert!(!text.contains("tok-"), "a value came out: {text}");
            let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            (res.status().as_u16(), json)
        }
    };
    let dev = developer.as_str();
    let one = "/v1/apps/shop/secrets/API_TOKEN";
    let (revoke, restore) = (
        "/v1/apps/shop/secrets/API_TOKEN/revoke",
        "/v1/apps/shop/secrets/API_TOKEN/restore",
    );
    let template = "/v1/apps/:id/secrets/:name";

    for (n, value) in ["tok-first-0001", "tok-second-0002", "tok-third-0003"]
        .into_iter()
        .enumerate()
    {
        let (status, set) = call("PUT", one, dev, serde_json::json!({ "value": value })).await;
        assert_eq!(status, if n == 0 { 201 } else { 200 }, "{set}");
        documented::conforms(&doc, "PUT", template, status, &set);
        // To the instances, unless said.
        assert_eq!(set["at"], serde_json::json!(["run"]));
    }
    // When it is given changes without a new version.
    let both = serde_json::json!({ "at": ["build", "run"] });
    let (status, set) = call("PUT", one, dev, both).await;
    assert_eq!((status, &set["version"]), (200, &3.into()), "{set}");
    assert_eq!(set["at"], serde_json::json!(["build", "run"]));
    for wrong in [
        serde_json::json!({}),
        serde_json::json!({ "at": [] }),
        serde_json::json!({ "at": ["deploy"] }),
    ] {
        assert_eq!(call("PUT", one, dev, wrong.clone()).await.0, 400, "{wrong}");
    }
    let nothing = "/v1/apps/shop/secrets/NOTHING";
    let run = serde_json::json!({ "at": ["run"] });
    assert_eq!(call("PUT", nothing, dev, run).await.0, 404);
    let (_, listed) = call("GET", "/v1/apps/shop/secrets", dev, Value::Null).await;
    documented::conforms(&doc, "GET", "/v1/apps/:id/secrets", 200, &listed);
    assert_eq!(listed[0]["at"], serde_json::json!(["build", "run"]));
    assert_eq!(listed[0]["revoked"], false);

    // The value before, unless said; an earlier one comes back as a new
    // version, without coming out.
    let before = serde_json::json!({});
    let alone = "/v1/apps/shop/secrets/ALONE";
    let value = serde_json::json!({ "value": "tok-alone-0001" });
    assert_eq!(call("PUT", alone, dev, value).await.0, 201);
    let back = "/v1/apps/shop/secrets/ALONE/restore";
    assert_eq!(call("POST", back, dev, before.clone()).await.0, 409);
    let value = serde_json::json!({ "value": "tok-alone-0002" });
    assert_eq!(call("PUT", alone, dev, value).await.0, 200);
    let (status, again) = call("POST", back, dev, before).await;
    assert_eq!((status, &again["version"]), (201, &3.into()), "{again}");
    assert_eq!(call("DELETE", alone, dev, Value::Null).await.0, 204);
    let (status, restored) = call("POST", restore, dev, serde_json::json!({ "version": 1 })).await;
    assert_eq!(
        (status, &restored["version"]),
        (201, &4.into()),
        "{restored}"
    );
    documented::conforms(
        &doc,
        "POST",
        "/v1/apps/:id/secrets/:name/restore",
        201,
        &restored,
    );
    assert_eq!(
        vault.get(shop, "API_TOKEN").await.unwrap().expose(),
        "tok-first-0001"
    );
    assert_eq!(
        call("POST", restore, dev, serde_json::json!({ "version": 4 }))
            .await
            .0,
        409
    );
    assert_eq!(
        call("POST", restore, dev, serde_json::json!({ "version": 9 }))
            .await
            .0,
        404
    );
    assert_eq!(
        call(
            "POST",
            restore,
            dev,
            serde_json::json!({ "version": "one" })
        )
        .await
        .0,
        400
    );

    // Production runs with the third version.
    let mut names = vault.names(shop, "production", Stage::Run).await.unwrap();
    names
        .given
        .insert("API_TOKEN".into(), ("API_TOKEN".into(), 3));
    vault
        .remember_given(shop, "production", &names)
        .await
        .unwrap();

    // What to revoke is said, one way.
    for wrong in [
        serde_json::json!({}),
        serde_json::json!({ "version": 2, "all": true }),
        serde_json::json!({ "older": true, "all": true }),
        serde_json::json!({ "version": "two" }),
    ] {
        assert_eq!(
            call("POST", revoke, dev, wrong.clone()).await.0,
            400,
            "{wrong}"
        );
    }
    let (status, revoked) = call("POST", revoke, dev, serde_json::json!({ "version": 2 })).await;
    documented::conforms(
        &doc,
        "POST",
        "/v1/apps/:id/secrets/:name/revoke",
        status,
        &revoked,
    );
    assert_eq!(revoked["versions"], serde_json::json!([2]));
    assert_eq!(revoked["held_by"], serde_json::json!([]));
    // What was replaced, all at once: production still holds one of them.
    let (_, revoked) = call("POST", revoke, dev, serde_json::json!({ "older": true })).await;
    assert_eq!(revoked["versions"], serde_json::json!([3, 1]));
    assert_eq!(revoked["held_by"], serde_json::json!(["production"]));
    // A value revoked is gone: not restored.
    let (status, gone) = call("POST", restore, dev, serde_json::json!({ "version": 1 })).await;
    assert_eq!(status, 409, "{gone}");
    assert_eq!(
        call("POST", revoke, dev, serde_json::json!({ "version": 9 }))
            .await
            .0,
        404
    );

    // Everything known of it, but its value.
    let (status, known) = call("GET", one, dev, Value::Null).await;
    documented::conforms(&doc, "GET", template, status, &known);
    let versions: Vec<_> = known["versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["version"].as_i64().unwrap(),
                v["revoked"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(versions, [(4, false), (3, true), (2, true), (1, true)]);
    assert_eq!(
        known["held"],
        serde_json::json!([{
            "environment": "production", "version": 3, "revoked": true,
            "since": known["held"][0]["since"]
        }])
    );
    let told: Vec<_> = known["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        told,
        [
            "revoke", "revoke", "revoke", "restore", "use", "set", "set", "set"
        ]
    );
    assert!(known["history"][0]["by"].is_string());
    assert_eq!(known["history"][3]["note"], "from version 1");

    // The current one too: given to nothing until it is set again.
    let (_, revoked) = call("POST", revoke, dev, serde_json::json!({ "all": true })).await;
    assert_eq!(revoked["versions"], serde_json::json!([4]));
    let (_, listed) = call("GET", "/v1/apps/shop/secrets", dev, Value::Null).await;
    assert_eq!(listed[0]["revoked"], true);
    assert!(vault.values(shop).await.unwrap().is_empty());

    // Who only looks sees the names, not the history, and revokes nothing.
    let viv = viewer.as_str();
    assert_eq!(
        call("GET", "/v1/apps/shop/secrets", viv, Value::Null)
            .await
            .0,
        200
    );
    assert_eq!(call("GET", one, viv, Value::Null).await.0, 403);
    assert_eq!(
        call("POST", revoke, viv, serde_json::json!({ "all": true }))
            .await
            .0,
        403
    );
    assert_eq!(
        call("POST", restore, viv, serde_json::json!({ "version": 1 }))
            .await
            .0,
        403
    );

    // Deleted, its history stays.
    assert_eq!(call("DELETE", one, dev, Value::Null).await.0, 204);
    let (status, known) = call("GET", one, dev, Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(known["versions"], serde_json::json!([]));
    assert_eq!(known["history"][0]["action"], "delete");
    assert_eq!(call("GET", nothing, dev, Value::Null).await.0, 404);

    // All of it is in the audit log, never a value.
    let log = stores.audit().list(&Default::default()).await.unwrap();
    let count = |action: &str| log.iter().filter(|e| e.action == action).count();
    assert_eq!(
        [
            count("secret.set"),
            count("secret.use"),
            count("secret.restore"),
            count("secret.revoke"),
            count("secret.delete")
        ],
        [5, 1, 2, 3, 2]
    );
    assert!(log.iter().all(|e| !e.details.contains("tok-")));
}

#[tokio::test]
async fn domains_are_added_verified_and_removed() {
    use hostrix_events::Filter;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let dns = hostrix_domains::MemoryResolver::new();
    let mut state = ApiState::new(stores.clone());
    state.domains = Some(
        hostrix_domains::Domains::new(
            stores.clone(),
            dns.clone(),
            vec!["203.0.113.7".parse().unwrap()],
            Some("apps.example.com"),
        )
        .unwrap(),
    );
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
    let token = format!("Bearer {}", session.token.expose());
    let bus = Arc::clone(&state.events);
    let client = TestClient::new(app(state));

    // A new application gets its sub-domain, verified.
    let res = client
        .post("/v1/apps")
        .header("authorization", &token)
        .json(&serde_json::json!({ "name": "shop" }))
        .await;
    assert_eq!(res.status(), 201, "{}", res.text());
    let listed: Value = client
        .get("/v1/apps/shop/domains")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(listed[0]["hostname"], "shop.apps.example.com");
    assert_eq!(listed[0]["verified"], true);

    // A custom domain not pointing here yet: kept, with what to do.
    let res = client
        .post("/v1/apps/shop/domains")
        .header("authorization", &token)
        .json(&serde_json::json!({ "hostname": "Shop.com" }))
        .await;
    assert_eq!(res.status(), 201, "{}", res.text());
    let added: Value = res.json();
    assert_eq!(added["domain"]["hostname"], "shop.com");
    assert_eq!(added["domain"]["verified"], false);
    assert!(
        added["verification"]["hint"]
            .as_str()
            .unwrap()
            .contains("A 203.0.113.7")
    );

    // Pointed here: verified, and the routes are told.
    dns.set("shop.com", &["203.0.113.7"]);
    let res = client
        .post("/v1/apps/shop/domains/shop.com/verify")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let checked: Value = res.json();
    assert_eq!(checked["domain"]["verified"], true);
    assert_eq!(checked["verification"]["found"][0], "203.0.113.7");
    let changes = bus.history(&Filter::all().kind("domain_changed"));
    assert!(changes.iter().any(|e| matches!(
        &e.kind,
        EventKind::DomainChanged { domain, verified: true } if domain == "shop.com"
    )));

    // Reserved, used, invalid.
    for (hostname, status) in [
        ("other.apps.example.com", 409),
        ("shop.com", 409),
        ("not a domain", 400),
    ] {
        let res = client
            .post("/v1/apps/shop/domains")
            .header("authorization", &token)
            .json(&serde_json::json!({ "hostname": hostname }))
            .await;
        assert_eq!(res.status(), status, "{hostname}: {}", res.text());
    }

    // `www` leads to it: never in a circle, nor nowhere.
    let send = async |method: &str, path: &str, body: Value| -> (u16, Value) {
        let path = format!("/v1/apps/shop/domains{path}");
        let asked = match method {
            "PUT" => client.put(&path),
            "DELETE" => client.delete(&path),
            _ => client.post(&path),
        };
        let res = asked.header("authorization", &token).json(&body).await;
        let status = res.status().into();
        (
            status,
            serde_json::from_str(&res.text()).unwrap_or_default(),
        )
    };
    let new = |name: &str, to: &str| serde_json::json!({ "hostname": name, "forward_to": to });
    let (status, _) = send("POST", "", new("m.shop.com", "elsewhere.com")).await;
    assert_eq!(status, 400);
    let (status, www) = send("POST", "", new("www.shop.com", "shop.com")).await;
    assert_eq!(
        (status, &www["domain"]["forwards_to"]),
        (201, &"shop.com".into())
    );
    let new = serde_json::json!({ "hostname": "new.com" });
    assert_eq!(send("POST", "", new).await.0, 201);
    let to = |name: &str| serde_json::json!({ "to": name });
    for (path, name, status) in [
        ("/shop.com/forward", "www.shop.com", 409),
        ("/shop.com/forward", "shop.apps.example.com", 409),
        ("/shop.com/forward", "shop.com", 400),
        ("/shop.apps.example.com/forward", "www.shop.com", 409),
        ("/nowhere.com/forward", "shop.com", 404),
        ("/shop.com/forward", "new.com", 409),
        ("/shop.apps.example.com/forward", " Shop.com ", 200),
    ] {
        let (got, said) = send("PUT", path, to(name)).await;
        assert_eq!(got, status, "{path} {name}: {said}");
    }
    let listed = client.get("/v1/apps/shop").header("authorization", &token);
    let listed: Value = listed.await.json();
    let all = listed["domains"].as_array().unwrap();
    assert_eq!(all.len(), 4, "not the one refused: {all:?}");
    let sent = all.iter().filter(|d| d["forwards_to"] == "shop.com");
    assert_eq!(sent.count(), 2);
    for status in [204, 204] {
        let none = Value::Null;
        assert_eq!(
            send("DELETE", "/www.shop.com/forward", none).await.0,
            status
        );
    }

    let res = client
        .delete("/v1/apps/shop/domains/shop.com")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 204);
    // Nothing leads to what is gone.
    let left = client
        .get("/v1/apps/shop/domains")
        .header("authorization", &token);
    let left: Value = left.await.json();
    assert!(
        left.as_array()
            .unwrap()
            .iter()
            .all(|d| d["forwards_to"].is_null())
    );
    let res = client
        .delete("/v1/apps/shop/domains/shop.com")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 404);
    let log = stores.audit().list(&Default::default()).await.unwrap();
    for action in [
        "domain.add",
        "domain.verify",
        "domain.forward",
        "domain.remove",
    ] {
        assert!(log.iter().any(|e| e.action == action), "{action}");
    }

    // A server that manages no domains says so.
    let res = TestClient::new(app(ApiState::new(stores.clone())))
        .post("/v1/apps/shop/domains")
        .header("authorization", &token)
        .json(&serde_json::json!({ "hostname": "x.com" }))
        .await;
    assert_eq!(res.status(), 503);
}

#[tokio::test]
async fn volumes_are_shown_with_their_size_and_deleted_when_unused() {
    use hostrix_contracts::model::{Artifact, ExecutionMode};
    use hostrix_database::stores::NewApp;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let storage = hostrix_storage::Storage::new(dir.path().join("volumes"), 1000);
    let mut state = ApiState::new(stores.clone());
    state.storage = Some(storage.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let client = TestClient::new(app(state));
    let app_id = stores.apps().create(NewApp::new("shop")).await.unwrap().id;

    // The running release mounts `data`; `old` stays from before.
    let environment = stores.environments().production(app_id).await.unwrap();
    let commit = "1".repeat(40);
    let build = stores.builds().create(app_id, &commit).await.unwrap();
    stores.builds().start(build.id).await.unwrap();
    let artifact = Artifact {
        build: build.id,
        location: "shop:1".into(),
        sha256: "0".repeat(64),
        mode: ExecutionMode::Container,
        start_command: None,
    };
    stores
        .builds()
        .finish(build.id, Ok(&artifact))
        .await
        .unwrap();
    let config = serde_json::json!({
        "schema": 1, "artifact": artifact, "mode": "container", "mode_decided_by": "server",
        "mode_reasons": [], "stack": "go", "framework": null, "port": null, "instances": 1,
        "health": null, "limits": {"cpu_millis": null, "memory_mib": null, "timeout_secs": null},
        "env": {}, "secrets": [], "volumes": [{"name": "data", "path": "/var/lib/data"}],
        "commit": commit, "branch": "main"
    });
    let release = stores
        .releases()
        .create(environment.id, build.id, &config)
        .await
        .unwrap();
    stores
        .environments()
        .set_current_release(environment.id, release.id)
        .await
        .unwrap();
    let old = storage.ensure(app_id, "old").unwrap();
    std::fs::write(old.join("f"), vec![0u8; 950]).unwrap();

    let res = client
        .get("/v1/apps/shop/volumes")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let shown: Value = res.json();
    assert_eq!(shown["quota"]["used"], 950);
    assert_eq!(shown["quota"]["quota"], 1000);
    assert_eq!(shown["quota"]["level"], "near");
    assert_eq!(shown["volumes"][0]["name"], "data");
    assert_eq!(shown["volumes"][0]["path"], "/var/lib/data");
    assert_eq!(shown["volumes"][1]["name"], "old");
    assert_eq!(shown["volumes"][1]["path"], Value::Null);
    assert_eq!(shown["volumes"][1]["bytes"], 950);

    // Taken away, in one file.
    let take = |name: &str| {
        client
            .post(&format!("/v1/apps/shop/volumes/{name}/link"))
            .header("authorization", &token)
    };
    assert_eq!(take("none").await.status(), 404);
    let res = take("old").await;
    assert_eq!(res.status(), 201, "{}", res.text());
    let file: Value = res.json();
    assert_eq!(file["name"], "shop-old.tar.gz");
    let took = client.get(file["path"].as_str().unwrap()).await;
    assert_eq!(took.status(), 200);
    assert_eq!(took.headers()["content-type"], "application/gzip");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(&took.bytes()[..]));
    let sizes: Vec<u64> = archive
        .entries()
        .unwrap()
        .map(|entry| entry.unwrap().size())
        .collect();
    assert_eq!(sizes, [950]);

    let delete = |name: &str| {
        client
            .delete(&format!("/v1/apps/shop/volumes/{name}"))
            .header("authorization", &token)
    };
    assert_eq!(delete("data").await.status(), 409, "mounted");
    assert_eq!(delete("old").await.status(), 204);
    assert_eq!(delete("old").await.status(), 404);
    assert!(!old.exists());
    let took = client.get(file["path"].as_str().unwrap()).await;
    assert_eq!(took.status(), 404, "gone with it");
    let log = stores.audit().list(&Default::default()).await.unwrap();
    assert!(log.iter().any(|e| e.action == "volume.delete"));
    assert!(log.iter().any(|e| e.action == "volume.take"));

    // Another environment mounts its own.
    let staging = stores.environments().create(app_id, "staging").await;
    let staging = staging.unwrap();
    let mut own = config.clone();
    own["volumes"][0]["name"] = "staging_data".into();
    let release = stores.releases().create(staging.id, build.id, &own).await;
    let release = release.unwrap();
    let environments = stores.environments();
    let current = environments.set_current_release(staging.id, release.id);
    current.await.unwrap();
    storage.ensure(app_id, "staging_data").unwrap();
    assert_eq!(delete("staging_data").await.status(), 409);

    // Deleted, its volumes are set aside; the one made again gets them.
    let data = storage.ensure(app_id, "data").unwrap();
    std::fs::write(data.join("orders"), "3").unwrap();
    let ask = |method: &str, path: &str, body: Value| {
        let request = match method {
            "GET" => client.get(path),
            "POST" => client.post(path).json(&body),
            _ => client.delete(path),
        };
        request.header("authorization", &token)
    };
    let gone = ask("DELETE", "/v1/apps/shop?confirm=shop", Value::Null).await;
    assert_eq!(gone.status(), 204, "{}", gone.text());
    let aside = "/v1/volumes/deleted";
    let shown: Value = ask("GET", aside, Value::Null).await.json();
    assert_eq!(shown[0]["name"], "shop", "{shown}");
    assert_eq!(shown[0]["volumes"][0]["name"], "data");
    let days = |of: &Value| {
        of.as_str()
            .unwrap()
            .parse::<chrono::DateTime<chrono::Utc>>()
            .unwrap()
    };
    let kept = days(&shown[0]["until"]) - days(&shown[0]["deleted_at"]);
    assert_eq!(kept.num_days(), 30);
    let again = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let empty = storage.ensure(again, "data").unwrap();
    std::fs::write(empty.join("new"), "0").unwrap();
    let one = format!("{aside}/{}", shown[0]["id"].as_str().unwrap());
    let give = format!("{one}/give");
    let to = |name: &str| serde_json::json!({ "app": name });
    assert_eq!(ask("POST", &give, to("nobody")).await.status(), 404);
    let given = ask("POST", &give, to("shop")).await;
    assert_eq!(given.status(), 200, "{}", given.text());
    assert!(empty.join("orders").exists() && !empty.join("new").exists());
    let left: Value = given.json();
    assert_eq!(left.as_array().unwrap().len(), 1, "what it had: {left}");
    assert_eq!(ask("POST", &give, to("shop")).await.status(), 404);
    let one = format!("{aside}/{}", left[0]["id"].as_str().unwrap());
    let left: Value = ask("DELETE", &one, Value::Null).await.json();
    assert_eq!(left, serde_json::json!([]));
    let log = stores.audit().list(&Default::default()).await.unwrap();
    assert!(log.iter().any(|e| e.action == "volume.give"));

    // A server that keeps no volumes says so.
    stores.apps().create(NewApp::new("blog")).await.unwrap();
    let res = TestClient::new(app(ApiState::new(stores.clone())))
        .get("/v1/apps/blog/volumes")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 503);
}

#[tokio::test]
async fn an_application_is_backed_up_as_asked() {
    use hostrix_backup::{AppBackups, BackupKey, Backups, Destination, DirectoryTarget};
    use hostrix_database::stores::NewApp;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock = Arc::new(ManualClock::default());
    let stores = Stores::new(Arc::new(db), clock.clone());
    let storage = hostrix_storage::Storage::new(dir.path().join("volumes"), 1 << 20);
    let server = Backups::new(
        hostrix_snapshot::Snapshots::new(
            dir.path().join("snapshots"),
            storage.clone(),
            Arc::new(hostrix_snapshot::NoFreezer),
        ),
        Vec::new(),
        BackupKey::from_bytes([9; 32]),
        dir.path().join("work"),
        1,
        hostrix_events::EventBus::new(16, 16),
        clock,
    );
    let to = |name: &str| Destination {
        name: name.into(),
        target: Arc::new(DirectoryTarget::new(dir.path().join(name))),
    };
    let mut state = ApiState::new(stores.clone());
    state.backups = Some(AppBackups::new(
        &server,
        vec![to("near"), to("far")],
        stores.clone(),
    ));
    let mut tokens = Vec::new();
    state
        .auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    state
        .auth
        .create_user("vera@example.com", "Vera", Role::Viewer, PASSWORD)
        .await
        .unwrap();
    for email in ["max@example.com", "vera@example.com"] {
        let session = state
            .auth
            .sign_in(hostrix_auth::SignIn::new(email, PASSWORD))
            .await
            .unwrap();
        tokens.push(format!("Bearer {}", session.token.expose()));
    }
    let (max, vera) = (&tokens[0], &tokens[1]);
    let client = TestClient::new(app(state));
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let path = "/v1/apps/shop/backups";

    let shown: Value = client.get(path).header("authorization", vera).await.json();
    assert_eq!(shown["health"], "off");
    assert_eq!(shown["destinations"], json!(["near", "far"]));
    assert_eq!(shown["next_at"], Value::Null);
    // Who only looks changes nothing, and backs nothing up.
    let policy = json!({
        "enabled": true, "every_hours": 6, "keep_last": 4, "keep_daily": 7,
        "keep_weekly": 4, "keep_monthly": 12, "destinations": ["far"]
    });
    let put =
        |token: &str, policy: &Value| client.put(path).header("authorization", token).json(policy);
    let post = |token: &str| client.post(path).header("authorization", token);
    assert_eq!(put(vera, &policy).await.status(), 403);
    assert_eq!(post(vera).await.status(), 403);
    assert_eq!(post(max).await.status(), 409, "it has no volume");

    let volume = storage.ensure(shop, "data").unwrap();
    std::fs::write(volume.join("orders"), "order 1").unwrap();
    let res = put(max, &policy).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let set: Value = res.json();
    assert_eq!(set["policy"], policy);
    assert_eq!(set["health"], "waiting");
    for (field, value) in [
        ("every_hours", json!(0)),
        ("keep_last", json!(0)),
        ("keep_monthly", json!(121)),
        ("destinations", json!(["moon"])),
        ("surprise", json!(1)),
    ] {
        let mut wrong = policy.clone();
        wrong[field] = value;
        assert_eq!(put(max, &wrong).await.status(), 400, "{field}");
    }

    let res = post(max).await;
    assert_eq!(res.status(), 202, "{}", res.text());
    assert_eq!(res.json::<Value>()["running"], true);
    let made = loop {
        let now: Value = client.get(path).header("authorization", max).await.json();
        if now["running"] == false && now["health"] != "waiting" {
            break now;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    assert_eq!(made["health"], "fine", "{made}");
    assert_eq!(made["backups"][0]["destinations"], json!(["far"]));
    assert!(!dir.path().join("near").exists());
    let log = stores.audit().list(&Default::default()).await.unwrap();
    for action in ["app.backup_policy", "app.backup"] {
        assert_eq!(log.iter().filter(|e| e.action == action).count(), 1);
    }

    // Brought back: confirmed, by who may delete it, from its own.
    std::fs::write(volume.join("orders"), "order 2").unwrap();
    let from: Value = client
        .get("/v1/apps/shop/backups/restorable")
        .header("authorization", vera)
        .await
        .json();
    assert_eq!(from[0]["server"], false);
    let restore = |token: &str, asked: Value| {
        client
            .post("/v1/apps/shop/backups/restore")
            .header("authorization", token)
            .json(&asked)
    };
    let asked = json!({ "backup": from[0]["name"], "volume": "data", "confirm": "shop" });
    assert_eq!(restore(vera, asked.clone()).await.status(), 403);
    for (field, value) in [("confirm", json!("blog")), ("backup", json!("notes.txt"))] {
        let mut wrong = asked.clone();
        wrong[field] = value;
        assert_eq!(restore(max, wrong).await.status(), 400, "{field}");
    }
    let res = restore(max, asked).await;
    assert_eq!(res.status(), 202, "{}", res.text());
    let done = loop {
        let now: Value = client.get(path).header("authorization", max).await.json();
        if now["restores"][0].is_object() {
            break now;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    assert_eq!(done["restores"][0]["volumes"], json!(["data"]));
    assert_eq!(done["restores"][0]["error"], Value::Null);
    assert!(done["restores"][0]["before"].is_string());
    assert_eq!(
        std::fs::read_to_string(volume.join("orders")).unwrap(),
        "order 1"
    );
    let log = stores.audit().list(&Default::default()).await.unwrap();
    assert!(log.iter().any(|e| e.action == "app.restore"));

    // What would be lost, and what may be.
    let set = |token: &str, asked: Value| {
        client
            .put("/v1/apps/shop/recovery")
            .header("authorization", token)
            .json(&asked)
    };
    let goals = json!({ "rpo_hours": 4, "rto_minutes": 15 });
    assert_eq!(set(vera, goals.clone()).await.status(), 403);
    assert_eq!(set(max, json!({ "rpo_hours": -1 })).await.status(), 400);
    let res = set(max, goals).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let doc: Value = client.get(crate::openapi::PATH).await.json();
    let shop: Value = res.json();
    documented::conforms(&doc, "PUT", "/v1/apps/:id/recovery", 200, &shop);
    assert_eq!(
        (&shop["rpo"]["objective_hours"], &shop["rpo"]["met"]),
        (&json!(4), &json!(true))
    );
    assert_eq!(shop["last"]["server"], false);
    assert_eq!(
        (&shop["rto"]["by"], &shop["rto"]["met"]),
        (&json!("restore"), &json!(true)),
        "the restore above"
    );
    let everything = async |token: &str| -> Value {
        client
            .get("/v1/recovery?days=7")
            .header("authorization", token)
            .await
            .json()
    };
    let seen = everything(vera).await;
    documented::conforms(&doc, "GET", "/v1/recovery", 200, &seen);
    assert_eq!(
        (&seen["days"], &seen["apps"][0]["app"]),
        (&json!(7), &json!("shop"))
    );
    assert_eq!(
        seen["server"]["last"],
        Value::Null,
        "none of the server yet"
    );
    let wrong = client
        .get("/v1/apps/shop/recovery?days=0")
        .header("authorization", vera)
        .await;
    assert_eq!(wrong.status(), 400);
    let report = async |query: &str| {
        client
            .get(&format!("/v1/report{query}"))
            .header("authorization", max)
            .await
    };
    let told: Value = report("").await.json();
    documented::conforms(&doc, "GET", "/v1/report", 200, &told);
    assert_eq!(told["apps"][0]["recovery"]["rpo"]["objective_hours"], 4);
    let text = report("?format=markdown").await.text();
    assert!(
        text.contains("| (the server) | not measured | - |"),
        "{text}"
    );
    assert!(text.contains("| 4 h | 0 s | 15 min |"), "{text}");

    // Restored aside, to know that it can be.
    let check = |token: &str, asked: Value| {
        client
            .post("/v1/apps/shop/backups/check")
            .header("authorization", token)
            .json(&asked)
    };
    assert_eq!(check(vera, json!({})).await.status(), 403);
    assert_eq!(check(max, json!({ "backup": "x" })).await.status(), 404);
    let res = check(max, json!({})).await;
    assert_eq!(res.status(), 202, "{}", res.text());
    let done = loop {
        let now: Value = client.get(path).header("authorization", max).await.json();
        if now["checks"][0].is_object() {
            break now;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    assert_eq!(done["checks"][0]["outcome"], "passed", "{done}");
    assert_eq!(done["checks"][0]["files"], 1);

    // A server without a destination says so.
    let res = TestClient::new(app(ApiState::new(stores)))
        .get(path)
        .header("authorization", max)
        .await;
    assert_eq!(res.status(), 503);
}

/// A service of logs in memory: it takes what `opened` opens.
#[derive(Debug, Default)]
struct LogService {
    apps: std::sync::Mutex<std::collections::HashMap<hostrix_core::id::AppId, String>>,
    got: std::sync::Mutex<Vec<(String, bool)>>,
}

#[async_trait::async_trait]
impl hostrix_logs::elsewhere::Sender for LogService {
    async fn send(
        &self,
        place: &hostrix_logs::elsewhere::Place,
        outside: bool,
        _: Vec<u8>,
    ) -> Result<(), hostrix_logs::elsewhere::Refused> {
        if place.headers.get("x-key").map(String::as_str) != Some("opened") {
            let why = "it answers 401".to_owned();
            return Err(hostrix_logs::elsewhere::Refused::Later(why));
        }
        self.got.lock().unwrap().push((place.url.clone(), outside));
        Ok(())
    }
}

#[async_trait::async_trait]
impl hostrix_logs::elsewhere::Named for LogService {
    async fn names(
        &self,
    ) -> HostrixResult<std::collections::HashMap<hostrix_core::id::AppId, String>> {
        Ok(self.apps.lock().unwrap().clone())
    }
}

#[tokio::test]
async fn logs_go_elsewhere_for_who_may_send_them() {
    use hostrix_database::stores::NewApp;

    let (dir, mut state, tokens) = state_with_every_role().await;
    let stores = state.stores.clone();
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap();
    let service = Arc::new(LogService::default());
    let logs = hostrix_logs::LogStore::new(dir.path().join("logs"));
    let keys = dir.path().join("keys");
    let elsewhere = hostrix_logs::elsewhere::Elsewhere::open(
        logs.clone(),
        &keys,
        service.clone(),
        service.clone(),
    );
    let elsewhere = Arc::new(elsewhere.unwrap());
    state.elsewhere = Some(Arc::clone(&elsewhere));
    let client = TestClient::new(app(state));
    let of = |role: Role| {
        let (_, token) = tokens.iter().find(|(one, _)| *one == role).unwrap();
        token.clone()
    };
    let (viewer, admin) = (of(Role::Viewer), of(Role::Admin));
    let own = "/v1/apps/shop/logs/destination";
    let all = "/v1/server/logs";
    let put = |path: &'static str, who: &str, address: &str, key: &str| {
        let body = serde_json::json!({ "address": address, "headers": { "X-Key": key } });
        client.put(path).header("authorization", who).json(&body)
    };
    let address = "https://otlp.example.com/in?team=7";
    assert_eq!(put(own, &viewer, address, "opened").await.status(), 403);
    assert_eq!(put(all, &viewer, address, "opened").await.status(), 403);
    let refused = put(own, &admin, address, "wrong").await;
    assert_eq!(refused.status(), 400);
    assert!(refused.text().contains("401"));
    // An application reaches no network but the Internet.
    let near = "http://127.0.0.1:4318";
    assert_eq!(put(own, &admin, near, "opened").await.status(), 400);

    assert_eq!(put(own, &admin, address, "opened").await.status(), 200);
    assert_eq!(put(all, &admin, near, "opened").await.status(), 200);
    let kept = service.got.lock().unwrap().clone();
    let at = |url: &str, outside| (url.to_owned(), outside);
    let own_url = "https://otlp.example.com/in/v1/logs?team=7";
    assert_eq!(
        kept,
        [
            at(own_url, true),
            at("http://127.0.0.1:4318/v1/logs", false)
        ]
    );

    // Who reads the logs knows where they go, not what opens it.
    (service.apps.lock().unwrap()).insert(shop.id, shop.name.clone());
    logs.append(shop.id, None, &["ready".to_owned()]).unwrap();
    assert_eq!(elsewhere.pass().await.unwrap(), 2);
    let seen = client.get(own).header("authorization", &viewer).await;
    assert!(!seen.text().contains("opened") && !seen.text().contains("team"));
    let seen: Value = seen.json();
    assert_eq!(seen["to"]["address"], "https://otlp.example.com/in/v1/logs");
    assert_eq!(seen["to"]["headers"], serde_json::json!(["x-key"]));
    assert_eq!(
        (&seen["to"]["sent"], &seen["all_to"]),
        (&1.into(), &"127.0.0.1".into())
    );
    let of_all = client.get(all).header("authorization", &viewer).await;
    assert_eq!(of_all.status(), 403);

    for (path, status) in [(own, 200), (own, 404), (all, 200), (all, 404)] {
        let gone = client.delete(path).header("authorization", &admin).await;
        assert_eq!(gone.status(), status, "{path}");
    }
    let trail = stores.audit().list(&Default::default()).await.unwrap();
    let trail = format!("{trail:?}");
    assert!(!trail.contains("opened") && !trail.contains("team=7"));
    for action in ["logs.destination\"", "logs.destination.remove"] {
        assert_eq!(trail.matches(action).count(), 2, "{action}");
    }
}

#[tokio::test]
async fn logs_are_searched_and_followed() {
    use hostrix_database::stores::NewApp;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let logs = hostrix_logs::LogStore::new(dir.path().join("logs"));
    let mut state = ApiState::new(stores.clone());
    state.logs = Some(logs.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let client = TestClient::new(app(state));
    let app_id = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let instance = hostrix_core::id::InstanceId::new();
    let lines: Vec<String> = ["GET / 200", "GET /pay 500 timeout", "ready"]
        .iter()
        .map(|l| (*l).to_owned())
        .collect();
    logs.append(app_id, Some(instance), &lines).unwrap();

    let get = |path: String| client.get(&path).header("authorization", &token);
    let found: Value = get("/v1/apps/shop/logs?q=TIMEOUT".into()).await.json();
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["seq"], 2);
    assert_eq!(found[0]["instance"], instance.to_string());
    let last: Value = get("/v1/apps/shop/logs?limit=1".into()).await.json();
    assert_eq!(last[0]["line"], "ready");
    let by_instance: Value = get(format!("/v1/apps/shop/logs?instance={instance}"))
        .await
        .json();
    assert_eq!(by_instance.as_array().unwrap().len(), 3);
    for bad in ["since=yesterday", "limit=many", "instance=x"] {
        assert_eq!(
            get(format!("/v1/apps/shop/logs?{bad}")).await.status(),
            400,
            "{bad}"
        );
    }

    // Followed: what is there, then what comes.
    let now: Value = get("/v1/apps/shop/logs/follow?after=1&wait=1".into())
        .await
        .json();
    assert_eq!(now.as_array().unwrap().len(), 2);
    let writer = logs.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        writer
            .append(app_id, None, &["deployed v2".to_owned()])
            .unwrap();
    });
    let next: Value = get("/v1/apps/shop/logs/follow?after=3&wait=5".into())
        .await
        .json();
    assert_eq!(next[0]["line"], "deployed v2");
    assert_eq!(next[0]["instance"], Value::Null);
    let none: Value = get("/v1/apps/shop/logs/follow?after=4&wait=0".into())
        .await
        .json();
    assert!(none.as_array().unwrap().is_empty());

    let res = TestClient::new(app(ApiState::new(stores.clone())))
        .get("/v1/apps/shop/logs")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 503);
}

#[tokio::test]
async fn metrics_of_the_server_and_of_an_application() {
    use hostrix_database::stores::NewApp;

    struct Steady;
    impl hostrix_metrics::Probe for Steady {
        fn host(&mut self, _data: &std::path::Path) -> hostrix_metrics::HostSample {
            hostrix_metrics::HostSample {
                at: chrono::Utc::now(),
                cpu_percent: 12.5,
                load: [0.1, 0.2, 0.3],
                memory_used: 1,
                memory_total: 2,
                swap_used: 0,
                swap_total: 0,
                disk_used: 3,
                disk_total: 4,
                net_rx_per_sec: 5,
                net_tx_per_sec: 6,
            }
        }
        fn processes(
            &mut self,
            _pids: &[u32],
        ) -> std::collections::HashMap<u32, hostrix_metrics::ProcessUse> {
            std::collections::HashMap::new()
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let instances = hostrix_runtime::Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        hostrix_events::EventBus::new(16, 16),
        Arc::new(ManualClock::default()),
    );
    let metrics = Arc::new(hostrix_metrics::Metrics::new(
        Box::new(Steady),
        instances,
        None,
        None,
        dir.path(),
    ));
    metrics.sample().await;
    let mut state = ApiState::new(stores.clone());
    state.metrics = Some(Arc::clone(&metrics));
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
    let token = format!("Bearer {}", session.token.expose());
    let client = TestClient::new(app(state));
    stores.apps().create(NewApp::new("shop")).await.unwrap();

    let get = |path: &str| client.get(path).header("authorization", &token);
    let host: Value = get("/v1/metrics?window=15m").await.json();
    assert_eq!(host["latest"]["cpu_percent"], 12.5);
    assert_eq!(host["points"].as_array().unwrap().len(), 1);
    let shop: Value = get("/v1/apps/shop/metrics?window=24h").await.json();
    assert_eq!(shop["latest"], Value::Null, "nothing runs");
    for bad in ["1d", "0h", "h", "abc"] {
        assert_eq!(
            get(&format!("/v1/metrics?window={bad}")).await.status(),
            400,
            "{bad}"
        );
    }
    // Nothing listens to the proxy here: its requests are not counted.
    assert_eq!(get("/v1/apps/shop/traffic").await.status(), 503);
    assert_eq!(client.get("/v1/metrics").await.status(), 401);
    let res = TestClient::new(app(ApiState::new(stores.clone())))
        .get("/v1/metrics")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 503);
}

/// A probe that measures nothing: what is kept comes from the database.
struct Quiet;
impl hostrix_metrics::Probe for Quiet {
    fn host(&mut self, _data: &std::path::Path) -> hostrix_metrics::HostSample {
        hostrix_metrics::HostSample {
            at: chrono::Utc::now(),
            cpu_percent: 0.0,
            load: [0.0; 3],
            memory_used: 0,
            memory_total: 0,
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
        _pids: &[u32],
    ) -> std::collections::HashMap<u32, hostrix_metrics::ProcessUse> {
        std::collections::HashMap::new()
    }
}

#[tokio::test]
async fn the_requests_the_proxy_counted_for_an_application() {
    use hostrix_contracts::ports::Proxy as _;
    use hostrix_database::stores::NewApp;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// An instance: answers 500 on `/broken`, 200 elsewhere.
    async fn instance() -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut asked = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !asked.ends_with(b"\r\n\r\n") {
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        asked.extend_from_slice(&buf[..n]);
                    }
                    let status = if asked.starts_with(b"GET /broken ") {
                        "500 Internal Server Error"
                    } else {
                        "200 OK"
                    };
                    let _ = stream
                        .write_all(
                            format!(
                                "HTTP/1.1 {status}\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
                            )
                            .as_bytes(),
                        )
                        .await;
                });
            }
        });
        addr
    }

    /// Asks the proxy at `addr` for `path` of `host`: the status answered.
    async fn ask(addr: std::net::SocketAddr, host: &str, path: &str) -> u16 {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(
                format!("GET {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
            .split_whitespace()
            .nth(1)
            .and_then(|status| status.parse().ok())
            .unwrap()
    }

    let (dir, mut state, roles) = state_with_every_role().await;
    let stores = state.stores.clone();
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap();
    stores.apps().create(NewApp::new("quiet")).await.unwrap();

    // The real proxy, in front of one instance.
    let proxy = hostrix_proxy::HttpProxy::new();
    let listener = hostrix_proxy::listen("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let served = tokio::spawn(proxy.clone().serve(
        listener,
        stopped,
        std::time::Duration::from_secs(2),
    ));
    proxy
        .set_route(hostrix_contracts::model::Route {
            domain: "shop.example.com".into(),
            app: shop.id,
            upstreams: vec![instance().await.to_string()],
            force_https: false,
            weights: Vec::new(),
            paths: Vec::new(),
            balance: Default::default(),
            sticky: false,
            edge: Default::default(),
            access: Default::default(),
            unlisted: false,
            closed: None,
            forward: None,
        })
        .await
        .unwrap();

    let instances = hostrix_runtime::Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        hostrix_events::EventBus::new(16, 16),
        Arc::new(ManualClock::default()),
    );
    let metrics = Arc::new(
        hostrix_metrics::Metrics::new(Box::new(Quiet), instances, None, None, dir.path())
            .with_proxy(Arc::new(proxy.clone())),
    );
    metrics.sample().await;
    state.metrics = Some(Arc::clone(&metrics));
    let client = TestClient::new(app(state));
    let doc: Value = client.get(openapi::PATH).await.json();
    // A viewer: the least that may see the metrics.
    let viewer = &roles[0].1;
    let traffic = |name: &str, window: &str| {
        client
            .get(&format!("/v1/apps/{name}/traffic{window}"))
            .header("authorization", viewer)
    };

    // Nothing asked yet.
    let res = traffic("shop", "").await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json();
    documented::conforms(&doc, "GET", "/v1/apps/:id/traffic", 200, &body);
    assert_eq!(
        body,
        serde_json::json!({ "latest": null, "window": null, "points": [] })
    );

    // Three answered, one of them 500 by the instance.
    for (path, status) in [("/", 200), ("/cart", 200), ("/broken", 500)] {
        assert_eq!(ask(addr, "shop.example.com", path).await, status);
    }
    metrics.sample().await;
    let body: Value = traffic("shop", "?window=15m").await.json();
    documented::conforms(&doc, "GET", "/v1/apps/:id/traffic", 200, &body);
    let latest = &body["latest"];
    assert_eq!(latest["requests"], 3);
    assert_eq!(latest["by_class"], serde_json::json!([0, 2, 0, 0, 1]));
    assert_eq!(
        (&latest["errors"], &latest["unanswered"]),
        (&1.into(), &0.into())
    );
    let availability = latest["availability_percent"].as_f64().unwrap();
    assert!((availability - 200.0 / 3.0).abs() < 1e-9, "{availability}");
    assert!(latest["requests_per_sec"].as_f64().unwrap() > 0.0);
    assert!(latest["p95_ms"].as_u64().unwrap() <= 1000, "{latest}");
    assert_eq!(body["window"]["requests"], 3);
    assert_eq!(body["points"].as_array().unwrap().len(), 1);
    // An application nobody asked for has nothing.
    assert_eq!(
        traffic("quiet", "").await.json::<Value>()["latest"],
        Value::Null
    );

    // Who may not see the metrics learns nothing, not even what exists.
    assert_eq!(traffic("shop", "?window=1d").await.status(), 400);
    assert_eq!(traffic("nothing", "").await.status(), 404);
    assert_eq!(client.get("/v1/apps/shop/traffic").await.status(), 401);
    for (role, token) in &roles {
        let may = hostrix_permissions::allows(*role, Permission::ViewMetrics);
        for name in ["shop", "nothing"] {
            let status = client
                .get(&format!("/v1/apps/{name}/traffic"))
                .header("authorization", token)
                .await
                .status();
            assert_eq!(status == 403, !may, "{role:?} {name}: {status}");
        }
    }

    // What it used over the days: nothing is kept here.
    assert_eq!(traffic("shop", "").await.status(), 200);
    let res = client
        .get("/v1/apps/shop/usage")
        .header("authorization", viewer)
        .await;
    assert_eq!(res.status(), 503);

    stop.send_replace(true);
    served.await.unwrap();
}

#[tokio::test]
async fn what_an_application_used_over_the_days() {
    use hostrix_database::models::AppUsage;
    use hostrix_database::stores::NewApp;

    let (dir, mut state, roles) = state_with_every_role().await;
    let stores = state.stores.clone();
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    stores.apps().create(NewApp::new("quiet")).await.unwrap();
    let instances = hostrix_runtime::Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        hostrix_events::EventBus::new(16, 16),
        Arc::new(ManualClock::default()),
    );
    state.metrics = Some(Arc::new(
        hostrix_metrics::Metrics::new(Box::new(Quiet), instances, None, None, dir.path())
            .with_history(stores.clone(), 30),
    ));
    let client = TestClient::new(app(state));
    let doc: Value = client.get(openapi::PATH).await.json();
    let viewer = &roles[0].1;
    let used = |name: &str, query: &str| {
        client
            .get(&format!("/v1/apps/{name}/usage{query}"))
            .header("authorization", viewer)
    };

    // What was kept: this hour, the one before, and one three days ago.
    let this_hour = hostrix_metrics::usage::hour_of(chrono::Utc::now());
    let kept = |hours_ago: i64, samples: i64, cpu_milli: i64, requests: i64| AppUsage {
        samples,
        instances_sum: samples,
        instances_max: 1,
        cpu_milli_sum: samples * cpu_milli,
        cpu_milli_max: cpu_milli * 2,
        memory_sum: samples * 1000,
        memory_max: 1500,
        disk_bytes: 4096,
        net_rx_bytes: 10,
        net_tx_bytes: 20,
        requests,
        errors: requests / 4,
        unanswered: 0,
        latency: format!("{requests}"),
        ..AppUsage::nothing(shop, this_hour - chrono::Duration::hours(hours_ago))
    };
    for hour in [
        kept(0, 10, 20_000, 40),
        kept(1, 30, 60_000, 0),
        kept(72, 20, 10_000, 8),
    ] {
        stores.usage().add(&hour).await.unwrap();
    }

    // A week by default, by the day: only the days something was kept of.
    let res = used("shop", "").await;
    assert_eq!(res.status(), 200);
    let week: Value = res.json();
    documented::conforms(&doc, "GET", "/v1/apps/:id/usage", 200, &week);
    assert_eq!(week["by"], "day");
    let total = &week["total"];
    assert_eq!(
        (&total["hours"], &total["samples"]),
        (&3.into(), &60.into())
    );
    // 10 at 20 %, 30 at 60 %, 20 at 10 %: 2200 over 60 measures.
    assert!((total["cpu_percent_avg"].as_f64().unwrap() - 2200.0 / 60.0).abs() < 1e-9);
    assert_eq!(total["cpu_percent_max"], 120.0);
    assert_eq!(
        (&total["memory_bytes_avg"], &total["memory_bytes_max"]),
        (&1000.into(), &1500.into())
    );
    assert_eq!(
        (&total["net_rx_bytes"], &total["net_tx_bytes"]),
        (&30.into(), &60.into())
    );
    assert_eq!(
        (&total["requests"], &total["errors"]),
        (&48.into(), &12.into())
    );
    assert_eq!(total["availability_percent"], 75.0);
    assert_eq!(total["p95_ms"], 5);
    let days = week["points"].as_array().unwrap();
    assert!((2..=3).contains(&days.len()), "{days:?}");
    assert_eq!(days[0]["samples"], 20, "the oldest first");

    // Two days, by the hour by default: the old one is out.
    let recent: Value = used("shop", "?days=2").await.json();
    documented::conforms(&doc, "GET", "/v1/apps/:id/usage", 200, &recent);
    assert_eq!(recent["by"], "hour");
    let hours = recent["points"].as_array().unwrap();
    assert_eq!(hours.len(), 2);
    assert_eq!(
        (&hours[0]["samples"], &hours[1]["samples"]),
        (&30.into(), &10.into())
    );
    assert_eq!(
        hours[0]["availability_percent"],
        Value::Null,
        "no request that hour"
    );
    assert_eq!(recent["total"]["samples"], 40);
    // The same by the day, when asked.
    let by_day: Value = used("shop", "?days=2&by=day").await.json();
    assert_eq!(by_day["by"], "day");
    assert_eq!(by_day["total"]["samples"], 40);

    // An application nothing was kept of.
    let nothing: Value = used("quiet", "").await.json();
    documented::conforms(&doc, "GET", "/v1/apps/:id/usage", 200, &nothing);
    assert_eq!(
        (&nothing["total"], &nothing["points"]),
        (&Value::Null, &serde_json::json!([]))
    );

    for wrong in ["?days=0", "?days=731", "?days=week", "?by=week"] {
        assert_eq!(used("shop", wrong).await.status(), 400, "{wrong}");
    }
    assert_eq!(used("nowhere", "").await.status(), 404);
    assert_eq!(client.get("/v1/apps/shop/usage").await.status(), 401);
    for (role, token) in &roles {
        let may = hostrix_permissions::allows(*role, Permission::ViewMetrics);
        for name in ["shop", "nowhere"] {
            let status = client
                .get(&format!("/v1/apps/{name}/usage"))
                .header("authorization", token)
                .await
                .status();
            assert_eq!(status == 403, !may, "{role:?} {name}: {status}");
        }
    }
}

#[tokio::test]
async fn the_state_of_the_server_in_one_report() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock = Arc::new(ManualClock::default());
    let stores = Stores::new(Arc::new(db), clock.clone());
    let bus = hostrix_events::EventBus::new(16, 16);
    let instances = hostrix_runtime::Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        bus.clone(),
        clock.clone(),
    );
    let mut state = ApiState::new(stores.clone());
    state.monitor = Some(Arc::new(hostrix_monitor::Monitor::new(
        stores.clone(),
        instances,
        bus,
        clock,
    )));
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
    let token = format!("Bearer {}", session.token.expose());
    let ana = signed_as(&state, "ana@example.com", Role::Guest).await;
    let client = TestClient::new(app(state));
    // Someone with a role on one application is shown that application,
    // not the server: nothing here, and nothing wrong.
    let hers = || client.get("/v1/status").header("authorization", &ana.1);
    assert_eq!(hers().await.status(), 403);
    let shop = stores
        .apps()
        .create(hostrix_database::stores::NewApp::new("shop"))
        .await
        .unwrap();
    stores
        .grants()
        .give(ana.0, Role::Viewer, shop.id, None, None)
        .await
        .unwrap();
    let report: Value = hers().await.json();
    assert_eq!(report["level"], "ok");
    assert_eq!(report["checks"], serde_json::json!([]));
    let report: Value = client
        .get("/v1/status")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(report["level"], "warning");
    assert_eq!(report["checks"][0]["subject"], "backups");
    assert_eq!(
        report["checks"][0]["message"],
        "no backup destination is configured"
    );
    assert_eq!(client.get("/v1/status").await.status(), 401);
    let res = TestClient::new(app(ApiState::new(stores.clone())))
        .get("/v1/status")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 503);
}

#[tokio::test]
async fn alerts_are_listed_and_tested() {
    #[derive(Debug)]
    struct Quiet;
    #[async_trait::async_trait]
    impl hostrix_alerts::Channel for Quiet {
        fn name(&self) -> &str {
            "ops"
        }
        async fn send(&self, _n: &hostrix_alerts::Notification) -> HostrixResult<()> {
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let mut state = ApiState::new(stores.clone());
    state.alerts = Some(Arc::new(
        hostrix_alerts::Alerter::new(
            "vps-1",
            vec![Arc::new(Quiet)],
            vec![],
            std::time::Duration::ZERO,
        )
        .unwrap(),
    ));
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
    let token = format!("Bearer {}", session.token.expose());
    let client = TestClient::new(app(state));
    let tested: Value = client
        .post("/v1/alerts/test")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(tested[0]["channel"], "ops");
    assert_eq!(tested[0]["error"], Value::Null);
    assert_eq!(tested[0]["notification"]["server"], "vps-1");
    let log = stores.audit().list(&Default::default()).await.unwrap();
    assert_eq!(log[0].action, "alerts.test");
    assert_eq!(log[0].details, r#"{"failed":0,"sent":1}"#);
    let listed: Value = client
        .get("/v1/alerts")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(listed["channels"][0], "ops");
    assert_eq!(listed["deliveries"].as_array().unwrap().len(), 1);
    let res = TestClient::new(app(ApiState::new(stores.clone())))
        .get("/v1/alerts")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 503);
}

#[tokio::test]
async fn the_dashboard_is_served_beside_the_api() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let files = dir.path().join("dashboard");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("index.html"), "<canvas id=\"hostrix\"></canvas>").unwrap();
    std::fs::write(files.join("hostrix_dashboard_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
    std::fs::write(files.join("hostrix_dashboard.js"), "export default 1;").unwrap();
    let worker = include_str!("../../hostrix-dashboard/web/sw.js");
    std::fs::write(files.join("sw.js"), worker).unwrap();
    std::fs::write(dir.path().join("secret.txt"), "no").unwrap();
    let mut state = ApiState::new(stores.clone());
    state.dashboard_dir = Some(files);
    let client = TestClient::new(app(state));

    let page = client.get("/").await;
    assert_eq!(page.status(), 200);
    assert!(page.text().contains("hostrix"));
    assert!(
        page.header("content-type")
            .unwrap()
            .starts_with("text/html")
    );
    assert_eq!(page.header("cache-control"), Some("no-cache"));
    let csp = page.header("content-security-policy").unwrap();
    assert!(
        csp.contains("'wasm-unsafe-eval'") && csp.contains("frame-ancestors 'none'"),
        "{csp}"
    );
    let wasm = client.get("/hostrix_dashboard_bg.wasm").await;
    assert_eq!(wasm.header("content-type"), Some("application/wasm"));
    assert_eq!(wasm.header("cache-control"), Some("no-cache"));
    assert!(
        wasm.header("etag").is_some(),
        "sent again only when changed"
    );
    assert!(
        client
            .get("/hostrix_dashboard.js")
            .await
            .header("content-type")
            .unwrap()
            .contains("javascript")
    );

    // What keeps the dashboard installed: a script of this origin, asked
    // again each time, which leaves every path of the API alone.
    let kept = client.get("/sw.js").await;
    assert!(kept.header("content-type").unwrap().contains("javascript"));
    assert_eq!(kept.header("cache-control"), Some("no-cache"));
    assert!(csp.contains("default-src 'self'"), "{csp}");
    for path in ["/health", "/v1", "/v1/", "/api", "/api/"] {
        assert!(crate::dashboard::of_the_api(path), "{path}");
        assert!(
            worker.contains(&format!("\"{path}\"")),
            "{path} is not left alone"
        );
    }

    // The API stays the API, with its own policy.
    let info = client.get("/v1/info").await;
    assert!(
        info.header("content-type")
            .unwrap()
            .starts_with("application/json")
    );
    assert!(
        info.header("content-security-policy")
            .unwrap()
            .contains("default-src 'none'")
    );
    assert_eq!(client.get("/v1/nothing").await.status(), 404);
    assert_eq!(client.get("/missing.js").await.status(), 404);
    for outside in ["/../secret.txt", "/%2e%2e/secret.txt"] {
        let res = client.get(outside).await;
        assert!(
            matches!(res.status().as_u16(), 400 | 404),
            "{outside}: {}",
            res.status()
        );
        assert_ne!(res.text(), "no", "{outside}: the file outside was served");
    }

    // No folder: no dashboard.
    let bare = TestClient::new(app(ApiState::new(stores.clone())));
    assert_eq!(bare.get("/").await.status(), 404);
}

#[tokio::test]
async fn the_deployments_of_an_application_are_listed() {
    use hostrix_database::models::{RunStatus, Trigger};
    use hostrix_database::stores::NewApp;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock = Arc::new(ManualClock::default());
    let stores = Stores::new(Arc::new(db), clock.clone());
    let state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let client = TestClient::new(app(state));
    let app_id = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let environment = stores.environments().production(app_id).await.unwrap();
    for n in 1..=3 {
        clock.advance(std::time::Duration::from_secs(60));
        let d = stores
            .deployments()
            .create(
                environment.id,
                &n.to_string().repeat(40),
                Trigger::Push,
                None,
            )
            .await
            .unwrap();
        stores.deployments().step(d.id, 7).await.unwrap();
        if n < 3 {
            stores
                .deployments()
                .finish(d.id, RunStatus::Failed, None, Some("the tests failed"))
                .await
                .unwrap();
        }
    }
    let listed: Value = client
        .get("/v1/apps/shop/deployments?limit=2")
        .header("authorization", &token)
        .await
        .json();
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0]["commit"], "3".repeat(40));
    assert_eq!(listed[0]["status"], "running");
    assert_eq!(listed[0]["step"], 7);
    assert_eq!(listed[1]["status"], "failed");
    assert_eq!(listed[1]["error"], "the tests failed");
    assert_eq!(listed[1]["trigger"], "push");
}

mod versions_side_by_side {
    use super::*;

    /// The same route, under `/api/v2/`.
    fn in_v2(spec: &RouteSpec) -> RouteSpec {
        let path = crate::versions::v2_path(spec.path).unwrap();
        RouteSpec {
            path: Box::leak(path.into_boxed_str()),
            ..*spec
        }
    }

    #[tokio::test]
    async fn every_route_answers_the_same_in_v1_and_v2() {
        let (_dir, client, sessions) = client_with_every_role().await;
        let (_, owner) = &sessions[3];
        let (_, viewer) = sessions.first().unwrap();
        // Signing out would end the sessions the rest of the test uses.
        for spec in ROUTES
            .iter()
            .filter(|r| r.path.starts_with("/v1/") && r.path != "/v1/auth/sign-out")
        {
            let v2 = in_v2(spec);
            // Who may call it, the same.
            assert_eq!(
                call(&client, spec, None).await,
                call(&client, &v2, None).await,
                "anonymous {spec:?}"
            );
            assert_eq!(
                call(&client, spec, Some(viewer)).await,
                call(&client, &v2, Some(viewer)).await,
                "viewer {spec:?}"
            );
            // What it reads, the same (writing twice would not compare).
            if spec.method == "GET" && !spec.path.contains(":id") {
                let one = client.get(spec.path).header("authorization", owner).await;
                let two = client.get(v2.path).header("authorization", owner).await;
                assert_eq!(one.status(), two.status(), "{spec:?}");
                assert_eq!(one.headers()[crate::VERSION_HEADER], "v1", "{spec:?}");
                assert_eq!(two.headers()[crate::VERSION_HEADER], "v2", "{spec:?}");
                if spec.path != "/v1/info"
                    && spec.path != "/v1/openapi.json"
                    && !spec.path.contains("/follow")
                    && one
                        .headers()
                        .get("content-type")
                        .is_some_and(|t| t.to_str().unwrap_or("").contains("json"))
                {
                    let (mut one, mut two) = (one.json::<Value>(), two.json::<Value>());
                    // An error names the path it was asked at.
                    if let (Some(a), Some(b)) = (
                        one.as_object_mut().and_then(|o| o.remove("instance")),
                        two.as_object_mut().and_then(|o| o.remove("instance")),
                    ) {
                        assert_eq!((a.as_str(), b.as_str()), (Some(spec.path), Some(v2.path)));
                    }
                    assert_eq!(one, two, "{spec:?}");
                }
            }
        }
    }

    #[tokio::test]
    async fn what_one_version_writes_the_other_reads() {
        let (_dir, client) = client_with_owner().await;
        let bearer = format!("Bearer {}", sign_in(&client).await);
        let made = client
            .post("/api/v2/apps")
            .header("authorization", &bearer)
            .json(
                &serde_json::json!({ "name": "shop", "repository": "acme/shop", "branch": "main" }),
            )
            .await;
        assert_eq!(made.status(), 201, "{}", made.text());
        assert_eq!(made.headers()[crate::VERSION_HEADER], "v2");
        let id = made.json::<Value>()["id"].as_str().unwrap().to_owned();
        let read = client
            .get(&format!("/v1/apps/{id}"))
            .header("authorization", &bearer)
            .await;
        assert_eq!(read.status(), 200);
        assert_eq!(read.json::<Value>()["name"], "shop");
        // A query string goes along.
        let listed = client
            .get("/api/v2/apps?limit=10")
            .header("authorization", &bearer)
            .await;
        assert_eq!(listed.status(), 200);
        assert!(listed.text().contains("shop"));
    }

    #[tokio::test]
    async fn other_versions_are_refused_clearly() {
        let (_dir, client) = client_with_owner().await;
        for path in ["/api/v3/apps", "/v3/apps"] {
            let res = client.get(path).await;
            assert_eq!(res.status(), 404, "{path}");
            let body: Value = res.json();
            assert_eq!(body["code"], "unsupported_version", "{path}");
            assert_eq!(body["supported"], serde_json::json!(["v1", "v2"]));
        }
        let res = client.get("/api/v2/nothing-here").await;
        assert_eq!(res.status(), 404);
        assert_eq!(res.json::<Value>()["code"], "not_found");
    }

    #[tokio::test]
    async fn the_document_of_v2_has_the_same_operations_under_api_v2() {
        let (_dir, client) = client_with_owner().await;
        let v1: Value = client.get(crate::openapi::PATH).await.json();
        let res = client.get(crate::openapi::PATH_V2).await;
        assert_eq!(res.status(), 200);
        assert_eq!(res.headers()[crate::VERSION_HEADER], "v2");
        let v2: Value = res.json();
        assert_eq!(v2["info"]["version"], "v2");
        let ones = v1["paths"].as_object().unwrap();
        let twos = v2["paths"].as_object().unwrap();
        assert_eq!(ones.len(), twos.len());
        for (path, item) in ones {
            let other = crate::versions::v2_path(path).unwrap_or_else(|| path.clone());
            assert_eq!(&twos[&other], item, "{path}");
        }
        assert!(twos.contains_key("/api/v2/apps"));
        assert!(twos.contains_key("/health"));
    }
}

#[tokio::test]
async fn needs_are_shown_then_accepted_modified_refused_and_forgotten() {
    use hostrix_database::stores::NewApp;
    use hostrix_manifest::proposal::{Area, Proposal, Proposed};

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let client = TestClient::new(app(state));
    let app_id = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let decide = |key: &str, body: Value| {
        client
            .put(&format!("/v1/apps/shop/needs/{key}"))
            .header("authorization", &token)
            .json(&body)
    };

    // Before a deployment: nothing proposed, nothing to decide.
    let res = client
        .get("/v1/apps/shop/needs")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let shown: Value = res.json();
    assert_eq!(shown["commit"], Value::Null);
    assert_eq!(shown["items"], serde_json::json!([]));
    let res = decide("env.A", serde_json::json!({ "choice": "accepted" })).await;
    assert_eq!(res.status(), 404);

    // But where it is in its repository.
    let folder = |folder: &str| serde_json::json!({ "choice": "modified", "value": folder });
    let res = decide("app.root", folder("../elsewhere")).await;
    assert_eq!(res.status(), 400, "{}", res.text());
    let res = decide("app.root", folder("apps/web")).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let shown: Value = client
        .get("/v1/apps/shop/needs")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(shown["items"][0]["area"], "folder");
    assert_eq!(shown["items"][0]["decision"]["value"], "apps/web");
    let res = client
        .delete("/v1/apps/shop/needs/app.root")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 204);

    // A deployment proposed these.
    let item = |key: &str, area, value: &str, required| Proposed {
        key: key.into(),
        area,
        value: value.into(),
        required,
        reason: "read in server.js".into(),
        own: false,
        choices: Vec::new(),
    };
    let proposal = Proposal {
        apart: false,
        items: vec![
            item("env.LOG_LEVEL", Area::Env, "info", false),
            item("env.API_TOKEN", Area::Secret, "", true),
            item("storage.data", Area::Storage, "/app/data", false),
            item("resources.memory_mib", Area::Memory, "256", false),
        ],
    };
    stores
        .needs()
        .propose(
            app_id,
            &"a".repeat(40),
            &serde_json::to_string(&proposal).unwrap(),
        )
        .await
        .unwrap();

    let res = decide(
        "env.LOG_LEVEL",
        serde_json::json!({ "choice": "modified", "value": "debug" }),
    )
    .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let decided: Value = res.json();
    assert_eq!(decided["key"], "env.LOG_LEVEL");
    assert_eq!(decided["area"], "env");
    assert_eq!(decided["decision"]["choice"], "modified");
    assert_eq!(decided["decision"]["value"], "debug");
    assert_eq!(
        decide("env.API_TOKEN", serde_json::json!({ "choice": "accepted" }))
            .await
            .status(),
        200
    );
    assert_eq!(
        decide("storage.data", serde_json::json!({ "choice": "refused" }))
            .await
            .status(),
        200
    );
    // What does not fit is refused, and says why.
    for (key, body, status) in [
        (
            "env.API_TOKEN",
            serde_json::json!({ "choice": "modified", "value": "x" }),
            400,
        ),
        (
            "resources.memory_mib",
            serde_json::json!({ "choice": "modified", "value": "lots" }),
            400,
        ),
        (
            "resources.memory_mib",
            serde_json::json!({ "choice": "modified" }),
            400,
        ),
        (
            "resources.memory_mib",
            serde_json::json!({ "choice": "maybe" }),
            400,
        ),
        (
            "resources.memory_mib",
            serde_json::json!({ "choice": "accepted", "extra": 1 }),
            400,
        ),
        (
            "env.UNKNOWN",
            serde_json::json!({ "choice": "accepted" }),
            404,
        ),
    ] {
        let res = decide(key, body.clone()).await;
        assert_eq!(res.status(), status, "{key} {body}: {}", res.text());
    }

    let shown: Value = client
        .get("/v1/apps/shop/needs")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(shown["commit"], "a".repeat(40));
    let choices: Vec<Value> = shown["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["decision"]["choice"].clone())
        .collect();
    assert_eq!(
        choices,
        [
            Value::from("modified"),
            Value::from("accepted"),
            Value::from("refused"),
            Value::Null
        ]
    );
    assert_eq!(shown["items"][1]["required"], true);
    assert_eq!(shown["items"][1]["reason"], "read in server.js");

    // Forgotten: proposed again.
    let forget = |key: &str| {
        client
            .delete(&format!("/v1/apps/shop/needs/{key}"))
            .header("authorization", &token)
    };
    assert_eq!(forget("storage.data").await.status(), 204);
    assert_eq!(forget("storage.data").await.status(), 404);

    // The next proposal no longer has the level: its decision is kept
    // aside.
    let next = Proposal {
        apart: false,
        items: proposal.items[1..].to_vec(),
    };
    stores
        .needs()
        .propose(
            app_id,
            &"b".repeat(40),
            &serde_json::to_string(&next).unwrap(),
        )
        .await
        .unwrap();
    let shown: Value = client
        .get("/v1/apps/shop/needs")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(shown["unused"], serde_json::json!(["env.LOG_LEVEL"]));
    assert_eq!(shown["items"].as_array().unwrap().len(), 3);

    let log = stores.audit().list(&Default::default()).await.unwrap();
    assert!(log.iter().any(|e| e.action == "need.decide"));
    assert!(log.iter().any(|e| e.action == "need.forget"));
}

#[tokio::test]
async fn environments_are_added_changed_deployed_and_deleted() {
    use hostrix_database::stores::NewApp;
    use hostrix_events::Filter;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let bus = Arc::clone(&state.events);
    let client = TestClient::new(app(state));
    let app_id = stores
        .apps()
        .create(NewApp::new("shop").repository("acme/shop"))
        .await
        .unwrap()
        .id;

    let res = client
        .post("/v1/apps/shop/environments")
        .header("authorization", &token)
        .json(&serde_json::json!({
            "name": "staging", "branch": "develop", "auto_deploy": true,
            "instances": 1, "env": { "LOG_LEVEL": "debug" }
        }))
        .await;
    assert_eq!(res.status(), 201, "{}", res.text());
    let created: Value = res.json();
    assert_eq!(created["name"], "staging");
    assert_eq!(created["settings"]["branch"], "develop");
    assert_eq!(created["settings"]["env"]["LOG_LEVEL"], "debug");

    // What does not fit: nothing half made.
    for (body, status) in [
        (serde_json::json!({ "name": "staging" }), 409),
        (serde_json::json!({ "name": "Bad Name" }), 400),
        (serde_json::json!({ "name": "qa", "instances": 0 }), 400),
        (
            serde_json::json!({ "name": "qa", "env": { "PORT": "1" } }),
            400,
        ),
        (serde_json::json!({ "name": "qa", "unknown": 1 }), 400),
    ] {
        let res = client
            .post("/v1/apps/shop/environments")
            .header("authorization", &token)
            .json(&body)
            .await;
        assert_eq!(res.status(), status, "{body}: {}", res.text());
    }
    assert!(stores.environments().named(app_id, "qa").await.is_err());
    // Like another one, but for what is said.
    let like = |from: &str| serde_json::json!({ "name": "qa", "from": from, "branch": "qa", "env": { "NAME": "qa" } });
    for (from, status) in [("nowhere", 404), ("staging", 201)] {
        let res = client
            .post("/v1/apps/shop/environments")
            .header("authorization", &token)
            .json(&like(from))
            .await;
        assert_eq!(res.status(), status, "{}", res.text());
        if status == 201 {
            let made: Value = res.json();
            let settings = &made["settings"];
            assert_eq!(
                (&settings["branch"], &settings["instances"]),
                (&"qa".into(), &1.into())
            );
            assert_eq!(settings["auto_deploy"], false);
            let env = serde_json::json!({ "LOG_LEVEL": "debug", "NAME": "qa" });
            assert_eq!(settings["env"], env);
        }
    }
    let qa = stores.environments().named(app_id, "qa").await.unwrap().id;
    stores.environments().delete(qa).await.unwrap();

    let res = client
        .put("/v1/apps/shop/environments/staging")
        .header("authorization", &token)
        .json(&serde_json::json!({ "branch": "next", "memory_mib": 256 }))
        .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let listed: Value = client
        .get("/v1/apps/shop/environments")
        .header("authorization", &token)
        .await
        .json();
    let names: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["production", "staging"]);
    assert_eq!(listed[1]["settings"]["branch"], "next");
    assert_eq!(listed[1]["settings"]["memory_mib"], 256);
    assert_eq!(
        listed[1]["settings"]["auto_deploy"], false,
        "replaced as a whole"
    );

    // Deployed: asked to the deployer.
    let deploy = |body: Value| {
        client
            .post("/v1/apps/shop/environments/staging/deploy")
            .header("authorization", &token)
            .json(&body)
    };
    assert_eq!(deploy(serde_json::json!({})).await.status(), 202);
    assert_eq!(
        deploy(serde_json::json!({ "commit": "a".repeat(40) }))
            .await
            .status(),
        202
    );
    assert_eq!(
        deploy(serde_json::json!({ "commit": "main" }))
            .await
            .status(),
        400
    );
    let asked = bus.history(&Filter::all().app(app_id).kind("deploy_requested"));
    assert_eq!(asked.len(), 2);
    assert!(matches!(
        &asked[1].kind,
        EventKind::DeployRequested { environment, commit: Some(_), .. } if environment == "staging"
    ));

    // By the address another service has: all of it built again.
    let made: Value = client
        .put("/v1/apps/shop/environments/staging/hook")
        .header("authorization", &token)
        .await
        .json();
    let at = format!("/v1/hooks/{}", made["token"].as_str().unwrap());
    // Whatever that service says of it, in its own way.
    let called = client
        .post(&at)
        .header("content-type", "application/vnd.cms.v1+json")
        .body("../../<script> not json ".repeat(100_000))
        .await;
    assert_eq!(called.status(), 202, "{}", called.text());
    let asked = bus.history(&Filter::all().app(app_id).kind("deploy_requested"));
    let last = EventKind::DeployRequested {
        environment: "staging".into(),
        commit: None,
        rebuild: true,
        hook: true,
    };
    assert_eq!(asked[2].kind, last);

    // Bounds, then scaled within them.
    let bounds = client
        .put("/v1/apps/shop/environments/staging/bounds")
        .header("authorization", &token)
        .json(&serde_json::json!({ "min_instances": 2, "max_instances": 4 }))
        .await;
    assert_eq!(bounds.status(), 200, "{}", bounds.text());
    let wrong = client
        .put("/v1/apps/shop/environments/staging/bounds")
        .header("authorization", &token)
        .json(&serde_json::json!({ "min_instances": 5, "max_instances": 4 }))
        .await;
    assert_eq!(wrong.status(), 400);
    let scale = |body: Value| {
        client
            .post("/v1/apps/shop/environments/staging/scale")
            .header("authorization", &token)
            .json(&body)
    };
    let asked = scale(serde_json::json!({ "instances": 3, "cpu_millis": 500 })).await;
    assert_eq!(asked.status(), 202, "{}", asked.text());
    let too_many = scale(serde_json::json!({ "instances": 5 })).await;
    assert_eq!(too_many.status(), 400);
    assert!(
        too_many.text().contains("staging keeps from 2 to 4"),
        "{}",
        too_many.text()
    );
    assert_eq!(scale(serde_json::json!({})).await.status(), 400);
    assert_eq!(
        scale(serde_json::json!({ "memory_mib": 8 })).await.status(),
        400
    );
    let asked = bus.history(&Filter::all().app(app_id).kind("scale_requested"));
    assert_eq!(asked.len(), 1);
    assert!(matches!(
        &asked[0].kind,
        EventKind::ScaleRequested { environment, instances: Some(3), memory_mib: None, cpu_millis: Some(500) }
            if environment == "staging"
    ));
    let listed: Value = client
        .get("/v1/apps/shop/environments")
        .header("authorization", &token)
        .await
        .json();
    let staging = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "staging")
        .unwrap();
    assert_eq!(
        staging["bounds"],
        serde_json::json!({ "min_instances": 2, "max_instances": 4 })
    );

    // Automatic scaling of production: off until set, never sold as high
    // availability.
    let policy: Value = client
        .get("/v1/apps/shop/autoscaling")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(policy["enabled"], false);
    assert!(
        policy["note"]
            .as_str()
            .unwrap()
            .contains("never make it highly available")
    );
    let set = |body: Value| {
        client
            .put("/v1/apps/shop/autoscaling")
            .header("authorization", &token)
            .json(&body)
    };
    let fine = serde_json::json!({
        "enabled": true, "cpu_high_percent": 75, "cpu_low_percent": 15,
        "out_after_secs": 180, "in_after_secs": 900, "cooldown_secs": 600
    });
    let res = set(fine.clone()).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let saved: Value = res.json();
    assert_eq!(saved["enabled"], true);
    assert_eq!(saved["cpu_high_percent"], 75);
    assert_eq!(saved["bounds"]["max_instances"], 64);
    let mut wrong = fine.clone();
    wrong["cpu_low_percent"] = 80.into();
    let res = set(wrong).await;
    assert_eq!(res.status(), 400);
    assert!(
        res.text().contains("below cpu_high_percent"),
        "{}",
        res.text()
    );
    let mut wrong = fine;
    wrong["out_after_secs"] = 5.into();
    assert_eq!(set(wrong).await.status(), 400);

    // Deleted, but not production.
    let delete = |name: &str| {
        client
            .delete(&format!("/v1/apps/shop/environments/{name}"))
            .header("authorization", &token)
    };
    assert_eq!(delete("production").await.status(), 409);
    assert_eq!(delete("staging").await.status(), 204);
    assert_eq!(delete("staging").await.status(), 404);
    assert_eq!(
        bus.history(&Filter::all().app(app_id).kind("environment_deleted"))
            .len(),
        1
    );
    let log = stores.audit().list(&Default::default()).await.unwrap();
    for action in [
        "environment.create",
        "environment.update",
        "environment.deploy",
        "environment.delete",
    ] {
        assert!(log.iter().any(|e| e.action == action), "{action}");
    }
}

#[tokio::test]
async fn previews_are_listed_with_their_health() {
    use hostrix_database::models::{RunStatus, Trigger};
    use hostrix_database::stores::NewApp;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let client = TestClient::new(app(state));
    let app_id = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let commit = "c".repeat(40);
    for number in [3, 4] {
        let environment = stores
            .environments()
            .create(app_id, &format!("preview-{number}"))
            .await
            .unwrap();
        stores
            .previews()
            .record(
                app_id,
                environment.id,
                number,
                "feature",
                &commit,
                (number == 3).then_some("preview-3-shop.apps.example.com"),
                stores.now() + chrono::Duration::hours(72),
            )
            .await
            .unwrap();
        if number == 3 {
            let deployment = stores
                .deployments()
                .create(environment.id, &commit, Trigger::Push, None)
                .await
                .unwrap();
            stores
                .deployments()
                .finish(
                    deployment.id,
                    RunStatus::Failed,
                    None,
                    Some("the build failed"),
                )
                .await
                .unwrap();
        }
    }
    let res = client
        .get("/v1/apps/shop/previews")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let previews: Value = res.json();
    assert_eq!(previews[0]["number"], 3);
    assert_eq!(
        previews[0]["url"],
        "https://preview-3-shop.apps.example.com"
    );
    assert_eq!(previews[0]["health"], "failed");
    assert_eq!(previews[0]["error"], "the build failed");
    assert_eq!(previews[1]["environment"], "preview-4");
    assert_eq!(previews[1]["health"], "waiting");
    assert_eq!(previews[1]["url"], Value::Null);
}

#[tokio::test]
async fn templates_are_listed_and_read() {
    let (_dir, client) = client_with_owner().await;
    let token = format!("Bearer {}", sign_in(&client).await);
    let res = client
        .get("/v1/templates")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let listed: Value = res.json();
    let names: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "rust-api",
            "node-api",
            "python-api",
            "go-api",
            "php-site",
            "static-site",
            "rythme-app",
            "rust-function"
        ]
    );
    assert_eq!(listed[0]["stack"], "rust");
    assert!(
        listed[0]["files"]
            .as_array()
            .unwrap()
            .contains(&Value::from("src/main.rs"))
    );
    let one: Value = client
        .get("/v1/templates/go-api")
        .header("authorization", &token)
        .await
        .json();
    let main = one["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "main.go")
        .unwrap();
    assert!(main["content"].as_str().unwrap().contains("package main"));
    assert_eq!(
        client
            .get("/v1/templates/cobol")
            .header("authorization", &token)
            .await
            .status(),
        404
    );
    assert_eq!(client.get("/v1/templates").await.status(), 401);
}

#[tokio::test]
async fn an_update_is_prepared_for_the_agent_and_for_who_manages_the_server() {
    use hostrix_nodes::rollout::{Precaution, Rollout};
    use hostrix_update::{ARCHIVE, DirReleases, Keys, Release, ReleaseKey};
    use serde_json::json;
    struct Backup;
    #[async_trait::async_trait]
    impl Precaution for Backup {
        async fn take(&self) -> HostrixResult<String> {
            Ok("hostrix-1.hxb".into())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let mut state = ApiState::new(stores.clone());
    state
        .auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let vera = state
        .auth
        .create_user("vera@example.com", "Vera", Role::Viewer, PASSWORD)
        .await;
    vera.unwrap();
    let mut tokens = Vec::new();
    for email in ["max@example.com", "vera@example.com"] {
        let session = state
            .auth
            .sign_in(hostrix_auth::SignIn::new(email, PASSWORD))
            .await
            .unwrap();
        tokens.push(format!("Bearer {}", session.token.expose()));
    }
    let without = TestClient::new(app(ApiState::new(stores.clone())));
    let res = without
        .get("/v1/updates")
        .header("authorization", &tokens[0])
        .await;
    assert_eq!(res.status(), 503);

    // A release, signed; the archive is only read for the nodes.
    let (key, _) = ReleaseKey::generate().unwrap();
    let release = Release {
        version: "9.0.0".into(),
        programs: [(
            hostrix_update::ARCH.to_owned(),
            hostrix_update::Programs {
                archive_sha256: hostrix_update::sha256(b"archive"),
                node_sha256: hostrix_update::sha256(b"node"),
            },
        )]
        .into(),
        protocols: vec![1],
        updates_from: "0.1.0".into(),
    };
    let signed = key.sign(&serde_json::to_string(&release).unwrap());
    let from = dir.path().join("releases");
    std::fs::create_dir_all(&from).unwrap();
    std::fs::write(from.join("RELEASE"), signed.manifest).unwrap();
    std::fs::write(from.join("RELEASE.sig"), signed.signature).unwrap();
    std::fs::write(from.join(format!("{ARCHIVE}.tar.gz")), b"archive").unwrap();
    let rollout = Rollout::new(
        Arc::new(DirReleases(from)),
        Keys::parse(&[key.public()]).unwrap(),
        "1.0.0",
        Arc::new(Backup),
        Arc::new(ManualClock::default()),
    );
    let file = dir.path().join("agent.token");
    std::fs::write(&file, "left from before").unwrap();
    state.updates = Some(crate::updates::Updates::open(rollout, &file).unwrap());
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
    let agent = std::fs::read_to_string(&file).unwrap();
    let agent = format!("Bearer {}", agent.trim());

    let client = TestClient::new(app(state));
    let doc: Value = client.get(crate::openapi::PATH).await.json();
    let show = async |token: &str| {
        client
            .get("/v1/updates")
            .header("authorization", token)
            .await
    };
    let ask = async |token: &str, version: &str| {
        client
            .post("/v1/updates")
            .header("authorization", token)
            .json(&json!({ "version": version }))
            .await
    };
    assert_eq!(client.get("/v1/updates").await.status(), 401);
    assert_eq!(show("Bearer left from before").await.status(), 401);
    assert_eq!(show(&tokens[1]).await.status(), 403);
    assert_eq!(ask(&tokens[1], "9.0.0").await.status(), 403);
    let before: Value = show(&tokens[0]).await.json();
    documented::conforms(&doc, "GET", "/v1/updates", 200, &before);
    assert_eq!(
        before,
        json!({ "version": "1.0.0", "signed": true, "preparation": null })
    );
    assert_eq!(ask(&agent, "0.9.0").await.status(), 409);
    assert_eq!(ask(&agent, "../..").await.status(), 400);

    let res = ask(&agent, "9.0.0").await;
    assert_eq!(res.status(), 202, "{}", res.text());
    documented::conforms(&doc, "POST", "/v1/updates", 202, &res.json());
    let mut now = Value::Null;
    for _ in 0..200 {
        now = show(&agent).await.json();
        if !now["preparation"]["ended_at"].is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    documented::conforms(&doc, "GET", "/v1/updates", 200, &now);
    assert_eq!(now["preparation"]["phase"], "ready", "{now}");
    assert_eq!(now["preparation"]["backup"], "hostrix-1.hxb");
    // The agent is known here only, and what it asked is kept.
    let res = client.get("/v1/me").header("authorization", &agent).await;
    assert_eq!(res.status(), 401);
    let entries: Value = client
        .get("/v1/audit")
        .header("authorization", &tokens[0])
        .await
        .json();
    let text = entries.to_string();
    assert!(
        text.contains("update.prepare") && text.contains("agent"),
        "{text}"
    );
}

#[tokio::test]
async fn nodes_are_registered_listed_and_revoked() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::default();
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    let mut state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());

    // No cluster: said so.
    let without = TestClient::new(app(ApiState::new(stores.clone())));
    assert_eq!(
        without
            .get("/v1/nodes")
            .header("authorization", &token)
            .await
            .status(),
        503
    );

    state.nodes = Some(
        hostrix_nodes::Registry::open(
            &dir.path().join("cluster"),
            stores.clone(),
            Arc::new(clock.clone()),
            state.events.clone(),
            std::time::Duration::from_secs(30),
        )
        .unwrap(),
    );
    state.home = Some("hostrix.example.com".into());
    let client = TestClient::new(app(state));
    let register = |name: &str| {
        client
            .post("/v1/nodes")
            .header("authorization", &token)
            .json(&serde_json::json!({ "name": name }))
    };
    let res = register("paris-1").await;
    assert_eq!(res.status(), 201, "{}", res.text());
    let enrollment: Value = res.json();
    assert_eq!(enrollment["node"], "paris-1");
    assert_eq!(enrollment["control_name"], "control.hostrix.internal");
    assert!(
        enrollment["key_pem"]
            .as_str()
            .unwrap()
            .contains("PRIVATE KEY")
    );
    assert_eq!(enrollment["protocol_key"].as_str().unwrap().len(), 64);
    assert_eq!(register("paris-1").await.status(), 409);
    assert_eq!(register("Not A Name").await.status(), 400);

    let listed: Value = client
        .get("/v1/nodes")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(listed[0]["name"], "paris-1");
    assert_eq!(listed[0]["state"], "registered");

    let res = client
        .delete("/v1/nodes/paris-1")
        .header("authorization", &token)
        .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    assert_eq!(res.json::<Value>()["state"], "revoked");
    assert_eq!(
        client
            .delete("/v1/nodes/nowhere")
            .header("authorization", &token)
            .await
            .status(),
        404
    );
    // Its name is free again, by an invitation this time.
    let invite = |name: &str| {
        client
            .post("/v1/nodes/invitations")
            .header("authorization", &token)
            .json(&serde_json::json!({ "name": name, "databases": true }))
    };
    let join = |line: &str, arch: &str| {
        let shown = line
            .split(['/', ' '])
            .rfind(|part| part.starts_with("hxn_"));
        client
            .post("/v1/nodes/join")
            .json(&serde_json::json!({ "token": shown.unwrap(), "arch": arch }))
    };
    let line = async |name: &str| {
        let res = invite(name).await;
        assert_eq!(res.status(), 201, "{}", res.text());
        res.json::<Value>()["command"].as_str().unwrap().to_owned()
    };
    assert_eq!(invite("Not A Name").await.status(), 400);
    let first = line("paris-1").await;
    assert!(
        first.contains("| HOSTRIX_DOCKER=1 HOSTRIX_JOIN=hostrix.example.com/hxn_")
            && first.ends_with(" bash"),
        "{first}"
    );
    let second = line("paris-1").await;
    let here = std::env::consts::ARCH;
    assert_eq!(join(&first, here).await.status(), 401, "replaced");
    let other = join(&second, "riscv64").await;
    assert_eq!(other.status(), 400, "{}", other.text());
    let joined = join(&second, here).await;
    assert_eq!(joined.status(), 201, "{}", joined.text());
    let joined: Value = joined.json();
    assert_eq!(joined["node"], "paris-1");
    assert_ne!(joined["cert_pem"], enrollment["cert_pem"]);
    assert_eq!(join(&second, here).await.status(), 401, "once");
    assert_eq!(invite("paris-1").await.status(), 409, "taken again");
    let late = line("lyon-1").await;
    clock.advance(std::time::Duration::from_secs(61 * 60));
    assert_eq!(join(&late, here).await.status(), 401, "an hour");

    let log = stores.audit().list(&Default::default()).await.unwrap();
    assert!(log.iter().any(|e| e.action == "node.register"));
    assert!(log.iter().any(|e| e.action == "node.revoke"));
    assert!(log.iter().any(|e| e.action == "node.invite"));
    assert!(
        log.iter()
            .all(|e| !e.details.to_string().contains("PRIVATE KEY")),
        "never the keys"
    );
}

#[tokio::test]
async fn what_answers_before_an_application_is_shown_and_emptied() {
    use hostrix_contracts::edge::EdgePolicy;
    use hostrix_contracts::model::Route;
    use hostrix_contracts::ports::Proxy as _;
    use hostrix_database::stores::NewApp;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let mut state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap();

    // Without a proxy: said so.
    let client = TestClient::new(app(state.clone()));
    let get = async |client: &TestClient, path: &str| {
        let res = client.get(path).header("authorization", &token).await;
        (res.status(), res.json::<Value>())
    };
    assert_eq!(get(&client, "/v1/apps/shop/edge").await.0, 503);
    assert_eq!(
        get(&client, "/v1/edges").await,
        (200.try_into().unwrap(), serde_json::json!([]))
    );

    let proxy = hostrix_proxy::HttpProxy::new();
    proxy
        .set_route(Route {
            domain: "shop.example.com".into(),
            app: shop.id,
            upstreams: vec!["127.0.0.1:4000".into()],
            force_https: false,
            weights: Vec::new(),
            paths: Vec::new(),
            balance: Default::default(),
            sticky: false,
            edge: EdgePolicy {
                cache: true,
                block: vec!["203.0.113.0/24".into()],
                ..EdgePolicy::default()
            },
            access: Default::default(),
            unlisted: false,
            closed: None,
            forward: None,
        })
        .await
        .unwrap();
    state.proxy = Some(edge::Front(Arc::new(proxy)));
    let client = TestClient::new(app(state));
    let (status, seen) = get(&client, "/v1/apps/shop/edge").await;
    assert_eq!(status, 200);
    assert_eq!(
        seen["policy"],
        serde_json::json!({ "cache": true, "block": ["203.0.113.0/24"] })
    );
    assert_eq!(seen["here"]["hits"], 0);
    assert_eq!(seen["regions"], serde_json::json!([]));

    let purge = async |body: Value| {
        client
            .post("/v1/apps/shop/edge/purge")
            .header("authorization", &token)
            .json(&body)
            .await
    };
    // Nothing said, a path that is not one, a word it does not know.
    for wrong in [
        serde_json::json!({}),
        serde_json::json!({ "paths": ["news"] }),
        serde_json::json!({ "all": true }),
    ] {
        let res = purge(wrong.clone()).await;
        assert_eq!(res.status(), 400, "{wrong}: {}", res.text());
    }
    let res = purge(serde_json::json!({ "prefixes": ["/news/"] })).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    assert_eq!(
        res.json::<Value>(),
        serde_json::json!({ "removed": 0, "waiting": [] })
    );
    let (_, log) = get(&client, "/v1/audit?action=app.purge").await;
    let entry = log.as_array().unwrap();
    assert_eq!(entry.len(), 1, "{log}");
    assert_eq!(
        entry[0]["details"]["purge"]["prefixes"],
        serde_json::json!(["/news/"])
    );
}

#[tokio::test]
async fn nodes_are_drained_labelled_and_placement_is_explained() {
    use hostrix_database::stores::NewApp;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::default();
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    let mut state = ApiState::new(stores.clone());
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
    let token = format!("Bearer {}", session.token.expose());
    let registry = hostrix_nodes::Registry::open(
        &dir.path().join("cluster"),
        stores.clone(),
        Arc::new(clock.clone()),
        state.events.clone(),
        std::time::Duration::from_secs(30),
    )
    .unwrap();
    for (name, memory) in [("paris-1", 4096), ("paris-2", 1024)] {
        registry.register(name, None).await.unwrap();
        let mut node = stores.nodes().get(name).await.unwrap();
        node.state = "online".into();
        node.capacity =
            format!(r#"{{"cpu_millis":4000,"memory_mib":{memory},"disk_mib":10000,"ports":100}}"#);
        stores.nodes().save(&node).await.unwrap();
    }
    state.nodes = Some(registry);
    let client = TestClient::new(app(state));
    stores.apps().create(NewApp::new("shop")).await.unwrap();
    let plan = |body: Value| {
        client
            .post("/v1/apps/shop/placement")
            .header("authorization", &token)
            .json(&body)
    };

    let res = plan(serde_json::json!({ "instances": 3, "memory_mib": 512 })).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let placed: Value = res.json();
    assert_eq!(placed["nodes"]["paris-1"], 3);

    // Labels and constraints.
    let res = client
        .put("/v1/nodes/paris-2/labels")
        .header("authorization", &token)
        .json(&serde_json::json!({ "labels": { "region": "eu" } }))
        .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    assert_eq!(res.json::<Value>()["labels"]["region"], "eu");
    let placed: Value = plan(serde_json::json!({
        "instances": 1, "memory_mib": 512, "constraints": { "region": "eu" }
    }))
    .await
    .json();
    assert_eq!(placed["nodes"]["paris-2"], 1);
    // Others later: it does not leave its region for it.
    let res = client
        .put("/v1/nodes/paris-2/labels")
        .header("authorization", &token)
        .json(&serde_json::json!({ "labels": { "disk": "nvme" } }))
        .await;
    assert_eq!(
        res.json::<Value>()["labels"],
        serde_json::json!({ "disk": "nvme", "region": "eu" })
    );
    // Its data may not go where the country is not said.
    let abroad = plan(serde_json::json!({
        "instances": 1, "memory_mib": 512, "countries": ["FR"], "spread": "zone"
    }))
    .await;
    assert_eq!(abroad.status(), 409);
    assert!(
        abroad.text().contains("the country of the region eu"),
        "{}",
        abroad.text()
    );

    // Drained: held out; every reason given when nowhere fits.
    let res = client
        .post("/v1/nodes/paris-1/drain")
        .header("authorization", &token)
        .await;
    assert_eq!(res.json::<Value>()["held"], "drained");
    let res = plan(serde_json::json!({ "instances": 1, "memory_mib": 2048 })).await;
    assert_eq!(res.status(), 409);
    let text = res.text();
    assert!(text.contains("paris-1: held out (drained)"), "{text}");
    assert!(
        text.contains("paris-2: 1024 MiB of memory left, 2048 needed"),
        "{text}"
    );
    // Secrets that are not set.
    let res =
        plan(serde_json::json!({ "instances": 1, "memory_mib": 1, "secrets": ["API_KEY"] })).await;
    assert_eq!(res.status(), 409);
    assert!(res.text().contains("the secrets API_KEY are not set"));

    let res = client
        .post("/v1/nodes/paris-1/reintegrate")
        .header("authorization", &token)
        .await;
    assert_eq!(res.json::<Value>()["held"], Value::Null);
    let listed: Value = client
        .get("/v1/nodes")
        .header("authorization", &token)
        .await
        .json();
    assert_eq!(listed[1]["labels"]["region"], "eu");
    let log = stores.audit().list(&Default::default()).await.unwrap();
    for action in ["node.drain", "node.reintegrate", "node.label"] {
        assert!(log.iter().any(|e| e.action == action), "{action}");
    }
}

/// Hands that do nothing, and say so.
struct Idle;

#[async_trait::async_trait]
impl hostrix_healing::Hands for Idle {
    async fn perform(
        &self,
        _action: hostrix_healing::Action,
        _repair: &hostrix_database::models::RepairRecord,
    ) -> HostrixResult<String> {
        Ok("nothing".into())
    }

    async fn deploying(&self, _app: AppId) -> bool {
        false
    }
}

#[tokio::test]
async fn a_repair_is_answered_by_who_may_bear_its_cost() {
    use hostrix_monitor::{Check, Fault, Level, Report, Symptom};

    let (_dir, mut state, sessions) = state_with_every_role().await;
    let stores = state.stores.clone();
    let settings = hostrix_config::HostrixConfig::from_toml_str(
        "[healing.policy.process]\nmode = \"ask\"\nafter_secs = 0\n\
         [healing.policy.disk]\nafter_secs = 0\n\
         [healing.policy.corruption]\nafter_secs = 0\n",
    )
    .unwrap();
    let healer = hostrix_healing::Healer::new(
        stores.clone(),
        hostrix_healing::Policies::from(&settings),
        Arc::new(Idle),
        state.events.clone(),
    );
    state.healer = Some(Arc::clone(&healer));
    let client = TestClient::new(app(state));
    let now = stores.clock().now();
    let wrong = |subject: &str, fault, symptom| Check {
        subject: subject.into(),
        fault,
        symptom: Some(symptom),
        app: None,
        level: Level::Critical,
        message: "seen".into(),
        since: now,
    };
    let report = Report {
        at: now,
        level: Level::Critical,
        checks: vec![
            wrong("app shop", Fault::Process, Symptom::Stopped),
            wrong("disk", Fault::Disk, Symptom::DiskFull),
            wrong("integrity", Fault::Corruption, Symptom::DatabaseDamaged),
        ],
    };
    healer.look(&report).await.unwrap();

    let listed: Value = client
        .get("/v1/repairs")
        .header("authorization", &sessions[0].1)
        .await
        .json();
    let id_of = |action: &str| {
        let repair = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["action"] == action)
            .unwrap_or_else(|| panic!("{action}: {listed}"));
        assert_eq!(repair["state"], "asked");
        assert_eq!(repair["evidence"], serde_json::json!(["seen"]));
        repair["id"].as_i64().unwrap()
    };
    // Each is shown, all in one place, what they may answer.
    let doc: Value = client.get(openapi::PATH).await.json();
    for (role, token) in &sessions {
        let waiting: Value = client
            .get("/v1/approvals")
            .header("authorization", token)
            .await
            .json();
        documented::conforms(&doc, "GET", "/v1/approvals", 200, &waiting);
        let mut shown: Vec<&str> = waiting
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one["action"].as_str().unwrap())
            .collect();
        shown.sort_unstable();
        let mut may = Vec::new();
        for (action, needed) in [
            ("clean_up", Permission::ManageSettings),
            ("restart", Permission::Deploy),
            ("restore_database", Permission::ManageOwners),
        ] {
            let all = [Permission::ViewApps, Permission::Deploy, needed];
            if all.iter().all(|p| hostrix_permissions::allows(*role, *p)) {
                may.push(action);
                let path = format!("/v1/repairs/{}", id_of(action));
                assert!(waiting.to_string().contains(&path), "{waiting}");
            }
        }
        assert_eq!(shown, may, "{role:?}");
    }
    for (action, needed) in [
        ("restart", Permission::Deploy),
        ("clean_up", Permission::ManageSettings),
        ("restore_database", Permission::ManageOwners),
    ] {
        let id = id_of(action);
        let mut answered = false;
        for (role, token) in &sessions {
            let res = client
                .post(&format!("/v1/repairs/{id}"))
                .header("authorization", token)
                .json(&serde_json::json!({ "decision": "approve" }))
                .await;
            // Answering takes deploying at all, then what the action costs.
            let may = [Permission::Deploy, needed]
                .iter()
                .all(|p| hostrix_permissions::allows(*role, *p));
            let expected = if !may {
                403
            } else if answered {
                409
            } else {
                answered = true;
                202
            };
            assert_eq!(
                res.status(),
                expected,
                "{role:?} of {action}: {}",
                res.text()
            );
        }
    }
    let answer = |id: &str, decision: &str| {
        client
            .post(&format!("/v1/repairs/{id}"))
            .header("authorization", &sessions[3].1)
            .json(&serde_json::json!({ "decision": decision }))
    };
    assert_eq!(answer("999", "approve").await.status(), 404);
    assert_eq!(answer("one", "approve").await.status(), 400);
    assert_eq!(answer("1", "perhaps").await.status(), 400);
    // Answered: nothing waits any more.
    let owner = &sessions[3].1;
    let left = client.get("/v1/approvals").header("authorization", owner);
    assert_eq!(left.await.json::<Value>(), serde_json::json!([]));
}

#[tokio::test]
async fn the_first_account_is_made_once_with_the_link_of_the_server() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let mut state = ApiState::new(stores.clone());
    let kept = dir.path().join("secrets/first-account.json");
    let link = Arc::new(hostrix_auth::setup::FirstAccount::new(kept.clone()));
    state.first_account = Some(Arc::clone(&link));
    let client = TestClient::new(app(state));
    let doc: Value = client.get(openapi::PATH).await.json();
    let post = |path: &str, body: Value| client.post(path).json(&body);
    let with = |token: &str, password: &str| {
        json!({
            "token": token, "email": "max@example.com", "name": "Max", "password": password,
        })
    };
    let look = "/v1/setup/look";

    // No link was made: there is nothing to come with.
    assert_eq!(post(look, json!({ "token": "x" })).await.status(), 404);
    let before = link.make(stores.now()).unwrap();
    let token = link.make(stores.now()).unwrap();
    let old = post("/v1/setup", with(&before, PASSWORD)).await;
    assert_eq!(old.status(), 404, "the last one alone works");
    let found = post(look, json!({ "token": token })).await;
    assert_eq!(found.status(), 200);
    documented::conforms(&doc, "POST", look, 200, &found.json());
    // Too short: the link still works.
    let short = post("/v1/setup", with(&token, "short")).await;
    assert_eq!(short.status(), 400, "{}", short.text());

    let made = post("/v1/setup", with(&token, PASSWORD)).await;
    assert_eq!(made.status(), 201, "{}", made.text());
    let made: Value = made.json();
    documented::conforms(&doc, "POST", "/v1/setup", 201, &made);
    assert_eq!(made["user"]["role"], "owner");
    let signed = format!("Bearer {}", made["token"].as_str().unwrap());
    let me = client.get("/v1/me").header("authorization", &signed).await;
    assert_eq!(me.status(), 200);
    // Once: neither the same link, nor another made since.
    assert!(!kept.exists());
    let again = link.make(stores.now()).unwrap();
    for token in [&token, &again] {
        let twice = post("/v1/setup", with(token, PASSWORD)).await;
        assert_eq!(twice.status(), 404, "{}", twice.text());
    }
    assert_eq!(stores.users().list().await.unwrap().len(), 1);
    let log = stores.audit().list(&Default::default()).await.unwrap();
    assert!(log.iter().any(|entry| entry.action == "user.bootstrap"));
}

#[tokio::test]
async fn an_incident_is_read_whole_with_its_repairs() {
    use hostrix_database::models::{IncidentRecord, RepairRecord};
    use hostrix_database::stores::NewApp;

    let (_dir, state, sessions) = state_with_every_role().await;
    let stores = state.stores.clone();
    let ana = signed_as(&state, "ana@example.com", Role::Guest).await;
    let client = TestClient::new(app(state));
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let began = stores.clock().now();
    let incident = |subject: &str, app, ended: Option<i64>| IncidentRecord {
        id: 0,
        subject: subject.into(),
        app,
        node: "this server".into(),
        fault: "process".into(),
        symptom: "stopped".into(),
        level: "critical".into(),
        message: "no instance runs".into(),
        confidence: 90,
        suggested: "[\"restart\"]".into(),
        timeline: "[]".into(),
        metrics: "null".into(),
        logs: "[\"the last words\"]".into(),
        times: 1,
        started_at: began,
        ended_at: ended.map(|s| began + chrono::Duration::seconds(s)),
        how: ended.map(|_| "repair".into()),
        outcome: ended.map(|_| "started again".into()),
    };
    let over = stores
        .incidents()
        .create(incident("app shop", Some(shop), Some(90)))
        .await
        .unwrap();
    let open = stores
        .incidents()
        .create(incident("disk", None, None))
        .await
        .unwrap();
    // A repair during it, and one long after, about something else.
    for at in [30, 9000] {
        stores
            .repairs()
            .create(RepairRecord {
                id: 0,
                subject: "app shop".into(),
                app: Some(shop),
                fault: "process".into(),
                symptom: "stopped".into(),
                since: began,
                confidence: 90,
                evidence: "[]".into(),
                action: "restart".into(),
                state: "done".into(),
                created_at: began + chrono::Duration::seconds(at),
                decided_by: None,
                started_at: None,
                ended_at: None,
                outcome: None,
            })
            .await
            .unwrap();
    }
    let get = |path: String| client.get(&path).header("authorization", &sessions[0].1);
    let ids = |listed: Value| -> Vec<i64> {
        listed
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_i64().unwrap())
            .collect()
    };
    assert_eq!(
        ids(get("/v1/incidents".into()).await.json()),
        [open.id, over.id]
    );
    assert_eq!(
        ids(get("/v1/incidents?app=shop".into()).await.json()),
        [over.id]
    );
    assert_eq!(
        ids(get("/v1/incidents?open=true".into()).await.json()),
        [open.id]
    );
    assert_eq!(get("/v1/incidents?app=none".into()).await.status(), 404);
    let whole: Value = get(format!("/v1/incidents/{}", over.id)).await.json();
    assert_eq!(whole["lasted_secs"], 90);
    assert_eq!(whole["logs"][0], "the last words");
    assert_eq!(whole["suggested"][0], "restart");
    assert_eq!(whole["repairs"].as_array().unwrap().len(), 1, "its own");
    assert_eq!(get("/v1/incidents/99".into()).await.status(), 404);
    let doc: Value = client.get(openapi::PATH).await.json();
    let route = "/v1/incidents/:id";

    // Someone sees to it, says something, and hands it over.
    let act = |who: usize, id: i64, action: &str, text: &str| {
        client
            .post(&format!("/v1/incidents/{id}"))
            .header("authorization", &sessions[who].1)
            .json(&serde_json::json!({ "action": action, "text": text }))
    };
    assert_eq!(act(0, open.id, "take", "").await.status(), 403, "a viewer");
    assert_eq!(act(1, over.id, "take", "").await.status(), 409, "over");
    assert_eq!(act(1, open.id, "release", "").await.status(), 409);
    assert_eq!(act(1, open.id, "note", " ").await.status(), 400);
    let long = "a".repeat(2001);
    assert_eq!(act(1, open.id, "note", &long).await.status(), 400);
    let taken = act(1, open.id, "take", "on my way").await;
    assert_eq!(taken.status(), 200, "{}", taken.text());
    let taken: Value = taken.json();
    documented::conforms(&doc, "POST", route, 200, &taken);
    assert_eq!(taken["taken_by_name"], "Someone");
    assert_eq!(act(2, open.id, "take", "").await.status(), 409, "had");
    let noted: Value = act(2, open.id, "note", "the disk is ordered").await.json();
    assert_eq!(noted["taken_by"], taken["taken_by"], "a note takes nothing");
    let listed: Value = get("/v1/incidents".into()).await.json();
    documented::conforms(&doc, "GET", "/v1/incidents", 200, &listed);
    assert_eq!(listed[0]["taken_by"], taken["taken_by"]);
    assert_eq!(listed[1]["taken_by"], Value::Null);
    // Whoever may act may free it: who had it may be asleep.
    let freed: Value = act(2, open.id, "release", "").await.json();
    assert_eq!(freed["taken_by"], Value::Null);
    let said: Vec<&str> = freed["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note["kind"].as_str().unwrap())
        .collect();
    assert_eq!(said, ["take", "note", "release"]);
    let log = stores.audit().list(&Default::default()).await.unwrap();
    let written = |action: &str| log.iter().filter(|e| e.action == action).count();
    assert_eq!(written("incident.take"), 1);
    assert_eq!(written("incident.note"), 1);

    // Someone given a role on the shop alone is shown what is about it,
    // and of that what the role reads: no logs for who keeps the accounts.
    let hers = |path: String| client.get(&path).header("authorization", &ana.1);
    assert_eq!(hers("/v1/incidents".into()).await.status(), 403);
    stores
        .grants()
        .give(ana.0, Role::Billing, shop, None, None)
        .await
        .unwrap();
    assert_eq!(ids(hers("/v1/incidents".into()).await.json()), [over.id]);
    assert_eq!(
        hers(format!("/v1/incidents/{}", open.id)).await.status(),
        404,
        "the server itself is not hers to see"
    );
    assert_eq!(hers("/v1/incidents?app=none".into()).await.status(), 403);
    let whole: Value = hers(format!("/v1/incidents/{}", over.id)).await.json();
    assert_eq!(whole["logs"], serde_json::json!([]));
    assert_eq!(whole["repairs"].as_array().unwrap().len(), 1);
    let repairs: Value = hers("/v1/repairs".into()).await.json();
    assert_eq!(repairs.as_array().unwrap().len(), 2);
    // Answering takes deploying there; what this version does not know,
    // owning the installation.
    let answer = |id: i64, auth: &str| {
        client
            .post(&format!("/v1/repairs/{id}"))
            .header("authorization", auth)
            .json(&serde_json::json!({ "decision": "approve" }))
    };
    assert_eq!(answer(1, &ana.1).await.status(), 403);
    stores
        .grants()
        .give(ana.0, Role::Developer, shop, None, None)
        .await
        .unwrap();
    assert_eq!(
        answer(1, &ana.1).await.status(),
        503,
        "allowed: only the healer is missing here"
    );
    let mut unknown = stores.repairs().get(1).await.unwrap();
    unknown.id = 0;
    unknown.action = "explode".into();
    let unknown = stores.repairs().create(unknown).await.unwrap();
    assert_eq!(answer(unknown.id, &ana.1).await.status(), 403);
    let mut elsewhere = stores.repairs().get(1).await.unwrap();
    elsewhere.id = 0;
    elsewhere.app = None;
    let elsewhere = stores.repairs().create(elsewhere).await.unwrap();
    assert_eq!(answer(elsewhere.id, &ana.1).await.status(), 404);

    // What it said goes with the application.
    stores.apps().delete(shop).await.unwrap();
    assert!(stores.incidents().get(over.id).await.is_err());
    assert!(stores.incidents().get(open.id).await.is_ok());
}

mod given_roles {
    use super::*;
    use hostrix_database::stores::NewApp;

    pub(super) struct World {
        _dir: tempfile::TempDir,
        pub(super) client: TestClient,
        pub(super) stores: Stores,
        sessions: Vec<(Role, String)>,
        /// Two guests: with no role given, they see nothing.
        pub(super) ana: (UserId, String),
        pub(super) ben: (UserId, String),
        pub(super) shop: AppId,
    }

    impl World {
        pub(super) fn of(&self, role: Role) -> &str {
            &self.sessions.iter().find(|(r, _)| *r == role).unwrap().1
        }

        pub(super) async fn call(
            &self,
            method: &str,
            path: &str,
            auth: &str,
            body: Value,
        ) -> (u16, Value) {
            let method: paquets::vitesse::http::Method = method.parse().unwrap();
            let mut req = self
                .client
                .request(method, path)
                .header("authorization", auth);
            if !body.is_null() {
                req = req.json(&body);
            }
            let res = req.await;
            let json = serde_json::from_str(&res.text()).unwrap_or(Value::Null);
            (res.status().as_u16(), json)
        }

        pub(super) async fn status(
            &self,
            method: &str,
            path: &str,
            auth: &str,
            body: Value,
        ) -> u16 {
            self.call(method, path, auth, body).await.0
        }

        pub(super) async fn get(&self, path: &str, auth: &str) -> (u16, Value) {
            self.call("GET", path, auth, Value::Null).await
        }
    }

    pub(super) async fn world() -> World {
        world_with(|_, _| {}).await
    }

    pub(super) async fn world_with(change: impl FnOnce(&mut ApiState, &std::path::Path)) -> World {
        let (dir, mut state, sessions) = state_with_every_role().await;
        change(&mut state, dir.path());
        let stores = state.stores.clone();
        let ana = signed_as(&state, "ana@example.com", Role::Guest).await;
        let ben = signed_as(&state, "ben@example.com", Role::Guest).await;
        let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
        stores.apps().create(NewApp::new("blog")).await.unwrap();
        stores.environments().create(shop, "staging").await.unwrap();
        World {
            _dir: dir,
            client: TestClient::new(app(state)),
            stores,
            sessions,
            ana,
            ben,
            shop,
        }
    }

    pub(super) fn names(listed: &Value) -> Vec<&str> {
        let listed = listed.as_array().unwrap().iter();
        listed.map(|one| one["name"].as_str().unwrap()).collect()
    }

    #[tokio::test]
    async fn a_role_on_one_application_counts_there_only() {
        let w = world().await;
        let (admin, ana) = (w.of(Role::Admin), w.ana.1.as_str());
        // A guest sees nothing, and is not told what exists.
        for path in ["/v1/apps", "/v1/apps/shop", "/v1/apps/nothing"] {
            assert_eq!(w.get(path, ana).await.0, 403, "{path}");
        }
        // Refused before the request is read: a body that makes no sense
        // does not tell the shop from what does not exist.
        for app in ["shop", "nothing"] {
            let nonsense = serde_json::json!({ "nonsense": 1 });
            for (method, rest) in [("POST", "domains"), ("PUT", "access/ana@example.com")] {
                let path = format!("/v1/apps/{app}/{rest}");
                let status = w.status(method, &path, ana, nonsense.clone()).await;
                assert_eq!(status, 403, "{method} {path}");
            }
        }

        // An admin gives her developer on the shop, by her e-mail address.
        let on_shop = "/v1/apps/shop/access/ana@example.com";
        let developer = serde_json::json!({ "role": "developer" });
        let (status, given) = w.call("PUT", on_shop, admin, developer).await;
        assert_eq!(status, 200, "{given}");
        assert_eq!(given["role"], "developer");
        assert_eq!(given["email"], "ana@example.com");
        assert_eq!(given["environment"], Value::Null);

        // The shop is hers to work on...
        assert_eq!(names(&w.get("/v1/apps", ana).await.1), ["shop"]);
        assert_eq!(w.get("/v1/apps/shop", ana).await.0, 200);
        let change = serde_json::json!({ "auto_deploy": true });
        assert_eq!(
            w.status("PATCH", "/v1/apps/shop", ana, change.clone())
                .await,
            200
        );
        assert_ne!(w.get("/v1/apps/shop/logs", ana).await.0, 403);
        // ...the blog is not, and what does not exist is refused the same.
        for app in ["blog", "nothing"] {
            assert_eq!(w.get(&format!("/v1/apps/{app}"), ana).await.0, 403);
            let path = format!("/v1/apps/{app}/logs");
            assert_eq!(w.get(&path, ana).await.0, 403, "{path}");
            let path = format!("/v1/apps/{app}");
            assert_eq!(w.status("PATCH", &path, ana, change.clone()).await, 403);
        }
        // A developer deletes nothing and gives nothing; the installation
        // is not hers: no new application, no users, no audit log.
        let none = Value::Null;
        assert_eq!(
            w.status("DELETE", "/v1/apps/shop", ana, none.clone()).await,
            403
        );
        assert_eq!(w.get("/v1/apps/shop/access", ana).await.0, 403);
        assert_eq!(
            w.status("PUT", on_shop, ana, serde_json::json!({ "role": "admin" }))
                .await,
            403
        );
        let new = serde_json::json!({ "name": "mine" });
        assert_eq!(w.status("POST", "/v1/apps", ana, new).await, 403);
        for path in ["/v1/users", "/v1/audit", "/v1/metrics", "/v1/nodes"] {
            assert_eq!(w.get(path, ana).await.0, 403, "{path}");
        }
        let audit_of_shop = format!("/v1/audit?app={}", w.shop);
        assert_eq!(w.get(&audit_of_shop, ana).await.0, 403);
        // Her own tokens: any role that has them, wherever it is given.
        let token = serde_json::json!({ "name": "ci" });
        assert_eq!(
            w.status("POST", "/v1/tokens", ana, token.clone()).await,
            201
        );
        assert_eq!(w.status("POST", "/v1/tokens", &w.ben.1, token).await, 403);

        // What she holds is said to her, and to whoever sees the users.
        let (_, me) = w.get("/v1/me", ana).await;
        assert_eq!(me["user"]["role"], "guest");
        assert_eq!(me["permissions"], serde_json::json!([]));
        let hers = serde_json::json!([{
            "role": "developer", "organization": null, "project": null,
            "app": w.shop, "app_name": "shop", "environment": null
        }]);
        assert_eq!(me["access"], hers);
        let path = format!("/v1/users/{}/access", w.ana.0);
        let (status, seen) = w.get(&path, w.of(Role::Security)).await;
        assert_eq!((status, &seen["access"]), (200, &hers));
        assert_eq!(seen["user"]["email"], "ana@example.com");
        assert_eq!(w.get(&path, w.of(Role::Developer)).await.0, 403);
        let (_, owner) = w.get("/v1/me", w.of(Role::Owner)).await;
        assert_eq!(owner["permissions"].as_array().unwrap().len(), 18);

        // Taken back, by her id this time: nothing is hers any more.
        let by_id = format!("/v1/apps/shop/access/{}", w.ana.0);
        assert_eq!(w.status("DELETE", &by_id, admin, none.clone()).await, 204);
        assert_eq!(w.status("DELETE", &by_id, admin, none).await, 404);
        assert_eq!(w.get("/v1/apps", ana).await.0, 403);
        assert_eq!(w.get("/v1/apps/shop", ana).await.0, 403);

        // Both are written in the audit log, readable for the shop alone.
        let (_, entries) = w.get("/v1/audit?action=access.", w.of(Role::Owner)).await;
        let actions: Vec<_> = entries.as_array().unwrap().iter().collect();
        assert_eq!(actions.len(), 2, "{entries}");
        assert_eq!(actions[0]["action"], "access.take");
        assert_eq!(actions[1]["action"], "access.give");
        assert_eq!(actions[1]["details"]["user"], "ana@example.com");
        assert_eq!(actions[1]["details"]["role"], "developer");
    }

    #[tokio::test]
    async fn a_role_on_one_environment_stays_in_it() {
        let w = world().await;
        let (admin, ana) = (w.of(Role::Admin), w.ana.1.as_str());
        let on_shop = format!("/v1/apps/shop/access/{}", w.ana.0);
        let on = |environment: &str| serde_json::json!({ "role": "developer", "environment": environment });
        assert_eq!(w.status("PUT", &on_shop, admin, on("nothing")).await, 404);
        let (status, given) = w.call("PUT", &on_shop, admin, on("staging")).await;
        assert_eq!((status, &given["environment"]), (200, &"staging".into()));

        // The application is shown, with that environment alone.
        assert_eq!(names(&w.get("/v1/apps", ana).await.1), ["shop"]);
        let (status, detail) = w.get("/v1/apps/shop", ana).await;
        assert_eq!(status, 200);
        assert_eq!(names(&detail["environments"]), ["staging"]);
        let (_, listed) = w.get("/v1/apps/shop/environments", ana).await;
        assert_eq!(names(&listed), ["staging"]);
        let (_, me) = w.get("/v1/me", ana).await;
        assert_eq!(me["access"][0]["environment"], "staging");

        // She works in staging (400: allowed, the body says nothing)...
        let scale = |environment: &str| format!("/v1/apps/shop/environments/{environment}/scale");
        let empty = serde_json::json!({});
        assert_eq!(
            w.status("POST", &scale("staging"), ana, empty.clone())
                .await,
            400
        );
        // ...not in production, nor in what does not exist...
        for environment in ["production", "nothing"] {
            let path = scale(environment);
            assert_eq!(
                w.status("POST", &path, ana, empty.clone()).await,
                403,
                "{path}"
            );
        }
        // ...nor on the application as a whole: production is restarted,
        // secrets and settings are of all the environments.
        assert_eq!(
            w.status("POST", "/v1/apps/shop/restart", ana, empty.clone())
                .await,
            403
        );
        assert_eq!(
            w.status("POST", "/v1/apps/shop/rollback", ana, empty.clone())
                .await,
            403
        );
        assert_eq!(
            w.status("PATCH", "/v1/apps/shop", ana, empty.clone()).await,
            403
        );
        assert_eq!(w.get("/v1/apps/shop/secrets", ana).await.0, 403);
        assert_eq!(w.get("/v1/apps/shop/logs", ana).await.0, 403);
        let new = serde_json::json!({ "name": "preview" });
        assert_eq!(
            w.status("POST", "/v1/apps/shop/environments", ana, new)
                .await,
            403
        );
        // A domain is added to the environment it serves.
        let domain = |environment: &str| serde_json::json!({ "hostname": "shop.example.com", "environment": environment });
        assert_eq!(
            w.status("POST", "/v1/apps/shop/domains", ana, domain("production"))
                .await,
            403
        );
        assert_ne!(
            w.status("POST", "/v1/apps/shop/domains", ana, domain("staging"))
                .await,
            403
        );

        // A role on the application lives beside the one on the environment.
        let viewer = serde_json::json!({ "role": "viewer" });
        assert_eq!(w.status("PUT", &on_shop, admin, viewer).await, 200);
        let (_, listed) = w.get("/v1/apps/shop/access", admin).await;
        let given: Vec<_> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|g| (g["role"].as_str().unwrap(), g["environment"].as_str()))
            .collect();
        assert_eq!(given, [("developer", Some("staging")), ("viewer", None)]);
        assert_ne!(w.get("/v1/apps/shop/logs", ana).await.0, 403);
        assert_eq!(
            names(&w.get("/v1/apps/shop/environments", ana).await.1).len(),
            2
        );
        // Giving again there replaces; taking back there leaves the other.
        let (_, again) = w
            .call(
                "PUT",
                &on_shop,
                admin,
                serde_json::json!({ "role": "operator", "environment": "staging" }),
            )
            .await;
        assert_eq!(again["role"], "operator");
        assert_eq!(
            w.get("/v1/apps/shop/access", admin)
                .await
                .1
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let there = format!("{on_shop}?environment=staging");
        assert_eq!(w.status("DELETE", &there, admin, Value::Null).await, 204);
        assert_eq!(w.status("POST", &scale("staging"), ana, empty).await, 403);
        assert_eq!(w.get("/v1/apps/shop", ana).await.0, 200);
    }

    #[tokio::test]
    async fn access_is_given_by_whoever_manages_it_there() {
        let w = world().await;
        let ana = format!("/v1/apps/shop/access/{}", w.ana.0);
        let role = |role: &str| serde_json::json!({ "role": role });
        // A viewer of the installation, made admin of the shop.
        let viewer = w
            .stores
            .users()
            .by_email("viewer@example.com")
            .await
            .unwrap();
        let chief = w.of(Role::Viewer);
        assert_eq!(w.status("PUT", &ana, chief, role("developer")).await, 403);
        w.stores
            .grants()
            .give(viewer.id, Role::Admin, w.shop, None, None)
            .await
            .unwrap();
        for given in ["developer", "security", "admin"] {
            assert_eq!(
                w.status("PUT", &ana, chief, role(given)).await,
                200,
                "{given}"
            );
        }
        // Owning and being a guest are of the installation.
        for given in ["owner", "guest", "king"] {
            assert_eq!(
                w.status("PUT", &ana, chief, role(given)).await,
                400,
                "{given}"
            );
        }
        let nobody = "/v1/apps/shop/access/nobody@example.com";
        assert_eq!(w.status("PUT", nobody, chief, role("viewer")).await, 404);
        // The shop only: not the blog, not the users, not the whole log.
        let elsewhere = format!("/v1/apps/blog/access/{}", w.ana.0);
        assert_eq!(
            w.status("PUT", &elsewhere, chief, role("viewer")).await,
            403
        );
        assert_eq!(w.get("/v1/apps/blog/access", chief).await.0, 403);
        assert_eq!(w.get("/v1/users", chief).await.0, 403);
        let lock = format!("/v1/users/{}/lock", w.ana.0);
        assert_eq!(w.status("POST", &lock, chief, Value::Null).await, 403);
        assert_eq!(w.get("/v1/audit", chief).await.0, 403);
        let (status, entries) = w.get(&format!("/v1/audit?app={}", w.shop), chief).await;
        assert_eq!((status, entries.as_array().unwrap().len()), (200, 3));
        let (status, listed) = w.get("/v1/apps/shop/access", chief).await;
        assert_eq!((status, listed.as_array().unwrap().len()), (200, 2));
        // A developer of the whole installation gives nothing.
        assert_eq!(
            w.status("PUT", &ana, w.of(Role::Developer), role("viewer"))
                .await,
            403
        );

        // An admin of one environment gives there, and is shown that only.
        let ben = w.ben.1.as_str();
        let staging = w
            .stores
            .environments()
            .named(w.shop, "staging")
            .await
            .unwrap();
        w.stores
            .grants()
            .give(w.ben.0, Role::Admin, w.shop, Some(staging.id), None)
            .await
            .unwrap();
        assert_eq!(w.status("PUT", &ana, ben, role("viewer")).await, 403);
        let there = serde_json::json!({ "role": "viewer", "environment": "staging" });
        assert_eq!(w.status("PUT", &ana, ben, there).await, 200);
        let production = serde_json::json!({ "role": "viewer", "environment": "production" });
        assert_eq!(w.status("PUT", &ana, ben, production).await, 403);
        let (status, listed) = w.get("/v1/apps/shop/access", ben).await;
        assert_eq!(status, 200);
        let places: Vec<_> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["environment"].as_str())
            .collect();
        assert_eq!(places, [Some("staging"), Some("staging")]);

        // With the application go the roles given on it.
        let deleted = w
            .status("DELETE", "/v1/apps/shop?confirm=shop", chief, Value::Null)
            .await;
        assert_eq!(deleted, 204);
        assert!(w.stores.grants().of_user(w.ana.0).await.unwrap().is_empty());
        assert_eq!(w.get("/v1/apps", ben).await.0, 403);
    }

    #[tokio::test]
    async fn security_locks_out_and_never_an_owner() {
        let w = world().await;
        let users = w.stores.users();
        let id = |email: &str| {
            let email = email.to_string();
            async move { users.by_email(&email).await.unwrap().id }
        };
        let lock = |id: UserId| format!("/v1/users/{id}/lock");
        let security = w.of(Role::Security);
        let dev = id("dev@example.com").await;
        assert_eq!(w.get("/v1/me", w.of(Role::Developer)).await.0, 200);
        let (status, locked) = w.call("POST", &lock(dev), security, Value::Null).await;
        assert_eq!(
            (status, &locked["disabled"]),
            (200, &true.into()),
            "{locked}"
        );
        assert_eq!(w.get("/v1/me", w.of(Role::Developer)).await.0, 401);

        let none = Value::Null;
        let owner = id("owner@example.com").await;
        assert_eq!(
            w.status("POST", &lock(owner), security, none.clone()).await,
            403
        );
        let own = id("security@example.com").await;
        assert_eq!(
            w.status("POST", &lock(own), security, none.clone()).await,
            400
        );
        let nobody = lock(UserId::new());
        assert_eq!(w.status("POST", &nobody, security, none.clone()).await, 404);
        assert_eq!(
            w.status("POST", &lock(owner), w.of(Role::Operator), none.clone())
                .await,
            403
        );
        // Letting back in is changing a user: not for security.
        let back = serde_json::json!({ "disabled": false });
        let path = format!("/v1/users/{dev}");
        assert_eq!(w.status("PATCH", &path, security, back.clone()).await, 403);
        assert_eq!(w.status("PATCH", &path, w.of(Role::Admin), back).await, 200);
        let admin = id("admin@example.com").await;
        assert_eq!(
            w.status("POST", &lock(admin), w.of(Role::Owner), none)
                .await,
            200
        );
        let (_, entries) = w.get("/v1/audit?action=user.lock", security).await;
        assert_eq!(entries.as_array().unwrap().len(), 2, "{entries}");
    }

    #[tokio::test]
    async fn the_roles_and_their_permissions_are_listed() {
        let w = world().await;
        assert_eq!(w.client.get("/v1/roles").await.status(), 401);
        let (status, listed) = w.get("/v1/roles", &w.ana.1).await;
        assert_eq!(status, 200);
        let roles: Vec<_> = listed["roles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["role"].as_str().unwrap())
            .collect();
        assert_eq!(
            roles,
            [
                "guest",
                "viewer",
                "billing",
                "developer",
                "operator",
                "security",
                "admin",
                "owner"
            ]
        );
        assert_eq!(
            listed["roles"][2]["permissions"],
            serde_json::json!(["view_apps", "view_metrics"])
        );
        let permissions = listed["permissions"].as_array().unwrap();
        assert_eq!(permissions.len(), 18);
        let deploy = permissions
            .iter()
            .find(|p| p["permission"] == "deploy")
            .unwrap();
        assert_eq!(
            *deploy,
            serde_json::json!({
                "permission": "deploy", "resource": "deployments", "action": "run",
                "reach": "scoped", "roles": ["developer", "operator", "admin", "owner"]
            })
        );
        let owners = permissions
            .iter()
            .find(|p| p["permission"] == "manage_owners")
            .unwrap();
        assert_eq!(
            (&owners["reach"], &owners["roles"]),
            (&"installation".into(), &serde_json::json!(["owner"]))
        );
    }
}

mod organizations {
    use super::given_roles::{World, names, world};
    use super::*;

    /// `acme`, made by the admin of the installation, with Ana as its admin.
    async fn acme(w: &World) -> Value {
        let admin = w.of(Role::Admin);
        let new = serde_json::json!({ "name": "acme", "title": "Acme Corp" });
        let (status, made) = w.call("POST", "/v1/organizations", admin, new).await;
        assert_eq!(status, 201, "{made}");
        let role = serde_json::json!({ "role": "admin" });
        let path = "/v1/organizations/acme/members/ana@example.com";
        let (status, member) = w.call("PUT", path, admin, role).await;
        assert_eq!(status, 200, "{member}");
        made
    }

    #[tokio::test]
    async fn an_organisation_gives_its_people_its_applications() {
        let w = world().await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, ana, ben) = (w.of(Role::Admin), w.ana.1.as_str(), w.ben.1.as_str());
        let none = Value::Null;

        // Made by who manages the organisations of the installation.
        let new = serde_json::json!({ "name": "acme" });
        let made = w.status(
            "POST",
            "/v1/organizations",
            w.of(Role::Developer),
            new.clone(),
        );
        assert_eq!(made.await, 403);
        assert_eq!(w.get("/v1/organizations", ana).await.0, 403);
        let made = acme(&w).await;
        documented::conforms(&doc, "POST", "/v1/organizations", 201, &made);
        assert_eq!(made["title"], "Acme Corp");
        assert_eq!(made["quotas"]["max_apps"], Value::Null);
        assert_eq!(w.status("POST", "/v1/organizations", admin, new).await, 409);
        let bad = serde_json::json!({ "name": "Acme Corp" });
        assert_eq!(w.status("POST", "/v1/organizations", admin, bad).await, 400);

        // Ana, its admin, sees it, names it, and makes a project in it.
        let (_, listed) = w.get("/v1/organizations", ana).await;
        documented::conforms(&doc, "GET", "/v1/organizations", 200, &listed);
        assert_eq!(names(&listed), ["acme"]);
        let title = serde_json::json!({ "title": "Acme" });
        let (status, changed) = w.call("PATCH", "/v1/organizations/acme", ana, title).await;
        assert_eq!((status, &changed["title"]), (200, &"Acme".into()));
        let web = serde_json::json!({ "name": "web" });
        let projects = "/v1/organizations/acme/projects";
        let (status, project) = w.call("POST", projects, ana, web.clone()).await;
        assert_eq!(status, 201, "{project}");
        documented::conforms(
            &doc,
            "POST",
            "/v1/organizations/:org/projects",
            201,
            &project,
        );
        assert_eq!(w.status("POST", projects, ana, web).await, 409);
        let ops = serde_json::json!({ "name": "ops" });
        assert_eq!(w.status("POST", projects, ana, ops).await, 201);
        // What is of the installation is not hers: its limits, its end.
        let quotas = "/v1/organizations/acme/quotas";
        let more = serde_json::json!({ "max_apps": 100 });
        assert_eq!(w.status("PUT", quotas, ana, more).await, 403);
        let gone = "/v1/organizations/acme?confirm=acme";
        assert_eq!(w.status("DELETE", gone, ana, none.clone()).await, 403);

        // An application made in the project is hers; none outside it.
        let store =
            serde_json::json!({ "name": "store", "organization": "acme", "project": "web" });
        let (status, app) = w.call("POST", "/v1/apps", ana, store).await;
        assert_eq!(status, 201, "{app}");
        let loose = serde_json::json!({ "name": "loose" });
        assert_eq!(w.status("POST", "/v1/apps", ana, loose).await, 403);
        let half = serde_json::json!({ "name": "half", "organization": "acme" });
        assert_eq!(w.status("POST", "/v1/apps", ana, half).await, 400);
        for (organization, project) in [("acme", "nothing"), ("nothing", "web")] {
            let lost = serde_json::json!({
                "name": "lost", "organization": organization, "project": project
            });
            assert_eq!(w.status("POST", "/v1/apps", admin, lost.clone()).await, 404);
            // Who manages no application anywhere is refused before that.
            assert_eq!(w.status("POST", "/v1/apps", ben, lost).await, 403);
        }
        assert_eq!(names(&w.get("/v1/apps", ana).await.1), ["store"]);
        let (status, detail) = w.get("/v1/apps/store", ana).await;
        documented::conforms(&doc, "GET", "/v1/apps/:id", status, &detail);
        assert_eq!(
            (&detail["organization"], &detail["project"]),
            (&"acme".into(), &"web".into())
        );
        let change = serde_json::json!({ "auto_deploy": false });
        assert_eq!(w.status("PATCH", "/v1/apps/store", ana, change).await, 200);
        assert_eq!(w.get("/v1/apps/shop", ana).await.0, 403);

        // Ben, developer of one project, works in it and sees what holds it.
        let on_web = "/v1/organizations/acme/projects/web/access/ben@example.com";
        let developer = serde_json::json!({ "role": "developer" });
        assert_eq!(w.status("PUT", on_web, ben, developer.clone()).await, 403);
        let (status, given) = w.call("PUT", on_web, ana, developer).await;
        assert_eq!((status, &given["role"]), (200, &"developer".into()));
        let route = "/v1/organizations/:org/projects/:project/access/:user";
        documented::conforms(&doc, "PUT", route, 200, &given);
        assert_eq!(names(&w.get("/v1/apps", ben).await.1), ["store"]);
        assert_eq!(names(&w.get("/v1/organizations", ben).await.1), ["acme"]);
        let (status, detail) = w.get("/v1/organizations/acme", ben).await;
        documented::conforms(&doc, "GET", "/v1/organizations/:org", status, &detail);
        assert_eq!(names(&detail["projects"]), ["web"], "not the other project");
        assert_eq!(
            detail["usage"],
            serde_json::json!({ "apps": 1, "projects": 2, "members": 2 })
        );
        assert_eq!(names(&w.get(projects, ben).await.1), ["web"]);
        let (status, project) = w.get("/v1/organizations/acme/projects/web", ben).await;
        documented::conforms(
            &doc,
            "GET",
            "/v1/organizations/:org/projects/:project",
            status,
            &project,
        );
        assert_eq!(names(&project["apps"]), ["store"]);
        for other in ["ops", "nothing"] {
            let path = format!("/v1/organizations/acme/projects/{other}");
            assert_eq!(w.get(&path, ben).await.0, 403, "{path}");
        }
        let api = serde_json::json!({ "name": "api", "organization": "acme", "project": "web" });
        assert_eq!(w.status("POST", "/v1/apps", ben, api.clone()).await, 201);
        let elsewhere =
            serde_json::json!({ "name": "x", "organization": "acme", "project": "ops" });
        assert_eq!(w.status("POST", "/v1/apps", ben, elsewhere).await, 403);
        // The organisation itself is not his: its projects, its members.
        let more = serde_json::json!({ "name": "more" });
        assert_eq!(w.status("POST", projects, ben, more).await, 403);
        assert_eq!(w.get("/v1/organizations/acme/members", ben).await.0, 403);
        let (_, me) = w.get("/v1/me", ben).await;
        assert_eq!(
            me["access"],
            serde_json::json!([{
                "role": "developer", "organization": "acme", "project": "web",
                "app": null, "app_name": null, "environment": null
            }])
        );
        let (status, members) = w.get("/v1/organizations/acme/members", ana).await;
        documented::conforms(
            &doc,
            "GET",
            "/v1/organizations/:org/members",
            status,
            &members,
        );
        assert_eq!(members[0]["email"], "ana@example.com");
        let (_, on_project) = w
            .get("/v1/organizations/acme/projects/web/access", ana)
            .await;
        assert_eq!(on_project[0]["email"], "ben@example.com");

        // Who has nothing there is refused, whether it exists or not; who
        // sees everything is told what does not exist.
        let guest = w.of(Role::Guest);
        for path in ["/v1/organizations/acme", "/v1/organizations/nothing"] {
            assert_eq!(w.get(path, guest).await.0, 403, "{path}");
        }
        assert_eq!(
            w.get("/v1/organizations/nothing", w.of(Role::Viewer))
                .await
                .0,
            404
        );
        assert_eq!(
            w.get("/v1/organizations/acme", w.of(Role::Viewer)).await.0,
            200
        );

        // An application comes in by who manages its access, and goes out.
        let to_web = serde_json::json!({ "organization": "acme", "project": "web" });
        let place = "/v1/apps/shop/project";
        assert_eq!(w.status("PUT", place, ana, to_web.clone()).await, 403);
        assert_eq!(
            w.status("PUT", place, w.of(Role::Developer), to_web.clone())
                .await,
            403
        );
        let (status, placed) = w.call("PUT", place, admin, to_web).await;
        documented::conforms(&doc, "PUT", "/v1/apps/:id/project", status, &placed);
        assert_eq!(
            names(&w.get("/v1/apps", ben).await.1),
            ["api", "shop", "store"]
        );
        // Nothing with applications is deleted.
        assert_eq!(w.status("DELETE", gone, admin, none.clone()).await, 409);
        let web = "/v1/organizations/acme/projects/web";
        assert_eq!(w.status("DELETE", web, ana, none.clone()).await, 409);
        assert_eq!(w.status("DELETE", web, ben, none.clone()).await, 403);
        assert_eq!(w.status("DELETE", place, ben, none.clone()).await, 403);
        assert_eq!(w.status("DELETE", place, ana, none.clone()).await, 204);
        assert_eq!(w.get("/v1/apps/shop", ana).await.0, 403, "out of her reach");
        assert_eq!(w.status("DELETE", place, admin, none.clone()).await, 404);

        // Taken back, a role gives nothing more; all of it is in the log.
        assert_eq!(w.status("DELETE", on_web, ana, none.clone()).await, 204);
        assert_eq!(w.status("DELETE", on_web, ana, none.clone()).await, 404);
        assert_eq!(w.get("/v1/apps", ben).await.0, 403);
        // Taken out of the organisation, nothing given in it is left: not
        // the role on a project, not the one on an application.
        let developer = serde_json::json!({ "role": "developer" });
        assert_eq!(w.status("PUT", on_web, ana, developer.clone()).await, 200);
        let on_store = "/v1/apps/store/access/ben@example.com";
        assert_eq!(w.status("PUT", on_store, ana, developer).await, 200);
        let member = "/v1/organizations/acme/members/ben@example.com";
        assert_eq!(w.status("DELETE", member, ana, none.clone()).await, 204);
        assert!(w.stores.grants().of_user(w.ben.0).await.unwrap().is_empty());
        assert_eq!(w.status("DELETE", member, ana, none.clone()).await, 404);
        assert_eq!(w.get("/v1/apps", ben).await.0, 403);
        let (_, entries) = w.get("/v1/audit?limit=500", w.of(Role::Owner)).await;
        let actions: Vec<_> = entries
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["action"].as_str().unwrap())
            .collect();
        for action in [
            "organization.create",
            "organization.update",
            "project.create",
            "access.give",
            "access.take",
            "app.move",
        ] {
            assert!(actions.contains(&action), "{action}: {actions:?}");
        }
        // Emptied, it goes, with what was given in it.
        for app in ["store", "api"] {
            let path = format!("/v1/apps/{app}?confirm={app}");
            assert_eq!(w.status("DELETE", &path, ana, none.clone()).await, 204);
        }
        assert_eq!(w.status("DELETE", web, ana, none.clone()).await, 204);
        let unconfirmed = "/v1/organizations/acme";
        assert_eq!(
            w.status("DELETE", unconfirmed, admin, none.clone()).await,
            400
        );
        assert_eq!(w.status("DELETE", gone, admin, none).await, 204);
        assert!(w.stores.grants().of_user(w.ana.0).await.unwrap().is_empty());
        assert_eq!(w.get("/v1/organizations", ana).await.0, 403);
    }

    #[tokio::test]
    async fn an_organisation_stays_within_its_quotas() {
        let w = world().await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, ana) = (w.of(Role::Admin), w.ana.1.as_str());
        acme(&w).await;
        let quotas = "/v1/organizations/acme/quotas";
        for wrong in [
            serde_json::json!({ "max_apps": 0 }),
            serde_json::json!({ "max_instances": 65 }),
            serde_json::json!({ "max_cats": 3 }),
        ] {
            assert_eq!(
                w.status("PUT", quotas, admin, wrong.clone()).await,
                400,
                "{wrong}"
            );
        }
        let limits = serde_json::json!({
            "max_apps": 1, "max_projects": 1, "max_members": 2, "max_instances": 2
        });
        let (status, limited) = w.call("PUT", quotas, admin, limits.clone()).await;
        documented::conforms(
            &doc,
            "PUT",
            "/v1/organizations/:org/quotas",
            status,
            &limited,
        );
        assert_eq!(limited["quotas"], limits);

        // One project, one application: the second of each is refused, and
        // no application is left behind.
        let projects = "/v1/organizations/acme/projects";
        let project = |name: &str| serde_json::json!({ "name": name });
        assert_eq!(w.status("POST", projects, ana, project("web")).await, 201);
        assert_eq!(w.status("POST", projects, ana, project("ops")).await, 409);
        let app = |name: &str| serde_json::json!({ "name": name, "organization": "acme", "project": "web" });
        assert_eq!(w.status("POST", "/v1/apps", ana, app("store")).await, 201);
        let (status, refused) = w.call("POST", "/v1/apps", ana, app("second")).await;
        assert_eq!(status, 409, "{refused}");
        assert!(
            refused["detail"]
                .as_str()
                .unwrap()
                .contains("1 applications at most")
        );
        assert_eq!(w.get("/v1/apps/second", admin).await.0, 404);
        let to_web = serde_json::json!({ "organization": "acme", "project": "web" });
        assert_eq!(
            w.status("PUT", "/v1/apps/shop/project", admin, to_web.clone())
                .await,
            409
        );

        // Two people: Ana and Ben, not a third.
        let role = serde_json::json!({ "role": "viewer" });
        let member = |email: &str| format!("/v1/organizations/acme/members/{email}");
        assert_eq!(
            w.status("PUT", &member("ben@example.com"), ana, role.clone())
                .await,
            200
        );
        assert_eq!(
            w.status("PUT", &member("guest@example.com"), ana, role.clone())
                .await,
            409
        );
        // Who is in changes role freely.
        let developer = serde_json::json!({ "role": "developer" });
        assert_eq!(
            w.status("PUT", &member("ben@example.com"), ana, developer)
                .await,
            200
        );

        // Closed for works, then open: who only looks does neither.
        let door = "/v1/apps/store/environments/production/closed";
        let said = serde_json::json!({ "message": " Back at noon. " });
        let (status, shut) = w.call("PUT", door, ana, said).await;
        assert_eq!((status, &shut["message"]), (200, &"Back at noon.".into()));
        let (_, seen) = w.get("/v1/apps/store", ana).await;
        assert_eq!(seen["environments"][0]["closed"], shut);
        let (_, seen) = w.get("/v1/apps/store/environments", ana).await;
        assert_eq!(seen[0]["closed"], shut);
        let long = serde_json::json!({ "message": "x".repeat(301) });
        assert_eq!(w.status("PUT", door, ana, long).await, 400);
        let none = serde_json::json!({});
        assert_eq!(w.status("DELETE", door, ana, none.clone()).await, 204);
        assert_eq!(w.status("DELETE", door, ana, none).await, 204);
        let (_, seen) = w.get("/v1/apps/store", ana).await;
        assert_eq!(seen["environments"][0]["closed"], Value::Null);

        // Its visitors asked for a password, then for none: neither by who
        // only looks, and it is never given back.
        let lock = "/v1/apps/store/environments/production/password";
        let short = serde_json::json!({ "password": "  abc12  " });
        assert_eq!(w.status("PUT", lock, ana, short).await, 400);
        let typed = serde_json::json!({ "password": "open sesame" });
        let (status, locked) = w.call("PUT", lock, ana, typed).await;
        assert_eq!(status, 200, "{locked}");
        for (path, at) in [
            ("/v1/apps/store", "/environments/0/locked_since"),
            ("/v1/apps/store/environments", "/0/locked_since"),
        ] {
            let (_, seen) = w.get(path, ana).await;
            assert_eq!(seen.pointer(at), Some(&locked["locked_since"]), "{path}");
        }
        let none = serde_json::json!({});
        assert_eq!(w.status("DELETE", lock, ana, none.clone()).await, 204);
        assert_eq!(w.status("DELETE", lock, ana, none).await, 204);
        let (_, seen) = w.get("/v1/apps/store", ana).await;
        assert_eq!(seen["environments"][0]["locked_since"], Value::Null);

        // The address that deploys it: shown once, another replaces it, and
        // whoever has it does nothing else.
        let hook = "/v1/apps/store/environments/production/hook";
        let none = serde_json::json!({});
        let (status, first) = w.call("PUT", hook, ana, none.clone()).await;
        assert_eq!(status, 201, "{first}");
        let (_, second) = w.call("PUT", hook, ana, none.clone()).await;
        let at = |made: &Value| format!("/v1/hooks/{}", made["token"].as_str().unwrap());
        for (path, status) in [
            (at(&first), 404),
            ("/v1/hooks/hxd_nothing".to_owned(), 404),
            // It has no repository yet, and says so.
            (at(&second), 400),
        ] {
            let called = w.client.post(&path).body("not { json").await;
            assert_eq!(called.status(), status, "{path}");
        }
        let (_, seen) = w.get("/v1/apps/store/environments", ana).await;
        assert_eq!(seen[0]["hook"]["since"], second["since"]);
        assert!(seen[0]["hook"]["used_at"].is_string(), "{seen}");
        assert!(!seen.to_string().contains("hxd_"), "{seen}");
        assert_eq!(w.status("DELETE", hook, ana, none.clone()).await, 204);
        assert_eq!(w.status("DELETE", hook, ana, none).await, 204);
        assert_eq!(w.client.post(&at(&second)).await.status(), 404);

        // No environment of its applications above two instances.
        let bounds = "/v1/apps/store/environments/production/bounds";
        let three = serde_json::json!({ "min_instances": 1, "max_instances": 3 });
        let (status, refused) = w.call("PUT", bounds, ana, three).await;
        assert_eq!(status, 409, "{refused}");
        let scale = "/v1/apps/store/environments/production/scale";
        let (status, refused) = w
            .call("POST", scale, ana, serde_json::json!({ "instances": 3 }))
            .await;
        assert_eq!(status, 400, "{refused}");
        assert!(
            refused["detail"].as_str().unwrap().contains("from 1 to 2"),
            "{refused}"
        );
        let two = serde_json::json!({ "min_instances": 1, "max_instances": 2 });
        assert_eq!(w.status("PUT", bounds, ana, two).await, 200);

        let (_, detail) = w.get("/v1/organizations/acme", ana).await;
        assert_eq!(
            detail["usage"],
            serde_json::json!({ "apps": 1, "projects": 1, "members": 2 })
        );
        // Without limits again, there is room.
        let (_, free) = w.call("PUT", quotas, admin, serde_json::json!({})).await;
        assert_eq!(free["quotas"]["max_apps"], Value::Null);
        assert_eq!(
            w.status("PUT", "/v1/apps/shop/project", admin, to_web)
                .await,
            200
        );
        assert_eq!(
            w.status("PUT", &member("guest@example.com"), ana, role)
                .await,
            200
        );
    }

    #[tokio::test]
    async fn people_join_an_organisation_with_an_invitation() {
        let w = world().await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (ana, ben) = (w.ana.1.as_str(), w.ben.1.as_str());
        acme(&w).await;
        let invitations = "/v1/organizations/acme/invitations";
        let invite = |email: &str, role: &str| serde_json::json!({ "email": email, "role": role });
        // By who manages the access of the organisation; never as owner.
        assert_eq!(
            w.status("POST", invitations, ben, invite("cy@example.com", "viewer"))
                .await,
            403
        );
        assert_eq!(
            w.status("POST", invitations, ana, invite("cy@example.com", "owner"))
                .await,
            400
        );
        assert_eq!(
            w.status("POST", invitations, ana, invite("nobody", "viewer"))
                .await,
            400
        );
        let (status, made) = w
            .call(
                "POST",
                invitations,
                ana,
                invite("Cy@Example.com", "developer"),
            )
            .await;
        assert_eq!(status, 201, "{made}");
        documented::conforms(
            &doc,
            "POST",
            "/v1/organizations/:org/invitations",
            201,
            &made,
        );
        let token = made["token"].as_str().unwrap().to_string();
        assert!(token.starts_with("hxi_"));
        let (status, waiting) = w.get(invitations, ana).await;
        documented::conforms(
            &doc,
            "GET",
            "/v1/organizations/:org/invitations",
            status,
            &waiting,
        );
        assert_eq!(waiting[0]["email"], "cy@example.com");
        assert!(!waiting.to_string().contains("token"), "{waiting}");

        // Who holds the token sees what it is, and makes their account.
        let public = |path: &'static str, body: Value| {
            let asked = w.client.post(path).json(&body);
            async move {
                let res = asked.await;
                let json: Value = serde_json::from_str(&res.text()).unwrap_or(Value::Null);
                (res.status().as_u16(), json)
            }
        };
        let with = |token: &str| serde_json::json!({ "token": token });
        let (status, look) = public("/v1/invitations/look", with(&token)).await;
        documented::conforms(&doc, "POST", "/v1/invitations/look", status, &look);
        assert_eq!(look["organization"], "acme");
        assert_eq!(look["title"], "Acme Corp");
        assert_eq!(
            (&look["role"], &look["has_account"]),
            (&"developer".into(), &false.into())
        );
        let wrong = format!("hxi_{}", "0".repeat(64));
        assert_eq!(public("/v1/invitations/look", with(&wrong)).await.0, 404);
        assert_eq!(public("/v1/invitations/accept", with(&token)).await.0, 400);
        let weak = serde_json::json!({ "token": token, "name": "Cy", "password": "short" });
        assert_eq!(public("/v1/invitations/accept", weak).await.0, 400);
        let join = serde_json::json!({ "token": token, "name": "Cy", "password": PASSWORD });
        let (status, joined) = public("/v1/invitations/accept", join.clone()).await;
        assert_eq!(status, 201, "{joined}");
        documented::conforms(&doc, "POST", "/v1/invitations/accept", 201, &joined);
        assert_eq!(
            joined["user"]["role"], "guest",
            "nothing on the installation"
        );
        assert_eq!(
            (&joined["organization"], &joined["role"]),
            (&"acme".into(), &"developer".into())
        );
        assert_eq!(public("/v1/invitations/accept", join).await.0, 404, "used");
        // The account signs in, and has what the organisation gives.
        let sign_in = serde_json::json!({ "email": "cy@example.com", "password": PASSWORD });
        let (status, signed) = public("/v1/auth/sign-in", sign_in).await;
        assert_eq!(status, 201);
        let cy = format!("Bearer {}", signed["token"].as_str().unwrap());
        assert_eq!(names(&w.get("/v1/organizations", &cy).await.1), ["acme"]);
        assert_eq!(w.get("/v1/users", &cy).await.0, 403);

        // Someone with an account signs in to accept, and only their own.
        let (_, made) = w
            .call(
                "POST",
                invitations,
                ana,
                invite("ben@example.com", "viewer"),
            )
            .await;
        let token = made["token"].as_str().unwrap().to_string();
        assert_eq!(
            public("/v1/invitations/look", with(&token)).await.1["has_account"],
            true
        );
        let join = serde_json::json!({ "token": token, "name": "Ben", "password": PASSWORD });
        assert_eq!(public("/v1/invitations/accept", join).await.0, 409);
        let accept = "/v1/invitations/accept";
        assert_eq!(
            w.status("POST", accept, "Bearer hxs_nothing", with(&token))
                .await,
            401
        );
        assert_eq!(
            w.status("POST", accept, ana, with(&token)).await,
            404,
            "not hers"
        );
        let (status, joined) = w.call("POST", accept, ben, with(&token)).await;
        assert_eq!(status, 200, "{joined}");
        documented::conforms(&doc, "POST", accept, 200, &joined);
        assert_eq!(joined["user"]["email"], "ben@example.com");
        assert_eq!(w.get("/v1/organizations/acme", ben).await.0, 200);
        assert_eq!(
            w.status("POST", accept, ben, with(&token)).await,
            404,
            "used"
        );

        // Withdrawn, a token opens nothing.
        let (_, made) = w
            .call(
                "POST",
                invitations,
                ana,
                invite("dee@example.com", "viewer"),
            )
            .await;
        let token = made["token"].as_str().unwrap().to_string();
        let one = format!("{invitations}/{}", made["id"]);
        assert_eq!(w.status("DELETE", &one, ben, Value::Null).await, 403);
        assert_eq!(w.status("DELETE", &one, ana, Value::Null).await, 204);
        assert_eq!(w.status("DELETE", &one, ana, Value::Null).await, 404);
        assert_eq!(public("/v1/invitations/look", with(&token)).await.0, 404);
        assert_eq!(w.get(invitations, ana).await.1, serde_json::json!([]));

        let (_, entries) = w
            .get("/v1/audit?action=invitation.", w.of(Role::Owner))
            .await;
        let actions: Vec<_> = entries
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["action"].as_str().unwrap())
            .collect();
        assert_eq!(
            actions,
            [
                "invitation.withdraw",
                "invitation.create",
                "invitation.accept",
                "invitation.create",
                "invitation.accept",
                "invitation.create",
            ]
        );
        assert!(!entries.to_string().contains("hxi_"), "no token in the log");
    }
}

mod audited {
    use hostrix_database::audit::archive::AuditArchive;
    use hostrix_database::audit::{Actor, AuditQuery};

    use super::*;

    #[test]
    fn every_route_says_what_it_leaves_in_the_audit_log() {
        let mut quiet = Vec::new();
        for spec in ROUTES {
            match (spec.method, spec.audit) {
                ("GET", Audit::Reads) => {}
                ("GET", other) => panic!("{} reads: {other:?}", spec.path),
                (_, Audit::Reads) => panic!("{} {} is not a GET", spec.method, spec.path),
                (_, Audit::Writes) => {}
                (_, Audit::Nothing(why) | Audit::Sometimes(why)) => {
                    assert!(why.len() >= 30, "{} {}: says why", spec.method, spec.path);
                    quiet.push(spec.path);
                }
            }
            // The route is found again from a path as it is asked.
            assert_eq!(
                route_of(spec.method, &concrete(spec.path)),
                Some(spec),
                "{} {}",
                spec.method,
                spec.path
            );
        }
        // Each route that may change something without an entry is known:
        // one more is a decision, not an oversight.
        assert_eq!(
            quiet,
            [
                "/v1/setup/look",
                "/v1/auth/oidc/start",
                "/v1/me/totp/setup",
                "/v1/me/push/test",
                "/v1/invitations/look",
                "/v1/capacity/simulate",
                "/v1/apps/:id/executions",
                "/v1/apps/:id/placement",
                "/v1/events/ticket",
                "/v1/webhooks/github",
                "/v1/github/connect",
            ]
        );
        assert_eq!(route_of("GET", "/v1/nothing"), None);
        assert_eq!(route_of("PUT", "/v1/audit"), None);
        assert_eq!(
            route_of("get", "/v1/audit/integrity/").map(|r| r.path),
            Some("/v1/audit/integrity")
        );
        assert_eq!(route_of("GET", "/v1/apps//secrets"), None);
    }

    #[tokio::test]
    async fn what_each_route_leaves_is_said_in_the_description() {
        let (_dir, client, _roles) = client_with_every_role().await;
        let doc: Value = client.get(openapi::PATH).await.json();
        let of = |path: &str, method: &str| doc["paths"][path][method].clone();
        assert_eq!(of("/v1/apps", "post")["x-hostrix-audit"], "always");
        assert_eq!(of("/v1/apps", "get")["x-hostrix-audit"], Value::Null);
        let look = of("/v1/invitations/look", "post");
        assert_eq!(look["x-hostrix-audit"], "never");
        assert!(
            look["x-hostrix-audit-note"]
                .as_str()
                .unwrap()
                .contains("only reads")
        );
        let hook = of("/v1/webhooks/github", "post");
        assert_eq!(hook["x-hostrix-audit"], "sometimes");
        assert!(
            hook["x-hostrix-audit-note"]
                .as_str()
                .unwrap()
                .contains("github.push")
        );
        // Who may call it is still said beside.
        assert_eq!(
            of("/v1/apps", "post")["x-hostrix-permission"],
            "manage_apps"
        );
    }

    #[tokio::test]
    async fn a_change_its_route_forgot_is_written_all_the_same() {
        let (_dir, state, _roles) = state_with_every_role().await;
        let spec = route_of("POST", "/v1/apps").unwrap();
        let before = state.stores.audit().head().await.unwrap().seq;
        unaudited_change(
            &state.stores,
            spec,
            "/v1/apps",
            Some("203.0.113.7".into()),
            201,
        )
        .await;
        let log = state
            .stores
            .audit()
            .list(&AuditQuery::default())
            .await
            .unwrap();
        assert_eq!(log[0].seq, before + 1);
        assert_eq!(log[0].action, "api.change");
        assert_eq!(log[0].actor(), Actor::System("api".into()));
        assert_eq!(log[0].target.as_deref(), Some("POST /v1/apps"));
        assert_eq!(log[0].ip.as_deref(), Some("203.0.113.7"));
        assert_eq!(log[0].details, r#"{"route":"/v1/apps","status":201}"#);
    }

    #[tokio::test]
    async fn the_log_is_checked_whole_and_against_its_copy() {
        let (dir, mut state, roles) = state_with_every_role().await;
        let token = |role: Role| roles.iter().find(|(r, _)| *r == role).unwrap().1.clone();
        let stores = state.stores.clone();
        let archive = AuditArchive::new(dir.path().join("backups/audit"));
        state.audit_copy = Some(archive.clone());
        let with_copy = TestClient::new(app(state));
        let doc: Value = with_copy.get(openapi::PATH).await.json();
        let check = async |client: &TestClient| {
            let res = client
                .get("/v1/audit/integrity")
                .header("authorization", &token(Role::Owner))
                .await;
            assert_eq!(res.status(), 200);
            let found: Value = res.json();
            documented::conforms(&doc, "GET", "/v1/audit/integrity", 200, &found);
            found
        };

        // Nothing copied yet: the chain alone is read.
        let entries = stores.audit().head().await.unwrap().seq;
        assert!(entries > 0, "accounts made and signed in");
        let found = check(&with_copy).await;
        assert_eq!(found["intact"], true, "{found}");
        assert_eq!(found["entries"], entries);
        assert_eq!(found["head"]["seq"], entries);
        assert_eq!(found["copy"]["entries"], 0);
        assert_eq!(found["copy"]["started"], Value::Null);

        // Copied: the log is the one of its copy, which may be behind.
        archive.sync(stores.audit()).await.unwrap();
        let made = with_copy
            .post("/v1/apps")
            .header("authorization", &token(Role::Owner))
            .json(&serde_json::json!({ "name": "shop" }))
            .await;
        assert_eq!(made.status(), 201);
        let found = check(&with_copy).await;
        assert_eq!(found["intact"], true, "{found}");
        assert_eq!(found["entries"], entries + 1);
        assert_eq!(found["copy"]["entries"], entries);
        assert_eq!(found["copy"]["head"]["seq"], entries);
        assert!(found["copy"]["started"].is_string(), "{found}");
        assert_eq!(found["problems"], serde_json::json!([]));

        // Without a copy (a server that keeps none), the chain alone.
        let mut alone = ApiState::new(stores.clone());
        alone.rate_limit = (10_000, 10_000);
        let found = check(&TestClient::new(app(alone))).await;
        assert_eq!(
            (&found["intact"], &found["copy"]),
            (&Value::Bool(true), &Value::Null)
        );

        // The copy says something else than the log: said, not an error.
        let file = archive.files().unwrap()[0].clone();
        let text = std::fs::read_to_string(&file).unwrap();
        let other: String = text.lines().skip(1).map(|l| format!("{l}\n")).collect();
        std::fs::write(&file, other).unwrap();
        let found = check(&with_copy).await;
        assert_eq!(found["intact"], false, "{found}");
        assert_eq!(found["copy"], Value::Null);
        assert_eq!(found["entries"], entries + 1, "the chain itself is whole");
        let problems = found["problems"].as_array().unwrap();
        assert_eq!(problems.len(), 1, "{found}");
        assert!(
            problems[0]
                .as_str()
                .unwrap()
                .contains("the copy of the audit log is broken"),
            "{found}"
        );

        // Reading the audit is not for everyone.
        for (role, allowed) in [(Role::Developer, false), (Role::Security, true)] {
            let res = with_copy
                .get("/v1/audit/integrity")
                .header("authorization", &token(role))
                .await;
            assert_eq!(res.status() == 200, allowed, "{role:?}");
        }
    }
}

mod tenants;

mod push;

mod between_apps {
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, Ordering};

    use hostrix_database::audit::AuditQuery;
    use hostrix_database::stores::NewApp;
    use hostrix_network::{Network, Reach, Segmenter, ServicePorts};

    use super::*;

    /// Stands for the agent: keeps what it is told, or does not answer.
    #[derive(Debug, Default)]
    struct Agent {
        told: std::sync::Mutex<Vec<Vec<Reach>>>,
        down: AtomicBool,
    }

    #[async_trait::async_trait]
    impl Segmenter for Agent {
        async fn segment(&self, apps: &[Reach]) -> HostrixResult<()> {
            if self.down.load(Ordering::SeqCst) {
                return Err(HostrixError::Unavailable(
                    "hostrix-agent does not answer on /run/hostrix/units.sock".into(),
                ));
            }
            self.told.lock().unwrap().push(apps.to_vec());
            Ok(())
        }
    }

    #[tokio::test]
    async fn an_application_reaches_another_once_both_sides_agree() {
        let (_dir, mut state, sessions) = state_with_every_role().await;
        let auth = |role: Role| sessions.iter().find(|(r, _)| *r == role).unwrap().1.clone();
        let stores = state.stores.clone();
        let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
        let api = stores.apps().create(NewApp::new("api")).await.unwrap().id;
        let agent = Arc::new(Agent::default());
        let network = Network::new(
            ServicePorts::in_memory(23620..=23629),
            vec!["127.0.0.1".parse().unwrap()],
        )
        .restricted(Some(agent.clone()));
        let api_port = network.expose(api, "api", Vec::new()).await.unwrap();
        let shop_port = network.expose(shop, "shop", Vec::new()).await.unwrap();
        network.enforce().await.unwrap();
        state.network = Some(network.clone());
        // Someone who manages the shop alone, and someone the API alone.
        let ana = signed_as(&state, "ana@example.com", Role::Guest).await;
        let bob = signed_as(&state, "bob@example.com", Role::Guest).await;
        stores
            .grants()
            .give(ana.0, Role::Developer, shop, None, None)
            .await
            .unwrap();
        stores
            .grants()
            .give(bob.0, Role::Developer, api, None, None)
            .await
            .unwrap();
        let client = TestClient::new(app(state));
        let doc: Value = client.get(openapi::PATH).await.json();
        let reaches = "/v1/apps/:id/network/reaches/:other";
        let reached_by = "/v1/apps/:id/network/reached-by/:other";

        // Nothing was given: the shop reaches only itself.
        let shown = client
            .get("/v1/apps/shop/network")
            .header("authorization", &auth(Role::Viewer))
            .await;
        assert_eq!(shown.status(), 200);
        let body: Value = shown.json();
        documented::conforms(&doc, "GET", "/v1/apps/:id/network", 200, &body);
        assert_eq!(body["between_apps"], "restricted");
        assert_eq!(body["enforced"], true);
        assert_eq!(body["service_port"], shop_port);
        assert_eq!(body["variable"], "HOSTRIX_SERVICE_SHOP");
        assert_eq!(body["reaches"], serde_json::json!([]));
        assert!(!network.reaches(shop, api));

        // Managing one side is not enough: who manages the shop does not
        // open the API to it, nor does who manages the API alone.
        let put = |from: &str, to: &str, auth: &str| {
            client
                .put(&format!("/v1/apps/{from}/network/reaches/{to}"))
                .header("authorization", auth)
        };
        assert_eq!(put("shop", "api", &ana.1).await.status(), 403);
        assert_eq!(put("shop", "api", &bob.1).await.status(), 403);
        // What does not exist is refused alike: nothing is learnt of it.
        assert_eq!(put("shop", "nothing", &ana.1).await.status(), 403);
        assert_eq!(put("shop", "api", &auth(Role::Viewer)).await.status(), 403);
        assert!(!network.reaches(shop, api));

        // Someone who manages both.
        let dev = auth(Role::Developer);
        let allowed = put("shop", "api", &dev).await;
        assert_eq!(allowed.status(), 200);
        let body: Value = allowed.json();
        documented::conforms(&doc, "PUT", reaches, 200, &body);
        assert_eq!(body["reaches"][0]["name"], "api");
        assert_eq!(body["pending"], Value::Null);
        assert!(network.reaches(shop, api) && !network.reaches(api, shop));
        // The agent was told at once which ports the shop reaches.
        let told = agent.told.lock().unwrap().last().cloned().unwrap();
        let of_shop = told.iter().find(|r| r.app == shop).unwrap();
        assert_eq!(of_shop.reach, BTreeSet::from([api_port, shop_port]));
        let of_api = told.iter().find(|r| r.app == api).unwrap();
        assert_eq!(of_api.reach, BTreeSet::from([api_port]));
        // Seen from the other side.
        let seen: Value = client
            .get("/v1/apps/api/network")
            .header("authorization", &bob.1)
            .await
            .json();
        assert_eq!(seen["reached_by"][0]["name"], "shop");
        assert_eq!(seen["reaches"], serde_json::json!([]));
        // Twice is once; itself, nothing to allow; nothing, not found.
        assert_eq!(put("shop", "api", &dev).await.status(), 200);
        assert_eq!(stores.links().all().await.unwrap().len(), 1);
        let itself = put("shop", "shop", &dev).await;
        assert_eq!(itself.status(), 400);
        let nothing = put("shop", "nothing", &dev).await;
        assert_eq!(nothing.status(), 404);

        // Who manages the API closes it to the shop, without managing the
        // shop; who manages the shop alone does not decide for the API.
        let close = |app: &str, from: &str, auth: &str| {
            client
                .delete(&format!("/v1/apps/{app}/network/reached-by/{from}"))
                .header("authorization", auth)
        };
        assert_eq!(close("api", "shop", &ana.1).await.status(), 403);
        let closed = close("api", "shop", &bob.1).await;
        assert_eq!(closed.status(), 200);
        let body: Value = closed.json();
        documented::conforms(&doc, "DELETE", reached_by, 200, &body);
        assert_eq!(body["reached_by"], serde_json::json!([]));
        assert!(!network.reaches(shop, api));
        let told = agent.told.lock().unwrap().last().cloned().unwrap();
        let of_shop = told.iter().find(|r| r.app == shop).unwrap();
        assert_eq!(of_shop.reach, BTreeSet::from([shop_port]));
        let again = close("api", "shop", &bob.1).await;
        assert_eq!(again.status(), 404);
        // No link and no such application are answered alike: who manages
        // one side learns nothing of the applications they do not see.
        let nothing = close("api", "nothing", &bob.1).await;
        assert_eq!(nothing.status(), 404);
        let said = |body: Value, name: &str| body.to_string().replace(name, "<other>");
        assert_eq!(said(again.json(), "shop"), said(nothing.json(), "nothing"));

        // From the side that connects; and an agent that does not answer
        // is said, the link kept all the same.
        assert_eq!(put("shop", "api", &dev).await.status(), 200);
        agent.down.store(true, Ordering::SeqCst);
        let denied = client
            .delete("/v1/apps/shop/network/reaches/api")
            .header("authorization", &ana.1)
            .await;
        assert_eq!(denied.status(), 200);
        let body: Value = denied.json();
        documented::conforms(&doc, "DELETE", reaches, 200, &body);
        assert!(
            body["pending"]
                .as_str()
                .unwrap()
                .contains("does not answer"),
            "{body}"
        );
        assert_eq!(body["reaches"], serde_json::json!([]));
        assert_eq!(body["enforced"], false, "the rules no longer follow");
        assert!(stores.links().all().await.unwrap().is_empty());
        // What the application learns follows at once, whatever the agent.
        assert!(!network.reaches(shop, api));
        agent.down.store(false, Ordering::SeqCst);

        // Each change is in the audit log, on the application it is about.
        let entries = stores.audit().list(&AuditQuery::default()).await.unwrap();
        let about: Vec<(String, String)> = entries
            .iter()
            .filter(|e| e.action.starts_with("app.network."))
            .map(|e| (e.action.clone(), e.target.clone().unwrap_or_default()))
            .collect();
        let count = |action: &str, target: &str| {
            about
                .iter()
                .filter(|(a, t)| a == action && t == target)
                .count()
        };
        assert_eq!(count("app.network.allow", "shop"), 3);
        assert_eq!(count("app.network.deny", "api"), 1);
        assert_eq!(count("app.network.deny", "shop"), 1);
    }

    #[tokio::test]
    async fn open_the_links_are_kept_and_change_nothing() {
        let (_dir, mut state, sessions) = state_with_every_role().await;
        let owner = sessions
            .iter()
            .find(|(r, _)| *r == Role::Owner)
            .unwrap()
            .1
            .clone();
        let stores = state.stores.clone();
        let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
        let api = stores.apps().create(NewApp::new("api")).await.unwrap().id;
        let network = Network::new(
            ServicePorts::in_memory(23630..=23639),
            vec!["127.0.0.1".parse().unwrap()],
        );
        state.network = Some(network.clone());
        let client = TestClient::new(app(state));
        assert!(network.reaches(shop, api));
        let allowed = client
            .put("/v1/apps/shop/network/reaches/api")
            .header("authorization", &owner)
            .await;
        assert_eq!(allowed.status(), 200);
        let body: Value = allowed.json();
        assert_eq!(body["between_apps"], "open");
        assert_eq!(body["enforced"], false);
        assert_eq!(body["service_port"], Value::Null);
        assert_eq!(body["reaches"][0]["name"], "api");
        assert_eq!(body["pending"], Value::Null);
        // Kept for the day the applications are kept apart.
        assert!(stores.links().allowed(shop, api).await.unwrap());
    }
}

/// Costs nothing.
struct Free;

#[async_trait::async_trait]
impl hostrix_contracts::usage::Costing for Free {
    async fn price(
        &self,
        _: &str,
        _: hostrix_contracts::usage::Quantities,
    ) -> HostrixResult<Option<hostrix_contracts::usage::Cost>> {
        Ok(None)
    }

    async fn spent(
        &self,
        _: chrono::DateTime<chrono::Utc>,
    ) -> HostrixResult<Vec<hostrix_contracts::usage::Spent>> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn what_is_recommended_is_seen_by_who_may_and_approved_by_who_may() {
    use hostrix_database::models::InstancePeak;
    use hostrix_database::stores::NewApp;

    /// A server of 8 GiB, nothing of it used.
    struct Measured;
    impl hostrix_metrics::Probe for Measured {
        fn host(&mut self, data: &std::path::Path) -> hostrix_metrics::HostSample {
            hostrix_metrics::HostSample {
                memory_total: 8 << 30,
                ..Quiet.host(data)
            }
        }
        fn processes(
            &mut self,
            pids: &[u32],
        ) -> std::collections::HashMap<u32, hostrix_metrics::ProcessUse> {
            Quiet.processes(pids)
        }
    }

    const MIB: i64 = 1 << 20;
    let (dir, mut state, roles) = state_with_every_role().await;
    let stores = state.stores.clone();
    let bus = Arc::clone(&state.events);
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let other = stores.apps().create(NewApp::new("other")).await.unwrap().id;
    let production = stores.environments().production(shop).await.unwrap();
    let (ana, hers) = signed_as(&state, "ana@example.com", Role::Guest).await;
    let grants = stores.grants();
    grants
        .give(ana, Role::Developer, other, None, None)
        .await
        .unwrap();
    let without = TestClient::new(app(ApiState::new(stores.clone())));
    let instances = hostrix_runtime::Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        hostrix_events::EventBus::new(16, 16),
        Arc::new(ManualClock::default()),
    );
    let measured = Box::new(Measured);
    let metrics = hostrix_metrics::Metrics::new(measured, instances, None, None, dir.path());
    let metrics = Arc::new(metrics.with_history(stores.clone(), 100_000));
    metrics.sample().await;
    let advisor = Arc::new(hostrix_healing::Advisor {
        stores: stores.clone(),
        metrics: Some(metrics),
        instances: None,
        nodes: None,
        costs: Arc::new(Free),
        events: bus.clone(),
        valid: chrono::Duration::days(7),
        deciding: tokio::sync::Mutex::default(),
    });
    state.advisor = Some(Arc::clone(&advisor));
    let client = TestClient::new(app(state));
    let doc: Value = client.get(openapi::PATH).await.json();
    let (viewer, dev, admin) = (&roles[0].1, &roles[1].1, &roles[2].1);

    let build = stores.builds().create(shop, &"a".repeat(40)).await.unwrap();
    stores.builds().start(build.id).await.unwrap();
    let artifact = Artifact {
        build: build.id,
        location: "shop:1".into(),
        sha256: "0".repeat(64),
        mode: ExecutionMode::Container,
        start_command: None,
    };
    let builds = stores.builds();
    builds.finish(build.id, Ok(&artifact)).await.unwrap();
    let config = serde_json::json!({
        "schema": 1, "artifact": artifact, "mode": "container", "mode_decided_by": "server",
        "mode_reasons": [], "stack": "go", "framework": null, "port": null,
        "instances": 1, "health": null,
        "limits": {"cpu_millis": 150, "memory_mib": 1024, "timeout_secs": null},
        "env": {}, "secrets": [], "volumes": [], "commit": "a".repeat(40), "branch": "main"
    });
    let releases = stores.releases();
    let release = releases
        .create(production.id, build.id, &config)
        .await
        .unwrap();
    let environments = stores.environments();
    environments
        .set_current_release(production.id, release.id)
        .await
        .unwrap();
    let this_hour = hostrix_metrics::usage::hour_of(stores.now());
    let measured = async |days: i64, memory: i64| {
        for hours_ago in 0..days * 24 {
            let hour = this_hour - chrono::Duration::hours(hours_ago);
            let peak = InstancePeak {
                samples: 1,
                instance_samples: 1,
                instances_max: 1,
                cpu_milli_sum: 40,
                cpu_milli_peak: 100,
                memory_sum: memory / 2 * MIB,
                memory_peak: memory * MIB,
                ..InstancePeak::nothing(shop, production.id, hour)
            };
            stores.peaks().add(&peak).await.unwrap();
        }
    };
    measured(9, 100).await;
    assert_eq!(advisor.look().await.unwrap(), 1);

    let get = |path: &str, who: &str| client.get(path).header("authorization", who);
    let res = get("/v1/recommendations", viewer).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let all: Value = res.json();
    documented::conforms(&doc, "GET", "/v1/recommendations", 200, &all);
    let one = &all[0];
    assert_eq!(
        (&one["kind"], &one["state"]),
        (&"oversized".into(), &"open".into())
    );
    assert_eq!(
        (&one["needs"], &one["answerable"]),
        (&"deploy".into(), &false.into())
    );
    assert_eq!(
        (&one["action"]["do"], &one["action"]["memory_mib"]),
        (&"scale".into(), &144.into())
    );
    assert!(one["monthly_cost"].is_null(), "nothing has a price");
    let path = format!("/v1/recommendations/{}", one["id"]);
    let waits: Value = get("/v1/approvals", dev).await.json();
    documented::conforms(&doc, "GET", "/v1/approvals", 200, &waits);
    assert_eq!(
        (&waits[0]["answer"], &waits[0]["conditions"]),
        (&path.as_str().into(), &one["conditions"])
    );
    let waits: Value = get("/v1/approvals", viewer).await.json();
    assert_eq!(waits, serde_json::json!([]), "a viewer answers nothing");
    // Another application's: it is not there.
    let hidden: Value = get("/v1/recommendations?state=all", &hers).await.json();
    assert_eq!(hidden, serde_json::json!([]));
    assert_eq!(get(&path, &hers).await.status(), 404);
    assert_eq!(
        get("/v1/recommendations?state=x", viewer).await.status(),
        400
    );
    assert_eq!(get("/v1/recommendations/x", viewer).await.status(), 400);

    let answer =
        |who: &str, body: Value| client.post(&path).header("authorization", who).json(&body);
    let mut yes = serde_json::json!({ "decision": "approve", "conditions": one["conditions"] });
    assert_eq!(answer(&hers, yes.clone()).await.status(), 404);
    assert_eq!(answer(viewer, yes.clone()).await.status(), 403);
    let nothing_read = serde_json::json!({ "decision": "approve" });
    assert_eq!(answer(dev, nothing_read).await.status(), 400);
    let long = serde_json::json!({ "decision": "refuse", "note": "x".repeat(501) });
    assert_eq!(answer(dev, long).await.status(), 400);
    // What it takes changed since it was read.
    measured(1, 300).await;
    assert_eq!(answer(dev, yes.clone()).await.status(), 409);
    let now: Value = get(&path, dev).await.json();
    documented::conforms(&doc, "GET", "/v1/recommendations/:id", 200, &now);
    assert_eq!(now["answerable"], true);
    yes["conditions"] = now["conditions"].clone();
    yes["note"] = "  seen with Bo ".into();
    let res = answer(dev, yes.clone()).await;
    assert_eq!(res.status(), 202, "{}", res.text());
    let applying: Value = res.json();
    documented::conforms(&doc, "POST", "/v1/recommendations/:id", 202, &applying);
    assert_eq!(
        (&applying["state"], &applying["note"]),
        (&"applying".into(), &"seen with Bo".into())
    );
    assert_eq!(answer(dev, yes).await.status(), 409, "once");
    let (events, _) = bus.replay_and_subscribe(hostrix_events::Filter::default());
    let scales = events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::ScaleRequested { .. }));
    assert_eq!(scales.count(), 1);
    let kept = stores.audit().list(&Default::default()).await.unwrap();
    let kept: Vec<_> = kept
        .iter()
        .filter(|e| e.action == "recommendation.answer")
        .collect();
    assert_eq!(kept.len(), 1, "what was refused changed nothing");
    assert_eq!(kept[0].app, Some(shop));
    // Who is told that something changed: who could read it.
    let change = events
        .iter()
        .find(|e| matches!(e.kind, EventKind::RecommendationChanged { .. }));
    assert!(change.is_some());

    let route = "/v1/apps/:id/environments/:env/forecast";
    let forecast = "/v1/apps/shop/environments/production/forecast";
    let outlook: Value = get(forecast, viewer).await.json();
    documented::conforms(&doc, "GET", route, 200, &outlook);
    assert_eq!(
        (&outlook[0]["setting"], &outlook[0]["limit"]),
        (&"memory_mib".into(), &1024.into())
    );
    assert!(
        outlook[0]["days"].as_array().unwrap().len() >= 7,
        "{outlook}"
    );
    assert_eq!(get(forecast, &hers).await.status(), 403);

    let route = "/v1/apps/:id/environments/:env/estimate";
    let estimate = |query: &str, who: &str| {
        get(
            &format!("/v1/apps/shop/environments/production/estimate{query}"),
            who,
        )
    };
    let res = estimate("?instances=2&memory_mib=512", viewer).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let made: Value = res.json();
    documented::conforms(&doc, "GET", route, 200, &made);
    assert_eq!(
        (&made["measured"], &made["currency"]),
        (&true.into(), &Value::Null)
    );
    assert_eq!(made["wanted"]["cpu_millis"], 150, "as it is");
    for wrong in ["?instances=0", "?memory_mib=1", "?cpu_millis=2", "?cpus=2"] {
        assert_eq!(estimate(wrong, viewer).await.status(), 400, "{wrong}");
    }

    let route = "/v1/capacity/simulate";
    let simulate =
        |who: &str, body: Value| client.post(route).header("authorization", who).json(&body);
    let more = serde_json::json!({
        "add": [{"count": 2, "memory_mib": 4096, "cpu_millis": 4000, "labels": {"region": "eu"}}],
        "place": {"instances": 3, "memory_mib": 2048, "spread": "node", "regions": ["eu"]},
    });
    assert_eq!(simulate(dev, more.clone()).await.status(), 403);
    let res = simulate(admin, more).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let then: Value = res.json();
    documented::conforms(&doc, "POST", route, 200, &then);
    assert_eq!(
        (&then["placed"]["fits"], &then["placed"]["more"]),
        (&true.into(), &1.into())
    );
    for wrong in [
        serde_json::json!({}),
        serde_json::json!({ "lose": ["n9"] }),
        serde_json::json!({ "place": { "instances": 0, "memory_mib": 1 } }),
    ] {
        assert_eq!(
            simulate(admin, wrong.clone()).await.status(),
            400,
            "{wrong}"
        );
    }

    // A server that recommends nothing says so.
    let get = |path: &str| without.get(path).header("authorization", viewer);
    assert_eq!(get(forecast).await.status(), 503);
    assert_eq!(
        get("/v1/recommendations").await.status(),
        200,
        "what was found stays"
    );
}

#[tokio::test]
async fn an_environment_given_too_much_is_advised_and_scaled_only_when_asked() {
    use hostrix_database::models::InstancePeak;
    use hostrix_database::stores::NewApp;

    const MIB: i64 = 1 << 20;
    let (dir, mut state, roles) = state_with_every_role().await;
    let stores = state.stores.clone();
    let bus = Arc::clone(&state.events);
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let other = stores.apps().create(NewApp::new("other")).await.unwrap().id;
    let production = stores.environments().production(shop).await.unwrap();
    stores.environments().create(shop, "staging").await.unwrap();
    let (ana, hers) = signed_as(&state, "ana@example.com", Role::Guest).await;
    stores
        .grants()
        .give(ana, Role::Viewer, other, None, None)
        .await
        .unwrap();
    let without = TestClient::new(app(ApiState::new(stores.clone())));
    let instances = hostrix_runtime::Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        hostrix_events::EventBus::new(16, 16),
        Arc::new(ManualClock::default()),
    );
    state.metrics = Some(Arc::new(
        hostrix_metrics::Metrics::new(Box::new(Quiet), instances, None, None, dir.path())
            .with_history(stores.clone(), 30),
    ));
    let client = TestClient::new(app(state));
    let doc: Value = client.get(openapi::PATH).await.json();
    let (viewer, dev) = (&roles[0].1, &roles[1].1);

    // Production runs three instances given 1024 MiB and a whole CPU each.
    let build = stores.builds().create(shop, &"a".repeat(40)).await.unwrap();
    stores.builds().start(build.id).await.unwrap();
    let artifact = Artifact {
        build: build.id,
        location: "shop:1".into(),
        sha256: "0".repeat(64),
        mode: ExecutionMode::Container,
        start_command: None,
    };
    stores
        .builds()
        .finish(build.id, Ok(&artifact))
        .await
        .unwrap();
    let config = |instances: u16, memory_mib: u32, cpu_millis: u32| {
        serde_json::json!({
            "schema": 1, "artifact": artifact, "mode": "container", "mode_decided_by": "server",
            "mode_reasons": [], "stack": "go", "framework": null, "port": null,
            "instances": instances, "health": null,
            "limits": {"cpu_millis": cpu_millis, "memory_mib": memory_mib, "timeout_secs": null},
            "env": {}, "secrets": [], "volumes": [], "commit": "a".repeat(40), "branch": "main"
        })
    };
    let run = async |config: Value| {
        let release = stores
            .releases()
            .create(production.id, build.id, &config)
            .await
            .unwrap();
        stores
            .environments()
            .set_current_release(production.id, release.id)
            .await
            .unwrap();
    };
    let advice = |environment: &str, query: &str, as_who: &str| {
        client
            .get(&format!(
                "/v1/apps/shop/environments/{environment}/advice{query}"
            ))
            .header("authorization", as_who)
    };
    let apply = |environment: &str, advice: &str, as_who: &str| {
        client
            .post(&format!(
                "/v1/apps/shop/environments/{environment}/advice/apply"
            ))
            .header("authorization", as_who)
            .json(&serde_json::json!({ "advice": advice }))
    };

    // Nothing runs yet: said so, nothing advised, nothing to apply.
    let res = advice("production", "", viewer).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let idle: Value = res.json();
    documented::conforms(
        &doc,
        "GET",
        "/v1/apps/:id/environments/:env/advice",
        200,
        &idle,
    );
    assert_eq!(idle["note"], "nothing runs in this environment");
    assert_eq!(idle["changes"], serde_json::json!([]));
    assert_eq!(apply("production", "x", dev).await.status(), 409);

    run(config(3, 1024, 1000)).await;
    // Two days measured: no instance over 141 MiB and 260 thousandths.
    let this_hour = hostrix_metrics::usage::hour_of(stores.now());
    let measured = |hours_ago: i64| InstancePeak {
        samples: 4,
        instance_samples: 12,
        instances_max: 3,
        cpu_milli_sum: 12 * 40,
        cpu_milli_peak: 260,
        memory_sum: 12 * 80 * MIB,
        memory_peak: 141 * MIB,
        ..InstancePeak::nothing(
            shop,
            production.id,
            this_hour - chrono::Duration::hours(hours_ago),
        )
    };
    // A few hours are too little to advise anything.
    for hours_ago in 0..5 {
        stores.peaks().add(&measured(hours_ago)).await.unwrap();
    }
    let young: Value = advice("production", "", viewer).await.json();
    assert_eq!(
        (&young["enough"], &young["observed"]["hours"]),
        (&false.into(), &5.into()),
        "{young}"
    );
    assert_eq!(young["changes"], serde_json::json!([]));
    assert_eq!(
        young["note"],
        "5 hour(s) measured, 24 needed before anything is proposed"
    );
    assert_eq!(apply("production", "x", dev).await.status(), 409);
    for hours_ago in 5..48 {
        stores.peaks().add(&measured(hours_ago)).await.unwrap();
    }
    // Only the days asked for are looked at.
    let day: Value = advice("production", "?days=1", viewer).await.json();
    assert_eq!(day["observed"]["hours"], 24);
    let res = advice("production", "", viewer).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let read: Value = res.json();
    documented::conforms(
        &doc,
        "GET",
        "/v1/apps/:id/environments/:env/advice",
        200,
        &read,
    );
    assert_eq!(
        (&read["app"], &read["environment"], &read["days"]),
        (&"shop".into(), &"production".into(), &7.into())
    );
    assert_eq!(read["id"], "3x1024m/1000c>3x192m/350c");
    assert_eq!(
        (
            &read["enough"],
            &read["over_allocated"],
            &read["autoscaled"]
        ),
        (&true.into(), &true.into(), &false.into())
    );
    assert_eq!(
        read["observed"],
        serde_json::json!({
            "hours": 48, "samples": 192, "instances_max": 3, "memory_peak_mib": 141,
            "memory_avg_mib": 80, "cpu_peak_millis": 260, "cpu_avg_millis": 40
        })
    );
    assert_eq!(
        read["proposed"],
        serde_json::json!({ "instances": 3, "memory_mib": 192, "cpu_millis": 350 })
    );
    assert_eq!(
        read["saving"],
        serde_json::json!({ "memory_mib": 2496, "cpu_millis": 1950 })
    );
    assert_eq!(read["changes"][0]["finding"], "over_allocated");
    assert!(
        read["changes"][0]["why"]
            .as_str()
            .unwrap()
            .contains("141 MiB of the 1024"),
        "{read}"
    );
    for wrong in ["?days=0", "?days=91", "?days=week"] {
        assert_eq!(advice("production", wrong, viewer).await.status(), 400);
    }
    assert_eq!(advice("nowhere", "", viewer).await.status(), 404);

    // Reading changed nothing; a viewer cannot apply, whatever they send.
    assert!(
        bus.history(&hostrix_events::Filter::all().kind("scale_requested"))
            .is_empty()
    );
    assert_eq!(
        apply("production", "3x1024m/1000c>3x192m/350c", viewer)
            .await
            .status(),
        403
    );
    // Another advice than the one that stands: refused, nothing asked.
    let stale = apply("production", "3x2048m/1000c>3x192m/350c", dev).await;
    assert_eq!(stale.status(), 409);
    assert!(
        stale.text().contains("read it again before applying it"),
        "{}",
        stale.text()
    );
    assert!(
        bus.history(&hostrix_events::Filter::all().kind("scale_requested"))
            .is_empty()
    );
    // Over another period it is the same advice here; the one read applies.
    let res = apply("production", "3x1024m/1000c>3x192m/350c", dev).await;
    assert_eq!(res.status(), 202, "{}", res.text());
    let applied: Value = res.json();
    documented::conforms(
        &doc,
        "POST",
        "/v1/apps/:id/environments/:env/advice/apply",
        202,
        &applied,
    );
    assert_eq!(
        applied,
        serde_json::json!({
            "advice": "3x1024m/1000c>3x192m/350c",
            "scale": { "instances": null, "memory_mib": 192, "cpu_millis": 350 }
        })
    );
    let asked = bus.history(
        &hostrix_events::Filter::all()
            .app(shop)
            .kind("scale_requested"),
    );
    assert_eq!(asked.len(), 1);
    assert!(matches!(
        &asked[0].kind,
        EventKind::ScaleRequested { environment, instances: None, memory_mib: Some(192), cpu_millis: Some(350) }
            if environment == "production"
    ));
    let log = stores.audit().list(&Default::default()).await.unwrap();
    let entry = log
        .iter()
        .find(|e| e.action == "environment.advice.apply")
        .unwrap();
    assert!(entry.details.contains("3x1024m/1000c>3x192m/350c"));

    // Everything advised, for who may see it: one environment here.
    let res = client
        .get("/v1/advice")
        .header("authorization", viewer)
        .await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let all: Value = res.json();
    documented::conforms(&doc, "GET", "/v1/advice", 200, &all);
    assert_eq!(all["advised"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&all["memory_mib"], &all["cpu_millis"]),
        (&2496.into(), &1950.into())
    );
    // Who sees another application only is told nothing of this one.
    let theirs: Value = client
        .get("/v1/advice")
        .header("authorization", &hers)
        .await
        .json();
    assert_eq!(theirs["advised"], serde_json::json!([]));
    assert_eq!(theirs["memory_mib"], 0);
    assert_eq!(advice("production", "", &hers).await.status(), 403);

    // Once scaled as advised, it fits: nothing more, and nothing to apply.
    run(config(3, 192, 350)).await;
    let fits: Value = advice("production", "", viewer).await.json();
    assert_eq!(fits["changes"], serde_json::json!([]));
    assert_eq!(fits["note"], "what it is given fits what it took");
    assert_eq!(
        apply("production", "3x1024m/1000c>3x192m/350c", dev)
            .await
            .status(),
        409
    );
    let all: Value = client
        .get("/v1/advice")
        .header("authorization", viewer)
        .await
        .json();
    assert_eq!(all["advised"], serde_json::json!([]));

    // A server that keeps no metrics says so.
    let res = without
        .get("/v1/apps/shop/environments/production/advice")
        .header("authorization", viewer)
        .await;
    assert_eq!(res.status(), 503);
}

#[tokio::test]
async fn a_request_is_found_again_by_its_trace_with_the_lines_that_name_it() {
    use hostrix_contracts::trace::{Span, SpanSink as _};
    use hostrix_database::stores::NewApp;

    let (dir, mut state, roles) = state_with_every_role().await;
    let stores = state.stores.clone();
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let blog = stores.apps().create(NewApp::new("blog")).await.unwrap().id;
    let without = TestClient::new(app(ApiState::new(stores.clone())));
    let traces = hostrix_traces::Traces::new(100);
    let logs = hostrix_logs::LogStore::new(dir.path().join("logs"));
    state.traces = Some(traces.clone());
    state.logs = Some(logs.clone());
    let client = TestClient::new(app(state));
    let doc: Value = client.get(openapi::PATH).await.json();
    let viewer = &roles[0].1;
    let guest = &roles[4].1;
    assert_eq!(roles[4].0, Role::Guest);

    let started = chrono::Utc::now();
    let span = |app, trace: &str, path: &str, status: u16, took_ms: u64, n: i64| Span {
        trace_id: trace.repeat(32),
        span_id: format!("{n:016x}"),
        parent_span_id: None,
        app,
        method: "GET".into(),
        host: "shop.example.com".into(),
        path: path.into(),
        status,
        unanswered: status == 502,
        started_at: started + chrono::Duration::milliseconds(n),
        took_micros: took_ms * 1000 + 500,
        upstream: Some("127.0.0.1:4000".into()),
        request_id: Some(format!("request-{n}")),
    };
    traces.record(span(shop, "a", "/", 200, 5, 1));
    traces.record(span(blog, "a", "/posts", 200, 7, 2));
    traces.record(span(shop, "a", "/cart", 500, 900, 3));
    traces.record(span(shop, "b", "/cart/pay", 502, 2500, 4));
    // What the application wrote: the trace in one line, a request id in
    // another, and lines of other requests.
    logs.append(
        shop,
        None,
        &[
            format!("GET / trace={} ok", "a".repeat(32)),
            "something else".to_owned(),
            "payment refused (request-3)".to_owned(),
            format!("GET /cart/pay trace={}", "b".repeat(32)),
        ],
    )
    .unwrap();

    let recent = |query: &str| {
        client
            .get(&format!("/v1/apps/shop/traces{query}"))
            .header("authorization", viewer)
    };
    let res = recent("").await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let all: Value = res.json();
    documented::conforms(&doc, "GET", "/v1/apps/:id/traces", 200, &all);
    let paths = |spans: &Value| -> Vec<String> {
        spans
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["path"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        paths(&all),
        ["/cart/pay", "/cart", "/"],
        "its own, the newest first"
    );
    assert_eq!(all[0]["took_ms"], 2500.5);
    assert_eq!(
        (&all[0]["status"], &all[0]["unanswered"]),
        (&502.into(), &true.into())
    );
    assert_eq!(all[0]["request_id"], "request-4");
    assert_eq!(paths(&recent("?limit=1").await.json()), ["/cart/pay"]);
    assert_eq!(
        paths(&recent("?min_ms=900").await.json()),
        ["/cart/pay", "/cart"]
    );
    assert_eq!(
        paths(&recent("?failed=true").await.json()),
        ["/cart/pay", "/cart"]
    );
    assert_eq!(paths(&recent("?path=/cart/").await.json()), ["/cart/pay"]);
    for wrong in ["?limit=many", "?min_ms=-1", "?failed=maybe"] {
        assert_eq!(recent(wrong).await.status(), 400, "{wrong}");
    }

    // One trace: its requests to this application, and the lines that
    // name it or one of its requests.
    let one = |app: &str, trace: &str, as_who: &str| {
        client
            .get(&format!("/v1/apps/{app}/traces/{trace}"))
            .header("authorization", as_who)
    };
    let res = one("shop", &"A".repeat(32), viewer).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let trace: Value = res.json();
    documented::conforms(&doc, "GET", "/v1/apps/:id/traces/:trace", 200, &trace);
    assert_eq!(trace["trace_id"], "a".repeat(32));
    assert_eq!(paths(&trace["spans"]), ["/", "/cart"], "the oldest first");
    let lines: Vec<&str> = trace["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["line"].as_str().unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("GET / trace=aaaa"));
    assert_eq!(lines[1], "payment refused (request-3)");
    // The other application sees its part only.
    let theirs: Value = one("blog", &"a".repeat(32), viewer).await.json();
    assert_eq!(paths(&theirs["spans"]), ["/posts"]);
    assert_eq!(theirs["logs"], serde_json::json!([]));
    // Its spans gone from memory, the lines still say it.
    traces.forget(shop);
    let later: Value = one("shop", &"b".repeat(32), viewer).await.json();
    assert_eq!(later["spans"], serde_json::json!([]));
    assert_eq!(later["logs"].as_array().unwrap().len(), 1);

    // Nothing kept of it, what is not a trace id, who may not read logs.
    assert_eq!(one("shop", &"c".repeat(32), viewer).await.status(), 404);
    assert_eq!(one("shop", "abc", viewer).await.status(), 400);
    assert_eq!(one("shop", &"g".repeat(32), viewer).await.status(), 400);
    assert_eq!(one("shop", &"a".repeat(32), guest).await.status(), 403);
    assert_eq!(
        client
            .get("/v1/apps/shop/traces")
            .header("authorization", guest)
            .await
            .status(),
        403
    );
    // A server that keeps no traces says so.
    for path in [
        "/v1/apps/shop/traces".to_owned(),
        format!("/v1/apps/shop/traces/{}", "a".repeat(32)),
    ] {
        assert_eq!(
            without
                .get(&path)
                .header("authorization", viewer)
                .await
                .status(),
            503
        );
    }
}

#[tokio::test]
async fn a_status_page_says_to_everybody_how_applications_go() {
    use hostrix_database::models::IncidentRecord;
    use hostrix_database::stores::NewApp;

    let (_dir, state, roles) = state_with_every_role().await;
    let stores = state.stores.clone();
    let organizations = stores.organizations();
    let acme = organizations.create("acme", "Acme", None).await.unwrap();
    let web = organizations.create_project(acme.id, "web", None).await;
    let web = web.unwrap().id;
    let mut apps = Vec::new();
    for name in ["shop", "blog", "other"] {
        apps.push(stores.apps().create(NewApp::new(name)).await.unwrap().id);
    }
    for app in &apps[..2] {
        organizations.put(*app, Some(web)).await.unwrap();
    }
    organizations.create("evil", "Evil", None).await.unwrap();
    let client = TestClient::new(app(state));
    let doc: Value = client.get(openapi::PATH).await.json();
    let who = |role: Role| &roles.iter().find(|(of, _)| *of == role).unwrap().1;
    let call = |method: &str, path: &str, role: Role, body: Value| {
        client
            .request(method.parse().unwrap(), path)
            .header("authorization", who(role))
            .json(&body)
    };
    let one = "/v1/organizations/acme/status-pages/acme";
    let good = serde_json::json!({
        "title": "Acme <b>",
        "apps": [{ "app": "shop", "title": "The shop" }, { "app": "blog" }],
        "notice": "Works on Sunday & Monday",
    });
    // Written by who manages the applications, of these applications only.
    let refused = call("PUT", one, Role::Viewer, good.clone()).await;
    assert_eq!(refused.status(), 403);
    for (wrong, status) in [
        (serde_json::json!({ "apps": [] }), 400),
        (serde_json::json!({ "apps": [{ "app": "other" }] }), 400),
        (
            serde_json::json!({ "apps": [{ "app": "shop" }], "notice": "x".repeat(1001) }),
            400,
        ),
    ] {
        let answer = call("PUT", one, Role::Owner, wrong.clone()).await;
        assert_eq!(answer.status(), status, "{wrong}");
    }
    let written = call("PUT", one, Role::Owner, good.clone()).await;
    assert_eq!(written.status(), 200, "{}", written.text());
    let written: Value = written.json();
    let of = "/v1/organizations/:org/status-pages/:page";
    documented::conforms(&doc, "PUT", of, 200, &written);
    assert_eq!(written["pages"][0]["path"], "/status/acme");
    assert_eq!(
        written["pages"][0]["apps"],
        serde_json::json!([
            { "app": "shop", "title": "The shop" }, { "app": "blog", "title": "" }
        ])
    );
    assert_eq!(written["apps"], serde_json::json!(["blog", "shop"]));
    let taken = "/v1/organizations/evil/status-pages/acme";
    let theirs = call("PUT", taken, Role::Owner, serde_json::json!({ "apps": [] })).await;
    assert_eq!(theirs.status(), 400);
    assert_eq!(
        call("DELETE", taken, Role::Owner, Value::Null)
            .await
            .status(),
        404
    );

    // An incident of each, and what was seen stays inside.
    let now = stores.now();
    let incident = |app: AppId, level: &str, ended: Option<i64>| IncidentRecord {
        id: 0,
        subject: "app".into(),
        app: Some(app),
        node: "node-secret".into(),
        fault: "process".into(),
        symptom: "crash_loop".into(),
        level: level.into(),
        message: "what was seen".into(),
        confidence: 90,
        suggested: "[]".into(),
        timeline: "[]".into(),
        metrics: "null".into(),
        logs: "[]".into(),
        times: 1,
        started_at: now - chrono::Duration::minutes(90),
        ended_at: ended.map(|minutes| now - chrono::Duration::minutes(minutes)),
        how: None,
        outcome: None,
    };
    for one in [
        incident(apps[0], "critical", Some(60)),
        incident(apps[2], "critical", None),
    ] {
        stores.incidents().create(one).await.unwrap();
    }
    let read = client
        .get("/status/acme")
        .header("accept-language", "fr")
        .await;
    assert_eq!(read.status(), 200);
    assert_eq!(
        read.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    let policy = read.header("content-security-policy").unwrap_or_default();
    assert!(policy.starts_with("default-src 'none'"), "{policy}");
    let page = read.text();
    for said in [
        "lang=\"fr\"",
        "Acme &lt;b&gt;",
        "Works on Sunday &amp; Monday",
        "The shop",
        "blog",
        "En panne",
        "30 min",
        "Pas encore en ligne",
    ] {
        assert!(page.contains(said), "{said}: {page}");
    }
    for inside in ["node-secret", "what was seen", "crash_loop", "other", "<b>"] {
        assert!(!page.contains(inside), "{inside}: {page}");
    }
    assert_eq!(client.get("/status/nothing").await.status(), 404);

    let gone = call("DELETE", one, Role::Owner, Value::Null).await;
    assert_eq!(gone.status(), 200);
    documented::conforms(&doc, "DELETE", of, 200, &gone.json::<Value>());
    assert_eq!(client.get("/status/acme").await.status(), 404);
}

#[tokio::test]
async fn a_report_of_the_period_is_taken_away_in_three_forms() {
    use hostrix_database::models::{AppUsage, IncidentRecord};
    use hostrix_database::stores::NewApp;

    let (dir, mut state, roles) = state_with_every_role().await;
    let stores = state.stores.clone();
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let blog = stores.apps().create(NewApp::new("blog")).await.unwrap().id;
    let (ana, hers) = signed_as(&state, "ana@example.com", Role::Guest).await;
    stores
        .grants()
        .give(ana, Role::Viewer, blog, None, None)
        .await
        .unwrap();
    let without = TestClient::new(app(ApiState::new(stores.clone())));
    let instances = hostrix_runtime::Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        hostrix_events::EventBus::new(16, 16),
        Arc::new(ManualClock::default()),
    );
    state.metrics = Some(Arc::new(
        hostrix_metrics::Metrics::new(Box::new(Quiet), instances, None, None, dir.path())
            .with_history(stores.clone(), 60),
    ));
    let client = TestClient::new(app(state));
    let doc: Value = client.get(openapi::PATH).await.json();
    let viewer = &roles[0].1;
    let guest = &roles[4].1;

    // What shop used an hour ago; nothing kept of blog.
    let now = chrono::Utc::now();
    let hour = hostrix_metrics::usage::hour_of(now) - chrono::Duration::hours(1);
    stores
        .usage()
        .add(&AppUsage {
            samples: 10,
            instances_sum: 20,
            instances_max: 2,
            cpu_milli_sum: 10 * 50_000,
            cpu_milli_max: 120_000,
            memory_sum: 10 * (300 << 20),
            memory_max: 400 << 20,
            disk_bytes: 5 << 20,
            requests: 200,
            errors: 10,
            unanswered: 2,
            latency: "200".into(),
            ..AppUsage::nothing(shop, hour)
        })
        .await
        .unwrap();
    // Its incident, over; one of the server, going on, whose message would
    // break a table; one of blog; one long before the period.
    let incident =
        |subject: &str, app, level: &str, message: &str, began: i64, ended: Option<i64>| {
            IncidentRecord {
                id: 0,
                subject: subject.into(),
                app,
                node: "this server".into(),
                fault: "process".into(),
                symptom: "stopped".into(),
                level: level.into(),
                message: message.into(),
                confidence: 90,
                suggested: "[]".into(),
                timeline: "[]".into(),
                metrics: "null".into(),
                logs: "[]".into(),
                times: 1,
                started_at: now - chrono::Duration::minutes(began),
                ended_at: ended.map(|minutes| now - chrono::Duration::minutes(minutes)),
                how: ended.map(|_| "repair".into()),
                outcome: None,
            }
        };
    for one in [
        incident(
            "app shop",
            Some(shop),
            "critical",
            "no instance runs",
            120,
            Some(60),
        ),
        incident(
            "disk",
            None,
            "warning",
            "=92 % used, \"nearly\" | full",
            30,
            None,
        ),
        incident(
            "app blog",
            Some(blog),
            "warning",
            "one instance of 2",
            10,
            Some(5),
        ),
        incident(
            "app shop",
            Some(shop),
            "critical",
            "long ago",
            60 * 24 * 50,
            Some(60 * 24 * 49),
        ),
    ] {
        stores.incidents().create(one).await.unwrap();
    }

    let get = |query: &str, as_who: &str| {
        client
            .get(&format!("/v1/report{query}"))
            .header("authorization", as_who)
    };
    let res = get("", viewer).await;
    assert_eq!(res.status(), 200, "{}", res.text());
    let report: Value = res.json();
    documented::conforms(&doc, "GET", "/v1/report", 200, &report);
    assert_eq!(
        (&report["days"], &report["usage_kept"]),
        (&30.into(), &true.into())
    );
    let apps = report["apps"].as_array().unwrap();
    assert_eq!(apps.len(), 2);
    let of = |name: &str| apps.iter().find(|a| a["app"] == name).unwrap();
    let used = &of("shop")["usage"];
    assert_eq!(
        (&used["hours"], &used["instances_max"]),
        (&1.into(), &2.into())
    );
    assert_eq!(
        (&used["cpu_percent_avg"], &used["cpu_percent_max"]),
        (&50.0.into(), &120.0.into())
    );
    assert_eq!(
        (&used["requests"], &used["errors"]),
        (&200.into(), &10.into())
    );
    assert_eq!(used["availability_percent"], 95.0);
    assert_eq!(
        (
            &of("shop")["incidents"],
            &of("shop")["critical"],
            &of("shop")["incident_secs"]
        ),
        (&1.into(), &1.into(), &3600.into()),
        "the one long ago is out"
    );
    assert_eq!(of("blog")["usage"], Value::Null);
    assert_eq!(of("blog")["incidents"], 1);
    let incidents = report["incidents"].as_array().unwrap();
    assert_eq!(incidents.len(), 3);
    assert_eq!(
        (&incidents[0]["app"], &incidents[0]["secs"]),
        (&"shop".into(), &3600.into())
    );
    assert_eq!(incidents[1]["app"], Value::Null, "of the server");
    assert_eq!(incidents[1]["ended_at"], Value::Null);
    assert!((1795..=1805).contains(&incidents[1]["secs"].as_i64().unwrap()));
    // A day only: the incidents of today, the hour of use if it is of today.
    let day: Value = get("?days=1", viewer).await.json();
    assert_eq!(day["days"], 1);

    // As a table: the applications, or the incidents.
    let res = get("?format=csv", viewer).await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.header("content-type"), Some("text/csv; charset=utf-8"));
    assert!(
        res.header("content-disposition")
            .is_some_and(|d| d.contains("attachment") && d.contains("hostrix-apps-")),
        "{:?}",
        res.header("content-disposition")
    );
    let text = res.text();
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("app,hours,instances_max,cpu_percent_avg,"));
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1], "blog,,,,,,,,,,,,,1,0,300,,,,");
    assert_eq!(
        lines[2],
        "shop,1,2,50.0,120.0,300,400,5,200,10,2,95.000,5,1,1,3600,,,,"
    );
    let text = get("?format=csv&section=incidents", viewer).await.text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "id,subject,app,level,fault,started_at,ended_at,secs,how,message"
    );
    assert_eq!(lines.len(), 4);
    assert!(
        lines[1].ends_with(",3600,repair,no instance runs"),
        "{}",
        lines[1]
    );
    // Quoted, and never a formula.
    assert!(
        lines[2].ends_with(",,\"'=92 % used, \"\"nearly\"\" | full\""),
        "{}",
        lines[2]
    );

    // To read.
    let res = get("?format=markdown&days=7", viewer).await;
    assert_eq!(
        res.header("content-type"),
        Some("text/markdown; charset=utf-8")
    );
    let text = res.text();
    assert!(text.starts_with("# HOSTRIX report\n\nFrom "), "{text}");
    assert!(text.contains("(7 day(s), UTC)"));
    assert!(
        text.contains("| shop | 1 | 50.0 / 120.0 | 300 / 400 | 200 | 10 | 95.000 % | 5 | 1 |"),
        "{text}"
    );
    assert!(text.contains("| blog | - | - | - | - | - | - | - | 1 |"));
    assert!(text.contains("No backup destination is configured"));
    assert!(
        text.contains("| 1 h 0 min | critical | app shop | no instance runs | repair |"),
        "{text}"
    );
    assert!(
        text.contains(", going on | warning | disk | =92 % used, \"nearly\" \\| full | - |"),
        "{text}"
    );

    // What is not asked rightly.
    for wrong in ["?days=0", "?days=731", "?format=pdf", "?section=all"] {
        assert_eq!(get(wrong, viewer).await.status(), 400, "{wrong}");
    }
    // Who sees one application sees its part: not the others, not the server.
    let theirs: Value = get("", &hers).await.json();
    assert_eq!(theirs["apps"].as_array().unwrap().len(), 1);
    assert_eq!(theirs["apps"][0]["app"], "blog");
    let seen = theirs["incidents"].as_array().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["subject"], "app blog");
    assert_eq!(get("", guest).await.status(), 403);

    // Without the hours of use: said, and the incidents still are.
    let res = without
        .get("/v1/report")
        .header("authorization", viewer)
        .await;
    assert_eq!(res.status(), 200);
    let bare: Value = res.json();
    documented::conforms(&doc, "GET", "/v1/report", 200, &bare);
    assert_eq!(bare["usage_kept"], false);
    assert_eq!(bare["apps"][1]["usage"], Value::Null);
    assert_eq!(bare["incidents"].as_array().unwrap().len(), 3);
    let text = without
        .get("/v1/report?format=markdown")
        .header("authorization", viewer)
        .await
        .text();
    assert!(text.contains("The hours of use are not kept on this server"));
}

#[tokio::test]
async fn the_runtimes_and_the_database_of_the_server() {
    let (dir, mut state, roles) = state_with_every_role().await;
    // Two versions of Node.js ready, one of Go half installed.
    let runtimes = dir.path().join("runtimes");
    for (runtime, version, complete) in [
        ("node", "20.18.0", true),
        ("node", "22.11.0", true),
        ("go", "1.23.4", false),
    ] {
        let home = runtimes.join(runtime).join(version);
        std::fs::create_dir_all(home.join("bin")).unwrap();
        if complete {
            std::fs::write(home.join(hostrix_dependency::install::COMPLETE), "").unwrap();
        }
    }
    state.runtimes = Some(hostrix_dependency::Installer::new(
        &runtimes,
        Arc::new(hostrix_dependency::install::HttpFetch::new().unwrap()),
    ));
    state.engine = Some(
        hostrix_database::capabilities::check(&dir.path().join("engine-check"))
            .await
            .unwrap(),
    );
    let client = TestClient::new(app(state));
    let doc: Value = client.get(openapi::PATH).await.json();
    let (viewer, guest) = (&roles[0].1, &roles[4].1);

    let res = client
        .get("/v1/runtimes")
        .header("authorization", viewer)
        .await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json();
    documented::conforms(&doc, "GET", "/v1/runtimes", 200, &body);
    let list = body.as_array().unwrap();
    assert_eq!(
        list.len(),
        hostrix_dependency::Runtime::ALL.len(),
        "every runtime HOSTRIX knows"
    );
    let of = |name: &str| list.iter().find(|r| r["runtime"] == name).unwrap();
    assert_eq!(
        of("node")["versions"],
        serde_json::json!(["22.11.0", "20.18.0"]),
        "the newest first"
    );
    assert_eq!(
        of("node")["tools"],
        serde_json::json!(["node", "npm", "npx"])
    );
    assert_eq!(
        of("go")["versions"],
        serde_json::json!([]),
        "half installed is not ready"
    );
    assert_eq!(of("node")["installs"], false, "no source was given here");

    let res = client
        .get("/v1/database")
        .header("authorization", viewer)
        .await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json();
    documented::conforms(&doc, "GET", "/v1/database", 200, &body);
    assert!(!body["nuage"].as_str().unwrap().is_empty());
    assert!(!body["memoire"].as_str().unwrap().is_empty());
    assert_eq!(
        body["capabilities"],
        serde_json::json!([
            "transactions",
            "integrity",
            "durability",
            "encryption",
            "snapshots"
        ]),
        "in the order they are checked"
    );
    assert_eq!(body["encrypted"], true);
    assert!(body["tables"].as_u64().unwrap() > 10, "{body}");
    assert_eq!(
        body["backup"],
        serde_json::json!({
            "configured": false, "last_at": null, "last_snapshot_at": null,
            "last_error": null, "restored": false
        })
    );
    // Where things are on the disk is said to nobody.
    let text = body.to_string();
    assert!(!text.contains(dir.path().to_str().unwrap()), "{text}");

    // A guest sees neither.
    for path in ["/v1/runtimes", "/v1/database"] {
        let res = client.get(path).header("authorization", guest).await;
        assert_eq!(res.status(), 403, "{path}");
        assert_eq!(client.get(path).await.status(), 401, "{path}");
    }
}

mod plugins {
    use hostrix_config::{GivenSettings, PluginsSettings, PublisherSettings};
    use hostrix_core::secret::Secret;
    use hostrix_plugin_protocol::{Package, Severity, Told};
    use hostrix_plugins::Plugins;
    use hostrix_plugins::testing::{Act, RecordedWeb, Scripted};
    use hostrix_update::ReleaseKey;
    use serde_json::json;

    use super::*;

    const TOKEN: &str = "tok-0001";
    const PERMISSIONS: [&str; 3] = [
        "alerts:read",
        "https:POST:api.pushover.net",
        "secret:token:api.pushover.net:form:token",
    ];

    /// A server whose administrator trusts `acme` for `pushover`, its sandbox
    /// and its web simulated, with someone of every role signed in.
    struct World {
        _dir: tempfile::TempDir,
        client: TestClient,
        doc: Value,
        sessions: Vec<(Role, String)>,
        plugins: Arc<Plugins>,
        sandbox: Arc<Scripted>,
        web: Arc<RecordedWeb>,
        key: ReleaseKey,
    }

    impl World {
        async fn new() -> Self {
            let (dir, mut state, sessions) = state_with_every_role().await;
            let (key, _) = ReleaseKey::generate().unwrap();
            let settings = PluginsSettings {
                enabled: true,
                publishers: vec![PublisherSettings {
                    name: "acme".into(),
                    keys: vec![key.public()],
                    plugins: vec!["pushover".into()],
                    services: Vec::new(),
                    url: None,
                }],
                given: [(
                    "pushover".to_owned(),
                    GivenSettings {
                        secrets: [("token".to_owned(), Secret::new(TOKEN.to_owned()))].into(),
                        ..GivenSettings::default()
                    },
                )]
                .into(),
                ..PluginsSettings::default()
            };
            let (sandbox, web) = (Arc::<Scripted>::default(), Arc::<RecordedWeb>::default());
            let plugins = Plugins::open(
                dir.path().join("plugins"),
                settings,
                sandbox.clone(),
                web.clone(),
                state.stores.clone(),
            )
            .await
            .unwrap();
            let plugins = Arc::new(plugins);
            state.plugins = Some(Arc::clone(&plugins));
            let client = TestClient::new(app(state));
            World {
                doc: client.get(openapi::PATH).await.json(),
                client,
                _dir: dir,
                sessions,
                plugins,
                sandbox,
                web,
                key,
            }
        }

        /// Puts the package of a version, signed with `key`, on the server;
        /// its digest.
        fn put(&self, version: &str, key: &ReleaseKey) -> String {
            let manifest = json!({
                "format": 1, "protocol": 1, "name": "pushover", "version": version,
                "kind": "channel", "summary": "Alerts on a phone", "run": "main.sh",
                "permissions": {
                    "alerts": true,
                    "https": [{"host": "api.pushover.net", "methods": ["POST"]}],
                    "secrets": [{"name": "token", "host": "api.pushover.net",
                                 "in": "form", "at": "token"}]
                }
            });
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("plugin.json"), manifest.to_string()).unwrap();
            std::fs::write(dir.path().join("main.sh"), "#!/bin/sh\n").unwrap();
            let (bytes, digest) = Package::pack(dir.path(), key).unwrap();
            let file = format!("{digest}.hostrix-plugin");
            std::fs::write(self.plugins.incoming().join(file), bytes).unwrap();
            digest
        }

        /// Asks as someone of `role`. An answer that succeeds is what the
        /// document says; none holds the secret.
        async fn ask(
            &self,
            role: Role,
            (method, route): (&str, &str),
            body: Value,
        ) -> (u16, Value) {
            let (_, auth) = self.sessions.iter().find(|(r, _)| *r == role).unwrap();
            let uri = route.replace(":name", "pushover");
            let mut req = self
                .client
                .request(method.parse().unwrap(), &uri)
                .header("authorization", auth);
            if !body.is_null() {
                req = req.json(&body);
            }
            let res = req.await;
            let (status, text) = (res.status().as_u16(), res.text());
            assert!(!text.contains(TOKEN), "{text}");
            let answer: Value = serde_json::from_str(&text).unwrap();
            if status < 400 {
                documented::conforms(&self.doc, method, route, status, &answer);
            }
            (status, answer)
        }

        async fn list(&self) -> Value {
            let (status, all) = self.ask(Role::Operator, LIST, Value::Null).await;
            assert_eq!(status, 200, "{all}");
            all
        }

        async fn install(&self, role: Role, digest: &str, permissions: &[&str]) -> (u16, Value) {
            let body = json!({ "digest": digest, "permissions": permissions });
            self.ask(role, INSTALL, body).await
        }

        async fn notify(&self) -> HostrixResult<()> {
            let told = Told {
                at: "2026-12-22T08:30:00Z".parse().unwrap(),
                severity: Severity::Critical,
                title: "Alert".into(),
                message: "shop is down".into(),
                app: Some("shop".into()),
                server: "paris".into(),
            };
            self.plugins.notify("pushover", told).await
        }
    }

    const LIST: (&str, &str) = ("GET", "/v1/plugins");
    const INSTALL: (&str, &str) = ("POST", "/v1/plugins");
    const ENABLE: (&str, &str) = ("POST", "/v1/plugins/:name/enable");
    const DISABLE: (&str, &str) = ("POST", "/v1/plugins/:name/disable");
    const REMOVE: (&str, &str) = ("DELETE", "/v1/plugins/:name");
    const REVOKE: (&str, &str) = ("POST", "/v1/plugin-revocations");

    fn detail(problem: &Value) -> &str {
        problem["detail"].as_str().unwrap()
    }

    #[tokio::test]
    async fn without_external_plugins_the_adapters_are_still_shown() {
        let (_dir, client, sessions) = client_with_every_role().await;
        let doc: Value = client.get(openapi::PATH).await.json();
        let owner = &sessions[3].1;
        let res = client
            .get("/v1/plugins")
            .header("authorization", owner)
            .await;
        assert_eq!(res.status(), 200);
        let all: Value = res.json();
        documented::conforms(&doc, "GET", "/v1/plugins", 200, &all);
        assert_eq!(
            (&all["enabled"], &all["ready"]),
            (&json!(false), &json!(false))
        );
        let names: Vec<&str> = all["adapters"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["kind"] == "channel")
            .map(|a| a["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, hostrix_config::CHANNEL_KINDS);
        let res = client
            .post("/v1/plugins")
            .header("authorization", owner)
            .json(&json!({ "digest": "0".repeat(64), "permissions": [] }))
            .await;
        assert_eq!(res.status(), 503);
    }

    #[tokio::test]
    async fn a_plugin_is_approved_run_stopped_and_revoked() {
        let w = World::new().await;
        let one = w.put("1.0.0", &w.key);
        let (stranger, _) = ReleaseKey::generate().unwrap();
        let foreign = w.put("6.6.6", &stranger);

        // What waits is shown; of what nobody known signed, only that.
        let all = w.list().await;
        assert_eq!(all, w.list().await, "two readings are the same");
        assert_eq!(
            (&all["enabled"], &all["ready"]),
            (&json!(true), &json!(true))
        );
        assert_eq!(all["plugins"], json!([]));
        let packages = all["packages"].as_array().unwrap();
        assert_eq!(packages.len(), 2, "{packages:?}");
        let known = packages.iter().find(|p| p["digest"] == *one).unwrap();
        assert_eq!(known["name"], "pushover");
        assert_eq!(known["publisher"], "acme");
        assert_eq!(known["permissions"], json!(PERMISSIONS));
        assert_eq!(known["problem"], Value::Null);
        let unknown = packages.iter().find(|p| p["digest"].is_null()).unwrap();
        assert!(unknown["problem"].is_string() && unknown["name"].is_null());

        // Who may let a program from outside run, and what of it.
        for role in [Role::Operator, Role::Developer, Role::Viewer] {
            let (status, _) = w.install(role, &one, &PERMISSIONS).await;
            assert_eq!(status, 403, "{role:?}");
        }
        let (status, _) = w.ask(Role::Viewer, LIST, Value::Null).await;
        assert_eq!(status, 403);
        let (status, why) = w.install(Role::Admin, &one, &PERMISSIONS[..2]).await;
        assert_eq!(status, 409, "{why}");
        assert!(detail(&why).contains(PERMISSIONS[2]), "{why}");
        // Badly signed is not badly signed in: never a 401.
        let (status, why) = w.install(Role::Admin, &foreign, &PERMISSIONS).await;
        assert_eq!(status, 400, "{why}");
        let (status, why) = w.install(Role::Admin, "../state", &PERMISSIONS).await;
        assert_eq!(status, 400, "{why}");
        w.sandbox.on_trial([Act::Exit(3)]);
        let (status, why) = w.install(Role::Admin, &one, &PERMISSIONS).await;
        assert_eq!(status, 400, "{why}");
        w.sandbox.on_trial([Act::done()]);
        assert_eq!(w.list().await["plugins"], json!([]));
        assert!(w.notify().await.is_err());

        let (status, plugin) = w.install(Role::Admin, &one, &PERMISSIONS).await;
        assert_eq!(status, 201, "{plugin}");
        assert_eq!(plugin["status"], "enabled");
        assert_eq!(plugin["digest"], *one);
        w.sandbox.on_notify([
            Act::post("api.pushover.net", "/1/messages.json", "message=down"),
            Act::Hear,
            Act::done(),
        ]);
        w.notify().await.unwrap();
        assert_eq!(w.web.requests().len(), 1);
        assert!(w.list().await["plugins"][0]["last_run_at"].is_string());

        // An operator stops it, and does not start it again.
        let (status, plugin) = w.ask(Role::Operator, DISABLE, json!({})).await;
        assert_eq!((status, &plugin["status"]), (200, &json!("disabled")));
        assert!(w.notify().await.is_err());
        assert_eq!(w.web.requests().len(), 1, "nothing left once stopped");
        assert_eq!(w.ask(Role::Operator, ENABLE, json!({})).await.0, 403);
        let (status, plugin) = w.ask(Role::Admin, ENABLE, json!({})).await;
        assert_eq!((status, &plugin["status"]), (200, &json!("enabled")));
        w.notify().await.unwrap();

        // Going back is said.
        let two = w.put("1.1.0", &w.key);
        assert_eq!(w.install(Role::Owner, &two, &PERMISSIONS).await.0, 201);
        let (status, why) = w.install(Role::Owner, &one, &PERMISSIONS).await;
        assert_eq!(status, 409, "{why}");
        let back = json!({ "digest": one, "permissions": PERMISSIONS, "older": true });
        let (status, plugin) = w.ask(Role::Owner, INSTALL, back).await;
        assert_eq!((status, &plugin["version"]), (201, &json!("1.0.0")));

        // Revoked: for good.
        let key = json!({ "what": format!("key:{}", w.key.public()), "reason": "leaked" });
        assert_eq!(w.ask(Role::Operator, REVOKE, key.clone()).await.0, 403);
        for wrong in [
            json!({ "what": "pushover", "reason": "leaked" }),
            json!({ "what": "plugin:pushover", "reason": " " }),
        ] {
            assert_eq!(w.ask(Role::Admin, REVOKE, wrong).await.0, 400);
        }
        let (status, revocation) = w.ask(Role::Admin, REVOKE, key).await;
        assert_eq!((status, &revocation["reason"]), (201, &json!("leaked")));
        let all = w.list().await;
        assert_eq!(all["plugins"][0]["status"], "revoked");
        assert_eq!(all["revocations"], json!([revocation]));
        assert!(w.notify().await.is_err());
        assert_eq!(w.web.requests().len(), 2);
        assert_eq!(w.ask(Role::Owner, ENABLE, json!({})).await.0, 409);
        assert_eq!(w.install(Role::Owner, &two, &PERMISSIONS).await.0, 409);

        assert_eq!(w.ask(Role::Operator, REMOVE, Value::Null).await.0, 403);
        let (status, removed) = w.ask(Role::Admin, REMOVE, Value::Null).await;
        assert_eq!((status, removed), (200, json!({ "removed": "pushover" })));
        for route in [REMOVE, ENABLE, DISABLE] {
            assert_eq!(w.ask(Role::Admin, route, json!({})).await.0, 404);
        }

        // All of it is in the audit log, the newest first.
        let (_, owner) = &w.sessions[3];
        let entries: Value = w
            .client
            .get("/v1/audit?action=plugin.")
            .header("authorization", owner)
            .await
            .json();
        let mut actions: Vec<&str> = entries
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["action"].as_str().unwrap())
            .collect();
        actions.reverse();
        assert_eq!(
            actions,
            [
                "plugin.try",
                "plugin.refuse",
                "plugin.try",
                "plugin.install",
                "plugin.disable",
                "plugin.enable",
                "plugin.try",
                "plugin.install",
                "plugin.try",
                "plugin.install",
                "plugin.revoke",
                "plugin.remove",
            ]
        );
        assert!(!entries.to_string().contains(TOKEN));
    }

    #[tokio::test]
    async fn without_a_sandbox_nothing_is_installed_and_the_reason_is_shown() {
        let w = World::new().await;
        let one = w.put("1.0.0", &w.key);
        w.sandbox
            .breaks(Some("bubblewrap is missing: apt install bubblewrap"));
        let (status, why) = w.install(Role::Owner, &one, &PERMISSIONS).await;
        assert_eq!(status, 503);
        assert!(detail(&why).contains("apt install bubblewrap"), "{why}");
        let all = w.list().await;
        assert_eq!(all["ready"], false);
        assert_eq!(
            all["why_not"],
            "bubblewrap is missing: apt install bubblewrap"
        );
        assert!(w.sandbox.launched().is_empty());
    }
}

mod oidc {
    use hostrix_database::audit::AuditQuery;
    use hostrix_oidc::testing::Provider;
    use hostrix_oidc::{Settings, SignOn};
    use serde_json::json;

    use super::*;

    async fn setup() -> (tempfile::TempDir, Provider, Stores, TestClient, String) {
        let (dir, state, roles) = state_with_every_role().await;
        let provider = Provider::start().await;
        let settings = Settings {
            issuer: provider.issuer.clone(),
            name: "Acme".into(),
            client_id: "hostrix".into(),
            client_secret: None,
            redirect_uri: "https://hostrix.example.com/".into(),
            trust_email: false,
        };
        let sign_on = SignOn::new(settings, Arc::new(SystemClock)).unwrap();
        state.sign_on.set(Some(sign_on));
        let owner = roles.iter().find(|(r, _)| *r == Role::Owner).unwrap();
        let (stores, auth) = (state.stores.clone(), owner.1.clone());
        (dir, provider, stores, TestClient::new(app(state)), auth)
    }

    async fn post(client: &TestClient, path: &str, body: Value) -> (u16, Value) {
        let res = client.post(path).json(&body).await;
        (res.status().into(), res.json())
    }

    /// Goes to the provider and back: what to finish with.
    async fn back(client: &TestClient, provider: &Provider) -> Value {
        let (status, started) = post(client, "/v1/auth/oidc/start", json!({})).await;
        assert_eq!(status, 200, "{started}");
        let (state, code) = provider.sign_in(started["url"].as_str().unwrap());
        json!({ "ticket": started["ticket"], "state": state, "authorization_code": code })
    }

    async fn finish(client: &TestClient, provider: &Provider) -> (u16, Value) {
        let body = back(client, provider).await;
        post(client, "/v1/auth/oidc/finish", body).await
    }

    fn says(provider: &Provider, claims: Value) {
        provider.said.lock().unwrap().claims = claims;
    }

    #[tokio::test]
    async fn people_sign_in_with_the_provider() {
        let (_dir, provider, stores, client, owner) = setup().await;
        let info: Value = client.get("/v1/info").await.json();
        assert_eq!(info["sign_in_with"], "Acme");
        let user = stores.users().by_email("owner@example.com").await.unwrap();

        // Nobody gets an account by signing in there.
        let (status, refused) = finish(&client, &provider).await;
        assert_eq!((status, &refused["code"]), (401, &json!("unauthenticated")));
        assert!(refused["detail"].as_str().unwrap().contains("ask an admin"));
        // Nor that of an address the provider does not vouch for.
        says(
            &provider,
            json!({ "email": "owner@example.com", "email_verified": false }),
        );
        assert_eq!(finish(&client, &provider).await.0, 401);

        says(&provider, json!({ "email": "Owner@Example.com" }));
        let body = back(&client, &provider).await;
        let (status, signed) = post(&client, "/v1/auth/oidc/finish", body.clone()).await;
        assert_eq!(status, 201, "{signed}");
        assert_eq!(signed["user"]["email"], "owner@example.com");
        assert!(signed["device_token"].is_string());
        let session = format!("Bearer {}", signed["token"].as_str().unwrap());
        let me = client.get("/v1/me").header("authorization", &session).await;
        assert_eq!(me.json::<Value>()["user"]["id"], user.id.to_string());
        // The same answer opens nothing more.
        assert_eq!(post(&client, "/v1/auth/oidc/finish", body).await.0, 401);

        // Linked: the person counts, no longer the address.
        says(&provider, json!({ "email": "new-name@example.com" }));
        let (_, same) = finish(&client, &provider).await;
        assert_eq!(same["user"]["email"], "owner@example.com");
        let another = json!({ "sub": "person-2", "email": "owner@example.com" });
        says(&provider, another);
        let (status, refused) = finish(&client, &provider).await;
        assert_eq!(status, 401);
        assert!(refused["detail"].as_str().unwrap().contains("unlink"));

        // Until an admin says it is.
        let path = format!("/v1/users/{}/identity", user.id);
        let unlink = async |auth: &str| {
            let res = client.delete(&path).header("authorization", auth).await;
            res.status()
        };
        assert_eq!(unlink(&owner).await, 204);
        let gone = client.get("/v1/me").header("authorization", &session).await;
        assert_eq!(gone.status(), 401, "the sessions ended");
        let (_, linked) = finish(&client, &provider).await;
        assert_eq!(linked["user"]["email"], "owner@example.com");

        let log = stores.audit().list(&AuditQuery::default()).await.unwrap();
        let seen = |action: &str| log.iter().filter(|e| e.action == action).count();
        assert_eq!(seen("user.identity_link"), 2);
        assert_eq!(seen("user.identity_unlink"), 1);
        assert_eq!(seen("user.sign_in_failed"), 3);
        let last = log.iter().find(|e| e.action == "user.sign_in").unwrap();
        assert!(last.details.contains(&provider.issuer), "{}", last.details);
    }

    #[tokio::test]
    async fn the_second_factor_and_the_lock_still_count() {
        let (_dir, provider, stores, client, _) = setup().await;
        says(&provider, json!({ "email": "dev@example.com" }));
        let mut user = stores.users().by_email("dev@example.com").await.unwrap();
        let key = b"12345678901234567890";
        user.totp_secret = Some(hostrix_auth::totp::base32_encode(key));
        let mut user = stores.users().update(user).await.unwrap();

        let body = back(&client, &provider).await;
        let (status, asked) = post(&client, "/v1/auth/oidc/finish", body.clone()).await;
        assert_eq!((status, &asked["code"]), (401, &json!("totp_required")));
        assert!(
            stores
                .identities()
                .of_user(user.id)
                .await
                .unwrap()
                .is_none(),
            "not linked before the second factor"
        );
        // The ticket alone, with the code: the answer was used.
        let with = |code: &str| json!({ "ticket": body["ticket"], "code": code });
        let (status, wrong) = post(&client, "/v1/auth/oidc/finish", with("000000")).await;
        assert_eq!((status, &wrong["code"]), (401, &json!("unauthenticated")));
        let step = hostrix_auth::totp::step_of(stores.now().timestamp());
        let code = format!("{:06}", hostrix_auth::totp::code_at(key, step));
        let (status, signed) = post(&client, "/v1/auth/oidc/finish", with(&code)).await;
        assert_eq!(status, 201, "{signed}");

        user.totp_secret = None;
        user.disabled = true;
        stores.users().update(user).await.unwrap();
        let (status, refused) = finish(&client, &provider).await;
        assert_eq!(status, 401);
        assert!(refused["detail"].as_str().unwrap().contains("disabled"));
    }

    #[tokio::test]
    async fn without_a_provider_the_routes_say_so() {
        let (_dir, client) = client_with_owner().await;
        let info: Value = client.get("/v1/info").await.json();
        assert_eq!(info["sign_in_with"], Value::Null);
        for path in ["/v1/auth/oidc/start", "/v1/auth/oidc/finish"] {
            let (status, said) = post(&client, path, json!({})).await;
            assert_eq!(status, 503);
            assert!(said["detail"].as_str().unwrap().contains("page Users"));
        }
    }

    /// Keeps what it is given, once asked.
    #[derive(Default)]
    struct Keeper(std::sync::Mutex<Option<crate::provider::NewProvider>>);

    #[async_trait::async_trait]
    impl crate::provider::Providers for Keeper {
        fn provided(&self) -> crate::provider::Provided {
            let new = self.0.lock().unwrap().clone();
            crate::provider::Provided {
                provider: new.map(|new| crate::provider::Provider {
                    name: new.name,
                    issuer: new.issuer,
                    client_id: new.client_id,
                    secret: new.client_secret.is_some(),
                    trust_unverified_email: new.trust_unverified_email,
                }),
                ..Default::default()
            }
        }
        async fn choose(
            &self,
            new: crate::provider::NewProvider,
        ) -> HostrixResult<crate::provider::Provided> {
            *self.0.lock().unwrap() = Some(new);
            Ok(self.provided())
        }
        fn forget(&self) -> HostrixResult<crate::provider::Provided> {
            *self.0.lock().unwrap() = None;
            Ok(self.provided())
        }
    }

    #[tokio::test]
    async fn an_owner_chooses_the_provider_and_its_secret_is_never_said_again() {
        const PATH: &str = "/v1/server/sign-in";
        let (_dir, mut state, roles) = state_with_every_role().await;
        let keeper = Arc::new(Keeper::default());
        state.providers = Some(Arc::clone(&keeper) as Arc<dyn crate::provider::Providers>);
        let stores = state.stores.clone();
        let client = TestClient::new(app(state));
        let as_role = |role: Role| roles.iter().find(|(r, _)| *r == role).unwrap().1.clone();
        let (owner, admin) = (as_role(Role::Owner), as_role(Role::Admin));

        // It says who is an owner: nobody else decides of it.
        let new = json!({ "issuer": "https://accounts.google.com", "name": "Google",
            "client_id": "hostrix", "client_secret": "s3cr3t-value" });
        let asked = client.put(PATH).header("authorization", &admin).json(&new);
        assert_eq!(asked.await.status(), 403);
        let chosen = client.put(PATH).header("authorization", &owner).json(&new);
        let chosen = chosen.await;
        assert_eq!(chosen.status(), 200);
        assert_eq!(chosen.json::<Value>()["provider"]["secret"], true);
        let kept = keeper.0.lock().unwrap().clone().unwrap();
        assert_eq!(kept.client_secret.unwrap().expose(), "s3cr3t-value");

        let shown = client.get(PATH).header("authorization", &owner).await;
        let written = stores.audit().list(&AuditQuery::default()).await.unwrap();
        let written = serde_json::to_string(&written).unwrap();
        assert!(written.contains("server.sign_in") && written.contains("accounts.google.com"));
        for text in [shown.json::<Value>().to_string(), written] {
            assert!(!text.contains("s3cr3t"), "{text}");
        }
        let gone = client.delete(PATH).header("authorization", &owner).await;
        assert_eq!(gone.status(), 204);
        assert!(keeper.0.lock().unwrap().is_none());
    }
}

mod variables {
    use hostrix_contracts::events::EventKind;
    use hostrix_database::stores::NewApp;
    use hostrix_events::Filter;
    use serde_json::json;

    use super::*;

    const PATH: &str = "/v1/apps/shop/environments/production/variables";
    const STAGING: &str = "/v1/apps/shop/environments/staging/variables";

    struct Setup {
        _dir: tempfile::TempDir,
        stores: Stores,
        events: Arc<EventBus>,
        clock: ManualClock,
        client: TestClient,
        tokens: Vec<(Role, String)>,
    }

    impl Setup {
        async fn new() -> Self {
            let clock = ManualClock::default();
            let (dir, mut state, tokens) = state_with_every_role_at(clock.clone()).await;
            let keys = hostrix_secrets::Keyring::open(&dir.path().join("vault")).unwrap();
            state.secrets = Some(hostrix_secrets::Vault::new(state.stores.clone(), keys));
            let (stores, events) = (state.stores.clone(), Arc::clone(&state.events));
            let mut new = NewApp::new("shop");
            new.repository = Some("max/shop".into());
            let shop = stores.apps().create(new).await.unwrap();
            let staging = stores.environments().create(shop.id, "staging").await;
            staging.unwrap();
            Setup {
                _dir: dir,
                stores,
                events,
                clock,
                client: TestClient::new(app(state)),
                tokens,
            }
        }

        fn token(&self, role: Role) -> &str {
            &self.tokens.iter().find(|(r, _)| *r == role).unwrap().1
        }

        async fn get(&self, path: &str) -> Value {
            let token = self.token(Role::Viewer);
            let res = self.client.get(path).header("authorization", token).await;
            assert_eq!(res.status(), 200, "{}", res.text());
            res.json()
        }

        async fn change(&self, role: Role, path: &str, body: Value) -> (u16, Value) {
            let request = self.client.patch(path);
            let res = request
                .header("authorization", self.token(role))
                .json(&body)
                .await;
            (res.status().into(), res.json())
        }

        async fn done(&self, path: &str, body: Value) -> Value {
            let (status, answer) = self.change(Role::Developer, path, body).await;
            assert_eq!(status, 200, "{answer}");
            answer
        }
    }

    /// `NAME=value`, `NAME*` for a secret, `NAME^` for an inherited one.
    fn said(view: &Value) -> Vec<String> {
        let list = view["variables"].as_array().unwrap();
        list.iter()
            .map(|v| {
                let name = v["name"].as_str().unwrap();
                assert_eq!(v["secret"].as_bool().unwrap(), v["value"].is_null());
                match v["value"].as_str() {
                    Some(value) => format!("{name}={value}"),
                    None if v["inherited"] == true => format!("{name}^"),
                    None => format!("{name}*"),
                }
            })
            .collect()
    }

    #[tokio::test]
    async fn they_are_written_in_hostrix() {
        let s = Setup::new().await;
        let empty = s.get(PATH).await;
        assert_eq!(
            empty,
            json!({ "environment": "production", "variables": [], "pending": false })
        );

        // One by one: the names and the values say which are secret.
        let body = json!({ "set": {
            "LOG_LEVEL": "info", "API_TOKEN": "tok-12345", "KEYBOARD": "azerty",
            "FEED": "https://max:hunter2@example.com/feed",
        }, "plain": ["KEYBOARD"] });
        let answer = s.done(PATH, body).await;
        let expected = ["API_TOKEN*", "FEED*", "KEYBOARD=azerty", "LOG_LEVEL=info"];
        assert_eq!(said(&answer), expected);
        assert_eq!(answer["applied"], false);

        // A whole file: PORT is HOSTRIX's, an empty secret is not one.
        let file = "# shop\nPORT=3000\nLOG_LEVEL=debug\nSTRIPE_KEY=\nAPI_TOKEN=\"tok-12345\"\nREGION='eu'\n";
        let answer = s.done(PATH, json!({ "dotenv": file })).await;
        assert_eq!(answer["ignored"], json!(["PORT", "STRIPE_KEY"]));
        assert_eq!(answer["set"], json!(["API_TOKEN", "LOG_LEVEL", "REGION"]));
        let now = s.get(PATH).await;
        let expected = [
            "API_TOKEN*",
            "FEED*",
            "KEYBOARD=azerty",
            "LOG_LEVEL=debug",
            "REGION=eu",
        ];
        assert_eq!(said(&now), expected);
        let secrets = s.get("/v1/apps/shop/secrets").await;
        assert_eq!(secrets[0]["version"], 1, "the same value is no new version");

        // They are what the deployments read.
        let shop = s.stores.apps().by_name("shop").await.unwrap();
        let production = s.stores.environments().named(shop.id, "production").await;
        let production = production.unwrap();
        let settings = s.stores.environments().settings(production.id).await;
        let env: Value = serde_json::from_str(&settings.unwrap().env).unwrap();
        assert_eq!(
            env,
            json!({ "KEYBOARD": "azerty", "LOG_LEVEL": "debug", "REGION": "eu" })
        );

        // A plain one becomes a secret, once; what goes away does.
        let body = json!({ "set": { "REGION": "us" }, "secret": ["REGION"], "unset": ["FEED", "KEYBOARD"] });
        let answer = s.done(PATH, body).await;
        assert_eq!(said(&answer), ["API_TOKEN*", "LOG_LEVEL=debug", "REGION*"]);
        let answer = s.done(PATH, json!({ "set": { "REGION": "fr" } })).await;
        assert_eq!(said(&answer)[2], "REGION*", "it stays a secret");

        let log = s.stores.audit().list(&Default::default()).await.unwrap();
        let noted = |action: &str| log.iter().filter(|e| e.action == action).count();
        assert_eq!(noted("environment.variables"), 4);
        assert_eq!(noted("secret.set"), 4);
        assert_eq!(noted("secret.delete"), 1);
        for value in ["tok-12345", "hunter2", "azerty", "debug"] {
            assert!(log.iter().all(|e| !e.details.contains(value)), "{value}");
        }
    }

    #[tokio::test]
    async fn an_environment_has_its_own_over_those_of_the_application() {
        let s = Setup::new().await;
        let body = json!({ "set": { "API_TOKEN": "tok-prod", "LOG_LEVEL": "info" } });
        s.done(PATH, body).await;
        assert_eq!(said(&s.get(STAGING).await), ["API_TOKEN^"]);
        let (status, _) = s
            .change(Role::Developer, STAGING, json!({ "unset": ["API_TOKEN"] }))
            .await;
        assert_eq!(status, 409, "not from here");

        let body = json!({ "set": { "API_TOKEN": "tok-staging", "LOG_LEVEL": "debug" } });
        let answer = s.done(STAGING, body).await;
        assert_eq!(said(&answer), ["API_TOKEN*", "LOG_LEVEL=debug"]);
        assert_eq!(said(&s.get(PATH).await), ["API_TOKEN*", "LOG_LEVEL=info"]);
        let answer = s.done(STAGING, json!({ "unset": ["API_TOKEN"] })).await;
        assert_eq!(said(&answer), ["API_TOKEN^", "LOG_LEVEL=debug"]);
    }

    /// `app` runs in production, given `env` and `secrets`.
    async fn runs(stores: &Stores, app: AppId, env: Value, secrets: Value) {
        let production = stores.environments().named(app, "production").await;
        let production = production.unwrap();
        let build = stores.builds().create(app, &"a".repeat(40)).await;
        let build = build.unwrap().id;
        stores.builds().start(build).await.unwrap();
        let artifact = hostrix_contracts::model::Artifact {
            build,
            location: "hostrix/shop:1".into(),
            sha256: "0".repeat(64),
            mode: hostrix_contracts::model::ExecutionMode::Container,
            start_command: None,
        };
        stores.builds().finish(build, Ok(&artifact)).await.unwrap();
        let config = json!({
            "schema": 1, "artifact": artifact, "mode": "container", "mode_decided_by": "server",
            "mode_reasons": [], "stack": "docker", "framework": null, "port": null,
            "instances": 1, "health": null, "limits": { "memory_mib": null, "cpu_millis": null },
            "env": env, "secrets": secrets, "volumes": [], "commit": "a".repeat(40),
            "branch": null,
        });
        hostrix_release::ReleaseConfig::parse(&config.to_string()).unwrap();
        let releases = stores.releases();
        let release = releases.create(production.id, build, &config).await;
        let environments = stores.environments();
        let release = release.unwrap().id;
        environments
            .set_current_release(production.id, release)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn what_runs_is_deployed_again_when_asked() {
        let s = Setup::new().await;
        let shop = s.stores.apps().by_name("shop").await.unwrap();
        runs(&s.stores, shop.id, json!({}), json!([])).await;
        assert_eq!(s.get(PATH).await["pending"], false);

        let answer = s
            .done(PATH, json!({ "set": { "A": "1" }, "apply": true }))
            .await;
        assert_eq!(answer["applied"], true);
        let asked = s.events.history(&Filter::all().kind("deploy_requested"));
        let EventKind::DeployRequested { commit, .. } = &asked[0].kind else {
            panic!("{asked:?}");
        };
        assert_eq!(commit.as_deref(), Some("a".repeat(40).as_str()));
    }

    #[tokio::test]
    async fn a_project_gives_variables_to_all_its_applications() {
        const SHARED: &str = "/v1/organizations/acme/projects/web/variables";
        let s = Setup::new().await;
        let organizations = s.stores.organizations();
        let acme = organizations.create("acme", "Acme", None).await.unwrap();
        let web = organizations.create_project(acme.id, "web", None).await;
        let web = web.unwrap().id;
        let shop = s.stores.apps().by_name("shop").await.unwrap().id;
        let mut api = NewApp::new("api");
        api.repository = Some("max/api".into());
        let api = s.stores.apps().create(api).await.unwrap().id;
        for app in [shop, api] {
            organizations.put(app, Some(web)).await.unwrap();
        }
        let empty = json!({
            "project": "web", "variables": [], "apps": ["shop", "api"], "pending": false,
        });
        assert_eq!(s.get(SHARED).await, empty);

        let body = json!({ "set": {
            "API_URL": "https://api.shop.com", "MAIL_TOKEN": "tok-mail", "REGION": "eu",
        } });
        let answer = s.done(SHARED, body).await;
        let all = ["API_URL=https://api.shop.com", "MAIL_TOKEN*", "REGION=eu"];
        assert_eq!(said(&answer), all);
        for path in [PATH, STAGING] {
            let seen = s.get(path).await;
            assert_eq!(said(&seen), all);
            let list = seen["variables"].as_array().unwrap().iter();
            assert!(list.into_iter().all(|one| one["shared"] == true));
        }
        // Its own, there: as secret as that of the project.
        let answer = s
            .done(
                PATH,
                json!({ "set": { "REGION": "fr", "MAIL_TOKEN": "tok-own" } }),
            )
            .await;
        assert_eq!(said(&answer)[1..], ["MAIL_TOKEN*", "REGION=fr"]);
        assert_eq!(answer["variables"][2]["shared"], false);
        let theirs = s
            .get("/v1/apps/api/environments/production/variables")
            .await;
        assert_eq!(said(&theirs), all);
        let (status, _) = s
            .change(Role::Developer, PATH, json!({ "unset": ["API_URL"] }))
            .await;
        assert_eq!(status, 409, "it is the project's");
        let answer = s
            .done(PATH, json!({ "unset": ["REGION", "MAIL_TOKEN"] }))
            .await;
        assert_eq!(said(&answer), all, "that of the project again");

        // All those that run are deployed again.
        runs(
            &s.stores,
            shop,
            json!({ "API_URL": "https://api.shop.com" }),
            json!(["MAIL_TOKEN"]),
        )
        .await;
        assert_eq!(s.get(SHARED).await["pending"], false);
        s.clock.advance(std::time::Duration::from_secs(1));
        let answer = s
            .done(SHARED, json!({ "unset": ["REGION"], "apply": true }))
            .await;
        assert_eq!(answer["pending"], true, "until it is deployed: {answer}");
        assert_eq!(s.get(PATH).await["pending"], true);
        let asked = s.events.history(&Filter::all().kind("deploy_requested"));
        assert_eq!(asked.len(), 1, "the other runs nowhere: {asked:?}");
        assert_eq!(asked[0].app, Some(shop));

        // A secret of the project, as one of an application: for the builds
        // too, set back, revoked, and who holds it.
        const SECRETS: &str = "/v1/organizations/acme/projects/web/secrets";
        let mail = format!("{SECRETS}/MAIL_TOKEN");
        let asked = async |role, request: paquets::test::TestRequest, body: Value| {
            let request = request.header("authorization", s.token(role));
            let answer = request.json(&body).await;
            let said = serde_json::from_str::<Value>(&answer.text()).unwrap_or_default();
            (answer.status().as_u16(), said)
        };
        let version = [("project:MAIL_TOKEN".to_owned(), 1)];
        let secrets = s.stores.secrets();
        let given = secrets.set_given(shop, "production", &version);
        given.await.unwrap();
        let body = json!({ "value": "tok-newer", "at": ["build", "run"] });
        let answer = asked(Role::Developer, s.client.put(&mail), body).await;
        let set = json!({ "name": "MAIL_TOKEN", "version": 2, "at": ["build", "run"] });
        assert_eq!(answer, (200, set));
        assert_eq!(s.get(SECRETS).await[0]["at"], json!(["build", "run"]));
        let history = asked(Role::Developer, s.client.get(&mail), json!({})).await;
        assert_eq!(history.1["held"][0]["environment"], "shop/production");
        let revoke = format!("{mail}/revoke");
        for role in [Role::Viewer, Role::Guest] {
            let refused = asked(role, s.client.post(&revoke), json!({ "older": true })).await;
            assert_eq!(refused.0, 403, "{role:?}");
        }
        let body = json!({ "older": true });
        let (status, revoked) = asked(Role::Developer, s.client.post(&revoke), body).await;
        assert_eq!(status, 200, "{revoked}");
        assert_eq!(revoked["versions"], json!([1]));
        assert_eq!(revoked["held_by"], json!(["shop/production"]));
        let nothing = asked(Role::Developer, s.client.put(&mail), json!({})).await;
        assert_eq!(nothing.0, 400);
        let other = format!("{SECRETS}/NOPE");
        let absent = asked(Role::Developer, s.client.delete(&other), json!({})).await;
        assert_eq!(absent.0, 404);

        // Out of the project, it keeps what it runs with.
        let owner = s.token(Role::Owner);
        let out = s.client.delete("/v1/apps/shop/project");
        let out = out.header("authorization", owner).await;
        assert_eq!(out.status(), 204, "{}", out.text());
        let kept = s.get(PATH).await;
        assert_eq!(said(&kept), all[..2]);
        assert_eq!(kept["variables"][0]["shared"], false);

        for (expected, role, body) in [
            (400, Role::Developer, json!({})),
            (400, Role::Developer, json!({ "set": { "PORT": "1" } })),
            (404, Role::Developer, json!({ "unset": ["NOPE"] })),
            (
                409,
                Role::Developer,
                json!({ "set": { "MAIL_TOKEN": "x" }, "plain": ["MAIL_TOKEN"] }),
            ),
            (403, Role::Viewer, json!({ "set": { "A": "1" } })),
            (403, Role::Guest, json!({ "set": { "A": "1" } })),
        ] {
            let (status, answer) = s.change(role, SHARED, body.clone()).await;
            assert_eq!(status, expected, "{role:?} {body}: {answer}");
        }
        let log = s.stores.audit().list(&Default::default()).await.unwrap();
        let noted = log.iter().filter(|e| e.action == "project.variables");
        assert_eq!(noted.count(), 2);
        assert!(log.iter().all(|e| !e.details.contains("tok-")));
    }

    #[tokio::test]
    async fn what_cannot_be_is_refused_whole() {
        let s = Setup::new().await;
        let refused = [
            (400, json!({})),
            (400, json!({ "set": { "PORT": "1" } })),
            (400, json!({ "set": { "HOSTRIX_X": "1" } })),
            (400, json!({ "set": { "A": "1", "1B": "2" } })),
            (400, json!({ "set": { "A": "1", "B@staging": "2" } })),
            (400, json!({ "set": { "A": "1", "API_TOKEN": "" } })),
            (400, json!({ "set": { "A": "1" }, "unset": ["A"] })),
            (400, json!({ "set": { "A": "1" }, "secret": ["B"] })),
            (
                400,
                json!({ "set": { "A": "1" }, "secret": ["A"], "plain": ["A"] }),
            ),
            (400, json!({ "set": { "A": "1", "B": "\0" } })),
            (
                400,
                json!({ "set": { "U": "https://a:hunter2@b.c" }, "plain": ["U"] }),
            ),
            (400, json!({ "dotenv": "A=1\nhunter2" })),
            (404, json!({ "set": { "A": "1" }, "unset": ["B"] })),
        ];
        for (expected, body) in refused {
            let (status, answer) = s.change(Role::Developer, PATH, body.clone()).await;
            assert_eq!(status, expected, "{body}: {answer}");
            assert!(!answer.to_string().contains("hunter2"), "{answer}");
        }
        assert_eq!(said(&s.get(PATH).await), Vec::<String>::new());
        s.done(PATH, json!({ "set": { "API_TOKEN": "x" } })).await;
        let body = json!({ "set": { "API_TOKEN": "x" }, "plain": ["API_TOKEN"] });
        assert_eq!(s.change(Role::Developer, PATH, body).await.0, 409);

        // Reading is for whoever sees the application; writing is not.
        for role in [Role::Viewer, Role::Operator, Role::Security, Role::Guest] {
            let body = json!({ "set": { "A": "1" } });
            assert_eq!(s.change(role, PATH, body).await.0, 403, "{role:?}");
        }
    }
}

mod regions {
    use super::given_roles::{world, world_with};
    use super::*;
    use hostrix_billing::meter::{Measured, Measures, Quantities, day_of};

    #[tokio::test]
    async fn one_server_is_a_region_and_others_are_added() {
        let w = world().await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let admin = w.of(Role::Admin);
        let stores = &w.stores;
        stores.resources().ensure_local().await.unwrap();
        assert_eq!(w.get("/v1/regions", w.of(Role::Developer)).await.0, 403);
        let (_, listed) = w.get("/v1/regions", admin).await;
        documented::conforms(&doc, "GET", "/v1/regions", 200, &listed);
        assert_eq!(listed[0]["name"], "local");
        assert_eq!(listed[0]["zones"][0]["name"], "local-a");
        assert_eq!(listed[0]["zones"][0]["server"], true);

        // Sent twice with the same key: made once.
        let paris = serde_json::json!({ "name": "paris", "title": "Paris", "country": "FR" });
        let mut ids = Vec::new();
        for _ in 0..2 {
            let answer = w
                .client
                .post("/v1/regions")
                .header("authorization", admin)
                .header("idempotency-key", "first-paris")
                .json(&paris)
                .await;
            assert_eq!(answer.status(), 201);
            let made: Value = answer.json();
            documented::conforms(&doc, "POST", "/v1/regions", 201, &made);
            ids.push(made["id"].clone());
        }
        assert_eq!(ids[0], ids[1]);
        assert_eq!(w.status("POST", "/v1/regions", admin, paris).await, 409);
        let bad = serde_json::json!({ "name": "rome", "country": "italy" });
        assert_eq!(w.status("POST", "/v1/regions", admin, bad).await, 400);

        // Two change it from the same version: the second is told.
        let change = serde_json::json!({ "title": "Paname", "country": "FR", "version": 1 });
        let path = "/v1/regions/paris";
        let (status, changed) = w.call("PUT", path, admin, change.clone()).await;
        assert_eq!((status, &changed["version"]), (200, &2.into()), "{changed}");
        documented::conforms(&doc, "PUT", "/v1/regions/:region", 200, &changed);
        let (status, stale) = w.call("PUT", path, admin, change).await;
        assert_eq!(status, 409);
        assert!(stale.to_string().contains("version 2, not 1"), "{stale}");

        // A zone in it, and a node in the zone.
        let zone = serde_json::json!({ "name": "a" });
        let zones = "/v1/regions/paris/zones";
        let (status, with) = w.call("POST", zones, admin, zone.clone()).await;
        assert_eq!(status, 201, "{with}");
        documented::conforms(&doc, "POST", "/v1/regions/:region/zones", 201, &with);
        assert_eq!(w.status("POST", zones, admin, zone).await, 409);
        stores.nodes().register("paris-1", None).await.unwrap();
        let (_, listed) = w.get("/v1/regions", admin).await;
        assert_eq!(listed[0]["zones"][0]["nodes"][0]["name"], "paris-1");
        let home = serde_json::json!({ "region": "paris", "zone": "a" });
        let (status, placed) = w.call("PUT", "/v1/nodes/paris-1/zone", admin, home).await;
        assert_eq!(status, 200, "{placed}");
        documented::conforms(&doc, "PUT", "/v1/nodes/:name/zone", 200, &placed);
        let node = &placed["zones"][0]["nodes"][0];
        assert_eq!(node["name"], "paris-1");
        assert_eq!(node["machine"], Value::Null);

        // What it says of itself is in the inventory; what it has free
        // counts once it takes instances.
        let mut record = stores.nodes().get("paris-1").await.unwrap();
        record.capacity =
            r#"{"cpu_millis":4000,"memory_mib":8000,"disk_mib":50000,"ports":900}"#.into();
        stores.nodes().save(&record).await.unwrap();
        let made = r#"{"cpu":"AMD EPYC","cores":4,"memory_mib":16000,"disk_mib":80000}"#;
        let nodes = stores.nodes();
        nodes.set_machine("paris-1", made.into()).await.unwrap();
        for (state, free) in [("registered", 0), ("online", 8000)] {
            record.state = state.into();
            stores.nodes().save(&record).await.unwrap();
            let (_, listed) = w.get("/v1/regions", admin).await;
            documented::conforms(&doc, "GET", "/v1/regions", 200, &listed);
            assert_eq!(listed[1]["free"]["memory_mib"], free, "{listed}");
            assert_eq!(listed[1]["zones"][0]["free"]["memory_mib"], free);
            assert_eq!(listed[0]["free"]["memory_mib"], 0);
            assert_eq!(listed[1]["zones"][0]["nodes"][0]["machine"]["cores"], 4);
        }

        // Out for a maintenance, then back; not the one of this server.
        let none = Value::Null;
        for (action, state) in [("drain", "draining"), ("reintegrate", "active")] {
            let to = format!("{path}/{action}");
            let (status, now) = w.call("POST", &to, admin, none.clone()).await;
            assert_eq!((status, &now["state"]), (200, &state.into()), "{now}");
            let route = format!("/v1/regions/:region/{action}");
            documented::conforms(&doc, "POST", &route, 200, &now);
            assert_eq!(w.status("POST", &to, admin, none.clone()).await, 409);
        }
        let local = w.status("POST", "/v1/regions/local/drain", admin, none.clone());
        assert_eq!(local.await, 409);
        let labels = stores.nodes().settings("paris-1").await.unwrap().labels;
        assert_eq!(labels, r#"{"region":"paris","zone":"a"}"#);
        let nowhere = serde_json::json!({ "region": "local", "zone": "a" });
        let missing = w.status("PUT", "/v1/nodes/paris-1/zone", admin, nowhere);
        assert_eq!(missing.await, 404);

        // Nothing goes away with something in it, nor does this server.
        for full in ["/v1/regions/paris/zones/a", path, "/v1/regions/local"] {
            assert_eq!(w.status("DELETE", full, admin, none.clone()).await, 409);
        }
        let local = "/v1/regions/local/zones/local-a";
        assert_eq!(w.status("DELETE", local, admin, none.clone()).await, 409);
        let home = serde_json::json!({ "region": "local", "zone": "local-a" });
        let moved = w.status("PUT", "/v1/nodes/paris-1/zone", admin, home);
        assert_eq!(moved.await, 200);
        for empty in ["/v1/regions/paris/zones/a", path] {
            assert_eq!(w.status("DELETE", empty, admin, none.clone()).await, 204);
        }
        assert_eq!(w.status("DELETE", path, admin, none).await, 404);
    }

    #[tokio::test]
    async fn the_cluster_of_a_region_is_registered_asked_and_removed() {
        use super::given_roles::world_with;

        let nothing = Value::Null;
        // Without `[cluster] listen`, there is none.
        let alone = world().await;
        let admin = alone.of(Role::Admin);
        assert_eq!(alone.get("/v1/clusters", admin).await.0, 503);
        let (_, uplink) = alone.get("/v1/uplink", admin).await;
        assert_eq!(uplink, serde_json::json!({ "link": null }));

        let w = world_with(|state, dir| {
            let registry = hostrix_nodes::Registry::open(
                &dir.join("cluster"),
                state.stores.clone(),
                state.stores.clock().clone(),
                state.events.clone(),
                std::time::Duration::from_secs(30),
            );
            state.nodes = Some(registry.unwrap());
        })
        .await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        w.stores.resources().ensure_local().await.unwrap();
        let region = serde_json::json!({ "name": "france" });
        assert_eq!(w.status("POST", "/v1/regions", admin, region).await, 201);

        let all = "/v1/clusters";
        let new = serde_json::json!({ "name": "paris", "region": "france" });
        assert_eq!(w.status("POST", all, developer, new.clone()).await, 403);
        let (status, given) = w.call("POST", all, admin, new.clone()).await;
        assert_eq!(status, 201, "{given}");
        documented::conforms(&doc, "POST", all, 201, &given);
        assert_eq!(w.status("POST", all, admin, new).await, 409);
        for (bad, status) in [
            (
                serde_json::json!({ "name": "lyon", "region": "local" }),
                400,
            ),
            (
                serde_json::json!({ "name": "lyon", "region": "spain" }),
                404,
            ),
        ] {
            assert_eq!(w.status("POST", all, admin, bad).await, status);
        }
        let (_, listed) = w.get(all, admin).await;
        documented::conforms(&doc, "GET", all, 200, &listed);
        assert_eq!(listed[0]["state"], "registered");
        // Its region holds something: it stays.
        let region = w.status("DELETE", "/v1/regions/france", admin, nothing.clone());
        assert_eq!(region.await, 409);

        // What it said, and what happened there.
        let shop = AppId::new();
        let commit = "1".repeat(40);
        let report = serde_json::json!({
            "total": 1, "nodes": [{ "name": "par-1", "state": "online" }],
            "apps": [{ "id": shop, "name": "shop", "environment": "production",
                "commit": commit, "version": 4 }],
        });
        let (now, report) = (w.stores.now(), report.to_string());
        let clusters = w.stores.clusters();
        let said = clusters.change("paris", move |c| {
            c.report.clone_from(&report);
            c.reported_at = Some(now);
            c.orders = true;
        });
        said.await.unwrap();
        let event = serde_json::json!({ "type": "deployment_failed", "at": now, "app": shop });
        let taken = clusters.take_events("paris", &[(1, event)]).await;
        taken.unwrap();

        let one = "/v1/clusters/paris";
        let orders = "/v1/clusters/paris/orders";
        let deploy = serde_json::json!({ "do": "deploy", "app": "shop" });
        assert_eq!(
            w.status("POST", orders, developer, deploy.clone()).await,
            403
        );
        let mut ids = Vec::new();
        for _ in 0..2 {
            let answer = w
                .client
                .post(orders)
                .header("authorization", admin)
                .header("idempotency-key", "k")
                .json(&deploy)
                .await;
            assert_eq!(answer.status(), 202);
            let order: Value = answer.json();
            documented::conforms(&doc, "POST", "/v1/clusters/:cluster/orders", 202, &order);
            assert_eq!(order["expect"], commit.as_str(), "what serves there");
            ids.push(order["id"].as_str().unwrap().to_owned());
        }
        assert_eq!(ids[0], ids[1], "one order");
        for (bad, status) in [
            (serde_json::json!({ "do": "deploy", "app": "bank" }), 404),
            (
                serde_json::json!({ "do": "deploy", "app": "shop", "commit": "x" }),
                400,
            ),
            (
                serde_json::json!({ "do": "deploy", "app": "shop", "instances": 2 }),
                400,
            ),
            (
                serde_json::json!({ "do": "restart", "app": "shop", "commit": commit }),
                400,
            ),
            (
                serde_json::json!({ "do": "restart", "app": "shop", "environment": "staging" }),
                400,
            ),
            (serde_json::json!({ "do": "scale", "app": "shop" }), 400),
            (
                serde_json::json!({ "do": "scale", "app": "shop", "instances": 0 }),
                400,
            ),
            (serde_json::json!({ "do": "delete", "app": "shop" }), 400),
            (
                serde_json::json!({ "do": "restart", "app": "shop", "valid_minutes": 0 }),
                400,
            ),
        ] {
            let said = w.call("POST", orders, admin, bad.clone()).await;
            assert_eq!(said.0, status, "{bad}: {}", said.1);
        }
        let (_, detail) = w.get(one, admin).await;
        documented::conforms(&doc, "GET", "/v1/clusters/:cluster", 200, &detail);
        assert_eq!(detail["cluster"]["nodes"][0]["name"], "par-1");
        assert_eq!(detail["events"][0]["app"], "shop");
        assert_eq!(detail["orders"].as_array().unwrap().len(), 1);

        // Not given yet: cancelled, once.
        let cancel = format!("{orders}/{}", ids[0]);
        let (status, order) = w.call("DELETE", &cancel, admin, nothing.clone()).await;
        assert_eq!((status, &order["state"]), (200, &"cancelled".into()));
        let route = "/v1/clusters/:cluster/orders/:order";
        documented::conforms(&doc, "DELETE", route, 200, &order);
        assert_eq!(
            w.status("DELETE", &cancel, admin, nothing.clone()).await,
            409
        );

        assert_eq!(w.status("DELETE", one, admin, nothing.clone()).await, 204);
        assert_eq!(w.status("DELETE", one, admin, nothing.clone()).await, 404);
        assert_eq!(w.get(one, admin).await.0, 404);
        let region = w.status("DELETE", "/v1/regions/france", admin, nothing);
        assert_eq!(region.await, 204);
        // Who did it is kept, never the keys.
        let audit = w.stores.audit().list(&Default::default()).await.unwrap();
        let audit = serde_json::to_string(&audit).unwrap();
        for action in ["register", "order", "cancel", "remove"] {
            assert!(audit.contains(&format!("cluster.{action}")), "{action}");
        }
        assert!(!audit.contains(given["protocol_key"].as_str().unwrap()));
    }

    #[tokio::test]
    async fn what_was_used_is_said_to_who_may_see_it() {
        #[derive(Debug)]
        struct Said(std::sync::Mutex<Vec<Measured>>);
        impl Measures for Said {
            fn take(&self, app: Option<AppId>) -> Vec<Measured> {
                let mut said = self.0.lock().unwrap();
                let of = |m: &mut Measured| app.is_none_or(|app| app == m.app);
                said.extract_if(.., of).collect()
            }
            fn put_back(&self, measured: Measured) {
                self.0.lock().unwrap().push(measured);
            }
        }
        let measures = Arc::new(Said(Vec::new().into()));
        let w = world_with(|state, _| state.meter.measuring(measures.clone())).await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let admin = w.of(Role::Admin);
        let stores = &w.stores;
        let organizations = stores.organizations();
        let acme = organizations.create("acme", "", None).await.unwrap();
        let web = organizations.create_project(acme.id, "web", None);
        web.await.unwrap();
        let app = stores
            .apps()
            .create(hostrix_database::stores::NewApp::new("counted"))
            .await
            .unwrap();
        let measured = Measured {
            app: app.id,
            day: day_of(stores.now()),
            secs: 3600,
            quantities: Quantities {
                cpu_milli_secs: 3_600_000,
                requests: 7,
                ..Quantities::default()
            },
        };
        measures.put_back(measured);

        // It moves: what it used until then was used by the installation.
        let place = serde_json::json!({ "organization": "acme", "project": "web" });
        let moved = w.status("PUT", "/v1/apps/counted/project", admin, place);
        assert_eq!(moved.await, 200);
        measures.put_back(measured);
        let gone = w.status(
            "DELETE",
            "/v1/apps/counted?confirm=counted",
            admin,
            Value::Null,
        );
        assert_eq!(gone.await, 204);

        let from = (stores.now() - chrono::Duration::days(2)).format("%Y-%m-%d");
        let all = format!("/v1/consumption?from={from}");
        let (status, used) = w.call("GET", &all, admin, Value::Null).await;
        assert_eq!(status, 200, "{used}");
        documented::conforms(&doc, "GET", "/v1/consumption", 200, &used);
        assert_eq!(used["resources"][0]["name"], "counted");
        assert_eq!(used["resources"][0]["organization"], Value::Null);
        assert_eq!(used["total"]["cpu_hours"], 2.0);
        assert_eq!(used["total"]["requests"], 14);
        assert_eq!(used["days"].as_array().unwrap().len(), 1);

        let theirs = "/v1/organizations/acme/consumption";
        let (status, used) = w.call("GET", theirs, admin, Value::Null).await;
        assert_eq!(status, 200, "{used}");
        let route = "/v1/organizations/:org/consumption";
        documented::conforms(&doc, "GET", route, 200, &used);
        assert_eq!(used["resources"].as_array().unwrap().len(), 1);
        assert_eq!(used["total"]["requests"], 7);

        // A rule keeps from what is inside of what they see.
        let rule = serde_json::json!({
            "permissions": ["view_metrics"], "networks": ["203.0.113.0/24"],
            "on": { "organization": "acme" },
        });
        let rule = w.status("PUT", "/v1/access-rules/acme", w.of(Role::Owner), rule);
        assert_eq!(rule.await, 200);
        let (_, used) = w.call("GET", &all, admin, Value::Null).await;
        assert_eq!(used["total"]["requests"], 7, "{used}");
        assert_eq!(w.status("GET", theirs, admin, Value::Null).await, 403);
        for wrong in [
            "month=hier",
            "form=2026-11-01",
            "to=2026-11-01",
            "month=2026-11&from=2026-11-01",
        ] {
            let path = format!("/v1/consumption?{wrong}");
            assert_eq!(
                w.status("GET", &path, admin, Value::Null).await,
                400,
                "{wrong}"
            );
        }
    }

    #[tokio::test]
    async fn what_is_used_costs_what_the_prices_say() {
        use hostrix_billing::price::{UNIT, month_of};
        use hostrix_database::models::UsageDay;
        use serde_json::json;

        let w = world().await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let admin = w.of(Role::Admin);
        let nothing = Value::Null;
        let organizations = w.stores.organizations();
        let acme = organizations.create("acme", "", None).await.unwrap().id;
        // One who runs the organisation, and only it.
        let given = organizations.give(acme, w.ana.0, Role::Admin, None).await;
        given.unwrap();
        let ana = w.ana.1.as_str();

        let now = w.stores.now();
        let last = month_of(month_of(now) - chrono::Duration::days(1));
        let named = last.format("%Y-%m").to_string();
        let row = UsageDay {
            organization: Some(acme),
            cpu_milli_secs: 10 * 3_600_000,
            counted_secs: 3600,
            ..UsageDay::nothing("vm_1", "machine", "db-1", last, last)
        };
        w.stores.ledger().add(row).await.unwrap();

        let asked = async |method: &str, path: &str, auth: &str, body: Value| {
            let route = path.split('?').next().unwrap();
            let route = route.replace("/acme/", "/:org/");
            let route = route.replace("/plans/small", "/plans/:plan");
            let route = match route.rsplit_once('/') {
                Some((before, last)) if last.starts_with("20") => format!("{before}/:number"),
                _ => route,
            };
            let (status, answer) = w.call(method, path, auth, body).await;
            if status < 300 && status != 204 {
                documented::conforms(&doc, method, &route, status, &answer);
            }
            (status, answer)
        };

        // Who bills, in what: only who manages the installation says so.
        let settings = "/v1/billing/settings";
        let (_, before) = asked("GET", settings, admin, nothing.clone()).await;
        assert_eq!(before["currency"], "EUR");
        let ours = json!({ "currency": "EUR", "seller": "Host & Co", "tax_bps": 2000 });
        assert_eq!(asked("PUT", settings, ana, ours.clone()).await.0, 403);
        assert_eq!(asked("PUT", settings, admin, ours).await.0, 200);
        for wrong in [
            json!({ "currency": "euro" }),
            json!({ "currency": "EUR", "tax_bps": -1 }),
            json!({ "currency": "EUR", "seller": "x".repeat(201) }),
        ] {
            assert_eq!(asked("PUT", settings, admin, wrong).await.0, 400);
        }

        // The first prices may start in the past, the next ones not.
        let tariffs = "/v1/billing/tariffs";
        let prices =
            json!({ "since": last.format("%F").to_string(), "rates": { "cpu_hour": UNIT } });
        let (status, first) = asked("POST", tariffs, admin, prices.clone()).await;
        assert_eq!(status, 201, "{first}");
        assert_eq!(asked("POST", tariffs, admin, prices).await.0, 400);
        let wrong = json!({ "kinds": { "car": {} } });
        assert_eq!(asked("POST", tariffs, admin, wrong).await.0, 400);
        let soon = (now + chrono::Duration::days(3)).format("%F").to_string();
        let soon = json!({ "since": soon, "rates": { "cpu_hour": 2 * UNIT } });
        let (_, soon) = asked("POST", tariffs, admin, soon).await;
        let one = |tariff: &Value| format!("{tariffs}/{}", tariff["id"]);
        let (first, soon) = (one(&first), one(&soon));
        let gone = w.status("DELETE", &first, admin, nothing.clone());
        assert_eq!(gone.await, 409);
        for status in [204, 404] {
            let gone = w.status("DELETE", &soon, admin, nothing.clone());
            assert_eq!(gone.await, status);
        }
        let (_, all) = asked("GET", tariffs, admin, nothing.clone()).await;
        assert_eq!(all.as_array().unwrap().len(), 1);

        // A plan, a discount and a credit, that nobody gives to themselves.
        let plan = json!({ "monthly": 20 * UNIT, "included": 25 * UNIT });
        let (status, plan) = asked("PUT", "/v1/billing/plans/small", admin, plan).await;
        assert_eq!(status, 200, "{plan}");
        let bad = asked(
            "PUT",
            "/v1/billing/plans/Big!",
            admin,
            json!({ "monthly": 1 }),
        );
        assert_eq!(bad.await.0, 400);
        let (_, all) = asked("GET", "/v1/billing/plans", admin, nothing.clone()).await;
        assert_eq!(all[0]["name"], "small");
        let credits = "/v1/organizations/acme/credits";
        let credit = json!({ "amount": 3 * UNIT, "reason": "an outage" });
        let subscribe = "/v1/organizations/acme/plan";
        let off = "/v1/organizations/acme/discount";
        let half = json!({ "percent": 50, "reason": "friends" });
        for (method, path, body) in [
            ("POST", credits, credit.clone()),
            ("PUT", subscribe, json!({ "plan": "small" })),
            ("PUT", off, half.clone()),
        ] {
            assert_eq!(asked(method, path, ana, body).await.0, 403, "{path}");
        }
        let (status, credit) = asked("POST", credits, admin, credit).await;
        assert_eq!(status, 201, "{credit}");
        let late = json!({ "amount": 1, "reason": "x", "expires": "2020-01-01" });
        assert_eq!(asked("POST", credits, admin, late).await.0, 400);
        let unknown = asked("PUT", subscribe, admin, json!({ "plan": "huge" }));
        assert_eq!(unknown.await.0, 404);
        let past = json!({ "plan": "small", "since": named });
        assert_eq!(asked("PUT", subscribe, admin, past).await.0, 400);
        let (status, billing) = asked("PUT", subscribe, admin, json!({ "plan": "small" })).await;
        assert_eq!(status, 200, "{billing}");
        assert_eq!(asked("PUT", off, admin, half).await.0, 200);

        // Its budget is its own.
        let budget = "/v1/organizations/acme/budget";
        let (status, billing) = asked("PUT", budget, ana, json!({ "amount": 5 * UNIT })).await;
        assert_eq!((status, &billing["budget"]), (200, &json!(5 * UNIT)));
        assert_eq!(billing["discounts"][0]["percent"], 50);
        let zero = asked("PUT", budget, ana, json!({ "amount": 0 }));
        assert_eq!(zero.await.0, 400);
        // What is not said is not taken for null.
        assert_eq!(asked("PUT", budget, ana, json!({})).await.0, 400);
        let since = json!({ "since": now.format("%Y-%m").to_string() });
        assert_eq!(asked("PUT", subscribe, admin, since).await.0, 400);

        // The month under way: the plan, and half off.
        let bill = "/v1/organizations/acme/bill";
        let (status, under_way) = asked("GET", bill, ana, nothing.clone()).await;
        assert_eq!(status, 200, "{under_way}");
        assert_eq!(under_way["discount"], 10 * UNIT);
        assert_eq!(under_way["credit"], 3 * UNIT);
        assert_eq!(under_way["net"], 7 * UNIT);
        assert_eq!(under_way["total"], 8_400_000);
        let later = (now + chrono::Duration::days(40)).format("%Y-%m");
        for wrong in ["month=2026-13".to_owned(), format!("month={later}")] {
            let path = format!("{bill}?{wrong}");
            assert_eq!(asked("GET", &path, ana, nothing.clone()).await.0, 400);
        }

        // Last month is closed: it had neither plan nor discount.
        let close = "/v1/billing/close";
        let this = json!({ "month": now.format("%Y-%m").to_string() });
        assert_eq!(asked("POST", close, admin, this).await.0, 409);
        let month = json!({ "month": named });
        assert_eq!(asked("POST", close, ana, month.clone()).await.0, 403);
        if now < month_of(now) + chrono::Duration::hours(2) {
            return; // Just over: it cannot be closed yet.
        }
        let (status, made) = asked("POST", close, admin, month.clone()).await;
        assert_eq!(status, 200, "{made}");
        let number = made["invoices"][0].as_str().unwrap().to_owned();
        let (_, again) = asked("POST", close, admin, month).await;
        assert_eq!(again["invoices"], json!([]));
        let invoice = format!("/v1/organizations/acme/invoices/{number}");
        let (status, it) = asked("GET", &invoice, ana, nothing.clone()).await;
        assert_eq!(status, 200, "{it}");
        assert_eq!(
            (&it["usage"], &it["net"]),
            (&json!(10 * UNIT), &json!(7 * UNIT))
        );
        assert_eq!(it["lines"][0]["name"], "db-1");
        let (_, months) = asked("GET", "/v1/organizations/acme/bills", ana, nothing.clone()).await;
        assert_eq!(months.as_array().unwrap().len(), 2, "{months}");
        assert_eq!(months[1]["number"], number.as_str());
        // What the credit paid is gone.
        let (_, billing) = asked(
            "GET",
            "/v1/organizations/acme/billing",
            ana,
            nothing.clone(),
        )
        .await;
        assert_eq!(billing["credits"][0]["left"], 0);

        for (format, kind, holds) in [
            ("csv", "text/csv", "db-1"),
            ("markdown", "text/markdown", "db-1"),
            ("html", "text/html", "Host &amp; Co"),
        ] {
            let path = format!("{invoice}?format={format}");
            let got = w.client.get(&path).header("authorization", ana).await;
            assert_eq!(got.status(), 200);
            let headers = got.headers();
            let said = headers["content-type"].to_str().unwrap();
            assert!(said.starts_with(kind), "{said}");
            let named = headers["content-disposition"].to_str().unwrap();
            assert!(named.contains(&number), "{named}");
            assert!(got.text().contains(holds), "{format}");
        }
        let path = format!("{invoice}?format=pdf");
        assert_eq!(asked("GET", &path, ana, nothing.clone()).await.0, 400);

        // Every invoice, for who manages the installation.
        let all = "/v1/billing/invoices";
        assert_eq!(asked("GET", all, ana, nothing.clone()).await.0, 403);
        let (_, invoices) = asked(
            "GET",
            &format!("{all}?month={named}"),
            admin,
            nothing.clone(),
        )
        .await;
        assert_eq!(invoices[0]["organization"], "acme");
        let one = format!("{all}/{number}");
        assert_eq!(asked("GET", &one, admin, nothing.clone()).await.0, 200);
        assert_eq!(asked("GET", &one, ana, nothing.clone()).await.0, 403);

        // What was counted since does not change it, and is seen.
        let check = format!("/v1/billing/reconciliation?month={named}");
        let (status, fine) = asked("GET", &check, admin, nothing.clone()).await;
        assert_eq!(status, 200, "{fine}");
        assert_eq!(fine["gaps"], json!([]));

        let back = format!("{credits}/{}", credit["id"]);
        let taken = w.status("DELETE", &back, admin, nothing.clone());
        assert_eq!(taken.await, 204);
        let other = format!("{credits}/99");
        let unknown = w.status("DELETE", &other, admin, nothing.clone());
        assert_eq!(unknown.await, 404);
        let gone = w.status("DELETE", "/v1/billing/plans/small", admin, nothing.clone());
        assert_eq!(gone.await, 204);
        let (_, none) = asked("PUT", budget, ana, json!({ "amount": null })).await;
        assert_eq!(none["budget"], nothing);

        // A rule that keeps a part of it from them keeps its bills too.
        let web = organizations.create_project(acme, "web", None).await;
        let web = web.unwrap();
        let rule = json!({
            "permissions": ["view_metrics"], "networks": ["203.0.113.0/24"],
            "on": { "organization": "acme", "project": "web" },
        });
        let rule = w.call("PUT", "/v1/access-rules/web", w.of(Role::Owner), rule);
        let (status, rule) = rule.await;
        assert_eq!(status, 200, "{rule}");
        for path in [bill, "/v1/organizations/acme/bills", &invoice] {
            assert_eq!(asked("GET", path, ana, nothing.clone()).await.0, 403);
        }
        // Whichever way they are asked for, and whoever asks.
        assert_eq!(asked("GET", &one, admin, nothing.clone()).await.0, 403);
        let (_, none) = asked("GET", all, admin, nothing.clone()).await;
        assert_eq!(none, json!([]));

        // Once the project is gone, an old invoice that names it is kept too.
        let gone = "/v1/organizations/acme/projects/web";
        let gone = w.status("DELETE", gone, admin, nothing.clone()).await;
        assert_eq!(gone, 204);
        assert_eq!(asked("GET", &invoice, ana, nothing.clone()).await.0, 200);
        let row = UsageDay {
            organization: Some(acme),
            project: Some(web.id),
            cpu_milli_secs: 3_600_000,
            counted_secs: 3600,
            ..UsageDay::nothing("vm_2", "machine", "secret", month_of(now), month_of(now))
        };
        w.stores.ledger().add(row).await.unwrap();
        assert_eq!(asked("GET", bill, ana, nothing.clone()).await.0, 403);
        assert_eq!(asked("GET", &invoice, ana, nothing.clone()).await.0, 200);

        // One who may not see how it is billed does not learn it by changing it.
        let rule = json!({
            "permissions": ["view_metrics"], "networks": ["203.0.113.0/24"],
            "on": { "organization": "acme" },
        });
        let rule = w.call("PUT", "/v1/access-rules/acme", w.of(Role::Owner), rule);
        assert_eq!(rule.await.0, 200);
        let amount = json!({ "amount": UNIT });
        assert_eq!(asked("PUT", budget, ana, amount).await.0, 403);
        let kept = w.stores.billing().budget(acme).await.unwrap();
        assert!(kept.is_none(), "nothing was changed");
    }

    #[tokio::test]
    async fn an_organisation_has_limits_on_the_cloud() {
        let w = world().await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let admin = w.of(Role::Admin);
        let new = serde_json::json!({ "name": "acme" });
        let made = w.status("POST", "/v1/organizations", admin, new);
        assert_eq!(made.await, 201);
        let path = "/v1/organizations/acme/capacity";
        let route = "/v1/organizations/:org/capacity";
        let (_, none) = w.get(path, admin).await;
        documented::conforms(&doc, "GET", route, 200, &none);
        assert_eq!(none["version"], 0);
        let limits = serde_json::json!({ "limits": { "volumes": 2, "memory_mib": 4096 } });
        for version in 1..=2 {
            let (status, set) = w.call("PUT", path, admin, limits.clone()).await;
            assert_eq!((status, &set["version"]), (200, &version.into()), "{set}");
            documented::conforms(&doc, "PUT", route, 200, &set);
            assert_eq!(set["limits"]["volumes"], 2);
        }
        let old = serde_json::json!({ "limits": {}, "version": 1 });
        assert_eq!(w.status("PUT", path, admin, old).await, 409);
        let odd = serde_json::json!({ "limits": { "unicorns": 2 } });
        assert_eq!(w.status("PUT", path, admin, odd).await, 400);
        let developer = w.of(Role::Developer);
        assert_eq!(w.status("PUT", path, developer, limits).await, 403);
        // Its quota goes with it.
        let gone = "/v1/organizations/acme?confirm=acme";
        assert_eq!(w.status("DELETE", gone, admin, Value::Null).await, 204);
    }
}

mod quorum {
    use super::given_roles::world;
    use super::*;

    #[tokio::test]
    async fn a_server_alone_leads_and_adds_no_other() {
        let w = world().await;
        let (admin, guest) = (w.of(Role::Admin), w.of(Role::Guest));
        assert_eq!(w.get("/health/leader", admin).await.0, 200);
        let (status, seen) = w.get("/v1/quorum", admin).await;
        assert_eq!((status, &seen["quorum"]), (200, &Value::Null));
        assert_eq!(w.get("/v1/quorum", guest).await.0, 403);
        let new = serde_json::json!({ "name": "cloud-2", "address": "cloud-2:7444" });
        for (method, path, body) in [
            ("POST", "/v1/quorum/servers", new),
            ("DELETE", "/v1/quorum/servers/cloud-2", Value::Null),
            ("POST", "/v1/quorum/servers/cloud-2/lead", Value::Null),
        ] {
            let (status, said) = w.call(method, path, admin, body.clone()).await;
            assert_eq!(status, 503, "{path}: {said}");
            assert_eq!(w.status(method, path, guest, body).await, 403, "{path}");
        }
    }
}

mod machines {
    use super::given_roles::world_with;
    use super::*;
    use hostrix_compute::Compute;
    use hostrix_compute::catalog::Catalog;
    use hostrix_compute::simulated::SimulatedHost;
    use hostrix_contracts::cloud::{Capacity, Hypervisor, MachineState};

    #[tokio::test]
    async fn a_bucket_its_objects_its_links_and_its_keys() {
        use hostrix_objects::{Objects, s3};
        use hostrix_secrets::{Keyring, MasterKey, Vault};

        let dir = tempfile::tempdir().unwrap();
        let mut made = None;
        let w = world_with(|state, _| {
            let keyring = Keyring::with_key(MasterKey::generate().unwrap());
            let objects = Objects::new(
                Arc::new(state.stores.resources()),
                state.stores.clone(),
                Vault::new(state.stores.clone(), keyring),
                dir.path().to_owned(),
            );
            state.buckets = Some(crate::buckets::Buckets {
                objects: objects.clone(),
                url: "http://s3.example".into(),
            });
            made = Some(objects);
        })
        .await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        let guest = w.of(Role::Viewer);
        for name in ["acme", "other"] {
            let new = serde_json::json!({ "name": name });
            assert_eq!(w.status("POST", "/v1/organizations", admin, new).await, 201);
        }

        let (all, route) = (
            "/v1/organizations/acme/buckets",
            "/v1/organizations/:org/buckets",
        );
        let new = serde_json::json!({ "name": "photos", "limit_mib": 5, "settings": { "versions": true } });
        assert_eq!(w.status("POST", all, guest, new.clone()).await, 403);
        let (status, bucket) = w.call("POST", all, developer, new.clone()).await;
        assert_eq!(status, 201, "{bucket}");
        documented::conforms(&doc, "POST", route, 201, &bucket);
        assert_eq!(bucket["url"], "http://s3.example/photos");
        assert_eq!(w.status("POST", all, developer, new.clone()).await, 409);
        let theirs = "/v1/organizations/other/buckets";
        assert_eq!(w.status("POST", theirs, developer, new).await, 409);
        let (status, list) = w.get(all, guest).await;
        assert_eq!(status, 200);
        documented::conforms(&doc, "GET", route, 200, &list);
        assert_eq!(w.get(&format!("{theirs}/photos"), admin).await.0, 404);

        // A link writes, another reads: a server alone, as with a browser.
        let one = "/v1/organizations/acme/buckets/photos";
        let links = format!("{one}/links");
        let server = TestClient::new(s3::app(made.unwrap()));
        for (does, seconds) in [("write", None), ("read", Some(60))] {
            let new = serde_json::json!({ "key": "a/é.txt", "does": does, "seconds": seconds });
            assert_eq!(w.status("POST", &links, guest, new.clone()).await, 403);
            let (status, link) = w.call("POST", &links, developer, new).await;
            assert_eq!(status, 201, "{link}");
            let links = "/v1/organizations/:org/buckets/:bucket/links";
            documented::conforms(&doc, "POST", links, 201, &link);
            let path = link["url"].as_str().unwrap();
            let path = path.strip_prefix("http://s3.example").unwrap();
            let request = match does {
                "write" => server.put(path).header("content-length", "5").body("hello"),
                _ => server.get(path),
            };
            let answer = request.header("host", "s3.example").await;
            assert_eq!(answer.status(), 200, "{}", answer.text());
            if does == "read" {
                assert_eq!(answer.text(), "hello");
            }
        }
        let long = serde_json::json!({ "key": "a", "does": "read", "seconds": 10_000_000 });
        assert_eq!(w.status("POST", &links, developer, long).await, 400);

        let objects = format!("{one}/objects");
        let route = "/v1/organizations/:org/buckets/:bucket/objects";
        let (status, found) = w.get(&objects, guest).await;
        assert_eq!(status, 200);
        documented::conforms(&doc, "GET", route, 200, &found);
        assert_eq!(found["folders"], serde_json::json!(["a/"]));
        let (_, found) = w.get(&format!("{objects}?prefix=a/"), guest).await;
        documented::conforms(&doc, "GET", route, 200, &found);
        assert_eq!(found["objects"][0]["size"], 5);
        assert_eq!(w.get(&format!("{objects}?limit=0"), guest).await.0, 400);

        // Not empty; the object deleted, its versions are still there.
        assert_eq!(w.status("DELETE", one, admin, Value::Null).await, 409);
        let key = format!("{objects}?key=a/%C3%A9.txt");
        assert_eq!(w.status("DELETE", &key, guest, Value::Null).await, 403);
        assert_eq!(w.status("DELETE", &key, developer, Value::Null).await, 204);
        let every = format!("{objects}?all=true&versions=true");
        let (_, found) = w.get(&every, guest).await;
        assert_eq!(found["objects"].as_array().unwrap().len(), 2);
        let settings = serde_json::json!({ "settings": { "keep_days": 3 } });
        assert_eq!(w.status("PUT", one, developer, settings).await, 400);
        let settings =
            serde_json::json!({ "settings": { "public": true, "versions": true }, "limit_mib": 9 });
        let (status, bucket) = w.call("PUT", one, developer, settings).await;
        assert_eq!(status, 200, "{bucket}");
        let route = "/v1/organizations/:org/buckets/:bucket";
        documented::conforms(&doc, "PUT", route, 200, &bucket);
        assert_eq!(
            (&bucket["limit_mib"], &bucket["held"]["objects"]),
            (&9.into(), &2.into())
        );
        for object in found["objects"].as_array().unwrap() {
            let version = object["version"].as_str().unwrap();
            let gone = format!("{key}&version={version}");
            assert_eq!(w.status("DELETE", &gone, developer, Value::Null).await, 204);
        }
        assert_eq!(w.status("DELETE", one, admin, Value::Null).await, 204);
        assert_eq!(w.get(one, admin).await.0, 404);

        let (keys, route) = (
            "/v1/organizations/acme/object-keys",
            "/v1/organizations/:org/object-keys",
        );
        let new = serde_json::json!({ "name": "backup", "write": true });
        assert_eq!(w.status("POST", keys, guest, new.clone()).await, 403);
        let (status, key) = w.call("POST", keys, admin, new).await;
        assert_eq!(status, 201, "{key}");
        documented::conforms(&doc, "POST", route, 201, &key);
        let (_, list) = w.get(keys, admin).await;
        documented::conforms(&doc, "GET", route, 200, &list);
        assert!(!list.to_string().contains(key["secret"].as_str().unwrap()));
        let one = format!("{keys}/{}", key["id"].as_str().unwrap());
        assert_eq!(w.status("DELETE", &one, admin, Value::Null).await, 204);
        assert_eq!(w.status("DELETE", &one, admin, Value::Null).await, 404);
        // Everything is in the audit log, no secret with it.
        let entries = w.get("/v1/audit?limit=100", admin).await.1.to_string();
        for action in [
            "bucket.create",
            "bucket.change",
            "bucket.delete",
            "object.link",
            "object.delete",
            "object_key.create",
            "object_key.revoke",
        ] {
            assert!(entries.contains(action), "{action}");
        }
        assert!(!entries.contains(key["secret"].as_str().unwrap()));
    }

    /// A server that has nothing to copy, and where nothing runs.
    #[derive(Debug)]
    struct Quiet;

    #[async_trait::async_trait]
    impl hostrix_marketplace::Platform for Quiet {
        async fn back_up(&self, _: AppId) -> HostrixResult<Option<String>> {
            Ok(None)
        }

        async fn restore(&self, _: AppId, _: &str) -> HostrixResult<()> {
            Ok(())
        }

        fn running(&self, _: AppId) -> usize {
            0
        }

        async fn forget(&self, _: AppId) -> HostrixResult<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_service_is_read_installed_and_taken_away() {
        let mut made = None;
        let w = world_with(|state, dir| {
            let secrets = dir.join("keys");
            std::fs::create_dir_all(&secrets).unwrap();
            let keyring = hostrix_secrets::Keyring::open(&secrets).unwrap();
            let vault = hostrix_secrets::Vault::new(state.stores.clone(), keyring);
            let marketplace = hostrix_marketplace::Marketplace::new(hostrix_marketplace::Parts {
                stores: state.stores.clone(),
                vault: vault.clone(),
                databases: None,
                domains: None,
                storage: None,
                platform: Arc::new(Quiet),
                events: Arc::clone(&state.events) as _,
                publishers: Vec::new(),
            });
            state.secrets = Some(vault);
            state.marketplace = marketplace.ok();
            made.clone_from(&state.marketplace);
        })
        .await;
        let marketplace = made.unwrap();
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        let guest = w.of(Role::Guest);
        let new = serde_json::json!({ "name": "acme" });
        assert_eq!(w.status("POST", "/v1/organizations", admin, new).await, 201);
        let new = serde_json::json!({ "name": "tools" });
        let projects = "/v1/organizations/acme/projects";
        assert_eq!(w.status("POST", projects, admin, new).await, 201);

        let (_, all) = w.get("/v1/catalog", guest).await;
        documented::conforms(&doc, "GET", "/v1/catalog", 200, &all);
        assert!(all["services"].as_array().unwrap().len() >= 10);
        let (_, one) = w.get("/v1/catalog/vaultwarden", guest).await;
        documented::conforms(&doc, "GET", "/v1/catalog/:service", 200, &one);
        assert_eq!(one["report"]["refused"], serde_json::json!([]));
        assert!(
            one["files"]["Dockerfile"]
                .as_str()
                .unwrap()
                .contains("@sha256:")
        );
        assert_eq!(w.get("/v1/catalog/nothing", guest).await.0, 404);

        let all = "/v1/organizations/acme/installations";
        let route = "/v1/organizations/:org/installations";
        let order = |service: &str, name: &str| {
            serde_json::json!({
                "service": service, "name": name, "project": "tools",
            })
        };
        assert_eq!(
            w.status("POST", all, guest, order("ntfy", "alerts")).await,
            403
        );
        let (status, one) = w
            .call("POST", all, developer, order("ntfy", "alerts"))
            .await;
        assert_eq!(status, 202, "{one}");
        documented::conforms(&doc, "POST", route, 202, &one);
        assert_eq!(one[0]["state"], "preparing");
        let taken = w.status("POST", all, developer, order("ntfy", "alerts"));
        assert_eq!(taken.await, 409);
        // This server runs no databases.
        let (status, said) = w
            .call("POST", all, developer, order("miniflux", "news"))
            .await;
        assert_eq!(status, 503, "{said}");
        let (_, list) = w.get(all, developer).await;
        documented::conforms(&doc, "GET", route, 200, &list);
        assert_eq!(list.as_array().unwrap().len(), 1);

        // Without a repository, it is deployed all the same.
        let app = one[0]["app"].as_str().unwrap();
        let deploy = format!("/v1/apps/{app}/environments/production/deploy");
        let nothing = serde_json::json!({});
        let asked = w.status("POST", &deploy, developer, nothing.clone()).await;
        assert_eq!(asked, 202);

        let path = "/v1/organizations/acme/installations/alerts";
        let route = "/v1/organizations/:org/installations/:installation";
        let (_, one) = w.get(path, developer).await;
        documented::conforms(&doc, "GET", route, 200, &one);
        for what in ["update", "rollback", "retry"] {
            let path = format!("{path}/{what}");
            let status = w.status("POST", &path, admin, nothing.clone()).await;
            assert_eq!(status, 409, "{what}: it is being installed");
        }
        assert_eq!(w.status("DELETE", path, admin, nothing.clone()).await, 400);
        let sure = format!("{path}?confirm=alerts");
        assert_eq!(
            w.status("DELETE", &sure, developer, nothing.clone()).await,
            403
        );
        assert_eq!(w.status("DELETE", &sure, admin, nothing.clone()).await, 202);
        marketplace.settle().await.unwrap();
        assert_eq!(w.get(path, developer).await.0, 404);
        let (_, entries) = w.get("/v1/audit", admin).await;
        let entries = entries.to_string();
        for action in ["service.install", "service.remove"] {
            assert!(entries.contains(action), "{action}");
        }
        let (_, offers) = w.get("/v1/plugin-offers", admin).await;
        documented::conforms(&doc, "GET", "/v1/plugin-offers", 200, &offers);
    }

    /// A server that decides of its services, and what it was told.
    #[derive(Default)]
    struct Deciding(std::sync::Mutex<Vec<(String, crate::services::Wanted)>>);

    #[async_trait::async_trait]
    impl crate::services::Services for Deciding {
        async fn all(&self) -> Vec<crate::services::Service> {
            let room = crate::services::Room {
                memory_mib: 2048,
                disk_mib: 20_480,
                server_memory_mib: 8192,
                free_disk_mib: 90_000,
            };
            let one = |name, enabled, room| crate::services::Service {
                name,
                enabled,
                why_not: None,
                room,
            };
            let databases = one("databases", false, Some(room));
            vec![databases, one("objects", true, None)]
        }

        async fn choose(&self, name: &str, wanted: crate::services::Wanted) -> HostrixResult<bool> {
            self.0.lock().unwrap().push((name.to_owned(), wanted));
            Ok(true)
        }

        async fn backups(&self) -> crate::destination::ServerBackups {
            let bucket = crate::destination::Bucket {
                endpoint: "https://s3.example.com".into(),
                bucket: "kept".into(),
                prefix: String::new(),
                region: "auto".into(),
                access_key_id: "AKIA".into(),
            };
            let place = crate::destination::Place {
                name: "bucket".into(),
                at: "bucket kept at s3.example.com".into(),
                kept: 3,
                newest_at: Some(chrono::Utc::now()),
                error: None,
            };
            crate::destination::ServerBackups {
                bucket: Some(bucket),
                places: vec![place],
                every_hours: 24,
                sealed: true,
                ..Default::default()
            }
        }

        async fn send_backups(
            &self,
            to: Option<crate::destination::NewBucket>,
        ) -> HostrixResult<crate::destination::Kept> {
            Ok(crate::destination::Kept {
                restarts: true,
                passphrase: to.map(|_| "said once".into()),
            })
        }

        async fn back_up(&self) -> HostrixResult<()> {
            Ok(())
        }

        async fn address(&self) -> crate::address::Address {
            crate::address::Address {
                at: Some("https://203.0.113.5".into()),
                ip: Some("203.0.113.5".into()),
                ..Default::default()
            }
        }

        async fn move_to(&self, _name: Option<String>) -> HostrixResult<bool> {
            Ok(true)
        }

        async fn name_applications(&self, _domain: Option<String>) -> HostrixResult<bool> {
            Ok(true)
        }
    }

    #[tokio::test]
    async fn the_address_of_hostrix_is_chosen_by_who_manages_the_server() {
        use serde_json::json;
        let w = world_with(|state, _| {
            state.services = Some(Arc::new(Deciding::default()));
        })
        .await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        let path = "/v1/server/address";
        assert_eq!(w.status("GET", path, developer, Value::Null).await, 403);
        let (status, seen) = w.get(path, admin).await;
        assert_eq!(status, 200, "{seen}");
        documented::conforms(&doc, "GET", path, 200, &seen);
        let named = |name: &str| json!({ "name": name });
        let new = named("https://hostrix.example.com/");
        assert_eq!(w.status("PUT", path, developer, new.clone()).await, 403);
        assert_eq!(
            w.status("PUT", path, admin, named("203.0.113.5")).await,
            400
        );
        let (status, kept) = w.call("PUT", path, admin, new).await;
        assert_eq!(status, 202, "{kept}");
        documented::conforms(&doc, "PUT", path, 202, &kept);
        let (status, kept) = w.call("DELETE", path, admin, Value::Null).await;
        assert_eq!(status, 202, "{kept}");
        documented::conforms(&doc, "DELETE", path, 202, &kept);
        let entries = w.get("/v1/audit?limit=100", admin).await.1.to_string();
        assert!(
            entries.contains("server.address_removed")
                && entries.contains("\"hostrix.example.com\"")
        );

        // The domain of the applications, typed as its record is.
        let domain = "/v1/server/domain";
        let new = named("*.Apps.example.com");
        assert_eq!(w.status("PUT", domain, developer, new.clone()).await, 403);
        assert_eq!(w.status("PUT", domain, admin, named("nodot")).await, 400);
        let (status, kept) = w.call("PUT", domain, admin, new).await;
        assert_eq!(status, 202, "{kept}");
        documented::conforms(&doc, "PUT", domain, 202, &kept);
        assert_eq!(
            w.status("DELETE", domain, developer, Value::Null).await,
            403
        );
        let (status, kept) = w.call("DELETE", domain, admin, Value::Null).await;
        assert_eq!(status, 202, "{kept}");
        documented::conforms(&doc, "DELETE", domain, 202, &kept);
        let entries = w.get("/v1/audit?limit=100", admin).await.1.to_string();
        assert!(
            entries.contains("server.domain_removed") && entries.contains("\"apps.example.com\"")
        );

        // An application is there.
        let stores = &w.stores;
        let environment = stores.environments().production(w.shop).await.unwrap().id;
        stores
            .domains()
            .add(environment, "taken.example.com")
            .await
            .unwrap();
        let taken = named("taken.example.com");
        assert_eq!(w.status("PUT", path, admin, taken).await, 409);
    }

    /// Keeps the names of the channels added.
    #[derive(Default)]
    struct Keeping(std::sync::Mutex<Vec<crate::alerts::Added>>);

    #[async_trait::async_trait]
    impl crate::alerts::Channels for Keeping {
        fn added(&self) -> Vec<crate::alerts::Added> {
            self.0.lock().unwrap().clone()
        }

        async fn add(
            &self,
            name: &str,
            new: crate::alerts::NewChannel,
        ) -> HostrixResult<crate::alerts::Added> {
            let one = crate::alerts::Added {
                name: name.to_owned(),
                kind: new.kind,
                to: "ntfy.sh".into(),
            };
            self.0.lock().unwrap().push(one.clone());
            Ok(one)
        }

        async fn remove(&self, name: &str) -> HostrixResult<bool> {
            let mut all = self.0.lock().unwrap();
            let before = all.len();
            all.retain(|one| one.name != name);
            Ok(all.len() < before)
        }
    }

    #[tokio::test]
    async fn a_channel_of_the_alerts_is_added_by_who_manages_the_server() {
        use serde_json::json;
        let w = world_with(|state, _| {
            state.channels = Some(Arc::new(Keeping::default()));
            let none = std::time::Duration::ZERO;
            let alerter = hostrix_alerts::Alerter::new("vps-1", vec![], vec![], none);
            state.alerts = Some(Arc::new(alerter.unwrap()));
        })
        .await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        let (route, path) = ("/v1/alerts/channels/:channel", "/v1/alerts/channels/phone");
        let new = json!({ "kind": "ntfy", "url": "https://ntfy.sh/t0p1c", "secret": "tk_s3cr3t" });
        assert_eq!(w.status("PUT", path, developer, new.clone()).await, 403);
        let (status, added) = w.call("PUT", path, admin, new).await;
        assert_eq!(status, 200, "{added}");
        documented::conforms(&doc, "PUT", route, 200, &added);
        let (_, seen) = w.get("/v1/alerts", admin).await;
        documented::conforms(&doc, "GET", "/v1/alerts", 200, &seen);
        assert_eq!(seen["added"][0]["name"], "phone");
        assert_eq!(w.status("DELETE", path, developer, Value::Null).await, 403);
        assert_eq!(w.status("DELETE", path, admin, Value::Null).await, 204);
        assert_eq!(w.status("DELETE", path, admin, Value::Null).await, 404);
        let entries = w.get("/v1/audit?limit=100", admin).await.1.to_string();
        assert!(
            entries.contains("alerts.channel_add") && entries.contains("alerts.channel_remove")
        );
        assert!(!entries.contains("t0p1c") && !entries.contains("tk_s3cr3t"));
    }

    #[tokio::test]
    async fn only_an_owner_says_where_the_backups_of_the_server_go() {
        use serde_json::json;
        let told: Arc<dyn crate::services::Services> = Arc::new(Deciding::default());
        let w = world_with(|state, _| state.services = Some(Arc::clone(&told))).await;
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (owner, admin) = (w.of(Role::Owner), w.of(Role::Admin));
        let path = "/v1/server/backups";
        let (status, seen) = w.get(path, admin).await;
        assert_eq!(status, 200, "{seen}");
        documented::conforms(&doc, "GET", path, 200, &seen);
        let none = Value::Null;
        assert_eq!(
            w.status("GET", path, w.of(Role::Developer), none.clone())
                .await,
            403
        );
        assert_eq!(w.status("POST", path, admin, none.clone()).await, 202);
        let bucket = json!({
            "endpoint": "https://s3.example.com", "bucket": "kept",
            "access_key_id": "AKIA", "secret_access_key": "s3cr3t-key",
        });
        assert_eq!(w.status("PUT", path, admin, bucket.clone()).await, 403);
        assert_eq!(w.status("DELETE", path, admin, none.clone()).await, 403);
        let (status, kept) = w.call("PUT", path, owner, bucket).await;
        assert_eq!(status, 202, "{kept}");
        documented::conforms(&doc, "PUT", path, 202, &kept);
        let (status, kept) = w.call("DELETE", path, owner, none).await;
        assert_eq!((status, kept), (202, json!({ "restarts": true })));
        let entries = w.get("/v1/audit?limit=100", owner).await.1.to_string();
        assert!(entries.contains("server.backups_sent") && !entries.contains("s3cr3t"));
    }

    #[tokio::test]
    async fn the_services_of_the_server_are_turned_on_by_who_manages_it() {
        use serde_json::json;
        let told = Arc::new(Deciding::default());
        let mut stores = None;
        let w = world_with(|state, _| {
            state.services = Some(Arc::clone(&told) as _);
            stores = Some(state.stores.clone());
        })
        .await;
        let stores = stores.unwrap();
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        let all = "/v1/server/services";
        assert_eq!(w.status("GET", all, developer, Value::Null).await, 403);
        let (_, services) = w.get(all, admin).await;
        documented::conforms(&doc, "GET", all, 200, &services);
        assert_eq!(services[0]["room"]["memory_mib"], 2048);

        let databases = "/v1/server/services/databases";
        let on = json!({ "enabled": true, "memory_mib": 1024 });
        assert_eq!(w.status("PUT", databases, developer, on.clone()).await, 403);
        let (status, kept) = w.call("PUT", databases, admin, on.clone()).await;
        assert_eq!(status, 202, "{kept}");
        documented::conforms(&doc, "PUT", "/v1/server/services/:service", 202, &kept);
        let wrong = json!({ "enabled": true, "listen": "0.0.0.0" });
        assert_eq!(w.status("PUT", databases, admin, wrong).await, 400);
        let other = "/v1/server/services/compute";
        assert_eq!(w.status("PUT", other, admin, on.clone()).await, 404);

        // Not while something is deployed.
        let new = json!({ "name": "desk" });
        let (_, app) = w.call("POST", "/v1/apps", admin, new).await;
        let app = app["id"].as_str().unwrap().parse().unwrap();
        let environment = stores.environments().production(app).await.unwrap().id;
        let deployment = stores.deployments();
        let push = hostrix_database::models::Trigger::Push;
        let commit = "a".repeat(40);
        let asked = deployment.create(environment, &commit, push, None);
        let running = asked.await.unwrap().id;
        assert_eq!(w.status("PUT", databases, admin, on.clone()).await, 409);
        let done = hostrix_database::models::RunStatus::Failed;
        let over = deployment.finish(running, done, None, Some("stopped"));
        over.await.unwrap();
        assert_eq!(w.status("PUT", databases, admin, on).await, 202);
        let told = told.0.lock().unwrap().clone();
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(
            (told[0].0.as_str(), told[0].1.memory_mib),
            ("databases", Some(1024))
        );
    }

    #[tokio::test]
    async fn an_application_is_made_the_database_it_asks_for() {
        use hostrix_databases::simulated::SimulatedServer;
        use hostrix_databases::{Databases, Parts};
        use serde_json::json;
        let server = SimulatedServer::new(Capacity {
            cpu_millis: 4000,
            memory_mib: 4096,
            disk_mib: 40_000,
            gpus: 0,
        });
        let mut made = None;
        let w = world_with(|state, dir| {
            let secrets = dir.join("keys");
            std::fs::create_dir_all(&secrets).unwrap();
            let keyring = hostrix_secrets::Keyring::open(&secrets).unwrap();
            let vault = hostrix_secrets::Vault::new(state.stores.clone(), keyring);
            let databases = Databases::new(Parts {
                store: Arc::new(state.stores.resources()),
                hosts: [("server".to_owned(), Arc::new(server.clone()) as _)].into(),
                others: None,
                vault: vault.clone(),
                network: None,
                keep_days: 7,
                events: Arc::clone(&state.events) as _,
                clock: Arc::clone(state.stores.clock()),
            });
            state.secrets = Some(vault);
            state.databases = Some(databases.clone());
            made = Some((databases, state.stores.clone()));
        })
        .await;
        let (databases, stores) = made.unwrap();
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        let project = |items: Value| json!({ "items": items }).to_string();
        let item = |key: &str, area: &str, value: &str| {
            json!({ "key": key, "area": area, "value": value, "required": area == "secret",
                    "reason": "the code says so" })
        };
        for app in ["desk", "diary"] {
            let new = json!({ "name": app });
            let (status, new) = w.call("POST", "/v1/apps", admin, new).await;
            assert_eq!(status, 201, "{new}");
            let id = new["id"].as_str().unwrap().parse().unwrap();
            let body = project(json!([
                item("env.DATABASE_URL", "secret", ""),
                item("service.postgresql", "service", "DATABASE_URL"),
                item("service.redis", "service", "REDIS_URL"),
                item("service.smtp", "service", "SMTP_URL"),
            ]));
            stores
                .needs()
                .propose(id, &"a".repeat(40), &body)
                .await
                .unwrap();
        }
        let (needs, make) = ("/v1/apps/desk/needs", "/v1/apps/desk/needs/database");
        let (_, all) = w.get(needs, admin).await;
        documented::conforms(&doc, "GET", "/v1/apps/:id/needs", 200, &all);
        let offer = json!({ "engine": "postgresql", "name": null, "ready": false });
        assert_eq!(all["items"][1]["database"], offer);
        assert!(all["items"][3]["database"].is_null(), "{all}");

        // The first organisation is made for it, by who may.
        let asked = json!({ "key": "service.postgresql" });
        assert_eq!(w.status("POST", make, developer, asked.clone()).await, 403);
        for wrong in ["service.smtp", "env.DATABASE_URL"] {
            let wrong = json!({ "key": wrong });
            assert_eq!(w.status("POST", make, admin, wrong).await, 400);
        }
        let none = json!({ "key": "service.mongodb" });
        assert_eq!(w.status("POST", make, admin, none).await, 404);
        assert!(stores.organizations().list().await.unwrap().is_empty());
        let (status, done) = w.call("POST", make, admin, asked.clone()).await;
        assert_eq!(status, 202, "{done}");
        documented::conforms(&doc, "POST", "/v1/apps/:id/needs/database", 202, &done);
        let (_, all) = w.get(needs, admin).await;
        assert_eq!(all["items"][1]["database"]["name"], "desk-db");
        assert_eq!(all["items"][1]["decision"]["choice"], "accepted");
        assert_eq!(all["items"][0]["decision"]["choice"], "accepted");
        assert_eq!(w.status("POST", make, admin, asked.clone()).await, 409);
        databases.settle().await.unwrap();
        let (_, all) = w.get(needs, admin).await;
        assert_eq!(all["items"][1]["database"]["ready"], true, "{all}");
        let (_, secrets) = w.get("/v1/apps/desk/secrets", admin).await;
        assert!(secrets.to_string().contains("DATABASE_URL"), "{secrets}");
        let cache = json!({ "key": "service.redis" });
        assert_eq!(w.status("POST", make, admin, cache).await, 202);
        let (_, all) = w.get(needs, admin).await;
        assert_eq!(all["items"][2]["database"]["name"], "desk-cache");

        // Another application of none is put where it is said.
        let make = "/v1/apps/diary/needs/database";
        let (_, all) = w.get("/v1/apps/diary/needs", admin).await;
        assert_eq!(
            all["items"][1]["database"]["organizations"],
            json!(["home"])
        );
        assert_eq!(w.status("POST", make, admin, asked).await, 400);
        for (organization, answer) in [("nowhere", 404), ("home", 202)] {
            let asked = json!({ "key": "service.postgresql", "organization": organization });
            assert_eq!(w.status("POST", make, admin, asked).await, answer);
        }
        let (_, list) = w.get("/v1/organizations/home/databases", admin).await;
        assert_eq!(list.as_array().map(Vec::len), Some(3), "{list}");
    }

    #[tokio::test]
    async fn a_database_is_made_given_and_taken_back() {
        use hostrix_databases::simulated::SimulatedServer;
        use hostrix_databases::{Databases, Parts};
        struct Node(SimulatedServer);
        impl hostrix_databases::relief::Others for Node {
            fn hosts(
                &self,
            ) -> std::collections::BTreeMap<String, Arc<dyn hostrix_contracts::cloud::DatabaseHost>>
            {
                [("node-1".to_owned(), Arc::new(self.0.clone()) as _)].into()
            }
        }
        let node = SimulatedServer::new(Capacity {
            cpu_millis: 4000,
            memory_mib: 4096,
            disk_mib: 40_000,
            gpus: 0,
        });
        let server = SimulatedServer::new(Capacity {
            cpu_millis: 4000,
            memory_mib: 4096,
            disk_mib: 40_000,
            gpus: 0,
        });
        let mut made = None;
        let w = world_with(|state, dir| {
            let secrets = dir.join("keys");
            std::fs::create_dir_all(&secrets).unwrap();
            let keyring = hostrix_secrets::Keyring::open(&secrets).unwrap();
            let vault = hostrix_secrets::Vault::new(state.stores.clone(), keyring);
            let databases = Databases::new(Parts {
                store: Arc::new(state.stores.resources()),
                hosts: std::collections::BTreeMap::from([(
                    "server".to_owned(),
                    Arc::new(server.clone()) as _,
                )]),
                others: Some(Arc::new(Node(node.clone()))),
                vault: vault.clone(),
                network: None,
                keep_days: 7,
                events: Arc::clone(&state.events) as _,
                clock: Arc::clone(state.stores.clock()),
            });
            state.secrets = Some(vault);
            state.databases = Some(databases.clone());
            made = Some(databases);
        })
        .await;
        let databases = made.unwrap();
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        let guest = w.of(Role::Guest);
        for name in ["acme", "other"] {
            let new = serde_json::json!({ "name": name });
            assert_eq!(w.status("POST", "/v1/organizations", admin, new).await, 201);
            let new = serde_json::json!({ "name": "web" });
            let projects = format!("/v1/organizations/{name}/projects");
            assert_eq!(w.status("POST", &projects, admin, new).await, 201);
        }
        let engines = "/v1/database-engines";
        let (_, all) = w.get(engines, guest).await;
        documented::conforms(&doc, "GET", engines, 200, &all);
        assert_eq!(all[0]["series"][0]["name"], "18");

        let all = "/v1/organizations/acme/databases";
        let route = "/v1/organizations/:org/databases";
        let new = |name: &str, engine: &str| {
            serde_json::json!({
                "name": name, "engine": engine,
                "size": { "cpu_millis": 500, "memory_mib": 512, "disk_mib": 2048 },
            })
        };
        let wanted = new("shop-db", "postgresql");
        assert_eq!(w.status("POST", all, guest, wanted.clone()).await, 403);
        let (status, one) = w.call("POST", all, developer, wanted.clone()).await;
        assert_eq!(status, 202, "{one}");
        documented::conforms(&doc, "POST", route, 202, &one);
        assert_eq!(w.status("POST", all, developer, wanted).await, 409);
        let old = serde_json::json!({
            "name": "old", "engine": "mysql", "engine_version": "5.7",
            "size": { "cpu_millis": 500, "memory_mib": 1024, "disk_mib": 2048 },
        });
        assert_eq!(w.status("POST", all, developer, old).await, 404);
        databases.settle().await.unwrap();
        let (_, list) = w.get(all, developer).await;
        documented::conforms(&doc, "GET", route, 200, &list);
        let path = "/v1/organizations/acme/databases/shop-db";
        let route = "/v1/organizations/:org/databases/:database";
        let (_, one) = w.get(path, developer).await;
        documented::conforms(&doc, "GET", route, 200, &one);
        assert_eq!(
            (&one["ready"], &one["state"]),
            (&true.into(), &"active".into())
        );
        let elsewhere = "/v1/organizations/other/databases/shop-db";
        assert_eq!(w.get(elsewhere, admin).await.0, 404);

        // Given to an application of the same organisation only.
        for (app, place) in [
            ("store", Some("acme")),
            ("notes", Some("other")),
            ("lone", None),
        ] {
            let new = serde_json::json!({ "name": app, "organization": place, "project": place.map(|_| "web") });
            let (status, app) = w.call("POST", "/v1/apps", admin, new).await;
            assert_eq!(status, 201, "{app}");
        }
        for stranger in ["notes", "lone", "none"] {
            let to = format!("{path}/apps/{stranger}");
            assert_eq!(w.status("PUT", &to, admin, Value::Null).await, 404);
        }
        let to = format!("{path}/apps/store");
        assert_eq!(w.status("PUT", &to, guest, Value::Null).await, 403);
        let nowhere = serde_json::json!({ "environment": "nowhere" });
        assert_eq!(w.status("PUT", &to, admin, nowhere).await, 404);
        let (status, given) = w.call("PUT", &to, admin, serde_json::json!({})).await;
        assert_eq!(status, 202, "{given}");
        documented::conforms(&doc, "PUT", &format!("{route}/apps/:app"), 202, &given);
        assert_eq!(given["apps"][0]["secret"], "DATABASE_URL");
        databases.settle().await.unwrap();
        let (_, one) = w.get(path, developer).await;
        assert_eq!(one["apps"][0]["given"], true);
        let (_, secrets) = w.get("/v1/apps/store/secrets", admin).await;
        assert!(secrets.to_string().contains("DATABASE_URL"), "{secrets}");
        assert_eq!(w.status("DELETE", path, admin, Value::Null).await, 409);

        // Its address: to who may read secrets, and written down.
        let address = format!("{path}/address");
        assert_eq!(w.status("POST", &address, guest, Value::Null).await, 403);
        let (status, shown) = w.call("POST", &address, admin, Value::Null).await;
        assert_eq!(status, 200, "{shown}");
        documented::conforms(&doc, "POST", &format!("{route}/address"), 200, &shown);
        let password = server.password(one["id"].as_str().unwrap().parse().unwrap());
        assert!(
            shown["address"]
                .as_str()
                .unwrap()
                .contains(&password.unwrap())
        );

        let size = serde_json::json!({
            "size": { "cpu_millis": 1000, "memory_mib": 1024, "disk_mib": 4096 }
        });
        let (status, one) = w.call("PUT", path, developer, size).await;
        assert_eq!(status, 202);
        documented::conforms(&doc, "PUT", route, 202, &one);
        for does in ["password", "restart", "stop", "start"] {
            let (status, one) = w
                .call("POST", &format!("{path}/{does}"), admin, Value::Null)
                .await;
            assert_eq!(status, 202, "{does}: {one}");
            documented::conforms(&doc, "POST", &format!("{route}/{does}"), 202, &one);
            databases.settle().await.unwrap();
        }
        let (status, used) = w.get(&format!("{path}/usage"), developer).await;
        assert_eq!(status, 200, "{used}");
        documented::conforms(&doc, "GET", &format!("{route}/usage"), 200, &used);

        // A later version: it is said which there are.
        let old = serde_json::json!({
            "name": "old", "engine": "postgresql", "engine_version": "17.11",
            "size": { "cpu_millis": 500, "memory_mib": 512, "disk_mib": 2048 },
        });
        assert_eq!(w.status("POST", all, developer, old).await, 202);
        databases.settle().await.unwrap();
        let old = "/v1/organizations/acme/databases/old";
        let (_, one) = w.get(old, developer).await;
        assert_eq!(one["newer"], serde_json::json!(["17.12", "18.7", "19.0"]));
        let update = format!("{old}/update");
        assert_eq!(w.status("POST", &update, guest, Value::Null).await, 403);
        let to = serde_json::json!({ "engine_version": "16" });
        assert_eq!(w.status("POST", &update, developer, to).await, 409);
        let (status, one) = w.call("POST", &update, developer, Value::Null).await;
        assert_eq!(status, 202, "{one}");
        documented::conforms(&doc, "POST", &format!("{route}/update"), 202, &one);
        databases.settle().await.unwrap();
        let (_, one) = w.get(old, developer).await;
        documented::conforms(&doc, "GET", route, 200, &one);
        assert_eq!(one["engine_version"], "17.12");
        assert_eq!(one["updated"]["from"], "17.11");

        // A copy follows it on another server, then takes its place.
        let standbys = format!("{old}/standbys");
        let one = serde_json::json!({ "count": 1 });
        assert_eq!(w.status("PUT", &standbys, guest, one.clone()).await, 403);
        let many = serde_json::json!({ "count": 9 });
        assert_eq!(w.status("PUT", &standbys, developer, many).await, 400);
        let switch = format!("{old}/switch");
        assert_eq!(w.status("POST", &switch, developer, Value::Null).await, 409);
        let (status, one) = w.call("PUT", &standbys, developer, one).await;
        assert_eq!(status, 202, "{one}");
        documented::conforms(&doc, "PUT", &format!("{route}/standbys"), 202, &one);
        for _ in 0..3 {
            databases.settle().await.unwrap();
        }
        let (_, one) = w.get(old, developer).await;
        documented::conforms(&doc, "GET", route, 200, &one);
        assert_eq!(one["following"][0]["server"], "node-1", "{one}");
        assert_eq!(one["following"][0]["behind_secs"], 0);
        assert_eq!(w.status("POST", &switch, guest, Value::Null).await, 403);
        let (status, one) = w.call("POST", &switch, developer, Value::Null).await;
        assert_eq!(status, 202, "{one}");
        documented::conforms(&doc, "POST", &format!("{route}/switch"), 202, &one);
        for _ in 0..3 {
            databases.settle().await.unwrap();
        }
        let (_, one) = w.get(old, developer).await;
        documented::conforms(&doc, "GET", route, 200, &one);
        assert_eq!(
            (&one["host"], &one["ready"]),
            (&"node-1".into(), &true.into())
        );
        assert_eq!(one["switched"]["from"], "server");

        // A copy of it, to try things on.
        let copy = format!("{old}/copy");
        let named = |name: &str| serde_json::json!({ "name": name });
        assert_eq!(w.status("POST", &copy, guest, named("trial")).await, 403);
        assert_eq!(w.status("POST", &copy, developer, named("No!")).await, 400);
        let (status, one) = w.call("POST", &copy, developer, named("trial")).await;
        assert_eq!(status, 202, "{one}");
        documented::conforms(&doc, "POST", &format!("{route}/copy"), 202, &one);
        assert_eq!(
            (&one["name"], &one["importing"]),
            (&"trial".into(), &"old".into())
        );
        assert_eq!(
            w.status("POST", &copy, developer, named("trial")).await,
            409
        );
        databases.settle().await.unwrap();
        let trial = "/v1/organizations/acme/databases/trial";
        let (_, one) = w.get(trial, developer).await;
        documented::conforms(&doc, "GET", route, 200, &one);
        assert_eq!(one["imported"]["error"], Value::Null, "{one}");
        assert_eq!(one["host"], "node-1");

        // What another one holds: its address is seen by nobody after.
        let import = format!("{old}/import");
        let from = |from: &str| serde_json::json!({ "from": from });
        let address = "postgres://u:hidden@db.example.com/shop";
        assert_eq!(w.status("POST", &import, guest, from(address)).await, 403);
        for wrong in [
            "db.example.com",
            "mysql://u:hidden@h/x",
            "postgres://u:hidden@localhost/x",
        ] {
            let (status, said) = w.call("POST", &import, developer, from(wrong)).await;
            assert!(
                status == 400 && !said.to_string().contains("hidden"),
                "{said}"
            );
        }
        let (status, one) = w.call("POST", &import, developer, from(address)).await;
        assert_eq!(status, 202, "{one}");
        documented::conforms(&doc, "POST", &format!("{route}/import"), 202, &one);
        assert_eq!(one["importing"], "db.example.com/shop");
        assert_eq!(
            w.status("POST", &import, developer, from(address)).await,
            409
        );
        databases.settle().await.unwrap();
        let (_, one) = w.get(old, developer).await;
        documented::conforms(&doc, "GET", route, 200, &one);
        assert_eq!(one["importing"], Value::Null);
        assert!(
            one["imported"]["error"]
                .as_str()
                .unwrap()
                .contains("nobody answers")
        );
        let (_, log) = w.get("/v1/audit", admin).await;
        assert!(!log.to_string().contains("hidden"));

        // Taken away, by who may read its address: a file, at an address
        // of its own.
        let export = format!("{path}/export");
        let link = format!("{export}/link");
        assert_eq!(w.status("POST", &link, developer, Value::Null).await, 409);
        assert_eq!(w.status("POST", &export, guest, Value::Null).await, 403);
        let (status, one) = w.call("POST", &export, developer, Value::Null).await;
        assert_eq!(status, 202, "{one}");
        documented::conforms(&doc, "POST", &format!("{route}/export"), 202, &one);
        let bytes = loop {
            let (_, one) = w.get(path, developer).await;
            documented::conforms(&doc, "GET", route, 200, &one);
            if let Some(bytes) = one["exported"]["bytes"].as_u64() {
                break bytes;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let (status, file) = w.call("POST", &link, developer, Value::Null).await;
        assert_eq!((status, &file["name"]), (201, &"shop-db.sql.gz".into()));
        documented::conforms(&doc, "POST", &format!("{route}/export/link"), 201, &file);
        let at = file["path"].as_str().unwrap();
        for _ in 0..2 {
            let took = w.client.get(at).await;
            assert_eq!(took.status(), 200);
            assert_eq!(took.bytes().len() as u64, bytes);
            let said = took.headers()["content-disposition"].to_str().unwrap();
            assert_eq!(said, "attachment; filename=\"shop-db.sql.gz\"");
        }
        let (status, other) = w.get("/v1/downloads/hxf_other", developer).await;
        assert_eq!(status, 404);
        assert!(!other.to_string().contains("hxf_"));
        let (_, log) = w.get("/v1/audit", admin).await;
        assert!(!log.to_string().contains("hxf_"));

        // Backed up, then put back: by who may remove it, its name said.
        let backups = format!("{path}/backups");
        let back = format!("{path}/restore");
        let last = serde_json::json!({ "confirm": "shop-db" });
        let (status, one) = w.call("POST", &backups, developer, Value::Null).await;
        assert_eq!(status, 202, "{one}");
        documented::conforms(&doc, "POST", &format!("{route}/backups"), 202, &one);
        databases.back_up().await;
        let (_, kept) = w.get(&backups, developer).await;
        documented::conforms(&doc, "GET", &format!("{route}/backups"), 200, &kept);
        assert!(!kept["bases"].as_array().unwrap().is_empty());
        assert_eq!(w.status("POST", &back, developer, last.clone()).await, 403);
        let unsaid = serde_json::json!({ "confirm": "other" });
        assert_eq!(w.status("POST", &back, admin, unsaid).await, 400);
        let before = serde_json::json!({ "at": "2020-01-01T00:00:00Z", "confirm": "shop-db" });
        assert_eq!(w.status("POST", &back, admin, before).await, 409);
        let (status, one) = w.call("POST", &back, admin, last).await;
        assert_eq!(status, 202, "{one}");
        databases.settle().await.unwrap();
        let (_, one) = w.get(path, developer).await;
        documented::conforms(&doc, "GET", route, 200, &one);
        assert_eq!(one["restored"]["error"], Value::Null);
        assert!(one["restored"]["at"].is_string() && one["ready"] == true);

        // Its application goes away: it is no longer given to it.
        let gone = "/v1/apps/store?confirm=store";
        assert_eq!(w.status("DELETE", gone, admin, Value::Null).await, 204);
        databases.settle().await.unwrap();
        let (_, one) = w.get(path, developer).await;
        assert_eq!(one["apps"], serde_json::json!([]));
        assert_eq!(w.status("DELETE", path, developer, Value::Null).await, 403);
        let (status, one) = w.call("DELETE", path, admin, Value::Null).await;
        assert_eq!(status, 202);
        documented::conforms(&doc, "DELETE", route, 202, &one);
        databases.settle().await.unwrap();
        assert_eq!(w.get(path, admin).await.0, 404);

        let entries = w.get("/v1/audit?limit=100", admin).await.1.to_string();
        for action in [
            "create", "give", "address", "resize", "password", "stop", "back_up", "update",
            "standbys", "switch", "restore", "delete",
        ] {
            assert!(entries.contains(&format!("database.{action}")), "{action}");
        }
        assert!(!entries.contains("postgresql://"));
    }

    #[tokio::test]
    async fn a_disk_is_copied_elsewhere_and_put_back() {
        use hostrix_backup::{
            BackupKey, Copies, CopyPlan, Destination, DirectoryTarget, Retention,
        };
        let host = Arc::new(SimulatedHost::new(Capacity {
            cpu_millis: 4000,
            memory_mib: 8192,
            disk_mib: 100_000,
            gpus: 0,
        }));
        let dir = tempfile::tempdir().unwrap();
        let mut made = None;
        let w = world_with(|state, _| {
            let host: Arc<dyn Hypervisor> = host.clone();
            let store = Arc::new(state.stores.resources());
            let compute = Compute::new(store, [("server".into(), host)], Catalog::default());
            let day = std::time::Duration::from_secs(86_400);
            let copies = Copies::open(
                vec![Arc::new(compute.clone())],
                vec![Destination {
                    name: "offsite".into(),
                    target: Arc::new(DirectoryTarget::new(dir.path().join("offsite"))),
                }],
                BackupKey::from_bytes([3; 32]),
                dir.path().join("copies"),
                CopyPlan {
                    buckets_every: day,
                    disks_every: day,
                    keep: Retention::newest(3),
                    keep_removed_days: 30,
                    check_every: None,
                },
                Arc::clone(&state.events) as _,
                Arc::new(hostrix_core::clock::SystemClock),
            )
            .unwrap();
            state.compute = Some(compute.clone());
            state.copies = Some(copies.clone());
            made = Some((compute, copies));
        })
        .await;
        let (compute, copies) = made.unwrap();
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        for name in ["acme", "other"] {
            let new = serde_json::json!({ "name": name });
            assert_eq!(w.status("POST", "/v1/organizations", admin, new).await, 201);
        }
        let disks = "/v1/organizations/acme/disks";
        for name in ["data", "spare"] {
            let new = serde_json::json!({ "name": name, "size_mib": 2048 });
            assert_eq!(w.status("POST", disks, admin, new).await, 202);
        }
        for _ in 0..4 {
            compute.settle().await.unwrap();
        }
        let find = async |name: &str| {
            let all = compute.volumes(None).await.unwrap();
            all.into_iter().find(|disk| disk.name == name).unwrap().id
        };
        let (data, spare) = (find("data").await, find("spare").await);
        host.writes(data, b"first");
        copies.round().await;

        let all = "/v1/organizations/acme/copies";
        let route = "/v1/organizations/:org/copies";
        let (status, listed) = w.get(all, developer).await;
        assert_eq!(status, 200, "{listed}");
        documented::conforms(&doc, "GET", route, 200, &listed);
        assert_eq!(
            (&listed[0]["name"], &listed[0]["kind"]),
            (&"data".into(), &"disk".into())
        );
        assert_eq!(listed[0]["copies"][0]["places"][0], "offsite");
        let first = listed[0]["copies"][0]["at"].clone();
        let elsewhere = "/v1/organizations/other/copies";
        assert_eq!(w.get(elsewhere, admin).await, (200, serde_json::json!([])));

        host.writes(data, b"second");
        let one = format!("{all}/data");
        let nothing = Value::Null;
        assert_eq!(
            w.status("POST", &one, w.of(Role::Guest), nothing.clone())
                .await,
            403
        );
        assert_eq!(
            w.status("POST", &format!("{all}/none"), admin, nothing.clone())
                .await,
            404
        );
        let (status, asked) = w.call("POST", &one, developer, nothing).await;
        assert_eq!(
            (status, &asked["doing"]),
            (202, &"waiting".into()),
            "{asked}"
        );
        documented::conforms(&doc, "POST", &format!("{route}/:copy"), 202, &asked);
        copies.round().await;

        // Into another disk, then back where it was.
        let back = format!("{one}/restore");
        let empty = serde_json::json!({});
        assert_eq!(w.status("POST", &back, developer, empty.clone()).await, 403);
        let into = |disk: &str| serde_json::json!({ "at": first, "into": disk });
        assert_eq!(w.status("POST", &back, admin, into("none")).await, 404);
        let (status, asked) = w.call("POST", &back, admin, into("spare")).await;
        assert_eq!(status, 202, "{asked}");
        let of_back = format!("{route}/:copy/restore");
        documented::conforms(&doc, "POST", &of_back, 202, &asked);
        copies.round().await;
        assert_eq!(host.holds(spare), b"first");
        assert_eq!(host.holds(data), b"second");
        host.writes(data, b"broken");
        assert_eq!(w.status("POST", &back, admin, empty).await, 202);
        copies.round().await;
        assert_eq!(host.holds(data), b"second");
        let (_, listed) = w.get(all, developer).await;
        documented::conforms(&doc, "GET", route, 200, &listed);
        assert!(listed[0]["restored_at"].is_string() && listed[0]["restore_error"].is_null());
        let audit = w.stores.audit().list(&Default::default()).await.unwrap();
        for action in ["copy.make", "copy.restore"] {
            assert!(audit.iter().any(|e| e.action == action), "{action}");
        }
    }

    #[tokio::test]
    async fn a_disk_goes_to_a_machine_and_comes_back() {
        let host = Arc::new(SimulatedHost::new(Capacity {
            cpu_millis: 4000,
            memory_mib: 8192,
            disk_mib: 100_000,
            gpus: 0,
        }));
        let mut made = None;
        let w = world_with(|state, _| {
            let host: Arc<dyn Hypervisor> = host.clone();
            let store = Arc::new(state.stores.resources());
            let compute = Compute::new(store, [("server".into(), host)], Catalog::default());
            state.compute = Some(compute.clone());
            made = Some(compute);
        })
        .await;
        let compute = made.unwrap();
        let settle = async || {
            for _ in 0..4 {
                compute.settle().await.unwrap();
            }
        };
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        let guest = w.of(Role::Guest);
        for name in ["acme", "other"] {
            let new = serde_json::json!({ "name": name });
            assert_eq!(w.status("POST", "/v1/organizations", admin, new).await, 201);
            let machine = serde_json::json!({
                "name": "web", "image": "debian-13", "setup": "#!/bin/sh",
                "size": { "cpus": 1, "memory_mib": 1024, "disk_mib": 10_240 },
            });
            let machines = format!("/v1/organizations/{name}/machines");
            assert_eq!(w.status("POST", &machines, admin, machine).await, 202);
        }
        settle().await;

        let all = "/v1/organizations/acme/disks";
        let route = "/v1/organizations/:org/disks";
        let new = |name: &str, machine: Value| serde_json::json!({ "name": name, "size_mib": 2048, "machine": machine });
        let data = new("data", "web".into());
        assert_eq!(w.status("POST", all, guest, data.clone()).await, 403);
        let lost = new("lost", "nowhere".into());
        assert_eq!(w.status("POST", all, developer, lost).await, 404);
        let (status, disk) = w.call("POST", all, developer, data).await;
        assert_eq!(status, 202, "{disk}");
        documented::conforms(&doc, "POST", route, 202, &disk);
        assert_eq!(disk["attached"], false);
        settle().await;
        let (_, disks) = w.get(all, developer).await;
        documented::conforms(&doc, "GET", route, 200, &disks);
        assert_eq!(disks[0]["attached"], true, "{disks}");
        let one = format!("{all}/data");
        let of_one = format!("{route}/:disk");
        let (status, disk) = w.get(&one, developer).await;
        assert_eq!((status, &disk["machine"]), (200, &"web".into()));
        documented::conforms(&doc, "GET", &of_one, 200, &disk);
        assert_eq!(disk["device"], "/dev/disk/by-id/virtio-data");
        assert_eq!(w.get(&one, guest).await.0, 403);
        let elsewhere = "/v1/organizations/other/disks/data";
        assert_eq!(w.get(elsewhere, admin).await.0, 404);
        // It takes the room of its host too.
        let (_, hosts) = w.get("/v1/machine-hosts", admin).await;
        assert_eq!(hosts[0]["used"]["disk_mib"], 2 * 10_240 + 2048);

        let larger = serde_json::json!({ "size_mib": 4096, "version": disk["version"] });
        assert_eq!(w.status("PUT", &one, guest, larger.clone()).await, 403);
        let (status, grown) = w.call("PUT", &one, developer, larger.clone()).await;
        assert_eq!((status, &grown["size_mib"]), (202, &4096.into()), "{grown}");
        documented::conforms(&doc, "PUT", &of_one, 202, &grown);
        assert_eq!(w.status("PUT", &one, developer, larger).await, 409);
        settle().await;

        // As it was: not under a machine that runs.
        let snapshots = format!("{one}/snapshots");
        let of_all = format!("{of_one}/snapshots");
        let named = serde_json::json!({ "name": "before" });
        let (status, taken) = w.call("POST", &snapshots, developer, named).await;
        assert_eq!(status, 201, "{taken}");
        documented::conforms(&doc, "POST", &of_all, 201, &taken);
        let (_, taken) = w.get(&snapshots, developer).await;
        documented::conforms(&doc, "GET", &of_all, 200, &taken);
        assert_eq!(taken[0]["name"], "before");
        let before = format!("{snapshots}/before");
        let back = format!("{before}/restore");
        assert_eq!(w.status("POST", &back, admin, Value::Null).await, 409);

        // Kept while a machine is to have it.
        assert_eq!(w.status("DELETE", &one, admin, Value::Null).await, 409);
        let detach = format!("{one}/detach");
        let (status, alone) = w.call("POST", &detach, developer, Value::Null).await;
        assert_eq!((status, &alone["machine"]), (202, &Value::Null));
        documented::conforms(&doc, "POST", &format!("{of_one}/detach"), 202, &alone);
        settle().await;
        assert_eq!(w.status("POST", &back, guest, Value::Null).await, 403);
        assert_eq!(w.status("POST", &back, admin, Value::Null).await, 204);
        assert_eq!(w.status("DELETE", &before, admin, Value::Null).await, 204);
        let attach = format!("{one}/attach");
        let to = |machine: &str| serde_json::json!({ "machine": machine });
        assert_eq!(w.status("POST", &attach, guest, to("web")).await, 403);
        assert_eq!(w.status("POST", &attach, developer, to("no")).await, 404);
        let (status, disk) = w.call("POST", &attach, developer, to("web")).await;
        assert_eq!(status, 202, "{disk}");
        documented::conforms(&doc, "POST", &format!("{of_one}/attach"), 202, &disk);
        settle().await;
        assert_eq!(w.get(&one, developer).await.1["attached"], true);
        assert_eq!(w.status("POST", &detach, developer, Value::Null).await, 202);
        settle().await;

        // Lost by its host: made again once asked, never in silence.
        host.remove_volume(host.volumes().await.unwrap()[0].id)
            .await
            .unwrap();
        settle().await;
        assert_eq!(w.get(&one, developer).await.1["state"], "failed");
        let retry = format!("{one}/retry");
        let (status, again) = w.call("POST", &retry, developer, Value::Null).await;
        assert_eq!((status, &again["state"]), (202, &"pending".into()));
        documented::conforms(&doc, "POST", &format!("{of_one}/retry"), 202, &again);
        settle().await;

        assert_eq!(w.status("DELETE", &one, developer, Value::Null).await, 403);
        let (status, gone) = w.call("DELETE", &one, admin, Value::Null).await;
        assert_eq!((status, &gone["state"]), (202, &"deleting".into()));
        documented::conforms(&doc, "DELETE", &of_one, 202, &gone);
        settle().await;
        assert_eq!(w.get(all, admin).await.1, serde_json::json!([]));
        assert!(host.volumes().await.unwrap().is_empty());
        let audit = w.stores.audit().list(&Default::default()).await.unwrap();
        for action in [
            "create",
            "grow",
            "snapshot",
            "restore",
            "snapshot_delete",
            "attach",
            "detach",
            "retry",
            "delete",
        ] {
            let action = format!("disk.{action}");
            assert!(
                audit
                    .iter()
                    .any(|e| e.action == action && e.target.as_deref() == Some("acme/data")),
                "{action}"
            );
        }
    }

    /// What was wanted, against what is there now.
    fn wanted_again(wanted: &Value, now: &Value) -> Value {
        let mut again = wanted.clone();
        again["version"] = now["version"].clone();
        again
    }

    #[tokio::test]
    async fn machines_are_in_a_private_network() {
        use hostrix_network::private::Networks;
        let host = Arc::new(SimulatedHost::new(Capacity {
            cpu_millis: 8000,
            memory_mib: 16_384,
            disk_mib: 200_000,
            gpus: 0,
        }));
        let mut made = None;
        let w = world_with(|state, _| {
            let store = Arc::new(state.stores.resources());
            let hosts =
                || -> [(String, Arc<dyn Hypervisor>); 1] { [("server".into(), host.clone())] };
            let compute = Compute::new(store.clone(), hosts(), Catalog::default());
            let networks =
                Networks::asking(store, hosts(), vec![], vec!["127.0.0.1".parse().unwrap()]);
            let vpn = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let vpn = vpn.local_addr().unwrap();
            let networks = networks.with_vpn(hostrix_network::private::VpnSettings {
                secret: [1; 32],
                address: vpn.to_string(),
                listen: vpn,
            });
            state.compute = Some(compute.clone());
            state.networks = Some(networks.clone());
            made = Some((compute, networks));
        })
        .await;
        let (compute, networks) = made.unwrap();
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        let guest = w.of(Role::Guest);
        for name in ["acme", "other"] {
            let new = serde_json::json!({ "name": name });
            assert_eq!(w.status("POST", "/v1/organizations", admin, new).await, 201);
            for machine in ["web", "db"] {
                let machine = serde_json::json!({
                    "name": machine, "image": "debian-13", "setup": "#!/bin/sh",
                    "size": { "cpus": 1, "memory_mib": 1024, "disk_mib": 10_240 },
                });
                let machines = format!("/v1/organizations/{name}/machines");
                assert_eq!(w.status("POST", &machines, admin, machine).await, 202);
            }
        }
        compute.settle().await.unwrap();

        let all = "/v1/organizations/acme/networks";
        let route = "/v1/organizations/:org/networks";
        let new = serde_json::json!({ "name": "office", "range": "10.1.0.0/16" });
        assert_eq!(w.status("POST", all, guest, new.clone()).await, 403);
        let (status, network) = w.call("POST", all, developer, new).await;
        assert_eq!(status, 201, "{network}");
        documented::conforms(&doc, "POST", route, 201, &network);
        for wrong in ["8.8.8.0/24", "10.1.0.7/16", "nothing"] {
            let new = serde_json::json!({ "name": "wrong", "range": wrong });
            assert_eq!(w.status("POST", all, developer, new).await, 400, "{wrong}");
        }
        let one = format!("{all}/office");
        let of_one = format!("{route}/:network");
        assert_eq!(w.get(&one, guest).await.0, 403);
        let elsewhere = "/v1/organizations/other/networks/office";
        assert_eq!(w.get(elsewhere, admin).await.0, 404);

        // What it is, all at once.
        let wanted = serde_json::json!({
            "subnets": [
                { "name": "main", "range": "10.1.0.0/24" },
                { "name": "data", "range": "10.1.1.0/24" },
            ],
            "groups": [
                { "name": "default" },
                { "name": "data", "inbound": [
                    { "protocol": "tcp", "ports": "5432", "with": "group:default" },
                ] },
            ],
            "version": network["version"],
        });
        assert_eq!(w.status("PUT", &one, guest, wanted.clone()).await, 403);
        let (status, changed) = w.call("PUT", &one, developer, wanted.clone()).await;
        assert_eq!(status, 200, "{changed}");
        documented::conforms(&doc, "PUT", &of_one, 200, &changed);
        assert_eq!(changed["groups"][0]["outbound"][0]["with"], "any");
        assert_eq!(w.status("PUT", &one, developer, wanted.clone()).await, 409);

        // Who is in it.
        let member = |name: &str| format!("{one}/members/{name}");
        let of_member = format!("{of_one}/members/:machine");
        let nothing = Value::Null;
        assert_eq!(w.status("PUT", &member("web"), guest, nothing).await, 403);
        assert_eq!(
            w.status("PUT", &member("no"), developer, Value::Null).await,
            404
        );
        let (status, joined) = w.call("PUT", &member("web"), developer, Value::Null).await;
        assert_eq!(status, 200, "{joined}");
        documented::conforms(&doc, "PUT", &of_member, 200, &joined);
        let how = serde_json::json!({ "subnet": "data", "groups": ["data"] });
        let (status, joined) = w.call("PUT", &member("db"), developer, how).await;
        assert_eq!(status, 200, "{joined}");
        networks.settle().await.unwrap();
        let (_, network) = w.get(&one, developer).await;
        documented::conforms(&doc, "GET", &of_one, 200, &network);
        let db = &network["members"][1];
        assert_eq!(db["address"], "10.1.1.2");
        assert_eq!(
            (&db["name"], &db["plugged"]),
            (&"db.internal".into(), &true.into())
        );
        let (_, listed) = w.get(all, developer).await;
        documented::conforms(&doc, "GET", route, 200, &listed);

        // What the rules say.
        let check = format!("{one}/check");
        let of_check = format!("{of_one}/check");
        let ask = |query: &str| format!("{check}?{query}");
        let (_, said) = w.get(&ask("from=web&to=db&port=5432"), developer).await;
        documented::conforms(&doc, "GET", &of_check, 200, &said);
        assert_eq!(said["allowed"], true);
        let (_, said) = w.get(&ask("from=web&to=10.1.1.2&port=22"), developer).await;
        assert_eq!(said["allowed"], false);
        assert!(said["why"].as_str().unwrap().contains("inbound"), "{said}");
        for wrong in ["from=web&to=db", "to=db&port=1", "from=web&to=db&port=x"] {
            assert_eq!(w.get(&ask(wrong), developer).await.0, 400, "{wrong}");
        }

        // A route, by the name of its machine: it stays while it is one.
        let mut routed = wanted.clone();
        routed["version"] = network["version"].clone();
        routed["routes"] = serde_json::json!([{ "to": "192.168.7.0/24", "via": "db" }]);
        let (status, changed) = w.call("PUT", &one, developer, routed).await;
        assert_eq!(status, 200, "{changed}");
        assert_eq!(changed["routes"][0]["via"], "db");
        let leaves = async |name| {
            w.status("DELETE", &member(name), developer, Value::Null)
                .await
        };
        assert_eq!(leaves("db").await, 409);
        let mut back = wanted;
        back["version"] = changed["version"].clone();

        // Where one comes in, and a name more.
        let mut entered = back.clone();
        entered["entrances"] = serde_json::json!([
            { "name": "sql", "listen": "127.0.0.1:0", "to": "db", "port": 5432 },
        ]);
        entered["names"] = serde_json::json!([{ "name": "sql", "to": "group:data" }]);
        for (listen, status) in [("127.0.0.1:0", 400), ("192.0.2.1:80", 400)] {
            entered["entrances"][0]["listen"] = listen.into();
            let entered = entered.clone();
            assert_eq!(w.status("PUT", &one, developer, entered).await, status);
        }
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let free = free.local_addr().unwrap().to_string();
        entered["entrances"][0]["listen"] = free.as_str().into();
        entered["entrances"][0]["from"] = serde_json::json!(["127.0.0.1"]);
        let (status, now) = w.call("PUT", &one, developer, entered).await;
        assert_eq!(status, 200, "{now}");
        networks.settle().await.unwrap();
        let (_, now) = w.get(&one, developer).await;
        documented::conforms(&doc, "GET", &of_one, 200, &now);
        let sql = &now["entrances"][0];
        assert_eq!((&sql["to"], &sql["listen"]), (&"db".into(), &free.into()));
        assert_eq!(sql["machines"][0]["machine"], "db");
        assert_eq!(sql["from"], serde_json::json!(["127.0.0.1/32"]));
        assert_eq!(now["names"][0]["to"], "group:data");
        back["version"] = now["version"].clone();
        assert_eq!(w.status("PUT", &one, developer, back.clone()).await, 200);

        // A phone and another network, by WireGuard.
        let (peers, of_peers) = (format!("{one}/peers"), format!("{of_one}/peers"));
        let phone = serde_json::json!({ "name": "phone" });
        assert_eq!(w.status("POST", &peers, guest, phone.clone()).await, 403);
        let (status, done) = w.call("POST", &peers, developer, phone.clone()).await;
        assert_eq!(status, 201, "{done}");
        documented::conforms(&doc, "POST", &of_peers, 201, &done);
        let file = done["file"].as_str().unwrap();
        assert!(file.contains("PrivateKey = "), "{file}");
        let now = &done["network"];
        assert_eq!(now["peers"][0]["name"], "phone");
        assert_eq!(now["members"].as_array().unwrap().len(), 2, "{now}");
        assert_eq!(w.status("POST", &peers, developer, phone).await, 409);
        let machine = serde_json::json!({ "name": "db" });
        assert_eq!(w.status("POST", &peers, developer, machine).await, 409);
        let own = now["vpn"]["link"].as_str().unwrap();
        let key = own.split_once('@').unwrap().0;
        let tokyo = format!("{key}@tokyo.example.com:51820/10.2.0.0/16");
        let mut link = serde_json::json!({ "name": "tokyo", "link": tokyo, "key": key });
        assert_eq!(w.status("POST", &peers, developer, link.clone()).await, 400);
        link["key"] = Value::Null;
        let (status, done) = w.call("POST", &peers, developer, link).await;
        assert_eq!(status, 201, "{done}");
        assert_eq!(done["file"], Value::Null);
        let now = &done["network"];
        let route = &now["routes"][0];
        assert_eq!(
            (&route["to"], &route["via"]),
            (&"10.2.0.0/16".into(), &"tokyo".into())
        );
        // Written back as it was read, they are still there.
        let mut same = wanted_again(&back, now);
        same["routes"] = now["routes"].clone();
        let (status, now) = w.call("PUT", &one, developer, same).await;
        assert_eq!(status, 200, "{now}");
        assert_eq!(now["peers"].as_array().unwrap().len(), 2);
        let peer = |name: &str| format!("{peers}/{name}");
        let of_peer = format!("{of_peers}/:peer");
        assert_eq!(
            w.status("DELETE", &peer("no"), developer, Value::Null)
                .await,
            404
        );
        for name in ["tokyo", "phone"] {
            let (status, now) = w.call("DELETE", &peer(name), developer, Value::Null).await;
            assert_eq!(status, 200, "{now}");
            documented::conforms(&doc, "DELETE", &of_peer, 200, &now);
            assert_eq!(now["routes"], serde_json::json!([]));
        }

        let (status, left) = w
            .call("DELETE", &member("db"), developer, Value::Null)
            .await;
        assert_eq!(status, 200);
        documented::conforms(&doc, "DELETE", &of_member, 200, &left);

        assert_eq!(w.status("DELETE", &one, admin, Value::Null).await, 409);
        assert_eq!(leaves("web").await, 200);
        assert_eq!(w.status("DELETE", &one, developer, Value::Null).await, 403);
        let (status, gone) = w.call("DELETE", &one, admin, Value::Null).await;
        assert_eq!(status, 200, "{gone}");
        documented::conforms(&doc, "DELETE", &of_one, 200, &gone);
        assert_eq!(w.get(all, admin).await.1, serde_json::json!([]));
        let audit = w.stores.audit().list(&Default::default()).await.unwrap();
        for action in [
            "create",
            "change",
            "join",
            "leave",
            "delete",
            "peer.add",
            "peer.remove",
        ] {
            let action = format!("network.{action}");
            let target = Some("acme/office");
            let mut all = audit.iter();
            assert!(
                all.any(|e| e.action == action && e.target.as_deref() == target),
                "{action}"
            );
        }
    }

    #[tokio::test]
    async fn a_machine_is_made_resized_stopped_and_removed() {
        let host_size = Capacity {
            cpu_millis: 4000,
            memory_mib: 8192,
            disk_mib: 100_000,
            gpus: 0,
        };
        let host = Arc::new(SimulatedHost::new(host_size));
        let mut made = None;
        let w = world_with(|state, _| {
            let host: Arc<dyn Hypervisor> = host.clone();
            let store = Arc::new(state.stores.resources());
            let cloud: Arc<dyn Hypervisor> = Arc::new(SimulatedHost::new(host_size).costly());
            let hosts = [("server".into(), host), ("cloud".into(), cloud)];
            let compute = Compute::new(store, hosts, Catalog::default());
            state.compute = Some(compute.clone());
            made = Some(compute);
        })
        .await;
        let compute = made.unwrap();
        let doc: Value = w.client.get(openapi::PATH).await.json();
        let (admin, developer) = (w.of(Role::Admin), w.of(Role::Developer));
        let guest = w.of(Role::Guest);
        for name in ["acme", "other"] {
            let new = serde_json::json!({ "name": name });
            assert_eq!(w.status("POST", "/v1/organizations", admin, new).await, 201);
        }

        let images = "/v1/machine-images";
        let (status, all) = w.get(images, guest).await;
        assert_eq!(status, 200);
        documented::conforms(&doc, "GET", images, 200, &all);
        assert!(
            all.as_array()
                .unwrap()
                .iter()
                .any(|i| i["name"] == "debian-13")
        );

        let all = "/v1/organizations/acme/machines";
        let route = "/v1/organizations/:org/machines";
        let key = format!("ssh-ed25519 {} me@home", "A".repeat(68));
        let new = |name: &str, cpus: u32| {
            serde_json::json!({
                "name": name, "image": "debian-13", "keys": [key], "setup": "#!/bin/sh\nsecret\n",
                "size": { "cpus": cpus, "memory_mib": 1024, "disk_mib": 10_240 },
            })
        };
        assert_eq!(w.status("POST", all, guest, new("web", 1)).await, 403);
        let (status, web) = w.call("POST", all, developer, new("web", 1)).await;
        assert_eq!(status, 202, "{web}");
        documented::conforms(&doc, "POST", route, 202, &web);
        assert_eq!(
            (&web["state"], &web["running"]),
            (&"pending".into(), &false.into())
        );
        assert_eq!(w.status("POST", all, developer, new("web", 1)).await, 409);
        // What the organisation may have counts, whoever asks.
        let limits = "/v1/organizations/acme/capacity";
        let one = serde_json::json!({ "limits": { "instances": 1 } });
        assert_eq!(w.status("PUT", limits, admin, one).await, 200);
        let (status, over) = w.call("POST", all, admin, new("second", 1)).await;
        assert!([409, 429].contains(&status), "{status} {over}");
        let none = serde_json::json!({ "limits": { "memory_mib": 4096 } });
        assert_eq!(w.status("PUT", limits, admin, none).await, 200);
        // More than the host gives, even empty.
        assert_ne!(w.status("POST", all, developer, new("big", 64)).await, 202);
        let mut closed = new("closed", 1);
        closed["keys"] = serde_json::json!([]);
        closed["setup"] = "".into();
        assert_eq!(w.status("POST", all, developer, closed).await, 400);

        compute.settle().await.unwrap();
        compute.settle().await.unwrap();
        let one = "/v1/organizations/acme/machines/web";
        let of_one = "/v1/organizations/:org/machines/:machine";
        let (status, web) = w.get(one, developer).await;
        documented::conforms(&doc, "GET", of_one, 200, &web);
        assert_eq!((status, &web["running"]), (200, &true.into()), "{web}");
        assert_eq!(web["user"], "debian");
        assert!(web["ssh"].is_string());
        // What it ran at its first start may hold a secret: not shown.
        assert!(!web.to_string().contains("secret"));
        // Of its organisation only.
        let elsewhere = "/v1/organizations/other/machines/web";
        assert_eq!(w.get(elsewhere, admin).await.0, 404);
        assert_eq!(w.get(one, guest).await.0, 403);

        let hosts = "/v1/machine-hosts";
        let (_, seen) = w.get(hosts, admin).await;
        documented::conforms(&doc, "GET", hosts, 200, &seen);
        assert_eq!(
            (&seen[0]["name"], &seen[0]["paid"]),
            (&"cloud".into(), &true.into())
        );
        let seen = &seen[1];
        assert_eq!(
            (&seen["machines"], &seen["used"]["memory_mib"]),
            (&1.into(), &1024.into())
        );
        assert_eq!(w.get(hosts, developer).await.0, 403);
        // What is paid for is decided by who runs the installation.
        let mut paid = new("paid", 1);
        paid["host"] = "cloud".into();
        assert_eq!(w.status("POST", all, developer, paid.clone()).await, 403);
        let (status, asked) = w.call("POST", all, admin, paid).await;
        assert_eq!((status, &asked["host"]), (202, &"cloud".into()), "{asked}");
        let paid = "/v1/organizations/acme/machines/paid";
        let larger = serde_json::json!({
            "size": { "cpus": 2, "memory_mib": 1024, "disk_mib": 10_240 },
        });
        assert_eq!(w.status("PUT", paid, developer, larger).await, 403);
        assert_eq!(w.status("DELETE", paid, admin, Value::Null).await, 202);
        let mut lost = new("lost", 1);
        lost["host"] = "moon".into();
        assert_eq!(w.status("POST", all, admin, lost).await, 404);

        let size = serde_json::json!({
            "size": { "cpus": 2, "memory_mib": 2048, "disk_mib": 20_480 },
            "version": web["version"],
        });
        let (status, larger) = w.call("PUT", one, developer, size.clone()).await;
        assert_eq!(status, 202, "{larger}");
        documented::conforms(&doc, "PUT", of_one, 202, &larger);
        // Decided on what it no longer is.
        assert_eq!(w.status("PUT", one, developer, size).await, 409);
        // Kept as it is, put back, let go.
        for _ in 0..2 {
            compute.settle().await.unwrap();
        }
        let snapshots = format!("{one}/snapshots");
        let of_all = format!("{of_one}/snapshots");
        let named = serde_json::json!({ "name": "before" });
        assert_eq!(
            w.status("POST", &snapshots, guest, named.clone()).await,
            403
        );
        let (status, taken) = w.call("POST", &snapshots, developer, named.clone()).await;
        assert_eq!(status, 201, "{taken}");
        documented::conforms(&doc, "POST", &of_all, 201, &taken);
        assert_eq!(w.status("POST", &snapshots, developer, named).await, 409);
        let (_, taken) = w.get(&snapshots, developer).await;
        documented::conforms(&doc, "GET", &of_all, 200, &taken);
        assert_eq!(taken[0]["name"], "before");
        let before = format!("{snapshots}/before");
        let back = format!("{before}/restore");
        assert_eq!(w.status("POST", &back, guest, Value::Null).await, 403);
        assert_eq!(w.status("POST", &back, admin, Value::Null).await, 204);
        assert_eq!(w.status("DELETE", &before, admin, Value::Null).await, 204);
        assert_eq!(w.status("DELETE", &before, admin, Value::Null).await, 404);
        let (status, used) = w.get(&format!("{one}/usage"), developer).await;
        assert_eq!((status, &used["cpu_percent"]), (200, &50.0.into()));
        documented::conforms(&doc, "GET", &format!("{of_one}/usage"), 200, &used);
        // Its console, for who may change it.
        let console = format!("{one}/console");
        let typed = serde_json::json!({ "text": "hunter-two\n" });
        assert_eq!(w.get(&console, guest).await.0, 403);
        assert_eq!(w.status("POST", &console, guest, typed.clone()).await, 403);
        assert_eq!(w.status("POST", &console, developer, typed).await, 204);
        let (status, said) = w.get(&format!("{console}?after=2"), developer).await;
        documented::conforms(&doc, "GET", &format!("{of_one}/console"), 200, &said);
        assert_eq!(
            (status, &said["text"]),
            (200, &"nter-two\n".into()),
            "{said}"
        );
        assert_eq!(w.get(&format!("{console}?after=x"), developer).await.0, 400);
        for action in ["restart", "stop", "start", "stop"] {
            let path = format!("{one}/{action}");
            let route = format!("{of_one}/{action}");
            let (status, now) = w.call("POST", &path, developer, Value::Null).await;
            assert_eq!(status, 202, "{action}: {now}");
            documented::conforms(&doc, "POST", &route, 202, &now);
            for _ in 0..4 {
                compute.settle().await.unwrap();
            }
        }
        let machines = host.machines().await.unwrap();
        assert_eq!(machines[0].state, MachineState::Stopped);
        assert_eq!(machines[0].capacity.cpu_millis, 2000);

        assert_eq!(w.status("DELETE", one, guest, Value::Null).await, 403);
        let (status, gone) = w.call("DELETE", one, admin, Value::Null).await;
        assert_eq!((status, &gone["state"]), (202, &"deleting".into()));
        documented::conforms(&doc, "DELETE", of_one, 202, &gone);
        for _ in 0..2 {
            compute.settle().await.unwrap();
        }
        assert_eq!(w.get(all, admin).await.1, serde_json::json!([]));
        assert!(host.machines().await.unwrap().is_empty());
        let audit = w.stores.audit().list(&Default::default()).await.unwrap();
        assert!(!format!("{audit:?}").contains("hunter"));
        for action in [
            "create",
            "resize",
            "start",
            "stop",
            "restart",
            "delete",
            "console",
            "snapshot",
            "restore",
            "snapshot_delete",
        ] {
            let action = format!("machine.{action}");
            assert!(
                audit
                    .iter()
                    .any(|e| e.action == action && e.target.as_deref() == Some("acme/web")),
                "{action}"
            );
        }
    }
}

/// An application that always answers 503.
struct Busy;

#[async_trait::async_trait]
impl hostrix_executions::Caller for Busy {
    async fn call(
        &self,
        _execution: &hostrix_database::models::Execution,
    ) -> hostrix_core::error::HostrixResult<hostrix_executions::Answer> {
        Ok(hostrix_executions::Answer {
            status: 503,
            body: "busy".into(),
            cut: false,
            failed: None,
        })
    }
}

#[tokio::test]
async fn an_application_is_called_without_a_visitor() {
    use hostrix_contracts::model::{Artifact, ExecutionMode};
    use hostrix_core::id::ExecutionId;
    use hostrix_database::stores::NewApp;
    use serde_json::json;

    let (_dir, mut state, sessions) = state_with_every_role().await;
    let stores = state.stores.clone();
    let id = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let production = stores.environments().production(id).await.unwrap();
    let build = stores.builds().create(id, &"1".repeat(40)).await.unwrap();
    stores.builds().start(build.id).await.unwrap();
    let artifact = Artifact {
        build: build.id,
        location: "/srv/shop".into(),
        sha256: "0".repeat(64),
        mode: ExecutionMode::Native,
        start_command: Some("./shop".into()),
    };
    stores
        .builds()
        .finish(build.id, Ok(&artifact))
        .await
        .unwrap();
    let config = json!({
        "schema": hostrix_release::SCHEMA, "artifact": artifact, "mode": "native",
        "mode_decided_by": "server", "mode_reasons": [], "stack": "rust", "framework": null,
        "port": null, "instances": 1, "health": null,
        "limits": hostrix_contracts::model::ResourceLimits::default(),
        "env": {}, "secrets": [], "volumes": [], "commit": "1".repeat(40), "branch": null,
        "triggers": {
            "queues": { "emails": { "path": "/emails", "attempts": 1 } },
            "triggers": [{ "event": "order.paid", "path": "/stock" }],
            "workflows": { "order": { "steps": [
                { "name": "pay", "path": "/pay", "attempts": 1 },
                { "name": "ship", "path": "/ship", "after": ["pay"] }
            ] } }
        }
    });
    hostrix_release::ReleaseConfig::parse(&config.to_string()).unwrap();
    let release = stores
        .releases()
        .create(production.id, build.id, &config)
        .await
        .unwrap();
    stores
        .environments()
        .set_current_release(production.id, release.id)
        .await
        .unwrap();
    let executions = hostrix_executions::Executions::new(
        stores,
        Arc::new(hostrix_contracts::events::NoEvents),
        Arc::new(Busy),
    );
    state.executions = Some(executions.clone());
    let client = TestClient::new(app(state));
    let of = |role: Role| sessions.iter().find(|(r, _)| *r == role).unwrap().1.clone();
    let (dev, viewer) = (of(Role::Developer), of(Role::Viewer));
    let start = async |body: Value| {
        client
            .post("/v1/apps/shop/executions")
            .header("authorization", &dev)
            .json(&body)
            .await
    };
    let read = async |path: &str| -> Value {
        let res = client
            .get(&format!("/v1/apps/shop/{path}"))
            .header("authorization", &dev)
            .await;
        assert_eq!(res.status(), 200, "{path}: {}", res.text());
        res.json()
    };

    let message = json!({ "queue": "emails", "payload": { "to": 7 }, "key": "m-7" });
    let sent = start(message.clone()).await;
    assert_eq!(sent.status(), 202, "{}", sent.text());
    let sent: Value = sent.json();
    assert_eq!(sent[0]["source"], "queue");
    assert_eq!(sent[0]["path"], "/emails");
    assert_eq!(sent[0]["state"], "waiting");
    let again: Value = start(message).await.json();
    assert_eq!(again[0]["id"], sent[0]["id"], "the same key, the same one");
    let said: Value = start(json!({ "event": "order.paid", "payload": 1 }))
        .await
        .json();
    assert_eq!(said[0]["path"], "/stock");
    let flow: Value = start(json!({ "workflow": "order", "payload": {} }))
        .await
        .json();
    let later = json!({ "path": "/report", "delay_secs": 60, "payload": "now",
        "content_type": "text/plain", "attempts": 2 });
    let later: Value = start(later).await.json();
    assert_eq!(later[0]["max_attempts"], 2);

    let known = read("triggers").await;
    assert_eq!(known["queues"]["emails"]["waiting"], 1);
    assert_eq!(known["triggers"][0]["event"], "order.paid");
    assert_eq!(known["workflows"]["order"]["steps"][1]["after"][0], "pay");

    // A command: whoever may not know the secrets of the application does not
    // run any, that could write them.
    let command = json!({ "command": "rake db:seed", "timeout_secs": 30 });
    let ran: Value = start(command.clone()).await.json();
    assert_eq!(ran[0]["name"], "rake db:seed");
    assert_eq!(
        (&ran[0]["max_attempts"], &ran[0]["timeout_secs"]),
        (&json!(1), &json!(30))
    );
    let refused = client
        .post("/v1/apps/shop/executions")
        .header("authorization", &of(Role::Operator))
        .json(&command)
        .await;
    assert_eq!(refused.status(), 403, "{}", refused.text());

    // What is wrong is said, and starts nothing.
    for (wrong, status) in [
        (json!({}), 400),
        (json!({ "path": "/a", "queue": "emails" }), 400),
        (json!({ "command": "true", "queue": "emails" }), 400),
        (json!({ "command": " " }), 400),
        (json!({ "command": "true", "payload": 1 }), 400),
        (json!({ "path": "a" }), 400),
        (json!({ "queue": "emails", "attempts": 3 }), 400),
        (json!({ "path": "/a", "delay_secs": 99_999_999 }), 400),
        (json!({ "queue": "nope" }), 404),
        (json!({ "workflow": "nope" }), 404),
    ] {
        let res = start(wrong.clone()).await;
        assert_eq!(res.status(), status, "{wrong}: {}", res.text());
    }

    // Made: the application is busy, the queue and the workflow gave it one try.
    for _ in 0..3 {
        for one in executions.turn().await.unwrap() {
            one.await.unwrap();
        }
    }
    let failed = read("executions?state=failed").await;
    let sources: std::collections::BTreeSet<&str> = failed
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["source"].as_str().unwrap())
        .collect();
    assert!(
        sources.contains("queue") && sources.contains("workflow"),
        "{failed}"
    );
    assert_eq!(
        read("executions?source=queue&name=emails&limit=1").await[0]["status"],
        503
    );
    let id = sent[0]["id"].as_str().unwrap();
    let whole = read(&format!("executions/{id}")).await;
    assert_eq!(whole["payload"], "{\"to\":7}");
    assert_eq!(whole["answer"], "busy");
    assert_eq!(whole["steps"], json!([]));
    let flow = read(&format!("executions/{}", flow[0]["id"].as_str().unwrap())).await;
    let pay = flow["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["step"] == "pay");
    assert_eq!(pay.unwrap()["state"], "failed", "{flow}");
    assert!(pay.unwrap().get("steps").is_none());

    // Tried again, then stopped; what is over is not stopped.
    let change = async |id: &str, order: &str, who: &str| {
        client
            .post(&format!("/v1/apps/shop/executions/{id}"))
            .header("authorization", who)
            .json(&json!({ "do": order }))
            .await
    };
    assert_eq!(change(id, "retry", &viewer).await.status(), 403);
    assert_eq!(change(id, "cancel", &dev).await.status(), 409);
    let retried = change(id, "retry", &dev).await;
    assert_eq!(retried.status(), 200, "{}", retried.text());
    assert_eq!(retried.json::<Value>()["state"], "waiting");
    let stopped = change(id, "cancel", &dev).await;
    assert_eq!(stopped.json::<Value>()["state"], "cancelled");
    assert_eq!(change(id, "stop", &dev).await.status(), 400);
    let nobody = ExecutionId::new().to_string();
    assert_eq!(change(&nobody, "retry", &dev).await.status(), 404);
}

mod identities {
    use hostrix_database::audit::AuditQuery;
    use hostrix_oidc::testing::Provider;
    use serde_json::json;

    use super::*;

    struct World {
        _dir: tempfile::TempDir,
        stores: Stores,
        client: TestClient,
        roles: Vec<(Role, String)>,
    }

    impl World {
        async fn new() -> World {
            let (dir, mut state, roles) = state_with_every_role().await;
            state.trust_proxy = true;
            World {
                _dir: dir,
                stores: state.stores.clone(),
                client: TestClient::new(app(state)),
                roles,
            }
        }

        fn of(&self, role: Role) -> String {
            let found = self.roles.iter().find(|(r, _)| *r == role);
            found.unwrap().1.clone()
        }

        async fn ask(&self, auth: &str, what: &str, body: Value) -> (u16, Value) {
            self.ask_from(auth, what, body, "203.0.113.9").await
        }

        async fn ask_from(&self, auth: &str, what: &str, body: Value, from: &str) -> (u16, Value) {
            let (method, path) = what.split_once(' ').unwrap();
            let request = match method {
                "GET" => self.client.get(path),
                "POST" => self.client.post(path),
                "PUT" => self.client.put(path),
                "PATCH" => self.client.patch(path),
                _ => self.client.delete(path),
            };
            let request = request
                .header("authorization", auth)
                .header("x-forwarded-for", from);
            let request = match body {
                Value::Null => request,
                body => request.json(&body),
            };
            let res = request.await;
            let text = res.text();
            (
                res.status().into(),
                serde_json::from_str(&text).unwrap_or(Value::Null),
            )
        }

        async fn actions(&self) -> Vec<String> {
            let log = self.stores.audit();
            let entries = log.list(&AuditQuery::default()).await.unwrap();
            entries.into_iter().map(|e| e.action).collect()
        }
    }

    #[tokio::test]
    async fn a_service_account_deploys_where_it_was_let_and_nowhere_else() {
        let w = World::new().await;
        let admin = w.of(Role::Admin);
        for name in ["shop", "blog"] {
            let (status, _) = w
                .ask(&admin, "POST /v1/apps", json!({ "name": name }))
                .await;
            assert_eq!(status, 201);
        }
        const ALL: &str = "POST /v1/service-accounts";
        let (status, made) = w
            .ask(
                &admin,
                ALL,
                json!({ "name": "ci", "description": "The CI" }),
            )
            .await;
        assert_eq!((status, &made["role"]), (201, &json!("guest")), "{made}");
        let email = made["email"].as_str().unwrap().to_owned();
        for (body, status) in [
            (json!({ "name": "ci" }), 409),
            (json!({ "name": "C I" }), 400),
            (json!({ "name": "boss", "role": "owner" }), 400),
        ] {
            assert_eq!(w.ask(&w.of(Role::Owner), ALL, body).await.0, status);
        }
        // Its address is nobody else's.
        let person = json!({
            "email": email, "name": "X", "role": "viewer", "password": PASSWORD,
        });
        assert_eq!(w.ask(&admin, "POST /v1/users", person).await.0, 400);

        let give = format!("PUT /v1/apps/shop/access/{email}");
        let role = json!({ "role": "developer" });
        assert_eq!(w.ask(&admin, &give, role).await.0, 200);
        const KEYS: &str = "POST /v1/service-accounts/ci/keys";
        let long = json!({ "name": "main", "valid_for_days": 366 });
        assert_eq!(w.ask(&admin, KEYS, long).await.0, 400);
        let (status, key) = w.ask(&admin, KEYS, json!({ "name": "main" })).await;
        assert_eq!(status, 201, "{key}");
        assert_eq!(key["expires_at"], "2026-04-01T00:00:00Z", "90 days");
        let ci = format!("Bearer {}", key["token"].as_str().unwrap());

        let (_, me) = w.ask(&ci, "GET /v1/me", Value::Null).await;
        assert_eq!(me["user"]["service"], true, "{me}");
        let (_, apps) = w.ask(&ci, "GET /v1/apps", Value::Null).await;
        assert_eq!(apps.as_array().unwrap().len(), 1, "{apps}");
        assert_eq!(w.ask(&ci, "GET /v1/apps/blog", Value::Null).await.0, 403);
        // It makes no key that would outlive its own.
        let (status, no) = w
            .ask(&ci, "POST /v1/tokens", json!({ "name": "more" }))
            .await;
        assert_eq!(status, 403);
        assert!(no["detail"].as_str().unwrap().contains("whoever manages"));

        // Its key, then the account, stopped.
        let one = "PATCH /v1/service-accounts/ci";
        let (_, off) = w.ask(&admin, one, json!({ "disabled": true })).await;
        assert_eq!(off["disabled"], true, "{off}");
        assert_eq!(w.ask(&ci, "GET /v1/me", Value::Null).await.0, 401);
        w.ask(&admin, one, json!({ "disabled": false })).await;
        assert_eq!(w.ask(&ci, "GET /v1/me", Value::Null).await.0, 200);
        let revoke = format!(
            "DELETE /v1/service-accounts/ci/keys/{}",
            key["id"].as_str().unwrap()
        );
        assert_eq!(w.ask(&admin, &revoke, Value::Null).await.0, 204);
        assert_eq!(w.ask(&ci, "GET /v1/me", Value::Null).await.0, 401);
        let delete = "DELETE /v1/service-accounts/ci";
        let dev = w.of(Role::Developer);
        assert_eq!(w.ask(&dev, delete, Value::Null).await.0, 403);
        assert_eq!(w.ask(&admin, delete, Value::Null).await.0, 204);
        let (_, access) = w.ask(&admin, "GET /v1/apps/shop/access", Value::Null).await;
        assert_eq!(access, json!([]));
        let actions = w.actions().await;
        for action in [
            "service.create",
            "service.key_create",
            "service.update",
            "service.key_revoke",
            "service.delete",
        ] {
            assert!(actions.iter().any(|a| a == action), "{action}: {actions:?}");
        }
    }

    #[tokio::test]
    async fn a_token_is_kept_to_a_role_and_to_one_thing() {
        let w = World::new().await;
        let owner = w.of(Role::Owner);
        for name in ["shop", "blog"] {
            w.ask(&owner, "POST /v1/apps", json!({ "name": name }))
                .await;
        }
        let limited = json!({
            "name": "phone", "role": "developer",
            "on": { "app": "shop", "environment": "production" },
        });
        let (status, made) = w.ask(&owner, "POST /v1/tokens", limited).await;
        assert_eq!(status, 201, "{made}");
        assert_eq!(made["on"]["environment"], "production");
        for wrong in [
            json!({ "name": "x", "on": {} }),
            json!({ "name": "x", "on": { "project": "web" } }),
            json!({ "name": "x", "on": { "app": "shop", "organization": "acme" } }),
        ] {
            assert_eq!(w.ask(&owner, "POST /v1/tokens", wrong).await.0, 400);
        }
        let phone = format!("Bearer {}", made["token"].as_str().unwrap());
        let (_, me) = w.ask(&phone, "GET /v1/me", Value::Null).await;
        assert_eq!(me["permissions"], json!([]), "{me}");
        assert_eq!(w.ask(&phone, "GET /v1/apps/shop", Value::Null).await.0, 200);
        for refused in [
            "GET /v1/apps/blog",
            "GET /v1/users",
            "DELETE /v1/apps/shop",
            "GET /v1/tokens",
        ] {
            let (status, said) = w.ask(&phone, refused, Value::Null).await;
            assert_eq!(status, 403, "{refused}: {said}");
        }
        // An admin of a token does not make an owner, though its user may.
        let (_, made) = w
            .ask(
                &owner,
                "POST /v1/tokens",
                json!({ "name": "admin", "role": "admin" }),
            )
            .await;
        let admin = format!("Bearer {}", made["token"].as_str().unwrap());
        let boss = |role: &str| json!({ "email": "b@example.com", "name": "B", "role": role, "password": PASSWORD });
        let users = "POST /v1/users";
        assert_eq!(w.ask(&admin, users, boss("owner")).await.0, 403);
        assert_eq!(w.ask(&admin, users, boss("admin")).await.0, 201);
        // The thing is gone: the token says so, and does nothing.
        let delete = "DELETE /v1/apps/shop?confirm=shop";
        assert_eq!(w.ask(&owner, delete, Value::Null).await.0, 204);
        let (_, tokens) = w.ask(&owner, "GET /v1/tokens", Value::Null).await;
        let mut phone = tokens.as_array().unwrap().iter();
        let phone = phone.find(|t| t["name"] == "phone").unwrap();
        assert_eq!(phone["on"], json!({ "gone": true }));
    }

    #[tokio::test]
    async fn a_program_gets_a_key_for_what_its_ci_signed() {
        let w = World::new().await;
        let admin = w.of(Role::Admin);
        let provider = Provider::start().await;
        w.ask(
            &admin,
            "POST /v1/service-accounts",
            json!({ "name": "ci", "role": "developer" }),
        )
        .await;
        const TRUSTS: &str = "POST /v1/service-accounts/ci/trusts";
        let (status, trust) = w
            .ask(
                &admin,
                TRUSTS,
                json!({ "issuer": provider.issuer, "subject": "repo:acme/shop:*" }),
            )
            .await;
        assert_eq!((status, &trust["audience"]), (201, &json!("hostrix")));
        for (issuer, subject) in [
            ("http://ci.example.com", "repo:acme/shop"),
            ("https://ci.example.com", "*"),
        ] {
            let body = json!({ "issuer": issuer, "subject": subject });
            assert_eq!(w.ask(&admin, TRUSTS, body).await.0, 400, "{issuer}");
        }

        // The clock of the tests stands at the start of 2026.
        let now = w.stores.now().timestamp();
        let signed = |subject: &str| {
            provider.said.lock().unwrap().key.sign(&json!({
                "iss": provider.issuer, "sub": subject, "aud": "hostrix",
                "iat": now, "exp": now + 300,
            }))
        };
        const EXCHANGE: &str = "POST /v1/auth/workload";
        let ask = async |account: &str, token: String| {
            let body = json!({ "service_account": account, "token": token });
            w.ask("", EXCHANGE, body).await
        };
        let main = "repo:acme/shop:ref:refs/heads/main";
        let (status, given) = ask("ci", signed(main)).await;
        assert_eq!(status, 201, "{given}");
        assert_eq!(given["expires_at"], "2026-01-01T01:00:00Z");
        let ci = format!("Bearer {}", given["token"].as_str().unwrap());
        assert_eq!(w.ask(&ci, "GET /v1/apps", Value::Null).await.0, 200);

        let (status, refused) = ask("ci", signed("repo:evil/shop:ref:x")).await;
        assert_eq!(status, 401);
        assert_eq!(
            ask("nobody", signed(main)).await.1["detail"],
            refused["detail"]
        );
        // Nothing is read from an issuer nobody trusts.
        let other = Provider::start().await;
        let claims = json!({
            "iss": other.issuer, "sub": main, "aud": "hostrix", "iat": now, "exp": now + 300,
        });
        let foreign = other.said.lock().unwrap().key.sign(&claims);
        assert_eq!(ask("ci", foreign).await.0, 401);
        assert!(other.said.lock().unwrap().asked.is_empty());
        // Signed by someone else in the name of the one trusted.
        let mut forged = claims;
        forged["iss"] = json!(provider.issuer);
        let forged = other.said.lock().unwrap().key.sign(&forged);
        assert_eq!(ask("ci", forged).await.0, 401);
        assert_eq!(ask("ci", "nonsense".into()).await.0, 400);

        let drop = format!("DELETE /v1/service-accounts/ci/trusts/{}", trust["id"]);
        assert_eq!(w.ask(&admin, &drop, Value::Null).await.0, 204);
        assert_eq!(ask("ci", signed(main)).await.0, 401);
    }

    #[tokio::test]
    async fn a_rule_asks_more_than_a_role_and_shuts_nobody_out_by_mistake() {
        let w = World::new().await;
        let (owner, admin) = (w.of(Role::Owner), w.of(Role::Admin));
        w.ask(&admin, "POST /v1/apps", json!({ "name": "shop" }))
            .await;
        const HERE: &str = "203.0.113.9";
        const AWAY: &str = "198.51.100.7";
        // About the owners: written by one.
        let office = json!({
            "permissions": ["delete_apps"], "networks": ["203.0.113.0/24"],
            "on": { "app": "shop" },
        });
        let put = "PUT /v1/access-rules/office";
        assert_eq!(w.ask(&admin, put, office.clone()).await.0, 403);
        let (status, rule) = w.ask(&owner, put, office).await;
        assert_eq!(status, 200, "{rule}");
        assert_eq!(rule["on"], json!({ "app": "shop" }));
        assert_eq!(rule["networks"], json!(["203.0.113.0/24"]));

        let delete = "DELETE /v1/apps/shop?confirm=shop";
        let (status, refused) = w.ask_from(&admin, delete, Value::Null, AWAY).await;
        assert_eq!(status, 403);
        let why = refused["detail"].as_str().unwrap();
        assert!(why.contains("`office`: not from 198.51.100.7"), "{why}");
        // The rest goes on from there.
        let see = "GET /v1/apps/shop";
        assert_eq!(w.ask_from(&admin, see, Value::Null, AWAY).await.0, 200);

        // An admin may, about whom they manage.
        let developers = json!({ "roles": ["developer"], "two_factor": true });
        let put = "PUT /v1/access-rules/second-factor";
        assert_eq!(w.ask(&admin, put, developers).await.0, 200);
        let dev = w.of(Role::Developer);
        let (status, refused) = w.ask(&dev, "GET /v1/me", Value::Null).await;
        assert_eq!(status, 403, "{refused}");
        // Whatever is refused, they sign out.
        assert_eq!(
            w.ask(&dev, "POST /v1/auth/sign-out", Value::Null).await.0,
            204
        );

        // One that would keep its writer out is not taken, from anywhere
        // else it is.
        let shut = json!({ "networks": ["192.0.2.0/24"] });
        let (status, refused) = w
            .ask_from(&owner, "PUT /v1/access-rules/shut", shut, HERE)
            .await;
        assert_eq!(status, 400);
        let why = refused["detail"].as_str().unwrap();
        assert!(why.contains("refuse you to change it back"), "{why}");
        for wrong in [
            json!({}),
            json!({ "networks": ["home"] }),
            json!({ "never": true, "users": ["nobody@example.com"] }),
            json!({ "hours": { "from": "08:00", "to": "19:00", "zone": "Nowhere" } }),
        ] {
            let status = w.ask(&owner, "PUT /v1/access-rules/x", wrong).await.0;
            assert!([400, 404].contains(&status), "{status}");
        }

        let (_, rules) = w.ask(&admin, "GET /v1/access-rules", Value::Null).await;
        assert_eq!(rules.as_array().unwrap().len(), 2, "{rules}");
        let drop = "DELETE /v1/access-rules/office";
        assert_eq!(w.ask(&admin, drop, Value::Null).await.0, 403);
        assert_eq!(w.ask(&owner, drop, Value::Null).await.0, 204);
        assert_eq!(w.ask(&owner, drop, Value::Null).await.0, 404);
        assert_eq!(w.ask_from(&admin, delete, Value::Null, AWAY).await.0, 204);
        let actions = w.actions().await;
        assert!(actions.contains(&"access_rule.set".to_owned()));
        assert!(actions.contains(&"access_rule.delete".to_owned()));
    }
}

mod doors {
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::time::Duration;

    use hostrix_contracts::access::{AccessPolicy, Doors, People};
    use hostrix_contracts::model::Route;
    use hostrix_database::stores::NewApp;
    use hostrix_oidc::issuer::Issuer;
    use hostrix_proxy::HttpProxy;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// An application that answers with the headers it received.
    async fn told() -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut read = Vec::new();
                    let mut byte = [0u8; 1];
                    while !read.ends_with(b"\r\n\r\n") {
                        if stream.read(&mut byte).await.unwrap_or(0) == 0 {
                            return;
                        }
                        read.push(byte[0]);
                    }
                    let head = "HTTP/1.1 200 OK\r\ncache-control: public, max-age=60\r\n";
                    let head = format!(
                        "{head}connection: close\r\ncontent-length: {}\r\n\r\n",
                        read.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&read).await;
                });
            }
        });
        addr
    }

    struct Got {
        status: u16,
        headers: HashMap<String, String>,
        body: String,
    }

    impl Got {
        /// The cookie given, as a browser sends it back.
        fn cookie(&self) -> String {
            let whole = &self.headers["set-cookie"];
            whole.split(';').next().unwrap().to_owned()
        }

        /// What the application was told.
        fn told(&self, name: &str) -> Option<String> {
            self.body.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                (key.eq_ignore_ascii_case(name)).then(|| value.trim().to_owned())
            })
        }
    }

    async fn get(at: SocketAddr, path: &str, headers: &[(&str, &str)]) -> Got {
        send(at, "GET", path, headers, "").await
    }

    async fn send(
        at: SocketAddr,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Got {
        let mut stream = tokio::net::TcpStream::connect(at).await.unwrap();
        let mut asked = format!(
            "{method} {path} HTTP/1.1\r\nhost: Shop.example.com:8080\r\nconnection: close\r\n"
        );
        for (name, value) in headers {
            asked.push_str(&format!("{name}: {value}\r\n"));
        }
        asked.push_str("\r\n");
        asked.push_str(body);
        stream.write_all(asked.as_bytes()).await.unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).await.unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let mut lines = head.lines();
        let status = lines.next().unwrap().split(' ').nth(1).unwrap();
        Got {
            status: status.parse().unwrap(),
            headers: lines
                .filter_map(|line| line.split_once(": "))
                .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
                .collect(),
            body: body.to_owned(),
        }
    }

    const PAGE: (&str, &str) = ("accept", "text/html,*/*");

    /// Sends the form of the password page.
    async fn type_in(at: SocketAddr, form: &str) -> Got {
        let length = form.len().to_string();
        let kind = "application/x-www-form-urlencoded";
        let headers = [PAGE, ("content-type", kind), ("content-length", &length)];
        send(at, "POST", "/.hostrix/enter", &headers, form).await
    }

    #[tokio::test]
    async fn a_site_is_shown_to_whoever_has_its_password() {
        let (_dir, mut state, roles) = state_with_every_role().await;
        let stores = state.stores.clone();
        let shop = stores.apps().create(NewApp::new("shop")).await.unwrap();
        let production = stores.environments().of_app(shop.id).await.unwrap()[0].id;
        let domains = stores.domains();
        domains.add(production, "shop.example.com").await.unwrap();
        let places = stores.environments();
        let lock = async |password: &str| {
            let hash = hostrix_auth::hash_password(password).await.unwrap();
            places.lock(production, hash).await.unwrap();
        };
        lock("open & sesame").await;

        let (_stop, stopped) = tokio::sync::watch::channel(false);
        let served = async |state: &ApiState| {
            let proxy = HttpProxy::new();
            let listener = hostrix_proxy::listen("127.0.0.1:0".parse().unwrap()).unwrap();
            let at = listener.local_addr().unwrap();
            let grace = Duration::from_secs(1);
            tokio::spawn(proxy.clone().serve(listener, stopped.clone(), grace));
            proxy.set_gate(Arc::new(crate::doors::Door::new(state.clone())));
            (proxy, at)
        };
        let instance = told().await.to_string();
        let route = |closed: Option<&str>| Route {
            domain: "shop.example.com".into(),
            app: shop.id,
            upstreams: vec![instance.clone()],
            force_https: false,
            weights: Vec::new(),
            paths: Vec::new(),
            balance: Default::default(),
            sticky: false,
            edge: Default::default(),
            access: AccessPolicy {
                people: Some(People::Members),
                public: Vec::new(),
                session_hours: Some(24),
            },
            unlisted: false,
            closed: closed.map(str::to_owned),
            forward: None,
        };

        // Without an address of its own, HOSTRIX asks for the password alone.
        let (proxy, at) = served(&state).await;
        proxy.set_route(route(None)).await.unwrap();
        let asked = get(at, "/orders?page=2", &[PAGE, ("accept-language", "fr")]).await;
        assert_eq!(asked.status, 401);
        assert!(asked.body.contains("mot de passe"), "{}", asked.body);
        assert!(asked.body.contains("value=\"/orders?page=2\""));
        assert!(!asked.body.contains("/.hostrix/door"));
        // What is not a page is told so.
        let told_so = get(at, "/orders", &[]).await;
        assert_eq!(told_so.status, 401);
        assert!(told_so.body.contains("password"), "{}", told_so.body);

        // A wrong one, then the right one: back to the page asked for.
        let wrong = type_in(at, "to=%2Forders%3Fpage%3D2&password=sesame").await;
        assert_eq!(wrong.status, 401);
        assert!(wrong.body.contains("not the password"), "{}", wrong.body);
        assert!(wrong.body.contains("value=\"/orders?page=2\""));
        let form = "to=%2Forders%3Fpage%3D2&password=open+%26+sesame";
        let right = type_in(at, form).await;
        assert_eq!(
            (right.status, &*right.headers["location"]),
            (303, "/orders?page=2")
        );
        assert!(right.headers["set-cookie"].contains("Max-Age=86400"));
        let held = right.cookie();
        let inside = get(at, "/orders", &[("cookie", &held)]).await;
        assert_eq!(inside.status, 200);
        // The application is told of nobody, and does not see the cookie.
        assert_eq!(inside.told("cookie"), None);
        assert_eq!(inside.told("x-hostrix-email"), None);
        // Never elsewhere, and never without the right signature.
        for to in [
            "%2F%2Fevil.example.com%2F",
            "https%3A%2F%2Fevil.example.com",
        ] {
            let sent = type_in(at, &format!("to={to}&password=open+%26+sesame")).await;
            let to = &sent.headers["location"];
            assert!(to.starts_with('/') && !to.starts_with("//"), "{to}");
        }
        let until = held.split('.').nth(1).unwrap();
        let later = held.replace(until, "99999999999");
        let cut = held[..held.len() - 2].to_owned();
        for forged in [later, cut, "hostrix_door=guest.9.é".into()] {
            let headers = [PAGE, ("cookie", forged.as_str())];
            assert_eq!(get(at, "/", &headers).await.status, 401, "{forged}");
        }
        // The page looked at again asks again.
        let again = get(at, "/.hostrix/enter", &[PAGE]).await;
        assert_eq!((again.status, &*again.headers["location"]), (303, "/"));

        // Tried over and over: not for ever, and nobody else is kept out.
        let mut tried = 0;
        while type_in(at, "to=%2F&password=nothing").await.status == 401 {
            tried += 1;
            assert!(tried < 20);
        }
        assert_eq!(type_in(at, form).await.status, 429);
        assert_eq!(get(at, "/", &[("cookie", &held)]).await.status, 200);

        // Its people sign in from there, or show a key.
        let issuer = "https://hostrix.example.com";
        let issuer = Issuer::new(&[4; 32], issuer, stores.clock().clone()).unwrap();
        state.issuer = Some(Arc::new(issuer));
        let (proxy, at) = served(&state).await;
        proxy.set_route(route(None)).await.unwrap();
        let asked = get(at, "/", &[PAGE]).await;
        assert!(
            asked.body.contains("href=\"/.hostrix/door\""),
            "{}",
            asked.body
        );
        let door = get(at, "/.hostrix/door", &[PAGE]).await;
        assert_eq!(door.status, 303);
        assert!(door.headers["location"].starts_with("https://hostrix.example.com/?open="));
        let viewer = roles.iter().find(|(role, _)| *role == Role::Viewer);
        let key = viewer.unwrap().1.trim_start_matches("Bearer ").to_owned();
        let program = get(at, "/", &[("x-hostrix-token", &key)]).await;
        assert_eq!(program.status, 200);
        assert!(program.told("x-hostrix-email").is_some());

        // Closed for works: the password opens nothing.
        proxy.set_route(route(Some("Back at noon."))).await.unwrap();
        for sent in [
            get(at, "/", &[PAGE, ("cookie", &held)]).await,
            type_in(at, form).await,
        ] {
            assert_eq!(sent.status, 503);
            assert!(sent.body.contains("Back at noon."), "{}", sent.body);
        }

        // Another password: everybody is asked again.
        lock("another one").await;
        let (proxy, at) = served(&state).await;
        proxy.set_route(route(None)).await.unwrap();
        let asked = get(at, "/", &[PAGE, ("cookie", &held)]).await;
        assert_eq!(asked.status, 401);
    }

    #[tokio::test]
    async fn an_application_that_asks_is_entered_by_its_people() {
        let (_dir, mut state, roles) = state_with_every_role().await;
        let bearer = |role: Role| {
            let found = roles.iter().find(|(r, _)| *r == role);
            found.unwrap().1.clone()
        };
        let stores = state.stores.clone();
        let shop = stores.apps().create(NewApp::new("shop")).await.unwrap();
        let production = stores.environments().of_app(shop.id).await.unwrap()[0].id;
        stores
            .domains()
            .add(production, "shop.example.com")
            .await
            .unwrap();
        const HOME: &str = "https://hostrix.example.com";
        let issuer = Issuer::new(&[4; 32], HOME, stores.clock().clone()).unwrap();
        state.issuer = Some(Arc::new(issuer));

        let proxy = HttpProxy::new();
        let listener = hostrix_proxy::listen("127.0.0.1:0".parse().unwrap()).unwrap();
        let at = listener.local_addr().unwrap();
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        let grace = Duration::from_secs(1);
        tokio::spawn(proxy.clone().serve(listener, stopped, grace));
        let route = |people: Option<People>| Route {
            domain: "shop.example.com".into(),
            app: shop.id,
            upstreams: Vec::new(),
            force_https: false,
            weights: Vec::new(),
            paths: Vec::new(),
            balance: Default::default(),
            sticky: false,
            edge: hostrix_contracts::edge::EdgePolicy {
                cache: true,
                ..Default::default()
            },
            access: AccessPolicy {
                people,
                public: people.map(|_| "/health".to_owned()).into_iter().collect(),
                session_hours: None,
            },
            unlisted: false,
            closed: None,
            forward: None,
        };
        let instance = told().await.to_string();
        let with = |people| Route {
            upstreams: vec![instance.clone()],
            ..route(people)
        };
        proxy.set_route(with(Some(People::Members))).await.unwrap();

        // Until someone knows who enters, nobody does; what is public is.
        assert_eq!(get(at, "/", &[PAGE]).await.status, 503);
        assert_eq!(get(at, "/health", &[]).await.status, 200);
        proxy.set_gate(Arc::new(crate::doors::Door::new(state.clone())));
        let client = TestClient::new(app(state));

        // A browser goes and signs in; what is not a page is told so.
        assert_eq!(get(at, "/orders", &[]).await.status, 401);
        let script = [PAGE, ("sec-fetch-mode", "cors")];
        assert_eq!(get(at, "/orders", &script).await.status, 401);
        let sent = get(at, "/orders?page=2", &[PAGE]).await;
        assert_eq!(sent.status, 303);
        let to = &sent.headers["location"];
        let (open, ask) = to.split_once("&ask=").unwrap();
        assert_eq!(
            open,
            format!("{HOME}/?open=http%3A%2F%2FShop.example.com%3A8080%2Forders%3Fpage%3D2")
        );
        let mine = sent.cookie();
        assert_eq!(mine, format!("hostrix_ask={ask}"));
        assert_eq!(sent.headers["cache-control"], "no-store");
        // Another tab asks with the same number.
        let tab = get(at, "/", &[PAGE, ("cookie", &mine)]).await;
        assert!(tab.headers["location"].ends_with(ask));

        // The dashboard, where someone is signed in.
        let doors = async |auth: &str, url: &str, ask: &str| -> (u16, Value) {
            let res = client
                .post("/v1/doors")
                .header("authorization", auth)
                .json(&json!({ "url": url, "ask": ask }))
                .await;
            let status = res.status().into();
            (status, serde_json::from_str(&res.text()).unwrap())
        };
        let viewer = stores.users().list().await.unwrap();
        let viewer = viewer.iter().find(|u| u.role == Role::Viewer).unwrap();
        let auth = bearer(Role::Viewer);
        let here = "http://Shop.example.com:8080/orders?page=2";
        let (status, way) = doors(&auth, here, ask).await;
        assert_eq!(status, 201, "{way}");
        for (url, status) in [
            ("http://other.example.com/", 404),
            ("javascript:alert(1)", 400),
            ("ftp://shop.example.com/", 400),
        ] {
            assert_eq!(doors(&auth, url, ask).await.0, status, "{url}");
        }
        assert_eq!(doors(&auth, here, "x").await.0, 400);
        let way = way["url"].as_str().unwrap();
        let enter = way.strip_prefix("http://Shop.example.com:8080").unwrap();
        // The link is of no use to another browser.
        let other = "hostrix_ask=0123456789abcdef0123456789abcdef";
        for cookies in [&[][..], &[("cookie", other)][..]] {
            assert_eq!(get(at, enter, cookies).await.status, 400);
        }
        let back = get(at, enter, &[("cookie", &mine)]).await;
        assert_eq!(
            (back.status, &*back.headers["location"]),
            (303, "/orders?page=2")
        );
        assert!(back.headers["set-cookie"].contains("HttpOnly; SameSite=Lax"));
        let door = back.cookie();

        // Inside: the application knows who, signed, and nothing it could
        // come back with; what the visitor says of themselves is not told.
        let cookies = format!("theme=dark; {mine}; {door}");
        let headers = [
            ("cookie", cookies.as_str()),
            ("x-hostrix-email", "owner@example.com"),
        ];
        let inside = get(at, "/orders", &headers).await;
        assert_eq!(inside.status, 200);
        assert_eq!(inside.told("cookie").as_deref(), Some("theme=dark"));
        assert_eq!(inside.told("x-hostrix-email").unwrap(), viewer.email);
        let identity = inside.told("x-hostrix-identity").unwrap();
        let keys: Value = client.get("/.well-known/jwks.json").await.json();
        assert_eq!(keys["keys"][0]["crv"], "Ed25519");
        let reader = Issuer::new(&[4; 32], HOME, stores.clock().clone()).unwrap();
        assert_eq!(keys, reader.keys());
        let said = reader
            .read("http://shop.example.com:8080", &identity)
            .unwrap();
        assert_eq!(said["sub"], viewer.id.to_string());
        assert_eq!(said["program"], false);
        // What it answered is not given to the next one.
        assert_eq!(get(at, "/orders", &[]).await.status, 401);
        // Nobody says who they are where nobody asks.
        let open = get(at, "/health", &headers).await;
        assert_eq!((open.status, open.told("x-hostrix-email")), (200, None));

        // Whoever may not see the application is told so.
        let auth = bearer(Role::Guest);
        let (_, way) = doors(&auth, here, ask).await;
        let way = way["url"].as_str().unwrap();
        let enter = way.strip_prefix("http://Shop.example.com:8080").unwrap();
        let refused = get(at, enter, &[("cookie", &mine)]).await;
        assert_eq!(refused.status, 403);
        assert!(
            refused.body.contains("ask whoever manages it"),
            "{}",
            refused.body
        );
        // Unless it is open to every account.
        proxy.set_route(with(Some(People::SignedIn))).await.unwrap();
        assert_eq!(get(at, enter, &[("cookie", &mine)]).await.status, 303);
        proxy.set_route(with(Some(People::Members))).await.unwrap();

        // A program shows its key, which stays here.
        let made = hostrix_auth::Auth::new(stores.clone());
        let key = made.create_token(viewer.id, "cron", None).await.unwrap();
        let key = key.token.expose().clone();
        let program = format!("Bearer {key}");
        assert_eq!(
            doors(&program, here, ask).await.0,
            400,
            "a program has a key"
        );
        let program = get(at, "/orders", &[("x-hostrix-token", &key)]).await;
        assert_eq!(
            (program.status, program.told("x-hostrix-token")),
            (200, None)
        );
        assert_eq!(
            program.told("x-hostrix-user").unwrap(),
            viewer.id.to_string()
        );
        let wrong = get(at, "/orders", &[("x-hostrix-token", "hxt_x")]).await;
        assert_eq!(wrong.status, 401);

        // Closed for works, whoever it asked before: its people come in, and
        // it is not told who when it does not ask.
        let shut = Route {
            closed: Some("Back at <noon>.".into()),
            ..with(None)
        };
        proxy.set_route(shut).await.unwrap();
        for path in ["/", "/health", "/orders?page=2"] {
            let answer = get(at, path, &[]).await;
            assert_eq!(answer.status, 503, "{path}");
            assert_eq!(answer.body, "Back at <noon>.\n");
            assert_eq!(answer.headers["retry-after"], "600");
            assert_eq!(answer.headers["cache-control"], "no-store");
        }
        let french = [PAGE, ("accept-language", "fr-FR,fr;q=0.9")];
        let read = get(at, "/", &french).await;
        assert_eq!(read.status, 503);
        assert!(read.headers["content-type"].starts_with("text/html"));
        assert!(read.body.contains("Back at &lt;noon&gt;."), "{}", read.body);
        assert!(read.body.contains("Son équipe entre ici"));
        assert!(read.body.contains("href=\"/.hostrix/door\""));
        let someone = [PAGE, ("cookie", "hostrix_door=forged")];
        assert_eq!(get(at, "/", &someone).await.status, 503);
        let way = get(at, "/.hostrix/door", &[PAGE]).await;
        assert_eq!(way.status, 303);
        let to = &way.headers["location"];
        assert!(to.contains("open=http%3A%2F%2FShop.example.com%3A8080%2F&"));
        let theirs = [PAGE, ("cookie", door.as_str())];
        let inside = get(at, "/orders", &theirs).await;
        assert_eq!((inside.status, inside.told("x-hostrix-email")), (200, None));
        let home = get(at, "/.hostrix/door", &theirs).await;
        assert_eq!((home.status, &*home.headers["location"]), (303, "/"));
        let program = get(at, "/orders", &[("x-hostrix-token", &key)]).await;
        assert_eq!(program.status, 200);
        // Nothing said: HOSTRIX says it.
        proxy
            .doors(
                &["shop.example.com".to_owned()],
                Doors {
                    closed: Some(String::new()),
                    access: None,
                },
            )
            .await
            .unwrap();
        let read = get(at, "/", &french).await;
        assert!(read.body.contains("Ce site est fermé pour travaux."));
        // Open again.
        proxy.set_route(with(None)).await.unwrap();
        assert_eq!(get(at, "/", &[]).await.status, 200);
        let home = get(at, "/.hostrix/door", &[PAGE]).await;
        assert_eq!((home.status, &*home.headers["location"]), (303, "/"));
        proxy.set_route(with(Some(People::Members))).await.unwrap();

        // The session ended: the application is closed within seconds.
        stores.sessions().revoke_all(viewer.id, None).await.unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while get(at, "/orders", &[("cookie", &door)]).await.status == 200 {
            assert!(std::time::Instant::now() < until, "still in");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let out = get(at, "/orders", &[PAGE, ("cookie", &door)]).await;
        assert_eq!(out.status, 303, "to sign in again");
    }
}

#[tokio::test]
async fn the_keys_of_the_server_are_listed_and_replaced() {
    use hostrix_database::stores::NewApp;
    use hostrix_secrets::{Keyring, Vault};

    let (dir, mut state, roles) = state_with_every_role().await;
    let of = |role: Role| roles.iter().find(|(r, _)| *r == role).unwrap().1.clone();
    let secrets = dir.path().join("secrets");
    let vault = Vault::new(state.stores.clone(), Keyring::open(&secrets).unwrap());
    vault.settle().await.unwrap();
    std::fs::write(secrets.join("database.key"), "ab".repeat(32) + "\n").unwrap();
    let shop = state.stores.apps().create(NewApp::new("shop")).await;
    let shop = shop.unwrap().id;
    let value = hostrix_core::secret::Secret::new("v1".to_owned());
    vault.set(shop, "TOKEN", &value, None).await.unwrap();
    let clock = state.stores.clock().clone();
    let issuer = keys::issuer(&vault, "https://hostrix.example.com", clock);
    let issuer = Arc::new(issuer.await.unwrap());
    state.issuer = Some(Arc::clone(&issuer));
    state.secrets = Some(vault.clone());
    state.key_files = Some(secrets);
    let client = TestClient::new(app(state));

    let list = async || -> Value {
        let auth = of(Role::Security);
        let res = client.get("/v1/keys").header("authorization", &auth).await;
        assert_eq!(res.status(), 200);
        assert!(!res.text().contains(&"ab".repeat(32)));
        serde_json::from_str(&res.text()).unwrap()
    };
    let rotate = async |role: Role, key: &str| -> (u16, Value) {
        let res = client
            .post("/v1/keys/rotate")
            .header("authorization", &of(role))
            .json(&serde_json::json!({ "key": key }))
            .await;
        (
            res.status().into(),
            serde_json::from_str(&res.text()).unwrap(),
        )
    };
    let before = list().await;
    let seen = |keys: &Value| -> Vec<(String, String)> {
        let keys = keys.as_array().unwrap().iter();
        keys.map(|k| {
            (
                k["key"].as_str().unwrap().into(),
                k["state"].as_str().unwrap().into(),
            )
        })
        .collect()
    };
    let pair = |key: &str, state: &str| (key.to_owned(), state.to_owned());
    let rest = [pair("identities", "active"), pair("database", "active")];
    assert_eq!(
        seen(&before),
        [&[pair("secrets", "active")][..], &rest].concat()
    );
    // The secret, and the key of the identities.
    assert_eq!(before[0]["wraps"], 2);
    assert_eq!(before[2]["rotates"], false);

    // Whoever reads them does not replace them.
    assert_eq!(rotate(Role::Security, "secrets").await.0, 403);
    assert_eq!(rotate(Role::Owner, "database").await.0, 400);
    let (status, done) = rotate(Role::Owner, "secrets").await;
    assert_eq!((status, &done["wrapped"]), (200, &serde_json::json!(2)));
    assert_eq!(done["before"], before[0]["id"]);
    assert_eq!(vault.get(shop, "TOKEN").await.unwrap().expose(), "v1");
    let after = list().await;
    let first = [pair("secrets", "active"), pair("secrets", "retired")];
    assert_eq!(seen(&after), [&first[..], &rest].concat());
    assert_eq!(after[0]["id"], done["id"]);

    // Signed with another key at once, here and for who starts again.
    let signed = issuer.sign("shop", std::time::Duration::from_secs(60), Value::Null);
    let (status, done) = rotate(Role::Owner, "identities").await;
    assert_eq!((status, done["id"].as_str().unwrap()), (200, &*issuer.id()));
    assert!(issuer.read("shop", &signed).is_err());
    let clock = Arc::new(ManualClock::default());
    let again = keys::issuer(&vault, issuer.url(), clock).await.unwrap();
    assert_eq!(again.id(), issuer.id());

    let res = client
        .delete("/v1/keys/retired")
        .header("authorization", &of(Role::Owner))
        .await;
    let gone: Value = res.json();
    assert_eq!(gone["forgotten"], serde_json::json!([before[0]["id"]]));
    assert_eq!(seen(&list().await).len(), 3);
    assert_eq!(rotate(Role::Owner, "nodes").await.0, 503, "it has none");
}

#[tokio::test]
async fn the_authority_of_the_nodes_is_replaced_and_says_who_is_awaited() {
    let (dir, mut state, roles) = state_with_every_role().await;
    let owner = roles.iter().find(|(r, _)| *r == Role::Owner);
    let owner = owner.unwrap().1.clone();
    let stores = state.stores.clone();
    let registry = hostrix_nodes::Registry::open(
        &dir.path().join("cluster"),
        stores.clone(),
        stores.clock().clone(),
        state.events.clone(),
        std::time::Duration::from_secs(30),
    );
    let registry = registry.unwrap();
    state.nodes = Some(registry.clone());
    let client = TestClient::new(app(state));
    let list = async || -> Vec<Value> {
        let res = client.get("/v1/keys").header("authorization", &owner);
        let all: Vec<Value> = res.await.json();
        all.into_iter().filter(|k| k["key"] == "nodes").collect()
    };
    let rotate = async |body: Value| -> (u16, Value) {
        let post = client.post("/v1/keys/rotate");
        let res = post.header("authorization", &owner).json(&body).await;
        (res.status().into(), res.json())
    };
    let nodes = |leave: bool| serde_json::json!({ "key": "nodes", "leave": leave });
    registry.register("lyon", None).await.unwrap();
    let first = list().await;
    assert_eq!((first.len(), &first[0]["rotates"]), (1, &Value::Bool(true)));
    assert_eq!(rotate(nodes(true)).await.0, 409, "nothing to end");
    let secrets = serde_json::json!({ "key": "secrets", "leave": true });
    assert_eq!(rotate(secrets).await.0, 400);

    let (status, begun) = rotate(nodes(false)).await;
    assert_eq!(
        (status, &begun["awaited"]),
        (200, &serde_json::json!(["lyon"]))
    );
    let both = list().await;
    let states: Vec<_> = both.iter().map(|k| k["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["active", "next"]);
    assert_eq!(both[0]["id"], first[0]["id"]);
    assert_eq!(both[1]["id"], begun["id"]);
    assert_eq!(both[1]["awaited"], serde_json::json!(["lyon"]));
    assert_eq!(rotate(nodes(false)).await.0, 409, "one at a time");
    let (status, ended) = rotate(nodes(true)).await;
    assert_eq!((status, &ended["id"]), (200, &begun["id"]));
    let last = list().await;
    assert_eq!((last.len(), &last[0]["id"]), (1, &begun["id"]));
    let kept = stores.audit().list(&Default::default()).await.unwrap();
    let kept = kept.iter().filter(|e| e.action == "key.rotate").count();
    assert_eq!(kept, 2);
}

#[tokio::test]
async fn the_vulnerabilities_of_what_runs_are_known_told_once_and_accepted() {
    use hostrix_database::stores::NewApp;
    use hostrix_secrets::{Keyring, Vault};
    use hostrix_security::advisories::{Advisory, Found, Rating, Simulated};
    use hostrix_security::parts::{Ecosystem, Part, Parts};
    use hostrix_security::watch::{Watch, keep};

    let (dir, mut state, roles) = state_with_every_role().await;
    let of = |role: Role| roles.iter().find(|(r, _)| *r == role).unwrap().1.clone();
    let stores = state.stores.clone();
    let vault = Vault::new(
        stores.clone(),
        Keyring::open(&dir.path().join("secrets")).unwrap(),
    );
    vault.settle().await.unwrap();
    state.secrets = Some(vault);
    let events = hostrix_events::EventBus::new(16, 64);
    let known = Arc::new(Simulated::default());
    let watch = Watch::new(
        stores.clone(),
        Some(known.clone()),
        events.clone(),
        Rating::High,
    );
    state.watch = Some(watch.clone());
    let mut alerts = events.subscribe(hostrix_events::Filter::all().kind("alert"));

    let minimist = |version: &str| Part {
        from: Ecosystem::Npm,
        name: "minimist".into(),
        version: version.into(),
    };
    let learn = |id: &str, alias: &str, part: Part, rating: Rating| {
        known.learn(Found {
            part,
            advisory: Advisory {
                id: id.into(),
                aliases: vec![alias.into()],
                summary: "Prototype pollution".into(),
                rating,
                url: format!("https://osv.dev/{id}"),
            },
            fixed: Some("1.2.6".into()),
        });
    };
    let mut ids = Vec::new();
    for name in ["shop", "blog"] {
        ids.push(stores.apps().create(NewApp::new(name)).await.unwrap().id);
    }
    let run = async |app: AppId, commit: &str, version: Option<&str>| -> BuildId {
        let build = stores.builds().create(app, &commit.repeat(40)).await;
        let build = build.unwrap().id;
        stores.builds().start(build).await.unwrap();
        let artifact = Artifact {
            build,
            location: "shop:1".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Container,
            start_command: None,
        };
        let done = stores.builds().finish(build, Ok(&artifact)).await;
        done.unwrap();
        if let Some(version) = version {
            let parts = Parts {
                files: vec!["package-lock.json".into()],
                parts: [minimist(version)].into(),
                cut: false,
            };
            keep(&stores, app, build, &parts).await.unwrap();
        }
        let config = serde_json::json!({
            "schema": 1, "artifact": artifact, "mode": "container", "mode_decided_by": "server",
            "mode_reasons": [], "stack": "node", "framework": null, "port": null,
            "instances": 1, "health": null,
            "limits": {"cpu_millis": 100, "memory_mib": 64, "timeout_secs": null},
            "env": {}, "secrets": [], "volumes": [], "commit": "a".repeat(40), "branch": "main"
        });
        let production = stores.environments().production(app).await.unwrap().id;
        let release = stores.releases().create(production, build, &config).await;
        let release = release.unwrap().id;
        let environments = stores.environments();
        let now = environments.set_current_release(production, release);
        now.await.unwrap();
        build
    };
    let first = run(ids[0], "a", Some("1.2.5")).await;
    let client = TestClient::new(app(state));
    let call = async |method: &str, path: &str, role: Role, body: Value| -> (u16, Value) {
        let request = match method {
            "GET" => client.get(path),
            "POST" => client.post(path),
            "PUT" => client.put(path).json(&body),
            _ => client.delete(path),
        };
        let res = request.header("authorization", &of(role)).await;
        let json = serde_json::from_str(&res.text()).unwrap_or(Value::Null);
        (res.status().into(), json)
    };
    let next = async |alerts: &mut hostrix_events::Subscription| -> Option<String> {
        let wait = std::time::Duration::from_millis(50);
        let event = tokio::time::timeout(wait, alerts.next()).await.ok()??;
        match &event.kind {
            EventKind::Alert { message, .. } => Some(message.clone()),
            _ => None,
        }
    };
    let null = || Value::Null;
    const ONE: &str = "/v1/apps/shop/vulnerabilities";
    const LOOK: &str = "/v1/apps/shop/vulnerabilities/look";
    const WAIVER: &str = "/v1/apps/shop/vulnerabilities/waivers/CVE-1";

    // Read, not looked up.
    let (status, all) = call("GET", ONE, Role::Viewer, null()).await;
    assert_eq!((status, &all["source"]), (200, &"simulated".into()));
    assert_eq!(all["environments"][0]["parts"], 1);
    assert_eq!(all["environments"][0]["looked_at"], null());

    // Found: told once, whoever looks again.
    learn("GHSA-1", "CVE-1", minimist("1.2.5"), Rating::Critical);
    learn("GHSA-2", "CVE-2", minimist("1.2.5"), Rating::Low);
    assert_eq!(call("POST", LOOK, Role::Viewer, null()).await.0, 403);
    let (status, all) = call("POST", LOOK, Role::Developer, null()).await;
    assert_eq!(status, 200, "{all}");
    let found = &all["environments"][0]["vulnerabilities"];
    assert_eq!(found.as_array().unwrap().len(), 2);
    assert_eq!(found[0]["advisory"]["rating"], "critical");
    let told = next(&mut alerts).await.unwrap();
    assert!(told.starts_with("shop runs minimist 1.2.5"), "{told}");
    assert!(told.contains("fixed in 1.2.6"), "{told}");
    watch.look_everywhere().await.unwrap();
    assert_eq!(next(&mut alerts).await, None);

    // Another application with the same libraries is told of its own.
    run(ids[1], "b", Some("1.2.5")).await;
    watch.look_everywhere().await.unwrap();
    assert!(next(&mut alerts).await.unwrap().starts_with("blog runs"));
    // Another version with the same one is not news.
    learn("GHSA-1", "CVE-1", minimist("1.2.4"), Rating::Critical);
    run(ids[0], "c", Some("1.2.4")).await;
    watch.look(&[ids[0]]).await.unwrap();
    assert_eq!(next(&mut alerts).await, None);
    let (_, counts) = call("GET", "/v1/vulnerabilities", Role::Viewer, null()).await;
    let shop = |counts: &Value| {
        let mut all = counts.as_array().unwrap().iter();
        all.find(|app| app["name"] == "shop").unwrap().clone()
    };
    assert_eq!(
        shop(&counts)["counts"],
        serde_json::json!({ "critical": 1 })
    );

    // Accepted, by another of its names: neither counted nor told.
    let wanted = serde_json::json!({ "reason": "never reached", "days": 30 });
    let refused = call("PUT", WAIVER, Role::Viewer, wanted.clone()).await;
    assert_eq!(refused.0, 403);
    for wrong in [
        serde_json::json!({ "reason": " ", "days": 30 }),
        serde_json::json!({ "reason": "x", "days": 0 }),
        serde_json::json!({ "reason": "x", "days": 366 }),
    ] {
        assert_eq!(call("PUT", WAIVER, Role::Admin, wrong).await.0, 400);
    }
    assert_eq!(call("PUT", WAIVER, Role::Admin, wanted).await.0, 200);
    let (_, all) = call("GET", ONE, Role::Viewer, null()).await;
    let one = &all["environments"][0]["vulnerabilities"][0];
    assert_eq!(one["waived"]["reason"], "never reached");
    let (_, counts) = call("GET", "/v1/vulnerabilities", Role::Viewer, null()).await;
    assert_eq!(shop(&counts)["counts"], serde_json::json!({}));
    assert_eq!(shop(&counts)["waived"], 1);
    watch.look_everywhere().await.unwrap();
    assert_eq!(next(&mut alerts).await, None);
    // No longer: told again.
    assert_eq!(call("DELETE", WAIVER, Role::Admin, null()).await.0, 200);
    assert_eq!(call("DELETE", WAIVER, Role::Admin, null()).await.0, 404);
    watch.look_everywhere().await.unwrap();
    assert!(next(&mut alerts).await.is_some());

    // Nobody answers: said, and what was known stays.
    known.answers(false);
    assert_eq!(call("POST", LOOK, Role::Developer, null()).await.0, 503);
    let (_, all) = call("GET", ONE, Role::Viewer, null()).await;
    let left = &all["environments"][0]["vulnerabilities"];
    assert_eq!(left.as_array().unwrap().len(), 1);

    // What a build is made of, and what made it.
    let path = |build: &str, what: &str| format!("/v1/apps/shop/builds/{build}/{what}");
    let (status, sbom) = call("GET", &path("current", "sbom"), Role::Viewer, null()).await;
    assert_eq!((status, &sbom["bomFormat"]), (200, &"CycloneDX".into()));
    assert_eq!(sbom["components"][0]["purl"], "pkg:npm/minimist@1.2.4");
    let old = path(&first.to_string(), "sbom");
    let (_, sbom) = call("GET", &old, Role::Viewer, null()).await;
    assert_eq!(sbom["components"][0]["version"], "1.2.5");
    let of_another = old.replace("shop", "blog");
    assert_eq!(call("GET", &of_another, Role::Viewer, null()).await.0, 404);
    let signed = path("current", "provenance");
    let (status, envelope) = call("GET", &signed, Role::Viewer, null()).await;
    assert_eq!(status, 200, "{envelope}");
    let (_, key) = call("GET", "/v1/provenance-key", Role::Viewer, null()).await;
    assert_eq!(envelope["signatures"][0]["keyid"], key["id"]);
    let pem = key["pem"].as_str().unwrap();
    let statement = hostrix_security::bill::verify(&envelope, pem).unwrap();
    assert_eq!(statement["subject"][0]["digest"]["sha256"], "0".repeat(64));

    // Built before the libraries were read.
    run(ids[0], "d", None).await;
    let (_, all) = call("GET", ONE, Role::Viewer, null()).await;
    assert_eq!(all["environments"][0]["parts"], null());
    let unread = path("current", "sbom");
    assert_eq!(call("GET", &unread, Role::Viewer, null()).await.0, 404);

    // With the application goes all that was kept of it; the lists of no
    // build at the next look.
    let store = stores.security();
    assert!(store.of_build(first).await.unwrap().is_some());
    stores.apps().delete(ids[0]).await.unwrap();
    assert!(store.of_build(first).await.unwrap().is_none());
    assert_eq!(store.told(ids[0]).await.unwrap(), None);
    assert_eq!(store.tidy().await.unwrap(), 1, "blog keeps the other");
    let actions = stores.audit().list(&Default::default()).await.unwrap();
    for action in ["look", "waive", "unwaive"] {
        let action = format!("app.vulnerabilities.{action}");
        assert!(actions.iter().any(|e| e.action == action), "{action}");
    }
}

#[tokio::test]
async fn the_audit_log_goes_on_signed_with_those_of_the_regions() {
    use hostrix_database::audit::{Actor, AuditEntry, NewEntry};
    use hostrix_security::bill::{Signer, signed};
    use hostrix_security::forward::{Forwarder, Part, Simulated};

    let (_dir, mut state, roles) = state_with_every_role().await;
    let of = |role: Role| roles.iter().find(|(r, _)| *r == role).unwrap().1.clone();
    let stores = state.stores.clone();
    let note = async |stores: &Stores, action: &str| {
        let entry = NewEntry::new(Actor::System("test".into()), action);
        stores.audit().record(entry).await.unwrap()
    };
    // The log of a region, from a server of its own.
    let (_other, region, _) = state_with_every_role().await;
    note(&region.stores, "app.there").await;
    let there = region.stores.audit().after(0, 500).await.unwrap();
    let collected = stores.collected();
    collected.take("paris", there.clone(), false).await.unwrap();
    assert_eq!(
        collected
            .take("paris", there.clone(), false)
            .await
            .unwrap()
            .seq,
        there.last().unwrap().seq,
        "said twice, kept once"
    );
    let mut wrong = note(&region.stores, "app.next").await;
    wrong.action = "app.other".into();
    let refused = collected.take("paris", vec![wrong], false).await;
    assert!(refused.unwrap_err().to_string().contains("was changed"));
    let gap = note(&region.stores, "app.gap").await;
    assert!(collected.take("paris", vec![gap], false).await.is_err());

    let events = hostrix_events::EventBus::new(16, 64);
    let mut alerts = events.subscribe(hostrix_events::Filter::all().kind("alert"));
    let place = Arc::new(Simulated::default());
    let signer = Signer::new(&[7; 32]).unwrap();
    let forwarder = Forwarder::new(
        stores.clone(),
        place.clone(),
        signer,
        events.clone(),
        "here",
    );
    let forwarder = Arc::new(forwarder);
    state.forwarder = Some(Arc::clone(&forwarder));
    let (_, pem) = forwarder.key();
    let lines = |parts: &[Part]| -> Vec<Value> {
        let mut out = Vec::new();
        for part in parts {
            assert!(signed(part.body.as_bytes(), &part.signature, &pem));
            assert!(!signed(b"other", &part.signature, &pem));
            out.extend(part.body.lines().map(|l| serde_json::from_str(l).unwrap()));
        }
        out
    };
    // Down: nothing is lost, and it is said how it goes.
    place.answers(false);
    note(&stores, "app.here").await;
    assert!(forwarder.attempt().await.is_err());
    let going = forwarder.going().await.unwrap();
    assert_eq!(going.upto, 0);
    assert!(going.waiting > 0 && going.failing.is_some());
    place.answers(true);
    assert!(!forwarder.attempt().await.unwrap());
    let sent = lines(&place.received());
    let own: Vec<&Value> = sent.iter().filter(|l| l["source"] == "here").collect();
    let head = stores.audit().head().await.unwrap();
    assert_eq!(own.len() as i64, head.seq);
    for (n, line) in own.iter().enumerate() {
        assert_eq!(line["seq"], n as i64 + 1);
        let entry: AuditEntry = serde_json::from_value((*line).clone()).unwrap();
        assert_eq!(entry.hash, entry.expected_hash(), "checked there too");
    }
    let theirs = sent.iter().filter(|l| l["source"] == "paris");
    assert_eq!(theirs.count(), there.len());
    // Nothing new: nothing sent. Something: it alone.
    assert!(!forwarder.attempt().await.unwrap());
    assert!(place.received().is_empty());
    note(&stores, "app.later").await;
    forwarder.attempt().await.unwrap();
    let sent = lines(&place.received());
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["action"], "app.later");

    // The log here is no longer the one sent: told, and sent again.
    let mut cursor = collected.cursor("forward:own").await.unwrap();
    cursor.hash = "f".repeat(64);
    collected.move_cursor(cursor).await.unwrap();
    forwarder.attempt().await.unwrap();
    assert_eq!(lines(&place.received())[0]["seq"], 1);
    let alert = alerts.next().await.unwrap();
    assert!(
        matches!(&alert.kind, EventKind::Alert { message, .. } if message.contains("rewritten")),
        "{alert:?}"
    );

    let client = TestClient::new(app(state));
    let get = async |path: &str, role: Role| -> (u16, Value) {
        let res = client.get(path).header("authorization", &of(role)).await;
        let json = serde_json::from_str(&res.text()).unwrap_or(Value::Null);
        (res.status().into(), json)
    };
    let (status, all) = get("/v1/audit/collection", Role::Security).await;
    assert_eq!(status, 200);
    assert_eq!(all["forward"]["waiting"], 0);
    assert_eq!(all["key"]["pem"], pem);
    assert_eq!(all["regions"][0]["cluster"], "paris");
    for path in ["/v1/audit/collection", "/v1/audit/regions"] {
        assert_eq!(get(path, Role::Viewer).await.0, 403);
    }
    let there = "/v1/audit/regions?cluster=paris&action=app.";
    let (_, list) = get(there, Role::Security).await;
    assert_eq!(list[0]["entry"]["action"], "app.there");
    let nowhere = "/v1/audit/regions?cluster=lyon";
    assert_eq!(get(nowhere, Role::Security).await.1, serde_json::json!([]));
}

#[tokio::test]
async fn what_the_installation_asks_of_itself_is_checked_told_and_refuses_a_build() {
    use hostrix_database::stores::NewApp;
    use hostrix_security::advisories::{Advisory, Found, Rating, Simulated};
    use hostrix_security::compliance::{Compliance, Policy, Standing};
    use hostrix_security::parts::{Ecosystem, Part, Parts};
    use hostrix_security::watch::{Watch, keep};

    let (_dir, mut state, roles) = state_with_every_role().await;
    let of = |role: Role| roles.iter().find(|(r, _)| *r == role).unwrap().1.clone();
    let stores = state.stores.clone();
    let events = hostrix_events::EventBus::new(16, 64);
    let mut alerts = events.subscribe(hostrix_events::Filter::all().kind("alert"));
    let known = Arc::new(Simulated::default());
    let watch = Watch::new(
        stores.clone(),
        Some(known.clone()),
        events.clone(),
        Rating::Critical,
    );
    let policy = Policy {
        second_factor: vec![Role::Owner],
        token_days: Some(1),
        backup_hours: Some(24),
        vulnerabilities: Some(Rating::High),
        fix_days: 0,
        block: true,
        audit_forwarded: true,
    };
    let of_policy = |policy: Policy, forwarded: bool| {
        Compliance::new(
            stores.clone(),
            policy,
            watch.clone(),
            forwarded,
            events.clone(),
        )
    };
    let compliance = of_policy(policy.clone(), false);
    let rule = |rules: &[hostrix_security::compliance::Rule], name: &str| {
        rules.iter().find(|r| r.rule == name).unwrap().clone()
    };
    // Nothing asked, nothing said.
    let quiet = of_policy(Policy::default(), false);
    assert!(quiet.look().await.unwrap().is_empty());

    let rules = compliance.check().await.unwrap();
    assert_eq!(rules.len(), 5);
    let factor = rule(&rules, "second_factor");
    assert_eq!(factor.state, Standing::Failing, "{factor:?}");
    assert_eq!(factor.findings.len(), 1, "the owner alone");
    assert_eq!(rule(&rules, "backups").state, Standing::Ok, "nothing runs");
    assert_eq!(rule(&rules, "audit").state, Standing::Failing);
    assert_eq!(rule(&rules, "tokens").state, Standing::Ok, "of today");
    // At a provider: not known.
    let owner = stores.users().list().await.unwrap();
    let owner = owner.into_iter().find(|u| u.role == Role::Owner).unwrap();
    let there = stores.identities();
    there
        .link(owner.id, "https://id.example.com", "ada")
        .await
        .unwrap();
    let rules = compliance.check().await.unwrap();
    assert_eq!(rule(&rules, "second_factor").state, Standing::Unknown);

    // Told and written once, then again when it changes.
    compliance.look().await.unwrap();
    let told = alerts.next().await.unwrap();
    assert!(
        matches!(&told.kind, EventKind::Alert { message, .. } if message.contains("audit log")),
        "{told:?}"
    );
    let count = async |action: &str| {
        let query = hostrix_database::audit::AuditQuery {
            action: Some(action.into()),
            ..Default::default()
        };
        stores.audit().list(&query).await.unwrap().len()
    };
    let written = count("compliance.").await;
    assert_eq!(written, 5);
    let rules = compliance.look().await.unwrap();
    assert!(rules.iter().all(|r| r.since.is_some()));
    assert_eq!(count("compliance.").await, written);
    of_policy(policy.clone(), true).look().await.unwrap();
    assert_eq!(count("compliance.ok").await, 4);
    let told = alerts.next().await.unwrap();
    assert!(
        matches!(&told.kind, EventKind::Alert { message, .. } if message.starts_with("followed again")),
        "{told:?}"
    );

    // A build that would bring a vulnerability is not made.
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let part = Part {
        from: Ecosystem::Npm,
        name: "minimist".into(),
        version: "1.2.5".into(),
    };
    known.learn(Found {
        part: part.clone(),
        advisory: Advisory {
            id: "GHSA-1".into(),
            aliases: vec!["CVE-1".into()],
            summary: "Prototype pollution".into(),
            rating: Rating::High,
            url: "https://osv.dev/GHSA-1".into(),
        },
        fixed: Some("1.2.6".into()),
    });
    let parts = Parts {
        files: vec!["package-lock.json".into()],
        parts: [part].into(),
        cut: false,
    };
    let refused = compliance.may_build(shop, &parts).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);
    assert!(refused.to_string().contains("fixed in 1.2.6"), "{refused}");
    let free = of_policy(
        Policy {
            block: false,
            ..policy.clone()
        },
        true,
    );
    assert_eq!(free.may_build(shop, &parts).await.unwrap(), None);
    // Nobody answers: it is made, and it is said.
    known.answers(false);
    assert!(compliance.may_build(shop, &parts).await.unwrap().is_some());
    known.answers(true);
    // It runs: in its time another fix may go, past it no longer.
    let build = stores
        .builds()
        .create(shop, &"a".repeat(40))
        .await
        .unwrap()
        .id;
    stores.builds().start(build).await.unwrap();
    let artifact = Artifact {
        build,
        location: "shop:1".into(),
        sha256: "0".repeat(64),
        mode: ExecutionMode::Container,
        start_command: None,
    };
    let done = stores.builds().finish(build, Ok(&artifact)).await;
    done.unwrap();
    keep(&stores, shop, build, &parts).await.unwrap();
    let production = stores.environments().production(shop).await.unwrap().id;
    let nothing = serde_json::json!({});
    let release = stores.releases().create(production, build, &nothing).await;
    let environments = stores.environments();
    let now = environments.set_current_release(production, release.unwrap().id);
    now.await.unwrap();
    let rules = compliance.check().await.unwrap();
    let unseen = rule(&rules, "vulnerabilities");
    assert_eq!(unseen.state, Standing::Unknown, "not looked up yet");
    watch.look(&[shop]).await.unwrap();
    let patient = of_policy(
        Policy {
            fix_days: 30,
            ..policy
        },
        true,
    );
    assert_eq!(patient.may_build(shop, &parts).await.unwrap(), None);
    let rules = patient.check().await.unwrap();
    assert_eq!(rule(&rules, "vulnerabilities").state, Standing::Ok);
    assert!(compliance.may_build(shop, &parts).await.is_err());
    let rules = compliance.check().await.unwrap();
    let found = rule(&rules, "vulnerabilities");
    assert_eq!(found.state, Standing::Failing);
    assert_eq!(found.findings[0].subject, "shop (production)");
    // Accepted, it may.
    watch
        .waive(shop, "CVE-1", "never reached", 7, None)
        .await
        .unwrap();
    assert_eq!(compliance.may_build(shop, &parts).await.unwrap(), None);

    // By the API: whoever sees the audit log.
    state.compliance = Some(Arc::new(compliance));
    let client = TestClient::new(app(state));
    let get = async |role: Role| {
        let request = client.get("/v1/compliance");
        request.header("authorization", &of(role)).await
    };
    assert_eq!(get(Role::Developer).await.status(), 403);
    let rules: Value = get(Role::Security).await.json();
    assert_eq!(rules.as_array().unwrap().len(), 5);
    let look = client.post("/v1/compliance/look");
    let look = look.header("authorization", &of(Role::Security)).await;
    assert_eq!(look.status(), 200);
    assert_eq!(count("compliance.look").await, 1);
}

#[tokio::test]
async fn what_is_unusual_is_listed_and_said_to_be_expected() {
    use hostrix_database::audit::{Actor, NewEntry};
    use hostrix_security::anomalies::Anomalies;

    let (_dir, state, roles) = state_with_every_role().await;
    let of = |role: Role| roles.iter().find(|(r, _)| *r == role).unwrap().1.clone();
    let stores = state.stores.clone();
    let anomalies = Anomalies::new(stores.clone(), hostrix_events::EventBus::new(16, 64));
    anomalies.look().await.unwrap();
    for who in ["a", "b", "c", "d", "e"] {
        let entry = NewEntry::new(Actor::System("auth".into()), "user.sign_in_failed");
        let entry = entry.target(who).ip("203.0.113.4");
        stores.audit().record(entry).await.unwrap();
    }
    assert_eq!(anomalies.look().await.unwrap().len(), 1);

    let client = TestClient::new(app(state));
    let list = async |role: Role, query: &str| {
        let request = client.get(&format!("/v1/anomalies{query}"));
        request.header("authorization", &of(role)).await
    };
    assert_eq!(list(Role::Developer, "").await.status(), 403);
    let seen: Value = list(Role::Security, "?open=true").await.json();
    assert_eq!(seen[0]["kind"], "guessing");
    assert_eq!(seen[0]["entries"].as_array().unwrap().len(), 5);
    let id = seen[0]["id"].as_i64().unwrap();
    let answer = async |role: Role, path: String| {
        let request = client.put(&path).header("authorization", &of(role));
        request.json(&serde_json::json!({ "expected": true })).await
    };
    let path = format!("/v1/anomalies/{id}");
    assert_eq!(answer(Role::Developer, path.clone()).await.status(), 403);
    let given = answer(Role::Owner, path).await;
    assert_eq!(given.status(), 200);
    assert_eq!(given.json::<Value>()["state"], "expected");
    for unknown in ["/v1/anomalies/99", "/v1/anomalies/x"] {
        let given = answer(Role::Owner, unknown.to_owned()).await;
        assert_eq!(given.status(), 404, "{unknown}");
    }
    let open: Value = list(Role::Security, "?open=true").await.json();
    assert_eq!(open, serde_json::json!([]));
    let all: Value = list(Role::Security, "").await.json();
    assert_eq!(all.as_array().unwrap().len(), 1);
    let log = stores.audit().list(&Default::default()).await.unwrap();
    assert_eq!(log[0].action, "anomaly.answer");
}

#[tokio::test]
async fn a_security_incident_is_contained_by_who_may_and_closed() {
    use serde_json::json;

    let (_dir, state, roles) = state_with_every_role().await;
    let of = |role: Role| roles.iter().find(|(r, _)| *r == role).unwrap().1.clone();
    let stores = state.stores.clone();
    let users = stores.users().list().await.unwrap();
    let who = |role: Role| users.iter().find(|u| u.role == role).unwrap().clone();
    let client = TestClient::new(app(state));
    const ALL: &str = "/v1/security-incidents";
    let post = async |role: Role, path: &str, body: Value| {
        let request = client.post(path).header("authorization", &of(role));
        request.json(&body).await
    };
    let about = |role: Role| json!({ "title": "a laptop was lost", "account": who(role).email });
    let refused = post(Role::Developer, ALL, about(Role::Admin)).await;
    assert_eq!(refused.status(), 403);
    let unknown = json!({ "title": "x", "account": "nobody@example.com" });
    assert_eq!(post(Role::Security, ALL, unknown).await.status(), 404);
    let made = post(Role::Security, ALL, about(Role::Developer)).await;
    assert_eq!(made.status(), 201);
    let made: Value = made.json();
    let measures = made["measures"].as_array().unwrap().clone();
    let measure = |name: &str| {
        let found = measures.iter().find(|m| m["measure"] == name);
        found.unwrap()["id"].as_i64().unwrap()
    };
    let path = |id: i64| format!("{ALL}/{}/measures/{id}", made["id"]);
    // Among what waits, for who may answer.
    let waiting = async |role: Role| -> Value {
        let request = client.get("/v1/approvals");
        request.header("authorization", &of(role)).await.json()
    };
    assert_eq!(waiting(Role::Developer).await, json!([]));
    let wanted = path(measure("lock_account"));
    let asked = waiting(Role::Security).await;
    let mut found = asked.as_array().unwrap().iter();
    let one = found.find(|one| one["answer"] == wanted.as_str()).unwrap();
    assert_eq!(
        (&one["kind"], &one["risk"]),
        (&json!("measure"), &json!("interrupts"))
    );
    let approve = json!({ "decision": "approve" });
    let lock = path(measure("lock_account"));
    let done = post(Role::Security, &lock, approve.clone()).await;
    assert_eq!(done.status(), 200);
    let of_developer = stores.users().get(who(Role::Developer).id).await;
    assert!(of_developer.unwrap().disabled);
    // Twice: a conflict, not a second time.
    let twice = post(Role::Security, &lock, approve.clone()).await;
    assert_eq!(twice.status(), 409);
    // Giving it back takes who manages the users.
    let undo = json!({ "decision": "undo" });
    let refused = post(Role::Security, &lock, undo.clone()).await;
    assert_eq!(refused.status(), 403);
    assert_eq!(post(Role::Admin, &lock, undo).await.status(), 200);
    // An owner is contained by an owner alone.
    let owner = post(Role::Security, ALL, about(Role::Owner)).await;
    let owner: Value = owner.json();
    if let Some(one) = owner["measures"].as_array().unwrap().first() {
        let path = format!("{ALL}/{}/measures/{}", owner["id"], one["id"]);
        assert!(!waiting(Role::Admin).await.to_string().contains(&path));
        assert!(waiting(Role::Owner).await.to_string().contains(&path));
        assert_eq!(post(Role::Admin, &path, approve).await.status(), 403);
    }

    let over = format!("{ALL}/{}/close", made["id"]);
    let cause = json!({ "cause": "found again" });
    let closed = post(Role::Security, &over, cause.clone()).await;
    assert_eq!(closed.json::<Value>()["state"], "closed");
    assert_eq!(post(Role::Security, &over, cause).await.status(), 409);
    let get = async |path: &str| {
        let request = client.get(path);
        request.header("authorization", &of(Role::Security)).await
    };
    let open: Value = get(&format!("{ALL}?open=true")).await.json();
    assert_eq!(open.as_array().unwrap().len(), 1);
    let one: Value = get(&format!("{ALL}/{}", made["id"])).await.json();
    assert_eq!(one["cause"], "found again");
    assert_eq!(get(&format!("{ALL}/99")).await.status(), 404);
    let log = stores.audit().list(&Default::default()).await.unwrap();
    let written = |action: &str| log.iter().filter(|e| e.action == action).count();
    assert_eq!(written("security_incident.open"), 2);
    assert_eq!(written("security_incident.answer"), 2);
    assert_eq!(written("security_incident.close"), 1);
}

#[tokio::test]
async fn the_keys_of_an_application_are_made_once_and_never_shown() {
    use hostrix_database::stores::NewApp;
    use hostrix_manifest::proposal::{Area, Proposal, Proposed};

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let mut state = ApiState::new(stores.clone());
    let keyring = hostrix_secrets::Keyring::open(&dir.path().join("secrets")).unwrap();
    let vault = hostrix_secrets::Vault::new(stores.clone(), keyring);
    state.secrets = Some(vault.clone());
    let (_, developer) = signed_as(&state, "dev@example.com", Role::Developer).await;
    let (_, viewer) = signed_as(&state, "viv@example.com", Role::Viewer).await;
    let client = TestClient::new(app(state));
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let make = |auth: &str| {
        let asked = client.post("/v1/apps/shop/needs/keys");
        let asked = asked.header("authorization", auth);
        async move {
            let res = asked.await;
            (res.status().as_u16(), res.json::<Value>())
        }
    };
    assert_eq!(make(&viewer).await.0, 403);
    let (status, none) = make(&developer).await;
    assert_eq!((status, &none["made"]), (200, &serde_json::json!([])));

    let item = |name: &str, own| Proposed {
        key: format!("env.{name}"),
        area: Area::Secret,
        value: String::new(),
        required: true,
        reason: "read in .env.example".into(),
        own,
        choices: Vec::new(),
    };
    let proposal = Proposal {
        items: vec![
            item("APP_KEY", true),
            item("JWT_SECRET", true),
            item("SESSION_SECRET", true),
            item("STRIPE_SECRET_KEY", false),
        ],
        apart: false,
    };
    let body = serde_json::to_string(&proposal).unwrap();
    let commit = "a".repeat(40);
    stores.needs().propose(shop, &commit, &body).await.unwrap();
    let mine = Secret::new("of-my-own-0001".to_owned());
    vault
        .set(shop, "SESSION_SECRET", &mine, None)
        .await
        .unwrap();

    let doc: Value = client.get(openapi::PATH).await.json();
    let (status, made) = make(&developer).await;
    documented::conforms(&doc, "POST", "/v1/apps/:id/needs/keys", status, &made);
    assert_eq!(
        made,
        serde_json::json!({ "made": ["APP_KEY", "JWT_SECRET"] })
    );
    let (_, again) = make(&developer).await;
    assert_eq!(again["made"], serde_json::json!([]));
    // One is not that of another, the one there is kept, and the key of the
    // payments is asked for still.
    let held = vault.list(shop).await.unwrap();
    let held: Vec<(&str, i64)> = held.iter().map(|s| (s.name.as_str(), s.version)).collect();
    assert_eq!(
        held,
        [("APP_KEY", 1), ("JWT_SECRET", 1), ("SESSION_SECRET", 1)]
    );
    let decided = stores.needs().decisions(shop).await.unwrap();
    assert_eq!(decided.len(), 3, "{decided:?}");
}
