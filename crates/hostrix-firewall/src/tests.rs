use std::process::Command;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use hostrix_core::clock::{ManualClock, SharedClock, Timestamp};
use tokio::io::BufReader;

use super::*;

fn start() -> Timestamp {
    Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap()
}

fn firewall(recorder: &Arc<Recorder>, clock: &ManualClock) -> Firewall {
    let policy = Policy {
        trusted: vec!["198.51.100.0/24".parse().unwrap()],
        ..Policy::default()
    };
    let clock: SharedClock = Arc::new(clock.clone());
    Firewall::new(policy, GuardPolicy::default(), recorder.clone(), clock).unwrap()
}

const ATTACK: &str = "\
Server listening on 0.0.0.0 port 22.
Invalid user admin from 203.0.113.5 port 40001
Failed password for invalid user admin from 203.0.113.5 port 40001 ssh2
Accepted publickey for max from 198.51.100.20 port 50000 ssh2: ED25519 SHA256:x
Failed password for root from 198.51.100.20 port 50001 ssh2
Failed password for root from 198.51.100.20 port 50002 ssh2
Failed password for root from 198.51.100.20 port 50003 ssh2
Failed password for root from 198.51.100.20 port 50004 ssh2
Failed password for root from 198.51.100.20 port 50005 ssh2
Invalid user oracle from 203.0.113.5 port 40002
Failed password for invalid user oracle from 203.0.113.5 port 40002 ssh2
Connection closed by invalid user oracle 203.0.113.5 port 40002 [preauth]
Invalid user test from 203.0.113.5 port 40003
Failed password for invalid user test from 203.0.113.5 port 40003 ssh2
";

#[tokio::test]
async fn an_attack_read_in_the_journal_is_banned_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("firewall/bans.json");
    let recorder = Arc::new(Recorder::default());
    let clock = ManualClock::at(start());
    let firewall = firewall(&recorder, &clock).with_state_file(&file).unwrap();

    firewall.apply().await.unwrap();
    firewall
        .follow(BufReader::new(ATTACK.as_bytes()))
        .await
        .unwrap();

    // The attacker out for an hour; the administrator, trusted, never.
    let bans = firewall.bans();
    assert_eq!(bans.len(), 1, "{bans:?}");
    assert_eq!(bans[0].address, "203.0.113.5".parse::<IpAddr>().unwrap());
    assert_eq!(bans[0].until, start() + chrono::Duration::hours(1));
    let scripts = recorder.scripts();
    assert_eq!(scripts.len(), 2);
    assert!(scripts[0].contains("table inet hostrix {"));
    assert!(
        scripts[1].starts_with("add element inet hostrix banned4 { 203.0.113.5 timeout 3600s }")
    );

    // A restart: the ban is read back and written into the table.
    let recorder = Arc::new(Recorder::default());
    clock.advance(std::time::Duration::from_secs(600));
    let again = self::firewall(&recorder, &clock)
        .with_state_file(&file)
        .unwrap();
    assert_eq!(again.bans().len(), 1);
    again.apply().await.unwrap();
    assert!(recorder.scripts()[0].contains("elements = { 203.0.113.5 timeout 3000s }"));

    // Lifted by hand.
    assert!(
        again
            .unban("::ffff:203.0.113.5".parse().unwrap())
            .await
            .unwrap()
    );
    assert!(again.bans().is_empty());
    assert_eq!(
        recorder.scripts()[1],
        unban_script("203.0.113.5".parse().unwrap())
    );
    let kept: GuardState = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert!(kept.bans.is_empty());

    // Read back: no ban left in the table.
    let third = self::firewall(&recorder, &clock)
        .with_state_file(&file)
        .unwrap();
    assert!(!third.ruleset().contains("elements = { 203"));
}

#[tokio::test]
async fn a_ban_refused_by_nft_does_not_stop_the_reading() {
    let recorder = Arc::new(Recorder::default());
    let clock = ManualClock::at(start());
    let firewall = firewall(&recorder, &clock);
    recorder.refuse(true);
    assert!(firewall.apply().await.is_err());
    let lines = format!("{ATTACK}Invalid user x from 203.0.113.99 port 1\n").repeat(5);
    firewall
        .follow(BufReader::new(lines.as_bytes()))
        .await
        .unwrap();
    // Banned in memory all the same: applied with the table next time.
    assert_eq!(firewall.bans().len(), 2);
    recorder.refuse(false);
    firewall.apply().await.unwrap();
    let script = &recorder.scripts()[0];
    assert!(script.contains("203.0.113.5 timeout 3600s"), "{script}");
    assert!(script.contains("203.0.113.99 timeout 3600s"), "{script}");
}

