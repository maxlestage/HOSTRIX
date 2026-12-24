//! What is read from the providers.

use std::time::Duration;

use hostrix_contracts::prelude::*;
use serde::de::DeserializeOwned;

/// The most read of an answer.
const MAX_ANSWER: usize = 1024 * 1024;

/// The client the providers are read with.
#[derive(Debug)]
pub(crate) struct Web {
    pub(crate) client: reqwest::Client,
}

impl Web {
    pub(crate) fn new() -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("HOSTRIX/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| HostrixError::other(format!("cannot build the HTTP client: {e}")))?;
        Ok(Web { client })
    }

    /// The JSON answered to `request`, with its status; or why there is
    /// none.
    pub(crate) async fn answer(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<(u16, Vec<u8>), String> {
        // Without the address: it may hold what is not to be written.
        let failed = |e: reqwest::Error| e.without_url().to_string();
        let mut response = request
            .header("accept", "application/json")
            .send()
            .await
            .map_err(failed)?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(part) = response.chunk().await.map_err(failed)? {
            body.extend_from_slice(&part);
            if body.len() > MAX_ANSWER {
                return Err("its answer is longer than 1 MiB".to_owned());
            }
        }
        Ok((status, body))
    }

    /// `what`, read at `url`.
    pub(crate) async fn read<T: DeserializeOwned>(
        &self,
        url: &str,
        what: &str,
    ) -> Result<T, String> {
        let (status, body) = self.answer(self.client.get(url)).await?;
        if status != 200 {
            return Err(format!("{what} answered {status}"));
        }
        serde_json::from_slice(&body).map_err(|e| format!("{what} is not what is expected: {e}"))
    }
}
