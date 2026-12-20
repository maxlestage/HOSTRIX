//! hostrixd restarted (an update) refuses no client: the port of the proxy
//! is held by another process (systemd: `hostrixd.socket`; here, the test)
//! and handed to each hostrixd in turn. A client connecting between the
//! two waits in its queue, then gets its answer from the next one.

#![cfg(unix)]
// The helpers of the test stop it on any surprise, as the test itself does.
#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::fd::AsFd;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use command_fds::{CommandFdExt, FdMapping};

/// hostrixd given `socket` as systemd gives it: descriptor 3, `LISTEN_FDS=1`.
fn start(data: &Path, socket: &TcpListener, port: u16) -> Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hostrixd"));
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("HOSTRIX_")) {
        command.env_remove(key);
    }
    command
        .env("HOSTRIX_PATHS__DATA_DIR", data)
        .env("HOSTRIX_API__LISTEN", "127.0.0.1:0")
        .env("HOSTRIX_PROXY__HTTP_PORT", port.to_string())
        // Below the ports the system picks (the one of the test among them).
        .env("HOSTRIX_PROXY__APP_PORT_START", "21000")
        .env("HOSTRIX_PROXY__APP_PORT_END", "21999")
        .env("HOSTRIX_NETWORK__SERVICE_PORT_START", "22000")
        .env("HOSTRIX_NETWORK__SERVICE_PORT_END", "22999")
        .env("LISTEN_FDS", "1")
        .env_remove("LISTEN_PID")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
        .fd_mappings(vec![FdMapping {
            parent_fd: socket.as_fd().try_clone_to_owned().unwrap(),
            child_fd: 3,
        }])
        .unwrap();
    let mut child = command.spawn().unwrap();
    // Ready (its signals listened to) once it says so; the rest of what it
    // writes is read away.
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = lines
        .by_ref()
        .map_while(Result::ok)
        .any(|line| line.contains("hostrixd is ready"));
    if !ready {
        let mut said = String::new();
        let _ = child.stderr.take().unwrap().read_to_string(&mut said);
        panic!("hostrixd stopped before it was ready: {said}");
    }
    std::thread::spawn(move || lines.for_each(drop));
    let errors = child.stderr.take().unwrap();
    std::thread::spawn(move || BufReader::new(errors).lines().for_each(drop));
    child
}

/// Kills hostrixd when the test ends on a failure: nothing left running.
struct Guard(Option<Child>);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn stop(mut guard: Guard) {
    let mut child = guard.0.take().unwrap();
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let status = child.wait().unwrap();
    assert!(status.success(), "{status}");
}

/// One request on a connection of its own: the status line of the answer.
fn get(port: u16) -> std::io::Result<String> {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: shop.example.com\r\nConnection: close\r\n\r\n"
    )?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    Ok(answer.lines().next().unwrap_or_default().to_owned())
}

#[test]
fn a_restart_refuses_no_client() {
    let dir = tempfile::tempdir().unwrap();
    // The socket of systemd: held by the test from start to end.
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();

    let first = Guard(Some(start(dir.path(), &socket, port)));
    // The proxy answers on the socket it was handed (it could not listen
    // on the port itself: the test holds it without sharing it).
    assert_eq!(get(port).unwrap(), "HTTP/1.1 404 Not Found");

    // Clients without a pause, all through the restart.
    let running = Arc::new(AtomicBool::new(true));
    let answered = Arc::new(AtomicUsize::new(0));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let clients: Vec<_> = (0..4)
        .map(|_| {
            let (running, answered, failures) =
                (running.clone(), answered.clone(), failures.clone());
            std::thread::spawn(move || {
                while running.load(Ordering::SeqCst) {
                    match get(port) {
                        Ok(line) if line == "HTTP/1.1 404 Not Found" => {
                            answered.fetch_add(1, Ordering::SeqCst);
                        }
                        other => failures.lock().unwrap().push(format!("{other:?}")),
                    }
                }
            })
        })
        .collect();

    std::thread::sleep(Duration::from_millis(300));
    stop(first);
    let between = answered.load(Ordering::SeqCst);
    let second = Guard(Some(start(dir.path(), &socket, port)));
    // Answers from the second one.
    let since = Instant::now();
    while answered.load(Ordering::SeqCst) < between + 50 {
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "the second hostrixd never answered"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    running.store(false, Ordering::SeqCst);
    for client in clients {
        client.join().unwrap();
    }
    stop(second);

    let failures = failures.lock().unwrap();
    assert!(failures.is_empty(), "clients refused or cut: {failures:?}");
    assert!(answered.load(Ordering::SeqCst) > 100);
}
