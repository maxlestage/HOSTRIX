use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hostrix_core::clock::ManualClock;
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::pkcs8::{EncodePrivateKey, LineEnding};
use rsa::sha2::Sha256;
use rsa::signature::Verifier;

use serde_json::json;

use super::*;

use crate::testing::{FakeGitHub, answer, app, issuing, private_key};

#[test]
fn the_jwt_is_signed_by_the_key_and_short_lived() {
    let clock = ManualClock::default();
    let key = AppKey::from_key(private_key().clone());
    let jwt = key.jwt("42", clock.now());
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    assert_eq!(header, json!({ "alg": "RS256", "typ": "JWT" }));
    let claims: Claims =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    let now = clock.now().timestamp();
    assert_eq!(
        claims,
        Claims {
            iat: now - 60,
            exp: now + 540,
            iss: "42".into()
        }
    );
    assert!(
        claims.exp - claims.iat <= 600,
        "GitHub refuses more than ten minutes"
    );

    let verifier = VerifyingKey::<Sha256>::new(private_key().to_public_key());
    let signature =
        Signature::try_from(URL_SAFE_NO_PAD.decode(parts[2]).unwrap().as_slice()).unwrap();
    let signed = format!("{}.{}", parts[0], parts[1]);
    assert!(verifier.verify(signed.as_bytes(), &signature).is_ok());
    assert!(verifier.verify(b"something else", &signature).is_err());
}

#[test]
fn the_key_is_read_from_both_pem_forms_and_never_shown() {
    let pkcs1 = private_key().to_pkcs1_pem(LineEnding::LF).unwrap();
    let pkcs8 = private_key().to_pkcs8_pem(LineEnding::LF).unwrap();
    let now = ManualClock::default().now();
    let a = AppKey::from_pem(&pkcs1).unwrap();
    let b = AppKey::from_pem(&pkcs8).unwrap();
    // RS256 is deterministic: the same key signs the same JWT.
    assert_eq!(a.jwt("1", now), b.jwt("1", now));
    assert_eq!(format!("{a:?}"), "AppKey(***)");

    let dir = tempfile_dir();
    let path = dir.join("github.pem");
    std::fs::write(&path, pkcs1.as_bytes()).unwrap();
    assert_eq!(
        AppKey::from_file(&path).unwrap().jwt("1", now),
        a.jwt("1", now)
    );

    for bad in [
        "",
        "hello",
        "-----BEGIN RSA PRIVATE KEY-----\nnope\n-----END RSA PRIVATE KEY-----",
    ] {
        let err = AppKey::from_pem(bad).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config, "{bad}");
    }
    let err = AppKey::from_file(&dir.join("missing.pem")).unwrap_err();
    assert!(err.to_string().contains("missing.pem"), "{err}");
}

