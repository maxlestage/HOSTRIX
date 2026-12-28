use std::sync::Arc;

use hostrix_core::clock::ManualClock;
use hostrix_database::audit::AuditQuery;
use hostrix_database::{Database, DatabaseOptions, migrations};

use super::*;

const PASSWORD: &str = "correct horse battery staple";

async fn auth() -> (tempfile::TempDir, ManualClock, Auth) {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::default();
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    (dir, clock, Auth::new(stores))
}

async fn actions(auth: &Auth) -> Vec<String> {
    let mut entries = auth
        .stores()
        .audit()
        .list(&AuditQuery::default())
        .await
        .unwrap();
    entries.reverse();
    entries.into_iter().map(|e| e.action).collect()
}

fn hours(n: u64) -> Duration {
    Duration::from_secs(n * 3600)
}

#[test]
fn passwords_follow_the_policy() {
    assert!(check_password(PASSWORD, "max@example.com").is_ok());
    assert!(check_password("short", "max@example.com").is_err());
    assert!(check_password("aaaaaaaaaaaaaaaa", "max@example.com").is_err());
    assert!(check_password("Max@Example.com", "max@example.com").is_err());
    assert!(check_password(&"ab12".repeat(300), "max@example.com").is_err());
    assert!(check_password("ünïcödé pässwörd", "max@example.com").is_ok());
}

#[tokio::test]
async fn passwords_are_hashed_with_argon2id() {
    let hash = hash_password(PASSWORD).await.unwrap();
    assert!(
        hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "{hash}"
    );
    assert_ne!(
        hash,
        hash_password(PASSWORD).await.unwrap(),
        "a new salt each time"
    );
    assert!(verify_password(PASSWORD, &hash).await);
    assert!(!verify_password("wrong horse battery staple", &hash).await);
    assert!(!verify_password(PASSWORD, "not a hash").await);
}

#[test]
fn tokens_are_random_and_only_their_hash_is_kept() {
    let a = new_token(SESSION_PREFIX).unwrap();
    let b = new_token(SESSION_PREFIX).unwrap();
    assert_ne!(a, b);
    assert!(looks_like(&a, SESSION_PREFIX) && !looks_like(&a, TOKEN_PREFIX));
    assert_eq!(a.len(), 4 + 64);
    assert_eq!(token_hash(&a).len(), 64);
    assert_ne!(token_hash(&a), token_hash(&b));
    assert!(!looks_like("hxs_xyz", SESSION_PREFIX));
}

