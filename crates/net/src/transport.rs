//! The platform's HTTP transport ([`Transport`]), its failure kinds, and the network policy the platform
//! builds its HTTP client from.

use std::fmt;
use std::sync::Arc;

/// Sent with every request, as public APIs like LRCLIB ask.
pub const USER_AGENT: &str = "nori-music/0.1 (+https://github.com/norifm/nori)";

/// Why a request did not come back, as the platform classifies its exceptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum FailureKind {
    /// The server is set to Wi-Fi only and the network is metered.
    Metered,
    UnknownHost,
    Connect,
    NoRoute,
    /// Socket read timeout.
    Timeout,
    /// Any other interrupted exchange, including a whole-call timeout.
    Interrupted,
    /// Certificate refused or handshake failed.
    Tls,
    /// Cleartext HTTP refused by the platform.
    Cleartext,
    /// The profile's proxy cannot be reached, or does not answer as a SOCKS5 proxy.
    ProxyUnreachable,
    /// The profile's proxy refused its login, or asked for one it was not given.
    ProxyLogin,
    /// The profile's proxy could not connect to the server.
    ProxyNoRoute,
    /// Any other I/O failure, including an error status with an empty body.
    Io,
    /// Not an I/O failure (e.g. an unbuildable URL): never queued or retried at the other address.
    Other,
}

impl fmt::Display for FailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Metered => "This profile requires an unmetered connection",
            Self::UnknownHost => "Could not resolve the host name",
            Self::Connect => "Could not connect to the server",
            Self::NoRoute => "No route to the server",
            Self::Timeout => "The request timed out",
            Self::Interrupted => "The connection was interrupted",
            Self::Tls => "TLS handshake or certificate verification failed",
            Self::Cleartext => "Cleartext HTTP is blocked",
            Self::ProxyUnreachable => "Could not reach the proxy",
            Self::ProxyLogin => "Proxy authentication failed",
            Self::ProxyNoRoute => "The proxy could not connect to the server",
            Self::Io => "Network I/O failed",
            Self::Other => "Could not send the request",
        })
    }
}

fn transport_message(f: &mut fmt::Formatter<'_>, kind: FailureKind, detail: Option<&str>) -> fmt::Result {
    match detail.map(str::trim).filter(|s| !s.is_empty()) {
        Some(detail) => f.write_str(detail),
        None => fmt::Display::fmt(&kind, f),
    }
}

/// An HTTP status with diagnostic context.
pub struct HttpStatus(pub u16);

impl fmt::Display for HttpStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let status = self.0;
        let reason = match status {
            400 => "bad request",
            401 => "authentication required",
            403 => "access denied",
            404 => "not found",
            407 => "proxy authentication required",
            408 => "request timed out",
            429 => "rate limited",
            500 => "internal server error",
            502 => "bad gateway",
            503 => "service unavailable",
            504 => "gateway timed out",
            _ => return write!(f, "HTTP {status}"),
        };
        write!(f, "HTTP {status} ({reason})")
    }
}

/// One link of the platform's exception chain.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Failure {
    pub kind: FailureKind,
    pub detail: Option<String>,
}

/// Whether a playback failure means the server was unreachable (the offline bridge takes over).
/// `status`: the player saw an error status or a failed/timed-out connection; `causes`: the platform's
/// exception chain. Lookup, connect and timeout failures count, as does any I/O failure mentioning
/// "offline".
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn failure_networkish(status: bool, causes: Vec<Failure>) -> bool {
    status
        || causes.iter().any(|c| match c.kind {
            FailureKind::UnknownHost
            | FailureKind::Connect
            | FailureKind::NoRoute
            | FailureKind::Timeout
            | FailureKind::Interrupted
            | FailureKind::ProxyUnreachable
            | FailureKind::ProxyLogin
            | FailureKind::ProxyNoRoute => true,
            FailureKind::Other => false,
            _ => c.detail.as_deref().is_some_and(|d| d.to_lowercase().contains("offline")),
        })
}

/// Whether a plain GET outside the client (AutoEQ) failed: only an error status with an empty body.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn get_failed(status: u16, body_empty: bool) -> bool {
    body_empty && !(200..=299).contains(&status)
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct TransportResponse {
    pub status: u16,
    pub body: Vec<u8>,
    /// The answer's headers, names in lower case (a provider session's rotated cookies are its
    /// `set-cookie` ones).
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub headers: Vec<HttpHeader>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct HttpHeader {
    pub name: String,
    pub value: String,
}

/// How an [`Exchange`] is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum HttpMethod {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
}

