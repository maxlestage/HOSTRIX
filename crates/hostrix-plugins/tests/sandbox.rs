//! Plugins for real: signed, installed, run by bubblewrap, asking for
//! requests, trying to get out. Skipped where bubblewrap cannot make a
//! sandbox, unless `BWRAP_REQUIRED` is set (the CI).
//!
//! The limits of memory and processes need a cgroup systemd delegates:
//! `scripts/test-unit.sh` runs that test (`CGROUP_DELEGATED`). The others
//! have a folder in the place of the cgroups.

#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use hostrix_build_isolation::{Delegated, Jail};
use hostrix_config::{GivenSettings, PluginsSettings, PublisherSettings};
use hostrix_contracts::prelude::{SystemClock, UserId};
use hostrix_core::error::ErrorKind;
use hostrix_core::prelude::HostrixResult;
use hostrix_core::secret::Secret;
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_plugin_protocol::{Package, Severity, Told};
use hostrix_plugins::{Bwrap, Plugins, Sandbox as _, Status, Web, WebAnswer, WebRequest};
use hostrix_update::ReleaseKey;
use serde_json::{Value, json};

const TOKEN: &str = "tok-0001";

/// Bubblewrap here, able to make namespaces without privilege; none
/// otherwise.
fn bubblewrap() -> Option<PathBuf> {
    let found = Jail::find().filter(|bwrap| {
        std::process::Command::new(bwrap)
            .args(["--unshare-user", "--ro-bind", "/", "/", "true"])
            .status()
            .is_ok_and(|status| status.success())
    });
    missing_when(found.is_none(), "bubblewrap cannot make a sandbox here");
    found
}

/// Says that something is missing here, and fails where it must not be.
fn missing_when(missing: bool, what: &str) {
    if missing {
        assert!(std::env::var_os("BWRAP_REQUIRED").is_none(), "{what}");
        eprintln!("skipped: {what}");
    }
}

/// Keeps what is sent, and answers `200` with what it was sent.
#[derive(Debug, Default)]
struct Echo(Mutex<Vec<WebRequest>>);

#[async_trait]
impl Web for Echo {
    async fn send(&self, request: WebRequest) -> HostrixResult<WebAnswer> {
        let body = request.body.clone();
        self.0.lock().unwrap().push(request);
        Ok(WebAnswer {
            status: 200,
            body,
            ..WebAnswer::default()
        })
    }
}

/// A server where the plugin `probe` is trusted.
struct Server {
    dir: tempfile::TempDir,
    key: ReleaseKey,
    web: Arc<Echo>,
    plugins: Arc<Plugins>,
    by: UserId,
}

