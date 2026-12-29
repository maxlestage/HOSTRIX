//! The requests of the plugins, made by HOSTRIX: those a person approved,
//! and no other.
//!
//! A plugin says what it wants to send ([`Ask`]); [`Grants::prepare`] checks
//! it against what was granted, then puts the secrets in. In this order, and
//! in the places the signed manifest says: a text that looks like a secret,
//! or like the place of one, is sent as it is written. Nothing a plugin or
//! a notification says has a secret put anywhere.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_config::GivenSettings;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_core::secret::{MASK, MIN_MASKED, Secret};
use hostrix_plugin_protocol::{
    Answer, Ask, MAX_BODY, Manifest, Method, Place, Placed, REQUEST_TIME, clean,
    is_forbidden_header,
};
use reqwest::Url;
use reqwest::dns::{Name, Resolve, Resolving};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, RETRY_AFTER, USER_AGENT};

/// What the path and the headers of a request may weigh.
const MAX_PATH: usize = 8 * 1024;
const MAX_HEADERS: usize = 32;
const MAX_HEADER_BYTES: usize = 16 * 1024;
/// What is told of a header of an answer.
const MAX_ANSWER_HEADER: usize = 256;

/// Headers refused besides [`is_forbidden_header`]: with them, an answer
/// could come back in a form where a secret is not seen (compressed, or a
/// few bytes at a time), or a method that was not granted be asked for.
const REFUSED: [&str; 8] = [
    "accept-encoding",
    "range",
    "if-range",
    "keep-alive",
    "http2-settings",
    "x-http-method",
    "x-http-method-override",
    "x-method-override",
];

/// A request, checked and complete: it holds the secrets.
#[derive(Clone)]
pub struct WebRequest {
    /// The method.
    pub method: reqwest::Method,
    /// Where, always over HTTPS.
    pub url: Url,
    /// The headers.
    pub headers: HeaderMap,
    /// The body.
    pub body: Vec<u8>,
}

/// Neither the path, the headers nor the body: a secret may be in any.
impl std::fmt::Debug for WebRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebRequest")
            .field("method", &self.method)
            .field("host", &self.url.host_str())
            .finish_non_exhaustive()
    }
}

/// An answer, as it came: it may hold the secrets, sent back.
#[derive(Clone, Default)]
pub struct WebAnswer {
    /// The HTTP status.
    pub status: u16,
    /// The headers.
    pub headers: HeaderMap,
    /// The body, or its beginning.
    pub body: Vec<u8>,
    /// Whether it was longer.
    pub cut: bool,
}

impl std::fmt::Debug for WebAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebAnswer")
            .field("status", &self.status)
            .field("bytes", &self.body.len())
            .field("cut", &self.cut)
            .finish_non_exhaustive()
    }
}

/// What makes the requests.
#[async_trait]
pub trait Web: Send + Sync + std::fmt::Debug {
    /// Sends `request`, and gives what is answered, redirections included:
    /// they are not followed.
    async fn send(&self, request: WebRequest) -> HostrixResult<WebAnswer>;
}

/// A host granted.
struct Granted {
    /// As the manifest writes it, `$server` included: a plugin does not know
    /// what the configuration gives for it.
    written: String,
    host: String,
    methods: Vec<Method>,
}

/// What a plugin was granted, with the secrets it never sees.
pub struct Grants {
    name: String,
    hosts: Vec<Granted>,
    secrets: Vec<(Placed, Secret<String>)>,
    /// The secrets, in each form a request writes them in, the longest first.
    forms: Vec<Secret<String>>,
}

impl std::fmt::Debug for Grants {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hosts: Vec<&str> = self.hosts.iter().map(|h| h.host.as_str()).collect();
        f.debug_struct("Grants")
            .field("name", &self.name)
            .field("hosts", &hosts)
            .field("secrets", &self.secrets.len())
            .finish()
    }
}

fn outside(what: impl AsRef<str>) -> HostrixError {
    HostrixError::Permission(clean(what.as_ref(), 400))
}

fn wrong(what: impl AsRef<str>) -> HostrixError {
    HostrixError::invalid(clean(what.as_ref(), 400))
}

/// `name=value`, as a form writes it.
fn pair(name: &str, value: &str) -> HostrixResult<String> {
    let mut url = scratch()?;
    url.query_pairs_mut().append_pair(name, value);
    Ok(url.query().unwrap_or_default().to_owned())
}

