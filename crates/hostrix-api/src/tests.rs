use std::sync::Arc;
use std::time::Duration;

use hostrix_core::clock::ManualClock;
use hostrix_database::{Database, DatabaseOptions, migrations};
use paquets::test::TestClient;
use serde_json::Value;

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
