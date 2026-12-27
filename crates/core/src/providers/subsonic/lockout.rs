//! Navidrome's lock on an account: after [`LIMIT`] wrong logins from one address it refuses every one, the
//! right password too and with the same answer, until [`WINDOW`] has passed since the first
//! (`auth_limiter.go`). Another device that kept an old password is enough, so a refusal says nothing by
//! itself. Its own API counts apart and tells ([`meant`]). Where that can't be asked, signing in goes by the
//! logins nori saw refused ([`left`]).

use nori_time::{Duration, Instant};
use parking_lot::Mutex;

use crate::api::Server;
use crate::transport::{Exchange, Transport};

const LIMIT: u32 = 5;
const WINDOW: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 20_000 });
/// The server counts its window by its own clock.
const MARGIN: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 500 });
/// The longest a lock is waited for. Its end isn't known, only that it comes within this.
pub(super) const LOCK: Duration = WINDOW.saturating_add(MARGIN);
/// How often a locked server is asked whether it takes the login again: a try it refuses for the lock doesn't
/// count as a wrong one.
pub(super) const LOCK_ASKED: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 1_000 });

/// What a server makes of a login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Login {
    Taken,
    /// It is wrong: the user has to sign in again.
    Refused,
    /// It is right, and refused only while the account is locked: taken again within seconds.
    Locked,
}

/// What a client last learned of its login.
pub(crate) struct Known {
    pub said: Login,
    pub at: Instant,
    /// The login it is about ([`Server::login`]).
    pub login: String,
    /// False for a lock that may hide a wrong password: it isn't asked about until it is over, as each try would
    /// count.
    pub sure: bool,
    /// When a lock was last found ended.
    pub unlocked: Option<Instant>,
}

/// Why Navidrome refused a login, by its own API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Meant {
    /// The password is right: the account is locked.
    Right,
    Wrong,
    /// Asked too often from this address, which it limits too: it says once that passes.
    Busy,
    /// Not the account's password, but legacy sign-in takes an API key in its place, which only `/rest` knows.
    PerhapsKey,
}

/// Why the Navidrome `server` refused its login: signs in to its own API with the user and password. None when
/// that says nothing (a proxy that lets only `/rest` by).
pub(super) async fn meant(transport: &dyn Transport, server: &Server, (user, password): &(String, String)) -> Option<Meant> {
    let json = serde_json::json!({ "username": user, "password": password }).to_string();
    let r = transport.send(Exchange { url: format!("{}/auth/login", server.base), json: Some(json), ..Default::default() }).await.ok()?;
    let body = serde_json::from_slice::<serde_json::Value>(&r.body).ok();
    let has = |name: &str| body.as_ref().is_some_and(|b| b[name].is_string());
    match r.status {
        200..=299 if has("token") => Some(Meant::Right),
        429 => Some(Meant::Busy),
        401 if has("error") => Some(if server.login().contains("&p=") { Meant::PerhapsKey } else { Meant::Wrong }),
        _ => None,
    }
}

struct Seen {
    base: String,
    /// Who signs in, as Navidrome tells accounts apart ([`account`]).
    account: String,
    /// The login refused last.
    login: String,
    since: Instant,
    count: u32,
}

static REFUSED: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

/// A user in any case, whatever the password; an API key by itself, as each is locked alone.
fn account(server: &Server) -> String {
    server.login().split('&').next().unwrap_or_default().to_lowercase()
}

/// `server` refused its login once more.
pub(super) fn refused(server: &Server) {
    note(server, 1);
}

/// `server` came to refuse its login: the requests under way with this one are refused alike, and not all
/// are seen (covers).
pub(super) fn refused_all(server: &Server) {
    note(server, LIMIT);
}

fn note(server: &Server, times: u32) {
    let (now, account) = (Instant::now(), account(server));
    let mut all = REFUSED.lock();
    all.retain(|r| now.duration_since(r.since) < WINDOW);
    match all.iter_mut().find(|r| r.base == server.base && r.account == account) {
        Some(r) => {
            r.count += times;
            r.login = server.login().to_string();
        }
        None => all.push(Seen { base: server.base.clone(), account, login: server.login().to_string(), since: now, count: times }),
    }
}

/// How long until `server` looks at its login again, if others for the same account locked it. None for the
/// login it refused already: that one is wrong.
pub(super) fn left(server: &Server) -> Option<Duration> {
    let (now, account) = (Instant::now(), account(server));
    let all = REFUSED.lock();
    let r = all.iter().find(|r| r.base == server.base && r.account == account)?;
    let left = WINDOW.checked_sub(now.duration_since(r.since))?;
    (r.count >= LIMIT && r.login != server.login()).then_some(left + MARGIN)
}