/// `text` as a segment of a path.
fn segment(text: &str) -> HostrixResult<String> {
    let mut url = scratch()?;
    url.path_segments_mut()
        .map_err(|()| HostrixError::other("an address without a path"))?
        .clear()
        .push(text);
    let path = url.path();
    Ok(path.strip_prefix('/').unwrap_or(path).to_owned())
}

/// An address only used to write a piece of another one.
fn scratch() -> HostrixResult<Url> {
    Url::parse("https://plugin.invalid/").map_err(|e| HostrixError::other(e.to_string()))
}

impl Grants {
    /// What `manifest` asks for, with what `given` gives it. `InvalidInput`
    /// when a host or a secret is missing.
    pub fn new(manifest: &Manifest, given: &GivenSettings) -> HostrixResult<Self> {
        let granted = manifest.permissions.resolve(&given.hosts)?;
        // `resolve` keeps their order.
        let hosts = manifest
            .permissions
            .https
            .iter()
            .zip(granted.https)
            .map(|(written, granted)| Granted {
                written: written.host.clone(),
                host: granted.host,
                methods: granted.methods,
            })
            .collect();
        let mut secrets = Vec::with_capacity(granted.secrets.len());
        let mut forms = Vec::new();
        for placed in granted.secrets {
            // Shorter, it could not be hidden: the configuration refuses it.
            let value = given
                .secrets
                .get(&placed.name)
                .filter(|secret| secret.expose().chars().count() >= MIN_MASKED)
                .ok_or_else(|| wrong(format!("the secret `{}` is not given", placed.name)))?;
            let text = value.expose();
            let json = serde_json::Value::from(text.as_str()).to_string();
            // Without its quotes, those of the text left.
            let json = json.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
            let form = pair("", text)?;
            forms.extend([
                text.clone(),
                segment(text)?,
                form.strip_prefix('=').unwrap_or(&form).to_owned(),
                json.unwrap_or(text).to_owned(),
            ]);
            secrets.push((placed, value.clone()));
        }
        // The longest first: a value that holds another is hidden whole.
        forms.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        forms.dedup();
        Ok(Grants {
            name: manifest.name.clone(),
            hosts,
            secrets,
            forms: forms.into_iter().map(Secret::new).collect(),
        })
    }

    /// `text`, the secrets replaced by `***`.
    pub fn mask(&self, text: &str) -> String {
        let mut masked = text.to_owned();
        for form in &self.forms {
            if masked.contains(form.expose().as_str()) {
                masked = masked.replace(form.expose().as_str(), MASK);
            }
        }
        masked
    }

    /// `text`, the end of which was cut: without the beginning of a secret
    /// that would be left there.
    fn mask_cut(&self, text: &str) -> String {
        let mut masked = self.mask(text);
        // The character the cut fell in.
        while masked.ends_with(char::REPLACEMENT_CHARACTER) {
            masked.pop();
        }
        let left = self
            .forms
            .iter()
            .filter_map(|form| {
                let form = form.expose();
                form.char_indices()
                    .map(|(at, _)| at)
                    .rev()
                    .find(|at| *at > 0 && masked.ends_with(&form[..*at]))
            })
            .max()
            .unwrap_or(0);
        masked.truncate(masked.len() - left);
        masked
    }