impl HttpMethod {
    pub fn name(self) -> &'static str {
        match self {
            HttpMethod::Get => "GET",
            HttpMethod::Head => "HEAD",
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
            HttpMethod::Patch => "PATCH",
            HttpMethod::Delete => "DELETE",
        }
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error))]
pub enum TransportError {
    /// `detail` is the platform's own message.
    Failed { kind: FailureKind, detail: Option<String> },
}

impl Exchange {
    /// Its body and the content type it goes as, if it has one.
    pub fn payload(&self) -> Option<(&[u8], Option<&str>)> {
        match (&self.json, &self.form, &self.body) {
            (Some(json), _, _) => Some((json.as_bytes(), Some("application/json"))),
            (None, Some(form), _) => Some((form.as_bytes(), Some("application/x-www-form-urlencoded"))),
            (None, None, Some(body)) => Some((body, None)),
            (None, None, None) => None,
        }
    }

    /// How it is sent.
    pub fn method(&self) -> HttpMethod {
        self.method.unwrap_or(if self.payload().is_some() { HttpMethod::Post } else { HttpMethod::Get })
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let TransportError::Failed { kind, detail } = self;
        transport_message(f, *kind, detail.as_deref())
    }
}

impl std::error::Error for TransportError {}

#[cfg(feature = "ffi")]
impl From<uniffi::UnexpectedUniFFICallbackError> for TransportError {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        TransportError::Failed { kind: FailureKind::Other, detail: Some(e.reason) }
    }
}

/// A third-party request with its own method, headers and body. Error statuses are returned, not raised.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Exchange {
    pub url: String,
    pub headers: std::collections::HashMap<String, String>,
    /// Sent as `application/json` when set.
    pub json: Option<String>,
    /// Sent as `application/x-www-form-urlencoded` when set and `json` is not.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub form: Option<String>,
    /// Sent as it is, with the `Content-Type` its headers give, when set and neither `json` nor `form` is.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub body: Option<Vec<u8>>,
    /// None: POST with a body, GET without.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub method: Option<HttpMethod>,
    /// As in [`Transport::get`].
    pub timeout_ms: u32,
    /// Take this many bytes of the answer at most and leave the rest unread. A request for a part of a song sets
    /// it: a server that ignores `Range` sends the whole file. None: the whole answer, and one too long for
    /// the platform to hold fails the request.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub most: Option<u64>,
    /// Write a successful answer's body, however long, to this new file instead of handing it over; the
    /// answer comes back with an empty one. A browser has no files and fails the request.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub to_file: Option<String>,
    /// Never redirect this request to a different scheme, host or port, or retry it through
    /// a third-party relay. Transports that cannot inspect redirects must refuse them.
    #[cfg_attr(feature = "ffi", uniffi(default = false))]
    pub same_origin_only: bool,
}

/// The platform's HTTP client.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
#[async_trait::async_trait]
pub trait Transport: Send + Sync {
    /// The status and whole body. `timeout_ms` 0 uses the platform's default timeouts, otherwise it
    /// limits the whole call. Dropping the future cancels the request.
    async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError>;

    /// [`Transport::get`] with the headers and body of an [`Exchange`].
    async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError>;

    /// The server address changed (LAN / WAN switch); the platform rebuilds what it derived from it.
    fn address_changed(&self);

    /// The network requests go out on now.
    fn network(&self) -> Network;
}

/// What the network requests go out on costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Network {
    Unmetered,
    Metered,
    Offline,
}

pub use nori_tasks::block_on;

/// A failed client request. Display is for logs and is Kotlin's `toString` (uniffi gives no message).
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error), uniffi::export(Display))]
pub enum NetError {
    /// The request did not come back.
    Transport { kind: FailureKind, detail: Option<String> },
    /// An error status without a Subsonic body (e.g. a proxy's page); see [`NetError::outcome`].
    Http { status: u16 },
    /// A Subsonic error response.
    Api { code: i32, reason: String },
    /// The answer was not a valid Subsonic response.
    Parse { reason: String },
    Db { reason: String },
    LocalScan { reason: String },
    /// The account cannot change an existing playlist.
    PlaylistReadOnly,
    /// Another edit changed the order of the playlist since the page was read.
    PlaylistChanged,
    /// The device sharing a local library did not confirm an edit. It may have applied it.
    LibraryUnconfirmed,
}

