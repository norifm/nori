//! Desktop HTTP: the core's [`Transport`] and the engine's [`ByteSource`] over ureq agents (rustls), so
//! API calls, covers and audio share one connection pool; a profile's agents go through its SOCKS5 proxy
//! (socks.rs), and its server's requests, decided at each redirect, carry its headers over an agent of
//! their own with its TLS exceptions (its client certificate read by nori_core::cert). A group has no
//! server of its own: each of its members has its agents, and a request goes over the member's whose
//! server it is for. And the sync server's WebSockets (socket.rs).

mod socks;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream, UdpSocket};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use nori_core::proxy::{proxy_host, skips_proxy, SavedProxy};
use nori_core::settings::SavedServer;
use nori_core::transport::{Exchange, FailureKind, HttpHeader, HttpMethod, MemberHosts, MemberServer, ServerHosts, Transport, TransportError, TransportResponse, USER_AGENT};
use nori_engine::{Body, ByteSource, Cancel, OpenError};
use ureq::tls::{Certificate, ClientCert, PrivateKey, TlsConfig};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{Buffers, ConnectProxyConnector, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, RustlsConnector};
use ureq::http::{self, Method, Response};
use ureq::{Agent, AsSendBody, ProxyProtocol};

mod socket;
pub use socket::WebSockets;

/// Largest API response body read. The iPod has 1 GB for everything.
const MAX_ANSWER: u64 = if cfg!(target_os = "ios") { 64 } else { 256 } * 1024 * 1024;

/// Most redirects one request follows.
const MAX_REDIRECTS: usize = 10;

pub struct Http {
    /// What its requests go out through, taken anew when the profile in use is saved again
    /// ([`Http::retake`]); a request takes them as they are when it starts.
    doors: std::sync::RwLock<Arc<Doors>>,
    /// How long a core request waits for its server's next byte, or to take its next, when the request
    /// sets no timeout of its own: a stalled server fails the request rather than hold a page forever.
    stall: Duration,
}

/// [`Http::stall`]: the core's read timeout, as Android's API client has it.
fn stall() -> Duration {
    Duration::from_millis(nori_core::transport::net_policy().read_timeout_ms.into())
}

/// The agents of the profile requests are made for (all of them but a member's server's), and the members
/// of the group in use (none for a profile that is no group).
struct Doors {
    agents: Agents,
    members: Arc<Members>,
}

/// A group's members: which member's server a request is for, and each member's id and agents, in the
/// group's order.
#[derive(Default)]
struct Members {
    hosts: MemberHosts,
    agents: Vec<(String, Agents)>,
}

/// The agents a request goes over: the plain one, and its profile's server's.
#[derive(Clone)]
struct Agents {
    /// Every request but the profile's server's.
    plain: Agent,
    /// The profile's server; None for no profile's.
    server: Option<Arc<Server>>,
    /// Why the profile's proxy can't be used: every request fails with it rather than go around it.
    proxy_error: Option<String>,
}

/// A profile's server: which requests are its, what they carry that others don't, and the agent they go
/// over, with its TLS exceptions.
struct Server {
    hosts: ServerHosts,
    headers: HashMap<String, String>,
    agent: Agent,
    identity_error: Option<String>,
}

/// What a request sends, again at each redirect it follows.
struct Ask<'a> {
    method: Method,
    url: &'a str,
    headers: &'a [(&'a str, &'a str)],
    /// Its body and the body's type.
    body: Option<(&'a [u8], Option<&'a str>)>,
    same_origin_only: bool,
    /// A whole-request timeout; 0 keeps the agent's.
    timeout_ms: u32,
}

impl Agents {
    /// Sends `ask`, following each redirect as a hop of its own: a hop to a host name of the profile's server
    /// (any port) goes over its agent, with its certificate exceptions and client certificate, and a hop to
    /// its server (that port too) carries its headers; any other goes over the plain agent without them. An
    /// `Authorization` header asked for goes only where the first hop went (its scheme, host and port), as
    /// on Android.
    fn send(&self, ask: Ask) -> Result<Response<ureq::Body>, TransportError> {
        let (mut method, mut url, mut body) = (ask.method, ask.url.to_string(), ask.body);
        let origin = |url: &str| url::Url::parse(url).ok().map(|u| u.origin());
        let first = origin(&url);
        if let Some(detail) = &self.proxy_error {
            return Err(TransportError::Failed { kind: FailureKind::ProxyUnreachable, detail: Some(detail.clone()) });
        }
        for _ in 0..=MAX_REDIRECTS {
            let same_origin = origin(&url) == first;
            let policy = self.server.as_deref().map(|s| (s, s.hosts.policy(&url)));
            allowed_on(network(), policy.is_some_and(|(_, p)| p.unmetered_only))?;
            let tls = policy.filter(|(_, p)| p.tls).map(|(s, _)| s);
            let server = policy.filter(|(_, p)| p.server).map(|(s, _)| s);
            if let Some(detail) = tls.and_then(|s| s.identity_error.as_ref()) {
                if url.get(..8).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://")) {
                    return Err(TransportError::Failed { kind: FailureKind::Tls, detail: Some(detail.clone()) });
                }
            }
            let agent = tls.map_or(&self.plain, |s| &s.agent);
            let mut req = http::Request::builder().method(method.clone()).uri(&url);
            for (name, value) in ask.headers.iter().filter(|(name, _)| same_origin || !name.eq_ignore_ascii_case("authorization")) {
                req = req.header(*name, *value);
            }
            for (name, value) in server.iter().flat_map(|s| &s.headers) {
                req = req.header(name, value);
            }
            let r = match body {
                Some((bytes, kind)) => {
                    if let Some(kind) = kind {
                        req = req.header("Content-Type", kind);
                    }
                    run(agent, req.body(bytes).map_err(|e| failure(e.into()))?, ask.timeout_ms).map_err(failure)?
                }
                None => run(agent, req.body(()).map_err(|e| failure(e.into()))?, ask.timeout_ms).map_err(failure)?,
            };
            let status = r.status().as_u16();
            let location = r.headers().get("location").and_then(|l| l.to_str().ok());
            let Some(next) = location.filter(|_| r.status().is_redirection()).and_then(|l| url::Url::parse(&url).ok()?.join(l).ok()) else { return Ok(r) };
            if ask.same_origin_only && first.as_ref() != Some(&next.origin()) {
                return Ok(r);
            }
            if (status == 303 && method != Method::HEAD) || (matches!(status, 301 | 302) && method == Method::POST) {
                (method, body) = (Method::GET, None);
            }
            url = next.into();
        }
        Err(failure(ureq::Error::TooManyRedirects))
    }
}

/// `req` over `agent`, within `timeout_ms` when not 0. That timeout is also the wait for the answer: a
/// held poll answers only when there is news.
fn run(agent: &Agent, req: http::Request<impl AsSendBody>, timeout_ms: u32) -> Result<Response<ureq::Body>, ureq::Error> {
    if timeout_ms == 0 {
        return agent.run(req);
    }
    let timeout = Some(Duration::from_millis(timeout_ms as u64));
    agent.run(agent.configure_request(req).timeout_global(timeout).timeout_recv_response(timeout).build())
}

/// An agent with `config`, which follows no redirect ([`Agents::send`] does), waiting 10 s to connect and
/// 30 s for an answer.
fn agent(config: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>) -> Agent {
    unhurried_agent(config.timeout_connect(Some(Duration::from_secs(10))).timeout_recv_response(Some(Duration::from_secs(30))))
}

/// [`agent`] with no wait of its own to connect or for an answer.
fn unhurried_agent(config: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>) -> Agent {
    // ureq takes the process's provider and panics without one. An error means it is set already.
    let _ = crypto().install_default();
    let config = config
        .http_status_as_error(false)
        .max_redirects(0)
        .user_agent(USER_AGENT)
        // Covers, API, audio and held polls share one host.
        .max_idle_connections_per_host(8)
        .build();
    let connector = ().chain(ConnectProxyConnector::default()).chain(Sockets).chain(RustlsConnector::default());
    Agent::with_parts(config, connector, DefaultResolver::default())
}

