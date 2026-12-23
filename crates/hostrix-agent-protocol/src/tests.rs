#![allow(clippy::unwrap_used)]

use super::*;

const KEY: [u8; 32] = [7; 32];
const NOW: i64 = 1_800_000_000_000;

fn heartbeat() -> Message {
    Message::Heartbeat {
        capacity: Capacity {
            cpu_millis: 2000,
            memory_mib: 4096,
            disk_mib: 20_000,
            ports: 900,
        },
        instances: 3,
    }
}

fn hello() -> Message {
    Message::Hello {
        node: NodeInfo {
            id: "node-1".into(),
            name: "paris-1".into(),
        },
        versions: vec![1, 2],
        software: "0.1.0".into(),
        arch: Some("aarch64".into()),
        machine: None,
    }
}

#[test]
fn a_message_goes_through_a_frame_and_back() {
    let mut sender = Sender::new(KEY, "node-1", 1).unwrap();
    let mut receiver = Receiver::new(KEY, "node-1");
    for message in [
        hello(),
        heartbeat(),
        Message::Command {
            id: 9,
            command: Command::Retire {
                instance: InstanceId::new(),
                grace: Duration::from_secs(10),
            },
        },
        Message::Done {
            id: 9,
            outcome: Outcome::Port { port: 21_004 },
        },
    ] {
        let envelope = sender.seal(&message, NOW).unwrap();
        let bytes = frame::encode(&envelope).unwrap();
        // Arrives in two pieces.
        assert!(frame::decode(&bytes[..3]).unwrap().is_none());
        assert!(frame::decode(&bytes[..bytes.len() - 1]).unwrap().is_none());
        let (decoded, used) = frame::decode(&bytes).unwrap().unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(receiver.open(&decoded, NOW + 50).unwrap(), message);
    }
}

#[test]
fn nothing_is_taken_twice_nor_out_of_its_window() {
    let mut sender = Sender::new(KEY, "node-1", 1).unwrap();
    let mut receiver = Receiver::new(KEY, "node-1");
    let sealed: Vec<Envelope> = (0..200)
        .map(|_| sender.seal(&heartbeat(), NOW).unwrap())
        .collect();

    receiver.open(&sealed[0], NOW).unwrap();
    let again = receiver.open(&sealed[0], NOW).unwrap_err().to_string();
    assert!(again.contains("already received"), "{again}");

    // Out of order, within the window: each once.
    receiver.open(&sealed[10], NOW).unwrap();
    receiver.open(&sealed[5], NOW).unwrap();
    assert!(receiver.open(&sealed[5], NOW).is_err());
    receiver.open(&sealed[150], NOW).unwrap();
    // 6 is now more than WINDOW behind 151.
    let old = receiver.open(&sealed[5 + 1], NOW).unwrap_err().to_string();
    assert!(old.contains("too old"), "{old}");
    receiver.open(&sealed[140], NOW).unwrap();
    assert!(receiver.open(&sealed[140], NOW).is_err());
}

#[test]
fn what_a_stranger_or_a_late_message_sends_is_refused() {
    let mut sender = Sender::new(KEY, "node-1", 1).unwrap();
    let mut receiver = Receiver::new(KEY, "node-1");
    let good = sender.seal(&heartbeat(), NOW).unwrap();

    // Another key.
    let mut stranger = Sender::new([8; 32], "node-1", 1).unwrap();
    let forged = stranger.seal(&heartbeat(), NOW).unwrap();
    assert!(
        receiver
            .open(&forged, NOW)
            .unwrap_err()
            .to_string()
            .contains("MAC")
    );

    // Anything changed after sealing.
    /// A change made to a sealed envelope.
    type Change = Box<dyn Fn(&mut Envelope)>;
    let changes: Vec<Change> = vec![
        Box::new(|e| e.body = e.body.replace("4096", "9999")),
        Box::new(|e| e.seq += 1),
        Box::new(|e| e.at += 1),
        Box::new(|e| e.mac = "00".repeat(32)),
        Box::new(|e| e.mac = "not hex".into()),
    ];
    for change in changes {
        let mut altered = good.clone();
        change(&mut altered);
        assert!(receiver.open(&altered, NOW).is_err(), "{altered:?}");
    }

    // Another sender, another version, a bad session.
    let mut other = Sender::new(KEY, "node-2", 1).unwrap();
    let theirs = other.seal(&heartbeat(), NOW).unwrap();
    assert!(
        receiver
            .open(&theirs, NOW)
            .unwrap_err()
            .to_string()
            .contains("node-2")
    );
    let mut newer = Sender::new(KEY, "node-1", 9).unwrap();
    let v9 = newer.seal(&heartbeat(), NOW).unwrap();
    assert!(
        receiver
            .open(&v9, NOW)
            .unwrap_err()
            .to_string()
            .contains("version 9")
    );
    assert!(Sender::new(KEY, "Node 1", 1).is_err());

    // Too late, or from the future.
    let late = receiver.open(&good, NOW + 301_000).unwrap_err().to_string();
    assert!(late.contains("check the clocks"), "{late}");
    assert!(receiver.open(&good, NOW - 301_000).is_err());
    // On time, it is taken.
    receiver.open(&good, NOW + 1000).unwrap();
}