#[tokio::test]
async fn the_owner_is_made_once() {
    let (_dir, _clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("Max@Example.com", "Max", PASSWORD)
        .await
        .unwrap();
    assert_eq!(
        (owner.role, owner.email.as_str()),
        (Role::Owner, "max@example.com")
    );
    let again = auth
        .bootstrap_owner("ana@example.com", "Ana", PASSWORD)
        .await;
    assert_eq!(again.unwrap_err().kind(), ErrorKind::Conflict);
    let weak = auth
        .create_user("ana@example.com", "Ana", Role::Viewer, "short")
        .await;
    assert_eq!(weak.unwrap_err().kind(), ErrorKind::InvalidInput);
}

#[tokio::test]
async fn sign_in_opens_a_session_and_failures_say_nothing_more() {
    let (_dir, _clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();

    let mut attempt = SignIn::new("MAX@example.com", PASSWORD);
    attempt.ip = Some("203.0.113.7".into());
    attempt.user_agent = Some("Firefox".into());
    let session = auth.sign_in(attempt).await.unwrap();
    assert!(session.token.expose().starts_with(SESSION_PREFIX));
    assert_ne!(session.session.token_hash, *session.token.expose());
    assert_eq!(session.session.ip.as_deref(), Some("203.0.113.7"));
    let who = auth.authenticate(session.token.expose()).await.unwrap();
    assert_eq!(
        (who.user.id, who.via),
        (owner.id, Credential::Session(session.session.id))
    );

    let wrong = auth
        .sign_in(SignIn::new("max@example.com", "wrong horse battery staple"))
        .await
        .unwrap_err();
    let unknown = auth
        .sign_in(SignIn::new("nobody@example.com", PASSWORD))
        .await
        .unwrap_err();
    let garbage = auth
        .sign_in(SignIn::new("not an address", PASSWORD))
        .await
        .unwrap_err();
    for e in [&wrong, &unknown, &garbage] {
        assert_eq!(e.kind(), ErrorKind::Unauthenticated);
        assert_eq!(
            e.to_string(),
            wrong.to_string(),
            "the same answer for every failure"
        );
    }
    assert_eq!(
        actions(&auth).await,
        [
            "user.bootstrap",
            "user.sign_in",
            "user.sign_in_failed",
            "user.sign_in_failed",
            "user.sign_in_failed"
        ]
    );
}

#[tokio::test]
async fn sessions_expire_slide_and_end() {
    let (_dir, clock, auth) = auth().await;
    auth.bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let session = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    let token = session.token.expose().clone();

    // Used every 11 hours, it lives on, but never past 7 days.
    for _ in 0..15 {
        clock.advance(hours(11));
        auth.authenticate(&token).await.unwrap();
    }
    clock.advance(hours(11));
    let err = auth.authenticate(&token).await.unwrap_err();
    assert!(err.to_string().contains("expired"), "{err}");

    // Not used for 12 hours, it ends.
    let idle = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    clock.advance(hours(12));
    assert!(auth.authenticate(idle.token.expose()).await.is_err());

    // Signed out, it ends.
    let short = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    auth.sign_out(short.token.expose()).await.unwrap();
    let err = auth.authenticate(short.token.expose()).await.unwrap_err();
    assert!(err.to_string().contains("ended"), "{err}");

    assert!(auth.authenticate("hxs_nope").await.is_err());
    let unknown = format!("hxs_{}", "0".repeat(64));
    assert!(
        auth.authenticate(&unknown)
            .await
            .unwrap_err()
            .to_string()
            .contains("does not exist")
    );
}

#[tokio::test]
async fn a_new_password_ends_the_other_sessions() {
    let (_dir, _clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let here = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    let phone = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();

    let wrong = auth
        .change_password(
            owner.id,
            &Proof::new("not the password"),
            "a brand new passphrase",
            None,
        )
        .await;
    assert_eq!(wrong.unwrap_err().kind(), ErrorKind::Unauthenticated);
    let same = auth
        .change_password(owner.id, &Proof::new(PASSWORD), PASSWORD, None)
        .await;
    assert_eq!(same.unwrap_err().kind(), ErrorKind::InvalidInput);

    auth.change_password(
        owner.id,
        &Proof::new(PASSWORD),
        "a brand new passphrase",
        Some(here.session.id),
    )
    .await
    .unwrap();
    assert!(auth.authenticate(here.token.expose()).await.is_ok());
    assert!(auth.authenticate(phone.token.expose()).await.is_err());
    assert!(
        auth.sign_in(SignIn::new("max@example.com", PASSWORD))
            .await
            .is_err()
    );
    auth.sign_in(SignIn::new("max@example.com", "a brand new passphrase"))
        .await
        .unwrap();

    assert_eq!(auth.sign_out_everywhere(owner.id, None).await.unwrap(), 2);
    assert!(auth.authenticate(here.token.expose()).await.is_err());
}

#[tokio::test]
async fn api_tokens_are_named_dated_and_revocable() {
    let (_dir, clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let ci = auth
        .create_token(owner.id, " deploy from CI ", None)
        .await
        .unwrap();
    assert!(ci.token.expose().starts_with(TOKEN_PREFIX));
    assert_eq!(ci.record.name, "deploy from CI");
    assert_eq!(ci.record.prefix.len(), 10);
    assert!(ci.token.expose().starts_with(&ci.record.prefix));
    let dup = auth.create_token(owner.id, "deploy from CI", None).await;
    assert_eq!(dup.unwrap_err().kind(), ErrorKind::Conflict);
    assert_eq!(
        auth.create_token(owner.id, " ", None)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );

    let who = auth.authenticate(ci.token.expose()).await.unwrap();
    assert_eq!(who.via, Credential::Token(ci.record.id));
    let listed = auth.tokens(owner.id).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].last_used_at.is_some());

    let dated = auth
        .create_token(owner.id, "laptop", Some(hours(24)))
        .await
        .unwrap();
    clock.advance(hours(25));
    assert!(
        auth.authenticate(dated.token.expose())
            .await
            .unwrap_err()
            .to_string()
            .contains("expired")
    );

    // Someone else cannot revoke it.
    let ana = auth
        .create_user("ana@example.com", "Ana", Role::Admin, PASSWORD)
        .await
        .unwrap();
    let theirs = auth.revoke_token(ana.id, ci.record.id).await;
    assert_eq!(theirs.unwrap_err().kind(), ErrorKind::NotFound);
    auth.revoke_token(owner.id, ci.record.id).await.unwrap();
    assert!(
        auth.authenticate(ci.token.expose())
            .await
            .unwrap_err()
            .to_string()
            .contains("revoked")
    );
    assert_eq!(auth.tokens(owner.id).await.unwrap().len(), 1);
    assert!(actions(&auth).await.ends_with(&[
        "token.create".into(),
        "token.create".into(),
        "token.revoke".into()
    ]));
}

#[tokio::test]
async fn a_disabled_account_is_shut_out() {
    let (_dir, _clock, auth) = auth().await;
    auth.bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let ana = auth
        .create_user("ana@example.com", "Ana", Role::Developer, PASSWORD)
        .await
        .unwrap();
    let session = auth
        .sign_in(SignIn::new("ana@example.com", PASSWORD))
        .await
        .unwrap();
    let token = auth.create_token(ana.id, "cli", None).await.unwrap();

    let mut disabled = ana.clone();
    disabled.disabled = true;
    auth.stores().users().update(disabled).await.unwrap();
    for t in [session.token.expose(), token.token.expose()] {
        assert!(
            auth.authenticate(t)
                .await
                .unwrap_err()
                .to_string()
                .contains("disabled")
        );
    }
    let err = auth
        .sign_in(SignIn::new("ana@example.com", PASSWORD))
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        unauthenticated(WRONG_CREDENTIALS).to_string()
    );
}

#[tokio::test]
async fn old_sessions_are_purged() {
    let (_dir, clock, auth) = auth().await;
    auth.bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let old = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    auth.sign_out(old.token.expose()).await.unwrap();
    auth.sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    clock.advance(hours(1));
    let fresh = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    let purged = auth
        .stores()
        .sessions()
        .purge(auth.stores().now())
        .await
        .unwrap();
    assert_eq!(purged, 1);
    assert!(auth.authenticate(fresh.token.expose()).await.is_ok());
}

/// The code an authenticator app shows now for `secret`.
fn app_code(auth: &Auth, secret: &str) -> String {
    let key = totp::base32_decode(secret).unwrap();
    let step = totp::step_of(auth.stores().now().timestamp());
    format!("{:06}", totp::code_at(&key, step))
}

#[tokio::test]
async fn two_factor_authentication_guards_the_sign_in() {
    let (_dir, clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let setup = auth.begin_totp(owner.id).await.unwrap();
    let secret = setup.secret.expose().clone();
    assert!(
        setup
            .uri
            .expose()
            .starts_with("otpauth://totp/HOSTRIX:max@example.com?secret=")
    );

    // A wrong first code does not turn it on.
    let wrong = auth
        .enable_totp(owner.id, &Proof::new(PASSWORD), &secret, "000000", None)
        .await;
    assert_eq!(wrong.unwrap_err().kind(), ErrorKind::InvalidInput);
    assert!(
        auth.sign_in(SignIn::new("max@example.com", PASSWORD))
            .await
            .is_ok()
    );

    let codes = auth
        .enable_totp(
            owner.id,
            &Proof::new(PASSWORD),
            &secret,
            &app_code(&auth, &secret),
            None,
        )
        .await
        .unwrap();
    assert_eq!(codes.len(), RECOVERY_CODES);
    assert!(
        codes
            .iter()
            .all(|c| c.len() == 11 && c.as_bytes()[5] == b'-')
    );
    let again = auth
        .enable_totp(
            owner.id,
            &Proof::new(PASSWORD),
            &secret,
            &app_code(&auth, &secret),
            None,
        )
        .await;
    assert_eq!(again.unwrap_err().kind(), ErrorKind::Conflict);

    // The password alone is not enough any more.
    let err = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), unauthenticated(TOTP_REQUIRED).to_string());
    let err = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD).code("123456"))
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), unauthenticated(WRONG_CODE).to_string());
    // A wrong password with a good code says nothing about the code.
    clock.advance(Duration::from_secs(30));
    let err = auth
        .sign_in(
            SignIn::new("max@example.com", "wrong horse battery staple")
                .code(app_code(&auth, &secret)),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        unauthenticated(WRONG_CREDENTIALS).to_string()
    );

    // The code of the app works once.
    clock.advance(Duration::from_secs(30));
    let code = app_code(&auth, &secret);
    auth.sign_in(SignIn::new("max@example.com", PASSWORD).code(code.clone()))
        .await
        .unwrap();
    let replay = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD).code(code))
        .await;
    assert_eq!(
        replay.unwrap_err().to_string(),
        unauthenticated(WRONG_CODE).to_string()
    );

    // So does each recovery code, whatever its case and dash.
    let messy = codes[0].to_uppercase().replace('-', " ");
    auth.sign_in(SignIn::new("max@example.com", PASSWORD).code(messy))
        .await
        .unwrap();
    assert!(
        auth.sign_in(SignIn::new("max@example.com", PASSWORD).code(codes[0].clone()))
            .await
            .is_err()
    );
    assert_eq!(
        auth.stores()
            .recovery_codes()
            .remaining(owner.id)
            .await
            .unwrap(),
        9
    );

    // New codes replace the old ones; the password alone does not make them.
    let err = auth
        .regenerate_recovery_codes(owner.id, &Proof::new(PASSWORD))
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), unauthenticated(TOTP_REQUIRED).to_string());
    let fresh = auth
        .regenerate_recovery_codes(owner.id, &Proof::new(PASSWORD).code(codes[2].clone()))
        .await
        .unwrap();
    assert!(
        auth.sign_in(SignIn::new("max@example.com", PASSWORD).code(codes[1].clone()))
            .await
            .is_err()
    );
    auth.sign_in(SignIn::new("max@example.com", PASSWORD).code(fresh[0].clone()))
        .await
        .unwrap();

    // Turned off with the password and a code, the password alone works again.
    assert!(
        auth.disable_totp(
            owner.id,
            &Proof::new("not the password").code(fresh[1].clone())
        )
        .await
        .is_err()
    );
    assert!(
        auth.disable_totp(owner.id, &Proof::new(PASSWORD))
            .await
            .is_err(),
        "a code too"
    );
    auth.disable_totp(owner.id, &Proof::new(PASSWORD).code(fresh[1].clone()))
        .await
        .unwrap();
    auth.sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    assert_eq!(
        auth.stores()
            .recovery_codes()
            .remaining(owner.id)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        auth.disable_totp(owner.id, &Proof::new(PASSWORD))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Conflict
    );
    let actions = actions(&auth).await;
    for a in [
        "user.totp_enable",
        "user.recovery_code_used",
        "user.recovery_codes_regenerate",
        "user.totp_disable",
    ] {
        assert!(actions.iter().any(|x| x == a), "{a} in {actions:?}");
    }
}