fn tempfile_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("hostrix-github-{}", EventId::new()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn installation_tokens_are_kept_until_shortly_before_they_expire() {
    let clock = ManualClock::default();
    let github = issuing(clock.clone());
    let app = app(Arc::clone(&github), &clock);

    let first = app.installation_token(7).await.unwrap();
    assert_eq!(first.token.expose(), "ghs_0");
    assert!(!format!("{first:?}").contains("ghs_"));
    let again = app.installation_token(7).await.unwrap();
    assert_eq!(again.token.expose(), "ghs_0");
    assert_eq!(github.token_requests(), 1);
    // The token was asked for with a JWT of the App.
    let call = &github.calls()[0];
    assert_eq!(
        (call.method, call.path.as_str()),
        (Method::Post, "/app/installations/7/access_tokens")
    );
    assert_eq!(call.bearer.expose().split('.').count(), 3);

    // Another installation has its own token.
    assert_eq!(
        app.installation_token(8).await.unwrap().token.expose(),
        "ghs_1"
    );
    assert_eq!(app.kept_tokens(), 2);

    // 54 minutes later, still kept; 56 minutes later, renewed.
    clock.advance(Duration::from_secs(54 * 60));
    assert_eq!(
        app.installation_token(7).await.unwrap().token.expose(),
        "ghs_0"
    );
    clock.advance(Duration::from_secs(2 * 60));
    assert_eq!(
        app.installation_token(7).await.unwrap().token.expose(),
        "ghs_2"
    );

    app.forget(7);
    assert_eq!(
        app.installation_token(7).await.unwrap().token.expose(),
        "ghs_3"
    );
}

#[tokio::test]
async fn tasks_asking_at_once_share_one_request() {
    let clock = ManualClock::default();
    let github = issuing(clock.clone());
    let app = app(Arc::clone(&github), &clock);
    let mut tasks = Vec::new();
    for _ in 0..10 {
        let app = app.clone();
        tasks.push(tokio::spawn(async move { app.installation_token(7).await }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap().token.expose(), "ghs_0");
    }
    assert_eq!(github.token_requests(), 1);
}

#[tokio::test]
async fn the_answers_of_github_become_hostrix_errors() {
    let clock = ManualClock::default();
    type Case = (
        u16,
        Vec<(&'static str, &'static str)>,
        &'static str,
        ErrorKind,
    );
    let cases: Vec<Case> = vec![
        (
            401,
            vec![],
            "A JSON web token could not be decoded",
            ErrorKind::Unauthenticated,
        ),
        (404, vec![], "Not Found", ErrorKind::NotFound),
        (
            403,
            vec![("x-ratelimit-remaining", "0")],
            "API rate limit exceeded",
            ErrorKind::LimitExceeded,
        ),
        (
            429,
            vec![("retry-after", "30")],
            "slow down",
            ErrorKind::LimitExceeded,
        ),
        (
            403,
            vec![],
            "Resource not accessible by integration",
            ErrorKind::PermissionDenied,
        ),
        (422, vec![], "Validation Failed", ErrorKind::InvalidInput),
        (502, vec![], "Bad Gateway", ErrorKind::Unavailable),
    ];
    for (status, headers, message, kind) in cases {
        let headers: std::collections::BTreeMap<String, String> = headers
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let github = FakeGitHub::new(move |_, _| {
            Ok(ApiResponse {
                status,
                headers: headers.clone(),
                body: json!({ "message": message }),
            })
        });
        let err = app(github, &clock).installation_token(7).await.unwrap_err();
        assert_eq!(err.kind(), kind, "{status}: {err}");
        if kind != ErrorKind::NotFound {
            assert!(err.to_string().contains(message), "{err}");
        }
    }
    let unreachable =
        FakeGitHub::new(|_, _| Err(HostrixError::Unavailable("connection refused".into())));
    let err = app(unreachable, &clock)
        .installation_token(7)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unavailable);
    let garbled = FakeGitHub::new(|_, _| answer(201, json!({ "token": 3 })));
    let err = app(garbled, &clock)
        .installation_token(7)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("unknown form"), "{err}");
}

#[tokio::test]
async fn a_token_github_no_longer_accepts_is_replaced_once() {
    let clock = ManualClock::default();
    // The first token is refused by the API, the next ones work.
    let issued = issuing(clock.clone());
    let github = FakeGitHub::new(move |req, n| {
        if !req.path.ends_with("/access_tokens") && req.bearer.expose() == "ghs_0" {
            return answer(401, json!({ "message": "Bad credentials" }));
        }
        issued.answer_to(req, n)
    });
    let app = app(Arc::clone(&github), &clock);
    let res = app
        .request(7, Method::Get, "/repos/max/shop", None)
        .await
        .unwrap();
    assert_eq!(res.status, 200);
    assert_eq!(res.body["ok"], "ghs_2");
    assert_eq!(github.token_requests(), 2);

    // A GitHub that refuses every token: one retry, then the 401 is the answer.
    let refusing = issuing(clock.clone());
    let github = FakeGitHub::new(move |req, n| {
        if req.path.ends_with("/access_tokens") {
            return refusing.answer_to(req, n);
        }
        answer(401, json!({ "message": "Bad credentials" }))
    });
    let app = self::app(Arc::clone(&github), &clock);
    let res = app
        .request(7, Method::Get, "/repos/max/shop", None)
        .await
        .unwrap();
    assert_eq!(res.status, 401);
    assert_eq!(github.calls().len(), 4);
}

