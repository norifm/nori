//! A profile's scrobbling accounts, speaking Last.fm's API (Last.fm, Libre.fm) or ListenBrainz's: adding one, and telling
//! the server and them what plays. A counted play waits in the profile's database until its account
//! takes it, so plays made offline can go on reconnect or a later song change.

use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{params, params_from_iter, ToSql};
use serde_json::{json, Value};

use crate::client::{Client, NetResult};
use crate::settings::{new_server_id, SavedScrobbler, ScrobblerKind};
use crate::transport::{Exchange, NetError};
use crate::{Core, Song};
use nori_net::api::{form, md5_hex};
use nori_queue::scrobble::ScrobbleSend;

const LASTFM: &str = "https://ws.audioscrobbler.com/2.0/";
const LIBREFM: &str = "https://libre.fm/2.0/";
/// Libre.fm's API key: it takes any of 32 characters and checks no signature.
const LIBREFM_KEY: &str = "6e6f72692d6d757369632d6c69627265";
const LISTENBRAINZ: &str = "https://api.listenbrainz.org";
/// Plays sent in one request: Last.fm takes at most 50.
const BATCH: usize = 50;
/// Age at which a play waiting for Last.fm is dropped: it refuses older ones.
const OLDEST_MS: i64 = 14 * 24 * 3_600_000;
/// Age at which one waiting for another service is, which takes plays of any age.
const OLDEST_ELSEWHERE_MS: i64 = 365 * 24 * 3_600_000;

/// What adding an account asks.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ScrobblerForm {
    pub kind: ScrobblerKind,
    /// The service's API address; empty for the kind's own.
    pub url: String,
    /// Last.fm's API key, or ListenBrainz's user token.
    pub key: String,
    /// Last.fm's shared secret.
    pub secret: String,
    /// Libre.fm's account and password, which sign in once and aren't kept.
    pub user: String,
    pub password: String,
    /// The token allowed on the service's page ([`Client::scrobbler_approval`]); empty until then.
    pub approved: String,
}

/// A field of [`ScrobblerForm`] adding an account asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ScrobblerField {
    /// ListenBrainz's user token, in `key`.
    Token,
    /// Last.fm's API key, in `key`.
    ApiKey,
    Secret,
    User,
    Password,
    Address,
}

impl ScrobblerField {
    /// Its name in the iPhone and web forms.
    pub fn id(self) -> &'static str {
        match self {
            Self::Token => "token",
            Self::ApiKey => "apiKey",
            Self::Secret => "secret",
            Self::User => "user",
            Self::Password => "password",
            Self::Address => "address",
        }
    }
}

/// A field adding an account asks, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ScrobblerAsk {
    pub field: ScrobblerField,
    /// Needed filled before the account signs in.
    pub required: bool,
    /// Folded away with the form's other advanced fields: an address only someone running their own
    /// server types.
    pub advanced: bool,
}

/// How adding a kind of account signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ScrobblerSignIn {
    /// With what the form asks ([`Client::sign_in_scrobbler`]).
    Form,
    /// On the service's page: [`Client::scrobbler_approval`] gives the page to allow nori on, then
    /// [`Client::sign_in_scrobbler`] with that token `approved`.
    Browser,
}

/// The kinds of account a profile can add, in the order offered.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn scrobbler_kinds() -> Vec<ScrobblerKind> {
    ScrobblerKind::ALL.to_vec()
}

/// The fields adding a `kind` account asks, in order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn scrobbler_fields(kind: ScrobblerKind) -> Vec<ScrobblerAsk> {
    use ScrobblerField::*;
    let fields: &[ScrobblerField] = match kind {
        ScrobblerKind::ListenBrainz => &[Token, Address],
        ScrobblerKind::LibreFm => &[User, Password, Address],
        ScrobblerKind::LastFm => &[ApiKey, Secret],
    };
    fields.iter().map(|&field| ScrobblerAsk { field, required: field != Address, advanced: field == Address }).collect()
}

/// How adding a `kind` account signs in.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn scrobbler_sign_in(kind: ScrobblerKind) -> ScrobblerSignIn {
    match kind {
        ScrobblerKind::LastFm => ScrobblerSignIn::Browser,
        ScrobblerKind::ListenBrainz | ScrobblerKind::LibreFm => ScrobblerSignIn::Form,
    }
}

/// The page where a `kind` account's form finds what it asks: ListenBrainz's token, Last.fm's API key.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn scrobbler_help_page(kind: ScrobblerKind) -> Option<String> {
    match kind {
        ScrobblerKind::ListenBrainz => Some("https://listenbrainz.org/settings/".into()),
        ScrobblerKind::LastFm => Some("https://www.last.fm/api/account/create".into()),
        ScrobblerKind::LibreFm => None,
    }
}

/// Sign-in instructions and ordered fields shared by the iPhone and web forms.
pub fn scrobbler_kinds_value() -> Value {
    ScrobblerKind::ALL.iter().copied()
        .map(|k| {
            let fields: Vec<Value> = scrobbler_fields(k).into_iter().map(|a| json!({ "id": a.field.id(), "required": a.required, "advanced": a.advanced })).collect();
            let sign_in = match scrobbler_sign_in(k) {
                ScrobblerSignIn::Form => "form",
                ScrobblerSignIn::Browser => "browser",
            };
            json!({ "kind": k.id(), "signIn": sign_in, "help": scrobbler_help_page(k), "fields": fields })
        })
        .collect()
}

/// What `form` holds in `field`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn scrobbler_form_value(form: &ScrobblerForm, field: ScrobblerField) -> String {
    form.get(field).to_owned()
}

impl ScrobblerForm {
    fn get(&self, field: ScrobblerField) -> &str {
        match field {
            ScrobblerField::Token | ScrobblerField::ApiKey => &self.key,
            ScrobblerField::Secret => &self.secret,
            ScrobblerField::User => &self.user,
            ScrobblerField::Password => &self.password,
            ScrobblerField::Address => &self.url,
        }
    }
}

/// `form` with `value` in `field`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn scrobbler_form_with(mut form: ScrobblerForm, field: ScrobblerField, value: String) -> ScrobblerForm {
    *match field {
        ScrobblerField::Token | ScrobblerField::ApiKey => &mut form.key,
        ScrobblerField::Secret => &mut form.secret,
        ScrobblerField::User => &mut form.user,
        ScrobblerField::Password => &mut form.password,
        ScrobblerField::Address => &mut form.url,
    } = value;
    form
}

/// Whether every field `form`'s kind needs is filled.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn scrobbler_form_ready(form: &ScrobblerForm) -> bool {
    scrobbler_fields(form.kind).into_iter().all(|a| !a.required || !form.get(a.field).trim().is_empty())
}

impl ScrobblerForm {
    /// Read fields by [`ScrobblerField::id`] with the service’s approval token. Unknown kinds return None.
    pub fn from_fields(kind: &str, fields: &Value, approved: &str) -> Option<ScrobblerForm> {
        let kind = ScrobblerKind::from_id(kind)?;
        let form = ScrobblerForm { kind, approved: approved.into(), ..Default::default() };
        Some(scrobbler_fields(kind).into_iter().fold(form, |form, a| scrobbler_form_with(form, a.field, fields[a.field.id()].as_str().unwrap_or_default().to_string())))
    }
}

/// A token to allow nori on the service's `page` with, before signing in with it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ScrobblerApproval {
    pub token: String,
    pub page: String,
}

/// A song as an account is told it.
#[derive(Debug, Clone, PartialEq)]
struct Track {
    artist: String,
    title: String,
    album: String,
    duration: u32,
    track: u32,
}

impl Track {
    /// None for a song no service takes: one without an artist or title (a radio stream).
    fn of(s: &Song) -> Option<Track> {
        (!s.artist.trim().is_empty() && !s.title.trim().is_empty())
            .then(|| Track { artist: s.artist.clone(), title: s.title.clone(), album: s.album.clone(), duration: s.duration, track: s.track })
    }
}

/// What became of plays sent to an account.
#[derive(Debug, PartialEq)]
enum Fate {
    Taken,
    /// Not taken now (offline, the service busy, the account's key refused): they wait.
    Kept,
    /// Only these rows of the batch need another attempt.
    SomeKept(Vec<i64>),
    /// Refused as they stand: sent again they are refused again.
    Refused,
}

fn fate(answer: &NetResult<()>) -> Fate {
    match answer {
        Ok(()) => Fate::Taken,
        // Last.fm's codes: failed, offline, busy, too many requests; the account's sign-in or key refused.
        Err(NetError::Api { code: 4 | 8 | 9 | 10 | 11 | 13 | 16 | 26 | 29, .. }) => Fate::Kept,
        Err(NetError::Api { .. }) => Fate::Refused,
        // Nothing there to take it says nothing of the play: a service of the user's own that is down
        // behind its proxy.
        Err(NetError::Http { status }) if (400..500).contains(status) && !matches!(status, 401 | 403 | 404 | 405 | 407 | 408 | 410 | 429) => Fate::Refused,
        Err(_) => Fate::Kept,
    }
}