impl Http {
    /// Through the proxy `ALL_PROXY`, `HTTPS_PROXY` or `HTTP_PROXY` names (`NO_PROXY` excepted): an
    /// `http://` or `https://` one (TLS to the proxy, then CONNECT).
    pub fn new() -> Arc<Http> {
        Http::with_config(Agent::config_builder())
    }

    /// [`Http::new`] with no wait of its own to connect or for an answer: an audio request ends only when
    /// it is cancelled, an API request at its own timeout (else its stall). For tests over real sockets,
    /// where nothing but what they check may end a request, however slow the machine.
    #[cfg(feature = "testing")]
    pub fn unhurried() -> Arc<Http> {
        let agents = Agents { plain: unhurried_agent(Agent::config_builder()), server: None, proxy_error: None };
        Http::over(Doors { agents, members: Arc::default() })
    }

    /// [`Http::new`] for `profile`, its client certificate kept under `data`: through its proxy where it
    /// has one, in place of the environment's; its server's requests with its headers, and its TLS
    /// accepting any certificate or sending its own where it says so.
    pub fn for_profile(profile: &SavedServer, data: &Path) -> Arc<Http> {
        Http::over(Doors { agents: Agents::of(profile, data), members: Arc::default() })
    }

    /// [`Http::for_profile`] for the profile in use, one of the `saved`: a group's members (it has no
    /// server of its own) each go out as [`Http::for_profile`] says, to their own server; anything else
    /// as [`Http::new`].
    pub fn in_use(profile: &SavedServer, saved: &[SavedServer], data: &Path) -> Arc<Http> {
        Http::over(Doors::in_use(profile, saved, data))
    }

    /// From now on this door goes out as [`Http::in_use`] says for `profile` and the `saved` profiles,
    /// as they are saved now; a request already made goes on as it went.
    pub fn retake(&self, profile: &SavedServer, saved: &[SavedServer], data: &Path) {
        *self.doors.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(Doors::in_use(profile, saved, data));
    }

    /// [`Http::retake`] with the client certificates kept under `data`, as a session takes a saved profile
    /// in place.
    pub fn retaking(self: &Arc<Self>, data: &Path) -> impl Fn(&SavedServer, &[SavedServer]) + Send + Sync + 'static {
        let (http, data) = (self.clone(), data.to_path_buf());
        move |profile, saved| http.retake(profile, saved, &data)
    }

    /// Group member `id`'s own door: every request through it goes out as that member's profile says, a
    /// third party's (a lyrics service) through its proxy too, and another member's server's as that
    /// member's. None for a profile that is no member.
    pub fn member(&self, id: &str) -> Option<Arc<Http>> {
        let doors = self.doors();
        let (_, agents) = doors.members.agents.iter().find(|(member, _)| member == id)?;
        Some(Http::over(Doors { agents: agents.clone(), members: doors.members.clone() }))
    }

    /// [`Http::member`] by id, as a session hands a group's members their doors.
    pub fn member_net(self: &Arc<Self>) -> impl Fn(&str) -> Option<Arc<dyn Transport>> + Send + Sync + 'static {
        let http = self.clone();
        move |id| http.member(id).map(|door| door as Arc<dyn Transport>)
    }

    fn with_config(config: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>) -> Arc<Http> {
        Http::over(Doors { agents: Agents::plain(config), members: Arc::default() })
    }

    fn over(doors: Doors) -> Arc<Http> {
        Arc::new(Http { doors: std::sync::RwLock::new(Arc::new(doors)), stall: stall() })
    }

    fn doors(&self) -> Arc<Doors> {
        self.doors.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The agents a request to `url` goes over: this door's own for its server, else its member's whose
    /// server it is at ([`MemberHosts::at`]: of several at one address, the one the URL is signed for),
    /// else this door's own.
    fn agents_for(&self, url: &str) -> Agents {
        let doors = self.doors();
        if doors.agents.server.as_ref().is_some_and(|s| s.hosts.policy(url).server) {
            return doors.agents.clone();
        }
        let member = doors.members.hosts.at(url).and_then(|at| doors.members.agents.get(at as usize));
        member.map_or_else(|| doors.agents.clone(), |(_, agents)| agents.clone())
    }

    /// A GET of `url` with `headers`.
    fn get_of(&self, url: &str, headers: &[(&str, &str)]) -> Result<Response<ureq::Body>, TransportError> {
        self.agents_for(url).send(Ask { method: Method::GET, url, headers, body: None, same_origin_only: false, timeout_ms: 0 })
    }
}

/// Which requests are `profile`'s server's.
fn server_hosts(profile: &SavedServer) -> ServerHosts {
    ServerHosts::new(Some(profile.url.clone()), Some(profile.alt_url.clone()), profile.wifi_only)
}

impl Doors {
    /// [`Http::in_use`]'s.
    fn in_use(profile: &SavedServer, saved: &[SavedServer], data: &Path) -> Doors {
        if !profile.is_group() {
            return Doors { agents: Agents::of(profile, data), members: Arc::default() };
        }
        let members = nori_core::settings::group_members(saved.to_vec(), profile.clone());
        let hosts = MemberHosts::new(members.iter().map(|m| MemberServer { hosts: Arc::new(server_hosts(m)), user: m.user.clone(), api_key: nori_core::providers::profile_media_key(m) }).collect());
        let agents = members.iter().map(|m| (m.id.clone(), Agents::of(m, data))).collect();
        Doors { agents: Agents::plain(Agent::config_builder()), members: Arc::new(Members { hosts, agents }) }
    }
}

impl Agents {
    /// Agents of no profile, with `config`.
    fn plain(config: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>) -> Agents {
        Agents { plain: agent(config), server: None, proxy_error: None }
    }

    /// The agents of `profile`, its client certificate kept under `data`.
    fn of(profile: &SavedServer, data: &Path) -> Agents {
        let imported = nori_core::cert::client_identity(&data.to_string_lossy(), profile.clone())
            .map_err(|e| format!("Could not load the saved client identity: {e}"))
            .and_then(|identity| identity.map(tls_cert).transpose());
        let (own, identity_error) = match imported {
            Ok(own) => (own, None),
            Err(detail) => {
                nori_core::alog::info("http: could not load the saved client identity");
                (None, Some(detail))
            }
        };
        let (proxy, proxy_error) = match profile.proxy.as_ref().map(socks5).transpose() {
            Ok(proxy) => (proxy, None),
            Err(detail) => {
                nori_core::alog::info("http: could not use the saved proxy");
                (None, Some(detail))
            }
        };
        let proxied = || Agent::config_builder().proxy(proxy.clone());
        let server_config = match profile.allow_self_signed || own.is_some() {
            true => proxied().tls_config(TlsConfig::builder().disable_verification(profile.allow_self_signed).client_cert(own).build()),
            false => proxied(),
        };
        let server = Server { hosts: server_hosts(profile), headers: profile.headers.clone(), agent: agent(server_config), identity_error };
        Agents { plain: agent(proxied()), server: Some(Arc::new(server)), proxy_error }
    }
}

impl Http {
    /// `url`'s total length from a `bytes=0-0` request; None unless the server answers 206.
    fn total_length(&self, url: &str) -> Option<u64> {
        let r = self.get_of(url, &[("Range", "bytes=0-0")]).ok()?;
        if r.status().as_u16() != 206 {
            return None;
        }
        r.headers().get("content-range")?.to_str().ok().and_then(content_range)?.1
    }

