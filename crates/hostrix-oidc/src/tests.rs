#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use hostrix_core::clock::{Clock, ManualClock};
use serde_json::{Value, json};

use super::*;
use crate::testing::{Provider, SigningKey, fields};

fn settings(provider: &Provider) -> Settings {
    Settings {
        issuer: provider.issuer.clone(),
        name: "Acme".to_owned(),
        client_id: "hostrix".to_owned(),
        client_secret: Some(Secret::new("s3cret: é".to_owned())),
        redirect_uri: "https://hostrix.example.com/".to_owned(),
        trust_email: false,
    }
}

async fn ready() -> (Provider, SignOn, ManualClock) {
    let provider = Provider::start().await;
    let clock = ManualClock::at(Clock::now(&SystemClock));
    let sign_on = SignOn::new(settings(&provider), Arc::new(clock.clone())).unwrap();
    (provider, sign_on, clock)
}

fn returned((state, code): (String, String)) -> Returned {
    Returned {
        state,
        code: Secret::new(code),
    }
}

async fn sign_in(provider: &Provider, sign_on: &SignOn) -> HostrixResult<Identity> {
    let started = sign_on.start(None).await?;
    let back = returned(provider.sign_in(&started.url));
    sign_on.finish(started.ticket.expose(), Some(&back)).await
}

#[tokio::test]
async fn someone_signs_in_with_the_provider() {
    let (provider, sign_on, _) = ready().await;
    let started = sign_on.start(Some("192.0.2.1")).await.unwrap();
    let asked = fields(&started.url);
    assert_eq!(asked["redirect_uri"], "https://hostrix.example.com/");
    assert_eq!(asked["scope"], "openid email");
    assert!(
        !started.url.contains(started.ticket.expose().as_str()),
        "the ticket stays in the browser"
    );

    let back = returned(provider.sign_in(&started.url));
    let who = sign_on
        .finish(started.ticket.expose(), Some(&back))
        .await
        .unwrap();
    assert_eq!(who.subject, "person-1");
    assert_eq!(who.issuer, provider.issuer);
    assert_eq!(who.email.as_deref(), Some("max@example.com"));
    // The secret is sent as a client does, each part encoded.
    let sent = provider.said.lock().unwrap().asked.last().unwrap().clone();
    let basic = STANDARD.encode("hostrix:s3cret%3A+%C3%A9");
    assert!(sent.1.contains(&basic), "{}", sent.1);
    assert!(!sent.2.contains("s3cret"), "{}", sent.2);

    // The ticket still says who, for a second factor, until it is done.
    let again = sign_on.finish(started.ticket.expose(), None).await.unwrap();
    assert_eq!(again, who);
    sign_on.forget(started.ticket.expose());
    assert!(sign_on.finish(started.ticket.expose(), None).await.is_err());
}

#[tokio::test]
async fn an_answer_is_for_the_browser_that_asked_and_for_once() {
    let (provider, sign_on, clock) = ready().await;
    let mine = sign_on.start(None).await.unwrap();
    let theirs = sign_on.start(None).await.unwrap();
    let their_answer = returned(provider.sign_in(&theirs.url));
    // An address someone else sends does not sign this browser in as them.
    let error = sign_on
        .finish(mine.ticket.expose(), Some(&their_answer))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unauthenticated);
    assert!(
        sign_on
            .finish("unknown", Some(&their_answer))
            .await
            .is_err()
    );
    assert!(sign_on.finish(mine.ticket.expose(), None).await.is_err());
    // Neither attempt is lost for it.
    let my_answer = returned(provider.sign_in(&mine.url));
    sign_on
        .finish(mine.ticket.expose(), Some(&my_answer))
        .await
        .unwrap();

    // Refused by the provider: over, even with a right answer after.
    let mut wrong = their_answer.clone();
    wrong.code = Secret::new("spent".to_owned());
    let ticket = theirs.ticket.expose();
    assert!(sign_on.finish(ticket, Some(&wrong)).await.is_err());
    assert!(sign_on.finish(ticket, Some(&their_answer)).await.is_err());

    let late = sign_on.start(None).await.unwrap();
    let answer = returned(provider.sign_in(&late.url));
    clock.advance(Duration::from_secs(60 * ATTEMPT_MINUTES.unsigned_abs()));
    assert!(
        sign_on
            .finish(late.ticket.expose(), Some(&answer))
            .await
            .is_err()
    );
    assert!(sign_on.attempts().is_empty());
}