/// Last.fm reports each play in submission order, even on HTTP 200. A future timestamp (4)
/// or the daily limit (5) can clear on retry. An ignored artist, track or old timestamp cannot.
fn lastfm_fate(reply: &Value, rows: &[(i64, Track, i64)]) -> Fate {
    let plays = &reply["scrobbles"]["scrobble"];
    let plays = match plays {
        Value::Array(plays) => plays.as_slice(),
        _ => std::slice::from_ref(plays),
    };
    let mut kept = Vec::new();
    for (i, play) in plays.iter().enumerate() {
        let code = &play["ignoredMessage"]["code"];
        if matches!(code.as_str(), Some("4" | "5")) || matches!(code.as_u64(), Some(4 | 5)) {
            if plays.len() != rows.len() {
                return Fate::Kept;
            }
            kept.push(rows[i].0);
        }
    }
    match kept.len() {
        0 => Fate::Taken,
        n if n == rows.len() => Fate::Kept,
        _ => Fate::SomeKept(kept),
    }
}

/// Where `kind`'s requests go: `url` typed, or the kind's own service.
fn base(kind: ScrobblerKind, url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    match kind {
        ScrobblerKind::LastFm if url.is_empty() => LASTFM.into(),
        ScrobblerKind::LibreFm if url.is_empty() => LIBREFM.into(),
        ScrobblerKind::LastFm | ScrobblerKind::LibreFm => format!("{url}/"),
        ScrobblerKind::ListenBrainz if url.is_empty() => LISTENBRAINZ.into(),
        ScrobblerKind::ListenBrainz => url.into(),
    }
}

/// A Last.fm call's form, signed with `secret`: `api_sig` is the MD5 of every name and value in name
/// order, then the secret.
fn lastfm_form(mut fields: Vec<(String, String)>, secret: &str) -> String {
    fields.sort();
    let signed: String = fields.iter().map(|(k, v)| format!("{k}{v}")).collect();
    fields.push(("api_sig".into(), md5_hex(&(signed + secret))));
    fields.push(("format".into(), "json".into()));
    form(&fields)
}

/// The fields Last.fm describes `t` with, `[i]` after each name for a play in a batch.
fn lastfm_track(t: &Track, i: Option<usize>) -> Vec<(String, String)> {
    let at = |name: &str| i.map_or_else(|| name.to_string(), |i| format!("{name}[{i}]"));
    let mut f = vec![(at("artist"), t.artist.clone()), (at("track"), t.title.clone())];
    if !t.album.is_empty() {
        f.push((at("album"), t.album.clone()));
    }
    if t.duration > 0 {
        f.push((at("duration"), t.duration.to_string()));
    }
    if t.track > 0 {
        f.push((at("trackNumber"), t.track.to_string()));
    }
    f
}

fn listenbrainz_track(t: &Track) -> Value {
    let mut info = json!({ "media_player": "nori", "submission_client": "nori" });
    if t.duration > 0 {
        info["duration_ms"] = (t.duration as u64 * 1000).into();
    }
    if t.track > 0 {
        info["tracknumber"] = t.track.into();
    }
    let mut m = json!({ "artist_name": t.artist, "track_name": t.title, "additional_info": info });
    if !t.album.is_empty() {
        m["release_name"] = t.album.as_str().into();
    }
    m
}

fn answer(body: &[u8]) -> NetResult<Value> {
    serde_json::from_slice(body).map_err(|e| NetError::Parse { reason: e.to_string() })
}

/// Clears a flag however the work it marks ends.
struct Clears<'a>(&'a AtomicBool);

impl Drop for Clears<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Core {
    fn waiting_add(&self, account: &str, t: &Track, at_ms: i64) -> rusqlite::Result<()> {
        self.db.lock().execute(
            "INSERT INTO scrobbles_waiting(server, account, artist, title, album, duration, track, at_ms) VALUES(sid(), ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![account, t.artist, t.title, t.album, t.duration, t.track, at_ms],
        )?;
        Ok(())
    }

    /// The oldest plays waiting for `account`, with their row and start.
    fn waiting(&self, account: &str) -> rusqlite::Result<Vec<(i64, Track, i64)>> {
        let c = self.db.lock();
        let mut st = c.prepare_cached(
            "SELECT rowid, artist, title, album, duration, track, at_ms FROM scrobbles_waiting WHERE server=sid() AND account=?1 ORDER BY at_ms LIMIT ?2",
        )?;
        let rows = st.query_map(params![account, BATCH as i64], |r| {
            Ok((r.get(0)?, Track { artist: r.get(1)?, title: r.get(2)?, album: r.get(3)?, duration: r.get(4)?, track: r.get(5)? }, r.get(6)?))
        })?;
        crate::db::decoded(rows, "scrobbles")
    }

    fn waiting_done(&self, rows: &[(i64, Track, i64)]) -> rusqlite::Result<()> {
        let c = self.db.lock();
        let mut st = c.prepare_cached("DELETE FROM scrobbles_waiting WHERE server=sid() AND rowid=?1")?;
        for (row, ..) in rows {
            st.execute([row])?;
        }
        Ok(())
    }

