//! What the server gives beside the applications, turned on from the
//! dashboard: hostrixd starts again with it, and without it when it could
//! not start.

#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use common::{api, hostrixd, run, start_command, stop};
use serde_json::{Value, json};

mod common;

const PASSWORD: &str = "correct horse battery staple";

/// `PUT` or `GET` of the services of the server: the status, and the answer.
fn services(address: &str, method: &str, name: &str, body: &Value) -> (u16, Value) {
    let signed = json!({ "email": "max@example.com", "password": PASSWORD });
    let (status, said) = api(
        address,
        "POST",
        "/v1/auth/sign-in",
        &[],
        &signed.to_string(),
    );
    assert_eq!(status, 201, "{said}");
    let said: Value = serde_json::from_str(&said).unwrap();
    let token = format!("Bearer {}", said["token"].as_str().unwrap());
    let path = format!("/v1/server/services{name}");
    let body = match method {
        "GET" => String::new(),
        _ => body.to_string(),
    };
    let (status, said) = api(address, method, &path, &[("authorization", &token)], &body);
    (status, serde_json::from_str(&said).unwrap_or_default())
}

/// Whether the buckets are on.
fn buckets(address: &str) -> bool {
    let (status, all) = services(address, "GET", "", &Value::Null);
    assert_eq!(status, 200, "{all}");
    let all = all.as_array().unwrap();
    let one = all.iter().find(|one| one["name"] == "objects").unwrap();
    one["enabled"].as_bool().unwrap()
}

#[test]
fn a_service_turned_on_from_the_dashboard_starts_hostrixd_again() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let config = dir.path().join("hostrix.toml");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listen = port.local_addr().unwrap();
    drop(port);
    let text = format!(
        "[paths]\ndata_dir = \"{}\"\n[api]\nlisten = \"127.0.0.1:0\"\n[proxy]\nhttp_port = 24370\n\
         [objects]\nenabled = false\nlisten = \"{listen}\"\n[log]\nformat = \"json\"\n",
        data.display()
    );
    std::fs::write(&config, text).unwrap();
    run(hostrixd(&config)
        .args(["--create-owner", "max@example.com"])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    let on = json!({ "enabled": true });

    // Nobody would start it again: kept for its next start.
    let (guard, address) = start_command(hostrixd(&config));
    assert!(!buckets(&address));
    let (status, said) = services(&address, "PUT", "/objects", &on);
    assert_eq!((status, said), (202, json!({ "restarts": false })));
    let (status, _) = services(&address, "PUT", "/mail", &on);
    assert_eq!(status, 404);
    stop(guard);

    // As systemd starts it: it stops by itself, for systemd to start it again.
    let under_systemd = || {
        let mut command = hostrixd(&config);
        command.env("INVOCATION_ID", "0123456789abcdef");
        command
    };
    let (mut guard, address) = start_command(under_systemd());
    assert!(buckets(&address));
    let off = json!({ "enabled": false });
    let (status, said) = services(&address, "PUT", "/objects", &off);
    assert_eq!((status, said), (202, json!({ "restarts": true })));
    assert!(!guard.0.wait().unwrap().success(), "Restart=on-failure");
    drop(guard);
    let (guard, address) = start_command(under_systemd());
    assert!(!buckets(&address));
    services(&address, "PUT", "/objects", &on);
    drop(guard);

    // Its port is taken: hostrixd does not start with it, then goes without.
    let taken = std::net::TcpListener::bind(listen).unwrap();
    let failed = under_systemd().output().unwrap();
    assert!(!failed.status.success(), "{failed:?}");
    let (guard, address) = start_command(under_systemd());
    assert!(!buckets(&address), "taken back");
    drop(taken);
    stop(guard);

    // An administrator keeps it for themselves.
    std::fs::write(
        config.with_extension("env"),
        "HOSTRIX_OBJECTS__ENABLED=false\n",
    )
    .unwrap();
    let (guard, address) = start_command(hostrixd(&config));
    let (status, said) = services(&address, "PUT", "/objects", &on);
    assert_eq!(status, 409, "{said}");
    assert!(said.to_string().contains("HOSTRIX_OBJECTS__ENABLED"));
    stop(guard);
}
