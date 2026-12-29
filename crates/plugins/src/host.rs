//! The host interfaces a plugin calls, over what the rest of nori gives the plugin host ([`Side`]).

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};

use nori_net::transport::{Exchange, FailureKind, HttpMethod, Transport, TransportError};

use crate::runtime::nori::plugin::{http, log, notices, parts, rows, settings, store};
use crate::runtime::points::provider::Page;
use crate::runtime::{types, Host};

/// A value of a plugin's row or one of nori's settings.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Value {
    Switch(bool),
    Choice(u32),
    Flags(u64),
    Level(f64),
    Text(String),
}

impl From<types::Value> for Value {
    fn from(v: types::Value) -> Value {
        match v {
            types::Value::Switch(b) => Value::Switch(b),
            types::Value::Choice(c) => Value::Choice(c),
            types::Value::Flags(f) => Value::Flags(f),
            types::Value::Level(l) => Value::Level(l),
            types::Value::Text(t) => Value::Text(t),
        }
    }
}

impl From<Value> for types::Value {
    fn from(v: Value) -> types::Value {
        match v {
            Value::Switch(b) => types::Value::Switch(b),
            Value::Choice(c) => types::Value::Choice(c),
            Value::Flags(f) => types::Value::Flags(f),
            Value::Level(l) => types::Value::Level(l),
            Value::Text(t) => types::Value::Text(t),
        }
    }
}

impl Value {
    /// As kept in a plugin's store: a tag, then the value.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Value::Switch(b) => vec![0, *b as u8],
            Value::Choice(c) => [&[1][..], &c.to_le_bytes()].concat(),
            Value::Flags(f) => [&[2][..], &f.to_le_bytes()].concat(),
            Value::Level(l) => [&[3][..], &l.to_le_bytes()].concat(),
            Value::Text(t) => [&[4][..], t.as_bytes()].concat(),
        }
    }

    pub fn decode(b: &[u8]) -> Option<Value> {
        let (&tag, rest) = b.split_first()?;
        Some(match tag {
            0 => Value::Switch(*rest.first()? != 0),
            1 => Value::Choice(u32::from_le_bytes(rest.try_into().ok()?)),
            2 => Value::Flags(u64::from_le_bytes(rest.try_into().ok()?)),
            3 => Value::Level(f64::from_le_bytes(rest.try_into().ok()?)),
            4 => Value::Text(String::from_utf8(rest.to_vec()).ok()?),
            _ => return None,
        })
    }

    /// As the settings read an override: `true`/`false`, a choice's index, a number, the text.
    pub fn text(&self) -> String {
        match self {
            Value::Switch(b) => b.to_string(),
            Value::Choice(c) => c.to_string(),
            Value::Flags(f) => f.to_string(),
            Value::Level(l) => l.to_string(),
            Value::Text(t) => t.clone(),
        }
    }

    /// As a sound stage reads a row: switches 0 or 1, choices their index.
    pub fn number(&self) -> Option<f64> {
        match self {
            Value::Switch(b) => Some(*b as u8 as f64),
            Value::Choice(c) => Some(*c as f64),
            Value::Level(l) => Some(*l),
            Value::Flags(_) | Value::Text(_) => None,
        }
    }
}