/// What a failed request to the server means for a change sent with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// No answer came back (the network is down, or the request never left): kept, tried later.
    Offline,
    /// The server or a proxy rejected the request as it stands: sent again it is rejected again.
    Refused,
    /// Something answered without taking it (a server error, a proxy asking to sign in or to wait, a
    /// captive portal's page): kept, tried later.
    Later,
}

impl NetError {
    /// Signed out at a proxy, a timeout or too many requests passes; any other 4xx refuses the request
    /// itself (too long, not found).
    pub fn outcome(&self) -> Outcome {
        match self {
            // Not signed in or not allowed (or a generic error) says nothing about the change: it waits
            // until the user signs in again.
            NetError::Api { code: 0 | 40..=44 | 50, .. } => Outcome::Later,
            NetError::Transport { kind: FailureKind::Other, .. } | NetError::Api { .. } | NetError::PlaylistReadOnly | NetError::PlaylistChanged | NetError::LibraryUnconfirmed => Outcome::Refused,
            NetError::Transport { .. } => Outcome::Offline,
            NetError::Http { status } if (400..500).contains(status) && !matches!(status, 401 | 403 | 407 | 408 | 429) => Outcome::Refused,
            NetError::Http { .. } | NetError::Parse { .. } | NetError::Db { .. } | NetError::LocalScan { .. } => Outcome::Later,
        }
    }

    /// The server is not there to answer: out of reach, down behind its proxy (502, 503), too busy, or a
    /// captive portal's page in its place. What the device knows of its library stands in for it then.
    pub fn unserved(&self) -> bool {
        match self {
            NetError::Http { status } => *status >= 500 || matches!(status, 408 | 429),
            NetError::Parse { .. } => true,
            e => e.outcome() == Outcome::Offline,
        }
    }

    /// The request never left: the next try cannot be a repeat.
    pub fn nothing_sent(&self) -> bool {
        use FailureKind::*;
        matches!(self, NetError::Transport { kind: UnknownHost | Connect | NoRoute | Metered | Cleartext | Tls | ProxyUnreachable | ProxyLogin | ProxyNoRoute, .. })
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::Transport { kind, detail } => transport_message(f, *kind, detail.as_deref()),
            NetError::Http { status } => write!(f, "{}", HttpStatus(*status)),
            NetError::Api { reason, .. } => f.write_str(reason),
            NetError::PlaylistReadOnly => f.write_str("playlist write refused"),
            NetError::PlaylistChanged => f.write_str("playlist order changed"),
            NetError::LibraryUnconfirmed => f.write_str("paired library change not confirmed"),
            NetError::Parse { reason } => write!(f, "invalid server response: {reason}"),
            NetError::Db { reason } => write!(f, "database: {reason}"),
            NetError::LocalScan { reason } => write!(f, "local music scan: {reason}"),
        }
    }
}

impl std::error::Error for NetError {}

impl From<nori_model::CoreError> for NetError {
    fn from(e: nori_model::CoreError) -> Self {
        match e {
            nori_model::CoreError::Api { code, reason } => NetError::Api { code, reason },
            nori_model::CoreError::Parse { reason } => NetError::Parse { reason },
            nori_model::CoreError::Db { reason } => NetError::Db { reason },
            e @ nori_model::CoreError::Repairing => NetError::Db { reason: e.to_string() },
            e @ nori_model::CoreError::NoProvider { .. } => NetError::Api { code: 0, reason: e.to_string() },
            e @ nori_model::CoreError::Smart { .. } => NetError::Parse { reason: e.to_string() },
        }
    }
}

impl From<rusqlite::Error> for NetError {
    fn from(e: rusqlite::Error) -> Self {
        NetError::Db { reason: nori_model::sqlite_reason(&e) }
    }
}

impl From<TransportError> for NetError {
    fn from(e: TransportError) -> Self {
        let TransportError::Failed { kind, detail } = e;
        NetError::Transport { kind, detail }
    }
}