#[tokio::test]
async fn the_app_and_all_its_installations_are_listed() {
    let clock = ManualClock::default();
    let github = FakeGitHub::new(|req, _| {
        if req.path == "/app" {
            return answer(
                200,
                json!({ "id": 42, "slug": "hostrix-max", "name": "HOSTRIX Max", "owner": {} }),
            );
        }
        let page: usize = req.path.rsplit("page=").next().unwrap().parse().unwrap();
        let count = if page == 1 { 100 } else { 1 };
        let list: Vec<Value> = (0..count)
            .map(|i| {
                json!({
                    "id": page * 1000 + i,
                    "account": { "login": format!("org{i}"), "type": "Organization" },
                    "repository_selection": "selected",
                    "suspended_at": null
                })
            })
            .collect();
        answer(200, Value::Array(list))
    });
    let app = app(Arc::clone(&github), &clock);
    let info = app.app().await.unwrap();
    assert_eq!((info.id, info.slug.as_str()), (42, "hostrix-max"));
    let installations = app.installations().await.unwrap();
    assert_eq!(installations.len(), 101);
    assert_eq!(installations[100].id, 2000);
    assert_eq!(installations[0].account.kind, "Organization");
    assert_eq!(github.calls().len(), 3);
    assert!(
        github
            .calls()
            .iter()
            .all(|c| c.bearer.expose().split('.').count() == 3)
    );
}

mod reporting {
    use super::*;
    use crate::checks::{CheckReporter, DeploymentTarget, Deployments};

    #[derive(Default)]
    struct Known(HashMap<DeploymentId, DeploymentTarget>);

    #[async_trait::async_trait]
    impl Deployments for Known {
        async fn target(
            &self,
            deployment: DeploymentId,
        ) -> HostrixResult<Option<DeploymentTarget>> {
            Ok(self.0.get(&deployment).cloned())
        }
    }

    fn target(repository: &str) -> DeploymentTarget {
        DeploymentTarget {
            repository: repository.into(),
            commit: "0123456789abcdef0123456789abcdef01234567".into(),
            app: "shop".into(),
            environment: "production".into(),
            details_url: Some("https://hostrix.example.com/apps/shop".into()),
            preview: None,
        }
    }

    /// A GitHub where max/shop has the App (installation 77), max/blog does
    /// not, and writing checks is allowed unless `checks` is false.
    fn github(clock: ManualClock, checks: bool) -> Arc<FakeGitHub> {
        let issued = issuing(clock);
        FakeGitHub::new(move |req, n| match (req.method, req.path.as_str()) {
            (Method::Get, "/repos/max/shop/installation") => answer(200, json!({ "id": 77 })),
            (Method::Get, _) => answer(404, json!({ "message": "Not Found" })),
            (Method::Post, p) if p.ends_with("/access_tokens") => issued.answer_to(req, n),
            (Method::Post, "/repos/max/shop/check-runs") if checks => {
                answer(201, json!({ "id": 555 }))
            }
            (Method::Post, "/repos/max/shop/check-runs") => answer(
                403,
                json!({ "message": "Resource not accessible by integration" }),
            ),
            (Method::Patch, "/repos/max/shop/check-runs/555") => answer(200, json!({ "id": 555 })),
            (Method::Post, p) if p.starts_with("/repos/max/shop/statuses/") => {
                answer(201, json!({}))
            }
            _ => answer(500, json!({ "message": "unexpected" })),
        })
    }

    fn reporter(github: &Arc<FakeGitHub>, clock: &ManualClock, known: Known) -> CheckReporter {
        CheckReporter::new(
            app(Arc::clone(github), clock),
            Arc::new(known),
            Arc::new(clock.clone()),
        )
    }

    fn event(clock: &ManualClock, kind: EventKind) -> Event {
        Event::new(clock, None, kind)
    }

    fn step(deployment: DeploymentId, step: u8, status: StepStatus) -> EventKind {
        EventKind::DeploymentStep {
            deployment,
            step,
            name: "Build".into(),
            status,
            duration_ms: None,
            note: None,
        }
    }