    /// GETs `url` from byte `from` on, up to `end` (exclusive) when given.
    fn open_now(&self, url: &str, from: u64, end: Option<u64>) -> Result<Body, OpenError> {
        let range = match end {
            Some(end) => Some(format!("bytes={from}-{}", end.saturating_sub(1))),
            None if from > 0 => Some(format!("bytes={from}-")),
            None => None,
        };
        let headers: &[(&str, &str)] = match &range {
            Some(range) => &[("Range", range)],
            None => &[],
        };
        let r = self.get_of(url, headers).map_err(stream_failure)?;
        let status = r.status().as_u16();
        let header = |name: &str| r.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        // Range past the end (the length was an estimate): report the real length, asking for it when
        // a proxy dropped Content-Range.
        if status == 416 && from > 0 {
            let len = header("content-range").as_deref().and_then(unsatisfied_range).or_else(|| self.total_length(url)).filter(|&l| l <= from);
            return Err(OpenError::PastEnd { len });
        }
        if !(200..300).contains(&status) {
            return Err(OpenError::Status(status));
        }
        if header("content-type").as_deref().is_some_and(nori_core::stream::is_stream_error_type) {
            return Err(OpenError::stream_response());
        }
        let (start, len) = match header("content-range").as_deref().and_then(content_range) {
            Some(r) if status == 206 => r,
            _ => (0, header("content-length").and_then(|l| l.parse().ok())),
        };
        let reader: Box<dyn Read + Send> = Box::new(r.into_body().into_reader());
        Ok(Body { start, len, reader })
    }
}

/// ring, which has no post-quantum key exchange yet: nori builds it for every target, for ureq too.
#[allow(deprecated)]
fn crypto() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// The saved identity in the TLS client's certificate and key formats.
fn tls_cert(identity: nori_core::cert::Identity) -> Result<ClientCert, String> {
    let key_der = rustls::pki_types::PrivateKeyDer::Pkcs8(identity.key.clone().into());
    let provider = crypto();
    let chain_der = identity.chain.iter().cloned().map(Into::into).collect::<Vec<_>>();
    rustls::sign::CertifiedKey::from_der(chain_der, key_der, &provider)
        .map_err(|e| format!("The saved client certificate or private key cannot be used for TLS: {e}"))?;
    let chain: Vec<Certificate<'static>> = identity.chain.iter().map(|c| Certificate::from_der(c).to_owned()).collect();
    let key = tls_key(&identity.key).ok_or_else(|| "Could not convert the saved client private key for TLS".to_string())?;
    Ok(ClientCert::new_with_certs(&chain, key))
}

/// PKCS#8 key `der` as TLS takes it. ureq names a DER key's kind only in a type of its own it keeps
/// private: a PEM's label says it.
fn tls_key(der: &[u8]) -> Option<PrivateKey<'static>> {
    use base64::Engine;
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", base64::engine::general_purpose::STANDARD.encode(der));
    PrivateKey::from_pem(pem.as_bytes()).ok()
}

/// `proxy` as the agent keeps it: its login percent-encoded in its address, which [`Sockets`] decodes.
fn socks5(proxy: &SavedProxy) -> Result<ureq::Proxy, String> {
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
    let login = proxy.login.as_ref().map_or_else(String::new, |l| format!("{}:{}@", utf8_percent_encode(&l.user, NON_ALPHANUMERIC), utf8_percent_encode(&l.password, NON_ALPHANUMERIC)));
    ureq::Proxy::new(&format!("socks5h://{login}{}:{}", proxy_host(proxy), proxy.port)).map_err(|e| format!("The profile's proxy {}:{} can't be used: {e}", proxy.host, proxy.port))
}

fn failure(e: ureq::Error) -> TransportError {
    use std::io::ErrorKind;
    use ureq::Error;
    let (kind, detail) = match e {
        Error::HostNotFound => (FailureKind::UnknownHost, None),
        Error::ConnectionFailed => (FailureKind::Connect, None),
        Error::Timeout(_) => (FailureKind::Timeout, None),
        Error::Tls(reason) => (FailureKind::Tls, Some(format!("TLS setup failed: {reason}"))),
        Error::Rustls(e) => (FailureKind::Tls, Some(tls_detail(&e))),
        Error::TlsRequired | Error::Pem(_) => (FailureKind::Tls, None),
        Error::RequireHttpsOnly(_) => (FailureKind::Cleartext, None),
        Error::BadUri(_) => (FailureKind::Other, Some("Invalid HTTP URL".into())),
        Error::Http(e) => (FailureKind::Other, Some(format!("Invalid HTTP request: {e}"))),
        Error::InvalidProxyUrl => (FailureKind::Other, Some("Invalid proxy URL".into())),
        Error::ConnectProxyFailed(reason) => {
            let status = reason.strip_prefix("proxy server responded ").and_then(|s| s.split_once('/')).and_then(|(s, _)| s.parse().ok());
            match status {
                Some(status) => {
                    let kind = if status == 407 { FailureKind::ProxyLogin } else { FailureKind::ProxyNoRoute };
                    (kind, Some(format!("Proxy returned {}", nori_core::transport::HttpStatus(status))))
                }
                None => (FailureKind::ProxyUnreachable, None),
            }
        }
        Error::TooManyRedirects | Error::RedirectFailed => (FailureKind::Other, Some("The server's HTTP redirect could not be followed".into())),
        Error::Protocol(e) => (FailureKind::Other, Some(format!("Invalid HTTP response: {e}"))),
        Error::Io(io) => {
            let cause = io.get_ref();
            if let Some(proxy) = cause.and_then(|e| e.downcast_ref::<socks::Failed>()) {
                (proxy.kind, Some(proxy.to_string()))
            } else if let Some(e) = cause.and_then(|e| e.downcast_ref::<rustls::Error>()) {
                (FailureKind::Tls, Some(tls_detail(e)))
            } else {
                match io.kind() {
                    ErrorKind::ConnectionRefused => (FailureKind::Connect, None),
                    ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown => (FailureKind::NoRoute, None),
                    ErrorKind::TimedOut => (FailureKind::Timeout, None),
                    ErrorKind::Interrupted | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::UnexpectedEof => (FailureKind::Interrupted, None),
                    // The standard resolver reports failed lookups as an I/O error without a DNS kind.
                    _ if io.to_string().starts_with("failed to lookup address") => (FailureKind::UnknownHost, None),
                    _ => (FailureKind::Io, Some(format!("Network I/O failed: {io}"))),
                }
            }
        }
        _ => (FailureKind::Io, Some(e.to_string())),
    };
    TransportError::Failed { kind, detail }
}

fn tls_detail(error: &rustls::Error) -> String {
    match error {
        rustls::Error::InvalidCertificate(_) => format!("TLS certificate verification failed: {error}"),
        _ => format!("TLS handshake failed: {error}"),
    }
}

fn stream_failure(e: TransportError) -> OpenError {
    match e {
        TransportError::Failed { kind: FailureKind::Timeout, .. } => OpenError::TimedOut,
        TransportError::Failed { kind: FailureKind::Other | FailureKind::Tls | FailureKind::Cleartext | FailureKind::ProxyLogin, .. } => OpenError::Refused(e.to_string()),
        _ => OpenError::Failed(e.to_string()),
    }
}

/// Parses `bytes 100-199/1000` into (start, total length).
fn content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let (range, total) = v.strip_prefix("bytes ")?.split_once('/')?;
    let start = range.split_once('-')?.0.trim().parse().ok()?;
    Some((start, total.trim().parse().ok()))
}

/// Parses the total length out of a 416's `bytes */1000`.
fn unsatisfied_range(v: &str) -> Option<u64> {
    v.strip_prefix("bytes ")?.trim().strip_prefix("*/")?.trim().parse().ok()
}

/// The answer with its whole body, no more than `most` bytes of it, or, a successful one, its body in `to_file`.
fn response(r: Result<Response<ureq::Body>, TransportError>, most: Option<u64>, to_file: Option<&str>) -> Result<TransportResponse, TransportError> {
    let r = r?;
    let status = r.status().as_u16();
    let headers = r.headers().iter().filter_map(|(name, value)| Some(HttpHeader { name: name.as_str().to_string(), value: value.to_str().ok()?.to_string() })).collect();
    let body = match most {
        _ if to_file.is_some() && (200..300).contains(&status) => {
            let mut file = std::fs::File::create_new(to_file.unwrap_or_default()).map_err(|e| failure(ureq::Error::Io(e)))?;
            io::copy(&mut r.into_body().into_reader(), &mut file).map_err(|e| failure(ureq::Error::Io(e)))?;
            Vec::new()
        }
        Some(most) => {
            let mut body = Vec::new();
            r.into_body().into_reader().take(most.min(MAX_ANSWER)).read_to_end(&mut body).map_err(|e| failure(ureq::Error::Io(e)))?;
            body
        }
        None => r.into_body().with_config().limit(MAX_ANSWER).read_to_vec().map_err(failure)?,
    };
    Ok(TransportResponse { status, body, headers })
}