#[test]
fn a_policy_that_would_lock_out_is_refused() {
    let clock: SharedClock = Arc::new(ManualClock::at(start()));
    let policy = Policy {
        ssh_ports: Vec::new(),
        ..Policy::default()
    };
    let error = Firewall::new(
        policy,
        GuardPolicy::default(),
        Arc::new(Recorder::default()),
        clock,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("no SSH port"), "{error}");
}

#[test]
fn a_damaged_state_file_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bans.json");
    std::fs::write(&file, "{").unwrap();
    let error = firewall(&Arc::new(Recorder::default()), &ManualClock::at(start()))
        .with_state_file(&file)
        .unwrap_err()
        .to_string();
    assert!(error.contains("cannot be read"), "{error}");
}

/// How to run `nft` in a network namespace of its own here: as root,
/// through a user namespace, or through `sudo`. None when nothing works.
fn isolated() -> Option<Vec<&'static str>> {
    let wrappers: [&[&str]; 3] = [
        &["unshare", "-n"],
        &["unshare", "-rn"],
        &["sudo", "-n", "unshare", "-n"],
    ];
    wrappers.into_iter().find_map(|wrapper| {
        let ok = Command::new(wrapper[0])
            .args(&wrapper[1..])
            .args(["nft", "list", "ruleset"])
            .output()
            .is_ok_and(|output| output.status.success());
        ok.then(|| wrapper.to_vec())
    })
}

/// The scripts as the kernel takes them, in a network namespace of its
/// own (the server's firewall is not touched). Skipped where `nft` cannot
/// run so, unless `NFT_REQUIRED` is set (the CI).
#[tokio::test]
async fn the_kernel_takes_the_rules() {
    let Some(wrapper) = isolated() else {
        assert!(
            std::env::var_os("NFT_REQUIRED").is_none(),
            "nft cannot run in a network namespace here"
        );
        eprintln!("skipped: nft cannot run in a network namespace here");
        return;
    };
    let now = start();
    let ban = |address: &str, minutes: i64, offence: u32| Ban {
        address: address.parse().unwrap(),
        until: now + chrono::Duration::minutes(minutes),
        offence,
    };
    let policy = Policy {
        ssh_ports: vec![22, 2222],
        udp_ports: vec![443],
        trusted: vec![
            "198.51.100.0/24".parse().unwrap(),
            "2001:db8:1::/48".parse().unwrap(),
        ],
        trusted_interfaces: vec!["docker0".to_owned(), "br-*".to_owned()],
        ..Policy::default()
    };
    let scripts = [
        policy.ruleset(&[ban("203.0.113.5", 60, 1)], now),
        // Again, the table there: replaced in one go.
        policy.ruleset(
            &[ban("203.0.113.5", 60, 1), ban("203.0.113.6", 120, 2)],
            now,
        ),
        ban_script(&ban("2001:db8:2::9", 30, 1), now).unwrap(),
        // Banned again: made from scratch.
        ban_script(&ban("2001:db8:2::9", 60, 2), now).unwrap(),
        unban_script("203.0.113.5".parse().unwrap()),
        // Lifting a ban that is not there is no error.
        unban_script("192.0.2.200".parse().unwrap()),
    ];
    let dir = tempfile::tempdir().unwrap();
    let mut shell = String::from("set -e\n");
    for (i, script) in scripts.iter().enumerate() {
        let file = dir.path().join(format!("{i}.nft"));
        std::fs::write(&file, script).unwrap();
        shell.push_str(&format!("nft -f {}\n", file.display()));
    }
    shell.push_str("nft list table inet hostrix\nnft list tables\n");
    let output = Command::new(wrapper[0])
        .args(&wrapper[1..])
        .args(["sh", "-c", &shell])
        .output()
        .unwrap();
    let listed = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}\n{listed}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(listed.contains("policy drop;"), "{listed}");
    assert!(listed.contains("203.0.113.6 timeout"), "{listed}");
    assert!(!listed.contains("203.0.113.5"), "lifted: {listed}");
    assert!(listed.contains("2001:db8:2::9 timeout"), "{listed}");
    assert!(listed.contains("198.51.100.0/24"), "{listed}");
    assert!(listed.contains("limit rate over 6/minute"), "{listed}");
    assert_eq!(
        listed.matches("table inet hostrix").count(),
        2,
        "one table: {listed}"
    );

    // Through NftCommand: the whole table goes in an empty namespace; a
    // ban alone, without its table, is refused and said.
    let nft = NftCommand::new("nft").wrapped(&wrapper);
    nft.run(&policy.ruleset(&[], now)).await.unwrap();
    let error = nft
        .run(&ban_script(&ban("203.0.113.7", 60, 1), now).unwrap())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("nft refused the rules"), "{error}");
}

