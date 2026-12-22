#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use hostrix_api::ApiState;
use hostrix_contracts::prelude::{AppId, SharedClock};
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_sdk::Client;
use hostrix_sdk::models::NewApp;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use super::*;

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "a long enough password, 1!";

/// A real API on this machine, behind a cable that can be pulled out.
struct Served {
    url: String,
    logs: hostrix_logs::LogStore,
    plugged: watch::Sender<bool>,
    _dir: tempfile::TempDir,
}

/// Carries every connection to `to` while `plugged`; cuts them all when not.
async fn cable(to: SocketAddr, plugged: &watch::Sender<bool>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let from = listener.local_addr().unwrap();
    let plugged = plugged.subscribe();
    tokio::spawn(async move {
        while let Ok((mut near, _)) = listener.accept().await {
            let mut plugged = plugged.clone();
            tokio::spawn(async move {
                if !*plugged.borrow() {
                    return;
                }
                let mut far = TcpStream::connect(to).await.unwrap();
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
                    _ = plugged.wait_for(|on| !on) => {}
                }
            });
        }
    });
    from
}

async fn served() -> Served {
    let dir = tempfile::tempdir().unwrap();
    let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    options.sync = false;
    let db = Database::open(options).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock: SharedClock = Arc::new(hostrix_core::clock::SystemClock);
    let mut state = ApiState::new(Stores::new(Arc::new(db), clock));
    state.rate_limit = (10_000, 10_000);
    state
        .auth
        .bootstrap_owner(EMAIL, "Owner", PASSWORD)
        .await
        .unwrap();
    let logs = hostrix_logs::LogStore::new(dir.path().join("logs"));
    state.logs = Some(logs.clone());
    let server = hostrix_api::bind(hostrix_api::app(state), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let plugged = watch::Sender::new(true);
    let from = cable(server.local_addr(), &plugged).await;
    tokio::spawn(server.with_graceful_shutdown(std::future::pending::<()>()));
    Served {
        url: format!("http://{from}"),
        logs,
        plugged,
        _dir: dir,
    }
}

impl Served {
    fn who(&self) -> Credentials {
        Credentials {
            url: self.url.clone(),
            email: EMAIL.into(),
            password: PASSWORD.into(),
            ..Credentials::default()
        }
    }

    /// The owner, on a computer beside.
    async fn beside(&self) -> Client {
        let mut client = Client::new(&self.url).unwrap();
        client.sign_in(EMAIL, PASSWORD, None).await.unwrap();
        client
    }
}

async fn signed_in(served: &Served) -> (Core, Arc<MemoryDevice>) {
    let device = Arc::new(MemoryDevice::new("Max's phone"));
    let core = Core::new(device.clone());
    core.act(Action::SignIn(served.who())).await;
    assert_eq!(core.state().sign_in, SignIn::Idle);
    (core, device)
}

#[tokio::test]
async fn a_device_signs_in_and_holds_a_token_of_its_own() {
    let served = served().await;
    let device = Arc::new(MemoryDevice::new("Max's phone"));
    let core = Core::new(device.clone());
    assert_eq!(core.state(), State::default());
    assert_eq!(core.state().refresh_in(), None);

    // Refused: said, and nothing is kept.
    core.act(Action::SignIn(Credentials {
        password: "not this one".into(),
        ..served.who()
    }))
    .await;
    let state = core.state();
    assert!(matches!(&state.sign_in, SignIn::Refused { why } if why.contains("401")));
    assert!(state.servers.is_empty());
    assert_eq!((device.secrets(), device.settings()), (0, None));

    // Signed in: the token is named after the device, the session is over.
    core.act(Action::SignIn(served.who())).await;
    let state = core.state();
    assert_eq!(state.sign_in, SignIn::Idle);
    assert_eq!(state.link, Link::Online);
    let server = state.server().unwrap().clone();
    assert_eq!(server.email, EMAIL);
    assert_eq!(format!("http://{}", server.name), served.url);
    let me = state.me.value.as_ref().unwrap();
    assert_eq!((me.via.as_str(), me.user.role.as_str()), ("token", "owner"));
    assert!(state.can("deploy") && state.may_try("deploy"));
    assert!(!state.can("fly"));
    assert_eq!(state.info.value.unwrap().version, hostrix_core::version());
    assert_eq!(state.apps.value, Some(Vec::new()));
    // This server has no cluster: no node, and nothing wrong.
    assert_eq!(state.nodes.value, Some(Vec::new()));
    assert_eq!(state.nodes.error, None);
    let tokens = served.beside().await.tokens().await.unwrap();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].name, "hostrix on Max's phone");
    assert_eq!(tokens[0].id, server.token_id);

    // The secret is in the safe and nowhere else: not in the settings, nor
    // in what a client reads, nor the password anywhere.
    let secret = device.secret(&server.id).unwrap().unwrap();
    for text in [device.settings().unwrap(), core.state_json()] {
        assert!(!text.contains(&secret) && !text.contains(PASSWORD));
    }
    let shown = format!("{:?}", Action::SignIn(served.who()));
    assert!(!shown.contains(PASSWORD), "{shown}");

    // The client is opened again: still signed in.
    let again = Core::new(device.clone());
    assert_eq!(again.state().server(), Some(&server));
    assert_eq!(again.state().me.value, None, "nothing is asked by itself");
    again.act(Action::Refresh).await;
    assert!(again.state().me.value.is_some());

    // Out: the token is revoked, and forgotten.
    again.act(Action::SignOut).await;
    let state = again.state();
    assert_eq!((state.servers.len(), state.current), (0, None));
    assert_eq!((state.me.value, state.notice), (None, None));
    assert_eq!(device.secrets(), 0);
    assert!(served.beside().await.tokens().await.unwrap().is_empty());

    // The other client, still open, learns it at its next question.
    core.act(Action::Refresh).await;
    let state = core.state();
    assert_eq!(state.current, None);
    assert_eq!(
        state.notice,
        Some(Notice::SignedOut {
            server: server.name
        })
    );
    assert_eq!(state.apps.value, None, "what was read is forgotten");
    core.act(Action::Dismiss).await;
    assert_eq!(core.state().notice, None);
}