    /// The requests to the repository, without the tokens and lookups.
    fn writes(github: &FakeGitHub) -> Vec<ApiRequest> {
        github
            .calls()
            .into_iter()
            .filter(|c| c.method != Method::Get && !c.path.ends_with("/access_tokens"))
            .collect()
    }

    #[tokio::test]
    async fn a_deployment_is_a_check_run_on_its_commit() {
        let clock = ManualClock::default();
        let github = github(clock.clone(), true);
        let id = DeploymentId::new();
        let reporter = reporter(
            &github,
            &clock,
            Known(HashMap::from([(id, target("max/shop"))])),
        );
        let commit = "0123456789abcdef0123456789abcdef01234567".to_string();

        reporter
            .handle(&event(
                &clock,
                EventKind::DeploymentQueued {
                    deployment: id,
                    commit,
                },
            ))
            .await
            .unwrap();
        reporter
            .handle(&event(&clock, step(id, 1, StepStatus::Running)))
            .await
            .unwrap();
        reporter
            .handle(&event(&clock, step(id, 1, StepStatus::Succeeded)))
            .await
            .unwrap();
        assert_eq!(reporter.following(), 1);
        let release = ReleaseId::new();
        reporter
            .handle(&event(
                &clock,
                EventKind::DeploymentSucceeded {
                    deployment: id,
                    release,
                },
            ))
            .await
            .unwrap();
        assert_eq!(reporter.following(), 0);

        let writes = writes(&github);
        assert_eq!(writes.len(), 3, "{writes:#?}");
        let created = writes[0].body.as_ref().unwrap();
        assert_eq!(writes[0].path, "/repos/max/shop/check-runs");
        assert_eq!(created["name"], "HOSTRIX · shop (production)");
        assert_eq!(
            created["head_sha"],
            "0123456789abcdef0123456789abcdef01234567"
        );
        assert_eq!(created["status"], "queued");
        assert_eq!(created["external_id"], id.to_string());
        assert_eq!(
            created["details_url"],
            "https://hostrix.example.com/apps/shop"
        );
        assert_eq!(writes[1].method, Method::Patch);
        assert_eq!(writes[1].body.as_ref().unwrap()["status"], "in_progress");
        assert_eq!(
            writes[1].body.as_ref().unwrap()["output"]["title"],
            "Step 1/19: Build"
        );
        let done = writes[2].body.as_ref().unwrap();
        assert_eq!(
            (done["status"].as_str(), done["conclusion"].as_str()),
            (Some("completed"), Some("success"))
        );
        assert!(
            done["output"]["summary"]
                .as_str()
                .unwrap()
                .contains(&release.to_string())
        );
        // Every write used the installation token, not the JWT.
        assert!(writes.iter().all(|w| w.bearer.expose().starts_with("ghs_")));
    }

