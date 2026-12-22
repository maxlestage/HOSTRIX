use std::collections::BTreeSet;
use std::sync::Mutex;

use hostrix_update::{ARCH, DirReleases, ReleaseKey};

use super::*;

/// A program that says its version, and takes the configuration or not.
fn program(name: &str, version: &str, takes_config: bool) -> String {
    let check = if takes_config {
        "exit 0".to_owned()
    } else {
        "echo 'unknown field `old`' >&2; exit 2".to_owned()
    };
    format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo \"{name} {version}\"; exit 0; fi\n\
         case \"$*\" in *--check-config*) {check} ;; esac\nexit 0\n"
    )
}

/// HOSTRIX `version` installed in `root`.
fn installed(root: &Path, version: &str) -> Layout {
    let layout = Layout {
        bin: root.join("bin"),
        share: root.join("share"),
        units: root.join("units"),
        state: root.join("state"),
    };
    std::fs::create_dir_all(layout.share.join("dashboard")).unwrap();
    std::fs::create_dir_all(&layout.units).unwrap();
    std::fs::create_dir_all(&layout.bin).unwrap();
    for name in PROGRAMS {
        let file = layout.bin.join(name);
        std::fs::write(&file, program(name, version, true)).unwrap();
        set_executable(&file);
    }
    std::fs::write(
        layout.share.join("dashboard/index.html"),
        format!("dashboard {version}"),
    )
    .unwrap();
    for unit in UNITS {
        std::fs::write(layout.units.join(unit), format!("{unit} {version}")).unwrap();
    }
    layout
}

