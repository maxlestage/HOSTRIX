//! The call itself: an HTTP request to the application, on its service port.

use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::execution::{
    ATTEMPT_HEADER, EXECUTION_HEADER, MAX_BODY, NAME_HEADER, SOURCE_HEADER, TOKEN_HEADER,
};
use hostrix_contracts::prelude::*;
use hostrix_database::models::Execution;

/// What the application answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Its status.
    pub status: u16,
    /// Its body, [`MAX_BODY`] at most.
    pub body: String,
    /// Whether the body was longer.
    pub cut: bool,
    /// Why it failed, whatever the status: of a command, that has none.
    pub failed: Option<String>,
}

/// Who makes the calls. Simulated in the tests.
#[async_trait]
pub trait Caller: Send + Sync {
    /// Makes the call of `execution`. An error: it was not answered.
    async fn call(&self, execution: &Execution) -> HostrixResult<Answer>;
}

/// Where the applications are, and what tells them that HOSTRIX calls.
#[async_trait]
pub trait Places: Send + Sync {
    /// The service port of `app`, when it is in service.
    fn port(&self, app: AppId) -> Option<u16>;
    /// What only HOSTRIX and `app` know, when it was given something.
    async fn token(&self, app: AppId) -> HostrixResult<Option<Secret<String>>>;
}

/// The calls made over HTTP, on the loopback.
pub struct Http<P> {
    client: reqwest::Client,
    places: P,
}

impl<P: Places> Http<P> {
    /// Calls the applications where `places` says.
    pub fn new(places: P) -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            // What an application answers, and nothing it points to.
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| HostrixError::other(e.to_string()))?;
        Ok(Http { client, places })
    }
}

#[async_trait]
impl<P: Places> Caller for Http<P> {
    async fn call(&self, execution: &Execution) -> HostrixResult<Answer> {
        let port = self
            .places
            .port(execution.app)
            .ok_or_else(|| HostrixError::Unavailable("the application is not in service".into()))?;
        let time = Duration::from_secs(u64::try_from(execution.timeout_secs).unwrap_or(60));
        let mut request = self
            .client
            .post(format!("http://127.0.0.1:{port}{}", execution.path))
            .timeout(time)
            .header("content-type", &execution.content_type)
            .header(EXECUTION_HEADER, execution.id.to_string())
            .header(ATTEMPT_HEADER, execution.attempts)
            .header(SOURCE_HEADER, execution.source.name())
            .header(NAME_HEADER, &execution.name)
            .body(execution.payload.clone());
        if let Some(token) = self.places.token(execution.app).await? {
            request = request.header(TOKEN_HEADER, token.expose());
        }
        let failed = |error: reqwest::Error| {
            if error.is_timeout() {
                HostrixError::Timeout(format!("no answer in {} s", time.as_secs()))
            } else {
                // Without its address, which says nothing to who reads it.
                HostrixError::Unavailable(match error.is_connect() {
                    true => "the application does not take connections".into(),
                    false => "the application closed the connection".into(),
                })
            }
        };
        let mut response = request.send().await.map_err(failed)?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        let mut cut = false;
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            let room = MAX_BODY - body.len();
            body.extend_from_slice(&chunk[..chunk.len().min(room)]);
            if chunk.len() > room {
                cut = true;
                break;
            }
        }
        Ok(Answer {
            status,
            body: kept(&body),
            cut,
            failed: None,
        })
    }
}

/// The text of `body`, as a database keeps it.
fn kept(body: &[u8]) -> String {
    // Cut in the middle of a character, its beginning goes.
    let whole = match std::str::from_utf8(body) {
        Err(error) if error.error_len().is_none() => &body[..error.valid_up_to()],
        _ => body,
    };
    String::from_utf8_lossy(whole).replace('\0', "\u{fffd}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_body_cut_in_a_character_stays_text() {
        assert_eq!(super::kept("né".as_bytes()), "né");
        assert_eq!(super::kept(&"né".as_bytes()[..2]), "n");
        assert_eq!(super::kept(b"a\0b"), "a\u{fffd}b");
    }
}
