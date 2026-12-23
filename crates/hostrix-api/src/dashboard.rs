//! The dashboard (Egui, WebAssembly), served at the root of the API's
//! address from its folder (`api.dashboard_dir`): `/` is its `index.html`,
//! its files are found next to it; `/v1/…`, `/api/…` and `/health` stay the
//! API's.
//!
//! Its pages get a policy of their own: scripts and WebAssembly of this
//! origin only, requests to this origin only, never in a frame. Its
//! `sw.js` (what keeps the dashboard opening once installed, without the
//! network) is of this origin too, and leaves these paths of the API alone.

use std::path::PathBuf;

use paquets::vitesse::http::HeaderValue;
use paquets::vitesse::{BoxFuture, Middleware, Next, Request, Response, ServeDir};

/// The policy of the dashboard's pages.
pub const POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; \
frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/// Serves the files of the dashboard.
pub struct DashboardFiles {
    files: ServeDir,
    policy: HeaderValue,
}

impl DashboardFiles {
    /// The dashboard in `dir`; its forms go to `form_to` only
    /// (`https://github.com`), or nowhere.
    pub fn new(dir: impl Into<PathBuf>, form_to: Option<&str>) -> Self {
        let policy = form_to
            .filter(|to| {
                to.starts_with("http")
                    && !to.contains(|c: char| c.is_whitespace() || matches!(c, ';' | ',' | '\''))
            })
            .and_then(|to| {
                let policy = POLICY.replace("form-action 'none'", &format!("form-action {to}/"));
                HeaderValue::from_str(&policy).ok()
            });
        DashboardFiles {
            files: ServeDir::new(dir.into()),
            policy: policy.unwrap_or_else(|| HeaderValue::from_static(POLICY)),
        }
    }
}

pub(crate) fn of_the_api(path: &str) -> bool {
    path == "/health"
        || path == "/v1"
        || path.starts_with("/v1/")
        || path == "/api"
        || path.starts_with("/api/")
}

impl Middleware for DashboardFiles {
    fn handle(&'static self, req: Request, next: Next) -> BoxFuture<Response> {
        if of_the_api(req.path()) {
            return next.run(req);
        }
        // The page and what keeps it installed are asked again each time.
        let page = req.path() == "/" || req.path().ends_with(".html") || req.path() == "/sw.js";
        Box::pin(async move {
            let mut res = self.files.handle(req, next).await;
            let status = res.status_code();
            if status.is_success() || status.as_u16() == 304 {
                let headers = res.headers_mut();
                headers.insert("content-security-policy", self.policy.clone());
                // The files the page names change with it.
                headers.insert(
                    "cache-control",
                    HeaderValue::from_static(if page {
                        "no-cache"
                    } else {
                        "public, max-age=300"
                    }),
                );
            }
            res
        })
    }
}