/// A network namespace of its own, alive as long as this value: what `nft`
/// does there is kept from one command to the next, and touches nothing of
/// the server. None where the system does not allow it.
pub(crate) struct Namespace {
    holder: std::process::Child,
    wrapper: Vec<String>,
}

impl Namespace {
    pub(crate) fn new() -> Option<Self> {
        use std::io::{BufRead as _, BufReader as StdReader};
        // How to make it, and how to come back into it.
        // As root first (directly, or through sudo): users can be told
        // apart there. A user namespace last: the rules are taken, but
        // every process is the same user.
        let ways: [(&[&str], &[&str]); 3] = [
            (&["unshare", "-n"], &["nsenter", "-n"]),
            (
                &["sudo", "-n", "unshare", "-n"],
                &["sudo", "-n", "nsenter", "-n"],
            ),
            (&["unshare", "-rn"], &["nsenter", "-U", "-n"]),
        ];
        for (make, enter) in ways {
            let Ok(mut holder) = Command::new(make[0])
                .args(&make[1..])
                // Its own number, then nothing for two minutes.
                .args(["sh", "-c", "echo $$; exec sleep 120"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
            else {
                continue;
            };
            let mut line = String::new();
            let read = holder
                .stdout
                .take()
                .map(|out| StdReader::new(out).read_line(&mut line));
            let pid = line.trim().to_owned();
            if !matches!(read, Some(Ok(n)) if n > 0) || pid.parse::<u32>().is_err() {
                let _ = holder.kill();
                let _ = holder.wait();
                continue;
            }
            let mut wrapper: Vec<String> = enter.iter().map(|w| (*w).to_owned()).collect();
            wrapper.extend(["-t".to_owned(), pid]);
            let namespace = Namespace { holder, wrapper };
            let works = namespace
                .command("nft")
                .args(["list", "ruleset"])
                .output()
                .is_ok_and(|output| output.status.success());
            if works {
                return Some(namespace);
            }
        }
        None
    }

    /// The namespace, or the test skipped (never where `NFT_REQUIRED`).
    pub(crate) fn or_skip() -> Option<Self> {
        let namespace = Self::new();
        if namespace.is_none() {
            assert!(
                std::env::var_os("NFT_REQUIRED").is_none(),
                "nft cannot run in a network namespace here"
            );
            eprintln!("skipped: nft cannot run in a network namespace here");
        }
        namespace
    }

    /// `program` run in the namespace.
    pub(crate) fn command(&self, program: &str) -> Command {
        let mut command = Command::new(&self.wrapper[0]);
        command.args(&self.wrapper[1..]).arg(program);
        command
    }

    /// `nft` run in the namespace.
    pub(crate) fn nft(&self) -> NftCommand {
        let wrapper: Vec<&str> = self.wrapper.iter().map(String::as_str).collect();
        NftCommand::new("nft").wrapped(&wrapper)
    }
}

impl Drop for Namespace {
    fn drop(&mut self) {
        let _ = self.holder.kill();
        let _ = self.holder.wait();
    }
}

mod safely {
    use std::time::Duration;

    use super::*;
    use crate::safe::{self, Confirmation, Outcome, Proof, Unproved};

    /// A proof that fails, saying `0`.
    struct Fails(&'static str);

    #[async_trait::async_trait]
    impl Proof for Fails {
        async fn holds(&self) -> Result<(), String> {
            Err(self.0.to_owned())
        }
    }

    fn rules(port: u16) -> String {
        Policy {
            ssh_ports: vec![port],
            ..Policy::default()
        }
        .ruleset(&[], start())
    }

    #[tokio::test]
    async fn rules_the_kernel_refuses_change_nothing() {
        let kernel = Recorder::default();
        safe::apply(&kernel, TABLE, &rules(22), &Unproved)
            .await
            .unwrap();
        let before = kernel.table(TABLE).await.unwrap();
        kernel.refuse_holding("tcp dport { 80, 443, 2222 } accept");
        let refused = safe::apply(&kernel, TABLE, &rules(2222), &Unproved)
            .await
            .unwrap_err();
        assert_eq!(
            refused.kind(),
            hostrix_core::ErrorKind::InvalidInput,
            "{refused}"
        );
        let said = refused.to_string();
        assert!(said.contains("refused before anything changed"), "{said}");
        assert_eq!(kernel.scripts().len(), 1, "only the first rules were run");
        assert_eq!(kernel.table(TABLE).await.unwrap(), before);
    }

    #[tokio::test]
    async fn rules_that_do_not_hold_are_taken_back() {
        let kernel = Recorder::default();
        // The first rules ever: taken back, nothing is left.
        let outcome = safe::apply(&kernel, TABLE, &rules(22), &Fails("SSH no longer answers"))
            .await
            .unwrap();
        assert_eq!(
            outcome,
            Outcome::RolledBack {
                why: "SSH no longer answers".into()
            }
        );
        assert_eq!(kernel.table(TABLE).await.unwrap(), None);

        // Rules in place: the ones before come back as they were.
        let Outcome::Applied(first) = safe::apply(&kernel, TABLE, &rules(22), &Unproved)
            .await
            .unwrap()
        else {
            panic!("the first rules hold");
        };
        assert!(!first.had_rules());
        let before = kernel.table(TABLE).await.unwrap().unwrap();
        assert!(
            before.contains("tcp dport { 22, 80, 443 } accept"),
            "{before}"
        );
        let outcome = safe::apply(&kernel, TABLE, &rules(2222), &Fails("locked out"))
            .await
            .unwrap();
        assert!(matches!(outcome, Outcome::RolledBack { .. }));
        assert_eq!(kernel.table(TABLE).await.unwrap().unwrap(), before);
        // Applied then put back: two scripts more, each one transaction.
        let scripts = kernel.scripts();
        assert_eq!(scripts.len(), 5);
        assert!(scripts[3].contains("2222"));
        assert!(scripts[4].starts_with("table inet hostrix\ndelete table inet hostrix\n"));
        assert!(scripts[4].contains("tcp dport { 22, 80, 443 } accept"));

        // The table read back is the proof by default: the ports asked for
        // are let in.
        let clock = ManualClock::default();
        let kernel = Arc::new(Recorder::default());
        let firewall = firewall(&kernel, &clock);
        assert!(matches!(
            firewall.apply_safely().await.unwrap(),
            Outcome::Applied(_)
        ));
        let proof = safe::InPlace {
            nft: kernel.as_ref(),
            table: TABLE,
            holding: vec!["tcp dport 2222 accept".into()],
        };
        let missing = proof.holds().await.unwrap_err();
        assert!(
            missing.contains("does not hold `tcp dport 2222 accept`"),
            "{missing}"
        );
    }

    #[tokio::test]
    async fn rules_that_cannot_be_put_back_are_said_loudly() {
        let kernel = Recorder::default();
        safe::apply(&kernel, TABLE, &rules(22), &Unproved)
            .await
            .unwrap();
        struct Breaks<'a>(&'a Recorder);
        #[async_trait::async_trait]
        impl Proof for Breaks<'_> {
            async fn holds(&self) -> Result<(), String> {
                // From now on the kernel takes nothing more.
                self.0.refuse(true);
                Err("the API no longer answers".into())
            }
        }
        let error = safe::apply(&kernel, TABLE, &rules(2222), &Breaks(&kernel))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), hostrix_core::ErrorKind::Unavailable);
        let said = error.to_string();
        assert!(said.contains("the API no longer answers"), "{said}");
        assert!(said.contains("could not be put back"), "{said}");
    }

    #[tokio::test]
    async fn rules_nobody_confirms_return_to_what_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let kernel = Recorder::default();
        safe::apply(&kernel, TABLE, &rules(22), &Unproved)
            .await
            .unwrap();
        let before = kernel.table(TABLE).await.unwrap();
        let confirmation = Confirmation::new(
            dir.path().join("firewall-confirmed"),
            Duration::from_millis(300),
        );

        // Confirmed in time: kept.
        confirmation.open().unwrap();
        let Outcome::Applied(undo) = safe::apply(&kernel, TABLE, &rules(2222), &Unproved)
            .await
            .unwrap()
        else {
            panic!("the rules hold");
        };
        assert!(undo.had_rules());
        confirmation.confirm().unwrap();
        assert!(confirmation.wait(&kernel, &undo).await.unwrap());
        assert!(kernel.table(TABLE).await.unwrap().unwrap().contains("2222"));

        // A confirmation given for other rules does not count for these.
        confirmation.open().unwrap();
        assert!(!confirmation.given());
        assert!(!confirmation.wait(&kernel, &undo).await.unwrap());
        assert_eq!(kernel.table(TABLE).await.unwrap(), before);
    }

    /// The same against the kernel, in a network namespace of its own.
    #[tokio::test]
    async fn the_kernel_puts_the_rules_back() {
        let Some(namespace) = Namespace::or_skip() else {
            return;
        };
        let nft = namespace.nft();
        assert_eq!(nft.table(TABLE).await.unwrap(), None);
        // A first table that does not hold leaves nothing.
        let outcome = safe::apply(&nft, TABLE, &rules(22), &Fails("no"))
            .await
            .unwrap();
        assert!(matches!(outcome, Outcome::RolledBack { .. }));
        assert_eq!(nft.table(TABLE).await.unwrap(), None);

        // The rules of a firewall, read back as written.
        let clock = ManualClock::default();
        clock.set(start());
        let policy = Policy {
            ssh_ports: vec![22],
            trusted: vec!["198.51.100.0/24".parse().unwrap()],
            ..Policy::default()
        };
        let firewall = Firewall::new(
            policy,
            GuardPolicy::default(),
            Arc::new(nft.clone()),
            Arc::new(clock.clone()),
        )
        .unwrap();
        assert!(matches!(
            firewall.apply_safely().await.unwrap(),
            Outcome::Applied(_)
        ));
        // A ban in it: what is put back holds it too.
        firewall
            .nft()
            .run(
                &ban_script(
                    &Ban {
                        address: "203.0.113.5".parse().unwrap(),
                        until: start() + chrono::Duration::hours(1),
                        offence: 1,
                    },
                    start(),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let before = nft.table(TABLE).await.unwrap().unwrap();
        assert!(
            before.contains("tcp dport { 22, 80, 443 } accept"),
            "{before}"
        );
        assert!(before.contains("203.0.113.5"), "{before}");

        // One port alone is listed without braces: still found.
        let alone = Policy {
            ssh_ports: vec![2222],
            tcp_ports: Vec::new(),
            ..Policy::default()
        };
        let proof = safe::InPlace {
            nft: &nft,
            table: TABLE,
            holding: alone.must_hold(),
        };
        let outcome = safe::apply(&nft, TABLE, &alone.ruleset(&[], start()), &proof)
            .await
            .unwrap();
        let Outcome::Applied(undo) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(
            nft.table(TABLE)
                .await
                .unwrap()
                .unwrap()
                .contains("tcp dport 2222 accept")
        );
        // Put back: the table before, its ban in it.
        undo.run(&nft).await.unwrap();
        assert_eq!(nft.table(TABLE).await.unwrap().unwrap(), before);

        // New rules that do not hold: the ones before, untouched.
        let outcome = safe::apply(&nft, TABLE, &rules(2222), &Fails("locked out"))
            .await
            .unwrap();
        assert_eq!(
            outcome,
            Outcome::RolledBack {
                why: "locked out".into()
            }
        );
        assert_eq!(nft.table(TABLE).await.unwrap().unwrap(), before);

        // Rules the kernel does not take: refused before anything changes.
        let wrong = rules(22).replace("ct state invalid drop", "ct state invalid dropp");
        let refused = safe::apply(&nft, TABLE, &wrong, &Unproved)
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("refused before anything changed"),
            "{refused}"
        );
        assert_eq!(nft.table(TABLE).await.unwrap().unwrap(), before);

        // Nobody confirms: back to what they were.
        let dir = tempfile::tempdir().unwrap();
        let confirmation =
            Confirmation::new(dir.path().join("confirmed"), Duration::from_millis(200));
        confirmation.open().unwrap();
        let Outcome::Applied(undo) = safe::apply(&nft, TABLE, &rules(2222), &Unproved)
            .await
            .unwrap()
        else {
            panic!("the rules hold");
        };
        assert!(!confirmation.wait(&nft, &undo).await.unwrap());
        assert_eq!(nft.table(TABLE).await.unwrap().unwrap(), before);
    }
}

