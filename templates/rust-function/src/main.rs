//! A function in Rust, ready for HOSTRIX: compiled to WebAssembly, each
//! request in an instance of its own.

use wstd::http::{Body, Error, Request, Response, StatusCode};

#[wstd::http_server]
async fn main(request: Request<Body>) -> Result<Response<Body>, Error> {
    let answer = match request.uri().path() {
        "/" => Response::builder()
            .header("content-type", "application/json")
            .body(r#"{"message":"Hello from a function"}"#.into())?,
        "/health" => Response::new("ok".into()),
        _ => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())?,
    };
    Ok(answer)
}
