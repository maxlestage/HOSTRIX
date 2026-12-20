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