#[test]
fn a_new_session_starts_from_its_start_and_an_old_one_never_comes_back() {
    let mut receiver = Receiver::new(KEY, "node-1");
    let mut first = Sender::new(KEY, "node-1", 1).unwrap();
    let first_hello = first.seal(&hello(), NOW).unwrap();
    receiver.open(&first_hello, NOW).unwrap();
    receiver
        .open(&first.seal(&heartbeat(), NOW).unwrap(), NOW)
        .unwrap();

    // The node restarted: a new session, from 1.
    let mut second = Sender::new(KEY, "node-1", 1).unwrap();
    assert_ne!(first.session(), second.session());
    let mut skipped = Sender::new(KEY, "node-1", 1).unwrap();
    skipped.seal(&hello(), NOW).unwrap();
    let not_from_start = skipped.seal(&heartbeat(), NOW).unwrap();
    assert!(receiver.open(&not_from_start, NOW).is_err());
    receiver
        .open(&second.seal(&hello(), NOW).unwrap(), NOW)
        .unwrap();
    receiver
        .open(&second.seal(&heartbeat(), NOW).unwrap(), NOW)
        .unwrap();

    // The hello of the first session, played again: refused.
    let replayed = receiver.open(&first_hello, NOW).unwrap_err().to_string();
    assert!(replayed.contains("another session"), "{replayed}");
}

#[test]
fn versions_are_agreed_and_newer_messages_do_not_break_older_peers() {
    assert_eq!(negotiate(&[1, 2, 3], &[2, 3, 4]), Some(3));
    assert_eq!(negotiate(&[1], &[1, 2]), Some(1));
    assert_eq!(negotiate(&[1], &[2]), None);
    assert_eq!(negotiate(VERSIONS, &[]), None);

    // A message of a newer peer, unknown here: read as such.
    let mut sender = Sender::new(KEY, "control", 1).unwrap();
    let mut receiver = Receiver::new(KEY, "control");
    let envelope = sender.seal_body(
        r#"{"type":"migrate_volume","from":"a","to":"b"}"#.into(),
        NOW,
    );
    assert_eq!(receiver.open(&envelope, NOW).unwrap(), Message::Unknown);
    let broken = sender.seal_body("not json".into(), NOW);
    assert_eq!(receiver.open(&broken, NOW).unwrap(), Message::Unknown);
}

#[test]
fn frames_that_are_too_large_or_broken_are_refused() {
    let mut huge = (u32::try_from(MAX_FRAME).unwrap() + 1)
        .to_be_bytes()
        .to_vec();
    huge.extend_from_slice(b"{}");
    assert!(frame::decode(&huge).is_err());
    let mut broken = 5u32.to_be_bytes().to_vec();
    broken.extend_from_slice(b"{nope");
    assert!(frame::decode(&broken).is_err());
    let mut extra = 2u32.to_be_bytes().to_vec();
    extra.extend_from_slice(b"{}");
    assert!(frame::decode(&extra).is_err(), "fields are missing");

    let mut sender = Sender::new(KEY, "control", 1).unwrap();
    let mut message = heartbeat();
    if let Message::Heartbeat { capacity, .. } = &mut message {
        capacity.ports = 1;
    }
    let mut envelope = sender.seal(&message, NOW).unwrap();
    envelope.body = "x".repeat(MAX_FRAME);
    assert!(frame::encode(&envelope).is_err());
}