    #[tokio::test]
    async fn the_address_of_a_preview_is_said_once_in_its_pull_request() {
        let clock = ManualClock::default();
        let comments: Arc<Mutex<Vec<Value>>> = Arc::default();
        // Someone copied the mark; it is not ours to change.
        let copied = json!({ "id": 1, "body": "<!-- hostrix: preview of shop -->\nhello" });
        comments.lock().unwrap().push(copied);
        let (kept, plain) = (Arc::clone(&comments), github(clock.clone(), true));
        let github = FakeGitHub::new(move |req, n| {
            let mut kept = kept.lock().unwrap();
            let said = |req: &ApiRequest| req.body.as_ref().unwrap()["body"].clone();
            match (req.method, req.path.as_str()) {
                (Method::Get, "/repos/max/shop/issues/42/comments?per_page=100&page=1") => {
                    answer(200, json!(*kept))
                }
                (Method::Post, "/repos/max/shop/issues/42/comments") => {
                    kept.push(json!({
                        "id": 2, "body": said(req), "performed_via_github_app": { "id": 42 }
                    }));
                    answer(201, json!({ "id": 2 }))
                }
                (Method::Patch, "/repos/max/shop/issues/comments/2") => {
                    kept[1]["body"] = said(req);
                    answer(200, json!({ "id": 2 }))
                }
                _ => plain.answer_to(req, n),
            }
        });
        let (first, second) = (DeploymentId::new(), DeploymentId::new());
        let of = |commit: &str| DeploymentTarget {
            commit: commit.repeat(40),
            environment: "preview-42".into(),
            preview: Some(crate::checks::PreviewTarget {
                number: 42,
                url: "https://preview-42-shop.example.com".into(),
            }),
            ..target("max/shop")
        };
        let known = Known(HashMap::from([(first, of("a")), (second, of("b"))]));
        let reporter = reporter(&github, &clock, known);
        for deployment in [first, second] {
            let commit = "a".repeat(40);
            for kind in [
                EventKind::DeploymentQueued { deployment, commit },
                EventKind::DeploymentSucceeded {
                    deployment,
                    release: ReleaseId::new(),
                },
            ] {
                reporter.handle(&event(&clock, kind)).await.unwrap();
            }
        }
        let comments = comments.lock().unwrap();
        assert_eq!(comments.len(), 2, "one comment, changed: {comments:?}");
        assert!(comments[0]["body"].as_str().unwrap().ends_with("hello"));
        let said = comments[1]["body"].as_str().unwrap();
        assert!(
            said.contains("https://preview-42-shop.example.com"),
            "{said}"
        );
        assert!(said.contains("commit bbbbbbb"), "{said}");
    }

    #[tokio::test]
    async fn without_the_checks_permission_commit_statuses_are_written() {
        let clock = ManualClock::default();
        let github = github(clock.clone(), false);
        let id = DeploymentId::new();
        let reporter = reporter(
            &github,
            &clock,
            Known(HashMap::from([(id, target("max/shop"))])),
        );
        // A step seen first starts the report all the same.
        reporter
            .handle(&event(&clock, step(id, 4, StepStatus::Running)))
            .await
            .unwrap();
        let error = format!("the build failed: {}", "x".repeat(300));
        reporter
            .handle(&event(
                &clock,
                EventKind::DeploymentFailed {
                    deployment: id,
                    error,
                },
            ))
            .await
            .unwrap();
        let statuses: Vec<Value> = writes(&github)
            .into_iter()
            .filter(|w| w.path.contains("/statuses/"))
            .map(|w| w.body.unwrap())
            .collect();
        let states: Vec<&str> = statuses
            .iter()
            .map(|s| s["state"].as_str().unwrap())
            .collect();
        assert_eq!(states, ["pending", "pending", "failure"]);
        assert_eq!(statuses[1]["description"], "Step 4/19: Build");
        assert_eq!(statuses[2]["context"], "HOSTRIX · shop (production)");
        assert_eq!(
            statuses[2]["description"].as_str().unwrap().chars().count(),
            140
        );
        assert_eq!(
            statuses[2]["target_url"],
            "https://hostrix.example.com/apps/shop"
        );
    }

    #[tokio::test]
    async fn repositories_without_the_app_and_other_deployments_are_left_alone() {
        let clock = ManualClock::default();
        let github = github(clock.clone(), true);
        let (blog, manual) = (DeploymentId::new(), DeploymentId::new());
        let reporter = reporter(
            &github,
            &clock,
            Known(HashMap::from([(blog, target("max/blog"))])),
        );
        for id in [blog, manual] {
            let queued = EventKind::DeploymentQueued {
                deployment: id,
                commit: "c".into(),
            };
            reporter.handle(&event(&clock, queued)).await.unwrap();
            let failed = EventKind::DeploymentFailed {
                deployment: id,
                error: "e".into(),
            };
            reporter.handle(&event(&clock, failed)).await.unwrap();
        }
        assert!(writes(&github).is_empty());
        assert_eq!(reporter.following(), 0);
    }

