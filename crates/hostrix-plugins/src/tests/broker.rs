use std::collections::BTreeMap;

use hostrix_config::GivenSettings;
use hostrix_core::error::ErrorKind;
use hostrix_core::net::public;
use hostrix_core::secret::Secret;
use hostrix_plugin_protocol::{Ask, MAX_BODY, Manifest, Method, Package};
use hostrix_update::{Keys, ReleaseKey};
use reqwest::header::HeaderMap;
use serde_json::{Value, json};

use super::{TOKEN, USER, pack, pushover};
use crate::broker::{Grants, WebAnswer};

fn manifest(https: Value, secrets: Value) -> Manifest {
    let mut description = pushover("1.0.0");
    description["permissions"]["https"] = https;
    description["permissions"]["secrets"] = secrets;
    let (key, _) = ReleaseKey::generate().unwrap();
    let (bytes, _) = pack(&description, &key, "");
    let keys = Keys::parse(&[key.public()]).unwrap();
    Package::open(&bytes, &keys).unwrap().manifest
}

fn given() -> GivenSettings {
    let secret = |name: &str, text: &str| (name.to_owned(), Secret::new(text.to_owned()));
    GivenSettings {
        secrets: [secret("token", TOKEN), secret("user", USER)].into(),
        hosts: [("server".to_owned(), "ntfy.example.org".to_owned())].into(),
        ..GivenSettings::default()
    }
}

/// `api.example.org` with the secret `token` in `place`, and
/// `other.example.org` without any.
fn granted(place: Value) -> Grants {
    let mut secret = json!({"name": "token", "host": "api.example.org"});
    secret
        .as_object_mut()
        .unwrap()
        .extend(place.as_object().unwrap().clone());
    let manifest = manifest(
        json!([{"host": "api.example.org", "methods": ["GET", "POST"]},
               {"host": "other.example.org", "methods": ["POST"]},
               {"host": "$server", "methods": ["PUT"]}]),
        json!([secret]),
    );
    Grants::new(&manifest, &given()).unwrap()
}

fn ask(method: Method, host: &str, path: &str, body: &str) -> Ask {
    Ask {
        method,
        host: host.into(),
        path: path.into(),
        headers: BTreeMap::new(),
        body: body.into(),
    }
}

fn post(path: &str, body: &str) -> Ask {
    ask(Method::Post, "api.example.org", path, body)
}

fn body_of(grants: &Grants, ask: &Ask) -> String {
    String::from_utf8(grants.prepare(ask).unwrap().body).unwrap()
}