    /// The request `ask` asks for, with the secrets of its host.
    /// `Permission` when it is outside what was granted, `InvalidInput` when
    /// it is not a request. Sends nothing.
    pub fn prepare(&self, ask: &Ask) -> HostrixResult<WebRequest> {
        let method = ask.method.as_str();
        let granted = self
            .hosts
            .iter()
            .find(|granted| granted.host == ask.host || granted.written == ask.host)
            .ok_or_else(|| {
                outside(format!(
                    "asked for the host `{}`, which it did not declare",
                    ask.host
                ))
            })?;
        let host = granted.host.as_str();
        if !granted.methods.contains(&ask.method) {
            return Err(outside(format!(
                "asked for {method} at {host}, which it did not declare"
            )));
        }
        let placed: Vec<(&Place, &str)> = self
            .secrets
            .iter()
            .filter(|(placed, _)| placed.host == host)
            .map(|(placed, secret)| (&placed.place, secret.expose().as_str()))
            .collect();
        let mut url = address(host, &ask.path)?;
        let mut headers = self.headers(ask, &placed)?;
        let mut body = ask.body.clone();
        // Checked: from here on, the plugin has no say.
        for (place, secret) in placed {
            match place {
                Place::Header { header, prefix } => {
                    let mut value = HeaderValue::from_bytes(format!("{prefix}{secret}").as_bytes())
                        .map_err(|_| wrong("a secret cannot be put in a header"))?;
                    value.set_sensitive(true);
                    headers.insert(header_name(header)?, value);
                }
                Place::Path {
                    segment: at,
                    prefix,
                } => {
                    url = with_segment(&url, *at, &format!("{prefix}{secret}"))?;
                }
                Place::Json { at } => body = with_value(&body, at, secret)?,
                Place::Form { at } => {
                    let mut asked = scratch()?;
                    asked.set_query(Some(&body));
                    // First or last, the host would take one of the two.
                    if asked.query_pairs().any(|(name, _)| name == at.as_str()) {
                        return Err(outside(format!(
                            "set the field `{at}`, where a secret goes"
                        )));
                    }
                    if !body.is_empty() {
                        body.push('&');
                    }
                    body.push_str(&pair(at, secret)?);
                }
            }
        }
        let agent = HeaderValue::from_str(&format!("hostrix-plugin/{}", self.name))
            .map_err(|_| HostrixError::other("the name of the plugin is not one"))?;
        headers.insert(USER_AGENT, agent);
        Ok(WebRequest {
            method: match ask.method {
                Method::Get => reqwest::Method::GET,
                Method::Post => reqwest::Method::POST,
                Method::Put => reqwest::Method::PUT,
            },
            url,
            headers,
            body: body.into_bytes(),
        })
    }

    /// The headers a plugin may set.
    fn headers(&self, ask: &Ask, placed: &[(&Place, &str)]) -> HostrixResult<HeaderMap> {
        let weight: usize = ask.headers.iter().map(|(k, v)| k.len() + v.len()).sum();
        if ask.headers.len() > MAX_HEADERS || weight > MAX_HEADER_BYTES {
            return Err(wrong(format!(
                "a request has {MAX_HEADERS} headers and {MAX_HEADER_BYTES} bytes of them at most"
            )));
        }
        let mut headers = HeaderMap::new();
        for (name, value) in &ask.headers {
            // In lower case from here on.
            let header = header_name(name)?;
            if is_forbidden_header(header.as_str()) || REFUSED.contains(&header.as_str()) {
                return Err(outside(format!(
                    "set the header `{header}`, which is not a plugin's to set"
                )));
            }
            let taken = placed.iter().any(|(place, _)| {
                matches!(place, Place::Header { header: secret, .. } if secret == header.as_str())
            });
            if taken {
                return Err(outside(format!(
                    "set the header `{header}`, where a secret goes"
                )));
            }
            // Bytes: what is not ASCII goes as it is, in UTF-8.
            let value = HeaderValue::from_bytes(value.as_bytes())
                .map_err(|_| wrong(format!("the header `{header}` holds what a header cannot")))?;
            headers.insert(header, value);
        }
        Ok(headers)
    }

    /// What the plugin is told of `answer`: little, and no secret.
    pub fn answer(&self, answer: &WebAnswer) -> Answer {
        let text = String::from_utf8_lossy(&answer.body);
        let headers = [CONTENT_TYPE, RETRY_AFTER]
            .iter()
            .filter_map(|name| {
                let value = answer.headers.get(name)?.to_str().ok()?;
                let value = clean(&self.mask(value), MAX_ANSWER_HEADER);
                Some((name.as_str().to_owned(), value))
            })
            .collect::<BTreeMap<_, _>>();
        Answer {
            status: answer.status,
            headers,
            body: if answer.cut {
                self.mask_cut(&text)
            } else {
                self.mask(&text)
            },
            cut: answer.cut,
        }
    }
}

fn header_name(name: &str) -> HostrixResult<HeaderName> {
    HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| wrong(format!("`{name}` is not the name of a header")))
}

