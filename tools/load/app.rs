//! What the load test deploys, and what asks for it: one small program, the
//! standard library only, compiled by `rustc` (tools/load.py).
//!
//! - `app PORT`: a server. `/` answers its name, `/log/N` writes N lines on
//!   its output;
//! - `app ask PORT HOSTS CLIENTS SECONDS`: CLIENTS connections kept open to
//!   the proxy, each asking one host after the other (`HOSTS`: how many,
//!   `load-0.apps.test`…). Prints what it measured, in JSON.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

type Outcome<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The first line of a message and the length of its body; `None` at the end.
fn head(reader: &mut BufReader<TcpStream>) -> Outcome<Option<(String, usize)>> {
    let mut first = String::new();
    if reader.read_line(&mut first)? == 0 {
        return Ok(None);
    }
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? <= 2 {
            return Ok(Some((first, length)));
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse()?;
        }
    }
}

fn answer(stream: TcpStream) -> Outcome<()> {
    stream.set_nodelay(true)?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    while let Some((first, length)) = head(&mut reader)? {
        std::io::copy(&mut (&mut reader).take(length as u64), &mut std::io::sink())?;
        let path = first.split_whitespace().nth(1).unwrap_or("/");
        if let Some(lines) = path.strip_prefix("/log/") {
            let lines: usize = lines.parse()?;
            let mut out = std::io::stdout().lock();
            for n in 1..=lines {
                writeln!(out, "line {n} of {lines}: something an application would say")?;
            }
        }
        let body = "hello\n";
        write!(
            writer,
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )?;
    }
    Ok(())
}

fn serve(port: u16) -> Outcome<()> {
    for stream in TcpListener::bind(("127.0.0.1", port))?.incoming() {
        let stream = stream?;
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || answer(stream))?;
    }
    Ok(())
}

/// The times of the good answers, in microseconds, and how many were not.
fn client(port: u16, hosts: usize, first: usize, until: Instant) -> (Vec<u64>, u64) {
    let (mut times, mut wrong, mut host) = (Vec::new(), 0, first);
    while Instant::now() < until {
        let kept = (|| -> Outcome<()> {
            let mut writer = TcpStream::connect(("127.0.0.1", port))?;
            writer.set_nodelay(true)?;
            writer.set_read_timeout(Some(Duration::from_secs(30)))?;
            let mut reader = BufReader::new(writer.try_clone()?);
            while Instant::now() < until {
                host = (host + 1) % hosts;
                let since = Instant::now();
                let request = format!("GET / HTTP/1.1\r\nhost: load-{host}.apps.test\r\n\r\n");
                writer.write_all(request.as_bytes())?;
                let (status, length) = head(&mut reader)?.ok_or("closed")?;
                let mut body = vec![0; length];
                reader.read_exact(&mut body)?;
                if status.contains(" 200 ") && body == b"hello\n" {
                    times.push(since.elapsed().as_micros() as u64);
                } else {
                    wrong += 1;
                }
            }
            Ok(())
        })();
        if kept.is_err() {
            wrong += 1;
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    (times, wrong)
}

fn ask(port: u16, hosts: usize, clients: usize, seconds: u64) -> Outcome<()> {
    let since = Instant::now();
    let until = since + Duration::from_secs(seconds);
    let threads: Vec<_> = (0..clients)
        .map(|n| std::thread::spawn(move || client(port, hosts, n * hosts / clients, until)))
        .collect();
    let (mut times, mut wrong) = (Vec::new(), 0);
    for thread in threads {
        let (some, bad) = thread.join().map_err(|_| "a client stopped")?;
        times.extend(some);
        wrong += bad;
    }
    times.sort_unstable();
    let at = |share: f64| {
        let index = (times.len() as f64 * share) as usize;
        times.get(index.min(times.len().saturating_sub(1))).copied().unwrap_or(0) as f64 / 1000.0
    };
    println!(
        "{{\"good\": {}, \"wrong\": {wrong}, \"per_second\": {:.0}, \"median_ms\": {}, \"p99_ms\": {}}}",
        times.len(),
        times.len() as f64 / since.elapsed().as_secs_f64(),
        at(0.5),
        at(0.99),
    );
    Ok(())
}

fn main() -> Outcome<()> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [port] => serve(port.parse()?),
        ["ask", port, hosts, clients, seconds] => {
            ask(port.parse()?, hosts.parse()?, clients.parse()?, seconds.parse()?)
        }
        _ => Err("app PORT | app ask PORT HOSTS CLIENTS SECONDS".into()),
    }
}