#[tokio::test]
async fn the_code_of_the_authenticator_is_asked_for() {
    let served = served().await;
    let beside = served.beside().await;
    let setup: serde_json::Value = beside
        .request("POST", "/v1/me/totp/setup", &[], None)
        .await
        .unwrap();
    let secret = setup["secret"].as_str().unwrap().to_owned();
    let key = hostrix_auth::totp::base32_decode(&secret).unwrap();
    let step = hostrix_auth::totp::step_of(chrono::Utc::now().timestamp());
    let code = |step| format!("{:06}", hostrix_auth::totp::code_at(&key, step));
    let enable = serde_json::json!({"password": PASSWORD, "secret": secret, "code": code(step)});
    let _: serde_json::Value = beside
        .request("POST", "/v1/me/totp/enable", &[], Some(&enable))
        .await
        .unwrap();

    let core = Core::new(Arc::new(MemoryDevice::new("")));
    core.act(Action::SignIn(served.who())).await;
    assert_eq!(core.state().sign_in, SignIn::NeedsCode);
    core.act(Action::SignIn(Credentials {
        code: Some("000000".into()),
        ..served.who()
    }))
    .await;
    assert!(matches!(core.state().sign_in, SignIn::Refused { .. }));
    // A code is taken once: the next one.
    core.act(Action::SignIn(Credentials {
        code: Some(code(step + 1)),
        name: Some("Lab".into()),
        ..served.who()
    }))
    .await;
    let state = core.state();
    assert_eq!(state.sign_in, SignIn::Idle);
    assert_eq!(state.server().unwrap().name, "Lab");
}