/// `https://{host}{path}`, when it leads there and nowhere else.
fn address(host: &str, path: &str) -> HostrixResult<Url> {
    // Not told apart from an attempt to leave the host: `@evil.com` and
    // `:8443/` do not start with `/`, and `\` is a `/` to some.
    let is_path = path.starts_with('/')
        && !path
            .chars()
            .any(|c| c == '\\' || c == '#' || c.is_control());
    if !is_path {
        return Err(outside(
            "asked for a path that does not start with `/`, or holds `\\`, `#` or a control \
             character",
        ));
    }
    if path.len() > MAX_PATH {
        return Err(wrong(format!("a path is {MAX_PATH} bytes at most")));
    }
    let url = Url::parse(&format!("https://{host}{path}"))
        .map_err(|_| wrong("this path does not read"))?;
    let leads_there = url.scheme() == "https"
        // An address in numbers is not looked up, and so not checked.
        && url.domain() == Some(host)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none();
    if leads_there {
        Ok(url)
    } else {
        Err(outside(format!(
            "asked for a path that leads out of {host}"
        )))
    }
}

/// `url`, the segment `at` of its path replaced by `secret`.
fn with_segment(url: &Url, at: usize, secret: &str) -> HostrixResult<Url> {
    let secret = segment(secret)?;
    let mut segments: Vec<&str> = url.path().split('/').skip(1).collect();
    let place = segments.get_mut(at).ok_or_else(|| {
        wrong(format!(
            "the path has no segment {at}, where a secret goes: leave a word in its place"
        ))
    })?;
    *place = &secret;
    let count = segments.len();
    let mut changed = url.clone();
    changed.set_path(&format!("/{}", segments.join("/")));
    // The same path but for the secret, or the secret went elsewhere.
    let mut written = changed.path().split('/').skip(1);
    if changed.path().split('/').count() != count + 1 || written.nth(at) != Some(secret.as_str()) {
        return Err(wrong("a secret cannot be put in the path"));
    }
    Ok(changed)
}

/// `body`, a JSON object, with `secret` at the pointer `at`; the objects on
/// the way are made when they are missing.
fn with_value(body: &str, at: &str, secret: &str) -> HostrixResult<String> {
    let not_one = || wrong("the body must be a JSON object: a secret goes in it");
    let mut value: serde_json::Value = serde_json::from_str(body).map_err(|_| not_one())?;
    if !value.is_object() {
        return Err(not_one());
    }
    let mut place = &mut value;
    for token in at.split('/').skip(1) {
        let token = token.replace("~1", "/").replace("~0", "~");
        if place.is_null() {
            *place = serde_json::json!({});
        }
        place = place
            .as_object_mut()
            .ok_or_else(|| wrong(format!("`{at}`, where a secret goes, is not in an object")))?
            .entry(token)
            .or_insert(serde_json::Value::Null);
    }
    *place = secret.into();
    Ok(value.to_string())
}

/// Whether `ip` is on the Internet: not this server, its network, nor a
/// network that leads there under another number.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let within = |[a, b, c, d]: [u8; 4], bits: u32| {
        let mask = u32::MAX << (32 - bits);
        u32::from(ip) & mask == u32::from(Ipv4Addr::new(a, b, c, d))
    };
    let reserved = [
        ([0, 0, 0, 0], 8),       // this network, unspecified
        ([10, 0, 0, 0], 8),      // private
        ([100, 64, 0, 0], 10),   // of the provider (CGNAT)
        ([127, 0, 0, 0], 8),     // loopback
        ([169, 254, 0, 0], 16),  // link-local, the metadata of clouds
        ([172, 16, 0, 0], 12),   // private
        ([192, 0, 0, 0], 24),    // protocols
        ([192, 0, 2, 0], 24),    // documentation
        ([192, 88, 99, 0], 24),  // 6to4 relays
        ([192, 168, 0, 0], 16),  // private
        ([198, 18, 0, 0], 15),   // benchmarks
        ([198, 51, 100, 0], 24), // documentation
        ([203, 0, 113, 0], 24),  // documentation
        ([224, 0, 0, 0], 3),     // multicast, reserved, broadcast
    ];
    !reserved.iter().any(|(net, bits)| within(*net, *bits))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let [a, b, ..] = ip.segments();
    // 2000::/3 is all of the Internet. Outside: loopback, link-local, ULA,
    // multicast, and the IPv4 addresses written in IPv6 (mapped, NAT64).
    a & 0xE000 == 0x2000
        // Protocols and tunnels (Teredo).
        && !(a == 0x2001 && b < 0x0200)
        // Documentation.
        && !(a == 0x2001 && b == 0x0DB8)
        && !(a == 0x3FFF && b < 0x1000)
        // 6to4: an IPv4 address, whatever it is.
        && a != 0x2002
}