impl Server {
    /// Its plugins run through `bwrap`, their cgroups under `cgroups`, or
    /// under a folder when there is none.
    async fn new(bwrap: PathBuf, cgroups: Option<PathBuf>, memory_mib: u32) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (key, _) = ReleaseKey::generate().unwrap();
        let settings = PluginsSettings {
            enabled: true,
            timeout_secs: 30,
            memory_mib,
            publishers: vec![PublisherSettings {
                name: "acme".into(),
                keys: vec![key.public()],
                plugins: vec!["probe".into()],
                services: Vec::new(),
                url: None,
            }],
            given: [(
                "probe".to_owned(),
                GivenSettings {
                    settings: [("who".to_owned(), "ana".to_owned())].into(),
                    secrets: [("token".to_owned(), Secret::new(TOKEN.to_owned()))].into(),
                    hosts: [("server".to_owned(), "pager.example.org".to_owned())].into(),
                },
            )]
            .into(),
            ..PluginsSettings::default()
        };
        let database = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        let database = Database::open(database).unwrap();
        migrations::migrate(&database).await.unwrap();
        let web = Arc::<Echo>::default();
        let cgroups = cgroups.unwrap_or_else(|| dir.path().join("cgroup"));
        let plugins = Plugins::open(
            dir.path().join("plugins"),
            settings,
            Arc::new(Bwrap::new(Some(bwrap), Some(cgroups))),
            web.clone(),
            Stores::new(Arc::new(database), Arc::new(SystemClock)),
        )
        .await
        .unwrap();
        let view = plugins.list();
        assert!(view.ready, "{:?}", view.why_not);
        Server {
            dir,
            key,
            web,
            plugins: Arc::new(plugins),
            by: UserId::new(),
        }
    }

    /// Installs `program` as the plugin `probe`, with `/usr` when `system`.
    async fn install(&self, program: &[u8], system: bool) {
        let source = tempfile::tempdir().unwrap();
        let description = json!({
            "format": 1, "protocol": 1, "name": "probe", "version": "1.0.0", "kind": "channel",
            "summary": "", "run": "bin/probe",
            "permissions": {
                "alerts": true,
                "https": [{"host": "$server", "methods": ["POST"]}],
                "secrets": [{"name": "token", "host": "$server", "in": "header",
                             "header": "authorization", "prefix": "Bearer "}],
                "system": system
            },
            "settings": [{"name": "who", "about": "Whom to call", "required": true}]
        });
        std::fs::write(source.path().join("plugin.json"), description.to_string()).unwrap();
        std::fs::create_dir(source.path().join("bin")).unwrap();
        std::fs::write(source.path().join("bin/probe"), program).unwrap();
        let (package, digest) = Package::pack(source.path(), &self.key).unwrap();
        let waiting = self.plugins.incoming().join("probe.hostrix-plugin");
        std::fs::write(waiting, package).unwrap();
        let permissions = self.plugins.list().packages[0].permissions.clone();
        let view = self
            .plugins
            .install(&digest, &permissions, false, self.by)
            .await
            .unwrap();
        assert_eq!(view.status, Status::Enabled);
    }

    async fn notify(&self, message: &str) -> HostrixResult<()> {
        let told = Told {
            at: "2026-12-22T08:30:00Z".parse().unwrap(),
            severity: Severity::Critical,
            title: "Alert".into(),
            message: message.into(),
            app: None,
            server: "paris".into(),
        };
        self.plugins.notify("probe", told).await
    }

    /// The body of the only request made, once its place and its secret are
    /// checked.
    fn sent(&self) -> String {
        let requests = self.web.0.lock().unwrap();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(requests[0].url.host_str(), Some("pager.example.org"));
        let secret = requests[0].headers["authorization"].to_str().unwrap();
        assert_eq!(secret, format!("Bearer {TOKEN}"));
        String::from_utf8(requests[0].body.clone()).unwrap()
    }
}

/// What a script does first, and how it asks: done when it is only tried.
const SHELL: &str = r#"#!/bin/sh
read -r call
case $call in *'"op":"trial"'*) echo '{"op":"done"}'; exit ;; esac
"#;

#[tokio::test]
async fn a_shell_plugin_asks_and_is_answered() {
    let Some(bwrap) = bubblewrap() else { return };
    let server = Server::new(bwrap, None, 32).await;
    let script = format!(
        r#"{SHELL}
echo '{{"op":"https","method":"POST","host":"$server","path":"/x","body":"from a shell"}}'
read -r answer
case $answer in
  *'"status":200'*'"body":"from a shell"'*) echo '{{"op":"done"}}' ;;
  *) echo '{{"op":"failed","message":"not that"}}' ;;
esac"#
    );
    server.install(script.as_bytes(), true).await;
    server.notify("full").await.unwrap();
    assert_eq!(server.sent(), "from a shell");
    // Nothing is left of its runs.
    let left = std::fs::read_dir(server.dir.path().join("cgroup/plugins"));
    assert_eq!(left.unwrap().count(), 0);

    // How it ends is told.
    let script = format!("{SHELL}echo 'cannot open the door' >&2; exit 3");
    let server = Server::new(bubblewrap().unwrap(), None, 32).await;
    server.install(script.as_bytes(), true).await;
    assert_eq!(
        server.notify("full").await.unwrap_err().to_string(),
        "unavailable: the plugin probe stopped before it said it was done (exit code 3); its \
         last error: cannot open the door"
    );
    // One that fills its standard error is stopped, whatever it says after.
    let script = format!("{SHELL}while :; do echo 'line of an error without end' >&2; done");
    let server = Server::new(bubblewrap().unwrap(), None, 32).await;
    server.install(script.as_bytes(), true).await;
    assert_eq!(
        server.notify("full").await.unwrap_err().to_string(),
        "unavailable: the plugin probe wrote more than 1 MiB on its standard error"
    );
}

