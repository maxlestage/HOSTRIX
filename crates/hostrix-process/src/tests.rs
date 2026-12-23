use std::collections::BTreeSet;
use std::sync::Mutex;

use super::*;

#[test]
fn signals_are_named_and_read() {
    assert_eq!("SIGTERM".parse::<Signal>().unwrap(), Signal::Term);
    assert_eq!("usr1".parse::<Signal>().unwrap(), Signal::Usr1);
    assert!("SIGSTOP".parse::<Signal>().is_err());
    assert_eq!(Signal::Hup.name(), "HUP");
}

#[test]
fn init_and_every_process_are_never_signalled() {
    assert!(signal(0, Signal::Kill).is_err());
    assert!(signal(1, Signal::Term).is_err());
    assert!(signal_group(1, Signal::Kill).is_err());
}

/// A shell running `script` in its own group, and its pid (the group).
#[cfg(target_os = "linux")]
fn group(script: &str) -> (std::process::Child, u32) {
    use std::os::unix::process::CommandExt as _;
    let child = std::process::Command::new("sh")
        .args(["-c", script])
        .process_group(0)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    (child, pid)
}

#[cfg(target_os = "linux")]
async fn reap(mut child: std::process::Child) {
    let _ = tokio::task::spawn_blocking(move || child.wait()).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_group_stops_gracefully_or_is_killed() {
    let (child, pgid) = group("sleep 30 & sleep 30 & wait");
    for _ in 0..100 {
        if group_members(pgid).len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        group_members(pgid).len() >= 3,
        "the shell and its two sleepers"
    );
    assert!(alive(pgid));
    let reaper = tokio::spawn(reap(child));
    assert_eq!(
        terminate_group(pgid, Duration::from_secs(5)).await.unwrap(),
        Ending::Graceful
    );
    assert!(group_members(pgid).is_empty());
    reaper.await.unwrap();

    let ready = tempfile_path();
    let (child, pgid) = group(&format!("trap '' TERM; echo ready > {ready}; sleep 30"));
    written(&ready, "ready\n").await;
    let _ = std::fs::remove_file(ready);
    let reaper = tokio::spawn(reap(child));
    let started = Instant::now();
    assert_eq!(
        terminate_group(pgid, Duration::from_millis(300))
            .await
            .unwrap(),
        Ending::Killed
    );
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert!(!alive(pgid));
    reaper.await.unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_signal_reaches_the_application() {
    let marker = tempfile_path();
    let script = format!(
        "trap 'echo reloaded > {marker}' HUP; echo ready > {marker}; while true; do sleep 0.05; done"
    );
    let (child, pid) = group(&script);
    // Before its trap, the signal would end it.
    written(&marker, "ready\n").await;
    assert!(signal(pid, Signal::Hup).unwrap());
    written(&marker, "reloaded\n").await;
    let reaper = tokio::spawn(reap(child));
    terminate_group(pid, Duration::from_secs(2)).await.unwrap();
    reaper.await.unwrap();
    let _ = std::fs::remove_file(marker);
    assert!(
        !signal(pid, Signal::Term).unwrap(),
        "no such process any more"
    );
}

/// Waits for `file` to hold `text`, however busy the machine is.
#[cfg(target_os = "linux")]
async fn written(file: &str, text: &str) {
    for _ in 0..1000 {
        if std::fs::read_to_string(file).is_ok_and(|t| t == text) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{file} never held {text:?}");
}

#[cfg(target_os = "linux")]
fn tempfile_path() -> String {
    std::env::temp_dir()
        .join(format!("hostrix-signal-{}", InstanceId::new()))
        .display()
        .to_string()
}

#[test]
fn ports_are_handed_out_once_and_kept_across_restarts() {
    let ports = Ports::with_probe(41000..=41003, |_| true).unwrap();
    let app = AppId::new();
    let (a, b, c) = (InstanceId::new(), InstanceId::new(), InstanceId::new());
    assert_eq!(ports.lease(app, a).unwrap(), 41000);
    assert_eq!(ports.lease(app, b).unwrap(), 41001);
    assert_eq!(
        ports.lease(app, a).unwrap(),
        41000,
        "the same instance, the same port"
    );
    assert_eq!(ports.release(a), Some(41000));
    assert_eq!(
        ports.lease(app, c).unwrap(),
        41000,
        "a port given back is given again"
    );
    assert_eq!(
        ports.lease(app, a).unwrap(),
        41002,
        "its old port is taken now"
    );
    ports.release(a);
    assert_eq!(
        ports.lease(app, a).unwrap(),
        41002,
        "a restart gets its port back"
    );
    assert_eq!(ports.leases().len(), 3);
}

#[test]
fn busy_ports_are_skipped_and_the_range_can_run_out() {
    let busy: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::from([41000]));
    let busy = Arc::new(busy);
    let probe = {
        let busy = Arc::clone(&busy);
        move |port| !busy.lock().unwrap().contains(&port)
    };
    let ports = Ports::with_probe(41000..=41001, probe).unwrap();
    let app = AppId::new();
    assert_eq!(
        ports.lease(app, InstanceId::new()).unwrap(),
        41001,
        "something else listens on 41000"
    );
    let error = ports.lease(app, InstanceId::new()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("every port from 41000 to 41001 is taken"),
        "{error}"
    );
    busy.lock().unwrap().clear();
    assert_eq!(ports.lease(app, InstanceId::new()).unwrap(), 41000);
    assert_eq!(ports.release_app(app).len(), 2);
    assert!(ports.leases().is_empty());
}

#[test]
fn leases_are_restored_after_a_restart_of_hostrix() {
    let ports = Ports::with_probe(41000..=41010, |_| true).unwrap();
    let (app, instance) = (AppId::new(), InstanceId::new());
    ports
        .restore(Lease {
            port: 41005,
            app,
            instance,
        })
        .unwrap();
    assert_eq!(ports.lease(app, instance).unwrap(), 41005);
    let other = Lease {
        port: 41005,
        app,
        instance: InstanceId::new(),
    };
    assert!(ports.restore(other).is_err());
    assert!(
        ports
            .restore(Lease {
                port: 80,
                app,
                instance
            })
            .is_err()
    );
    // A configuration can give a reversed range.
    let (start, end) = (std::hint::black_box(41010), std::hint::black_box(41000));
    assert!(Ports::new(start..=end).is_err());
    assert!(Ports::new(0..=10).is_err());
}

#[test]
fn a_real_listener_makes_its_port_busy() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(!port_is_free(port));
    let ports = Ports::new(port..=port).unwrap();
    assert!(ports.lease(AppId::new(), InstanceId::new()).is_err());
    // Once closed, the kernel may hand that ephemeral port to anything
    // else at once: nothing more to check here.
    drop(listener);
}