/// Looks names up, and gives only the addresses a plugin may reach. The
/// check is here, where the address is taken: asked again afterwards, the
/// same name could give another one.
#[derive(Debug, Clone)]
pub(crate) struct PublicOnly {
    private_hosts: Vec<String>,
}

impl PublicOnly {
    pub(crate) fn new(private_hosts: Vec<String>) -> Self {
        PublicOnly { private_hosts }
    }
}

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let any = self.private_hosts.iter().any(|host| host == name.as_str());
        Box::pin(async move {
            // The port is the one of the request, put in by who connects.
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let reachable: Vec<_> = found.filter(|to| any || public(to.ip())).collect();
            if reachable.is_empty() {
                return Err(
                    "it leads to a private address (plugins.private_hosts allows a host \
                            to)"
                    .into(),
                );
            }
            Ok(Box::new(reachable.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// What reaches the Internet over HTTPS and nothing else, following no
/// redirection; the names of `private_hosts` may lead elsewhere.
pub(crate) fn guarded(private_hosts: Vec<String>) -> HostrixResult<reqwest::Client> {
    HttpsWeb::with(private_hosts, Duration::from_secs(10), Vec::new()).map(|web| web.client)
}

/// The requests of the plugins, over HTTPS and to public addresses only.
#[derive(Debug, Clone)]
pub struct HttpsWeb {
    client: reqwest::Client,
}

impl HttpsWeb {
    /// The names of `private_hosts`, and they alone, may lead to a private
    /// address (`plugins.private_hosts`).
    pub fn new(private_hosts: Vec<String>) -> HostrixResult<Self> {
        Self::with(private_hosts, REQUEST_TIME, Vec::new())
    }

    /// The same, a request taking `wait` at most, trusting `roots` too.
    pub(crate) fn with(
        private_hosts: Vec<String>,
        wait: Duration,
        roots: Vec<reqwest::Certificate>,
    ) -> HostrixResult<Self> {
        let mut builder = reqwest::Client::builder()
            .https_only(true)
            // Followed, a redirection would take the secrets where nobody
            // approved.
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            // A proxy would look the names up itself.
            .no_proxy()
            .dns_resolver(PublicOnly::new(private_hosts))
            .timeout(wait)
            // Nothing of one plugin is left for the next one.
            .pool_max_idle_per_host(0);
        if !roots.is_empty() {
            builder = builder.tls_certs_merge(roots);
        }
        let client = builder
            .build()
            .map_err(|e| HostrixError::other(format!("the requests of the plugins: {e}")))?;
        Ok(HttpsWeb { client })
    }
}

#[async_trait]
impl Web for HttpsWeb {
    async fn send(&self, request: WebRequest) -> HostrixResult<WebAnswer> {
        let host = request.url.host_str().unwrap_or_default().to_owned();
        // The cause at the bottom says what happened. Never the address: a
        // secret may be in its path.
        let failed = |error: reqwest::Error| {
            let late = error.is_timeout();
            let error = error.without_url();
            let mut cause: &dyn std::error::Error = &error;
            while let Some(below) = cause.source() {
                cause = below;
            }
            if late {
                HostrixError::Timeout(format!("{host} did not answer in time"))
            } else {
                HostrixError::Unavailable(format!("{host}: {}", clean(&cause.to_string(), 300)))
            }
        };
        let mut response = self
            .client
            .request(request.method, request.url)
            .headers(request.headers)
            .body(request.body)
            .send()
            .await
            .map_err(failed)?;
        let mut answer = WebAnswer {
            status: response.status().as_u16(),
            headers: response.headers().clone(),
            ..WebAnswer::default()
        };
        // Piece by piece: what it says of its length binds nobody.
        while let Some(piece) = response.chunk().await.map_err(failed)? {
            answer.body.extend_from_slice(&piece);
            if answer.body.len() > MAX_BODY {
                answer.body.truncate(MAX_BODY);
                answer.cut = true;
                break;
            }
        }
        Ok(answer)
    }
}