/// What the plugin host is given by the session that runs it.
pub trait Side: Send + Sync {
    /// The user's stored value of nori's setting `key`.
    fn stored(&self, key: &str) -> Option<Value>;
    /// Its value in effect, overrides applied.
    fn effective(&self, key: &str) -> Option<Value>;
    /// What plugin `id` lays over the settings changed (its overrides, rows, place or being on): they
    /// are derived again.
    fn laid(&self, id: &str);
    /// A status row's line changed (words from the plugin's strings).
    fn status(&self, id: &str, row: &str, words: &str, args: &[String]);
    /// A row is hidden or greyed (on top of its manifest's own conditions).
    fn shown(&self, id: &str, row: &str, shown: bool, enabled: bool);
    fn notice(&self, id: &str, problem: bool, words: &str, args: &[String]);
    /// The controlled devices or what they report changed ([`crate::Plugins::controlled`]).
    fn devices_changed(&self) {}
    /// Starts or stops browsing mDNS for `kind` ("_googlecast._tcp"); what is found goes to
    /// [`crate::Plugins::discovered`]. Asked only while a plugin browses it.
    fn browse(&self, _kind: &str, _on: bool) {}
    /// Holds the platform's multicast lock (Android's `MulticastLock`) while on: a plugin's socket is in
    /// a multicast group.
    fn multicast(&self, _on: bool) {}
    /// A cast started, changed (its device's state), or ended (None): the client holds what the
    /// platform needs for it while one runs.
    fn cast(&self, _cast: Option<&crate::Cast>) {}
    /// A deep sink takes a burst (true) or has it all (false): Android holds the Wi-Fi lock meanwhile.
    fn streaming(&self, _on: bool) {}
    /// A cast's device's button, as a media button's press.
    fn pressed(&self, _press: nori_model::deciders::Press) {}
    /// A plugin asks the player to do `c` (it may: its manifest says so).
    fn control(&self, _c: crate::Control) {}
    /// Opens plugin `id`'s provider's sign-in page at `url`, for its account of profile `profile`; false
    /// where the client has none.
    fn sign_in(&self, _id: &str, _profile: &str, _url: &str) -> bool {
        false
    }
    /// Keep on only these wake receivers.
    fn wake(&self, _events: &[crate::WakeEvent]) {}
    /// The commands other apps may run now; none: no receiver.
    fn commands(&self, _commands: &[crate::Command]) {}
    /// Say whether the screen is on ([`crate::Plugins::screen`]) from now on, or stop.
    fn watch_screen(&self, _on: bool) {}
    /// Plugin `id`'s asset `name` is now at `state`.
    fn asset(&self, _id: &str, _name: &str, _state: crate::AssetState) {}
    /// Say each change of the settings to [`crate::Plugins`] from now on, or stop.
    fn watch_settings(&self, _on: bool) {}
    /// How the run before ended, read once as the plugins open (safe.rs).
    fn last_exit(&self) -> crate::LastExit {
        crate::LastExit::Unknown
    }
    /// A plugin's notification buttons would answer otherwise now: the client asks for them again
    /// ([`crate::Plugins::notification_buttons`]).
    fn buttons_changed(&self) {}
    /// The user's switch turns every plugin off (their own switches kept).
    fn all_off(&self) -> bool {
        false
    }
    /// Whether a plugin's update waits for the user: a build a store installed (F-Droid, Flathub, Nix)
    /// downloads no code they didn't choose.
    fn asks_before_updates(&self) -> bool {
        false
    }
    /// The folders a plugin's pipes are looked for in, in order, on Linux and macOS.
    fn pipe_folders(&self) -> Vec<std::path::PathBuf> {
        crate::pipes::folders()
    }
}

/// Where a plugin's overrides are kept in its store.
pub(crate) const OVERRIDES: &str = "nori/override/";

fn error(kind: types::ErrorKind, detail: impl Into<String>) -> types::Error {
    types::Error { kind, detail: detail.into() }
}

impl types::Host for Host {}

impl log::Host for Host {
    /// nori's log has one level.
    fn write(&mut self, _level: log::Level, line: String) {
        nori_model::alog::info(&format!("plugin {}: {line}", self.id));
    }
}

impl store::Host for Host {
    fn get(&mut self, key: String) -> Option<Vec<u8>> {
        self.store.get(&key)
    }

    fn set(&mut self, key: String, value: Vec<u8>) -> Result<(), types::Error> {
        if key.starts_with("nori/") {
            return Err(error(types::ErrorKind::Refused, "nori/ is the host's"));
        }
        self.store.set(&key, &value).then_some(()).ok_or_else(|| error(types::ErrorKind::Refused, "over the store's cap"))
    }

    fn remove(&mut self, key: String) {
        if !key.starts_with("nori/") {
            self.store.remove(&key);
        }
    }

