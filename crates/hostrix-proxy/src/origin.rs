//! How an edge reaches the server it answers for: over a stream it is given
//! ([`Origin`]), not an address. A route whose destination is [`ORIGIN`]
//! goes there; the instances the edge runs itself come first.
//!
//! On the other side, the server takes these streams with
//! [`HttpProxy::serve_edge`]: what they say of the visitor (its address,
//! whether it came over HTTPS) is believed, and they reach the
//! applications that ask for the edges, nothing else.

use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use http::{HeaderMap, Uri};
use hyper::rt::ReadBufCursor;
use hyper_util::client::legacy::connect::{Connected, Connection, HttpConnector};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::{BoxError, HttpProxy, X_FORWARDED_FOR, X_FORWARDED_PROTO};

/// The destination of a route that goes to the server of the edge.
pub const ORIGIN: &str = "origin";

/// How long a stream has to open.
const OPEN_WITHIN: Duration = Duration::from_secs(10);

/// A stream to the server.
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// Opens the streams to the server an edge answers for.
#[async_trait::async_trait]
pub trait Origin: Send + Sync {
    /// One more.
    async fn open(&self) -> io::Result<Box<dyn Stream>>;
}

/// Connects to the instances, and to the origin when there is one.
#[derive(Clone)]
pub(crate) struct Connector {
    pub(crate) http: HttpConnector,
    pub(crate) origin: Option<Arc<dyn Origin>>,
}

/// A connection to either.
pub(crate) enum Connecting {
    Instance(TokioIo<TcpStream>),
    Origin(TokioIo<Box<dyn Stream>>),
}

impl tower_service::Service<Uri> for Connector {
    type Response = Connecting;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Connecting, BoxError>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.http.poll_ready(cx).map_err(BoxError::from)
    }

    fn call(&mut self, to: Uri) -> Self::Future {
        if to.host() != Some(ORIGIN) {
            let connecting = self.http.call(to);
            return Box::pin(async move { Ok(Connecting::Instance(connecting.await?)) });
        }
        let origin = self.origin.clone();
        Box::pin(async move {
            let origin = origin.ok_or("this server is not an edge")?;
            let stream = tokio::time::timeout(OPEN_WITHIN, origin.open())
                .await
                .map_err(|_| "the server of this edge does not answer")??;
            Ok(Connecting::Origin(TokioIo::new(stream)))
        })
    }
}

impl Connection for Connecting {
    fn connected(&self) -> Connected {
        match self {
            Connecting::Instance(io) => io.connected(),
            Connecting::Origin(_) => Connected::new(),
        }
    }
}

impl hyper::rt::Read for Connecting {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Connecting::Instance(io) => Pin::new(io).poll_read(cx, buf),
            Connecting::Origin(io) => Pin::new(io).poll_read(cx, buf),
        }
    }
}

impl hyper::rt::Write for Connecting {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Connecting::Instance(io) => Pin::new(io).poll_write(cx, buf),
            Connecting::Origin(io) => Pin::new(io).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Connecting::Instance(io) => Pin::new(io).poll_flush(cx),
            Connecting::Origin(io) => Pin::new(io).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Connecting::Instance(io) => Pin::new(io).poll_shutdown(cx),
            Connecting::Origin(io) => Pin::new(io).poll_shutdown(cx),
        }
    }
}

/// Who asked, and whether over HTTPS, as the edge says.
pub(crate) fn told(headers: &HeaderMap, peer: SocketAddr) -> (SocketAddr, bool) {
    let text = |name: http::HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
    let ip: Option<IpAddr> = text(X_FORWARDED_FOR).and_then(|v| v.trim().parse().ok());
    (
        ip.map_or(peer, |ip| SocketAddr::new(ip, 0)),
        text(X_FORWARDED_PROTO) == Some("https"),
    )
}

impl HttpProxy {
    /// The same proxy, for an edge: its routes to [`ORIGIN`] go through the
    /// streams of `origin`.
    #[must_use]
    pub fn with_origin(mut self, origin: Arc<dyn Origin>) -> Self {
        self.client = crate::client(Some(origin));
        self
    }

    /// Answers the requests of an edge on `stream`, until it closes it.
    pub async fn serve_edge(mut self, stream: impl Stream + 'static) {
        self.behind_edge = true;
        let mut builder = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
        builder.http1().timer(TokioTimer::new());
        builder.http2().timer(TokioTimer::new());
        // Nobody: each request says who asked.
        let nobody = SocketAddr::from(([0, 0, 0, 0], 0));
        let proxy = self;
        let service = hyper::service::service_fn(move |request| {
            let proxy = proxy.clone();
            async move { Ok::<_, std::convert::Infallible>(proxy.handle(request, nobody).await) }
        });
        let served = builder
            .serve_connection_with_upgrades(TokioIo::new(stream), service)
            .await;
        if let Err(error) = served {
            tracing::debug!(%error, "the stream of an edge ended");
        }
    }
}