#[tokio::test]
async fn one_address_does_not_take_all_the_room() {
    let (provider, sign_on, _) = ready().await;
    let other = sign_on.start(Some("192.0.2.2")).await.unwrap();
    for _ in 0..MAX_ATTEMPTS_PER_ADDRESS + 5 {
        sign_on.start(Some("192.0.2.1")).await.unwrap();
    }
    assert_eq!(sign_on.attempts().len(), MAX_ATTEMPTS_PER_ADDRESS + 1);
    let back = returned(provider.sign_in(&other.url));
    sign_on
        .finish(other.ticket.expose(), Some(&back))
        .await
        .unwrap();
}

#[tokio::test]
async fn an_id_token_must_be_right_in_everything() {
    let (provider, sign_on, _) = ready().await;
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    for (claims, why) in [
        (json!({ "iss": "https://evil.example" }), "another issuer"),
        (json!({ "aud": "other" }), "another client"),
        (json!({ "aud": ["hostrix", "other"] }), "another client"),
        (json!({ "azp": "other" }), "another client"),
        (json!({ "nonce": "other" }), "another sign-in"),
        (json!({ "nonce": null }), "another sign-in"),
        (json!({ "exp": now - 120 }), "is over"),
        (json!({ "iat": now + 600 }), "is of later"),
        (json!({ "sub": "" }), "does not say who"),
    ] {
        provider.said.lock().unwrap().claims = claims.clone();
        let error = sign_in(&provider, &sign_on).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unauthenticated, "{claims}");
        assert!(error.to_string().contains(why), "{claims}: {error}");
    }
    provider.said.lock().unwrap().claims = json!({ "aud": ["hostrix", "other"], "azp": "hostrix" });
    sign_in(&provider, &sign_on).await.unwrap();
}

#[tokio::test]
async fn only_an_address_that_was_verified_counts() {
    let (provider, sign_on, _) = ready().await;
    let mut trusting = settings(&provider);
    trusting.trust_email = true;
    let trusting = SignOn::new(trusting, Arc::new(SystemClock)).unwrap();
    for unverified in [
        json!({ "email_verified": false }),
        json!({ "email_verified": null }),
    ] {
        provider.said.lock().unwrap().claims = unverified;
        assert_eq!(sign_in(&provider, &sign_on).await.unwrap().email, None);
        let who = sign_in(&provider, &trusting).await.unwrap();
        assert_eq!(who.email.as_deref(), Some("max@example.com"));
    }

    // Given apart, of the same person.
    provider.said.lock().unwrap().claims = json!({ "email": null, "email_verified": null });
    let info =
        |sub: &str| json!({ "sub": sub, "email": "m@example.com", "email_verified": "true" });
    provider.said.lock().unwrap().info = info("person-1");
    let who = sign_in(&provider, &sign_on).await.unwrap();
    assert_eq!(who.email.as_deref(), Some("m@example.com"));
    provider.said.lock().unwrap().info = info("person-2");
    assert!(sign_in(&provider, &sign_on).await.is_err());
    provider.said.lock().unwrap().info = json!([]);
    assert_eq!(sign_in(&provider, &sign_on).await.unwrap().email, None);
}

#[tokio::test]
async fn a_provider_may_change_its_keys() {
    let (provider, sign_on, clock) = ready().await;
    sign_in(&provider, &sign_on).await.unwrap();
    provider.said.lock().unwrap().key = SigningKey::new("k2");
    // Not asked again at each token that names an unknown key.
    assert!(sign_in(&provider, &sign_on).await.is_err());
    clock.advance(Duration::from_secs(60));
    sign_in(&provider, &sign_on).await.unwrap();

    // Another key under the same name signs nothing.
    provider.said.lock().unwrap().key = SigningKey::new("k2");
    let error = sign_in(&provider, &sign_on).await.unwrap_err();
    assert!(error.to_string().contains("not signed"), "{error}");
}