    /// Drops plays too old to send and those of accounts no longer on.
    fn waiting_trim(&self, on: &[SavedScrobbler], now_ms: i64) -> rusqlite::Result<()> {
        let sql = |enabled: &str, lastfm: &str| format!(
            "DELETE FROM scrobbles_waiting WHERE server=sid() AND
               (?1 - at_ms >= CASE WHEN account IN ({lastfm}) THEN {OLDEST_MS} ELSE {OLDEST_ELSEWHERE_MS} END OR account NOT IN ({enabled}))"
        );
        let mut c = self.db.lock();
        // Keep even two copies of each id below SQLite's historical limit of 999 parameters.
        if on.len() < 500 {
            let lastfm = on.iter().filter(|a| a.kind == ScrobblerKind::LastFm);
            let slots = |n| {
                let mut params = "?,".repeat(n);
                params.pop();
                params
            };
            let query = sql(&slots(on.len()), &slots(lastfm.clone().count()));
            let ids = lastfm.chain(on).map(|a| &a.id as &dyn ToSql);
            let args = std::iter::once(&now_ms as &dyn ToSql).chain(ids);
            c.prepare_cached(&query)?.execute(params_from_iter(args))?;
            return Ok(());
        }
        let tx = c.transaction()?;
        tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS active_scrobblers(id TEXT, lastfm INTEGER); DELETE FROM temp.active_scrobblers;")?;
        {
            let mut add = tx.prepare_cached("INSERT INTO temp.active_scrobblers VALUES(?1, ?2)")?;
            for a in on {
                add.execute(params![a.id, a.kind == ScrobblerKind::LastFm])?;
            }
        }
        tx.execute(&sql("SELECT id FROM temp.active_scrobblers", "SELECT id FROM temp.active_scrobblers WHERE lastfm"), [now_ms])?;
        tx.commit()
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// A token for `form`'s Last.fm API key, and the page where the user allows nori with it. Tokens
    /// last an hour and are used once.
    pub async fn scrobbler_approval(&self, form: ScrobblerForm) -> NetResult<ScrobblerApproval> {
        let key = form.key.trim();
        let fields = vec![("method".to_string(), "auth.getToken".to_string()), ("api_key".to_string(), key.to_string())];
        let got = self.lastfm(LASTFM, fields, form.secret.trim()).await?;
        let Some(token) = got["token"].as_str().filter(|t| !t.trim().is_empty()) else {
            return Err(NetError::Parse { reason: "Last.fm did not return an authorization token".into() });
        };
        let page = format!("https://www.last.fm/api/auth/?{}", nori_net::api::form(&[("api_key".to_string(), key.to_string()), ("token".to_string(), token.to_string())]));
        Ok(ScrobblerApproval { token: token.into(), page })
    }

    /// Signs in to the account `form` describes: Last.fm's session for the token `approved` on its page,
    /// Libre.fm's from its user and password, or ListenBrainz's token checked. The account to keep in
    /// the profile, on.
    pub async fn sign_in_scrobbler(&self, form: ScrobblerForm) -> NetResult<SavedScrobbler> {
        let key = if form.kind == ScrobblerKind::LibreFm { LIBREFM_KEY.into() } else { form.key.trim().to_string() };
        let account = SavedScrobbler { id: new_server_id(), kind: form.kind, on: true, url: form.url.trim().to_string(), key, ..Default::default() };
        let base = base(form.kind, &account.url);
        let secret = form.secret.trim().to_string();
        let session = match form.kind {
            ScrobblerKind::LastFm => vec![("method", "auth.getSession".to_string()), ("token", form.approved.clone())],
            // Libre.fm takes no password, only the MD5 of the user in lower case and the password's MD5.
            ScrobblerKind::LibreFm => {
                let user = form.user.trim();
                let proof = md5_hex(&(user.to_lowercase() + &md5_hex(&form.password)));
                vec![("method", "auth.getMobileSession".to_string()), ("username", user.to_string()), ("authToken", proof)]
            }
            ScrobblerKind::ListenBrainz => {
                let got = self.listenbrainz(&base, &account.key, "validate-token", None).await?;
                if got["valid"] != true {
                    return Err(NetError::Http { status: 401 });
                }
                let user = got["user_name"].as_str().unwrap_or_default().to_string();
                return Ok(SavedScrobbler { user, ..account });
            }
        };
        let mut fields: Vec<(String, String)> = session.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        fields.push(("api_key".into(), account.key.clone()));
        let got = self.lastfm(&base, fields, &secret).await?;
        let session = &got["session"];
        let (Some(user), Some(key)) = (session["name"].as_str(), session["key"].as_str()) else {
            return Err(NetError::Parse { reason: format!("no session in {}'s answer", form.kind.id()) });
        };
        Ok(SavedScrobbler { secret, session: key.into(), user: user.into(), ..account })
    }

    /// Sends track changes and first plays reported by the queue to the played song's source
    /// ([`Client::tell_source`]), and to the accounts that are on of the profile that keeps the song (a
    /// group's member), whatever those say: their accounts are their own. A play the server can't take
    /// now waits in its queue of writes; one an account can't, in `scrobbles_waiting`.
    pub async fn scrobble(&self, send: ScrobbleSend) {
        // A slow source must not hold up saving the listen for independent accounts.
        // The session can end while the source is still answering.
        futures_util::future::join(self.scrobble_sources(&send, None), self.scrobble_accounts(&send)).await;
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Engine positions are transient. Never put them in the retry queue or send them to direct accounts.
    pub async fn scrobble_at(&self, send: ScrobbleSend, at: PlaybackPosition) {
        futures_util::future::join(self.scrobble_sources(&send, Some(at)), self.scrobble_accounts(&send)).await;
    }

    pub async fn playback_position(&self, key: crate::ItemKey, sequence: u64, at: PlaybackPosition) {
        self.tell_source(self.listen_target(key.source.as_deref(), &key.id), sequence, Listen::Position(at)).await;
    }
}

impl Client {
    async fn scrobble_sources(&self, send: &ScrobbleSend, at: Option<PlaybackPosition>) {
        let next = send.playing.as_ref().map(|s| self.listen_target(s.source.as_deref(), &s.id));
        let left = send.counted.as_ref().map(|s| (s.source.as_deref(), s.id.as_str(), Some(send.counted_at)))
            .or_else(|| send.skipped.as_ref().map(|s| (s.source.as_deref(), s.id.as_str(), None)));
        if let Some((source, id, counted_at)) = left {
            let previous = self.listen_target(source, id);
            // Compare the actual server after matching local copies. A disabled
            // source cannot replace the old presence, even on the same server.
            let stop = at.filter(|_| !next.as_ref().is_some_and(|n| n.server() == previous.server()
                && (n.source == previous.source || self.listen_enabled(n))));
            self.tell_source(previous, send.sequence.wrapping_sub(1), Listen::Stopped { at: stop, heard_ms: send.heard_ms, counted_at }).await;
        }
        if let Some(next) = next {
            self.tell_source(next, send.sequence, Listen::Playing(at)).await;
        }
    }

    async fn scrobble_accounts(&self, send: &ScrobbleSend) {
        // An empty send retries pending accounts. Only a source-only skip can bypass them.
        if send.skipped.is_some() && send.playing.is_none() && send.counted.is_none() {
            return;
        }
        let prefs = self.settings().prefs(|p| p.clone());
        // A replay can outlive a profile switch. Never trim its queue against another profile.
        if crate::settings::server_db_id(&prefs.active_server_id) != self.core.id {
            return;
        }
        let on = |p: &crate::settings::SavedServer| p.scrobblers.iter().filter(|a| a.on).cloned().collect::<Vec<SavedScrobbler>>();
        // The accounts of the profile `song` comes from: the one open, or a group's member.
        let accounts_of = |song: &Song| crate::settings::source_profile(prefs.servers.clone(), prefs.active_server_id.clone(), song.source.clone()).map(|p| on(&p)).unwrap_or_default();
        let open = prefs.active_server().cloned().unwrap_or_default();
        let accounts: Vec<SavedScrobbler> = std::iter::once(open.clone()).chain(crate::settings::group_members(prefs.servers.clone(), open)).flat_map(|p| on(&p)).collect();
        // Settings that may not be the saved ones may lack an account the saved ones have: its plays wait.
        if self.settings().saved() {
            if let Err(e) = self.core.waiting_trim(&accounts, crate::db::now_ms()) {
                crate::alog::info(&format!("scrobble: the waiting plays could not be read: {e}"));
            }
        }
        if accounts.is_empty() {
            return;
        }
        if let Some((s, t)) = send.counted.as_ref().and_then(|s| Some((s, Track::of(s)?))) {
            for a in &accounts_of(s) {
                if let Err(e) = self.core.waiting_add(&a.id, &t, send.counted_at) {
                    crate::alog::info(&format!("scrobble: a play could not be kept: {e}"));
                }
            }
        }
        // A second call while plays go is left to the next song change: they'd be sent twice.
        if !self.scrobbling.swap(true, Ordering::AcqRel) {
            let _clears = Clears(&self.scrobbling);
            for a in &accounts {
                self.send_waiting(a).await;
            }
        }
        if let Some((s, t)) = send.playing.as_ref().and_then(|s| Some((s, Track::of(s)?))) {
            for a in &accounts_of(s) {
                if let Err(e) = self.tell_playing(a, &t).await {
                    crate::alog::info(&format!("now playing, {}: {e}", a.kind.id()));
                }
            }
        }
    }

    /// A reconnect can happen after the queue ended. Only revisit account settings when
    /// there are listens to send, using the same account checks and send guard as a track change.
    pub(crate) async fn retry_scrobbles(&self) -> NetResult<()> {
        let waiting: bool = self.core.db.lock().query_row(
            "SELECT EXISTS(SELECT 1 FROM scrobbles_waiting WHERE server=sid())", [], |row| row.get(0),
        )?;
        if waiting {
            self.scrobble_accounts(&ScrobbleSend::default()).await;
        }
        Ok(())
    }

    /// Sends `account`'s waiting plays, a batch at a time, until one isn't taken.
    async fn send_waiting(&self, account: &SavedScrobbler) {
        loop {
            let mut rows = match self.core.waiting(&account.id) {
                Ok(rows) if !rows.is_empty() => rows,
                _ => return,
            };
            let fate = self.send_plays(account, &rows).await;
            // Finish just the other rows. This leaves fewer than BATCH, so the retry waits.
            if let Fate::SomeKept(kept) = &fate {
                rows.retain(|(row, ..)| !kept.contains(row));
            }
            // One play a service takes no part of has all those sent with it refused: each goes alone.
            if fate == Fate::Refused && rows.len() > 1 {
                for row in rows.chunks(1) {
                    if self.send_plays(account, row).await == Fate::Kept || self.core.waiting_done(row).is_err() {
                        return;
                    }
                }
            } else if fate == Fate::Kept || self.core.waiting_done(&rows).is_err() {
                return;
            }
            if rows.len() < BATCH {
                return;
            }
        }
    }

    async fn send_plays(&self, account: &SavedScrobbler, rows: &[(i64, Track, i64)]) -> Fate {
        let answer = match account.kind {
            ScrobblerKind::LastFm | ScrobblerKind::LibreFm => match self.lastfm_scrobble(account, rows).await {
                Ok(reply) => return lastfm_fate(&reply, rows),
                Err(e) => Err(e),
            },
            ScrobblerKind::ListenBrainz => self.listenbrainz_listens(account, rows).await,
        };
        let fate = fate(&answer);
        if let Err(e) = &answer {
            crate::alog::info(&format!("scrobble, {}: {} plays {fate:?}: {e}", account.kind.id(), rows.len()));
        }
        fate
    }

    async fn lastfm_scrobble(&self, a: &SavedScrobbler, rows: &[(i64, Track, i64)]) -> NetResult<Value> {
        let mut fields = vec![("method".to_string(), "track.scrobble".to_string()), ("api_key".into(), a.key.clone()), ("sk".into(), a.session.clone())];
        for (i, (_, t, at_ms)) in rows.iter().enumerate() {
            fields.extend(lastfm_track(t, Some(i)));
            fields.push((format!("timestamp[{i}]"), (at_ms / 1000).to_string()));
        }
        self.lastfm(&base(a.kind, &a.url), fields, &a.secret).await
    }

    async fn listenbrainz_listens(&self, a: &SavedScrobbler, rows: &[(i64, Track, i64)]) -> NetResult<()> {
        let payload: Vec<Value> = rows.iter().map(|(_, t, at_ms)| json!({ "listened_at": at_ms / 1000, "track_metadata": listenbrainz_track(t) })).collect();
        let kind = if payload.len() == 1 { "single" } else { "import" };
        self.listenbrainz(&base(a.kind, &a.url), &a.key, "submit-listens", Some(json!({ "listen_type": kind, "payload": payload }))).await.map(drop)
    }

    async fn tell_playing(&self, a: &SavedScrobbler, t: &Track) -> NetResult<()> {
        let base = base(a.kind, &a.url);
        match a.kind {
            ScrobblerKind::LastFm | ScrobblerKind::LibreFm => {
                let mut fields = vec![("method".to_string(), "track.updateNowPlaying".to_string()), ("api_key".into(), a.key.clone()), ("sk".into(), a.session.clone())];
                fields.extend(lastfm_track(t, None));
                self.lastfm(&base, fields, &a.secret).await.map(drop)
            }
            ScrobblerKind::ListenBrainz => {
                let body = json!({ "listen_type": "playing_now", "payload": [{ "track_metadata": listenbrainz_track(t) }] });
                self.listenbrainz(&base, &a.key, "submit-listens", Some(body)).await.map(drop)
            }
        }
    }

    /// One Last.fm call; its error answer is [`NetError::Api`] with Last.fm's code.
    async fn lastfm(&self, base: &str, fields: Vec<(String, String)>, secret: &str) -> NetResult<Value> {
        let r = self.transport.send(Exchange { url: base.into(), form: Some(lastfm_form(fields, secret)), ..Default::default() }).await?;
        let got = answer(&r.body);
        if let Ok(Some(code)) = got.as_ref().map(|v| v["error"].as_i64()) {
            let reason = got.as_ref().ok().and_then(|v| v["message"].as_str()).unwrap_or_default().to_string();
            return Err(NetError::Api { code: code as i32, reason });
        }
        if !(200..300).contains(&r.status) {
            return Err(NetError::Http { status: r.status });
        }
        got
    }

    /// One ListenBrainz call to `/1/{path}`: a GET, or a POST of `body`.
    async fn listenbrainz(&self, base: &str, token: &str, path: &str, body: Option<Value>) -> NetResult<Value> {
        let headers = [("Authorization".to_string(), format!("Token {token}"))].into();
        let r = self.transport.send(Exchange { url: format!("{base}/1/{path}"), headers, json: body.map(|b| b.to_string()), ..Default::default() }).await?;
        if !(200..300).contains(&r.status) {
            return Err(NetError::Http { status: r.status });
        }
        answer(&r.body)
    }
}

pub use nori_player::pipeline::ProgressState;

impl Client {
    pub fn request_resume(&self, key: &crate::ItemKey, request: impl FnOnce() -> nori_player::pipeline::Resume) {
        self.in_song_source(key, |client| {
            let provider = client.core.provider();
            if provider.saves_progress() && !self.core.session.listened_along() {
                provider.resume_position(client, &key.id, request());
            }
        });
    }

    pub fn saves_progress(&self, key: &crate::ItemKey) -> bool {
        self.in_song_source(key, |client| client.core.provider().saves_progress() && !self.core.session.listened_along()).unwrap_or(false)
    }

    pub fn save_progress(&self, key: &crate::ItemKey, ms: i64, state: ProgressState) {
        self.in_song_source(key, |client| {
            client.core.provider().save_progress(client, &key.id, ms.max(0) as u64, state);
        });
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaybackPosition {
    /// Engine event order, assigned before the network tasks are scheduled.
    pub order: u64,
    pub ms: i64,
    pub pace: f32,
    pub playing: bool,
}

#[derive(Default)]
pub(crate) struct PlaybackReports {
    newest: std::sync::atomic::AtomicU64,
    state: futures_util::lock::Mutex<ReportState>,
}

#[derive(Default)]
struct ReportState {
    supported: Option<bool>,
    latest: u64,
}

#[derive(PartialEq)]
enum Live {
    Start,
    Update,
    Stop,
}

struct ListenTarget<'a> {
    source: Option<&'a str>,
    song: &'a str,
    matched: Option<crate::ItemKey>,
}

impl ListenTarget<'_> {
    fn server(&self) -> Option<&str> {
        self.matched.as_ref().and_then(|key| key.source.as_deref()).or(self.source)
    }
}

enum Listen {
    Playing(Option<PlaybackPosition>),
    Position(PlaybackPosition),
    Stopped { at: Option<PlaybackPosition>, heard_ms: u64, counted_at: Option<i64> },
}

impl Client {
    /// Serialize changes on the server. An older task may only start running after a newer seek.
    async fn live_playback(&self, id: &str, sequence: u64, at: PlaybackPosition, event: Live) -> NetResult<()> {
        let queue = &self.playback_reports;
        queue.newest.fetch_max(at.order, Ordering::Relaxed);
        let mut reports = queue.state.lock().await;
        if at.order < reports.latest {
            return Ok(());
        }
        if reports.supported.is_none() && (event == Live::Start || reports.latest == 0 && event == Live::Update) {
            // At zero and normal speed the original announcement conveys the
            // entire start. Its response can identify the server for free.
            let announced = event == Live::Start && at.playing && at.ms == 0 && at.pace == 1.0
                && self.core.server_said.lock().server_type.is_empty();
            if announced {
                reports.latest = at.order;
                use crate::cache_policy::{Page, Read};
                // Classic Subsonic can omit the server name, so this response
                // may be the only indication that extensions are unavailable.
                if let Page::Status { v } = self.read_now(Read::NowPlaying { id: id.into() }).await? {
                    if !v.open_subsonic && !v.version.is_empty() {
                        reports.supported = Some(false);
                        return Ok(());
                    }
                }
            }
            reports.supported = match self.supports_playback_reports().await {
                Ok(supported) => Some(supported),
                Err(NetError::Http { status: 404 | 405 | 501 } | NetError::Api { code: 30 | 70, .. }) => Some(false),
                Err(_) => None,
            };
            if announced {
                return Ok(());
            }
        }
        if reports.supported == Some(true) {
            // A slow request can outlast several scrub windows. Only the newest
            // queued position matters. Starts, stops and earned plays stay intact.
            if event == Live::Update && at.order < queue.newest.load(Ordering::Relaxed) {
                return Ok(());
            }
            reports.latest = at.order;
            let state = match event {
                Live::Stop => "stopped",
                _ if at.playing => "playing",
                _ => "paused",
            };
            match self.report_playback(id, state, at.ms, at.pace).await {
                Err(NetError::Http { status: 404 | 405 | 501 } | NetError::Api { code: 30, .. }) => {
                    reports.supported = Some(false);
                }
                result => return result,
            }
        }
        if event == Live::Start {
            reports.latest = at.order;
            self.core.provider().playback_started(self, id, sequence).await?;
        }
        Ok(())
    }

    fn listen_target<'a>(&self, source: Option<&'a str>, song: &'a str) -> ListenTarget<'a> {
        let matched = match source {
            Some(id) if self.core.source(id).is_some_and(|c| c.core.holds() == nori_library::merged::SourceKind::Device) => self.server_of_file(id, song),
            _ => None,
        };
        ListenTarget { source, song, matched }
    }

    fn listen_enabled(&self, song: &ListenTarget<'_>) -> bool {
        self.settings().in_effect(|p| match song.server() {
            Some(id) => !p.servers.iter().any(|s| (s.id == id || Some(s.id.as_str()) == song.source) && s.scrobble_off),
            None => !p.active_server().is_some_and(|s| s.scrobble_off),
        })
    }

    /// Report a listen to its own source when its profile and rules allow it.
    async fn tell_source(&self, song: ListenTarget<'_>, sequence: u64, listen: Listen) {
        let target = song.server();
        let id = song.matched.as_ref().map_or(song.song, |key| &key.id);
        let other = match target {
            None => None,
            Some(id) => match self.core.source(id) {
                Some(c) => Some(c),
                None => return,
            },
        };
        let client = other.as_deref().unwrap_or(self);
        if !self.listen_enabled(&song) || !client.core.rules().scrobbles {
            return;
        }
        let provider = client.core.provider();
        match listen {
            Listen::Position(at) => {
                if provider.subsonic_api() {
                    if let Err(e) = client.live_playback(id, sequence, at, Live::Update).await {
                        crate::alog::info(&format!("reportPlayback: {e}"));
                    }
                }
            }
            Listen::Stopped { at, heard_ms, counted_at } => {
                // A slow presence request must not delay saving an earned play.
                let stop = async {
                    if let Some(at) = at.filter(|_| provider.subsonic_api()) {
                        if let Err(e) = client.live_playback(id, sequence, at, Live::Stop).await {
                            crate::alog::info(&format!("reportPlayback: {e}"));
                        }
                    }
                };
                let submit = provider.playback_stopped(client, id, sequence, heard_ms, counted_at);
                if let Err(e) = futures_util::future::join(submit, stop).await.0 {
                    crate::alog::info(&format!("scrobble: {e}"));
                }
            }
            Listen::Playing(at) => {
                let started = match at {
                    Some(at) if provider.subsonic_api() => client.live_playback(id, sequence, at, Live::Start).await,
                    _ => provider.playback_started(client, id, sequence).await,
                };
                match started {
                    Err(e) => crate::alog::info(&format!("now playing: {e}")),
                    // The server is reachable again, even if the previous track was skipped.
                    Ok(_) => {
                        if let Err(e) = client.flush_writes().await {
                            crate::alog::info(&format!("replaying pending writes: {e}"));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;
    use crate::settings::{SavedServer, StoredPrefs};
    use crate::transport::FailureKind;

    fn song(id: &str) -> Song {
        Song { id: id.into(), title: format!("T{id}"), artist: "A".into(), album: "L".into(), duration: 200, track: 3, ..Default::default() }
    }

    fn profile(c: &Client, accounts: Vec<SavedScrobbler>, scrobble: bool) {
        let server = SavedServer { id: c.core.id.clone(), scrobblers: accounts, scrobble_off: !scrobble, ..Default::default() };
        if c.core.session.settings.current().is_none() {
            c.core.session.settings.open("").unwrap();
        }
        c.core.session.settings.put(StoredPrefs { servers: vec![server], active_server_id: c.core.id.clone(), ..Default::default() });
    }

    fn lastfm() -> SavedScrobbler {
        SavedScrobbler { id: "fm".into(), kind: ScrobblerKind::LastFm, on: true, key: "k".into(), secret: "s".into(), session: "sk".into(), ..Default::default() }
    }

    fn listenbrainz() -> SavedScrobbler {
        SavedScrobbler { id: "lb".into(), kind: ScrobblerKind::ListenBrainz, on: true, url: "https://maloja.example/apis/listenbrainz/".into(), key: "t".into(), ..Default::default() }
    }

    fn played(counted: Option<&str>, at: i64, playing: Option<&str>) -> ScrobbleSend {
        ScrobbleSend { counted: counted.map(song), counted_at: at, playing: playing.map(song), ..Default::default() }
    }

    fn fields(e: &Exchange) -> Vec<(String, String)> {
        e.form.as_deref().unwrap_or_default().split('&').map(|kv| kv.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())).unwrap()).collect()
    }

    fn field<'a>(f: &'a [(String, String)], name: &str) -> Option<&'a str> {
        f.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    fn waiting(c: &Client) -> u32 {
        c.core.db.lock().query_row("SELECT count(*) FROM scrobbles_waiting", [], |r| r.get(0)).unwrap()
    }

    /// Last.fm's example: the signature is the MD5 of the fields in name order, then the secret.
    #[test]
    fn a_lastfm_call_is_signed() {
        let f = lastfm_form(vec![("method".into(), "auth.getMobileSession".into()), ("api_key".into(), "xxx".into()), ("username".into(), "a b".into())], "sec");
        let sig = md5_hex("api_keyxxxmethodauth.getMobileSessionusernamea bsec");
        assert_eq!(f, format!("api_key=xxx&method=auth.getMobileSession&username=a%20b&api_sig={sig}&format=json"));
    }

    #[test]
    fn addresses() {
        assert_eq!(base(ScrobblerKind::LastFm, " "), LASTFM);
        assert_eq!(base(ScrobblerKind::LibreFm, ""), LIBREFM);
        assert_eq!(base(ScrobblerKind::LibreFm, "https://gnufm.example/2.0"), "https://gnufm.example/2.0/");
        assert_eq!(base(ScrobblerKind::ListenBrainz, ""), LISTENBRAINZ);
        assert_eq!(base(ScrobblerKind::ListenBrainz, "https://m.example/apis/listenbrainz/"), "https://m.example/apis/listenbrainz");
    }

    /// Last.fm signs in with a token allowed on its page: no password asked, the session kept.
    #[test]
    fn last_fm_signs_in_with_a_token_allowed_on_its_page() {
        let (c, fake) = client(NetProfile::default());
        fake.answer(r#"{"token":"tk"}"#);
        let form = ScrobblerForm { key: " k ".into(), secret: "s".into(), ..Default::default() };
        let approval = block(c.scrobbler_approval(form.clone())).unwrap();
        assert_eq!(approval, ScrobblerApproval { token: "tk".into(), page: "https://www.last.fm/api/auth/?api_key=k&token=tk".into() });
        let asked = fields(&fake.sent.lock()[0]);
        assert_eq!((field(&asked, "method"), field(&asked, "api_key")), (Some("auth.getToken"), Some("k")));
        assert!(field(&asked, "api_sig").is_some(), "signed");

        fake.answer(r#"{"error":14,"message":"Unauthorized Token - This token has not been authorized"}"#);
        let form = ScrobblerForm { approved: approval.token, ..form };
        assert!(matches!(block(c.sign_in_scrobbler(form.clone())), Err(NetError::Api { code: 14, .. })), "not allowed yet");
        fake.answer(r#"{"session":{"name":"Ann","key":"sk1","subscriber":0}}"#);
        let a = block(c.sign_in_scrobbler(form)).unwrap();
        assert_eq!((a.kind, a.on, a.key.as_str(), a.secret.as_str(), a.session.as_str(), a.user.as_str()), (ScrobblerKind::LastFm, true, "k", "s", "sk1", "Ann"));
        let sent = fields(&fake.sent.lock()[2]);
        assert_eq!((field(&sent, "method"), field(&sent, "token"), field(&sent, "password")), (Some("auth.getSession"), Some("tk"), None));
    }

    /// Libre.fm signs in with the MD5 of the user and the password's MD5, on its own key and address.
    #[test]
    fn libre_fm_signs_in_without_the_password() {
        let (c, fake) = client(NetProfile::default());
        fake.answer(r#"{"session":{"name":"ann","key":"sk2","subscriber":0}}"#);
        let form = ScrobblerForm { kind: ScrobblerKind::LibreFm, user: " Ann ".into(), password: "pw".into(), ..Default::default() };
        let a = block(c.sign_in_scrobbler(form)).unwrap();
        assert_eq!((a.kind, a.key.as_str(), a.session.as_str(), a.user.as_str()), (ScrobblerKind::LibreFm, LIBREFM_KEY, "sk2", "ann"));
        let sent = fake.sent.lock()[0].clone();
        let f = fields(&sent);
        let token = md5_hex(&format!("ann{}", md5_hex("pw")));
        assert_eq!(sent.url, LIBREFM);
        assert_eq!((field(&f, "username"), field(&f, "authToken"), field(&f, "password")), (Some("Ann"), Some(token.as_str()), None));
    }

    /// Each kind keeps only its own fields. Only the address may be blank.
    #[test]
    fn a_form_asks_each_kinds_fields() {
        let full = json!({ "token": "t", "apiKey": "k", "secret": "s", "user": "u", "password": "p", "address": "" });
        for kind in ScrobblerKind::ALL {
            let form = ScrobblerForm::from_fields(kind.id(), &full, "").unwrap();
            assert!(scrobbler_form_ready(&form), "{kind:?}");
            for f in scrobbler_fields(kind).into_iter().filter(|a| a.required).map(|a| a.field) {
                assert!(!scrobbler_form_ready(&scrobbler_form_with(form.clone(), f, " ".into())), "{kind:?} without {f:?}");
            }
        }
        let libre = ScrobblerForm::from_fields("librefm", &full, "").unwrap();
        assert_eq!((libre.key.as_str(), libre.secret.as_str(), libre.user.as_str()), ("", "", "u"));
        let lastfm = ScrobblerForm::from_fields("lastfm", &full, "tk").unwrap();
        assert_eq!((lastfm.key.as_str(), lastfm.user.as_str(), lastfm.approved.as_str()), ("k", "", "tk"));
        assert_eq!(ScrobblerForm::from_fields("listenbrainz", &full, "").unwrap().key, "t");
        assert!(ScrobblerForm::from_fields("other", &full, "").is_none());
    }

    #[test]
    fn a_listenbrainz_token_is_checked() {
        let (c, fake) = client(NetProfile::default());
        fake.answer(r#"{"code":200,"valid":true,"user_name":"lee"}"#);
        let form = ScrobblerForm { kind: ScrobblerKind::ListenBrainz, key: "t".into(), ..Default::default() };
        let a = block(c.sign_in_scrobbler(form.clone())).unwrap();
        assert_eq!((a.user.as_str(), a.session.as_str()), ("lee", ""));
        let sent = fake.sent.lock()[0].clone();
        assert_eq!((sent.url.as_str(), sent.headers["Authorization"].as_str()), ("https://api.listenbrainz.org/1/validate-token", "Token t"));

        fake.answer(r#"{"code":200,"valid":false}"#);
        assert!(block(c.sign_in_scrobbler(form)).is_err());
    }

    #[test]
    fn a_paused_restore_waits_for_play() {
        use crate::scrobble::TrackChange;

        let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        profile(&c, vec![listenbrainz()], true);
        fake.route("/rest/scrobble", crate::client::tests::OK);
        fake.route("/submit-listens", "{}");
        let session = &c.core.session;
        session.register(vec![song("a")]);
        let start = 1_700_000_000_000;
        block(c.scrobble(session.scrobble_track(Some(crate::ItemKey::own("a")), TrackChange::Moved, false, 0, start - 7_200_000, 0)));
        assert!(fake.asked().is_empty());
        assert!(session.hand_listen(7, &crate::ItemKey::own("a"), 1_000).is_none());

        // Two hours later the player reports Play, with no second track change.
        // The monotonic clock stood still during sleep.
        block(c.scrobble(session.scrobble_playing(true, 2_000, start).unwrap()));
        assert!(fake.asked().iter().any(|url| url.ends_with("&id=a&submission=false")));
        assert!(session.scrobble_playing(true, 12_000, start + 10_000).is_none());
        assert!(session.scrobble_playing(false, 42_000, start + 40_000).is_none());
        assert!(session.scrobble_playing(true, 102_000, start + 100_000).is_none());
        block(c.scrobble(session.scrobble_track(None, TrackChange::Ended, false, 162_000, start + 160_000, 0)));

        let asked = fake.asked();
        assert_eq!(asked.len(), 4, "one announcement and one listen per service");
        assert!(asked.iter().any(|url| url.ends_with(&format!("&id=a&submission=true&time={start}"))));
        let sent = fake.sent.lock();
        let listen = |i: usize| serde_json::from_str::<Value>(sent[i].json.as_deref().unwrap()).unwrap();
        assert_eq!(listen(0)["listen_type"], "playing_now");
        assert_eq!(listen(1)["payload"][0]["listened_at"], start / 1000);
        session.settings.writer.flush();
        let history = c.core.history_recent(10, None, true).unwrap().0;
        assert_eq!(history.len(), 1);
        assert_eq!((history[0].started_ms, history[0].heard_ms), (start, 100_000));
    }

    /// Each account on is told the play and what plays now; one off, nothing.
    #[test]
    fn plays_go_to_the_accounts_on() {
        let (c, fake) = client(NetProfile::default());
        profile(&c, vec![lastfm(), listenbrainz(), SavedScrobbler { id: "off".into(), on: false, ..lastfm() }], false);
        for _ in 0..4 {
            fake.answer("{}");
        }
        block(c.scrobble(played(Some("a"), 1_700_000_000_000, Some("b"))));
        let sent = fake.sent.lock().clone();
        assert_eq!(sent.len(), 4, "no server and no account off");

        let scrobble = fields(&sent[0]);
        let pairs = ["method", "artist[0]", "track[0]", "album[0]", "duration[0]", "trackNumber[0]", "timestamp[0]", "sk"].map(|n| field(&scrobble, n));
        assert_eq!(pairs, [Some("track.scrobble"), Some("A"), Some("Ta"), Some("L"), Some("200"), Some("3"), Some("1700000000"), Some("sk")]);
        let listen: Value = serde_json::from_str(sent[1].json.as_deref().unwrap()).unwrap();
        assert_eq!(sent[1].url, "https://maloja.example/apis/listenbrainz/1/submit-listens");
        assert_eq!(listen["listen_type"], "single");
        assert_eq!(listen["payload"][0]["listened_at"], 1_700_000_000);
        assert_eq!(listen["payload"][0]["track_metadata"]["track_name"], "Ta");
        assert_eq!(listen["payload"][0]["track_metadata"]["additional_info"]["duration_ms"], 200_000);

        assert_eq!(field(&fields(&sent[2]), "method"), Some("track.updateNowPlaying"));
        assert_eq!(field(&fields(&sent[2]), "track"), Some("Tb"));
        let now: Value = serde_json::from_str(sent[3].json.as_deref().unwrap()).unwrap();
        assert_eq!((now["listen_type"].as_str(), now["payload"][0].get("listened_at")), (Some("playing_now"), None));
        assert_eq!(waiting(&c), 0, "taken");
    }

    /// A play not taken waits and goes, in one batch with the next, once the service answers; a play it
    /// refuses as it stands is dropped.
    #[test]
    fn a_play_not_taken_waits() {
        let (c, fake) = client(NetProfile::default());
        profile(&c, vec![listenbrainz()], false);
        let now = crate::db::now_ms();
        fake.fail(FailureKind::Connect);
        block(c.scrobble(played(Some("a"), now - 60_000, None)));
        fake.answers.lock().push_back(Ok((503, Vec::new())));
        block(c.scrobble(played(Some("b"), now, None)));
        assert_eq!(waiting(&c), 2);

        fake.sent.lock().clear();
        fake.answer("{}");
        block(c.scrobble(played(None, 0, None)));
        let sent = fake.sent.lock().clone();
        let listens: Value = serde_json::from_str(sent[0].json.as_deref().unwrap()).unwrap();
        assert_eq!(listens["listen_type"], "import");
        let titles: Vec<&str> = listens["payload"].as_array().unwrap().iter().map(|p| p["track_metadata"]["track_name"].as_str().unwrap()).collect();
        assert_eq!(titles, ["Ta", "Tb"], "oldest first");
        assert_eq!(waiting(&c), 0);

        fake.answers.lock().push_back(Ok((400, Vec::new())));
        block(c.scrobble(played(Some("c"), now, None)));
        assert_eq!(waiting(&c), 0, "refused, dropped");
    }

    #[test]
    fn lastfm_answers() {
        let api = |code| fate(&Err(NetError::Api { code, reason: String::new() }));
        let http = |status| fate(&Err(NetError::Http { status }));
        assert_eq!([api(9), api(11), api(29), api(6)], [Fate::Kept, Fate::Kept, Fate::Kept, Fate::Refused]);
        assert_eq!([http(400), http(401), http(404), http(429), http(502)], [Fate::Refused, Fate::Kept, Fate::Kept, Fate::Kept, Fate::Kept]);
    }

    #[test]
    fn lastfm_retries_only_the_play_over_the_daily_limit() {
        let (c, fake) = client(NetProfile::default());
        profile(&c, vec![lastfm()], false);
        let at = crate::db::now_ms();
        for (id, start) in [("a", at - 480_000), ("b", at - 240_000)] {
            fake.fail(FailureKind::Connect);
            block(c.scrobble(played(Some(id), start, None)));
        }
        fake.answer(r#"{"scrobbles":{"@attr":{"accepted":1,"ignored":2},"scrobble":[
            {"ignoredMessage":{"code":"0"}},{"ignoredMessage":{"code":"2"}},{"ignoredMessage":{"code":"5"}}
        ]}}"#);
        block(c.scrobble(played(Some("a"), at, None)));
        assert_eq!(waiting(&c), 1);

        fake.answer(r#"{"scrobbles":{"scrobble":{"ignoredMessage":{"code":"0"}}}}"#);
        block(c.flush_pending()).unwrap();
        block(c.flush_pending()).unwrap();
        let sent = fake.sent.lock();
        assert_eq!(sent.len(), 4);
        let retry = fields(&sent[3]);
        assert_eq!(field(&retry, "track[0]"), Some("Ta"));
        assert_eq!(field(&retry, "timestamp[0]"), Some((at / 1000).to_string().as_str()));
        assert_eq!(field(&retry, "track[1]"), None);
        assert_eq!(waiting(&c), 0);
    }

    #[test]
    fn lastfm_keeps_a_play_with_a_timestamp_too_new() {
        let (c, fake) = client(NetProfile::default());
        profile(&c, vec![lastfm()], false);
        fake.answer(r#"{"scrobbles":{"scrobble":{"ignoredMessage":{"code":4}}}}"#);
        block(c.scrobble(played(Some("a"), crate::db::now_ms() + 3_600_000, None)));
        assert_eq!(waiting(&c), 1);
    }

    /// One play a service refuses has the others sent with it refused too: each goes alone then, and only that
    /// one is lost.
    #[test]
    fn a_refused_play_takes_no_other_with_it() {
        let (c, fake) = client(NetProfile::default());
        profile(&c, vec![listenbrainz()], false);
        let now = crate::db::now_ms();
        for (id, answer) in [("a", None), ("b", None), ("c", Some([400, 200, 400, 200]))] {
            match answer {
                None => fake.fail(FailureKind::Connect),
                Some(all) => all.into_iter().for_each(|status| fake.answers.lock().push_back(Ok((status, b"{}".to_vec())))),
            }
            block(c.scrobble(played(Some(id), now, None)));
        }
        let sent: Vec<usize> = fake.sent.lock().iter().rev().take(4).map(|e| serde_json::from_str::<Value>(e.json.as_deref().unwrap()).unwrap()["payload"].as_array().unwrap().len()).collect();
        assert_eq!((sent, waiting(&c)), (vec![1, 1, 1, 3], 0), "together, then each alone");
    }

    /// Plays waiting too long, or for an account turned off, are dropped; a song without an artist (a
    /// radio stream) waits for none.
    #[test]
    fn waiting_plays_are_trimmed() {
        let (c, fake) = client(NetProfile::default());
        profile(&c, vec![lastfm(), listenbrainz()], false);
        let now = crate::db::now_ms();
        for kind in [FailureKind::Connect, FailureKind::Connect] {
            fake.fail(kind);
        }
        block(c.scrobble(played(Some("a"), now - OLDEST_MS - 1, None)));
        block(c.scrobble(played(Some("b"), now, None)));
        block(c.scrobble(ScrobbleSend { counted: Some(Song { artist: String::new(), ..song("radio") }), counted_at: now, ..Default::default() }));
        profile(&c, vec![lastfm()], false);
        block(c.scrobble(played(None, 0, None)));
        let left: Vec<(String, String)> = c.core.db.lock().prepare("SELECT account, title FROM scrobbles_waiting").unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
        assert_eq!(left, [("fm".to_string(), "Tb".to_string())]);
    }

    #[test]
    fn waiting_limits_apply_once_per_account_and_only_to_this_profile() {
        for copies in [1, 1_000] {
            let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
            let now = OLDEST_ELSEWHERE_MS;
            let track = Track::of(&song("1")).unwrap();
            for id in ["fm", "lb", "off", "other"] {
                for age in [OLDEST_MS - 1, OLDEST_MS, OLDEST_ELSEWHERE_MS] {
                    core.waiting_add(id, &track, now - age).unwrap();
                }
            }
            core.db.lock().execute("UPDATE scrobbles_waiting SET server='s' WHERE account='other'", []).unwrap();
            let mut accounts = vec![SavedScrobbler { id: "fm".into(), ..listenbrainz() }; copies];
            accounts.extend([lastfm(), listenbrainz()]);
            core.waiting_trim(&accounts, now).unwrap();
            assert_eq!(core.waiting("fm").unwrap().len(), 1);
            assert_eq!(core.waiting("lb").unwrap().len(), 2);
            assert!(core.waiting("off").unwrap().is_empty());
            core.waiting_trim(&[], now).unwrap();
            let left: i64 = core.db.lock().query_row("SELECT count(*) FROM scrobbles_waiting WHERE server='s'", [], |r| r.get(0)).unwrap();
            assert_eq!(left, 3);
            assert!(core.waiting("lb").unwrap().is_empty());
        }
    }

    #[test]
    fn reconnect_sends_offline_plays_without_another_counted_song() {
        use futures_util::FutureExt;

        let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        profile(&c, vec![listenbrainz()], true);
        let at = crate::db::now_ms() - 60_000;
        // The server and the direct account are both unreachable.
        block(c.scrobble(played(Some("a"), at, Some("b"))));
        assert_eq!((c.unsent().unwrap().waiting, waiting(&c)), (1, 1));
        fake.asked.lock().clear();
        fake.sent.lock().clear();
        fake.route("/rest/scrobble", crate::client::tests::OK);
        fake.route("/submit-listens", "{}");
        // Only ListenBrainz is reachable when the network returns.
        *fake.held_route.lock() = Some("/rest/scrobble".into());
        let mut replay = std::pin::pin!(c.flush_pending());
        assert!(replay.as_mut().now_or_never().is_none());
        assert_eq!((c.unsent().unwrap().waiting, waiting(&c)), (1, 0));
        fake.release();
        block(replay).unwrap();
        block(c.flush_pending()).unwrap();
        assert_eq!((c.unsent().unwrap().waiting, waiting(&c)), (0, 0));
        let asked = fake.asked();
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(asked.iter().any(|url| url.ends_with(&format!("&id=a&submission=true&time={at}"))));
        let listen: Value = serde_json::from_str(fake.sent.lock()[0].json.as_deref().unwrap()).unwrap();
        assert_eq!(listen["payload"][0]["listened_at"], at / 1000);
        assert_eq!(listen["listen_type"], "single");
    }

    #[test]
    fn a_direct_listen_survives_an_interrupted_now_playing_request() {
        use futures_util::FutureExt;

        let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        profile(&c, vec![listenbrainz()], true);
        let at = crate::db::now_ms() - 240_000;
        // The server accepted A, then stalled announcing B. ListenBrainz is offline.
        fake.route("/rest/scrobble", crate::client::tests::OK);
        *fake.held_route.lock() = Some("&id=b&submission=false".into());
        assert!(c.scrobble(played(Some("a"), at, Some("b"))).now_or_never().is_none());
        assert!(fake.asked().iter().any(|url| url.ends_with("&id=b&submission=false")));
        assert_eq!(waiting(&c), 1);

        fake.release();
        fake.sent.lock().clear();
        fake.route("/submit-listens", "{}");
        block(c.flush_pending()).unwrap();
        block(c.flush_pending()).unwrap();
        let sent = fake.sent.lock();
        assert_eq!(sent.len(), 1);
        let listen: Value = serde_json::from_str(sent[0].json.as_deref().unwrap()).unwrap();
        assert_eq!(listen["payload"][0]["track_metadata"]["track_name"], "Ta");
        assert_eq!(listen["payload"][0]["listened_at"], at / 1000);
        assert_eq!(waiting(&c), 0);
    }

    #[test]
    fn reconnect_after_a_profile_switch_preserves_the_old_profiles_listens() {
        let (c, fake) = client(NetProfile::default());
        profile(&c, vec![listenbrainz()], false);
        block(c.scrobble(played(Some("a"), crate::db::now_ms(), None)));
        assert_eq!(waiting(&c), 1);
        c.core.session.settings.put(StoredPrefs { active_server_id: "other".into(), ..Default::default() });
        fake.asked.lock().clear();
        block(c.flush_pending()).unwrap();
        assert_eq!(waiting(&c), 1);
        assert!(fake.asked().is_empty());
    }

    #[test]
    fn now_playing_on_a_reachable_server_retries_the_previous_listen() {
        let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        profile(&c, Vec::new(), true);
        block(c.scrobble(played(Some("a"), 5_000, None)));
        assert_eq!(c.unsent().unwrap().waiting, 1);
        fake.route("/rest/scrobble", crate::client::tests::OK);
        block(c.scrobble(played(None, 0, Some("b"))));
        assert_eq!(c.unsent().unwrap().waiting, 0);
        assert!(fake.asked().last().unwrap().ends_with("&id=a&submission=true&time=5000"));
    }

    #[test]
    fn playback_reports_learn_from_the_first_announcement_at_zero() {
        let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        profile(&c, Vec::new(), true);
        fake.route("/rest/scrobble", r#"{"subsonic-response":{"status":"ok","type":"navidrome","serverVersion":"0.64.2","openSubsonic":true}}"#);
        fake.route("/rest/reportPlayback", crate::client::tests::OK);
        block(c.scrobble_at(played(None, 0, Some("a")), PlaybackPosition { order: 1, ms: 0, pace: 1.0, playing: true }));
        block(c.playback_position(crate::ItemKey::own("a"), 1, PlaybackPosition { order: 2, ms: 5000, pace: 1.0, playing: false }));
        let asked = fake.asked();
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(asked[0].ends_with("&id=a&submission=false"));
        assert!(asked[1].contains("state=paused&positionMs=5000&"));
    }

    #[test]
    fn playback_reports_learn_from_an_unnamed_subsonic_server() {
        let (c, fake) = client(NetProfile { url: "http://legacy".into(), ..Default::default() });
        profile(&c, Vec::new(), true);
        fake.route("/rest/scrobble", r#"{"subsonic-response":{"status":"ok","version":"1.15.0"}}"#);
        for (order, song) in [(1, "a"), (2, "b")] {
            block(c.scrobble_at(played(None, 0, Some(song)), PlaybackPosition { order, ms: 0, pace: 1.0, playing: true }));
        }
        let asked = fake.asked();
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(asked.iter().all(|url| url.ends_with("submission=false")));
    }

    #[test]
    fn playback_reports_skip_discovery_on_a_known_legacy_server() {
        let (c, fake) = client(NetProfile { url: "http://legacy".into(), ..Default::default() });
        profile(&c, Vec::new(), true);
        c.core.heard_from_server(crate::ServerInfo { server_type: "legacy".into(), ..Default::default() });
        fake.route("/rest/scrobble", crate::client::tests::OK);
        block(c.scrobble_at(played(None, 0, Some("a")), PlaybackPosition { order: 1, ms: 0, pace: 1.0, playing: true }));
        let asked = fake.asked();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].ends_with("&id=a&submission=false"));
    }

    #[test]
    fn playback_reports_do_not_repeat_a_start_on_a_server_outage() {
        let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        profile(&c, Vec::new(), true);
        c.core.heard_from_server(crate::ServerInfo {
            server_type: "navidrome".into(), server_version: "0.64.2".into(), open_subsonic: true, ..Default::default()
        });
        fake.answers.lock().push_back(Ok((503, Vec::new())));
        block(c.scrobble_at(played(None, 0, Some("a")), PlaybackPosition { order: 1, ms: 0, pace: 1.0, playing: true }));
        let asked = fake.asked();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0].contains("/rest/reportPlayback?"));
    }

    #[test]
    fn playback_reports_use_known_navidrome_and_fall_back_once_for_a_proxy() {
        for blocked in [false, true] {
            let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
            profile(&c, Vec::new(), true);
            c.core.heard_from_server(crate::ServerInfo {
                server_type: "navidrome".into(), server_version: "0.65.0 (build)".into(), open_subsonic: true, ..Default::default()
            });
            fake.route("/rest/scrobble", crate::client::tests::OK);
            if blocked {
                fake.answers.lock().push_back(Ok((404, Vec::new())));
            } else {
                fake.route("/rest/reportPlayback", crate::client::tests::OK);
            }
            for (order, song) in [(1, "a"), (2, "b")] {
                block(c.scrobble_at(played(None, 0, Some(song)), PlaybackPosition { order, ms: 0, pace: 1.0, playing: true }));
            }
            let asked = fake.asked();
            assert!(asked[0].contains("/rest/reportPlayback?"), "{asked:?}");
            if blocked {
                assert_eq!(asked.len(), 3);
                assert!(asked[1..].iter().all(|u| u.ends_with("submission=false")));
            } else {
                assert_eq!(asked.len(), 2);
                assert!(asked[1].contains("mediaId=b&"));
            }
        }
    }

    #[test]
    fn slow_playback_reports_only_send_the_last_waiting_position() {
        use futures_util::FutureExt;
        let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        profile(&c, Vec::new(), true);
        fake.route("/rest/getOpenSubsonicExtensions", r#"{"subsonic-response":{"status":"ok","openSubsonicExtensions":[{"name":"playbackReport","versions":[1]}]}}"#);
        fake.route("/rest/reportPlayback", crate::client::tests::OK);
        *fake.held_route.lock() = Some("/rest/reportPlayback".into());
        let at = |order| PlaybackPosition { order, ms: order as i64 * 100, pace: 1.0, playing: true };
        let mut first = Box::pin(c.scrobble_at(played(None, 0, Some("a")), at(1)));
        assert!(first.as_mut().now_or_never().is_none());
        let mut pending = (2..=51).map(|i| Box::pin(c.playback_position(crate::ItemKey::own("a"), 1, at(i)))).collect::<Vec<_>>();
        for update in &mut pending {
            assert!(update.as_mut().now_or_never().is_none());
        }
        fake.release();
        block(first);
        for update in pending {
            block(update);
        }
        let asked = fake.asked();
        assert_eq!(asked.len(), 3, "{asked:?}");
        assert!(asked[2].contains("positionMs=5100&"));
    }

    #[test]
    fn late_playback_reports_cannot_undo_a_seek_or_lose_a_play() {
        let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let at = |order, ms| PlaybackPosition { order, ms, pace: 1.25, playing: true };
        let update = |order, ms| c.playback_position(crate::ItemKey::own("b"), 2, at(order, ms));
        profile(&c, Vec::new(), false);
        block(c.scrobble_at(played(None, 0, Some("a")), at(1, 0)));
        block(update(2, 1500));
        assert!(fake.asked().is_empty());
        profile(&c, Vec::new(), true);
        fake.route("/rest/getOpenSubsonicExtensions", r#"{"subsonic-response":{"status":"ok","openSubsonicExtensions":[{"name":"playbackReport","versions":[1]}]}}"#);
        fake.route("/rest/reportPlayback", crate::client::tests::OK);
        fake.route("/rest/scrobble", crate::client::tests::OK);
        block(update(5, 8000));
        block(update(4, 6000));
        block(c.scrobble_at(played(Some("a"), 5000, Some("b")), at(3, 0)));
        let asked = fake.asked();
        assert_eq!(asked.len(), 3, "{asked:?}");
        assert!(asked[1].ends_with("&mediaId=b&state=playing&positionMs=8000&ignoreScrobble=true&playbackRate=1.25"));
        assert!(asked[2].ends_with("&id=a&submission=true&time=5000"));
    }

    /// The server is told when the profile's switch for it is on and the rules let it count plays.
    #[test]
    fn the_server_is_told_when_its_switch_is_on() {
        for on in [false, true] {
            let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
            c.core.set_rules(crate::browse::ProfileRules { scrobbles: true, ..Default::default() });
            profile(&c, Vec::new(), on);
            fake.answer(crate::client::tests::OK);
            fake.answer(crate::client::tests::OK);
            block(c.scrobble(played(Some("a"), 5_000, Some("b"))));
            let asked = fake.asked();
            let expected = if on { vec!["&id=a&submission=true&time=5000", "&id=b&submission=false"] } else { vec![] };
            assert_eq!(asked.len(), expected.len(), "{asked:?}");
            for (url, end) in asked.iter().zip(expected) {
                assert!(url.contains("/rest/scrobble") && url.ends_with(end), "{url}");
            }
        }
    }

    /// While the settings may not be the saved ones (a repair lost them), no waiting play is dropped for
    /// an account they don't name: the saved settings may still have it.
    #[test]
    fn settings_a_repair_lost_drop_no_waiting_play() {
        let (c, _) = client(NetProfile::default());
        let dir = nori_testdir::TempDir::new("scrobble-unsaved");
        let path = dir.join("nori.db").display().to_string();
        std::fs::write(&path, vec![0x5a; 16384]).unwrap();
        c.core.session.settings.open(&path).unwrap();
        assert!(!c.core.session.settings.saved());
        c.core.waiting_add("fm", &Track::of(&song("1")).unwrap(), crate::db::now_ms()).unwrap();
        block(c.scrobble(played(Some("2"), crate::db::now_ms(), None)));
        assert_eq!(waiting(&c), 1);
    }

    /// In a group, a play goes to the accounts of the member its song comes from, not the other's.
    #[test]
    fn a_groups_play_goes_to_its_members_accounts() {
        let (c, _) = client(NetProfile::default());
        c.core.session.settings.open("").unwrap();
        let member = |id: &str, account: SavedScrobbler| SavedServer { id: id.into(), scrobblers: vec![account], ..Default::default() };
        let group = SavedServer { id: c.core.id.clone(), kind: crate::settings::ServerKind::Group, members: vec!["m1".into(), "m2".into()], ..Default::default() };
        c.core.session.settings.put(StoredPrefs { servers: vec![group, member("m1", lastfm()), member("m2", listenbrainz())], active_server_id: c.core.id.clone(), ..Default::default() });
        let theirs = Song { source: Some("m1".into()), ..song("1") };
        block(c.scrobble(ScrobbleSend { counted: Some(theirs), counted_at: 1_000, ..Default::default() }));
        let kept = |account: &str| c.core.db.lock().query_row("SELECT count(*) FROM scrobbles_waiting WHERE account=?1", [account], |r| r.get::<_, u32>(0)).unwrap();
        assert_eq!((kept("fm"), kept("lb")), (1, 0), "m1's account alone");
    }

    /// A waiting play whose row doesn't decode (a value not of its column's kind, as a damaged file
    /// SQLite still reads leaves it) is left out; the others are sent.
    #[test]
    fn a_damaged_waiting_play_leaves_the_others() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        for (id, at) in [("1", 1_000), ("2", 2_000), ("3", 3_000)] {
            core.waiting_add("fm", &Track::of(&song(id)).unwrap(), at).unwrap();
        }
        core.db.lock().execute("UPDATE scrobbles_waiting SET duration='long' WHERE title='T2'", []).unwrap();
        let titles: Vec<String> = core.waiting("fm").unwrap().into_iter().map(|(_, t, _)| t.title).collect();
        assert_eq!(titles, ["T1", "T3"]);
    }
}