mod between_apps {
    use std::collections::BTreeSet;
    use std::io::{BufRead as _, BufReader as StdReader};
    use std::net::SocketAddr;
    use std::process::{Child, Stdio};

    use super::*;
    use crate::apps::{APPS_TABLE, Segment, Segments, valid_key};
    use crate::safe::{self, Dialer, Outcome, StillReached, Unproved};

    /// hostrixd, in these tests.
    const HOSTRIX: u32 = 997;
    /// The users of two applications.
    const SHOP: u32 = 61500;
    const BLOG: u32 = 61501;

    fn segment(key: &str, user: u32, own: &[u16], reach: &[u16]) -> Segment {
        Segment {
            key: key.to_owned(),
            own: own.iter().copied().collect(),
            reach: reach.iter().copied().collect(),
            users: Some(BTreeSet::from([user])),
            addresses: BTreeSet::new(),
        }
    }

    /// Two applications: the instances on 21000-21999, the services on
    /// 22000-22999. The shop may reach the service 22002.
    fn segments() -> Segments {
        Segments {
            guarded: vec![21000..=21999, 22000..=22999],
            trusted_users: BTreeSet::from([HOSTRIX]),
            bridges: vec!["docker0".to_owned(), "br-*".to_owned()],
            apps: vec![
                segment("shop", SHOP, &[21007], &[22002]),
                segment("blog", BLOG, &[21008], &[]),
            ],
        }
    }