    #[tokio::test]
    async fn the_reporter_follows_the_bus() {
        let clock = ManualClock::default();
        let github = github(clock.clone(), true);
        let id = DeploymentId::new();
        let reporter = Arc::new(reporter(
            &github,
            &clock,
            Known(HashMap::from([(id, target("max/shop"))])),
        ));
        let bus = hostrix_events::EventBus::new(16, 0);
        let following = tokio::spawn(Arc::clone(&reporter).follow(&bus));
        bus.publish(event(
            &clock,
            EventKind::DeploymentQueued {
                deployment: id,
                commit: "c".into(),
            },
        ));
        bus.publish(event(
            &clock,
            EventKind::Alert {
                severity: Severity::Info,
                message: "x".into(),
            },
        ));
        bus.publish(event(
            &clock,
            EventKind::DeploymentSucceeded {
                deployment: id,
                release: ReleaseId::new(),
            },
        ));
        drop(bus);
        tokio::time::timeout(Duration::from_secs(5), following)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(writes(&github).len(), 2);
    }
}

#[tokio::test]
async fn the_reachable_repositories_are_listed_by_name() {
    let clock = ManualClock::default();
    let issued = issuing(clock.clone());
    let github = FakeGitHub::new(move |req, n| {
        let path = req.path.as_str();
        if path.ends_with("/access_tokens") {
            return issued.answer_to(req, n);
        }
        let repo =
            |name: &str| json!({ "full_name": name, "default_branch": "main", "private": true });
        match path {
            "/app/installations?per_page=100&page=1" => answer(
                200,
                json!([
                    { "id": 1, "account": { "login": "max", "type": "User" }, "repository_selection": "all" },
                    { "id": 2, "account": { "login": "acme", "type": "Organization" }, "repository_selection": "selected" },
                    { "id": 3, "account": { "login": "old", "type": "User" }, "repository_selection": "all",
                      "suspended_at": "2026-01-01T00:00:00Z" }
                ]),
            ),
            "/installation/repositories?per_page=100&page=1" if req.bearer.expose() == "ghs_1" => {
                let list: Vec<Value> = (0..100).map(|i| repo(&format!("max/r{i:03}"))).collect();
                answer(200, json!({ "total_count": 101, "repositories": list }))
            }
            "/installation/repositories?per_page=100&page=2" => answer(
                200,
                json!({ "total_count": 101, "repositories": [repo("max/last")] }),
            ),
            "/installation/repositories?per_page=100&page=1" => answer(
                200,
                json!({ "total_count": 1, "repositories": [repo("acme/api")] }),
            ),
            "/repos/acme/api/installation" => answer(200, json!({ "id": 2 })),
            "/repos/acme/api" => answer(200, repo("acme/api")),
            _ => answer(404, json!({ "message": "Not Found" })),
        }
    });
    let app = app(Arc::clone(&github), &clock);
    let all = app.reachable_repositories().await.unwrap();
    assert_eq!(all.len(), 102);
    assert_eq!(all[0].repository.full_name, "acme/api");
    assert_eq!(all[0].installation, 2);
    assert!(
        all.iter()
            .any(|r| r.repository.full_name == "max/last" && r.installation == 1)
    );
    // The suspended installation was not asked.
    assert!(
        !github
            .calls()
            .iter()
            .any(|c| c.path.contains("/installations/3/"))
    );

    let one = app.reachable("acme/api").await.unwrap();
    assert_eq!(
        (one.installation, one.repository.default_branch.as_str()),
        (2, "main")
    );
    let err = app.reachable("eve/secret").await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn private_repositories_are_fetched_with_an_installation_token() {
    let clock = ManualClock::default();
    let issued = issuing(clock.clone());
    let github = FakeGitHub::new(move |req, n| match req.path.as_str() {
        "/repos/acme/private/installation" | "/repos/acme/old/installation" => {
            answer(200, json!({ "id": 9 }))
        }
        "/repos/acme/old" => answer(200, json!({ "id": 77, "full_name": "acme/new" })),
        p if p.ends_with("/access_tokens")
            && (req.body.as_ref()).is_some_and(|b| b["repositories"][0] == "old") =>
        {
            answer(
                422,
                json!({ "message": "There is at least one repository that does not exist" }),
            )
        }
        p if p.ends_with("/access_tokens") => issued.answer_to(req, n),
        "/repos/acme/broken/installation" => answer(500, json!({ "message": "oops" })),
        _ => answer(404, json!({ "message": "Not Found" })),
    });
    let app = app(Arc::clone(&github), &clock);

    let token = app.clone_token("acme/private").await.unwrap().unwrap();
    assert!(token.expose().starts_with("ghs_"));
    assert!(
        github
            .calls()
            .iter()
            .any(|c| c.path == "/app/installations/9/access_tokens")
    );
    // Renamed, it is still found by its old name, but no token is made for it.
    assert!(app.clone_token("acme/old").await.unwrap().is_some());
    let asked = github.calls().last().unwrap().body.clone().unwrap();
    assert_eq!(asked["repository_ids"], json!([77]));
    assert!(asked.get("repositories").is_none());
    assert!(app.clone_token("someone/public").await.unwrap().is_none());
    assert!(app.clone_token("acme/broken").await.is_err());
    // Not even asked about.
    let elsewhere = app.clone_token("gitlab.com/acme/private").await;
    assert!(elsewhere.unwrap().is_none());
    assert_eq!(
        clone_url("acme/private"),
        "https://github.com/acme/private.git"
    );
}

/// A GitHub that makes the App 7 for the code `good`, once.
fn making(clock: &ManualClock) -> Arc<FakeGitHub> {
    let issued = issuing(clock.clone());
    let used = std::sync::atomic::AtomicBool::new(false);
    let at = std::sync::Mutex::new("https://old.example.com/v1/webhooks/github".to_owned());
    let pem = private_key()
        .to_pkcs1_pem(LineEnding::LF)
        .unwrap()
        .to_string();
    FakeGitHub::new(move |req, n| match req.path.as_str() {
        "/app-manifests/good/conversions"
            if !used.swap(true, std::sync::atomic::Ordering::SeqCst) =>
        {
            assert!(req.bearer.expose().is_empty(), "nobody signs it");
            answer(
                201,
                json!({
                    "id": 7, "slug": "hostrix-max", "name": "HOSTRIX max",
                    "html_url": "https://github.com/apps/hostrix-max",
                    "owner": { "login": "max" }, "client_id": "Iv1", "client_secret": "s",
                    "pem": pem, "webhook_secret": "whsec-7"
                }),
            )
        }
        "/app/hook/config" => {
            assert!(!req.bearer.expose().is_empty(), "the App signs it");
            let mut at = at.lock().unwrap();
            if let Some(body) = &req.body {
                assert_eq!(body["secret"], "whsec-7");
                *at = body["url"].as_str().unwrap().to_owned();
            }
            answer(200, json!({ "url": *at, "content_type": "json" }))
        }
        p if p.ends_with("/conversions") => answer(404, json!({ "message": "Not Found" })),
        "/repos/max/shop/installation" => answer(200, json!({ "id": 1 })),
        _ => issued.answer_to(req, n),
    })
}

fn state_of(begun: &Begun) -> String {
    begun.url.split("state=").nth(1).unwrap().to_owned()
}

#[tokio::test]
async fn an_app_is_made_from_the_dashboard_and_works_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let keys = dir.path().join("secrets");
    let clock = ManualClock::default();
    let app = GitHubApp::waiting(making(&clock), Arc::new(clock.clone()));
    let open = |app: &GitHubApp| {
        let home = Some("https://paas.example.com/".to_owned());
        Link::open(app.clone(), &keys, "https://github.com", home).unwrap()
    };
    let link = open(&app);
    let (max, eve) = (UserId::new(), UserId::new());

    // Before: no App, and a repository is fetched without a token.
    assert!(!app.is_connected() && link.app().is_none());
    assert_eq!(
        app.installations().await.unwrap_err().kind(),
        ErrorKind::Unavailable
    );
    assert!(app.clone_token("max/shop").await.unwrap().is_none());

    let begun = link.begin(max, None).unwrap();
    assert!(
        begun
            .url
            .starts_with("https://github.com/settings/apps/new?state=")
    );
    let asked: Value = serde_json::from_str(&begun.manifest).unwrap();
    assert_eq!(
        asked["hook_attributes"]["url"],
        "https://paas.example.com/v1/webhooks/github"
    );
    assert_eq!(asked["name"], "HOSTRIX paas.example.com");
    assert_eq!(asked["public"], false);
    assert_eq!(asked["default_permissions"]["contents"], "read");
    let theirs = link.begin(max, Some("acme")).unwrap();
    assert!(
        theirs
            .url
            .starts_with("https://github.com/organizations/acme/settings/apps/new?")
    );
    assert!(link.begin(max, Some("acme/../x")).is_err());

    // Not to someone else, not with an odd code, not an hour later.
    let state = state_of(&begun);
    assert!(link.finish(eve, &state, "good").await.is_err());
    assert!(link.finish(max, "invented", "good").await.is_err());
    assert!(link.finish(max, &state, "../app").await.is_err());
    let late = state_of(&link.begin(max, None).unwrap());
    clock.advance(Duration::from_secs(3601));
    assert!(link.finish(max, &late, "good").await.is_err());
    assert!(!app.is_connected());

    let state = state_of(&link.begin(max, None).unwrap());
    let refused = link.finish(max, &state, "bad").await.unwrap_err();
    assert!(refused.to_string().contains("begin again"), "{refused}");
    let made = link.finish(max, &state, "good").await.unwrap();
    assert_eq!((made.id, made.owner.as_str()), (7, "max"));
    assert_eq!(
        made.install_url(),
        "https://github.com/apps/hostrix-max/installations/new"
    );
    // At once, in the clones too.
    assert!(app.clone_token("max/shop").await.unwrap().is_some());
    assert_eq!(link.webhook_secret().unwrap().expose(), "whsec-7");
    assert_eq!(
        link.begin(max, None).unwrap_err().kind(),
        ErrorKind::Conflict
    );
    assert!(!format!("{link:?}").contains("whsec-7"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(keys.join(LINK_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // After a restart, it is still there; forgotten, no longer.
    let again = GitHubApp::waiting(making(&clock), Arc::new(clock.clone()));
    let link = open(&again);
    assert_eq!(link.app(), Some(made));
    assert!(again.clone_token("max/shop").await.unwrap().is_some());
    // The pushes follow the address this HOSTRIX had, not that of another.
    let elsewhere = "https://old.example.com/v1/webhooks/github";
    assert_eq!(
        link.sends_elsewhere().await.unwrap().as_deref(),
        Some(elsewhere)
    );
    for last in [None, Some("https://other.example.com")] {
        let left = link.follow_from(last).await.unwrap();
        assert_eq!(left.as_deref(), Some(elsewhere));
    }
    let last = Some("https://old.example.com/");
    assert_eq!(link.follow_from(last).await.unwrap(), None);
    assert_eq!(link.sends_elsewhere().await.unwrap(), None);

    link.forget().await.unwrap();
    assert!(link.send_here().await.is_err());
    assert_eq!(link.sends_elsewhere().await.unwrap(), None);
    assert!(!again.is_connected() && again.kept_tokens() == 0);
    assert!(!keys.join(LINK_FILE).exists());
    assert!(link.forget().await.is_err());
}

#[test]
fn an_app_needs_an_address_github_reaches() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::default();
    let app = GitHubApp::waiting(issuing(clock.clone()), Arc::new(clock));
    for (web, home) in [
        ("https://github.com", None),
        ("https://github.com", Some("http://192.0.2.1:9000")),
        ("file:///srv/git", Some("https://paas.example.com")),
    ] {
        let link = Link::open(app.clone(), dir.path(), web, home.map(str::to_owned)).unwrap();
        assert!(link.obstacle().is_some(), "{web} {home:?}");
        assert!(link.begin(UserId::new(), None).is_err());
    }
    // A file that is not one says so, without repeating it.
    std::fs::write(dir.path().join(LINK_FILE), "{\"private_key\": \"SECRET\"}").unwrap();
    let wrong = Link::open(app, dir.path(), "https://github.com", None).unwrap_err();
    assert!(!wrong.to_string().contains("SECRET"), "{wrong}");
}