#[test]
fn a_secret_goes_where_the_manifest_says() {
    // In a header.
    let grants = granted(json!({"in": "header", "header": "authorization", "prefix": "Bearer "}));
    let request = grants.prepare(&post("/send?a=1", "hello")).unwrap();
    let header = &request.headers["authorization"];
    assert_eq!(header.to_str().unwrap(), format!("Bearer {TOKEN}"));
    assert!(header.is_sensitive());
    assert_eq!(request.url.as_str(), "https://api.example.org/send?a=1");
    assert_eq!(request.body, b"hello");
    assert_eq!(request.headers["user-agent"], "hostrix-plugin/pushover");
    assert!(!format!("{request:?}").contains("tok"), "{request:?}");
    assert!(!format!("{grants:?}").contains("tok"), "{grants:?}");

    // In the path, whatever the plugin left there; the rest is untouched.
    let grants = granted(json!({"in": "path", "segment": 0, "prefix": "bot"}));
    let request = grants
        .prepare(&post("/secret/send%2FMessage?chat=a%20b", ""))
        .unwrap();
    assert_eq!(
        request.url.as_str(),
        "https://api.example.org/bottok%2Fone+two=%22three%22/send%2FMessage?chat=a%20b"
    );
    let error = granted(json!({"in": "path", "segment": 3}))
        .prepare(&post("/a/b", ""))
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");

    // In JSON: over what the plugin wrote there, and made when missing.
    let grants = granted(json!({"in": "json", "at": "/auth/to~1ken"}));
    for body in [
        r#"{"text":"hi"}"#,
        r#"{"text":"hi","auth":null}"#,
        r#"{"text":"hi","auth":{"to/ken":"mine"}}"#,
    ] {
        let sent: Value = serde_json::from_str(&body_of(&grants, &post("/", body))).unwrap();
        assert_eq!(sent, json!({"text": "hi", "auth": {"to/ken": TOKEN}}));
    }
    for body in ["", "[]", "\"x\"", "text", r#"{"auth":"x"}"#] {
        let error = grants.prepare(&post("/", body)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{body}: {error}");
    }

    // In a form.
    let grants = granted(json!({"in": "form", "at": "to[ken]"}));
    let secret = "to%5Bken%5D=tok%2Fone%2Btwo%3D%22three%22";
    assert_eq!(body_of(&grants, &post("/", "")), secret);
    assert_eq!(
        body_of(&grants, &post("/", "message=a%26b")),
        format!("message=a%26b&{secret}")
    );
}

#[test]
fn the_place_of_a_secret_is_not_the_plugin_s_to_fill() {
    let grants = granted(json!({"in": "form", "at": "token"}));
    for body in ["token=mine", "a=1&token=mine&b=2", "to%6ben=mine", "token"] {
        let error = grants.prepare(&post("/", body)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{body}: {error}");
    }
    let grants = granted(json!({"in": "header", "header": "x-api-key"}));
    let mut asked = post("/", "");
    asked.headers = [("X-Api-Key".to_owned(), "mine".to_owned())].into();
    let error = grants.prepare(&asked).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{error}");
}

#[test]
fn a_secret_goes_to_its_host_only() {
    for place in [
        json!({"in": "header", "header": "authorization"}),
        json!({"in": "path", "segment": 0}),
        json!({"in": "json", "at": "/token"}),
        json!({"in": "form", "at": "token"}),
    ] {
        let asked = ask(Method::Post, "other.example.org", "/a/b", "{}");
        let sent = granted(place).prepare(&asked).unwrap();
        assert_eq!(sent.url.as_str(), "https://other.example.org/a/b");
        assert_eq!(sent.body, b"{}");
        assert_eq!(sent.headers.len(), 1, "{:?}", sent.headers);
    }
}

#[test]
fn what_looks_like_a_secret_or_its_place_goes_out_as_written() {
    let grants = granted(json!({"in": "header", "header": "authorization"}));
    let body = "{{secret:token}} ${secret.token} $token %7Btoken%7D";
    let mut asked = post("/{{secret:token}}", body);
    asked.headers = [("title".to_owned(), "${secret.token} é".to_owned())].into();
    let sent = grants.prepare(&asked).unwrap();
    assert_eq!(sent.body, body.as_bytes());
    assert_eq!(sent.url.path(), "/%7B%7Bsecret:token%7D%7D");
    assert_eq!(
        sent.headers["title"].as_bytes(),
        "${secret.token} é".as_bytes()
    );
}

#[test]
fn nothing_outside_what_was_granted_is_sent() {
    let grants = granted(json!({"in": "path", "segment": 0}));
    let refused = |asked: &Ask| {
        let error = grants.prepare(asked).unwrap_err();
        assert_eq!(
            error.kind(),
            ErrorKind::PermissionDenied,
            "{asked:?}: {error}"
        );
        assert!(!error.to_string().contains(TOKEN));
    };
    // Another host, however it is written.
    for host in [
        "evil.com",
        "API.example.org",
        "api.example.org.",
        "api.example.org:8443",
        "api.example.org@evil.com",
        "evil.api.example.org",
        "",
        "$other",
        "127.0.0.1",
    ] {
        refused(&ask(Method::Post, host, "/", ""));
    }
    // A method declared for another host.
    refused(&ask(Method::Put, "api.example.org", "/", ""));
    refused(&ask(Method::Get, "other.example.org", "/", ""));
    // A path that would leave the host, or is read in two ways.
    for path in [
        "",
        "send",
        "@evil.com/",
        ".evil.com/",
        ":8443/",
        "/\\evil.com",
        "\\\\evil.com",
        "/a#b",
        "/a\nb",
        "/a\tb",
        "https://evil.com/",
    ] {
        refused(&post(path, ""));
    }
    // Two slashes are a path, not another host.
    let sent = grants.prepare(&post("//evil.com/x", "")).unwrap();
    assert_eq!(sent.url.host_str(), Some("api.example.org"));
    // Headers that frame the request, or change what was granted.
    for header in [
        "host",
        "Host",
        "content-length",
        "transfer-encoding",
        "connection",
        "upgrade",
        "te",
        "trailer",
        "expect",
        "cookie",
        "user-agent",
        "forwarded",
        "proxy-authorization",
        "X-Forwarded-For",
        "accept-encoding",
        "Range",
        "x-http-method-override",
    ] {
        let mut asked = post("/", "");
        asked.headers = [(header.to_owned(), "x".to_owned())].into();
        refused(&asked);
    }
    // Neither a second header in the first one, nor a request in it.
    for (name, value) in [
        ("a b", "x"),
        ("a:b", "x"),
        ("", "x"),
        ("title", "a\r\nhost: b"),
    ] {
        let mut asked = post("/", "");
        asked.headers = [(name.to_owned(), value.to_owned())].into();
        let error = grants.prepare(&asked).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{name}: {error}");
    }
}

#[test]
fn a_host_of_the_configuration_has_two_names() {
    let grants = granted(json!({"in": "form", "at": "token"}));
    for host in ["$server", "ntfy.example.org"] {
        let sent = grants.prepare(&ask(Method::Put, host, "/x", "")).unwrap();
        assert_eq!(sent.url.as_str(), "https://ntfy.example.org/x");
    }
}

fn answered(grants: &Grants, body: &str, cut: bool) -> String {
    let answer = WebAnswer {
        status: 200,
        body: body.as_bytes().to_vec(),
        cut,
        ..WebAnswer::default()
    };
    grants.answer(&answer).body
}

#[test]
fn a_secret_sent_back_is_hidden() {
    let grants = granted(json!({"in": "header", "header": "authorization"}));
    // As it is, and as a path, a form and JSON write it.
    let echo = format!(
        "a {TOKEN} b tok%2Fone+two=%22three%22 c tok%2Fone%2Btwo%3D%22three%22 d {} e",
        json!(TOKEN)
    );
    assert_eq!(
        answered(&grants, &echo, false),
        "a *** b *** c *** d \"***\" e"
    );
    // Cut in the middle of it, its beginning is not left there.
    assert_eq!(answered(&grants, "x tok/one+tw", true), "x ");
    assert_eq!(answered(&grants, "x tok/one+tw", false), "x tok/one+tw");
    assert_eq!(answered(&grants, "all of it.", true), "all of it.");
    // Of the headers, two are told, and the body is text whatever it was.
    let mut headers = HeaderMap::new();
    headers.insert("content-type", format!("text/{TOKEN}").parse().unwrap());
    headers.insert("retry-after", "30".parse().unwrap());
    headers.insert("set-cookie", "id=1".parse().unwrap());
    headers.insert("location", "https://evil.com/".parse().unwrap());
    let answer = grants.answer(&WebAnswer {
        status: 302,
        headers,
        body: vec![0xFF, b'a'],
        cut: false,
    });
    assert_eq!(answer.status, 302);
    assert_eq!(answer.body, "\u{FFFD}a");
    let expected = [("content-type", "text/***"), ("retry-after", "30")];
    assert_eq!(
        answer.headers,
        expected.map(|(k, v)| (k.to_owned(), v.to_owned())).into()
    );
}

#[test]
fn a_request_has_bounds() {
    let grants = granted(json!({"in": "path", "segment": 0}));
    let long = "/".to_owned() + &"a".repeat(MAX_BODY);
    let mut many = post("/", "");
    many.headers = (0..40).map(|n| (format!("x-{n}"), String::new())).collect();
    let mut heavy = post("/", "");
    heavy.headers = [("x".to_owned(), "a".repeat(20_000))].into();
    for asked in [post(&long, ""), many, heavy] {
        let error = grants.prepare(&asked).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    }
}

#[test]
fn a_secret_that_cannot_be_hidden_is_not_used() {
    let manifest = manifest(
        json!([{"host": "api.example.org", "methods": ["POST"]}]),
        json!([{"name": "token", "host": "api.example.org", "in": "form", "at": "t"}]),
    );
    for short in ["", "abc"] {
        let mut given = given();
        given
            .secrets
            .insert("token".into(), Secret::new(short.into()));
        assert!(Grants::new(&manifest, &given).is_err(), "{short}");
    }
    assert!(Grants::new(&manifest, &GivenSettings::default()).is_err());
}

#[test]
fn only_the_addresses_of_the_internet_are_public() {
    for ip in [
        "1.1.1.1",
        "8.8.8.8",
        "9.255.255.255",
        "11.0.0.0",
        "100.63.255.255",
        "100.128.0.0",
        "172.15.255.255",
        "172.32.0.0",
        "192.167.255.255",
        "192.169.0.0",
        "198.17.255.255",
        "198.20.0.0",
        "223.255.255.255",
        "2606:4700:4700::1111",
        "2001:4860:4860::8888",
        "2a00:1450::1",
    ] {
        assert!(public(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "0.0.0.0",
        "0.1.2.3",
        "10.0.0.1",
        "100.64.0.1",
        "100.127.255.255",
        "127.0.0.1",
        "127.1.2.3",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.0.0.1",
        "192.0.2.1",
        "192.88.99.1",
        "192.168.1.1",
        "198.18.0.1",
        "198.19.255.255",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "239.1.1.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::127.0.0.1",
        "::ffff:127.0.0.1",
        "::ffff:8.8.8.8",
        "64:ff9b::7f00:1",
        "64:ff9b:1::1",
        "100::1",
        "2001::1",
        "2001:db8::1",
        "2002:7f00:1::1",
        "3fff::1",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1",
        "fec0::1",
        "ff02::1",
    ] {
        assert!(!public(ip.parse().unwrap()), "{ip}");
    }
}
