//! How requests reach GitHub: over HTTPS in production ([`HttpTransport`]),
//! through a fake in the tests. Everything above only sees [`Transport`].

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use hostrix_contracts::prelude::*;
use serde_json::Value;

/// The address of the GitHub API.
pub const GITHUB_API: &str = "https://api.github.com";
/// The version of the REST API HOSTRIX speaks.
pub const REST_API_VERSION: &str = "2022-11-28";

/// The method of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// GET.
    Get,
    /// POST.
    Post,
    /// PATCH.
    Patch,
    /// DELETE.
    Delete,
}

impl Method {
    /// As HTTP writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

/// A request to the GitHub API.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiRequest {
    /// The method.
    pub method: Method,
    /// The path, from the root of the API (`/app/installations`).
    pub path: String,
    /// The bearer: a JWT of the App or an installation token; empty for a
    /// request nobody signs.
    pub bearer: Secret<String>,
    /// The JSON body, if any.
    pub body: Option<Value>,
}

/// The answer of GitHub.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ApiResponse {
    /// The HTTP status.
    pub status: u16,
    /// The headers, names in lower case.
    pub headers: BTreeMap<String, String>,
    /// The JSON body (`null` when empty or not JSON).
    pub body: Value,
}

impl ApiResponse {
    /// A header.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

/// A future answered by a [`Transport`].
pub type Reply<'a> = Pin<Box<dyn Future<Output = HostrixResult<ApiResponse>> + Send + 'a>>;

/// Sends requests to GitHub. An error means GitHub was not reached; an
/// answer of GitHub, even an error, is an [`ApiResponse`].
pub trait Transport: Send + Sync + std::fmt::Debug {
    /// Sends `request`.
    fn send(&self, request: ApiRequest) -> Reply<'_>;
}

/// The GitHub API over HTTPS.
#[derive(Debug, Clone)]
pub struct HttpTransport {
    client: reqwest::Client,
    base: String,
}

impl HttpTransport {
    /// A transport to `base` (`https://api.github.com`, or a GitHub Enterprise
    /// Server's `https://github.example.com/api/v3`).
    pub fn new(base: impl Into<String>) -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("HOSTRIX/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| HostrixError::other(format!("cannot build the HTTP client: {e}")))?;
        Ok(Self {
            client,
            base: base.into().trim_end_matches('/').to_string(),
        })
    }
}

impl Transport for HttpTransport {
    fn send(&self, request: ApiRequest) -> Reply<'_> {
        Box::pin(async move {
            let method = match request.method {
                Method::Get => reqwest::Method::GET,
                Method::Post => reqwest::Method::POST,
                Method::Patch => reqwest::Method::PATCH,
                Method::Delete => reqwest::Method::DELETE,
            };
            let mut builder = self
                .client
                .request(method, format!("{}{}", self.base, request.path))
                .header("accept", "application/vnd.github+json")
                .header("x-github-api-version", REST_API_VERSION);
            if !request.bearer.expose().is_empty() {
                builder = builder.bearer_auth(request.bearer.expose());
            }
            if let Some(body) = &request.body {
                builder = builder.json(body);
            }
            let response = builder.send().await.map_err(|e| {
                HostrixError::Unavailable(format!(
                    "GitHub cannot be reached ({} {}): {e}",
                    request.method.as_str(),
                    request.path
                ))
            })?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .filter_map(|(name, value)| {
                    Some((name.as_str().to_string(), value.to_str().ok()?.to_string()))
                })
                .collect();
            let bytes = response.bytes().await.map_err(|e| {
                HostrixError::Unavailable(format!("the answer of GitHub was cut: {e}"))
            })?;
            let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok(ApiResponse {
                status,
                headers,
                body,
            })
        })
    }
}

/// The error for an answer of GitHub that is not a success.
pub fn api_error(response: &ApiResponse, what: &str) -> HostrixError {
    let message = response.body["message"]
        .as_str()
        .unwrap_or("no message")
        .to_string();
    let rate_limited = response.header("x-ratelimit-remaining") == Some("0")
        || response.header("retry-after").is_some()
        || message.to_lowercase().contains("rate limit");
    let detail = format!("GitHub answered {} to {what}: {message}", response.status);
    match response.status {
        401 => HostrixError::Unauthenticated(detail),
        403 | 429 if rate_limited => {
            let wait = response
                .header("retry-after")
                .map(|s| format!(" (retry in {s} s)"))
                .unwrap_or_default();
            HostrixError::LimitExceeded(format!("{detail}{wait}"))
        }
        403 => HostrixError::Permission(detail),
        404 => HostrixError::not_found("GitHub resource", what),
        409 => HostrixError::Conflict(detail),
        400 | 422 => HostrixError::InvalidInput(detail),
        _ => HostrixError::Unavailable(detail),
    }
}
