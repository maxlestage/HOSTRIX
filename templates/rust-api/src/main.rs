//! An HTTP API in Rust (axum), ready for HOSTRIX: it listens on `$PORT`,
//! answers `/health`, and stops cleanly when HOSTRIX stops it (SIGTERM).

use axum::{Router, http::header, response::IntoResponse, routing::get};
use tokio::signal::unix::{SignalKind, signal};

async fn hello() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        r#"{"message":"Hello from Rust"}"#,
    )
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(3000);
    let app = Router::new()
        .route("/", get(hello))
        .route("/health", get(|| async { "ok" }));
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    println!("listening on {port}");
    let mut stop = signal(SignalKind::terminate())?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            stop.recv().await;
        })
        .await
}