    #[test]
    fn the_rules_say_who_reaches_what() {
        let segments = segments();
        assert!(segments.problems().is_empty(), "{:?}", segments.problems());
        let script = segments.script(&BTreeSet::new());
        // The table is never removed: what systemd put in its sets stays.
        assert!(script.contains("table inet hostrix_apps\n"));
        assert!(!script.contains("delete table"), "{script}");
        for line in [
            "add element inet hostrix_apps guarded { 21000-21999, 22000-22999 }",
            "add rule inet hostrix_apps out oifname != \"lo\" return",
            "add rule inet hostrix_apps out ct state established,related accept",
            "add rule inet hostrix_apps out th dport != @guarded return",
            "add rule inet hostrix_apps out meta skuid { 0, 997 } accept",
            "add element inet hostrix_apps own_shop { 21007 }",
            "add element inet hostrix_apps reach_shop { 22002 }",
            "add element inet hostrix_apps u_shop { 61500 }",
            "add rule inet hostrix_apps out meta skuid @u_shop th dport @own_shop accept",
            "add rule inet hostrix_apps out meta skuid @u_shop th dport @reach_shop accept",
            "add rule inet hostrix_apps out meta skuid @u_blog th dport @reach_blog accept",
            "add rule inet hostrix_apps in iifname \"br-*\" jump containers",
            "add rule inet hostrix_apps containers ip saddr @c_shop th dport @reach_shop accept",
        ] {
            assert!(script.contains(line), "{line}\n{script}");
        }
        // Refused last, whoever it is.
        let rules: Vec<&str> = script
            .lines()
            .filter(|l| l.starts_with("add rule inet hostrix_apps out"))
            .collect();
        assert_eq!(rules.last(), Some(&"add rule inet hostrix_apps out reject"));
        // Nothing the blog may reach: its set is emptied, nothing added.
        assert!(script.contains("flush set inet hostrix_apps reach_blog\n"));
        assert!(!script.contains("add element inet hostrix_apps reach_blog"));

        // A set systemd fills is declared, never emptied.
        let mut by_systemd = segments.clone();
        by_systemd.apps[0].users = None;
        let script = by_systemd.script(&BTreeSet::new());
        assert!(script.contains("add set inet hostrix_apps u_shop { typeof meta skuid; }"));
        assert!(!script.contains("flush set inet hostrix_apps u_shop"));
        assert!(script.contains("flush set inet hostrix_apps u_blog"));

        // An application gone: its sets go, once no rule names them.
        let mut without = segments.clone();
        without.apps.pop();
        let script = without.script(&BTreeSet::from(["blog".to_owned(), "shop".to_owned()]));
        assert!(script.contains("delete set inet hostrix_apps reach_blog"));
        assert!(
            !script.contains("delete set inet hostrix_apps reach_shop"),
            "still there"
        );
        let flushed = script.find("flush chain inet hostrix_apps out").unwrap();
        let deleted = script.find("delete set inet hostrix_apps u_blog").unwrap();
        assert!(flushed < deleted);
        assert!(!script.contains("@u_blog"));
    }