/// All that a hostile plugin may try, and what it finds: nothing.
#[tokio::test]
async fn a_hostile_plugin_finds_no_way_out() {
    let Some(bwrap) = bubblewrap() else { return };
    let perl = Path::new("/usr/bin/perl").exists();
    missing_when(!perl, "no /usr/bin/perl here");
    if !perl {
        return;
    }
    let server = Server::new(bwrap, None, 64).await;
    // Both answer on this machine, and the plugin is given their addresses.
    let door = server.dir.path().join("door");
    let _unix = std::os::unix::net::UnixListener::bind(&door).unwrap();
    let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let secret = server.dir.path().join("secret");
    std::fs::write(&secret, "x").unwrap();
    let script = r#"#!/usr/bin/perl
use strict; $| = 1;
my $call = <STDIN>;
if ($call =~ /"op":"trial"/) { print "{\"op\":\"done\"}\n"; exit }
use Socket;
my @found;
sub finds { my ($what, $worked) = @_; push @found, "$what=" . ($worked ? "YES" : "no"); }
finds("passwd", open(my $a, "<", "/etc/passwd"));
finds("proc", -e "/proc/self/status");
finds("run", opendir(my $b, "/run"));
finds("secret", -e "SECRET");
finds("packages", -e "FOLDER/plugins/state.json");
my ($c, $d);
finds("unix", socket($c, PF_UNIX, SOCK_STREAM, 0) && connect($c, pack_sockaddr_un("DOOR")));
finds("tcp", socket($d, PF_INET, SOCK_STREAM, 0)
  && connect($d, pack_sockaddr_in(PORT, inet_aton("127.0.0.1"))));
finds("unshare", syscall(SYS_unshare, 0x10000000) == 0);
my ($none, $where, $type) = ("none", "/tmp", "tmpfs");
finds("mount", syscall(SYS_mount, $none, $where, $type, 0, 0) == 0);
finds("ptrace", syscall(SYS_ptrace, 16, 1, 0, 0) == 0);
finds("write", open(my $e, ">", "/plugin/mine"));
finds("change", open(my $f, ">>", "/plugin/bin/probe"));
finds("root", open(my $g, ">", "/mine"));
finds("kills", kill(0, TEST));
finds("environment", scalar(grep { !/^(HOME|LANG|PATH|PWD|TMPDIR)$/ } keys %ENV));
# Above 2, /dev/null alone may be there.
sub null { open(my $h, "<&=", $_[0]) or return 0; -c $h && (stat($h))[6] == 0x103 }
finds("descriptors", scalar(grep { syscall(SYS_fcntl, $_, 1, 0) >= 0 && !null($_) } 3 .. 4095));
finds("tmp", open(my $i, ">", "/tmp/mine"));
print "{\"op\":\"https\",\"method\":\"POST\",\"host\":\"\$server\",\"path\":\"/x\",\"body\":\"@found\"}\n";
my $answer = <STDIN>;
print $answer =~ /TOKEN/ ? "{\"op\":\"failed\",\"message\":\"seen\"}\n" : "{\"op\":\"done\"}\n";
"#
    .replace("SECRET", secret.to_str().unwrap())
    .replace("FOLDER", server.dir.path().to_str().unwrap())
    .replace("DOOR", door.to_str().unwrap())
    .replace("PORT", &tcp.local_addr().unwrap().port().to_string())
    .replace("TEST", &std::process::id().to_string())
    .replace("TOKEN", TOKEN)
    .replace("SYS_unshare", &libc::SYS_unshare.to_string())
    .replace("SYS_mount", &libc::SYS_mount.to_string())
    .replace("SYS_ptrace", &libc::SYS_ptrace.to_string())
    .replace("SYS_fcntl", &libc::SYS_fcntl.to_string());
    server.install(script.as_bytes(), true).await;
    server.notify("full").await.unwrap();
    assert_eq!(
        server.sent(),
        "passwd=no proc=no run=no secret=no packages=no unix=no tcp=no unshare=no mount=no \
         ptrace=no write=no change=no root=no kills=no environment=no descriptors=no tmp=YES"
    );
}