/// Each request runs on a thread of its own ([`Call`]), so dropping its future ends it.
#[async_trait::async_trait]
impl Transport for Http {
    async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        let agents = self.agents_for(&url);
        Call::run(self.stall, move || response(agents.send(Ask { method: Method::GET, url: &url, headers: &[], body: None, same_origin_only: false, timeout_ms }), None, None)).await
    }

    async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
        let agents = self.agents_for(&request.url);
        Call::run(self.stall, move || {
            let headers: Vec<(&str, &str)> = request.headers.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
            let method = match request.method() {
                HttpMethod::Get => Method::GET,
                HttpMethod::Head => Method::HEAD,
                HttpMethod::Delete => Method::DELETE,
                HttpMethod::Post => Method::POST,
                HttpMethod::Put => Method::PUT,
                HttpMethod::Patch => Method::PATCH,
            };
            let body = match method {
                Method::POST | Method::PUT | Method::PATCH => Some(request.payload().unwrap_or((&[], None))),
                _ => None,
            };
            let ask = Ask { method, url: &request.url, headers: &headers, body, same_origin_only: request.same_origin_only, timeout_ms: request.timeout_ms };
            response(agents.send(ask), request.most, request.to_file.as_deref())
        })
        .await
    }

    fn address_changed(&self) {}

    fn network(&self) -> nori_core::transport::Network {
        network()
    }
}

/// What the device's network costs, as the platform last said ([`set_network`]).
static NETWORK: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The platform's word on the network requests go out on, for every door: a phone's changes as it moves.
/// Never said on a computer, whose every network is the same to it.
pub fn set_network(network: nori_core::transport::Network) {
    use nori_core::transport::Network;
    let code = match network {
        Network::Unmetered => 0,
        Network::Metered => 1,
        Network::Offline => 2,
    };
    NETWORK.store(code, std::sync::atomic::Ordering::Relaxed);
}

fn network() -> nori_core::transport::Network {
    use nori_core::transport::Network;
    match NETWORK.load(std::sync::atomic::Ordering::Relaxed) {
        1 => Network::Metered,
        2 => Network::Offline,
        _ => Network::Unmetered,
    }
}

/// Whether the system knows a way out to a public address, over IPv4 or IPv6. Connecting a UDP socket only looks
/// the route up: nothing is sent, and these addresses are for documentation, nobody's. A link-local address leads
/// nowhere (macOS keeps such IPv6 routes to its own tunnels with every network off).
fn has_route() -> bool {
    leads_to(Ipv4Addr::new(192, 0, 2, 1).into()) || leads_to(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into())
}

/// Whether the system knows a way to `to`, other than from a link-local address.
fn leads_to(to: IpAddr) -> bool {
    let any: IpAddr = if to.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    match UdpSocket::bind((any, 0)).and_then(|s| s.connect((to, 9)).and_then(|()| s.local_addr())).map(|from| from.ip()) {
        Ok(IpAddr::V4(from)) => !from.is_link_local(),
        Ok(IpAddr::V6(from)) => !from.is_unicast_link_local(),
        Err(_) => false,
    }
}

/// The home addresses servers' names led to as they were last connected to, by the name in lower case. Only
/// those, so it holds the user's own few servers and none of the many a provider streams from.
static AT_HOME: Mutex<BTreeMap<String, Vec<IpAddr>>> = Mutex::new(BTreeMap::new());

/// Keeps for [`near`] where `host` was just found, whether or not it takes the connection.
fn found_at(host: &str, addrs: &[SocketAddr]) {
    let home = |ip: &IpAddr| match ip {
        IpAddr::V4(a) => a.is_loopback() || a.is_private(),
        IpAddr::V6(a) => a.is_loopback() || a.is_unique_local(),
    };
    let ips: Vec<IpAddr> = addrs.iter().map(SocketAddr::ip).filter(home).collect();
    let mut known = lock(&AT_HOME);
    if !ips.is_empty() {
        known.insert(host.to_ascii_lowercase(), ips);
    } else if !known.is_empty() {
        known.remove(&host.to_ascii_lowercase());
    }
}

/// Whether `url`'s server is this computer, or an address there is a way to now: one on a home network without
/// internet needs no other network, so none coming back would bring it. A name is not looked up, which could
/// take long with no network: it is where it was last found ([`found_at`]).
fn near(url: &str) -> bool {
    let Ok(uri) = url.parse::<ureq::http::Uri>() else { return false };
    let host = uri.host().unwrap_or_default().trim_matches(['[', ']']);
    let reached = |to: IpAddr| to.is_loopback() || leads_to(to);
    match host.parse::<IpAddr>() {
        Ok(to) => reached(to),
        Err(_) if host.eq_ignore_ascii_case("localhost") => true,
        Err(_) => {
            let known = lock(&AT_HOME).get(&host.to_ascii_lowercase()).cloned();
            known.is_some_and(|ips| ips.into_iter().any(reached))
        }
    }
}

/// Refuses a hop to a Wi-Fi only profile's server on a metered network, as Android's interceptor does.
fn allowed_on(network: nori_core::transport::Network, unmetered_only: bool) -> Result<(), TransportError> {
    match unmetered_only && network == nori_core::transport::Network::Metered {
        true => Err(TransportError::Failed { kind: FailureKind::Metered, detail: None }),
        false => Ok(()),
    }
}

type Answer = Result<TransportResponse, TransportError>;

/// A core request on a thread of its own. Its future waits without blocking the caller; dropped before
/// the answer, it shuts the request's socket, so a held poll ends at once rather than when it is answered.
struct Call {
    state: Mutex<CallState>,
    /// [`Http::stall`].
    stall: Duration,
}

enum CallState {
    /// The request runs; `socket` is the one it uses now.
    Running { waker: Option<Waker>, socket: Option<TcpStream> },
    Answered(Answer),
    /// The answer was handed to the future.
    Delivered,
    /// The future was dropped before the answer.
    GivenUp,
}

impl Call {
    fn run(stall: Duration, request: impl FnOnce() -> Answer + Send + 'static) -> Waiting {
        let call = Arc::new(Call { state: Mutex::new(CallState::Running { waker: None, socket: None }), stall });
        let on = call.clone();
        let spawned = std::thread::Builder::new().name("nori-http".into()).spawn(move || {
            CALL.with(|c| *c.borrow_mut() = Some(on.clone()));
            let answer = request();
            let mut s = on.state();
            match std::mem::replace(&mut *s, CallState::Answered(answer)) {
                CallState::Running { waker, .. } => {
                    drop(s);
                    if let Some(w) = waker {
                        w.wake();
                    }
                }
                given_up => *s = given_up,
            }
        });
        if let Err(e) = spawned {
            *call.state() = CallState::Answered(Err(TransportError::Failed { kind: FailureKind::Other, detail: Some(e.to_string()) }));
        }
        Waiting(call)
    }

    fn state(&self) -> MutexGuard<'_, CallState> {
        lock(&self.state)
    }

    /// The request goes on over `stream`; Err once it was given up, of a kind `write_all` does not try again
    /// (as it does `Interrupted`).
    fn uses(&self, stream: &TcpStream) -> io::Result<()> {
        match &mut *self.state() {
            CallState::Running { socket, .. } => {
                *socket = Some(stream.try_clone()?);
                Ok(())
            }
            _ => Err(io::Error::new(io::ErrorKind::ConnectionAborted, "given up")),
        }
    }
}

/// A [`Call`]'s answer to come.
struct Waiting(Arc<Call>);