#[tokio::test]
async fn a_provider_must_be_the_one_configured() {
    let provider = Provider::start().await;
    let asks = async |discovery: Value| {
        provider.said.lock().unwrap().discovery = discovery;
        let sign_on = SignOn::new(settings(&provider), Arc::new(SystemClock)).unwrap();
        sign_on.start(None).await.unwrap_err().to_string()
    };
    let error = asks(json!({ "issuer": "https://other.example" })).await;
    assert!(error.contains("https://other.example"), "{error}");
    let error = asks(json!({ "token_endpoint": "http://example.com/token" })).await;
    assert!(error.contains("not https://"), "{error}");

    // One that takes the secret in the form only.
    provider.said.lock().unwrap().discovery =
        json!({ "token_endpoint_auth_methods_supported": ["client_secret_post"] });
    let sign_on = SignOn::new(settings(&provider), Arc::new(SystemClock)).unwrap();
    sign_in(&provider, &sign_on).await.unwrap();
    let sent = provider
        .said
        .lock()
        .unwrap()
        .asked
        .last()
        .unwrap()
        .2
        .clone();
    assert_eq!(fields(&sent)["client_secret"], "s3cret: é");

    let mut plain = settings(&provider);
    plain.issuer = "http://accounts.example.com".to_owned();
    assert!(SignOn::new(plain, Arc::new(SystemClock)).is_err());
}

#[test]
fn signatures_are_checked() {
    let key = SigningKey::new("k");
    let keys: Keys = serde_json::from_value(json!({ "keys": [key.public()] })).unwrap();
    let claims = json!({ "iss": "i", "sub": "s", "aud": "c", "exp": 2, "iat": 1 });
    let token = key.sign(&claims);
    assert_eq!(keys.verify(&token).unwrap().sub, "s");

    let parts: Vec<&str> = token.split('.').collect();
    let encode = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let mut other = claims.clone();
    other["sub"] = json!("admin");
    let none = encode(json!({ "alg": "none" }));
    let shared = encode(json!({ "alg": "HS256", "kid": "k" }));
    let critical = encode(json!({ "alg": "ES256", "kid": "k", "crit": ["b64"] }));
    for forged in [
        format!("{}.{}.{}", parts[0], encode(other), parts[2]),
        format!("{none}.{}.", parts[1]),
        format!("{none}.{}.{}", parts[1], parts[2]),
        format!("{shared}.{}.{}", parts[1], parts[2]),
        format!("{critical}.{}.{}", parts[1], parts[2]),
        format!("{token}.{}", parts[2]),
        format!("{}.{}", parts[1], parts[2]),
        SigningKey::new("k").sign(&claims),
        String::new(),
    ] {
        assert!(keys.verify(&forged).is_err(), "{forged}");
    }
    let mut encryption = key.public();
    encryption["use"] = json!("enc");
    let keys: Keys = serde_json::from_value(json!({ "keys": [encryption] })).unwrap();
    assert!(
        keys.verify(&token).is_err(),
        "a key to encrypt signs nothing"
    );
}