    #[test]
    fn what_cannot_be_written_safely_is_said() {
        let mut segments = segments();
        segments.apps[0].key = "shop; flush ruleset".into();
        segments.apps[1].reach.insert(22);
        segments.bridges.push("eth0\"; drop".into());
        segments.guarded.push(0..=10);
        let problems = segments.problems().join("\n");
        for said in [
            "cannot name the sets of an application",
            "port 22 of `blog` is not one of the ports kept",
            "is not an interface name",
            "0-10 is not a range of ports",
        ] {
            assert!(problems.contains(said), "{said}: {problems}");
        }
        // Never written all the same.
        let script = segments.script(&BTreeSet::from(["x; flush ruleset".to_owned()]));
        assert!(!script.contains("flush ruleset"), "{script}");
        assert!(!script.contains("eth0"), "{script}");
        assert!(valid_key("a1b2c3d4e5f60718") && !valid_key("") && !valid_key("A"));
        let twice = Segments {
            apps: vec![segment("shop", 1, &[], &[]), segment("shop", 2, &[], &[])],
            ..self::segments()
        };
        assert!(
            twice
                .problems()
                .join(" ")
                .contains("two applications are named `shop`")
        );
        let none = Segments::default();
        assert!(none.problems().join(" ").contains("no port is kept"));
    }

