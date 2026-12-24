//! What a function may try: answer, wait, loop, eat memory, read files,
//! open connections, call other servers.

use wstd::http::{Body, Client, Error, Request, Response, StatusCode};
use wstd::time::Duration;

#[wstd::http_server]
async fn main(mut request: Request<Body>) -> Result<Response<Body>, Error> {
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let text = |text: String| Ok(Response::new(Body::from(text)));
    match path.as_str() {
        "/" => {
            println!("hello from {}", request.method());
            text("hello".into())
        }
        "/echo" => {
            let body = request.body_mut().contents().await?.to_vec();
            Ok(Response::new(Body::from(body)))
        }
        "/env" => text(
            std::env::vars()
                .map(|(name, value)| format!("{name}={value}\n"))
                .collect(),
        ),
        // Whether another request ran in this instance before.
        "/count" => {
            use std::sync::atomic::{AtomicU32, Ordering};
            static COUNT: AtomicU32 = AtomicU32::new(0);
            text((COUNT.fetch_add(1, Ordering::Relaxed) + 1).to_string())
        }
        "/loop" => loop {
            std::hint::spin_loop();
        },
        "/sleep" => {
            wstd::time::Timer::after(Duration::from_millis(query.parse().unwrap_or(0)))
                .wait()
                .await;
            text("slept".into())
        }
        "/eat" => {
            let mut eaten: Vec<Vec<u8>> = Vec::new();
            for _ in 0..query.parse().unwrap_or(0) {
                eaten.push(vec![1; 1024 * 1024]);
            }
            text(format!("{} MiB", eaten.len()))
        }
        "/panic" => panic!("on purpose"),
        "/file" => text(match std::fs::read_to_string(&query) {
            Ok(content) => format!("read: {content}"),
            Err(error) => format!("refused: {error}"),
        }),
        "/write" => text(match std::fs::write("written", "x") {
            Ok(()) => "written".into(),
            Err(error) => format!("refused: {error}"),
        }),
        "/connect" => text(match std::net::TcpStream::connect(&query) {
            Ok(_) => "connected".into(),
            Err(error) => format!("refused: {error}"),
        }),
        "/call" => {
            let asked = Request::get(query.as_str()).body(Body::empty())?;
            match Client::new().send(asked).await {
                Ok(mut answer) => {
                    let said = answer.body_mut().str_contents().await?.to_owned();
                    text(format!("{}: {said}", answer.status().as_u16()))
                }
                Err(error) => text(format!("refused: {error:?}")),
            }
        }
        _ => Ok(Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())?),
    }
}