    fn keys(&mut self, prefix: String) -> Vec<String> {
        self.store.keys(&prefix).into_iter().filter(|k| !k.starts_with("nori/")).collect()
    }
}

/// The host of an http(s) URL.
pub(crate) fn host_of(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    Some(match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None => host.split(':').next().unwrap_or(host),
    })
}

/// An answer to a plugin's request.
type Answered = Result<http::Response, types::Error>;

/// A request's id and its answer as it comes; None when the call's caller has gone.
type Came = Option<(u64, Answered)>;

/// The most requests a plugin may have on their way at once.
const STARTED_MAX: usize = 16;

/// The requests a plugin started and has not taken the answers of: each runs on a thread of its own,
/// so those started together are on their way at once.
pub(crate) struct Started {
    next: u64,
    /// By id: its answer, or none while it is on its way.
    answers: HashMap<u64, Option<Answered>>,
    sent: std::sync::mpsc::Sender<Came>,
    came: std::sync::mpsc::Receiver<Came>,
    /// Who waits for the call running now, when it can go before the answer ([`crate::Worker::call`]).
    caller: Option<Arc<Caller>>,
    /// The read running now, when a song may take its turn ([`crate::Worker::read`]).
    pub(crate) reading: Option<Reading>,
}

impl Default for Started {
    fn default() -> Self {
        let (sent, came) = std::sync::mpsc::channel();
        Started { next: 0, answers: HashMap::new(), sent, came, caller: None, reading: None }
    }
}

impl Started {
    /// The call running from now on is `caller`'s; None after it.
    pub(crate) fn answering(&mut self, caller: Option<Arc<Caller>>) {
        if let Some(c) = &caller {
            *c.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(self.sent.clone());
        }
        self.caller = caller;
    }

    /// The call that started the requests left has ended: no one will take their answers, so they
    /// free their places, and what still comes for it (a late answer, its caller leaving) goes nowhere.
    pub(crate) fn call_ended(&mut self) {
        if self.caller.is_some() || !self.answers.is_empty() {
            (self.sent, self.came) = std::sync::mpsc::channel();
        }
        self.answers.clear();
    }

    /// Request `id` of the call running was answered.
    fn answered(&mut self, id: u64, answer: Answered) {
        let Some(slot) = self.answers.get_mut(&id) else { return };
        if let Some((r, asked)) = self.reading.as_mut().and_then(|r| r.asked.remove(&id).map(|a| (r, a))) {
            r.hears(asked, &answer);
        }
        *slot = Some(answer);
    }

    fn gone(&self) -> bool {
        self.caller.as_ref().is_some_and(|c| c.gone.load(std::sync::atomic::Ordering::Acquire))
    }

    /// What drops a request of the call running when its caller goes: None for a call no one leaves;
    /// an error once it has gone.
    pub(crate) fn ending(&self) -> Result<Option<futures_channel::oneshot::Receiver<()>>, types::Error> {
        self.caller.as_ref().map(|c| c.on_its_way().ok_or_else(caller_gone)).transpose()
    }
}

/// The most bytes of answers a read keeps for its next turn; what comes after them is asked again.
const HEARD_MAX: usize = 16 << 20;

/// A request as a read asks it again: its method, address and body. Its headers may differ each time (a
/// signature of the time).
type Asked = (http::Method, String, Option<Vec<u8>>);

/// A read that stops at its next request once a song's address waits for the plugin, and is made again
/// after it: what its requests answered is kept, so it goes on from there.
pub(crate) struct Reading {
    /// The calls waiting that go before it.
    first: Arc<AtomicUsize>,
    /// The answers its earlier turns heard, in the order asked, and those of this one.
    earlier: Vec<(Asked, http::Response)>,
    heard: Vec<(Asked, http::Response)>,
    bytes: usize,
    /// Its requests on their way, by id.
    asked: HashMap<u64, Asked>,
    /// This turn ended early: what it says is no answer.
    stopped: bool,
    /// This turn asked something already.
    begun: bool,
    /// How many parts of its answer were shown in all, and how many came in this turn.
    shown: usize,
    came: usize,
}

