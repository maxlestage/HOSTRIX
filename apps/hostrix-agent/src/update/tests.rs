use std::collections::BTreeSet;
use std::sync::Mutex;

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
/// SHA256SUMS. `holds`: the version written in the archive.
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
    for name in PROGRAMS {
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
    std::fs::write(
        dir.join("SHA256SUMS"),
        format!("{}  {name}\n", hex(&Sha256::digest(&archive))),
    )
    .unwrap();
    std::fs::write(dir.join("VERSION"), format!("{version}\n")).unwrap();
}

/// systemd simulated: `hostrixd` answers with the version of the program
/// installed, unless that version is said dead.
#[derive(Debug)]
struct Simulated {
    bin: PathBuf,
    dead: Mutex<BTreeSet<String>>,
    calls: Mutex<Vec<String>>,
}

impl Simulated {
    fn new(layout: &Layout) -> Arc<Self> {
        Arc::new(Simulated {
            bin: layout.bin.clone(),
            dead: Mutex::default(),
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

#[test]
fn versions_are_compared_as_numbers() {
    assert!(is_newer("0.2.0", "0.1.0"));
    assert!(is_newer("0.10.0", "0.9.9"));
    assert!(is_newer("v1.0.0", "0.99.0"));
    assert!(is_newer("1.0.1", "1.0.0-rc.1"));
    assert!(!is_newer("0.1.0", "0.1.0"));
    assert!(!is_newer("0.1.0", "0.2.0"));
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
            to: "0.2.0".to_owned()
        }
    );
    assert_eq!(
        s.services.calls(),
        [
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
    assert!(error.contains("does not match its SHA256SUMS"), "{error}");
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
async fn one_update_at_a_time() {
    let s = setup();
    publish(&s.releases, "0.2.0", "0.2.0", true);
    std::fs::create_dir_all(&s.layout.state).unwrap();
    std::fs::write(s.layout.state.join("update.lock"), "").unwrap();
    let error = s.updater.update(true).await.unwrap_err().to_string();
    assert!(error.contains("already under way"), "{error}");
    still_old(&s.layout);
}