/// One GET through the platform. An error status still returns its body when it is a Subsonic answer nori
/// reads (octo-fiesta sends auth failures as 401 with a Subsonic error body); otherwise it is
/// [`NetError::Http`].
pub async fn get(transport: &dyn Transport, url: String, timeout_ms: u32) -> Result<Vec<u8>, NetError> {
    subsonic_answer(transport.get(url, timeout_ms).await?)
}

/// [`get`] with `form` POSTed rather than in the URL.
pub async fn post_form(transport: &dyn Transport, url: String, form: String, timeout_ms: u32) -> Result<Vec<u8>, NetError> {
    subsonic_answer(transport.send(Exchange { url, form: Some(form), timeout_ms, ..Default::default() }).await?)
}

fn subsonic_answer(r: TransportResponse) -> Result<Vec<u8>, NetError> {
    if !(200..300).contains(&r.status) && (r.body.is_empty() || !subsonic_body(&r.body)) {
        return Err(NetError::Http { status: r.status });
    }
    Ok(r.body)
}

/// Whether a body looks like a Subsonic answer nori reads: JSON naming `subsonic-response`. An XML one
/// keeps its status, which says more than a parse error.
fn subsonic_body(body: &[u8]) -> bool {
    let start = body.iter().position(|b| !b.is_ascii_whitespace()).map_or(&[][..], |i| &body[i..]);
    start.first() == Some(&b'{') && start.windows(b"subsonic-response".len()).take(512).any(|w| w == b"subsonic-response")
}

/// Settings the platform builds its HTTP client from.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct NetPolicy {
    pub user_agent: String,
    /// Short, so idle connections close while the radio is still up rather than minutes later with a
    /// lone FIN that wakes the modem again.
    pub pool_keep_alive_ms: u32,
    pub pool_max_idle: u32,
    /// Above OkHttp's default of 5, so covers do not queue behind long-held streams. HTTP/2 multiplexes
    /// them over one connection, so this costs no extra sockets.
    pub max_requests_per_host: u32,
    pub max_requests: u32,
    /// Streams use their own dispatcher so they cannot take the UI's slots. Must fit the most
    /// concurrent downloads the setting allows (10) plus the playing and prefetched songs.
    pub stream_max_requests_per_host: u32,
    pub stream_max_requests: u32,
    pub connect_timeout_ms: u32,
    pub read_timeout_ms: u32,
    /// Long: octo-fiesta sends a provider track's first byte only after downloading the whole file.
    pub stream_read_timeout_ms: u32,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn net_policy() -> NetPolicy {
    NetPolicy {
        user_agent: USER_AGENT.into(),
        pool_keep_alive_ms: 20_000,
        pool_max_idle: 4,
        max_requests_per_host: 24,
        max_requests: 48,
        stream_max_requests_per_host: 16,
        stream_max_requests: 24,
        connect_timeout_ms: 10_000,
        read_timeout_ms: 30_000,
        stream_read_timeout_ms: 240_000,
    }
}

/// A URL's host (lower case) and port (the scheme's default when absent).
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostPort {
    host: String,
    port: u16,
}

/// The host and port of a server address as typed (scheme optional, https by default). None when blank
/// or not http(s).
fn server_host(address: String) -> Option<HostPort> {
    if address.chars().all(char::is_whitespace) {
        return None;
    }
    let full = if address.contains("://") { address } else { format!("https://{address}") };
    parse_host(&full)
}

/// The music server's hosts and its Wi-Fi-only setting, for one server profile (none: no server).
#[derive(Debug, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct ServerHosts {
    hosts: Vec<HostPort>,
    wifi_only: bool,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl ServerHosts {
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new(address: Option<String>, alt_address: Option<String>, wifi_only: bool) -> Self {
        ServerHosts { hosts: [address, alt_address].into_iter().flatten().filter_map(server_host).collect(), wifi_only }
    }

    /// The policy for a request to `url`. Third parties (LRCLIB, AutoEQ) get neither the server's headers
    /// nor its Wi-Fi-only rule, nor its certificate exceptions.
    pub fn policy(&self, url: &str) -> RequestPolicy {
        let at = parse_host(url);
        let server = at.as_ref().is_some_and(|h| self.hosts.contains(h));
        let tls = at.is_some_and(|h| self.hosts.iter().any(|s| s.host.trim_end_matches('.') == h.host.trim_end_matches('.')));
        RequestPolicy { server, tls, unmetered_only: server && self.wifi_only }
    }
}