impl Reading {
    pub(crate) fn new(first: Arc<AtomicUsize>) -> Reading {
        Reading { first, earlier: Vec::new(), heard: Vec::new(), bytes: 0, asked: HashMap::new(), stopped: false, begun: false, shown: 0, came: 0 }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped
    }

    /// Ready for its next turn.
    pub(crate) fn again(&mut self) {
        let mut heard = std::mem::take(&mut self.heard);
        // Those it did not come to ask again in this turn.
        heard.append(&mut self.earlier);
        self.earlier = heard;
        self.asked.clear();
        self.stopped = false;
        self.begun = false;
        self.came = 0;
    }

    /// What answers `asked` without sending it: an earlier turn's answer, or a refusal once a song waits. A
    /// turn's first request always goes: it may be the account's (cookies renewed), whose failure a plugin
    /// remembers, and each turn gets on.
    fn answers(&mut self, asked: &Asked) -> Option<Answered> {
        let first = !std::mem::replace(&mut self.begun, true);
        if let Some(i) = self.earlier.iter().position(|(a, _)| a == asked) {
            let (asked, answer) = self.earlier.remove(i);
            self.heard.push((asked, answer.clone()));
            return Some(Ok(answer));
        }
        if self.stopped || (!first && self.first.load(Ordering::Acquire) > 0) {
            self.stopped = true;
            return Some(Err(error(types::ErrorKind::Refused, "a song goes first")));
        }
        None
    }

    /// `asked` was answered with `answer`, kept for the next turn when it is a good one.
    fn hears(&mut self, asked: Asked, answer: &Answered) {
        let Ok(r) = answer else { return };
        let bytes = r.body.len() + asked.2.as_ref().map_or(0, Vec::len);
        if !(200..300).contains(&r.status) || self.bytes + bytes > HEARD_MAX {
            return;
        }
        self.bytes += bytes;
        // The cookies it set were taken as it came: later ones may have replaced them since.
        let headers = r.headers.iter().filter(|h| !h.name.eq_ignore_ascii_case("set-cookie")).cloned().collect();
        self.heard.push((asked, http::Response { status: r.status, headers, body: r.body.clone() }));
    }

    /// Whether the part it shows now is new: a turn made again shows only what earlier ones did not.
    fn shows(&mut self) -> bool {
        if self.stopped {
            return false;
        }
        self.came += 1;
        let new = self.came > self.shown;
        self.shown = self.shown.max(self.came);
        new
    }
}

/// The caller of a plugin's call, which may go before the call is answered (a search typed over): then
/// its requests on their way are dropped and answer at once, and it starts no more, so the plugin's
/// thread goes on to the calls still awaited.
#[derive(Default)]
pub(crate) struct Caller {
    gone: std::sync::atomic::AtomicBool,
    /// Wakes the call waiting for its requests.
    wake: std::sync::Mutex<Option<std::sync::mpsc::Sender<Came>>>,
    /// Each request on its way ends when its sender drops.
    on_their_way: std::sync::Mutex<Vec<futures_channel::oneshot::Sender<()>>>,
}

impl Caller {
    /// Ends when the caller goes; None once it has. Checked under the lock [`Caller::leave`] clears
    /// the requests under, so none starts unseen as it goes.
    fn on_its_way(&self) -> Option<futures_channel::oneshot::Receiver<()>> {
        let mut on_their_way = self.on_their_way.lock().unwrap_or_else(PoisonError::into_inner);
        if self.gone.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        // Those answered dropped their ends.
        on_their_way.retain(|end| !end.is_canceled());
        let (end, ended) = futures_channel::oneshot::channel();
        on_their_way.push(end);
        Some(ended)
    }

    pub(crate) fn leave(&self) {
        self.gone.store(true, std::sync::atomic::Ordering::Release);
        self.on_their_way.lock().unwrap_or_else(PoisonError::into_inner).clear();
        if let Some(wake) = self.wake.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            let _ = wake.send(None);
        }
    }
}

fn caller_gone() -> types::Error {
    error(types::ErrorKind::Refused, "its caller has gone")
}

