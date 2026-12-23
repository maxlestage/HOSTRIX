//! The address of HOSTRIX itself: its dashboard, its API and the webhooks of
//! GitHub, published by its own proxy beside the applications.
//!
//! It is apart from the routes: no application can take it, no deployment
//! changes it. Only HTTPS reaches it, since passwords go through it.

use std::net::SocketAddr;
use std::sync::Arc;

use hostrix_contracts::model::Route;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use http::header::{self, HeaderName, HeaderValue};
use http::{Request, Response, StatusCode};

use crate::{ACME_CHALLENGE, Body, HttpProxy, normalize_host, page, routes};

const PROOF: HeaderName = HeaderName::from_static(hostrix_contracts::ports::PROXY_PROOF);

/// Where HOSTRIX itself is.
pub(crate) struct Home {
    host: String,
    proof: HeaderValue,
    entry: routes::Entry,
    app: AppId,
}

impl Home {
    /// Whether a request to `host` is for HOSTRIX.
    pub(crate) fn is(&self, host: &str) -> bool {
        self.host == normalize_host(host)
    }
}

impl HttpProxy {
    /// Publishes the API listening at `api` on `host`, `proof` telling it
    /// what comes from here.
    pub fn publish_home(&self, host: &str, api: SocketAddr, proof: &str) -> HostrixResult<()> {
        let proof = HeaderValue::from_str(proof)
            .map_err(|e| HostrixError::invalid(format!("the proof of the proxy: {e}")))?;
        let host = normalize_host(host);
        let app = AppId::new();
        let route = Route {
            domain: host.clone(),
            app,
            upstreams: vec![api.to_string()],
            force_https: true,
            weights: Vec::new(),
            paths: Vec::new(),
            balance: Default::default(),
            sticky: false,
        };
        *self
            .home
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(Home {
            host,
            proof,
            entry: routes::Entry::new(route, None),
            app,
        }));
        Ok(())
    }

    pub(crate) fn home(&self) -> Option<Arc<Home>> {
        self.home
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Answers a request to HOSTRIX itself.
    pub(crate) async fn at_home(
        &self,
        home: &Home,
        mut request: Request<Body>,
        host: String,
        peer: SocketAddr,
    ) -> Response<Body> {
        let path_and_query = request
            .uri()
            .path_and_query()
            .map_or("/", |p| p.as_str())
            .to_owned();
        if !self.https {
            if path_and_query.starts_with(ACME_CHALLENGE) {
                return page(StatusCode::NOT_FOUND, "no such challenge");
            }
            if !self.has_certificate(&home.host) {
                return page(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "the certificate of this address is not there yet: try again in a minute",
                );
            }
            let mut response = page(StatusCode::PERMANENT_REDIRECT, "moved to HTTPS");
            if let Ok(location) =
                HeaderValue::from_str(&format!("https://{}{path_and_query}", home.host))
            {
                response.headers_mut().insert(header::LOCATION, location);
            }
            return response;
        }
        request.headers_mut().insert(PROOF, home.proof.clone());
        let asked = crate::Asked {
            host,
            path_and_query,
            peer,
            limits: self.limits(),
            app: home.app,
        };
        self.routed(&home.entry, request, asked).await
    }
}