#[tokio::test]
async fn repeated_failures_lock_the_account_even_for_the_right_password() {
    let (_dir, clock, auth) = auth().await;
    auth.bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    for _ in 0..5 {
        let err = auth
            .sign_in(SignIn::new("max@example.com", "a wrong guess!!"))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Unauthenticated);
    }
    let locked = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap_err();
    assert_eq!(locked.kind(), ErrorKind::LimitExceeded);
    assert!(locked.to_string().contains("try again in 60 s"), "{locked}");
    assert!(matches!(
        auth.locked("max@example.com", None),
        Some(Locked::Account(_))
    ));
    assert!(
        actions(&auth)
            .await
            .iter()
            .any(|a| a == "user.sign_in_locked")
    );

    clock.advance(Duration::from_secs(61));
    auth.sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
}

/// A sign-in from an iPhone that kept `device`.
fn from_phone(device: Option<&str>) -> SignIn {
    let mut attempt = SignIn::new("max@example.com", PASSWORD);
    attempt.user_agent = Some(
        "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) Version/18.1 Safari/604.1".into(),
    );
    attempt.ip = Some("203.0.113.7".into());
    attempt.device = device.map(|d| Secret::new(d.to_owned()));
    attempt
}

#[tokio::test]
async fn a_device_is_recognised_until_it_is_revoked() {
    let (_dir, clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let ana = auth
        .create_user("ana@example.com", "Ana", Role::Developer, PASSWORD)
        .await
        .unwrap();
    let laptop = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    assert!(laptop.device.is_some());
    assert!(
        laptop.new_device.is_none(),
        "the first one surprises nobody"
    );

    let phone = auth.sign_in(from_phone(None)).await.unwrap();
    let token = phone.device.unwrap().expose().clone();
    assert!(token.starts_with(DEVICE_PREFIX));
    assert_eq!(phone.new_device.unwrap().name, "Safari on iPhone");
    // It signs nobody in.
    assert!(auth.authenticate(&token).await.is_err());

    // Known at its next sign-in: no other token, no other device.
    clock.advance(Duration::from_secs(3600));
    let again = auth.sign_in(from_phone(Some(&token))).await.unwrap();
    assert!(again.device.is_none() && again.new_device.is_none());
    let devices = auth.devices(owner.id).await.unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0].name, "Safari on iPhone", "the last used first");
    assert_eq!(devices[0].last_ip.as_deref(), Some("203.0.113.7"));
    assert!(devices[0].last_seen_at > devices[0].created_at);

    // The one of somebody else is not theirs.
    let mut hers = from_phone(Some(&token));
    hers.email = "ana@example.com".into();
    assert!(auth.sign_in(hers).await.unwrap().device.is_some());
    assert_eq!(auth.devices(ana.id).await.unwrap().len(), 1);
    let not_hers = auth.revoke_device(ana.id, devices[0].id).await;
    assert_eq!(not_hers.unwrap_err().kind(), ErrorKind::NotFound);

    // Revoked: both its sessions end, the laptop stays, and it is new again.
    assert_eq!(
        auth.revoke_device(owner.id, devices[0].id).await.unwrap(),
        2
    );
    assert!(auth.authenticate(phone.token.expose()).await.is_err());
    assert!(auth.authenticate(again.token.expose()).await.is_err());
    assert!(auth.authenticate(laptop.token.expose()).await.is_ok());
    assert_eq!(auth.devices(owner.id).await.unwrap().len(), 1);
    let back = auth.sign_in(from_phone(Some(&token))).await.unwrap();
    assert!(back.device.is_some() && back.new_device.is_some());
}