impl Host {
    /// Whether `host` is one of the open profile's servers, with `server` among its hosts, or a public
    /// host, with `*` among them and the user's leave.
    pub(crate) fn reaches_beyond_names(&self, host: &str) -> bool {
        let server = || {
            let urls = self.plugins().and_then(|p| p.library()).map(|l| l.server_urls()).unwrap_or_default();
            urls.iter().filter_map(|u| host_of(u)).any(|s| s.eq_ignore_ascii_case(host))
        };
        (self.manifest.server() && server()) || (self.manifest.any_host() && self.pipes.any_host() && crate::lan::public(host))
    }

    /// `request` as the transport sends it, once the manifest allows its host.
    fn exchange(&self, request: http::Request) -> Result<(Arc<dyn Transport>, Exchange), types::Error> {
        let host = host_of(&request.url).ok_or_else(|| error(types::ErrorKind::Refused, "not an http(s) URL"))?;
        let on_lan = || self.manifest.lan() && crate::lan::private_addresses(host, 0).is_some();
        if !self.manifest.reaches(host) && !self.reaches_beyond_names(host) && !on_lan() {
            return Err(error(types::ErrorKind::Refused, format!("{host} is not among its net hosts")));
        }
        let transport = match &self.through {
            Some(t) => t.clone(),
            None => self.transport.lock().unwrap_or_else(PoisonError::into_inner).clone().ok_or_else(|| error(types::ErrorKind::Network, "no transport yet"))?,
        };
        let headers: HashMap<String, String> = request.headers.into_iter().map(|h| (h.name, h.value)).collect();
        let method = match request.method {
            http::Method::Get => HttpMethod::Get,
            http::Method::Head => HttpMethod::Head,
            http::Method::Post => HttpMethod::Post,
            http::Method::Put => HttpMethod::Put,
            http::Method::Patch => HttpMethod::Patch,
            http::Method::Delete => HttpMethod::Delete,
        };
        let exchange = Exchange { url: request.url, headers, body: request.body, method: Some(method), timeout_ms: request.timeout_ms.unwrap_or(0), ..Default::default() };
        Ok((transport, exchange))
    }
}

/// `exchange` sent through `transport`, waited for; dropped as soon as `ended` is (its caller has gone),
/// and never sent once it has.
fn sent(transport: &dyn Transport, exchange: Exchange, ended: Option<futures_channel::oneshot::Receiver<()>>) -> Answered {
    unless_ended(async { answered(transport.send(exchange).await) }, ended)
}

/// `asked`'s answer, waited for on this thread; dropped as soon as `ended` is, and never begun once it has.
pub(crate) fn unless_ended<T>(asked: impl Future<Output = Result<T, types::Error>>, mut ended: Option<futures_channel::oneshot::Receiver<()>>) -> Result<T, types::Error> {
    let mut asked = std::pin::pin!(asked);
    nori_tasks::block_on(std::future::poll_fn(|cx| {
        if let Some(ended) = ended.as_mut() {
            if std::pin::Pin::new(ended).poll(cx).is_ready() {
                return std::task::Poll::Ready(Err(caller_gone()));
            }
        }
        asked.as_mut().poll(cx)
    }))
}

fn answered(r: Result<nori_net::transport::TransportResponse, TransportError>) -> Answered {
    match r {
        Ok(r) => Ok(http::Response {
            status: r.status,
            headers: r.headers.into_iter().map(|h| types::Header { name: h.name, value: h.value }).collect(),
            body: r.body,
        }),
        Err(TransportError::Failed { kind: FailureKind::Timeout, .. }) => Err(error(types::ErrorKind::Timeout, "timed out")),
        Err(e) => Err(error(types::ErrorKind::Network, e.to_string())),
    }
}

