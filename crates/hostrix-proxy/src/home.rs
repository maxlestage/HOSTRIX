//! The address of HOSTRIX itself: its dashboard, its API and the webhooks of
//! GitHub, published by its own proxy beside the applications.
//!
//! It is apart from the routes: no application can take it, no deployment
//! changes it. Only HTTPS reaches it, since passwords go through it. The
//! objects of the buckets have an address of the same kind, where files as
//! large as they come go through.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use hostrix_contracts::model::Route;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use http::header::{self, HeaderName, HeaderValue};
use http::{Request, Response, StatusCode};

use crate::{ACME_CHALLENGE, Body, HttpProxy, Limits, normalize_host, page, routes};

const PROOF: HeaderName = HeaderName::from_static(hostrix_contracts::ports::PROXY_PROOF);

/// How long a file has to arrive.
const ARRIVING: Duration = Duration::from_secs(6 * 3600);

/// Where the API receives the files of a project.
const FILES: [&str; 2] = ["/v1/files/", "/api/v2/files/"];

/// Who receives files has limits of its own, and answers once it has it all:
/// those of the pages do not count.
fn files_arrive(limits: &mut Limits) {
    limits.max_body = u64::MAX;
    limits.upstream_timeout = limits.upstream_timeout.max(ARRIVING);
}

/// Where HOSTRIX itself is.
pub(crate) struct Home {
    host: String,
    /// What the API knows the proxy by; none for the objects.
    proof: Option<HeaderValue>,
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
        self.publish(host, api, Some(proof));
        Ok(())
    }

    /// Publishes what gives the objects of the buckets, listening at
    /// `objects`, on `host`.
    pub fn publish_objects(&self, host: &str, objects: SocketAddr) {
        self.publish(host, objects, None);
    }

    fn publish(&self, host: &str, to: SocketAddr, proof: Option<HeaderValue>) {
        let host = normalize_host(host);
        let app = AppId::new();
        let route = Route {
            domain: host.clone(),
            app,
            upstreams: vec![to.to_string()],
            force_https: true,
            weights: Vec::new(),
            paths: Vec::new(),
            balance: Default::default(),
            sticky: false,
            edge: Default::default(),
            access: Default::default(),
            unlisted: false,
            closed: None,
            forward: None,
        };
        let mut homes = self
            .homes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        homes.retain(|home| home.host != host);
        homes.push(Arc::new(Home {
            host,
            proof,
            entry: routes::Entry::new(route, None),
            app,
        }));
    }

    /// What of HOSTRIX itself is at `host`.
    pub(crate) fn home(&self, host: &str) -> Option<Arc<Home>> {
        let homes = self
            .homes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        homes.iter().find(|home| home.is(host)).cloned()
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
        let mut limits = self.limits();
        match &home.proof {
            Some(proof) => {
                request.headers_mut().insert(PROOF, proof.clone());
            }
            None => files_arrive(&mut limits),
        }
        if FILES.iter().any(|path| path_and_query.starts_with(path)) {
            files_arrive(&mut limits);
        }
        let asked = crate::Asked {
            host,
            path_and_query,
            peer,
            limits,
            app: home.app,
            https: self.https,
            kept: false,
            said: Vec::new(),
        };
        self.routed(&home.entry, request, asked).await
    }
}
