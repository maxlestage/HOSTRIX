//! The versions of the API side by side: `/v1/…`, and `/api/v2/…`, which
//! serves the same routes. A request to `/api/v2/x` is answered by the route
//! of `/v1/x`, with the header `hostrix-api-version: v2`; its own OpenAPI
//! document is at [`crate::openapi::PATH_V2`]. When v2 parts from v1, a route
//! of its own is added and answers first; until then, nothing can drift.

use paquets::vitesse::http::{HeaderValue, Uri};
use paquets::vitesse::{BoxFuture, Middleware, Next, Request, Response};

use crate::VERSION_HEADER;

/// The prefix of the version 2 of the API.
pub const V2_PREFIX: &str = "/api/v2";

/// The path of v1 that answers `path` of v2, if `path` is one.
pub fn v1_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix(V2_PREFIX)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("/v1{rest}"))
}

/// The path of v2 for `path` of v1 (`/health` has no version).
pub fn v2_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/v1")?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{V2_PREFIX}{rest}"))
}

/// Answers `/api/v2/…` with the routes of `/v1/…`.
pub struct V2;

impl Middleware for V2 {
    fn handle(&'static self, mut req: Request, next: Next) -> BoxFuture<Response> {
        let path = req.path();
        if path == crate::openapi::PATH_V2 {
            return Box::pin(async move { marked(next.run(req).await) });
        }
        let Some(target) = v1_path(path) else {
            return next.run(req);
        };
        let target = match req.uri().query() {
            Some(query) => format!("{target}?{query}"),
            None => target,
        };
        if let Ok(uri) = target.parse::<Uri>() {
            req.set_uri(uri);
        }
        Box::pin(async move { marked(next.run(req).await) })
    }
}

fn marked(mut res: Response) -> Response {
    res.headers_mut()
        .insert(VERSION_HEADER, HeaderValue::from_static("v2"));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_go_from_one_version_to_the_other() {
        assert_eq!(v1_path("/api/v2/apps").as_deref(), Some("/v1/apps"));
        assert_eq!(
            v1_path("/api/v2/apps/app_1/logs").as_deref(),
            Some("/v1/apps/app_1/logs")
        );
        assert_eq!(v1_path("/api/v2").as_deref(), Some("/v1"));
        assert_eq!(v1_path("/api/v20/apps"), None);
        assert_eq!(v1_path("/v1/apps"), None);
        assert_eq!(v2_path("/v1/apps").as_deref(), Some("/api/v2/apps"));
        assert_eq!(v2_path("/health"), None);
        assert_eq!(v2_path("/v10/apps"), None);
    }
}