impl http::Host for Host {
    fn fetch(&mut self, request: http::Request) -> Answered {
        let asked = self.started.reading.is_some().then(|| (request.method, request.url.clone(), request.body.clone()));
        // Its host looked up first: a caller that goes meanwhile is seen before anything is sent.
        let (transport, exchange) = self.exchange(request)?;
        let ended = self.started.ending()?;
        if let Some(answer) = self.started.reading.as_mut().zip(asked.as_ref()).and_then(|(r, asked)| r.answers(asked)) {
            return answer;
        }
        let answer = self.mark.waiting(|| sent(&*transport, exchange, ended));
        if let Some((r, asked)) = self.started.reading.as_mut().zip(asked) {
            r.hears(asked, &answer);
        }
        answer
    }

    fn start(&mut self, request: http::Request) -> Result<u64, types::Error> {
        if self.started.answers.len() >= STARTED_MAX {
            return Err(error(types::ErrorKind::Refused, format!("more than {STARTED_MAX} requests on their way")));
        }
        let asked = self.started.reading.is_some().then(|| (request.method, request.url.clone(), request.body.clone()));
        let (transport, exchange) = self.exchange(request)?;
        let ended = self.started.ending()?;
        let s = &mut self.started;
        let id = s.next;
        s.next += 1;
        if let Some((r, asked)) = s.reading.as_mut().zip(asked) {
            if let Some(answer) = r.answers(&asked) {
                s.answers.insert(id, Some(answer));
                return Ok(id);
            }
            r.asked.insert(id, asked);
        }
        s.answers.insert(id, None);
        let to = s.sent.clone();
        std::thread::Builder::new()
            .name(format!("plugin {} http", self.id))
            .spawn(move || {
                let _ = to.send(Some((id, sent(&*transport, exchange, ended))));
            })
            .map_err(|e| error(types::ErrorKind::Network, e.to_string()))?;
        Ok(id)
    }

    /// An id never started (or already taken) counts as answered: [`http::Host::take`] says so. Once the
    /// call's caller has gone, every request still on its way is. Waiting for none answers at once, with
    /// an id never started.
    fn wait(&mut self, ids: Vec<u64>) -> u64 {
        if ids.is_empty() {
            return u64::MAX;
        }
        loop {
            let gone = self.started.gone();
            let s = &mut self.started;
            if gone {
                for slot in s.answers.values_mut().filter(|a| a.is_none()) {
                    *slot = Some(Err(caller_gone()));
                }
            }
            if let Some(&id) = ids.iter().find(|id| !matches!(s.answers.get(id), Some(None))) {
                return id;
            }
            match self.mark.waiting(|| s.came.recv()) {
                Ok(Some((id, answer))) => s.answered(id, answer),
                Ok(None) => {}
                Err(_) => return ids.first().copied().unwrap_or_default(),
            }
        }
    }

    fn take(&mut self, id: u64) -> Option<Answered> {
        let s = &mut self.started;
        while let Ok(came) = s.came.try_recv() {
            if let Some((done, answer)) = came {
                s.answered(done, answer);
            }
        }
        match s.answers.get(&id) {
            None => Some(Err(error(types::ErrorKind::Refused, format!("no request {id} on its way")))),
            Some(None) => None,
            Some(Some(_)) => s.answers.remove(&id).flatten(),
        }
    }
}

impl settings::Host for Host {
    fn stored(&mut self, key: String) -> Option<types::Value> {
        self.side.stored(&key).map(Into::into)
    }

    fn effective(&mut self, key: String) -> Option<types::Value> {
        self.side.effective(&key).map(Into::into)
    }

    fn override_(&mut self, values: Vec<(String, types::Value)>) -> Result<(), types::Error> {
        if let Some((k, _)) = values.iter().find(|(k, _)| !self.manifest.overrides.contains(k)) {
            return Err(error(types::ErrorKind::Refused, format!("{k} is not among its overrides")));
        }
        for (k, v) in values {
            self.store.set(&format!("{OVERRIDES}{k}"), &Value::from(v).encode());
        }
        self.side.laid(&self.id);
        Ok(())
    }

    fn clear(&mut self, keys: Vec<String>) {
        let keys = if keys.is_empty() { self.manifest.overrides.clone() } else { keys };
        for k in keys {
            self.store.remove(&format!("{OVERRIDES}{k}"));
        }
        self.side.laid(&self.id);
    }
}

