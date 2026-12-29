//! What the server gives beside the applications, turned on from the
//! dashboard: hostrixd starts again with it, and without it when it could
//! not start.

#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use common::{api, eventually, hostrixd, run, start_command, stop};
use serde_json::{Value, json};

mod common;

const PASSWORD: &str = "correct horse battery staple";

/// `path` asked by the owner: the status, and the answer.
fn ask(address: &str, method: &str, path: &str, body: &Value) -> (u16, Value) {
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
    let body = match body {
        Value::Null => String::new(),
        _ => body.to_string(),
    };
    let (status, said) = api(address, method, path, &[("authorization", &token)], &body);
    (status, serde_json::from_str(&said).unwrap_or_default())
}

/// `PUT` or `GET` of the services of the server.
fn services(address: &str, method: &str, name: &str, body: &Value) -> (u16, Value) {
    ask(address, method, &format!("/v1/server/services{name}"), body)
}

/// A server in the folder `name` of `dir`, with an owner and `more` in its
/// configuration.
fn server(dir: &Path, name: &str, port: u16, more: &str) -> PathBuf {
    let data = dir.join(name);
    std::fs::create_dir_all(&data).unwrap();
    let config = dir.join(format!("{name}.toml"));
    let text = format!(
        "[paths]\ndata_dir = \"{}\"\n[api]\nlisten = \"127.0.0.1:0\"\n[proxy]\nhttp_port = {port}\n\
         [log]\nformat = \"json\"\n{more}",
        data.display()
    );
    std::fs::write(&config, text).unwrap();
    config
}

fn owned(config: PathBuf) -> PathBuf {
    run(hostrixd(&config)
        .args(["--create-owner", "max@example.com"])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    config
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
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listen = port.local_addr().unwrap();
    drop(port);
    let objects = format!("[objects]\nenabled = false\nlisten = \"{listen}\"\n");
    let config = owned(server(dir.path(), "data", 24_370, &objects));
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

#[test]
fn the_backups_go_to_a_bucket_chosen_from_the_dashboard_and_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listen = port.local_addr().unwrap();
    drop(port);

    // Another HOSTRIX has the bucket: it checks every signature.
    let objects = format!("[objects]\nenabled = true\nlisten = \"{listen}\"\n");
    let store = owned(server(dir.path(), "store", 24_371, &objects));
    let (_store, there) = start_command(hostrixd(&store));
    let made = |path: &str, body: Value| {
        let (status, said) = ask(&there, "POST", path, &body);
        assert!((200..300).contains(&status), "{path}: {status} {said}");
        said
    };
    made("/v1/organizations", json!({ "name": "acme" }));
    made("/v1/organizations/acme/buckets", json!({ "name": "kept" }));
    let key = made(
        "/v1/organizations/acme/object-keys",
        json!({ "name": "server", "write": true }),
    );

    let path = "/v1/server/backups";
    let first = owned(server(dir.path(), "first", 24_372, ""));
    let (guard, address) = start_command(hostrixd(&first));
    let (_, seen) = ask(&address, "GET", path, &Value::Null);
    assert_eq!(
        (&seen["places"], &seen["sealed"]),
        (&json!([]), &json!(false))
    );
    assert_eq!(ask(&address, "POST", path, &Value::Null).0, 409);
    let mut bucket = json!({
        "endpoint": format!("http://{listen}/kept"),
        "prefix": "first",
        "access_key_id": key["id"],
        "secret_access_key": "not the key",
    });
    let (status, said) = ask(&address, "PUT", path, &bucket);
    assert_eq!(status, 400, "{said}");
    assert!(
        said.to_string().contains("refuses the secret key"),
        "{said}"
    );
    bucket["secret_access_key"] = key["secret"].clone();
    let (status, said) = ask(&address, "PUT", path, &bucket);
    assert_eq!((status, &said["restarts"]), (202, &json!(false)), "{said}");
    let passphrase = said["passphrase"].as_str().unwrap().to_owned();
    stop(guard);

    // With it: one is made, and seen there.
    let (guard, address) = start_command(hostrixd(&first));
    let (_, seen) = ask(&address, "GET", path, &Value::Null);
    assert_eq!(seen["bucket"]["bucket"], "kept");
    assert!(!seen.to_string().contains(key["secret"].as_str().unwrap()));
    let (status, said) = ask(&address, "POST", path, &Value::Null);
    assert_eq!(status, 202, "{said}");
    eventually("a backup there", std::time::Duration::from_secs(60), || {
        let (_, seen) = ask(&address, "GET", path, &Value::Null);
        (seen["places"][0]["kept"] == 1 && seen["running"] == false).then_some(())
    });
    // Kept again, its passphrase stays, and its own backups are no surprise.
    let (status, said) = ask(&address, "PUT", path, &bucket);
    assert_eq!(status, 202, "{said}");
    assert_eq!(said.get("passphrase"), None, "{said}");
    stop(guard);

    // Another server does not mix its own with them.
    let other = owned(server(dir.path(), "other", 24_373, ""));
    let (guard, address) = start_command(hostrixd(&other));
    let (status, said) = ask(&address, "PUT", path, &bucket);
    assert_eq!(status, 409, "{said}");
    stop(guard);

    // The first one is lost: the bucket and the passphrase bring it back,
    // and its backups go on where they went.
    std::fs::remove_dir_all(dir.path().join("first")).unwrap();
    let more = format!(
        "[backups]\npassphrase = \"{passphrase}\"\n[backups.s3]\nendpoint = \"http://{listen}\"\n\
         bucket = \"kept\"\nprefix = \"first\"\naccess_key_id = {}\nsecret_access_key = {}\n",
        key["id"], key["secret"]
    );
    let second = server(dir.path(), "second", 24_374, &more);
    let listed = run(hostrixd(&second).arg("--list-backups"));
    let name = listed
        .split_whitespace()
        .find(|word| word.ends_with(".hxb"))
        .unwrap_or_else(|| panic!("{listed}"));
    run(hostrixd(&second).args(["--restore-backup", name]));
    let second = server(dir.path(), "second", 24_374, "");
    let (_guard, address) = start_command(hostrixd(&second));
    let (_, seen) = ask(&address, "GET", path, &Value::Null);
    assert_eq!(seen["places"][0]["kept"], 1, "{seen}");
}
