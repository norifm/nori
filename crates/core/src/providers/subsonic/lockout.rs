//! Navidrome's lock on an account: after [`LIMIT`] wrong logins it refuses every one, the right password
//! too and with the same answer, until [`WINDOW`] has passed since the first (`auth_limiter.go`). The
//! requests nori had under way when a password changed are enough, so signing in again right then would
//! say the new password is wrong. What servers refused is kept here, and signing in waits the lock out.

use nori_time::{Duration, Instant};
use parking_lot::Mutex;

use crate::api::Server;

const LIMIT: u32 = 5;
const WINDOW: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 20_000 });
/// The server counts its window by its own clock.
const MARGIN: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 500 });

struct Refused {
    base: String,
    /// Who signs in, as Navidrome tells accounts apart ([`account`]).
    account: String,
    /// The login refused last.
    login: String,
    since: Instant,
    count: u32,
}

static REFUSED: Mutex<Vec<Refused>> = Mutex::new(Vec::new());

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
        None => all.push(Refused { base: server.base.clone(), account, login: server.login().to_string(), since: now, count: times }),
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