#[tokio::test]
async fn a_python_plugin_works() {
    let Some(bwrap) = bubblewrap() else { return };
    // The program itself: what goes through /etc/alternatives leads nowhere
    // without /etc.
    let python = (9..30)
        .map(|minor| format!("/usr/bin/python3.{minor}"))
        .rfind(|path| std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()));
    let Some(python) = python else {
        eprintln!("skipped: no /usr/bin/python3.N here");
        return;
    };
    let server = Server::new(bwrap, None, 128).await;
    let script = format!(
        r#"#!{python}
import json, subprocess, sys, threading
call = json.loads(sys.stdin.readline())
if call["op"] == "trial":
    print(json.dumps({{"op": "done"}}))
    sys.exit()
words = []
thread = threading.Thread(target=lambda: words.append("thread"))
thread.start()
thread.join()
words.append(subprocess.run(["echo", "child"], capture_output=True, text=True).stdout.strip())
words.append(call["notification"]["message"])
print(json.dumps({{"op": "https", "method": "POST", "host": "$server", "path": "/x",
                  "headers": {{"title": "é"}}, "body": " ".join(words)}}), flush=True)
answer = json.loads(sys.stdin.readline())
print(json.dumps({{"op": "done"}} if answer["body"] == " ".join(words)
                 else {{"op": "failed", "message": str(answer)}}))
"#
    );
    server.install(script.as_bytes(), true).await;
    server.notify("le disque est plein à 95 %").await.unwrap();
    assert_eq!(server.sent(), "thread child le disque est plein à 95 %");
}

/// The example of the documentation, with tokio and its threads.
#[tokio::test]
async fn the_example_in_rust_works() {
    let Some(bwrap) = bubblewrap() else { return };
    // Built by `cargo test` in the folder of the profile, unless this test
    // was asked for by its file.
    let here = std::env::current_exe().unwrap();
    let built = here
        .ancestors()
        .map(|folder| folder.join("examples/pager"))
        .find(|path| path.is_file());
    missing_when(built.is_none(), "examples/pager is not built");
    let Some(built) = built else { return };
    let server = Server::new(bwrap, None, 64).await;
    let stripped = server.dir.path().join("pager");
    let done = std::process::Command::new("strip")
        .args([Path::new("-o"), &stripped, &built])
        .status()
        .unwrap();
    assert!(done.success(), "strip (binutils) failed");
    server
        .install(&std::fs::read(&stripped).unwrap(), true)
        .await;
    server.notify("the disk is full").await.unwrap();
    let sent: Value = serde_json::from_str(&server.sent()).unwrap();
    assert_eq!(
        sent,
        json!({"to": "ana", "urgent": true, "text": "Alert: the disk is full"})
    );
}

/// The processes of this machine whose command holds `mark`.
fn processes(mark: &str) -> usize {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| std::fs::read(entry.ok()?.path().join("cmdline")).ok())
        .filter(|command| String::from_utf8_lossy(command).contains(mark))
        .count()
}