fn set_executable(file: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A release `version` published in `dir`: VERSION, the archive and its
/// its RELEASE, signed by `key`. `holds`: the version written in the archive.
fn publish(dir: &Path, version: &str, holds: &str, takes_config: bool) {
    std::fs::create_dir_all(dir).unwrap();
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    let mut add = |path: &str, text: String, mode: u32| {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(mode);
        header.set_cksum();
        tar.append_data(&mut header, format!("{ARCHIVE}/{path}"), text.as_bytes())
            .unwrap();
    };
    for name in PROGRAMS.into_iter().chain(["hostrix-node"]) {
        add(name, program(name, holds, takes_config), 0o755);
    }
    add("dashboard/index.html", format!("dashboard {holds}"), 0o644);
    for unit in UNITS {
        add(unit, format!("{unit} {holds}"), 0o644);
    }
    add("VERSION", format!("{holds}\n"), 0o644);
    let archive = tar.into_inner().unwrap().finish().unwrap();
    let name = format!("{ARCHIVE}.tar.gz");
    std::fs::write(dir.join(&name), &archive).unwrap();
    let release = Release::describe(version, &[(ARCH, &archive)], &[1]).unwrap();
    describe(dir, &release, Some(&key()));
    std::fs::write(dir.join("VERSION"), format!("{version}\n")).unwrap();
}

/// Writes what a release is, signed or not.
fn describe(dir: &Path, release: &Release, key: Option<&ReleaseKey>) {
    let text = serde_json::to_string(release).unwrap();
    std::fs::write(dir.join("RELEASE"), &text).unwrap();
    let signature = dir.join("RELEASE.sig");
    let _ = std::fs::remove_file(&signature);
    if let Some(key) = key {
        std::fs::write(signature, key.sign(&text).signature).unwrap();
    }
}

/// The key of the releases of these tests.
fn key() -> ReleaseKey {
    ReleaseKey::parse(&"0b".repeat(32)).unwrap()
}

/// systemd simulated: `hostrixd` answers with the version of the program
/// installed, unless that version is said dead.
#[derive(Debug)]
struct Simulated {
    bin: PathBuf,
    dead: Mutex<BTreeSet<String>>,
    /// Why `hostrixd` does not prepare the server, when it does not.
    unprepared: Mutex<Option<String>>,
    calls: Mutex<Vec<String>>,
}

impl Simulated {
    fn new(layout: &Layout) -> Arc<Self> {
        Arc::new(Simulated {
            bin: layout.bin.clone(),
            dead: Mutex::default(),
            unprepared: Mutex::default(),
            calls: Mutex::default(),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl Services for Simulated {
    async fn reload_units(&self) -> HostrixResult<()> {
        self.calls.lock().unwrap().push("daemon-reload".to_owned());
        Ok(())
    }

    async fn restart(&self, unit: &str, wait: bool) -> HostrixResult<()> {
        let how = if wait { "" } else { " --no-block" };
        self.calls
            .lock()
            .unwrap()
            .push(format!("restart{how} {unit}"));
        Ok(())
    }

    async fn prepare(&self, version: &str, _: bool) -> HostrixResult<String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("prepare {version}"));
        match self.unprepared.lock().unwrap().clone() {
            Some(why) => Err(HostrixError::Conflict(why)),
            None => Ok("backed up".into()),
        }
    }

    async fn running_version(&self) -> Option<String> {
        let output = std::process::Command::new(self.bin.join("hostrixd"))
            .arg("--version")
            .output()
            .ok()?;
        let said = String::from_utf8_lossy(&output.stdout);
        let version = said.split_whitespace().nth(1)?.to_owned();
        (!self.dead.lock().unwrap().contains(&version)).then_some(version)
    }
}

struct Setup {
    _dir: tempfile::TempDir,
    releases: PathBuf,
    layout: Layout,
    services: Arc<Simulated>,
    updater: Updater,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let layout = installed(&dir.path().join("root"), "0.1.0");
    let releases = dir.path().join("releases");
    let config = dir.path().join("hostrix.toml");
    std::fs::write(&config, "").unwrap();
    let services = Simulated::new(&layout);
    let updater = Updater::new(
        Arc::new(DirReleases(releases.clone())),
        services.clone(),
        layout.clone(),
        "0.1.0",
        &config,
    )
    .with_keys(Keys::parse(&[key().public()]).unwrap())
    .with_health_timeout(Duration::from_millis(600));
    Setup {
        _dir: dir,
        releases,
        layout,
        services,
        updater,
    }
}

fn read(file: PathBuf) -> String {
    std::fs::read_to_string(file).unwrap()
}

fn still_old(layout: &Layout) {
    assert!(read(layout.bin.join("hostrixd")).contains("0.1.0"));
    assert_eq!(
        read(layout.share.join("dashboard/index.html")),
        "dashboard 0.1.0"
    );
    assert_eq!(
        read(layout.units.join("hostrixd.socket")),
        "hostrixd.socket 0.1.0"
    );
}

#[tokio::test]
async fn nothing_newer_nothing_done() {
    let s = setup();
    publish(&s.releases, "0.1.0", "0.1.0", true);
    assert_eq!(
        s.updater.update(true).await.unwrap(),
        Outcome::UpToDate("0.1.0".to_owned())
    );
    assert!(s.services.calls().is_empty());
    still_old(&s.layout);

    std::fs::write(s.releases.join("VERSION"), "<html>").unwrap();
    let error = s.updater.update(true).await.unwrap_err().to_string();
    assert!(error.contains("is not a version"), "{error}");
}

#[tokio::test]
async fn a_newer_release_is_installed_and_hostrixd_restarted() {
    let s = setup();
    publish(&s.releases, "0.2.0", "0.2.0", true);
    assert_eq!(
        s.updater.update(true).await.unwrap(),
        Outcome::Updated {
            from: "0.1.0".to_owned(),
            to: "0.2.0".to_owned(),
            before: Some("backed up".to_owned())
        }
    );
    assert_eq!(
        s.services.calls(),
        [
            "prepare 0.2.0",
            "daemon-reload",
            "restart hostrixd",
            "restart --no-block hostrix-agent"
        ]
    );
    for name in PROGRAMS {
        assert!(read(s.layout.bin.join(name)).contains(&format!("{name} 0.2.0")));
        let mode = std::fs::metadata(s.layout.bin.join(name)).unwrap();
        assert!(std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o111 != 0);
    }
    assert_eq!(
        read(s.layout.share.join("dashboard/index.html")),
        "dashboard 0.2.0"
    );
    assert_eq!(
        read(s.layout.units.join("hostrixd.socket")),
        "hostrixd.socket 0.2.0"
    );
    // What was installed is kept; nothing else left behind.
    let previous = s.layout.state.join("previous");
    assert!(read(previous.join("bin/hostrixd")).contains("0.1.0"));
    assert_eq!(
        read(previous.join("share/dashboard/index.html")),
        "dashboard 0.1.0"
    );
    assert!(!s.layout.state.join("staging").exists());
    assert!(!s.layout.state.join("update.lock").exists());
    let leftovers: Vec<_> = std::fs::read_dir(&s.layout.bin)
        .unwrap()
        .chain(std::fs::read_dir(&s.layout.share).unwrap())
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test]
async fn a_release_that_does_not_answer_is_rolled_back() {
    let s = setup();
    publish(&s.releases, "0.2.0", "0.2.0", true);
    s.services.dead.lock().unwrap().insert("0.2.0".to_owned());
    let error = s.updater.update(true).await.unwrap_err().to_string();
    assert!(
        error.contains("did not answer: rolled back to 0.1.0"),
        "{error}"
    );
    still_old(&s.layout);
    assert_eq!(
        s.services.calls(),
        [
            "prepare 0.2.0",
            "daemon-reload",
            "restart hostrixd",
            "daemon-reload",
            "restart hostrixd"
        ]
    );
    assert!(!s.layout.state.join("update.lock").exists());
}

#[tokio::test]
async fn an_altered_or_wrong_release_changes_nothing() {
    // Altered on the way.
    let s = setup();
    publish(&s.releases, "0.2.0", "0.2.0", true);
    let archive = s.releases.join(format!("{ARCHIVE}.tar.gz"));
    let mut bytes = std::fs::read(&archive).unwrap();
    bytes.push(0);
    std::fs::write(&archive, bytes).unwrap();
    let error = s.updater.update(true).await.unwrap_err().to_string();
    assert!(error.contains("does not match its RELEASE"), "{error}");
    still_old(&s.layout);

    // Not the version announced.
    let s = setup();
    publish(&s.releases, "0.3.0", "0.2.0", true);
    let error = s.updater.update(true).await.unwrap_err().to_string();
    assert!(error.contains("holds version 0.2.0, not 0.3.0"), "{error}");
    still_old(&s.layout);

    // A new hostrixd that refuses the configuration of the server.
    let s = setup();
    publish(&s.releases, "0.2.0", "0.2.0", false);
    let error = s.updater.update(true).await.unwrap_err().to_string();
    assert!(error.contains("does not take the configuration"), "{error}");
    assert!(error.contains("unknown field `old`"), "{error}");
    still_old(&s.layout);

    assert!(s.services.calls().is_empty());
}

#[tokio::test]
async fn a_release_nobody_known_signed_is_not_installed() {
    let s = setup();
    publish(&s.releases, "0.2.0", "0.2.0", true);
    let archive = std::fs::read(s.releases.join(format!("{ARCHIVE}.tar.gz"))).unwrap();
    let release = Release::describe("0.2.0", &[(ARCH, &archive)], &[1]).unwrap();
    let why = async |updater: &Updater| updater.update(true).await.unwrap_err().to_string();
    describe(&s.releases, &release, None);
    assert!(why(&s.updater).await.contains("RELEASE.sig"));
    let (other, _) = ReleaseKey::generate().unwrap();
    describe(&s.releases, &release, Some(&other));
    assert!(why(&s.updater).await.contains("no key known here"));
    // Too far to go to directly, though signed.
    let mut far = release.clone();
    far.updates_from = "0.1.5".into();
    describe(&s.releases, &far, Some(&key()));
    assert!(why(&s.updater).await.contains("install 0.1.5 first"));

    // Without any key: only when that is asked.
    describe(&s.releases, &release, None);
    let open = s.updater.with_keys(Keys::default());
    let error = why(&open).await;
    assert!(error.contains("--allow-unsigned"), "{error}");
    still_old(&s.layout);
    assert!(s.services.calls().is_empty());
    let open = open.asked(true, false);
    assert!(matches!(
        open.update(false).await.unwrap(),
        Outcome::Updated { .. }
    ));
}

#[tokio::test]
async fn nothing_is_replaced_until_the_server_is_prepared() {
    let s = setup();
    publish(&s.releases, "0.2.0", "0.2.0", true);
    *s.services.unprepared.lock().unwrap() = Some("node-b did not take 0.2.0".into());
    let error = s.updater.update(true).await.unwrap_err().to_string();
    assert!(error.contains("node-b did not take 0.2.0"), "{error}");
    still_old(&s.layout);
    assert_eq!(s.services.calls(), ["prepare 0.2.0"]);

    // hostrixd no longer runs: without it, when that is asked.
    let alone = s.updater.asked(false, true);
    let Outcome::Updated { before, .. } = alone.update(false).await.unwrap() else {
        panic!("not updated");
    };
    assert_eq!(before, None);
    assert_eq!(
        s.services.calls(),
        ["prepare 0.2.0", "daemon-reload", "restart hostrixd"]
    );
}

/// The API of `hostrixd`, stood in for: each connection answered with the
/// next of `answers`; what was asked.
async fn stand_in(
    answers: Vec<(u16, serde_json::Value)>,
) -> (std::net::SocketAddr, tokio::task::JoinHandle<Vec<String>>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let served = tokio::spawn(async move {
        let mut asked = Vec::new();
        for (status, body) in answers {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0u8; 8192];
            let mut length = 0;
            // The head, then what it announces of a body.
            loop {
                length += socket.read(&mut request[length..]).await.unwrap();
                let text = String::from_utf8_lossy(&request[..length]).into_owned();
                let Some((head, sent)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let awaited = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")?
                            .parse()
                            .ok()
                    })
                    .unwrap_or(0usize);
                if sent.len() >= awaited {
                    asked.push(text);
                    break;
                }
            }
            let body = body.to_string();
            let answer = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(answer.as_bytes()).await.unwrap();
        }
        asked
    });
    (address, served)
}

#[tokio::test]
async fn hostrixd_is_asked_to_prepare_the_server_and_followed() {
    let dir = tempfile::tempdir().unwrap();
    let token = dir.path().join("agent.token");
    let at = |phase: &str| {
        serde_json::json!({ "preparation": {
            "version": "0.2.0", "phase": phase, "backup": "hostrix-1.hxb",
            "error": if phase == "failed" { Some("the bucket is full") } else { None },
            "nodes": [
                { "node": "a", "from": "0.1.0", "state": "updated", "note": null },
                { "node": "b", "from": "0.1.0", "state": "left", "note": "it is not connected" }
            ]
        }})
    };
    let (address, _) = stand_in(Vec::new()).await;
    let error = Systemd::new(address, &token)
        .unwrap()
        .prepare("0.2.0", false)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("--alone"), "{error}");

    std::fs::write(&token, "secret\n").unwrap();
    let (address, served) = stand_in(vec![
        (202, at("checking")),
        (200, at("backing_up")),
        (200, at("ready")),
    ])
    .await;
    let done = Systemd::new(address, &token)
        .unwrap()
        .prepare("0.2.0", false)
        .await
        .unwrap();
    assert_eq!(
        done,
        "backed up (hostrix-1.hxb), 1 node(s) up to date; b left: it is not connected"
    );
    let asked = served.await.unwrap();
    assert!(asked[0].starts_with("POST /v1/updates "), "{asked:?}");
    assert!(asked[0].contains("\"version\":\"0.2.0\""), "{asked:?}");
    assert!(asked.iter().all(|a| a.contains("Bearer secret")));

    for (answers, why) in [
        (
            vec![(202, at("checking")), (200, at("failed"))],
            "bucket is full",
        ),
        (
            vec![(
                409,
                serde_json::json!({ "detail": "already being prepared" }),
            )],
            "already being prepared",
        ),
        (
            vec![
                (202, at("checking")),
                (200, serde_json::json!({ "preparation": null })),
            ],
            "restarted while",
        ),
    ] {
        let (address, _) = stand_in(answers).await;
        let error = Systemd::new(address, &token)
            .unwrap()
            .prepare("0.2.0", false)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(why), "{error}");
    }
}

#[tokio::test]
async fn one_update_at_a_time() {
    let s = setup();
    publish(&s.releases, "0.2.0", "0.2.0", true);
    std::fs::create_dir_all(&s.layout.state).unwrap();
    std::fs::write(s.layout.state.join("update.lock"), "").unwrap();
    let error = s.updater.update(true).await.unwrap_err().to_string();
    assert!(error.contains("already under way"), "{error}");
    still_old(&s.layout);
}
