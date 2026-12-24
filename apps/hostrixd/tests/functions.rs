//! The template of a function, compiled, then run by `hostrixd function` as
//! an instance is.
#![allow(clippy::unwrap_used)]

use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn the_template_is_a_function_that_hostrixd_runs() {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/rust-function");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rust-function");
    let _ = std::fs::remove_dir_all(dir.join("src"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for file in ["Cargo.toml", "src/main.rs"] {
        std::fs::copy(from.join(file), dir.join(file)).unwrap();
    }
    // Here it is inside the folder of another workspace.
    let manifest = dir.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, format!("{text}\n[workspace]\n")).unwrap();
    let built = Command::new(env!("CARGO"))
        .args(["build", "--release", "--target", "wasm32-wasip2"])
        .current_dir(&dir)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_TARGET_DIR")
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(built.success(), "the template did not compile");
    let folder = dir.join("target/wasm32-wasip2/release");
    let component = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .find(|name| name.ends_with(".wasm"))
        .unwrap();

    let port = {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().port()
    };
    let command = hostrix_contracts::function::FunctionSpec::new(&component).command();
    let mut running = Command::new("sh")
        .args(["-c", &command])
        .current_dir(&folder)
        .env("HOSTRIX_FUNCTIONS", env!("CARGO_BIN_EXE_hostrixd"))
        .env("PORT", port.to_string())
        .spawn()
        .unwrap();
    let began = Instant::now();
    let answer = loop {
        let visit = || {
            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
            stream.write_all(b"GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n")?;
            let mut answer = String::new();
            stream.read_to_string(&mut answer)?;
            std::io::Result::Ok(answer)
        };
        match visit() {
            Ok(answer) => break answer,
            Err(error) if began.elapsed() > Duration::from_secs(120) => {
                let _ = running.kill();
                panic!("it does not answer: {error}");
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    running.kill().unwrap();
    running.wait().unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
}