/// The example of RFC 7515, appendix A.2: RSA, as most providers sign.
#[test]
fn rs256_as_the_rfc_shows_it() {
    let keys: Keys = serde_json::from_value(json!({ "keys": [{
        "kty": "RSA", "e": "AQAB",
        "n": "ofgWCuLjybRlzo0tZWJjNiuSfb4p4fAkd_wWJcyQoTbji9k0l8W26mPddxHmfHQp-Vaw-4qPCJrcS2mJPMEzP1Pt0Bm4d4QlL-yRT-SFd2lZS-pCgNMsD1W_YpRPEwOWvG6b32690r2jZ47soMZo9wGzjb_7OMg0LOL-bSf63kpaSHSXndS5z5rexMdbBYUsLA9e-KXBdQOS-UTo7WTBEMa2R2CapHg665xsmtdVMTBQY4uDZlxvb3qCo5ZwKh9kG4LT6_I5IhlJH7aGhyxXFvUK-DWNmoudF8NAco9_h9iaGNj8q2ethFkMLs91kzk2PAcDTW9gb54h4FRWyuXpoQ"
    }] }))
    .unwrap();
    let header = "eyJhbGciOiJSUzI1NiJ9";
    let claims = "eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFtcGxlLmNvbS9pc19yb290Ijp0cnVlfQ";
    let signature = decoded_signature(
        "cC4hiUPoj9Eetdgtv3hF80EGrhuB__dzERat0XF9g2VtQgr9PJbu3XOiZj5RZmh7AAuHIm4Bh-0Qc_lF5YKt_O8W2Fp5jujGbds9uJdbF9CUAr7t1dnZcAcQjbKBYNX4BAynRFdiuB--f_nZLgrnbyTyWzO75vRK5h6xBArLIARNPvkSjtQBMHlb1L07Qe7K0GarZRmB_eSN9383LcOLn6_dO--xi12jzDwusC-eOkHWEsqtFZESc6BfI7noOPqvhJ1phCnvWh6IeYI2w9QOYEUipUTI8np6LbgGY9Fs98rqVt5AXLIhWkWywlVmtVrBp0igcN_IoypGlUPQGe77Rw",
    );
    assert!(keys.signs(header, &format!("{header}.{claims}"), &signature));
    assert!(!keys.signs(header, &format!("{header}.{claims}A"), &signature));
}

fn decoded_signature(text: &str) -> Vec<u8> {
    URL_SAFE_NO_PAD.decode(text).unwrap()
}

#[tokio::test]
async fn a_program_is_who_its_issuer_signs_it_is() {
    use crate::workload::{Workloads, check_issuer, issuer_of};
    let provider = Provider::start().await;
    let clock = ManualClock::at(Clock::now(&SystemClock));
    let workloads = Workloads::new(Arc::new(clock.clone())).unwrap();
    // GitHub Actions has no address to sign in at.
    provider.said.lock().unwrap().discovery = json!({
        "authorization_endpoint": null, "token_endpoint": null, "userinfo_endpoint": null,
    });
    let token = |over: Value| {
        let now = clock.now().timestamp();
        let mut claims = json!({
            "iss": provider.issuer, "sub": "repo:acme/shop:ref:refs/heads/main",
            "aud": "hostrix", "iat": now, "exp": now + 300,
        });
        for (key, value) in over.as_object().unwrap() {
            claims[key] = value.clone();
        }
        provider.said.lock().unwrap().key.sign(&claims)
    };
    let good = token(json!({}));
    assert_eq!(issuer_of(&good).unwrap(), provider.issuer);
    let who = workloads.verify(&provider.issuer, &good).await.unwrap();
    assert_eq!(who.subject, "repo:acme/shop:ref:refs/heads/main");
    assert_eq!(who.audiences, ["hostrix"]);
    let both = token(json!({ "aud": ["cloud", "hostrix"] }));
    let who = workloads.verify(&provider.issuer, &both).await.unwrap();
    assert_eq!(who.audiences, ["cloud", "hostrix"]);

    let now = clock.now().timestamp();
    for (over, why) in [
        (json!({ "exp": now - 120 }), "is over"),
        (json!({ "iat": now + 600 }), "is of later"),
        (json!({ "sub": "" }), "does not say who"),
        (json!({ "aud": [] }), "for whom"),
        (json!({ "iss": "https://other.example" }), "another issuer"),
    ] {
        let token = token(over);
        let refused = workloads.verify(&provider.issuer, &token).await;
        let refused = refused.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Unauthenticated);
        assert!(refused.to_string().contains(why), "{refused}");
    }

    // Signed by another key: refused; by the next key of the issuer, taken
    // once its keys are read again.
    let forged = crate::testing::SigningKey::new("k2");
    provider.said.lock().unwrap().key = forged;
    let next = token(json!({}));
    assert!(workloads.verify(&provider.issuer, &next).await.is_err());
    clock.advance(Duration::from_secs(61));
    workloads.verify(&provider.issuer, &next).await.unwrap();

    assert!(issuer_of("not.a.token").is_err());
    assert!(check_issuer("http://ci.example.com").is_err());
    assert!(check_issuer("https://ci.example.com").is_ok());
    let refused = workloads.verify("http://ci.example.com", &next).await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::InvalidInput);
}
