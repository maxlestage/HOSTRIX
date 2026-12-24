//! The HTTP requests a function makes: those of `function.outbound`, and no
//! other. A redirection is given back to the function, which asks again.

use std::sync::Arc;
use std::time::Duration;

use futures_util::TryStreamExt as _;
use hostrix_contracts::function::FunctionSpec;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use http_body_util::{BodyExt as _, BodyStream};
use hyper::body::Body as _;
use wasmtime_wasi_http::{Error, RequestOptions, WasiBody, WasiHttpHooks};

/// How long a connection may take to open, unless the function says less.
const CONNECT: Duration = Duration::from_secs(10);

/// Calls other servers for a function.
#[derive(Clone)]
pub(crate) struct Outbound {
    spec: Arc<FunctionSpec>,
    client: reqwest::Client,
}

/// The end of an exchange: nothing more to say about it.
type Done = Box<dyn Future<Output = Result<(), Error>> + Send>;

/// The host of `uri` as the manifest writes it: with its port when it is not
/// the one of the protocol.
fn host_of(uri: &http::Uri) -> Option<String> {
    let host = uri.host()?;
    let usual = match uri.scheme_str() {
        Some("http") => 80,
        _ => 443,
    };
    Some(match uri.port_u16() {
        Some(port) if port != usual => format!("{host}:{port}"),
        _ => host.to_owned(),
    })
}

impl Outbound {
    pub(crate) fn new(spec: FunctionSpec) -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT)
            .no_proxy()
            .build()
            .map_err(|error| HostrixError::other(format!("the calls of the function: {error}")))?;
        Ok(Outbound {
            spec: Arc::new(spec),
            client,
        })
    }

    async fn send(
        self,
        request: http::Request<WasiBody>,
        options: Option<RequestOptions>,
    ) -> Result<http::Response<WasiBody>, Error> {
        let host = host_of(request.uri()).ok_or(Error::HttpRequestUriInvalid)?;
        if !self.spec.may_call(&host) {
            eprintln!("the function may not call {host}: it is not in function.outbound");
            return Err(Error::HttpRequestDenied);
        }
        let (parts, body) = request.into_parts();
        let url = parts.uri.to_string();
        let mut call = self
            .client
            .request(parts.method, url)
            .headers(parts.headers);
        // A GET says it has no body rather than an empty one, in pieces.
        if body.size_hint().exact() != Some(0) {
            let pieces = BodyStream::new(body)
                .try_filter_map(|frame| async move { Ok(frame.into_data().ok()) })
                .map_err(|error| std::io::Error::other(format!("{error:?}")));
            call = call.body(reqwest::Body::wrap_stream(pieces));
        }
        let patience = options.and_then(|options| {
            let first = options.first_byte_timeout?;
            Some(first + options.connect_timeout.unwrap_or(CONNECT))
        });
        let sent = match patience {
            Some(patience) => tokio::time::timeout(patience, call.send())
                .await
                .map_err(|_| Error::HttpResponseTimeout)?,
            None => call.send().await,
        };
        let answer = sent.map_err(|error| {
            if error.is_timeout() {
                Error::ConnectionTimeout
            } else if error.is_connect() {
                Error::ConnectionRefused
            } else {
                Error::InternalError(Some(error.without_url().to_string()))
            }
        })?;
        Ok(http::Response::from(answer).map(|body| {
            body.map_err(|error| Error::InternalError(Some(error.without_url().to_string())))
                .boxed_unsync()
        }))
    }
}

impl WasiHttpHooks for Outbound {
    fn send_request(
        &mut self,
        request: http::Request<WasiBody>,
        options: Option<RequestOptions>,
        _done: Done,
    ) -> Box<dyn Future<Output = Result<(http::Response<WasiBody>, Done), Error>> + Send> {
        let sending = self.clone().send(request, options);
        Box::new(async move {
            let answer = sending.await?;
            Ok((answer, Box::new(async { Ok(()) }) as Done))
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_port_is_named_when_it_is_not_the_usual_one() {
        let host = |uri: &str| host_of(&uri.parse().unwrap());
        assert_eq!(host("https://a.example/x").as_deref(), Some("a.example"));
        assert_eq!(host("https://a.example:443/").as_deref(), Some("a.example"));
        assert_eq!(host("http://a.example:80/").as_deref(), Some("a.example"));
        assert_eq!(
            host("http://a.example:443/").as_deref(),
            Some("a.example:443")
        );
        // What comes before an `@` is no host.
        assert_eq!(
            host("http://good@evil.example/").as_deref(),
            Some("evil.example")
        );
        assert_eq!(host("/x"), None);
    }
}