impl rows::Host for Host {
    fn get(&mut self, row: String) -> Option<types::Value> {
        let stored = self.store.get(&format!("{}{row}", crate::ROWS)).and_then(|b| Value::decode(&b));
        stored.or_else(|| self.manifest.rows.iter().find(|r| r.id == row)?.initial()).map(Into::into)
    }

    fn set(&mut self, values: Vec<(String, types::Value)>) {
        let mut changed = false;
        for (row, value) in values {
            if self.manifest.rows.iter().any(|r| r.id == row) {
                let key = format!("{}{row}", crate::ROWS);
                let value = Value::from(value);
                let bytes = value.encode();
                if self.store.get(&key).as_deref() != Some(bytes.as_slice()) && self.store.set(&key, &bytes) {
                    changed = true;
                    if let Some(plugins) = self.plugins() {
                        plugins.home_changed(&self.id, &row, &value);
                    }
                }
            }
        }
        if changed {
            self.side.devices_changed();
        }
    }

    fn set_status(&mut self, row: String, words: String, args: Vec<String>) {
        self.side.status(&self.id, &row, &words, &args);
    }

    fn set_shown(&mut self, row: String, shown: bool, enabled: bool) {
        self.side.shown(&self.id, &row, shown, enabled);
    }
}

impl notices::Host for Host {
    fn show(&mut self, tone: notices::Tone, words: String, args: Vec<String>) {
        self.side.notice(&self.id, tone == notices::Tone::Problem, &words, &args);
    }
}

pub(crate) struct HomeFilters {
    selected: Option<String>,
    offered: Vec<(String, String)>,
}

impl Host {
    pub fn begin_home(&mut self, selected: Option<String>) {
        self.home_filters = Some(HomeFilters { selected, offered: Vec::new() });
    }

    pub fn end_home(&mut self) -> Vec<(String, String)> {
        self.home_filters.take().map(|h| h.offered).unwrap_or_default()
    }
}

impl crate::runtime::nori::plugin::home_filters::Host for Host {
    fn selected(&mut self) -> Option<String> {
        self.home_filters.as_ref()?.selected.clone()
    }

    fn offer(&mut self, filters: Vec<(String, String)>) {
        if let Some(home) = self.home_filters.as_mut().filter(|h| h.selected.is_none()) {
            home.offered = filters;
        }
    }
}

impl Host {
    /// Where the part shown now goes; None where no one looks, or an earlier turn of the read showed it.
    fn shown(&mut self) -> Option<&crate::worker::Parts> {
        let new = self.started.reading.as_mut().is_none_or(Reading::shows);
        self.parts.as_ref().filter(|_| new)
    }
}

impl parts::Host for Host {
    fn show_search(&mut self, matches: types::Found) {
        if let Some(shown) = self.shown() {
            shown(Page::Found(matches));
        }
    }