#[tokio::test]
async fn sessions_are_listed_and_ended_one_by_one() {
    let (_dir, _clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let ana = auth
        .create_user("ana@example.com", "Ana", Role::Admin, PASSWORD)
        .await
        .unwrap();
    let here = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    let phone = auth.sign_in(from_phone(None)).await.unwrap();
    let open = auth.sessions(owner.id).await.unwrap();
    assert_eq!(open.len(), 2);
    assert!(open.iter().all(|o| o.device.is_some()));

    // Of somebody else: not said to exist.
    let not_hers = auth.end_session(ana.id, phone.session.id).await;
    assert_eq!(not_hers.unwrap_err().kind(), ErrorKind::NotFound);
    auth.end_session(owner.id, phone.session.id).await.unwrap();
    assert!(auth.authenticate(phone.token.expose()).await.is_err());
    assert!(auth.authenticate(here.token.expose()).await.is_ok());
    let twice = auth.end_session(owner.id, phone.session.id).await;
    assert_eq!(twice.unwrap_err().kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn an_open_session_alone_does_not_change_what_protects_the_account() {
    let (_dir, clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let here = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    let elsewhere = auth.sign_in(from_phone(None)).await.unwrap();
    let secret = auth
        .begin_totp(owner.id)
        .await
        .unwrap()
        .secret
        .expose()
        .clone();
    let code = app_code(&auth, &secret);
    let stolen = auth
        .enable_totp(
            owner.id,
            &Proof::new("a wrong guess!!"),
            &secret,
            &code,
            None,
        )
        .await;
    assert_eq!(stolen.unwrap_err().kind(), ErrorKind::Unauthenticated);
    auth.enable_totp(
        owner.id,
        &Proof::new(PASSWORD),
        &secret,
        &code,
        Some(here.session.id),
    )
    .await
    .unwrap();
    assert!(auth.authenticate(here.token.expose()).await.is_ok());
    assert!(
        auth.authenticate(elsewhere.token.expose()).await.is_err(),
        "opened without a second factor"
    );

    // Guessing the password from a session is slowed down as a sign-in is.
    clock.advance(Duration::from_secs(30));
    for _ in 0..5 {
        let guess = auth
            .disable_totp(owner.id, &Proof::new("a wrong guess!!").code("000000"))
            .await;
        assert_eq!(guess.unwrap_err().kind(), ErrorKind::Unauthenticated);
    }
    let right = Proof::new(PASSWORD).code(app_code(&auth, &secret));
    let locked = auth.disable_totp(owner.id, &right).await;
    assert_eq!(locked.unwrap_err().kind(), ErrorKind::LimitExceeded);
    clock.advance(Duration::from_secs(61));
    let right = Proof::new(PASSWORD).code(app_code(&auth, &secret));
    auth.change_password(owner.id, &right, "a brand new passphrase", None)
        .await
        .unwrap();
}

#[tokio::test]
async fn whoever_lost_everything_gets_their_second_factor_reset() {
    let (_dir, _clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let by = || Actor::System("hostrixd".into());
    let off = auth.reset_totp(owner.id, by()).await;
    assert_eq!(off.unwrap_err().kind(), ErrorKind::Conflict);
    let session = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    let secret = auth
        .begin_totp(owner.id)
        .await
        .unwrap()
        .secret
        .expose()
        .clone();
    let code = app_code(&auth, &secret);
    auth.enable_totp(
        owner.id,
        &Proof::new(PASSWORD),
        &secret,
        &code,
        Some(session.session.id),
    )
    .await
    .unwrap();
    auth.reset_totp(owner.id, by()).await.unwrap();
    assert!(auth.authenticate(session.token.expose()).await.is_err());
    // The password is still asked, and is enough again.
    assert!(
        auth.sign_in(SignIn::new("max@example.com", "a wrong guess!!"))
            .await
            .is_err()
    );
    auth.sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    assert!(actions(&auth).await.iter().any(|a| a == "user.totp_reset"));
}

#[tokio::test]
async fn an_invitation_is_accepted_once_by_who_it_is_for() {
    let (_dir, clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let ana = auth
        .create_user("ana@example.com", "Ana", Role::Guest, PASSWORD)
        .await
        .unwrap();
    let ben = auth
        .create_user("ben@example.com", "Ben", Role::Guest, PASSWORD)
        .await
        .unwrap();
    let organizations = auth.stores().organizations();
    let acme = organizations.create("acme", "", None).await.unwrap().id;

    for role in [Role::Guest, Role::Owner] {
        let refused = auth.invite(acme, "ana@example.com", role, owner.id).await;
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::InvalidInput);
    }
    let (invitation, token) = auth
        .invite(acme, "Ana@Example.com", Role::Developer, owner.id)
        .await
        .unwrap();
    assert!(token.starts_with(invitations::INVITATION_PREFIX));
    assert_ne!(invitation.token_hash, token, "only its hash is kept");
    assert_eq!(auth.invitation(&token).await.unwrap(), invitation);
    assert_eq!(
        auth.invitation(&format!(" {token}\n")).await.unwrap(),
        invitation
    );
    for wrong in ["", "hxi_short", &token.replace("hxi_", "hxt_")] {
        let missing = auth.invitation(wrong).await.unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound, "{wrong}");
    }

    // Someone else holding the token gets nothing, and learns nothing.
    let other = auth.accept_invitation(&token, &ben).await.unwrap_err();
    assert_eq!(other.kind(), ErrorKind::NotFound);
    assert!(organizations.members(acme).await.unwrap().is_empty());
    // An account exists for that address: it is not made again.
    let again = auth.join(&token, "Ana", PASSWORD).await.unwrap_err();
    assert_eq!(again.kind(), ErrorKind::Conflict);

    let (_, given) = auth.accept_invitation(&token, &ana).await.unwrap();
    assert_eq!((given.user, given.role), (ana.id, Role::Developer));
    assert_eq!(given.created_by, Some(owner.id));
    let used = auth.accept_invitation(&token, &ana).await.unwrap_err();
    assert_eq!(used.kind(), ErrorKind::NotFound);

    // After seven days it is too late.
    let (_, late) = auth
        .invite(acme, "ben@example.com", Role::Viewer, owner.id)
        .await
        .unwrap();
    clock.advance(Duration::from_secs(7 * 24 * 3600 + 1));
    assert!(auth.accept_invitation(&late, &ben).await.is_err());
}

#[tokio::test]
async fn someone_without_an_account_joins_with_their_invitation() {
    let (_dir, _clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let organizations = auth.stores().organizations();
    let mut acme = organizations.create("acme", "", None).await.unwrap();
    let invite = |email: &'static str| {
        let auth = auth.clone();
        async move {
            let made = auth.invite(acme.id, email, Role::Viewer, owner.id).await;
            made.unwrap().1
        }
    };
    let token = invite("cy@example.com").await;

    // The password follows the policy; a refusal uses nothing.
    assert!(auth.join(&token, "Cy", "short").await.is_err());
    assert!(
        auth.stores()
            .users()
            .by_email("cy@example.com")
            .await
            .is_err()
    );
    let (_, cy, given) = auth.join(&token, "Cy", PASSWORD).await.unwrap();
    assert_eq!(
        (cy.email.as_str(), cy.role),
        ("cy@example.com", Role::Guest)
    );
    assert_eq!((given.user, given.role), (cy.id, Role::Viewer));
    assert!(auth.join(&token, "Cy", PASSWORD).await.is_err(), "used");
    // The account signs in like any other.
    let opened = auth.sign_in(SignIn::new("cy@example.com", PASSWORD)).await;
    assert_eq!(opened.unwrap().session.user, cy.id);

    // No room left: no account is made for nothing.
    acme.max_members = Some(1);
    organizations.update(acme.clone()).await.unwrap();
    let token = invite("dee@example.com").await;
    let full = auth.join(&token, "Dee", PASSWORD).await.unwrap_err();
    assert_eq!(full.kind(), ErrorKind::Conflict);
    assert!(
        auth.stores()
            .users()
            .by_email("dee@example.com")
            .await
            .is_err()
    );
    assert!(auth.invitation(&token).await.is_ok(), "it still waits");
}

/// Who holds an invitation may make the account of an address that is not
/// theirs: the one the provider vouches for takes it back.
#[tokio::test]
async fn an_address_goes_to_who_proves_it() {
    let (_dir, _clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let organizations = auth.stores().organizations();
    let acme = organizations.create("acme", "", None).await.unwrap();
    let invited = auth.invite(acme.id, "cy@example.com", Role::Viewer, owner.id);
    let (_, token) = invited.await.unwrap();
    let (_, cy, _) = auth.join(&token, "Not Cy", PASSWORD).await.unwrap();
    let open = auth.sign_in(SignIn::new("cy@example.com", PASSWORD)).await;
    let open = open.unwrap();
    let key = auth.make_token(cy.id, "mine", None, services::Limits::default());
    let key = key.await.unwrap();

    let proven = |subject: &str, email: &str| identities::ProvenIdentity {
        issuer: "https://idp.example.com".into(),
        subject: subject.into(),
        email: Some(email.into()),
    };
    let real = proven("cy", "cy@example.com");
    let session = auth.sign_in_as(&real, SignIn::new("", "")).await.unwrap();
    assert_eq!(session.session.user, cy.id);
    // Whoever made the account is out, by every way.
    assert!(auth.authenticate(open.token.expose()).await.is_err());
    assert!(auth.authenticate(key.token.expose()).await.is_err());
    let again = auth.sign_in(SignIn::new("cy@example.com", PASSWORD)).await;
    assert_eq!(again.unwrap_err().kind(), ErrorKind::Unauthenticated);
    assert!(auth.authenticate(session.token.expose()).await.is_ok());
    assert!(actions(&auth).await.contains(&"user.address_proved".into()));

    // An account that an admin made keeps its password.
    let kept = auth.sign_in(SignIn::new("max@example.com", PASSWORD)).await;
    let max = proven("max", "max@example.com");
    auth.sign_in_as(&max, SignIn::new("", "")).await.unwrap();
    let kept = kept.unwrap().token;
    assert!(auth.authenticate(kept.expose()).await.is_ok());
}

#[tokio::test]
async fn an_invitation_is_worth_what_its_author_still_may_give() {
    let (_dir, _clock, auth) = auth().await;
    auth.bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let ana = auth
        .create_user("ana@example.com", "Ana", Role::Admin, PASSWORD)
        .await
        .unwrap();
    let organizations = auth.stores().organizations();
    let acme = organizations.create("acme", "", None).await.unwrap();
    let invited = auth.invite(acme.id, "cy@example.com", Role::Admin, ana.id);
    let (_, token) = invited.await.unwrap();
    assert!(auth.invitation(&token).await.is_ok());
    let mut ana = auth.stores().users().get(ana.id).await.unwrap();
    ana.role = Role::Viewer;
    auth.stores().users().update(ana).await.unwrap();
    assert!(auth.invitation(&token).await.is_err());
    assert!(auth.join(&token, "Cy", PASSWORD).await.is_err());
}

#[test]
fn those_who_try_at_once_try_no_more_than_the_others() {
    let throttle = throttle::Throttle::default();
    let now = chrono::Utc::now();
    let begin = |email: &str, ip: &str| throttle.begin(email, Some(ip), now);
    let held: Vec<_> = (0..5)
        .map(|n| begin("max@example.com", &format!("203.0.113.{n}")).unwrap())
        .collect();
    let busy = begin("max@example.com", "203.0.113.9").unwrap_err();
    assert!(matches!(busy, Locked::Account(_)), "{busy:?}");
    drop(held);
    assert!(begin("max@example.com", "203.0.113.9").is_ok());

    // One line in IPv6 is one address, however it writes it.
    let mut held = Vec::new();
    for n in 0..20 {
        held.push(
            begin(
                &format!("u{n}@example.com"),
                &format!("2001:db8:1:2::{n:x}"),
            )
            .unwrap(),
        );
    }
    let busy = begin("max@example.com", "2001:db8:1:2:ffff::1").unwrap_err();
    assert!(matches!(busy, Locked::Address(_)), "{busy:?}");
    assert!(begin("max@example.com", "2001:db8:1:3::1").is_ok());
    let v4: Vec<_> = (0..20)
        .map(|n| begin(&format!("v{n}@example.com"), "198.51.100.4").unwrap())
        .collect();
    assert!(begin("max@example.com", "::ffff:198.51.100.4").is_err());
    drop(v4);
}

/// Someone who fails on purpose does not lock out who signs in from a device
/// that is known.
#[tokio::test]
async fn a_known_device_is_not_locked_with_the_account() {
    let (_dir, _clock, auth) = auth().await;
    auth.bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let phone = auth.sign_in(from_phone(None)).await.unwrap();
    let device = phone.device.unwrap().expose().clone();
    for _ in 0..5 {
        let wrong = SignIn::new("max@example.com", "a wrong guess!!");
        assert!(auth.sign_in(wrong).await.is_err());
    }
    let locked = auth.sign_in(SignIn::new("max@example.com", PASSWORD)).await;
    assert_eq!(locked.unwrap_err().kind(), ErrorKind::LimitExceeded);
    auth.sign_in(from_phone(Some(&device))).await.unwrap();
    // Its own failures count.
    for _ in 0..5 {
        let mut wrong = from_phone(Some(&device));
        wrong.password = Secret::new("a wrong guess!!".to_owned());
        assert!(auth.sign_in(wrong).await.is_err());
    }
    let locked = auth.sign_in(from_phone(Some(&device))).await;
    assert_eq!(locked.unwrap_err().kind(), ErrorKind::LimitExceeded);
}

#[tokio::test]
async fn a_service_account_signs_with_keys_that_end_and_signs_in_nowhere() {
    let (_dir, clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let services = auth.stores().services();
    for wrong in ["", "CI", "-ci", "ci-", "c i", &"c".repeat(41)] {
        let made = services.create(wrong, "", Role::Guest, None).await;
        assert_eq!(made.unwrap_err().kind(), ErrorKind::InvalidInput, "{wrong}");
    }
    let (account, ci) = services
        .create("ci", " Deploys. ", Role::Developer, Some(owner.id))
        .await
        .unwrap();
    assert_eq!(account.description, "Deploys.");
    let twice = services.create("ci", "", Role::Guest, None).await;
    assert_eq!(twice.unwrap_err().kind(), ErrorKind::Conflict);

    // No password is its own, and a provider that vouches for its address
    // signs nobody in.
    let tried = auth.sign_in(SignIn::new(&ci.email, "none")).await;
    assert_eq!(tried.unwrap_err().kind(), ErrorKind::Unauthenticated);
    let someone = identities::ProvenIdentity {
        issuer: "https://idp.example.com".into(),
        subject: "p1".into(),
        email: Some(ci.email.clone()),
    };
    let tried = auth.sign_in_as(&someone, SignIn::new("", "")).await;
    let why = tried.unwrap_err().to_string();
    assert!(why.contains("service account"), "{why}");

    let key = auth
        .make_token(ci.id, "main", Some(hours(24)), services::Limits::default())
        .await
        .unwrap();
    let who = auth.authenticate(key.token.expose()).await.unwrap();
    assert!(who.service && who.user.id == ci.id);
    let access = hostrix_permissions::Access::new(who.user.role, Vec::new()).less(who.barriers);
    use hostrix_permissions::Permission;
    assert!(access.somewhere(Permission::Deploy));
    assert!(!access.somewhere(Permission::ManageOwnTokens));
    clock.advance(hours(24));
    assert!(auth.authenticate(key.token.expose()).await.is_err());

    // Gone with everything it had.
    let key = auth
        .make_token(ci.id, "next", None, services::Limits::default())
        .await
        .unwrap();
    services.delete(ci.id).await.unwrap();
    assert!(auth.authenticate(key.token.expose()).await.is_err());
    assert!(services.list().await.unwrap().is_empty());
    services
        .create("ci", "", Role::Guest, None)
        .await
        .expect("the name is free again");
}

#[tokio::test]
async fn a_token_keeps_to_its_limits_even_once_the_thing_is_gone() {
    use hostrix_permissions::{Access, Permission, Place, Scope};
    let (_dir, clock, auth) = auth().await;
    let owner = auth
        .bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let new = hostrix_database::stores::NewApp::new;
    let shop = auth.stores().apps().create(new("shop")).await.unwrap().id;
    let blog = auth.stores().apps().create(new("blog")).await.unwrap().id;
    let limits = services::Limits {
        role: Some(Role::Developer),
        on: Some(Scope::App(shop)),
    };
    let token = auth
        .make_token(owner.id, "shop", None, limits)
        .await
        .unwrap();
    let access = async || {
        let who = auth.authenticate(token.token.expose()).await.unwrap();
        Access::new(who.user.role, Vec::new()).less(who.barriers)
    };
    let held = access().await;
    assert!(held.allows(Permission::Deploy, &Place::app(shop)));
    assert!(!held.allows(Permission::Deploy, &Place::app(blog)));
    assert!(!held.allows(Permission::DeleteApps, &Place::app(shop)));
    auth.stores().apps().delete(shop).await.unwrap();
    assert!(!access().await.allows(Permission::Deploy, &Place::app(blog)));

    // A name taken leaves no limit without its token.
    let taken = auth.make_token(owner.id, "shop", None, limits).await;
    assert_eq!(taken.unwrap_err().kind(), ErrorKind::Conflict);

    // Those revoked are forgotten after a while, those in use never.
    let other = auth.create_token(owner.id, "other", None).await.unwrap();
    auth.revoke_token(owner.id, other.record.id).await.unwrap();
    let tokens = auth.stores().tokens();
    assert_eq!(tokens.purge(auth.now()).await.unwrap(), 0);
    clock.advance(hours(1));
    assert_eq!(tokens.purge(auth.now()).await.unwrap(), 1);
    assert_eq!(tokens.of_user(owner.id).await.unwrap().len(), 1);
    assert!(tokens.limit(token.record.id).await.unwrap().is_some());
}

#[tokio::test]
async fn a_program_proved_elsewhere_gets_a_key_of_an_hour() {
    let (_dir, clock, auth) = auth().await;
    let (_, ci) = auth
        .stores()
        .services()
        .create("ci", "", Role::Developer, None)
        .await
        .unwrap();
    let issuer = "https://ci.example.com";
    auth.trust(ci.id, issuer, "repo:acme/shop:*", "hostrix", None)
        .await
        .unwrap();
    let again = auth
        .trust(ci.id, issuer, "repo:acme/shop:*", "hostrix", None)
        .await;
    assert_eq!(again.unwrap_err().kind(), ErrorKind::Conflict);
    assert!(auth.trusts_issuer("ci", issuer).await.unwrap());
    assert!(!auth.trusts_issuer("ci", "https://b.example").await.unwrap());
    assert!(!auth.trusts_issuer("nobody", issuer).await.unwrap());

    let who = services::ProvenProgram {
        issuer: issuer.into(),
        subject: "repo:acme/shop:ref:refs/heads/main".into(),
        audiences: vec!["hostrix".into()],
    };
    let key = auth.act_as("ci", &who, Some("203.0.113.9")).await.unwrap();
    let signed = auth.authenticate(key.token.expose()).await.unwrap();
    assert_eq!(signed.user.id, ci.id);
    // Twice at once: two keys.
    auth.act_as("ci", &who, None).await.unwrap();
    clock.advance(hours(1));
    assert!(auth.authenticate(key.token.expose()).await.is_err());

    let refused = async |name: &str, who: &services::ProvenProgram| {
        let refused = auth.act_as(name, who, None).await.unwrap_err();
        assert_eq!(refused.to_string(), {
            unauthenticated(services::NOT_TRUSTED).to_string()
        });
    };
    refused("nobody", &who).await;
    let mut other = who.clone();
    other.subject = "repo:evil/shop:ref:refs/heads/main".into();
    refused("ci", &other).await;
    let mut other = who.clone();
    other.audiences = vec!["cloud".into()];
    refused("ci", &other).await;
    let mut other = who;
    other.issuer = "https://evil.example.com".into();
    refused("ci", &other).await;
    let written = actions(&auth).await;
    let count = |name: &str| written.iter().filter(|a| *a == name).count();
    assert_eq!(count("service.exchange"), 2);
    assert_eq!(count("service.exchange_failed"), 4);
}

#[tokio::test]
async fn the_rules_are_read_at_each_request_and_can_be_suspended() {
    let (_dir, _clock, auth) = auth().await;
    auth.bootstrap_owner("max@example.com", "Max", PASSWORD)
        .await
        .unwrap();
    let session = auth
        .sign_in(SignIn::new("max@example.com", PASSWORD))
        .await
        .unwrap();
    let token = session.token.expose();
    let home = Some("203.0.113.9".parse().unwrap());
    let away = Some("198.51.100.7".parse().unwrap());
    let rules = auth.stores().rules();
    let set = async |name: &str, content: serde_json::Value| {
        rules
            .set(name, true, content.to_string(), None)
            .await
            .unwrap()
    };
    set(
        "home",
        serde_json::json!({ "name": "home", "networks": ["203.0.113.0/24"] }),
    )
    .await;
    assert!(auth.admit(token, home).await.unwrap().barriers.is_empty());
    let refused = auth.admit(token, away).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
    assert!(refused.to_string().contains("not from 198.51.100.7"));
    // Still theirs, to sign out.
    assert!(auth.authenticate(token).await.is_ok());

    // On some things only: the rest goes on.
    let fewer = serde_json::json!({
        "name": "home", "networks": ["203.0.113.0/24"], "permissions": ["delete_apps"],
    });
    assert_eq!(set("home", fewer).await.id, 1, "in place of the first");
    assert_eq!(auth.admit(token, away).await.unwrap().barriers.len(), 1);

    // One not understood closes, until it is suspended.
    set(
        "later",
        serde_json::json!({ "name": "later", "moon": "full" }),
    )
    .await;
    let refused = auth.admit(token, home).await.unwrap_err();
    assert!(refused.to_string().contains("not understood"), "{refused}");
    assert_eq!(rules.suspend().await.unwrap(), 2);
    assert_eq!(rules.suspend().await.unwrap(), 0);
    assert!(auth.admit(token, away).await.unwrap().barriers.is_empty());
    assert!(rules.remove("later").await.unwrap());
    assert!(!rules.remove("later").await.unwrap());
}

#[tokio::test]
async fn the_link_of_the_first_account_works_for_a_day_and_is_kept_hashed() {
    use std::os::unix::fs::PermissionsExt as _;

    let (dir, clock, auth) = auth().await;
    let kept = dir.path().join("secrets/first-account.json");
    let link = setup::FirstAccount::new(kept.clone());
    let token = link.make(auth.now()).unwrap();
    let written = std::fs::read_to_string(&kept).unwrap();
    assert!(!written.contains(&token) && written.contains(&token_hash(&token)));
    let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    assert!(auth.first_account(&link, "hxf_x").await.is_err());
    auth.first_account(&link, &token).await.unwrap();
    clock.advance(hours(24));
    let late = auth.first_account(&link, &token).await.unwrap_err();
    assert_eq!(late.kind(), ErrorKind::NotFound);

    // Two people come at once with the same: one account.
    let token = link.make(auth.now()).unwrap();
    let make = |email: &'static str| auth.make_first_account(&link, &token, email, "Max", PASSWORD);
    let (a, b) = tokio::join!(make("a@example.com"), make("b@example.com"));
    assert!(a.is_ok() != b.is_ok(), "{a:?} {b:?}");
    assert_eq!(auth.stores().users().list().await.unwrap().len(), 1);
}