/// The servers of a group's members, in the group's order: a group has no server of its own, and each
/// request to a member's server goes out as that member's profile says (its headers, proxy and TLS).
#[derive(Debug, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct MemberHosts {
    members: Vec<MemberServer>,
}

/// A group member's server and the account its requests are signed for: two accounts at one address
/// are told apart by it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MemberServer {
    pub hosts: Arc<ServerHosts>,
    pub user: String,
    pub api_key: String,
}

impl MemberServer {
    /// Whether `query` (a URL's, after its `?`) is signed for this member's account: its `u`, or its
    /// `apiKey` for a profile signed in with a key, as nori's own Subsonic requests carry them.
    fn signs(&self, query: &str) -> bool {
        let (name, value) = if self.api_key.is_empty() { ("u", &self.user) } else { ("apiKey", &self.api_key) };
        let mut wanted = String::new();
        crate::api::encode(&mut wanted, value);
        query.split('&').any(|pair| pair.split_once('=') == Some((name, wanted.as_str())))
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl MemberHosts {
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn new(members: Vec<MemberServer>) -> Self {
        MemberHosts { members }
    }

    /// The place of the member whose server `url` is at: of several at one address, the one whose account
    /// the URL is signed for (a stream's, a cover's), else the first; None for any other host's.
    pub fn at(&self, url: &str) -> Option<u32> {
        let query = url.split_once('?').map_or("", |(_, q)| q.split('#').next().unwrap_or_default());
        let at: Vec<usize> = (0..self.members.len()).filter(|&i| self.members[i].hosts.policy(url).server).collect();
        at.iter().find(|&&i| self.members[i].signs(query)).or(at.first()).map(|&i| i as u32)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct RequestPolicy {
    /// Goes to the music server, so it carries the profile's headers (e.g. a reverse proxy's token).
    pub server: bool,
    /// Goes to a host name of the profile's addresses, on any port (a server redirecting to https on another
    /// port): its "accept any certificate" and its client certificate apply. Every other host is checked as
    /// usual and is never offered the client certificate.
    pub tls: bool,
    /// Must not use a metered network. The platform checks the network only for these.
    pub unmetered_only: bool,
}

/// The authority of an http(s) URL, parsed as the platform's URL parser does: surrounding ASCII
/// whitespace ignored, any number of slashes after the scheme, user info dropped, IPv6 in brackets.
fn parse_host(url: &str) -> Option<HostPort> {
    let url = url.trim_matches(|c| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' '));
    let colon = url.find(':')?;
    let scheme = &url[..colon];
    let default_port = if scheme.eq_ignore_ascii_case("https") {
        443
    } else if scheme.eq_ignore_ascii_case("http") {
        80
    } else {
        return None;
    };
    let rest = url[colon + 1..].trim_start_matches(['/', '\\']);
    let authority = &rest[..rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len())];
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        let close = v6.find(']')?;
        let after = &v6[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p),
            None if after.is_empty() => None,
            None => return None,
        };
        (&v6[..close], port)
    } else {
        match hostport.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hostport, None),
        }
    };
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control() || "#%/?@[\\]<>^|".contains(c)) {
        return None;
    }
    let port = match port {
        None => default_port,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n > 0 && p.bytes().all(|b| b.is_ascii_digit()) => n,
            _ => return None,
        },
    };
    Some(HostPort { host: host.to_lowercase(), port })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_keeps_status_and_fills_missing_detail() {
        assert_eq!(NetError::Http { status: 401 }.to_string(), "HTTP 401 (authentication required)");
        assert_eq!(NetError::Http { status: 599 }.to_string(), "HTTP 599");
        for detail in [None, Some(String::new()), Some("  ".into())] {
            let e = TransportError::Failed { kind: FailureKind::Timeout, detail };
            assert_eq!(e.to_string(), "The request timed out");
            assert_eq!(NetError::from(e).to_string(), "The request timed out");
        }
        let response = TransportResponse { status: 429, body: br#"{"error":"slow down"}"#.to_vec(), headers: vec![] };
        assert!(matches!(subsonic_answer(response), Err(NetError::Http { status: 429 })));
        // A Subsonic answer nori doesn't read (XML) keeps its status.
        let response = TransportResponse { status: 403, body: br#"<?xml version="1.0"?><subsonic-response status="failed"><error code="50"/></subsonic-response>"#.to_vec(), headers: vec![] };
        assert!(matches!(subsonic_answer(response), Err(NetError::Http { status: 403 })));
    }

    /// A profile's certificate exceptions reach its addresses' host names on any port, and no other host.
    #[test]
    fn certificate_exceptions_follow_the_host_name() {
        let s = ServerHosts::new(Some("http://music.lan:4533".into()), Some("https://Home.Example.org.".into()), false);
        for (url, tls) in [
            ("https://music.lan/rest/ping", true),
            ("https://MUSIC.lan:8443/rest/stream", true),
            ("http://music.lan:4533/", true),
            ("https://music.lan./", true),
            ("https://home.example.org/cover", true),
            ("https://home.example.org:9000/", true),
            ("https://covers.music.lan/", false),
            ("https://music.lan.evil.net/", false),
            ("https://lrclib.net/api/get", false),
            ("https://192.168.1.2/", false),
            ("not a url", false),
        ] {
            assert_eq!(s.policy(url).tls, tls, "{url}");
        }
        let ip = ServerHosts::new(Some("http://192.168.1.2:4533".into()), Some("[::1]:4533".into()), false);
        for (url, tls) in [("https://192.168.1.2/", true), ("https://192.168.1.20/", false), ("https://[::1]:8443/", true), ("https://[::2]/", false)] {
            assert_eq!(ip.policy(url).tls, tls, "{url}");
        }
        assert!(!ServerHosts::default().policy("https://music.lan/").tls, "no profile, no exceptions");
    }

    #[test]
    fn hosts() {
        let s = ServerHosts::new(Some("http://10.0.2.2:4533/".into()), Some("music.example.com".into()), true);
        let server = RequestPolicy { server: true, tls: true, unmetered_only: true };
        let other = RequestPolicy { server: false, tls: false, unmetered_only: false };
        assert_eq!(s.policy("http://10.0.2.2:4533/rest/stream?id=1"), server);
        assert_eq!(s.policy("https://MUSIC.example.com/rest/ping"), server, "the second address");
        assert_eq!(s.policy("https://lrclib.net/api/get"), other);
        assert_eq!(s.policy("http://10.0.2.2:8080/"), RequestPolicy { tls: true, ..other }, "another port is another service, on the server's name");
        assert_eq!(s.policy("https://music.example.com.evil.net/"), other);
        let s = ServerHosts::new(Some("http://10.0.2.2:4533".into()), None, false);
        assert_eq!(s.policy("http://10.0.2.2:4533/x"), RequestPolicy { server: true, tls: true, unmetered_only: false });
        assert_eq!(ServerHosts::new(Some(" ".into()), None, true).policy("https://music.example.com/"), other);

        // A group's members: a request is the member's whose server it is at, no member's elsewhere; of two
        // accounts at one address, the one the URL is signed for, else the first.
        let of = |url: &str, user: &str, api_key: &str| MemberServer { hosts: Arc::new(ServerHosts::new(Some(url.into()), None, false)), user: user.into(), api_key: api_key.into() };
        let members = MemberHosts::new(vec![of("http://a.example:4533", "ann", ""), of("https://b.example", "jo e", ""), of("https://b.example", "ann", ""), of("https://b.example", "ann", "k y")]);
        assert_eq!(members.at("http://a.example:4533/rest/stream?id=1"), Some(0));
        assert_eq!(members.at("https://b.example/rest/getCoverArt?u=ann&t=1&s=2&id=x"), Some(2), "the account it is signed for");
        assert_eq!(members.at("https://b.example/rest/stream?id=1&u=jo%20e&t=1"), Some(1));
        assert_eq!(members.at("https://b.example/rest/stream?apiKey=k%20y&id=1"), Some(3), "signed with a key");
        assert_eq!(members.at("https://b.example/rest/getCoverArt?id=x"), Some(1), "signed for none: the first");
        assert_eq!(members.at("https://b.example/rest/ping?u=annie&t=1"), Some(1), "another user is no member's");
        assert_eq!(members.at("https://lrclib.net/api/get"), None);
        assert_eq!(MemberHosts::default().at("http://a.example:4533/"), None);

        // Server host parses like urls.
        assert_eq!(server_host("HTTP://Music.Example.com".into()), Some(HostPort { host: "music.example.com".into(), port: 80 }));
        assert_eq!(server_host("https://u:p@h:8443/x".into()), Some(HostPort { host: "h".into(), port: 8443 }));
        assert_eq!(server_host("http://[::1]:4533".into()), Some(HostPort { host: "::1".into(), port: 4533 }));
        assert_eq!(server_host("music.example.com".into()), Some(HostPort { host: "music.example.com".into(), port: 443 }));
        assert_eq!(server_host("   ".into()), None);
        assert_eq!(server_host("ftp://h".into()), None);
        assert_eq!(server_host("h:0".into()), None);
        assert_eq!(server_host("h:99999".into()), None);
        assert_eq!(server_host("h b".into()), None);
    }

    #[test]
    fn failures() {
        let f = |kind, detail: Option<&str>| Failure { kind, detail: detail.map(str::to_string) };
        assert!(failure_networkish(true, vec![]));
        assert!(!failure_networkish(false, vec![]));
        for k in [FailureKind::UnknownHost, FailureKind::Connect, FailureKind::NoRoute, FailureKind::Timeout, FailureKind::Interrupted, FailureKind::ProxyUnreachable, FailureKind::ProxyLogin, FailureKind::ProxyNoRoute] {
            assert!(failure_networkish(false, vec![f(FailureKind::Io, None), f(k, None)]), "{k:?} anywhere in the chain");
        }
        assert!(failure_networkish(false, vec![f(FailureKind::Io, Some("Device is OFFLINE"))]));
        assert!(failure_networkish(false, vec![f(FailureKind::Tls, Some("offline"))]));
        assert!(!failure_networkish(false, vec![f(FailureKind::Other, Some("offline"))]));
        assert!(!failure_networkish(false, vec![f(FailureKind::Metered, Some("This server is set to Wi-Fi only"))]));
        assert!(!failure_networkish(false, vec![f(FailureKind::Io, Some("bad file"))]));
        assert!(!failure_networkish(false, vec![f(FailureKind::Tls, None), f(FailureKind::Cleartext, None)]));

        // Subsonic body detection.
        assert!(subsonic_body(br#"  {"subsonic-response":{"status":"failed"}}"#));
        assert!(!subsonic_body(br#"<?xml version="1.0"?><subsonic-response status="failed"/>"#));
        assert!(!subsonic_body(b"<html><body>error code: 522</body></html>"));
        assert!(!subsonic_body(b""));

        // Get fails only on empty error.
        assert!(!get_failed(200, true));
        assert!(!get_failed(401, false));
        assert!(get_failed(404, true));
        assert!(get_failed(301, true));
    }

    #[test]
    fn outcomes() {
        use Outcome::*;
        let http = |status| NetError::Http { status };
        let transport = |kind| NetError::Transport { kind, detail: None };
        let cases = [
            (transport(FailureKind::Connect), Offline),
            (transport(FailureKind::Timeout), Offline),
            (transport(FailureKind::Metered), Offline),
            (transport(FailureKind::Other), Refused),
            (NetError::Api { code: 70, reason: String::new() }, Refused),
            (NetError::Api { code: 10, reason: String::new() }, Refused),
            (NetError::Api { code: 0, reason: String::new() }, Later),
            (NetError::Api { code: 40, reason: String::new() }, Later),
            (NetError::Api { code: 41, reason: String::new() }, Later),
            (NetError::Api { code: 44, reason: String::new() }, Later),
            (NetError::Api { code: 50, reason: String::new() }, Later),
            (http(400), Refused),
            (http(404), Refused),
            (http(414), Refused),
            (http(401), Later),
            (http(403), Later),
            (http(407), Later),
            (http(408), Later),
            (http(429), Later),
            (http(500), Later),
            (http(503), Later),
            (http(302), Later),
            (NetError::Parse { reason: String::new() }, Later),
        ];
        for (e, outcome) in cases {
            assert_eq!(e.outcome(), outcome, "{e:?}");
        }
    }

}