    /// Listens and connects on the loopback of the namespace as a user or
    /// another: what the rules tell apart.
    const PROBE: &str = r#"
import fcntl, os, signal, socket, struct, sys

# Never outlives the test by much, whatever happens to who started it.
signal.alarm(90)

def become(user):
    os.setgroups([])
    os.setgid(user)
    os.setuid(user)

what = sys.argv[1]
if what == "up":
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    fcntl.ioctl(s, 0x8914, struct.pack("16sH", b"lo", 0x1 | 0x40))
elif what == "can":
    become(int(sys.argv[2]))
    print("yes")
elif what == "listen":
    become(int(sys.argv[2]))
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("127.0.0.1", int(sys.argv[3])))
    s.listen(16)
    print("listening", flush=True)
    while True:
        c, _ = s.accept()
        c.sendall(b"ok")
        c.close()
elif what == "connect":
    become(int(sys.argv[2]))
    for port in sys.argv[3:]:
        s = socket.socket()
        s.settimeout(3)
        try:
            s.connect(("127.0.0.1", int(port)))
            print(port, "open" if s.recv(2) == b"ok" else "odd")
        except ConnectionRefusedError:
            print(port, "refused")
        except Exception as e:
            print(port, "failed", type(e).__name__)
"#;

    /// The loopback of a namespace, with listeners, tried as one user or
    /// another.
    struct Loopback<'a> {
        namespace: &'a Namespace,
        probe: std::path::PathBuf,
        listeners: Vec<Child>,
    }

    impl std::fmt::Debug for Loopback<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Loopback")
        }
    }

    impl Loopback<'_> {
        fn python(&self, args: &[&str]) -> Command {
            let mut command = self.namespace.command("python3");
            command.arg(&self.probe).args(args);
            command
        }

        fn listen(&mut self, user: u32, port: u16) {
            let mut child = self
                .python(&["listen", &user.to_string(), &port.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut line = String::new();
            StdReader::new(child.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            assert_eq!(line.trim(), "listening", "port {port} as {user}");
            self.listeners.push(child);
        }

        /// The ports of `ports` that `user` reaches.
        fn reached(&self, user: u32, ports: &[u16]) -> Vec<u16> {
            let mut args = vec!["connect".to_owned(), user.to_string()];
            args.extend(ports.iter().map(u16::to_string));
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let output = self.python(&args).output().unwrap();
            let said = String::from_utf8_lossy(&output.stdout).into_owned();
            let mut open = Vec::new();
            for line in said.lines() {
                let (port, state) = line.split_once(' ').unwrap();
                match state {
                    "open" => open.push(port.parse().unwrap()),
                    "refused" => {}
                    other => panic!("port {port} as {user}: {other}"),
                }
            }
            open
        }
    }

    impl Drop for Loopback<'_> {
        fn drop(&mut self) {
            for listener in &mut self.listeners {
                let _ = listener.kill();
                let _ = listener.wait();
            }
        }
    }

    /// Connects as hostrixd would.
    #[derive(Debug)]
    struct AsHostrix<'a>(&'a Loopback<'a>);

    #[async_trait::async_trait]
    impl Dialer for AsHostrix<'_> {
        async fn answering(&self, to: &[SocketAddr]) -> HostrixResult<Vec<SocketAddr>> {
            let ports: Vec<u16> = to.iter().map(SocketAddr::port).collect();
            let open = self.0.reached(HOSTRIX, &ports);
            Ok(to
                .iter()
                .filter(|address| open.contains(&address.port()))
                .copied()
                .collect())
        }
    }

    /// The rules as the kernel takes and applies them, in a network
    /// namespace of its own: real connections, each as its user.
    #[tokio::test]
    async fn the_kernel_keeps_applications_apart() {
        let Some(namespace) = Namespace::or_skip() else {
            return;
        };
        let nft = namespace.nft();
        let none = BTreeSet::new();

        // The kernel takes the script, again and again: nothing is removed.
        let mut segments = segments();
        segments.apps[0]
            .addresses
            .insert("172.18.0.7".parse().unwrap());
        for _ in 0..2 {
            let outcome = safe::apply(&nft, APPS_TABLE, &segments.script(&none), &Unproved)
                .await
                .unwrap();
            assert!(matches!(outcome, Outcome::Applied(_)));
        }
        let listed = nft.table(APPS_TABLE).await.unwrap().unwrap();
        for held in segments.must_hold() {
            assert!(listed.contains(&held), "{held}\n{listed}");
        }
        assert!(listed.contains("172.18.0.7"), "{listed}");
        assert_eq!(
            listed.matches("reject with tcp reset").count(),
            2,
            "{listed}"
        );

        // A set filled from outside (as systemd does) keeps what it holds
        // when the rules are written again.
        let mut by_systemd = segments.clone();
        by_systemd.apps[0].users = None;
        nft.run(&by_systemd.script(&none)).await.unwrap();
        nft.run("add element inet hostrix_apps u_shop { 61777 }\n")
            .await
            .unwrap();
        nft.run(&by_systemd.script(&none)).await.unwrap();
        let listed = nft.table(APPS_TABLE).await.unwrap().unwrap();
        assert!(listed.contains("61777"), "{listed}");

        // An application gone: its sets with it.
        let mut without = segments.clone();
        without.apps.pop();
        nft.run(&without.script(&BTreeSet::from(["blog".to_owned()])))
            .await
            .unwrap();
        let listed = nft.table(APPS_TABLE).await.unwrap().unwrap();
        assert!(!listed.contains("blog"), "{listed}");
        assert!(listed.contains("set own_shop"), "{listed}");
        nft.run(&Segments::removal()).await.unwrap();
        assert_eq!(nft.table(APPS_TABLE).await.unwrap(), None);

        // Real connections, where users can be told apart.
        let dir = tempfile::tempdir().unwrap();
        let probe = dir.path().join("probe.py");
        std::fs::write(&probe, PROBE).unwrap();
        let mut loopback = Loopback {
            namespace: &namespace,
            probe,
            listeners: Vec::new(),
        };
        let can = loopback
            .python(&["can", &SHOP.to_string()])
            .output()
            .is_ok_and(|output| output.stdout.starts_with(b"yes"));
        if !can {
            assert!(
                std::env::var_os("NFT_REQUIRED").is_none(),
                "python3 as root is needed to try the rules between applications"
            );
            eprintln!("skipped: no python3 as root here, the connections are not tried");
            return;
        }
        assert!(loopback.python(&["up"]).status().unwrap().success());
        // An instance of each, two services of hostrixd, and a port that is
        // not kept.
        loopback.listen(SHOP, 21007);
        loopback.listen(BLOG, 21008);
        loopback.listen(HOSTRIX, 22001);
        loopback.listen(HOSTRIX, 22002);
        loopback.listen(BLOG, 30000);
        let all = [21007, 21008, 22001, 22002, 30000];
        // Without rules, everyone reaches everything.
        assert_eq!(loopback.reached(SHOP, &all), all);

        let segments = self::segments();
        nft.run(&segments.script(&none)).await.unwrap();
        // The shop: its own instance, the service it was given, and what is
        // not kept; neither the blog's instance nor the other service.
        assert_eq!(loopback.reached(SHOP, &all), [21007, 22002, 30000]);
        // The blog was given nothing: its own instance only.
        assert_eq!(loopback.reached(BLOG, &all), [21008, 30000]);
        // hostrixd and root reach everything.
        assert_eq!(loopback.reached(HOSTRIX, &all), all);
        assert_eq!(loopback.reached(0, &all), all);
        // Anyone else, nothing of what is kept.
        assert_eq!(loopback.reached(61999, &all), [30000]);

        // What is given changes at once, no instance started again.
        let mut changed = segments.clone();
        changed.apps[0].reach.clear();
        changed.apps[1].reach.insert(22001);
        nft.run(&changed.script(&none)).await.unwrap();
        assert_eq!(loopback.reached(SHOP, &all), [21007, 30000]);
        assert_eq!(loopback.reached(BLOG, &all), [21008, 22001, 30000]);

        // Rules that would cut hostrixd from its instances (its user is not
        // the one they say) are taken back: it reaches them as before.
        let dialer = AsHostrix(&loopback);
        let instances: Vec<SocketAddr> = [21007, 21008]
            .iter()
            .map(|port| SocketAddr::from(([127, 0, 0, 1], *port)))
            .collect();
        let answered = dialer.answering(&instances).await.unwrap();
        assert_eq!(answered, instances);
        let before = nft.table(APPS_TABLE).await.unwrap().unwrap();
        let mut wrong = changed.clone();
        wrong.trusted_users = BTreeSet::from([998]);
        let proof = StillReached {
            dialer: &dialer,
            answered,
        };
        let outcome = safe::apply(&nft, APPS_TABLE, &wrong.script(&none), &proof)
            .await
            .unwrap();
        let Outcome::RolledBack { why } = outcome else {
            panic!("{outcome:?}");
        };
        assert!(
            why.contains("127.0.0.1:21007") && why.contains("no longer answers"),
            "{why}"
        );
        assert_eq!(nft.table(APPS_TABLE).await.unwrap().unwrap(), before);
        assert_eq!(loopback.reached(HOSTRIX, &all), all);
        assert_eq!(loopback.reached(BLOG, &all), [21008, 22001, 30000]);
    }
}