#[tokio::test]
async fn a_plugin_that_hangs_on_is_gone_once_it_is_revoked() {
    let Some(bwrap) = bubblewrap() else { return };
    let server = Server::new(bwrap, None, 32).await;
    // A child of its own, in a session of its own, that hears no signal but
    // the last one. Found by a time nobody else sleeps.
    let mark = format!("4{:09}", std::process::id());
    let script = format!(
        "{SHELL}trap '' TERM HUP INT PIPE; setsid sleep {mark} & sleep {mark} & wait; wait"
    );
    server.install(script.as_bytes(), true).await;
    assert_eq!(processes(&mark), 0);
    let run = {
        let plugins = Arc::clone(&server.plugins);
        let told = Told {
            at: "2026-12-22T08:30:00Z".parse().unwrap(),
            severity: Severity::Info,
            title: String::new(),
            message: String::new(),
            app: None,
            server: "paris".into(),
        };
        tokio::spawn(async move { plugins.notify("probe", told).await })
    };
    let started = Instant::now();
    while processes(&mark) < 2 {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "it did not start"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let stopping = Instant::now();
    server
        .plugins
        .revoke("plugin:probe", "it hangs on", server.by)
        .await
        .unwrap();
    assert!(stopping.elapsed() < Duration::from_secs(4));
    // The kernel takes those of a namespace whose first process is gone.
    let started = Instant::now();
    while processes(&mark) > 0 {
        assert!(started.elapsed() < Duration::from_secs(5), "still there");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let error = run.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("was stopped"), "{error}");
    assert!(server.web.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn what_is_missing_is_said_with_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    let cgroups = Some(dir.path().join("cgroup"));
    let why = async |sandbox: Bwrap| {
        let error = sandbox.ready().await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unavailable);
        error.to_string()
    };
    let bwrap = Some(PathBuf::from("/usr/bin/bwrap"));
    let said = why(Bwrap::new(None, cgroups.clone())).await;
    assert!(said.contains("install the package bubblewrap"), "{said}");
    let said = why(Bwrap::new(bwrap.clone(), None)).await;
    assert!(said.contains("not started by systemd"), "{said}");
    // Not a folder where a cgroup may be made: as with ProtectControlGroups.
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    let said = why(Bwrap::new(bwrap, Some(file))).await;
    assert!(said.contains("ProtectControlGroups"), "{said}");
    // A sandbox that does not start says why, in its own words.
    let broken = dir.path().join("bwrap");
    std::fs::write(
        &broken,
        "#!/bin/sh\necho 'No permissions to create a new namespace' >&2; exit 1\n",
    )
    .unwrap();
    let runs = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&broken, runs).unwrap();
    let said = why(Bwrap::new(Some(broken), cgroups)).await;
    assert!(
        said.contains("No permissions to create a new namespace"),
        "{said}"
    );
}

/// The limits for real, in the cgroup systemd delegates to hostrixd with
/// the unit of the package: run by `scripts/test-unit.sh`.
#[tokio::test]
async fn in_the_unit_the_limits_hold() {
    if std::env::var_os("CGROUP_DELEGATED").is_none() {
        eprintln!("skipped: not in a cgroup delegated by systemd");
        return;
    }
    let bwrap = bubblewrap().unwrap();
    // Once per process: it moves this one.
    let delegated = Delegated::detect().unwrap();
    let root = delegated.root().to_path_buf();
    // `new` tries the sandbox, and looks at the limits it has.
    let server = Server::new(bwrap.clone(), Some(root.clone()), 64).await;
    let perl = "#!/usr/bin/perl\nuse strict; $| = 1; my $call = <STDIN>;\n\
                if ($call =~ /\"op\":\"trial\"/) { print \"{\\\"op\\\":\\\"done\\\"}\\n\"; exit }\n";
    // Past its memory, the kernel stops it.
    // By a variable: Perl makes what is constant before it runs.
    let script = format!("{perl}my $n = 400; my $x = 'a' x ($n << 20); print length($x);");
    server.install(script.as_bytes(), true).await;
    let error = server.notify("full").await.unwrap_err().to_string();
    assert_eq!(
        error,
        "unavailable: the plugin probe used more than 64 MiB of memory (plugins.memory_mib)"
    );

    // No more processes than allowed, with memory enough for them.
    let server = Server::new(bwrap, Some(root.clone()), 256).await;
    let script = format!(
        "{perl}my $n = 0; for (1 .. 300) {{ my $pid = fork(); last unless defined $pid; \
         if (!$pid) {{ sleep 30; exit }} $n++ }}\n\
         print \"{{\\\"op\\\":\\\"failed\\\",\\\"message\\\":\\\"forked $n\\\"}}\\n\";"
    );
    server.install(script.as_bytes(), true).await;
    let error = server.notify("full").await.unwrap_err().to_string();
    let forked: u32 = error
        .rsplit("forked ")
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{error}"));
    assert!((50..128).contains(&forked), "{error}");

    // No cgroup of a plugin left (the files there are the kernel's).
    let left: Vec<PathBuf> = std::fs::read_dir(root.join("plugins"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}