    fn show_playlist(&mut self, page: types::PlaylistPage) {
        if let Some(shown) = self.shown() {
            shown(Page::Playlist(page));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A song waiting stops a read only at its second request: the first may renew the account's cookies, and
    /// each turn gets on. What was answered is not asked again.
    #[test]
    fn a_read_stops_for_a_song_after_its_first_request() {
        let first = Arc::new(AtomicUsize::new(1));
        let mut reading = Reading::new(first.clone());
        let asked = |n: u32| -> Asked { (http::Method::Get, format!("https://a.example/{n}"), None) };
        let replay = |reading: &mut Reading, page: u32| {
            let answer = reading.answers(&asked(page)).expect("replayed").unwrap();
            assert_eq!(answer.body, page.to_le_bytes());
            assert_eq!(answer.headers.iter().map(|h| (h.name.as_str(), h.value.as_str())).collect::<Vec<_>>(), [("etag", "v1")], "a replay must not reset newer cookies");
        };
        for page in 0..3 {
            for earlier in 0..page {
                replay(&mut reading, earlier);
            }
            if page > 0 {
                assert!(matches!(reading.answers(&asked(page)), Some(Err(_))));
                assert!(reading.stopped());
                reading.again();
                first.store(0, Ordering::Release);
                for earlier in (0..page).rev() {
                    replay(&mut reading, earlier);
                }
            }
            assert!(reading.answers(&asked(page)).is_none());
            assert!(!reading.stopped());
            let headers = vec![types::Header { name: "Set-Cookie".into(), value: "sid=old".into() }, types::Header { name: "etag".into(), value: "v1".into() }];
            reading.hears(asked(page), &Ok(http::Response { status: 200, headers, body: page.to_le_bytes().to_vec() }));
            reading.again();
            first.store(1, Ordering::Release);
        }
    }

    /// A call with a caller who may leave, and one with none (a post, a hook) that left a request on its way.
    #[test]
    fn a_call_that_ended_leaves_nothing_for_the_next() {
        for with_caller in [true, false] {
            let mut started = Started::default();
            let caller = Arc::new(Caller::default());
            if with_caller {
                started.answering(Some(caller.clone()));
            } else {
                started.answers.insert(0, None);
            }
            let late = started.sent.clone();
            started.call_ended();
            started.answering(None);
            caller.leave();
            let _ = late.send(Some((0, Err(caller_gone()))));
            assert!(started.came.try_recv().is_err(), "its caller leaving, or a late answer, is kept for no one (with a caller: {with_caller})");
        }
    }

    /// Counts what it is asked to send.
    #[derive(Default)]
    struct Counted(std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl Transport for Counted {
        async fn get(&self, _: String, _: u32) -> Result<nori_net::transport::TransportResponse, TransportError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(nori_net::transport::TransportResponse { status: 200, body: Vec::new(), headers: Vec::new() })
        }
        async fn send(&self, e: Exchange) -> Result<nori_net::transport::TransportResponse, TransportError> {
            self.get(e.url, e.timeout_ms).await
        }
        fn address_changed(&self) {}
        fn network(&self) -> nori_net::transport::Network {
            nori_net::transport::Network::Unmetered
        }
    }

    #[test]
    fn a_request_whose_caller_left_before_it_went_is_never_sent() {
        let caller = Caller::default();
        let ended = caller.on_its_way();
        caller.leave();
        let transport = Counted::default();
        assert!(sent(&transport, Exchange::default(), ended).is_err());
        assert_eq!(transport.0.load(std::sync::atomic::Ordering::Relaxed), 0, "nothing went");
    }

    #[test]
    fn requests_answered_leave_nothing_behind_in_a_long_call() {
        let caller = Caller::default();
        for _ in 0..100 {
            drop(caller.on_its_way());
        }
        assert_eq!(caller.on_their_way.lock().unwrap().len(), 1, "only the last one's end");
    }

    #[test]
    fn values_keep_their_stored_representation() {
        let cases: [(Value, &[u8]); 5] = [
            (Value::Switch(true), &[0, 1]),
            (Value::Choice(3), &[1, 3, 0, 0, 0]),
            (Value::Flags(1 << 40), &[2, 0, 0, 0, 0, 0, 1, 0, 0]),
            (Value::Level(-1.5), &[3, 0, 0, 0, 0, 0, 0, 0xf8, 0xbf]),
            (Value::Text("é".into()), &[4, 0xc3, 0xa9]),
        ];
        for (value, bytes) in cases {
            assert_eq!(value.encode(), bytes);
            assert_eq!(Value::decode(bytes), Some(value));
        }
        assert_eq!(Value::decode(&[9]), None);
        assert_eq!(Value::decode(&[1, 3]), None, "truncated choice");
        assert_eq!(Value::decode(&[4, 0xc3]), None, "invalid UTF-8");
    }

    #[test]
    fn hosts_read_from_urls() {
        for (url, host) in [("https://music.youtube.com/youtubei/v1/browse?k=1", Some("music.youtube.com")), ("http://u:p@10.0.0.2:4533/rest", Some("10.0.0.2")), ("http://[::1]:80/", Some("::1")), ("file:///etc", None)] {
            assert_eq!(host_of(url), host, "{url}");
        }
    }
}