impl Future for Waiting {
    type Output = Answer;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Answer> {
        let mut s = self.0.state();
        match std::mem::replace(&mut *s, CallState::Delivered) {
            CallState::Answered(a) => Poll::Ready(a),
            CallState::Running { socket, .. } => {
                *s = CallState::Running { waker: Some(cx.waker().clone()), socket };
                Poll::Pending
            }
            other => {
                *s = other;
                Poll::Pending
            }
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut s = self.0.state();
        if let CallState::Running { socket, .. } = &mut *s {
            if let Some(socket) = socket.take() {
                let _ = socket.shutdown(Shutdown::Both);
            }
            *s = CallState::GivenUp;
        }
    }
}

thread_local! {
    /// The core request this thread runs: a [`Call`]'s thread.
    static CALL: RefCell<Option<Arc<Call>>> = const { RefCell::new(None) };

    /// The engine request this thread opens or reads. Thread-local because ureq pools connections
    /// across requests and has no per-call hook into the transport.
    static REQUEST: RefCell<Option<Arc<Request>>> = const { RefCell::new(None) };
}

/// An engine request ([`ByteSource::open_cancellable`]): cancelling it shuts the socket it uses.
struct Request {
    cancel: Cancel,
}

impl Request {
    /// Runs `f` as this thread's current request.
    fn during<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        let before = REQUEST.with(|r| r.replace(Some(self.clone())));
        let r = f();
        REQUEST.with(|r| *r.borrow_mut() = before);
        r
    }
}

/// Opens TCP connections as [`Socket`]s (ureq's own TCP connector keeps its socket to itself), through
/// the agent's SOCKS5 proxy when it has one, except to a local destination ([`skips_proxy`]); a CONNECT
/// proxy's connection, made before, goes on as it is.
#[derive(Debug)]
struct Sockets;

impl<In: ureq::unversioned::transport::Transport> Connector<In> for Sockets {
    type Out = Either<In, Socket>;

    fn connect(&self, details: &ConnectionDetails, chained: Option<In>) -> Result<Option<Self::Out>, ureq::Error> {
        if let Some(c) = chained {
            return Ok(Some(Either::A(c)));
        }
        let timeout = details.timeout.not_zero().map(|t| *t);
        let socks = details.config.proxy().filter(|p| matches!(p.protocol(), ProxyProtocol::Socks5 | ProxyProtocol::Socks5h) && !p.is_no_proxy(details.uri));
        // The handshake's reads and writes wait no longer than connecting does.
        let host = details.uri.host().unwrap_or_default();
        let (stream, waits) = match socks {
            Some(proxy) if !skips_proxy(host.to_string()) => {
                let reached = details.resolver.resolve(proxy.uri(), details.config, details.timeout).and_then(|addrs| tcp(&addrs, timeout));
                let mut stream = reached.map_err(|e| socks::failed(FailureKind::ProxyUnreachable, format!("Could not reach the SOCKS5 proxy: {}", failure(e))))?;
                stream.set_read_timeout(timeout)?;
                stream.set_write_timeout(timeout)?;
                let decoded = |part: &str| percent_encoding::percent_decode_str(part).collect::<Vec<u8>>();
                let login = proxy.username().map(|user| (decoded(user), decoded(proxy.password().unwrap_or_default())));
                let port = details.uri.port_u16().unwrap_or(if details.needs_tls() { 443 } else { 80 });
                socks::connect(&mut stream, host, port, login.as_ref().map(|(u, p)| (u.as_slice(), p.as_slice()))).map_err(|e| {
                    if e.get_ref().is_some_and(|e| e.is::<socks::Failed>()) {
                        e
                    } else {
                        socks::failed(FailureKind::ProxyUnreachable, format!("SOCKS5 handshake failed: {e}"))
                    }
                })?;
                (stream, timeout)
            }
            // A local destination, whose lookup ureq left to the proxy.
            Some(_) => {
                let addrs = details.resolver.resolve(details.uri, details.config, details.timeout)?;
                found_at(host, &addrs);
                (tcp(&addrs, timeout)?, None)
            }
            None => {
                found_at(host, &details.addrs);
                (tcp(&details.addrs, timeout)?, None)
            }
        };
        stream.set_nodelay(details.config.no_delay())?;
        let buffers = LazyBuffers::new(details.config.input_buffer_size(), details.config.output_buffer_size());
        let (from, to) = (stream.local_addr()?.ip(), stream.peer_addr()?);
        Ok(Some(Either::B(Socket { stream, buffers, from, to, call: Weak::new(), request: Arc::default(), read_timeout: waits, write_timeout: waits })))
    }
}

/// A TCP connection to the first of `addrs` that takes one within `timeout`.
fn tcp(addrs: &[std::net::SocketAddr], timeout: Option<Duration>) -> Result<TcpStream, ureq::Error> {
    let mut failed = None;
    for addr in addrs {
        let connected = match timeout {
            Some(t) => TcpStream::connect_timeout(addr, t),
            None => TcpStream::connect(addr),
        };
        match connected {
            Ok(stream) => return Ok(stream),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => failed = Some(ureq::Error::Timeout(ureq::Timeout::Connect)),
            Err(e) => failed = Some(e.into()),
        }
    }
    Err(failed.unwrap_or(ureq::Error::ConnectionFailed))
}

/// A TCP connection that gives the [`Call`] using it a handle to shut it down.
#[derive(Debug)]
struct Socket {
    stream: TcpStream,
    buffers: LazyBuffers,
    /// This computer's address it was made from.
    from: IpAddr,
    /// Where it goes: the server, or its proxy.
    to: SocketAddr,
    /// The call last given the handle.
    call: Weak<Call>,
    /// The engine request using it now; a request's cancel shuts it only while this is that request.
    request: Arc<Mutex<Weak<Request>>>,
    /// The socket's timeouts as last set, so they are set only when they change.
    read_timeout: Option<Duration>,
    write_timeout: Option<Duration>,
}

/// Sets `timeout` through `set` unless `now` already is it. A core request that sets none waits its
/// [`Call::stall`] at most; an engine request has its own stall watch.
fn set_timeout(now: &mut Option<Duration>, timeout: NextTimeout, set: impl FnOnce(Option<Duration>) -> io::Result<()>) -> io::Result<()> {
    let wanted = timeout.not_zero().map(|t| *t).or_else(|| CALL.with(|c| c.borrow().as_ref().map(|c| c.stall)));
    if *now != wanted {
        set(wanted)?;
        *now = wanted;
    }
    Ok(())
}

impl Socket {
    /// Gives this thread's call (if any) the handle, once; Err when that call was given up meanwhile.
    fn in_call(&mut self) -> io::Result<()> {
        CALL.with(|c| {
            let Some(call) = c.borrow().clone() else { return Ok(()) };
            if self.call.as_ptr() != Arc::as_ptr(&call) {
                call.uses(&self.stream)?;
                self.call = Arc::downgrade(&call);
            }
            Ok(())
        })
    }

    /// Lets this thread's engine request (if any) shut the socket when it is cancelled.
    fn in_request(&mut self) -> io::Result<()> {
        let now = REQUEST.with(|r| r.borrow().as_ref().map_or_else(Weak::new, Arc::downgrade));
        let mut using = lock(&self.request);
        if using.ptr_eq(&now) {
            return Ok(());
        }
        *using = now.clone();
        drop(using);
        let Some(request) = now.upgrade() else { return Ok(()) };
        let (stream, using) = (self.stream.try_clone()?, self.request.clone());
        request.cancel.on_cancel(move || {
            if lock(&using).ptr_eq(&now) {
                let _ = stream.shutdown(Shutdown::Both);
            }
        });
        Ok(())
    }

    fn in_use(&mut self) -> io::Result<()> {
        self.in_call()?;
        self.in_request()
    }
}

/// The address this computer reaches `to` from now, as its routes say; None without a route. Connecting
/// a UDP socket only looks the route up: nothing is sent.
fn reached_from(to: SocketAddr) -> Option<IpAddr> {
    let any: SocketAddr = if to.is_ipv4() { (Ipv4Addr::UNSPECIFIED, 0).into() } else { (Ipv6Addr::UNSPECIFIED, 0).into() };
    let probe = UdpSocket::bind(any).ok()?;
    probe.connect(to).ok()?;
    Some(probe.local_addr().ok()?.ip())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn timed_out(e: io::Error, timeout: NextTimeout) -> ureq::Error {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => ureq::Error::Timeout(timeout.reason),
        _ => e.into(),
    }
}