#[tokio::test]
async fn without_the_network_the_last_answers_stay() {
    let served = served().await;
    let app = NewApp {
        name: "shop".into(),
        ..NewApp::default()
    };
    served.beside().await.create_app(&app).await.unwrap();
    let (core, device) = signed_in(&served).await;
    assert_eq!(core.state().refresh_in(), Some(Duration::from_secs(60)));
    assert_eq!(core.state().apps.value.unwrap()[0].name, "shop");

    // The cable is pulled out: said once, tried less and less often.
    served.plugged.send_replace(false);
    let mut waits = Vec::new();
    for _ in 0..8 {
        core.act(Action::Refresh).await;
        waits.push(core.state().refresh_in().unwrap().as_secs());
    }
    assert_eq!(waits, [5, 10, 20, 40, 80, 160, 300, 300]);
    let state = core.state();
    assert!(matches!(state.link, Link::Offline { tries: 8, .. }));
    assert!(!state.refreshing);
    assert_eq!(state.apps.value.unwrap()[0].name, "shop");
    // An action is refused, not queued: nothing happens later by surprise.
    core.act(Action::Open { app: "shop".into() }).await;
    core.act(Action::Restart).await;
    assert!(matches!(core.state().notice, Some(Notice::Refused { .. })));

    // Back.
    served.plugged.send_replace(true);
    core.act(Action::Refresh).await;
    let state = core.state();
    assert_eq!(state.link, Link::Online);
    assert_eq!(state.open.unwrap().detail.value.unwrap().app.name, "shop");

    // Out without the network: out here, and what is left to do is said.
    served.plugged.send_replace(false);
    core.act(Action::SignOut).await;
    let state = core.state();
    assert_eq!((state.servers.len(), device.secrets()), (0, 0));
    assert!(matches!(state.notice, Some(Notice::NotRevoked { .. })));
    served.plugged.send_replace(true);
    assert_eq!(served.beside().await.tokens().await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_application_is_opened_and_acted_on() {
    let served = served().await;
    let app = NewApp {
        name: "shop".into(),
        ..NewApp::default()
    };
    let made = served.beside().await.create_app(&app).await.unwrap();
    let id: AppId = made.id.parse().unwrap();
    let write = |line: &str| {
        served.logs.append(id, None, &[line.to_owned()]).unwrap();
    };
    write("listening on 8080");
    let (core, _device) = signed_in(&served).await;

    // Actions without an application on the screen do nothing.
    core.act(Action::Restart).await;
    assert_eq!(core.state().notice, None);
    core.act_json(r#"{"do": "open", "app": "shop"}"#)
        .await
        .unwrap();
    let lines = |core: &Core| -> Vec<String> {
        let open = core.state().open.unwrap();
        let logs = open.logs.value.unwrap();
        logs.into_iter().map(|line| line.line).collect()
    };
    let open = core.state().open.unwrap();
    assert_eq!(open.detail.value.unwrap().app.id, made.id);
    assert_eq!(open.deployments.value, Some(Vec::new()));
    assert_eq!(lines(&core), ["listening on 8080"]);
    // Only what is new is read, and each line is there once.
    write("GET / 200");
    core.act(Action::Refresh).await;
    core.act(Action::Refresh).await;
    assert_eq!(lines(&core), ["listening on 8080", "GET / 200"]);

    // Nothing to deploy from: what the server says is shown.
    core.act(Action::Deploy {
        environment: "production".into(),
        commit: None,
    })
    .await;
    assert!(matches!(core.state().notice, Some(Notice::Refused { .. })));
    core.act(Action::Rollback { version: None }).await;
    assert!(matches!(core.state().notice, Some(Notice::Refused { .. })));
    // One that does not exist.
    core.act(Action::Open { app: "nope".into() }).await;
    let open = core.state().open.unwrap();
    assert!(open.detail.value.is_none());
    assert!(open.detail.error.unwrap().contains("404"));
    assert_eq!(core.state().link, Link::Online);
    core.act(Action::Close).await;
    assert_eq!(core.state().open, None);

    // JSON that is not an action: refused, and not repeated.
    let wrong = r#"{"do": "sign_in", "password": "hunter2"}"#;
    let why = core.act_json(wrong).await.unwrap_err();
    assert!(!why.contains("hunter2"), "{why}");
    let state: State = serde_json::from_str(&core.state_json()).unwrap();
    assert_eq!(state, core.state());
}

#[tokio::test]
async fn several_servers_are_kept_apart() {
    let (first, second) = (served().await, served().await);
    let app = NewApp {
        name: "only-there".into(),
        ..NewApp::default()
    };
    first.beside().await.create_app(&app).await.unwrap();
    let (core, device) = signed_in(&first).await;
    let there = core.state().current.unwrap();
    core.act(Action::SignIn(second.who())).await;
    let state = core.state();
    assert_eq!((state.servers.len(), device.secrets()), (2, 2));
    assert_eq!(state.apps.value, Some(Vec::new()));

    // Another one is shown while the first is being asked: its answers are
    // not taken for those of the other.
    let mut seen = core.watch();
    let (_, ()) = tokio::join!(core.act(Action::Refresh), async {
        seen.wait_for(|state| state.refreshing).await.unwrap();
        core.act(Action::Use {
            server: there.clone(),
        })
        .await;
    });
    let state = core.state();
    assert_eq!(state.current.as_ref(), Some(&there));
    assert_eq!(state.apps.value.unwrap()[0].name, "only-there");
    assert!(!state.refreshing);
    // One not known changes nothing.
    core.act(Action::Use {
        server: "nobody".into(),
    })
    .await;
    assert_eq!(core.state().current, Some(there));
    // Signing in again to one that is known: no second line, no token left
    // behind. Another phone of the same name has its own.
    core.act(Action::SignIn(first.who())).await;
    assert_eq!(core.state().servers.len(), 2);
    let _twin = signed_in(&first).await;
    let tokens = first.beside().await.tokens().await.unwrap();
    assert_eq!(tokens.len(), 2, "{tokens:?}");
    core.act(Action::Refresh).await;
    assert_eq!(core.state().link, Link::Online);
}

#[tokio::test]
async fn the_token_is_replaced_before_it_ends() {
    let served = served().await;
    let (core, device) = signed_in(&served).await;
    let before = core.state().server().unwrap().clone();
    let secret = device.secret(&before.id).unwrap();
    core.act(Action::Refresh).await;
    assert_eq!(
        core.state().server(),
        Some(&before),
        "it has 90 days: it stays"
    );
    device.go_ahead(chrono::Duration::days(61));

    // The safe is locked: the new one is not left on the server.
    device.lock_safe(true);
    core.act(Action::Refresh).await;
    assert_eq!(core.state().server(), Some(&before));
    let beside = served.beside().await;
    assert_eq!(beside.tokens().await.unwrap().len(), 1);
    device.lock_safe(false);

    core.act(Action::Refresh).await;
    let after = core.state().server().unwrap().clone();
    assert_ne!(after.token_id, before.token_id);
    assert_ne!(device.secret(&before.id).unwrap(), secret);
    let left = beside.tokens().await.unwrap();
    assert_eq!(left.len(), 1, "the one before is revoked");
    assert_eq!(left[0].id, after.token_id);
    device.go_ahead(chrono::Duration::zero());
    core.act(Action::Refresh).await;
    assert_eq!(core.state().link, Link::Online);
    // Opened again: the new one is what was kept.
    let again = Core::new(device);
    again.act(Action::Refresh).await;
    assert_eq!(again.state().server(), Some(&after));
}

#[tokio::test]
async fn a_device_that_keeps_nothing_is_said() {
    let served = served().await;
    let device = Arc::new(MemoryDevice::new("Max's phone"));
    let core = Core::new(device.clone());
    device.lock_safe(true);
    core.act(Action::SignIn(served.who())).await;
    assert!(matches!(
        &core.state().sign_in,
        SignIn::Refused { why } if why.contains("locked")
    ));
    assert!(core.state().servers.is_empty());
    let beside = served.beside().await;
    assert!(
        beside.tokens().await.unwrap().is_empty(),
        "no token is left on the server"
    );
    device.lock_safe(false);
    core.act(Action::SignIn(served.who())).await;
    let server = core.state().server().unwrap().clone();

    // Opened while the safe is locked, then unlocked.
    device.lock_safe(true);
    let core = Core::new(device.clone());
    assert!(matches!(core.state().notice, Some(Notice::Device { .. })));
    device.lock_safe(false);
    core.act(Action::Refresh).await;
    assert!(core.state().me.value.is_some());

    // The settings came back on a new phone, the safe did not.
    device.forget_secret(&server.id).unwrap();
    let core = Core::new(device.clone());
    assert!(matches!(
        core.state().notice,
        Some(Notice::SignedOut { .. })
    ));
    assert_eq!(core.state().server(), Some(&server), "only sign in again");
    device.keep_settings("not json").unwrap();
    let core = Core::new(device);
    assert!(matches!(core.state().notice, Some(Notice::Device { .. })));
    assert!(core.state().servers.is_empty());
}