impl ureq::unversioned::transport::Transport for Socket {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.in_use()?;
        set_timeout(&mut self.write_timeout, timeout, |t| self.stream.set_write_timeout(t))?;
        self.stream.write_all(&self.buffers.output()[..amount]).map_err(|e| timed_out(e, timeout))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.in_use()?;
        set_timeout(&mut self.read_timeout, timeout, |t| self.stream.set_read_timeout(t))?;
        let read = self.stream.read(self.buffers.input_append_buf()).map_err(|e| timed_out(e, timeout))?;
        self.buffers.input_appended(read);
        Ok(read > 0)
    }

    /// A connection at rest has nothing to read: anything there, or its end, means it is done. One made
    /// on another network is done too (its address is no longer the one `to` is reached from): a request
    /// on it would go over that network still, or wait out its timeout on one that is gone. Asked when
    /// the pool takes it back and before it is reused, so nothing watches the network meanwhile.
    fn is_open(&mut self) -> bool {
        if reached_from(self.to) != Some(self.from) || self.stream.set_nonblocking(true).is_err() {
            return false;
        }
        let at_rest = matches!(self.stream.read(&mut [0]), Err(e) if e.kind() == io::ErrorKind::WouldBlock);
        at_rest && self.stream.set_nonblocking(false).is_ok()
    }
}

impl Http {
    /// [`Http::open_now`] that `cancel` calls off, its body's reads too.
    fn open_under(&self, cancel: &Cancel, url: &str, from: u64, end: Option<u64>) -> Result<Body, OpenError> {
        let request = Arc::new(Request { cancel: cancel.clone() });
        let mut b = request.during(|| self.open_now(url, from, end))?;
        b.reader = Box::new(CancellableBody { inner: b.reader, request });
        Ok(b)
    }
}

/// A response body whose reads run under its request; once that is cancelled, its end is an error.
struct CancellableBody {
    inner: Box<dyn Read + Send>,
    request: Arc<Request>,
}

impl Read for CancellableBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (inner, request) = (&mut self.inner, &self.request);
        match request.during(|| inner.read(buf)) {
            // Not `Interrupted`: `read_to_end` and `io::copy` would read again without end.
            Ok(0) | Err(_) if request.cancel.cancelled() => Err(io::Error::new(io::ErrorKind::ConnectionAborted, "cancelled")),
            read => read,
        }
    }
}

impl ByteSource for Http {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
        self.open_now(url, from, None)
    }

    fn open_cancellable(&self, url: &str, _key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        self.open_under(cancel, url, from, None)
    }

    fn open_part(&self, url: &str, _key: Option<&str>, from: u64, end: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        self.open_under(cancel, url, from, Some(end))
    }

    fn network_gone(&self, url: &str) -> bool {
        !near(url) && (network() == nori_core::transport::Network::Offline || !has_route())
    }

    /// Radio stream with ICY metadata requested; also returns `icy-metaint` (audio bytes between metadata blocks).
    fn open_live(&self, url: &str, cancel: &Cancel) -> Result<(Body, Option<usize>), String> {
        let request = Arc::new(Request { cancel: cancel.clone() });
        let r = request.during(|| self.get_of(url, &[("Icy-MetaData", "1")])).map_err(|e| e.to_string())?;
        let status = r.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status}"));
        }
        let every = r.headers().get("icy-metaint").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
        let reader = Box::new(CancellableBody { inner: Box::new(r.into_body().into_reader()), request });
        Ok((Body { start: 0, len: None, reader }, every))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_success_status_can_carry_a_stream_error() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/rest/stream", server.local_addr().unwrap());
        let answer = std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            for line in BufReader::new(&socket).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            let body = br#"{"subsonic-response":{"status":"failed","error":{"code":70}}}"#;
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            socket.write_all(body).unwrap();
        });
        assert_eq!(Http::new().open(&url, 0).err(), Some(OpenError::stream_response()));
        answer.join().unwrap();
    }

    /// A server on this computer needs no network: a song of it that failed did not fail for want of one.
    #[test]
    fn a_server_on_this_computer_never_waits_for_a_network() {
        for url in ["http://127.0.0.1:4533/rest/stream?id=1", "http://localhost:4533/", "http://LOCALHOST/", "http://[::1]:4533/"] {
            assert!(near(url) && !Http::new().network_gone(url), "{url}");
        }
        for url in ["http://music.example/", "", "nori:song"] {
            assert!(!near(url), "{url}: not told without looking its name up");
        }
    }

    /// A home server known by its name: where the name led is kept from the connection it refused, and only
    /// while there is a way there.
    #[test]
    fn a_home_server_by_name_never_waits_for_another_network() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(Http::new().open(&format!("http://localhost:{port}/rest/stream"), 0).is_err(), "nothing listens");
        assert!(lock(&AT_HOME).contains_key("localhost"), "kept though the connection failed");

        let at = |ip: &str| [SocketAddr::new(ip.parse().unwrap(), 4533)];
        found_at("Music.home.example", &at("127.0.0.1"));
        assert!(near("http://music.HOME.example:4533/rest/stream?id=1") && !Http::new().network_gone("http://music.home.example/"));
        found_at("music.home.example", &at("192.0.2.7"));
        assert!(!near("http://music.home.example/"), "it moved out to the internet");
        found_at("cdn.example", &at("192.0.2.8"));
        assert!(!lock(&AT_HOME).contains_key("cdn.example"), "no other server is kept");
    }

    /// A server that answers a page's head and then stalls: the request fails on its stall wait, as
    /// Android's read timeout fails it, rather than hold the page forever. The head waits the agent's
    /// answer wait (30 s) and only the body's reads the stall, so a machine too slow to send the head
    /// within that fails the same way, a timeout that hangs up.
    #[test]
    fn a_stalled_answer_times_out() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/rest/getAlbum", server.local_addr().unwrap());
        let (hung_up, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            for line in BufReader::new(&socket).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            // The client may have given up on the head already.
            let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{{\"subsonic");
            // Holds the rest until the client hangs up.
            while socket.read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
            let _ = hung_up.send(());
        });
        let http = Http { stall: Duration::from_millis(200), ..Arc::into_inner(Http::new()).unwrap() };
        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || answered.send(nori_core::transport::block_on(http.get(url, 0))));
        let answer = answer.recv_timeout(nori_testdir::STUCK).expect("an answer");
        assert!(matches!(answer, Err(TransportError::Failed { kind: FailureKind::Timeout, .. })), "{answer:?}");
        heard.recv_timeout(nori_testdir::STUCK).expect("the client hung up");
    }

    /// A core request given up before it has a socket, then sent over a TLS connection at rest, ends. rustls
    /// drops the error the head's write gets, so the body's write meets it: one of a kind that is tried
    /// again would keep the thread at it for good.
    #[test]
    fn a_request_given_up_before_its_connection_ends() {
        use nori_testdir::STUCK;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        use std::sync::mpsc::channel;

        let cert = CertificateDer::from(include_bytes!("../tests/data/proxy-cert.der").to_vec());
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(include_bytes!("../tests/data/proxy-key.der").to_vec()));
        let builder = rustls::ServerConfig::builder_with_provider(Arc::new(super::crypto()));
        let config = Arc::new(builder.with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![cert], key).unwrap());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/search", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            // The one connection taken: the second request goes over it or fails to connect.
            let (c, _) = listener.accept().unwrap();
            drop(listener);
            let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), c);
            let (mut asked, mut b) = (Vec::new(), [0; 1024]);
            while !asked.ends_with(b"\r\n\r\n{}") {
                let n = tls.read(&mut b).unwrap();
                asked.extend_from_slice(&b[..n]);
            }
            tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap();
            while tls.read(&mut b).is_ok_and(|n| n > 0) {}
        });

        let accepting = TlsConfig::builder().disable_verification(true).build();
        let http = Http::with_config(Agent::config_builder().tls_config(accepting));
        let post = move || response(http.agents_for(&url).send(Ask { method: Method::POST, url: &url, headers: &[], body: Some((b"{}", None)), same_origin_only: false, timeout_ms: 0 }), None, None);
        nori_core::transport::block_on(Call::run(STUCK, post.clone())).expect("an answer, its connection now at rest");

        let (given_up, go) = channel();
        let (ended, end) = channel();
        let call = Call::run(STUCK, move || {
            let _ = go.recv();
            let _ = ended.send(post().map(|r| r.status));
            Err(TransportError::Failed { kind: FailureKind::Other, detail: None })
        });
        drop(call);
        given_up.send(()).unwrap();
        let end = end.recv_timeout(STUCK).expect("the request ends");
        assert!(matches!(end, Err(TransportError::Failed { kind: FailureKind::Interrupted, .. })), "{end:?}");
    }

    /// A body called off ends whoever reads it whole: `read_to_end` takes an interrupted read for one to
    /// try again, without end.
    #[test]
    fn a_body_called_off_ends_a_read_to_its_end() {
        use nori_engine::{Loader, Waits};
        use nori_testdir::STUCK;
        use std::sync::mpsc::{channel, Sender};

        /// Reads each body whole as it opens, as a song's playlist is read: says when it begins and how it ends.
        struct Whole(Arc<Http>, Mutex<Sender<Result<usize, io::ErrorKind>>>);

        impl ByteSource for Whole {
            fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
                self.0.open(url, from)
            }

            fn open_cancellable(&self, url: &str, key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
                let mut body = self.0.open_cancellable(url, key, from, cancel)?;
                let first = body.reader.read_exact(&mut [0; 5]).map(|()| 5);
                let say = |read: io::Result<usize>| {
                    let _ = lock(&self.1).send(read.map_err(|e| e.kind()));
                };
                say(first);
                say(body.reader.read_to_end(&mut Vec::new()));
                Err(OpenError::PastEnd { len: None })
            }
        }

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/song", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            head(&mut c);
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\nmusic");
            while c.read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
        });
        let (say, said) = channel();
        let source: Arc<dyn ByteSource> = Arc::new(Whole(Http::new(), Mutex::new(say)));
        let mut waits = Waits::default();
        waits.stall_ms = 10 * STUCK.as_millis() as u64;
        let loader = Loader::start_within(&Arc::default(), source, url, [1_000, 4_000, 0, 0, 1 << 30], Some(60_000), None, None, None, waits, nori_player::pipeline::Patience::Full, false);
        assert_eq!(said.recv_timeout(STUCK), Ok(Ok(5)));
        drop(loader);
        assert_eq!(said.recv_timeout(STUCK), Ok(Err(io::ErrorKind::ConnectionAborted)));
    }

    /// A song let go while its request waits on a server that sends nothing more: letting go hangs up
    /// at once, before the answer's head (`answers` false) and in the body's read. The agent waits for
    /// an answer without end, and the loader's stall is longer than the test waits, so only letting go
    /// can end the request.
    #[test]
    fn letting_a_song_go_ends_its_blocked_request_at_once() {
        use nori_engine::{Loader, Waits};
        use nori_testdir::STUCK;
        use std::sync::mpsc::{channel, Sender};

        /// Answers with a head (when `answers`) and no body bytes, says so, then holds until the client
        /// hangs up and says that.
        fn server(answers: bool, holding: Sender<()>, hung_up: Sender<()>) -> u16 {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                let (mut c, _) = listener.accept().unwrap();
                head(&mut c);
                if answers {
                    let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n");
                }
                let _ = holding.send(());
                while c.read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
                let _ = hung_up.send(());
            });
            port
        }

        /// [`Http`] saying when the loader begins reading a body it opened.
        struct Reading(Arc<Http>, Mutex<Sender<()>>);

        struct Said(Box<dyn Read + Send>, Option<Sender<()>>);

        impl Read for Said {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if let Some(to) = self.1.take() {
                    let _ = to.send(());
                }
                self.0.read(buf)
            }
        }

        impl ByteSource for Reading {
            fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
                self.0.open(url, from)
            }

            fn open_cancellable(&self, url: &str, key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
                let mut body = self.0.open_cancellable(url, key, from, cancel)?;
                body.reader = Box::new(Said(body.reader, Some(lock(&self.1).clone())));
                Ok(body)
            }
        }

        let config = Agent::config_builder().http_status_as_error(false).timeout_recv_response(None).build();
        let agent = Agent::with_parts(config, ().chain(Sockets), DefaultResolver::default());
        let http = Http::over(Doors { agents: Agents { plain: agent, server: None, proxy_error: None }, members: Arc::default() });
        /// The loader's window (min ms, max ms, .., .., byte cap): it reads ahead as soon as the body opens.
        const AHEAD: [i64; 5] = [1_000, 4_000, 0, 0, 1 << 30];
        for answers in [false, true] {
            let (holding_to, holding) = channel();
            let (hung_up_to, hung_up) = channel();
            let (reading_to, reading) = channel();
            let url = format!("http://127.0.0.1:{}/song", server(answers, holding_to, hung_up_to));
            let mut waits = Waits::default();
            waits.stall_ms = 10 * STUCK.as_millis() as u64;
            let source: Arc<dyn ByteSource> = Arc::new(Reading(http.clone(), Mutex::new(reading_to)));
            let loader = Loader::start_within(&Arc::default(), source, url, AHEAD, Some(60_000), None, None, None, waits, nori_player::pipeline::Patience::Full, false);
            assert_eq!(holding.recv_timeout(STUCK), Ok(()), "the server has the request");
            if answers {
                assert_eq!(reading.recv_timeout(STUCK), Ok(()), "the body's read begins");
            }
            drop(loader);
            assert_eq!(hung_up.recv_timeout(STUCK), Ok(()), "answers: {answers}");
        }
    }

    /// Only a Wi-Fi only profile's own server is refused, and only while the network is metered.
    #[test]
    fn a_wifi_only_server_is_refused_on_a_metered_network() {
        use nori_core::transport::Network::{Metered, Offline, Unmetered};
        assert!(matches!(allowed_on(Metered, true), Err(TransportError::Failed { kind: FailureKind::Metered, .. })));
        for (network, only) in [(Metered, false), (Unmetered, true), (Offline, true)] {
            assert!(allowed_on(network, only).is_ok(), "{network:?} {only}");
        }
        let profile = SavedServer { url: "https://music.example".into(), wifi_only: true, ..SavedServer::default() };
        let hosts = server_hosts(&profile);
        assert!(hosts.policy("https://music.example/rest/ping").unmetered_only);
        assert!(!hosts.policy("https://covers.example/a.jpg").unmetered_only, "a third party's request goes out");
    }

    /// A connection at rest whose own address is no longer the one the server is reached from (the
    /// computer moved to another network) is not reused; one from the address in use is.
    #[test]
    fn a_connection_from_another_network_is_not_reused() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let _accepted = server.accept().unwrap();
        let to = stream.peer_addr().unwrap();
        let socket = |from: IpAddr| Socket {
            stream: stream.try_clone().unwrap(),
            buffers: LazyBuffers::new(64, 64),
            from,
            to,
            call: Weak::new(),
            request: Arc::default(),
            read_timeout: None,
            write_timeout: None,
        };
        use ureq::unversioned::transport::Transport;
        assert!(socket(stream.local_addr().unwrap().ip()).is_open());
        // TEST-NET-1: an address this computer does not have.
        assert!(!socket(Ipv4Addr::new(192, 0, 2, 1).into()).is_open());
    }

    #[test]
    fn parses_content_range() {
        assert_eq!(content_range("bytes 100-199/1000"), Some((100, Some(1000))));
        assert_eq!(content_range("bytes 5-9/*"), Some((5, None)));
        assert_eq!(content_range("items 1-2/3"), None);
    }

    #[test]
    fn failures_are_told_apart() {
        use std::io::{Error, ErrorKind};
        let lookup = "failed to lookup address information: nodename nor servname provided, or not known";
        let cases = [
            (Error::other(lookup), FailureKind::UnknownHost),
            (Error::new(ErrorKind::ConnectionRefused, "refused"), FailureKind::Connect),
            (Error::new(ErrorKind::PermissionDenied, "denied"), FailureKind::Io),
            (socks::failed(FailureKind::ProxyLogin, "the proxy refused the login"), FailureKind::ProxyLogin),
        ];
        for (io, want) in cases {
            let TransportError::Failed { kind, .. } = failure(ureq::Error::Io(io));
            assert_eq!(kind, want);
        }
        let error = failure(ureq::Error::ConnectProxyFailed("proxy server responded 407/407".into()));
        assert!(matches!(error, TransportError::Failed { kind: FailureKind::ProxyLogin, .. }));
        assert_eq!(error.to_string(), "Proxy returned HTTP 407 (proxy authentication required)");
        let tls = ureq::Error::Io(Error::new(ErrorKind::InvalidData, rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer)));
        let error = failure(tls);
        assert!(matches!(error, TransportError::Failed { kind: FailureKind::Tls, .. }));
        assert!(error.to_string().starts_with("TLS certificate verification failed"));
    }

    #[test]
    fn a_missing_saved_identity_fails_before_a_request() {
        let dir = nori_testdir::TempDir::new("http-identity");
        let profile = SavedServer { url: "https://localhost".into(), client_cert: "missing.p12".into(), ..Default::default() };
        let http = Http::for_profile(&profile, dir.path());
        let error = http.get_of("https://localhost", &[]).err().unwrap();
        assert!(matches!(error, TransportError::Failed { kind: FailureKind::Tls, .. }));
        assert!(error.to_string().contains("saved client certificate"));
    }

    /// A part asks a range with its end, and its body says where it starts in the whole and how long the
    /// whole is.
    #[test]
    fn a_part_asks_a_range_with_an_end() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/audio", server.local_addr().unwrap());
        let answering = std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            let mut range = String::new();
            for line in BufReader::new(socket.try_clone().unwrap()).lines().map(Result::unwrap).take_while(|l| !l.is_empty()) {
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("range: ") {
                    range = v.to_string();
                }
            }
            socket.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 1000-1009/5000\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789").unwrap();
            range
        });
        let mut body = Http::new().open_part(&url, None, 1000, 1010, &Cancel::new()).unwrap();
        let mut got = String::new();
        body.reader.read_to_string(&mut got).unwrap();
        assert_eq!((body.start, body.len, got.as_str()), (1000, Some(5000), "0123456789"));
        assert_eq!(answering.join().unwrap(), "bytes=1000-1009");
    }

    /// A server that ignores a piece's range sends the whole song: only the piece asked for is read, and
    /// the connection is let go. A body with no end asked for stops at [`MAX_ANSWER`].
    #[test]
    fn an_answer_is_read_no_further_than_asked() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/rest/stream", server.local_addr().unwrap());
        let sent = std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            for line in BufReader::new(socket.try_clone().unwrap()).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", 300u64 << 20).unwrap();
            let chunk = [7u8; 1 << 16];
            let mut sent = 0u64;
            while sent < 300 << 20 && socket.write_all(&chunk).is_ok() {
                sent += chunk.len() as u64;
            }
            sent
        });
        let asked = Exchange { url, most: Some(1000), ..Default::default() };
        let got = nori_core::transport::block_on(Http::new().send(asked)).unwrap();
        assert_eq!((got.status, got.body.len()), (200, 1000));
        assert!(got.headers.iter().any(|h| h.name.eq_ignore_ascii_case("content-length") && h.value == (300u64 << 20).to_string()), "{:?}", got.headers);
        assert!(sent.join().unwrap() < 64 << 20, "the rest was not read");
    }

    /// A song that comes whole is written to a file as it comes, and that file is gone with its reader.
    #[test]
    fn a_whole_song_comes_in_a_file() {
        use nori_core::whole::Whole;
        let dir = nori_testdir::TempDir::new("http-whole");
        let song: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/rest/stream", server.local_addr().unwrap());
        let sent = song.clone();
        let answering = std::thread::spawn(move || {
            for (status, body) in [("200 OK", &sent[..]), ("404 Not Found", b"none"), ("200 OK", &sent[..10])] {
                let (mut socket, _) = server.accept().unwrap();
                head(&mut socket);
                // The last one ends before the length it said.
                let length = if body.len() == 10 { 20 } else { body.len() };
                write!(socket, "HTTP/1.1 {status}\r\nContent-Type: audio/flac\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n").unwrap();
                socket.write_all(body).unwrap();
            }
        });
        let http = Http::new();
        let fetch = || nori_core::transport::block_on(Whole::fetch(&*http, url.clone(), dir.path()));
        let left = || std::fs::read_dir(dir.path()).unwrap().count();
        let mut whole = fetch().unwrap().unwrap();
        assert_eq!((whole.len, whole.content_type.as_deref()), (song.len() as u64, Some("audio/flac")));
        assert_eq!(whole.read(2_000_000, 2_000_099).unwrap(), song[2_000_000..2_000_100]);
        assert_eq!(whole.read(2_999_990, 9_000_000).unwrap(), song[2_999_990..], "to its end");
        assert_eq!(left(), 0, "no name left");
        assert_eq!(fetch().unwrap().err(), Some(404));
        assert!(fetch().is_err(), "cut short");
        assert_eq!(left(), 0);
        answering.join().unwrap();
    }

    const PROXY_CERT: &[u8] = include_bytes!("../tests/data/proxy-cert.der");
    const PROXY_KEY: &[u8] = include_bytes!("../tests/data/proxy-key.der");

    /// What `r` sends up to the end of a request's or response's head.
    fn head(r: &mut impl Read) -> String {
        let mut got = Vec::new();
        let mut b = [0];
        while !got.ends_with(b"\r\n\r\n") && r.read(&mut b).unwrap() == 1 {
            got.push(b[0]);
        }
        String::from_utf8(got).unwrap()
    }

    /// Answers a request with its own request line.
    fn answer(s: &mut (impl Read + Write)) {
        let asked = head(s).lines().next().unwrap_or_default().to_string();
        write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{asked}", asked.len()).unwrap();
        s.flush().unwrap();
    }

    /// An HTTPS proxy at 127.0.0.1 that is also every server it tunnels to (TLS again for port 443);
    /// its port and the CONNECT lines it heard.
    fn https_proxy() -> (u16, Arc<Mutex<Vec<String>>>) {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(crypto()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(PROXY_CERT.to_vec())], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(PROXY_KEY.to_vec())))
            .unwrap();
        let config = Arc::new(config);
        let heard = Arc::new(Mutex::new(Vec::new()));
        let told = heard.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(config.clone()).unwrap(), socket.unwrap());
                let connect = head(&mut tls).lines().next().unwrap_or_default().to_string();
                let secure = connect.contains(":443 ");
                told.lock().unwrap().push(connect);
                tls.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").unwrap();
                tls.flush().unwrap();
                if secure {
                    answer(&mut rustls::StreamOwned::new(rustls::ServerConnection::new(config.clone()).unwrap(), tls));
                } else {
                    answer(&mut tls);
                }
            }
        });
        (port, heard)
    }

    /// An `https://` proxy: TLS to it, CONNECT, then the request (in TLS again for an HTTPS server).
    #[test]
    fn requests_go_through_an_https_proxy() {
        use ureq::tls::{Certificate, RootCerts, TlsConfig};
        let (port, heard) = https_proxy();
        let roots = RootCerts::Specific(Arc::new(vec![Certificate::from_der(PROXY_CERT)]));
        let config = Agent::config_builder().proxy(Some(ureq::Proxy::new(&format!("https://127.0.0.1:{port}")).unwrap())).tls_config(TlsConfig::builder().root_certs(roots).build());
        let http = Http::with_config(config);
        for (url, connect) in [("http://music.example/rest/ping", "CONNECT music.example:80 HTTP/1.1"), ("https://127.0.0.1/rest/ping", "CONNECT 127.0.0.1:443 HTTP/1.1")] {
            let mut got = String::new();
            http.open(url, 0).unwrap().reader.read_to_string(&mut got).unwrap();
            assert_eq!(got, "GET /rest/ping HTTP/1.1", "{url}");
            assert_eq!(heard.lock().unwrap().pop().as_deref(), Some(connect));
        }
    }

    #[test]
    fn parses_unsatisfied_range() {
        assert_eq!(unsatisfied_range("bytes */6406842"), Some(6_406_842));
        assert_eq!(unsatisfied_range("bytes */*"), None);
        assert_eq!(unsatisfied_range("bytes 0-9/10"), None);
    }
}
