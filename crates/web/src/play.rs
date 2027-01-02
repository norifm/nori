//! The player build: the session every client shares (`nori_host::session`) over the worker's `fetch`,
//! its engine driven by the worker (no threads), its sound pulled by the AudioWorklet through the page's
//! messages, its reports handed to the page as MessagePack.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::Arc;

use nori_core::automix::beats::{Cut, MixEnd};
use nori_core::look::clock_on;
use nori_core::lyrics_follow::LyricsNow;
use nori_core::pages::HeroPress;
use nori_core::remote::JamError;
use nori_core::rules::QueueMoment;
use nori_core::settings::SavedServer;
use nori_core::{LyricsTiming, OriginKind, PageOrigin, Song};
use nori_engine::words_elsewhere::ForWords;
use nori_engine::{AudioOutput, Body, ByteSource, Event, Feed, Filling, OpenError, OutputFormat, State};
use nori_host::player::{MixSource, QueueShown};
use nori_host::session::{Driven, Note, Open, Said, Session};
use nori_look::lyrics::LyricClock;
use nori_player::queue::PlaybackError;
use nori_tasks::{Local, OneThread};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;

use crate::fetch::Fetch;
use crate::pages::SongRow;
use crate::{error, error_value, net_error, net_failure, packed, unpack, Nori};

/// How far ahead of the ear the worklet is kept fed, ms. It asks for more twice in that time, so a worker
/// held up for half a second is not heard, and a change is heard at once: what the worklet holds is dropped
/// and made again.
const AHEAD_MS: u64 = 1000;

/// What the worklet is told to do, in order ([`Nori::orders`]).
#[derive(Serialize)]
#[serde(tag = "do", rename_all = "camelCase")]
enum Order {
    /// Stop where it is, keeping what it holds.
    Pause,
    /// Go on; with `at`, the first frame plays at that frame of the AudioContext's, what is late by then
    /// passed over.
    Resume { at: Option<f64> },
    /// Drop what it holds, answered with the frames dropped ([`Nori::flushed`]).
    Flush,
    /// Fade to `to` over `ms`, from `from` or where it is.
    Ramp { from: Option<f64>, to: f64, ms: i64 },
    /// The listener's volume, 0 to 1, laid over everything the engine does (the desktop's sound card
    /// level).
    Volume { level: f64 },
}

/// The AudioWorklet's side: what the worker pulls for it, and what it holds.
#[derive(Default)]
struct Card {
    feed: Option<Feed>,
    /// Reused across pulls. Only samples actually read cross into the worker's transfer buffer.
    samples: Vec<f32>,
    playing: bool,
    /// The AudioContext's rate.
    rate: u32,
    /// From the AudioContext to the ear, ms.
    ear_ms: f64,
    /// What is heard: the AudioContext's time, ms, less the time here ([`Nori::card_heard`]), and whether
    /// that is to be relied on: before there is an AudioContext, and just after it starts, it is a guess.
    heard_ms: f64,
    steady: bool,
    /// Frames pulled for the worklet, and those it had played when it last said so, up to the
    /// AudioContext's frame `frame`.
    sent: u64,
    played: u64,
    frame: f64,
    /// The music plays from `frame` on: the worklet said so, or was told when to start. Until then what is
    /// heard stands still.
    runs: bool,
    /// When the first frame after the next resume is to be heard ([`AudioOutput::start_at`]), ms from the
    /// time here to it in the AudioContext's.
    start_at: Option<f64>,
    orders: Vec<Order>,
    /// Flushes the worklet has not answered: nothing is pulled until it has given back what it dropped.
    flushing: u32,
}

/// How long an order and the music after it take to the worklet, ms.
const HAND_OVER_MS: f64 = 50.0;

/// The time on this worker's clock, ms since the epoch, as the page tells the AudioContext's.
fn time_ms() -> f64 {
    thread_local!(static CLOCK: Option<(web_sys::Performance, f64)> = js_sys::global().dyn_into::<web_sys::WorkerGlobalScope>().ok().and_then(|w| w.performance()).map(|p| { let origin = p.time_origin(); (p, origin) }));
    CLOCK.with(|c| c.as_ref().map_or_else(js_sys::Date::now, |(p, origin)| origin + p.now()))
}

impl Card {
    /// The feed, the samples it fills and how many frames the worklet can take, counting only playback it
    /// has reported.
    fn ready(&mut self) -> Option<(&mut Feed, &mut Vec<f32>, usize)> {
        if !self.playing || self.flushing > 0 {
            return None;
        }
        let feed = self.feed.as_mut()?;
        let room = (self.rate as u64 * AHEAD_MS / 1000).saturating_sub(self.sent.saturating_sub(self.played)) as usize;
        let frames = room.min(feed.available());
        (frames > 0).then_some((feed, &mut self.samples, frames))
    }

    /// The AudioContext's frame heard now.
    fn heard_frame(&self) -> f64 {
        (time_ms() + self.heard_ms) * self.rate as f64 / 1000.0
    }

    /// The AudioContext's frame after which the music sent has played: it is counted on its clock, as a
    /// message from the worklet comes when both threads get to it.
    fn end_frame(&self) -> f64 {
        self.frame + self.sent.saturating_sub(self.played) as f64
    }
}

/// The engine's output: the worklet, told at once what the engine does, so a pause, seek or skip is
/// heard now rather than after the music it holds.
struct Output(Arc<Mutex<Card>>);

impl AudioOutput for Output {
    fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
        let rate = self.0.lock().rate;
        Ok(OutputFormat { rate, channels: want.channels.min(2), bits: 0 })
    }

    fn start(&mut self, feed: Feed) -> Result<(), String> {
        self.0.lock().feed = Some(feed);
        Ok(())
    }

    fn pause(&mut self) {
        let mut card = self.0.lock();
        card.playing = false;
        card.orders.push(Order::Pause);
    }

    fn resume(&mut self) {
        let mut card = self.0.lock();
        card.playing = true;
        let at = card.start_at.take().map(|ms| (ms * card.rate as f64 / 1000.0).round());
        card.runs = at.is_some();
        card.frame = at.unwrap_or(card.frame);
        card.orders.push(Order::Resume { at });
    }

    fn latency_us(&self) -> u64 {
        let card = self.0.lock();
        let rate = card.rate.max(1) as f64;
        let ms = if card.playing && card.runs {
            (card.end_frame() - card.heard_frame()) * 1000.0 / rate
        } else {
            card.sent.saturating_sub(card.played) as f64 * 1000.0 / rate + card.ear_ms
        };
        (ms.max(0.0) * 1000.0) as u64
    }

    fn start_lead_us(&self) -> i64 {
        ((self.0.lock().ear_ms + HAND_OVER_MS) * 1000.0) as i64
    }

    fn keeps_time(&self) -> bool {
        // The worklet cannot take the new frames until it confirms the flush.
        let card = self.0.lock();
        card.steady && card.flushing == 0
    }

    fn start_at(&mut self, in_us: i64) {
        let mut card = self.0.lock();
        card.start_at = Some(time_ms() + in_us as f64 / 1000.0 + card.heard_ms);
    }

    fn rewind_us(&self) -> u64 {
        AHEAD_MS * 1000
    }

    fn takes_float(&mut self) -> bool {
        true
    }

    fn flush(&mut self) {
        let mut card = self.0.lock();
        card.flushing += 1;
        card.orders.push(Order::Flush);
    }

    /// On the worklet's own level, heard at once.
    fn fades(&self) -> bool {
        true
    }

    fn ramp(&mut self, from: Option<f32>, target: f32, ms: i64) {
        self.0.lock().orders.push(Order::Ramp { from: from.map(f64::from), to: target.into(), ms });
    }

    fn holding(&self) -> bool {
        let card = self.0.lock();
        card.sent > card.played
    }

    fn close(&mut self) {
        // What the worklet still holds was let go with the rest: it would play before the next music.
        if self.holding() {
            self.flush();
        }
        self.0.lock().feed = None;
    }
}

/// A function of the page's, called from the module's one thread.
#[derive(Clone)]
pub struct Js(OneThread<js_sys::Function>);

impl Js {
    fn call(&self) {
        let _ = self.0.call0(&JsValue::NULL);
    }

    fn say(&self, v: &Value) {
        crate::send_bytes(&self.0, &packed(v));
    }

    /// The worker echoes the request key with each end, even after the song was replaced.
    fn hand_ends(&self, request: u64, ends: Vec<Cut>) {
        let key = JsValue::from_str(&request.to_string());
        for cut in ends {
            let end = js_sys::Object::new();
            let x = js_sys::Float32Array::from(&cut.x[..]);
            let fields: [(&str, JsValue); 6] = [
                ("key", key.clone()), ("intro", (cut.end == MixEnd::Intro).into()),
                ("from", (cut.from_ms as f64).into()), ("rate", cut.rate.into()),
                ("coda", (cut.coda as f64).into()), ("x", x.into()),
            ];
            for (name, value) in fields {
                let _ = js_sys::Reflect::set(&end, &name.into(), &value);
            }
            let _ = self.0.call1(&JsValue::NULL, &end);
        }
    }

    /// Hands a part of a song on to the page's worker for its words: its number as `song` with `rate` and `x`, `lyrics` or
    /// `dropped`.
    fn hand_song(&self, song: u32, part: ForWords) {
        let fields: Vec<(&str, JsValue)> = match part {
            ForWords::Samples { rate, x } => vec![("rate", rate.into()), ("x", js_sys::Float32Array::from(&x[..]).into())],
            ForWords::Place { lyrics } => vec![("lyrics", js_sys::Uint8Array::from(&lyrics[..]).into())],
            ForWords::Dropped => vec![("dropped", true.into())],
        };
        let given = js_sys::Object::new();
        for (name, value) in std::iter::once(("song", song.into())).chain(fields) {
            let _ = js_sys::Reflect::set(&given, &name.into(), &value);
        }
        let _ = self.0.call1(&JsValue::NULL, &given);
    }
}

/// The player's songs are streamed into their loaders.
impl ByteSource for Fetch<Js> {
    fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
        Err("nothing blocks in a browser: the bytes are pushed".into())
    }

    fn push(&self, fill: Filling) -> Option<Filling> {
        let wake = self.0.clone();
        crate::stream::push(fill, move || wake.call());
        None
    }

    fn push_live(&self, tuning: nori_engine::Tuning) -> Option<nori_engine::Tuning> {
        let wake = self.0.clone();
        crate::stream::push_live(tuning, move || wake.call());
        None
    }
}

/// A profile's session, open.
struct Opened {
    host: Session,
    driven: RefCell<Driven>,
    queue: RefCell<Option<DisplayedQueue>>,
}

struct DisplayedQueue {
    shown: QueueShown,
    /// The first page request sent these rows. Overlapping reads can receive the same rows.
    since: Option<u32>,
    /// The rows sent before these, and the first request that got them: a page still on those is sent only
    /// what changed.
    sent: Option<(u32, QueueShown)>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum QueueUpdate<'a> {
    All(Rows<'a>),
    Changed { start: usize, end: usize, rows: Rows<'a>, order: &'a [u32] },
    Moved { places: Vec<u32> },
}

/// Write each song straight into the report, without keeping a second copy of the queue.
struct Rows<'a> {
    core: &'a nori_core::Core,
    shown: &'a QueueShown,
    order: &'a [u32],
}

impl Serialize for Rows<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Row<'a> {
            index: u32,
            #[serde(flatten)]
            song: Option<SongRow<'a>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            by: Option<&'a String>,
        }
        serializer.collect_seq(self.order.iter().map(|&index| {
            let song = self.shown.songs.get(index as usize).filter(|s| !s.id.is_empty());
            Row { index, song: song.map(|s| SongRow(self.core, s)), by: self.shown.by.get(&index) }
        }))
    }
}

impl DisplayedQueue {
    fn read(h: &Session, before: Option<Self>) -> Self {
        let shown = h.queue_shown(before.as_ref().map(|q| &q.shown));
        let Some(before) = before else { return Self { shown, since: None, sent: None } };
        let old = &before.shown;
        let same_songs = Arc::ptr_eq(&old.songs, &shown.songs) || (old.mirrored && shown.mirrored && old.songs == shown.songs);
        if same_songs && old.rows.order == shown.rows.order && old.by == shown.by {
            return Self { shown, ..before };
        }
        Self { shown, since: None, sent: before.now_sent() }
    }

    /// The rows a page may hold once these change.
    fn now_sent(self) -> Option<(u32, QueueShown)> {
        self.since.map(|at| (at, self.shown)).or(self.sent)
    }

    /// The rows for a page that got its own from request `held`: all of them; `{ places }`, where each stood
    /// among those it holds, when only their order changed and the page reads that (`moves`); or from those it
    /// holds how many it keeps at the start and at the end, the rows between and each row's list index:
    /// `{ start, end, rows, order }`.
    fn rows_for<'a>(&'a self, core: &'a nori_core::Core, held: Option<u32>, moves: bool) -> QueueUpdate<'a> {
        let sent = self.sent.as_ref().filter(|(at, _)| held.is_some_and(|held| held >= *at)).map(|(_, sent)| sent);
        if let Some(places) = sent.filter(|_| moves).and_then(|sent| self.shown.rows_moved(sent)) {
            return QueueUpdate::Moved { places };
        }
        let (start, end) = sent.map_or((0, 0), |sent| self.shown.rows_shared(sent));
        let order = &self.shown.rows.order;
        let rows = Rows { core, shown: &self.shown, order: &order[start..order.len() - end] };
        if start + end == 0 {
            QueueUpdate::All(rows)
        } else {
            QueueUpdate::Changed { start, end, rows, order }
        }
    }
}

/// The clock owns the word times. The page needs only the lines and how far to light them.
struct ShownLyrics {
    song: String,
    clock: LyricClock,
    timed: Vec<bool>,
}

impl ShownLyrics {
    fn swept(&self, active: i32) -> bool {
        usize::try_from(active).ok().and_then(|i| self.timed.get(i)).copied().unwrap_or(false)
    }
}

/// The player's state in the worker.
pub struct Live {
    tell: Js,
    wake: Js,
    /// Given each song's ends for the rhythm model ([`Js::hand_ends`]).
    hear: Js,
    /// Given songs for the words of their lyrics ([`Js::hand_song`]).
    spell: Js,
    card: Arc<Mutex<Card>>,
    /// What the session said since the last turn.
    said: Arc<Mutex<Vec<Said>>>,
    open: RefCell<Option<Opened>>,
    /// The page is out of sight.
    hidden: Cell<bool>,
    /// This browser cannot place words.
    wordless: Cell<bool>,
    lyrics: RefCell<Option<ShownLyrics>>,
}

impl Live {
    pub fn new(tell: js_sys::Function, wake: js_sys::Function, hear: js_sys::Function, spell: js_sys::Function) -> Live {
        Live { tell: Js(OneThread(tell)), wake: Js(OneThread(wake)), hear: Js(OneThread(hear)), spell: Js(OneThread(spell)), card: Arc::new(Mutex::new(Card { rate: 48_000, ..Card::default() })), said: Arc::default(), open: RefCell::default(), hidden: Cell::default(), wordless: Cell::default(), lyrics: RefCell::default() }
    }
}

impl Nori {
    pub(crate) fn enter(&self, profile: SavedServer) -> Result<(), JsValue> {
        self.leave_for(Some(&profile));
        let live = &self.live;
        let (said, wake) = (live.said.clone(), live.wake.clone());
        let out: nori_host::session::Out = Arc::new(move |s| {
            said.lock().push(s);
            wake.call();
        });
        let open = Open {
            queue: self.app.clone(),
            data: Path::new(""),
            http: Arc::new(Fetch(live.wake.clone())),
            member_net: Arc::new(|_: &str| None),
            // The browser's fetch keeps no connection of a profile's own.
            retake: Arc::new(|_: &SavedServer, _: &[SavedServer]| {}),
            profile: profile.clone(),
            kinds: self.kinds(),
            output: Box::new(Output(live.card.clone())),
            volume: {
                const VOLUME: &str = "web.volume";
                let settings = self.app.settings.clone();
                let initial = settings.app_value(VOLUME).and_then(|v| v.parse::<f32>().ok()).filter(|v| (0.0..=1.0).contains(v)).unwrap_or(1.0);
                // Level sets the card once at open. Only an actual change needs a database write.
                let saved = Mutex::new(initial);
                let (card, wake) = (live.card.clone(), live.wake.clone());
                nori_host::Level::new(
                    initial,
                    Some(Box::new(move |level| {
                        card.lock().orders.push(Order::Volume { level: level.into() });
                        wake.call();
                        if std::mem::replace(&mut *saved.lock(), level) != level {
                            settings.keep_app_value(VOLUME, level.to_string());
                        }
                    })),
                )
            },
            memory_mb: 128,
            covers: None,
            offline: false,
            mpris: None,
            device: nori_core::remote::RemoteMe { name: crate::device_name(), kind: nori_core::remote::wire::DeviceKind::Browser },
            discovery: None,
            sync: Some(self.sync.clone()),
            tasks: Arc::new(Local),
            keeps_music: false,
            decoders: nori_engine::Platform { aac: None, later: Some(crate::later::decoder) },
            out,
        };
        nori_player::decode::lend(crate::later::beside);
        let wake = live.wake.clone();
        let (host, mut driven) = Session::open_driven(open, move || wake.call()).map_err(|e| crate::unopened(&profile, e.unopened(), e))?;
        let hear = live.hear.clone();
        driven.read_ends_by(Box::new(move |_, request, ends| hear.hand_ends(request, ends)));
        if !live.wordless.get() {
            let (spell, wake) = (live.spell.clone(), live.wake.clone());
            driven.place_words_by(Box::new(move |song, part| spell.hand_song(song, part)), move || wake.call());
        }
        host.check();
        if live.hidden.get() {
            host.in_sight(false);
        }
        *live.open.borrow_mut() = Some(Opened { host, driven: RefCell::new(driven), queue: RefCell::default() });
        Ok(())
    }

    /// Tells the page what the lyrics view shows, keeping the words found on a clock at the position now:
    /// `{ kind: "lyrics", song, state: "looking" | "failed" | "shown", lyrics, readingMs, origin, timing }`.
    fn show_lyrics(&self, now: LyricsNow) {
        let (song, state) = match now {
            LyricsNow::Shown { song, mut pick } => {
                let song = song.text().into_owned();
                let clock = clock_on(&pick.lyrics, self.position_now());
                let mut timed = Vec::with_capacity(pick.lyrics.lines.len());
                for line in &mut pick.lyrics.lines {
                    timed.push(!line.words.is_empty());
                    line.words.clear();
                    line.backing_words.clear();
                }
                self.live.tell.say(&json!({ "kind": "lyrics", "song": song, "state": "shown", "lyrics": pick.lyrics, "readingMs": nori_look::lyrics::READING_MS, "origin": format!("{:?}", pick.origin), "timing": timing(pick.lyrics.timing) }));
                *self.live.lyrics.borrow_mut() = Some(ShownLyrics { song, clock, timed });
                return;
            }
            LyricsNow::Looking { song } => (Some(song.text().into_owned()), "looking"),
            LyricsNow::Failed { song } => (Some(song.text().into_owned()), "failed"),
            LyricsNow::NoSong => (None, "none"),
        };
        *self.live.lyrics.borrow_mut() = None;
        self.live.tell.say(&json!({ "kind": "lyrics", "song": song, "state": state }));
    }

    /// Where the song the player shows is now.
    fn position_now(&self) -> i64 {
        self.with(|h| h.now().position_now()).unwrap_or(0)
    }

    /// Saves the queue and closes the session.
    pub(crate) fn leave(&self) {
        self.closing(|h| h.close());
    }

    /// Closes the session as `next` takes over (None: the sign-in).
    pub(crate) fn leave_for(&self, next: Option<&SavedServer>) {
        self.closing(|h| h.close_for(next));
    }

    fn closing(&self, how: impl FnOnce(&Session)) {
        if let Some(o) = self.live.open.borrow_mut().take() {
            how(&o.host);
        }
        self.indexing.replace(Default::default());
        // One profile's answers are not another's.
        self.search.typed(String::new());
    }

    /// What the app offers over the profile open.
    pub(crate) fn rules(&self) -> nori_core::browse::ProfileRules {
        self.with(|h| h.rules()).unwrap_or_default()
    }

    /// Whether this is a jam's guest, whose song menu asks the host.
    pub(crate) fn guest(&self) -> bool {
        self.with(|h| h.guest).unwrap_or(false)
    }

    pub(crate) fn client(&self) -> Option<Arc<nori_core::client::Client>> {
        self.live.open.borrow().as_ref().map(|o| o.host.client.clone())
    }

    /// Stars song `key` through the device playing elsewhere while its queue has it, as the desktop does:
    /// that device tells the song's source and shows it at once. False when it is starred from here.
    pub(crate) fn star_there(&self, key: &nori_core::ItemKey, on: bool) -> bool {
        self.with(|h| h.elsewhere().is_some_and(|e| e.star(key, on))).unwrap_or(false)
    }

    /// Saved profile `id` handed to the session open, which takes it in place where it reaches it
    /// (`Handle::profile_saved`); false with none open.
    pub(crate) fn saved_in_session(&self, id: &str) -> bool {
        let open = self.live.open.borrow();
        let Some(o) = open.as_ref() else { return false };
        if o.host.profile_saved(id) {
            // A source's covers and favorites now come from the saved account.
            o.queue.replace(None);
            self.live.tell.say(&json!({ "kind": "profile" }));
        }
        true
    }

    pub(crate) fn with<R>(&self, f: impl FnOnce(&Session) -> R) -> Option<R> {
        self.live.open.borrow().as_ref().map(|o| f(&o.host))
    }

    fn remote(&self) -> Option<Arc<nori_core::remote::Remote>> {
        self.with(|h| h.remote()).flatten()
    }

    fn pending_play(&self) -> Result<nori_host::session::PendingPlay, JsValue> {
        self.with(|h| h.pending_play()).ok_or_else(|| error("not signed in"))
    }

    async fn queue_fetch(&self, what: nori_host::Fetch, next: bool) -> Result<usize, JsValue> {
        let client = self.require_client()?;
        let songs = what.songs(&client).await.map_err(net_error)?;
        let n = songs.len();
        if n > 0 {
            // The same profile may have reopened while the playlist was still loading.
            self.with(|h| {
                if Arc::ptr_eq(&h.client, &client) {
                    h.enqueue(songs, next);
                }
            });
        }
        Ok(n)
    }

    /// Hands what the session said to the page, and the engine's events to the session.
    fn drain(&self) {
        let said = std::mem::take(&mut *self.live.said.lock());
        for s in said {
            if let Said::Lyrics(now) = s {
                self.show_lyrics(now);
                continue;
            }
            // A jam can end without changing the host's queue.
            if matches!(s, Said::Remote) {
                if let Some(o) = self.live.open.borrow().as_ref() {
                    let mut queue = o.queue.borrow_mut();
                    let by = o.host.remote().map(|r| r.jam_added()).unwrap_or_default();
                    if let Some(q) = queue.take_if(|q| !q.shown.mirrored && q.shown.by != by) {
                        let shown = QueueShown { by, ..q.shown.clone() };
                        *queue = Some(DisplayedQueue { shown, since: None, sent: q.now_sent() });
                    }
                }
            }
            if matches!(s, Said::Rules) {
                self.live.tell.say(&crate::signed_out(&self.rules()));
            } else if let Some(v) = told(&s) {
                self.live.tell.say(&v);
            }
        }
    }
}

/// The player.
#[wasm_bindgen]
impl Nori {
    /// The AudioContext's rate. Music opened before at another rate (played
    /// from another device before this page had a sound card) plays on through an output opened again.
    pub fn set_card(&self, rate: u32) {
        let reopen = {
            let mut card = self.live.card.lock();
            card.rate = rate;
            card.feed.as_ref().is_some_and(|f| f.format().rate != rate)
        };
        if reopen {
            self.with(|h| h.engine.set_card(Box::new(Output(self.live.card.clone())), None, false));
        }
    }

    /// Plays `songs` as a page read them from `start`, shuffled with `shuffle`; `kind`, `id` and
    /// `source` name the page they are the list of (an album, a playlist), or are empty.
    pub fn play(&self, songs: &[u8], start: usize, shuffle: bool, kind: String, id: String, source: Option<String>) -> Result<(), JsValue> {
        let songs: Vec<Song> = unpack(songs)?;
        self.with(|h| h.play(songs, start, shuffle, page_of(kind, id, source))).ok_or_else(|| error("not signed in"))
    }

    /// The Play of the page `kind`, `id` and `source` name, as it stands (`Session::page_buttons`):
    /// `{ pausing, toggles }`: it reads Pause; a press pauses or resumes the page's queue rather than starting its songs.
    pub fn page_play(&self, kind: String, id: String, source: Option<String>) -> Vec<u8> {
        let stands = page_of(kind, id, source).and_then(|page| {
            self.with(|h| {
                let now = h.now();
                h.page_buttons(&page, now.playing, now.buffering)
            })
        });
        packed(&json!({ "pausing": stands.as_ref().is_some_and(|b| b.pausing), "toggles": stands.is_some_and(|b| b.play_press == HeroPress::Toggle) }))
    }

    /// Adds `songs` after the current one (`next`) or at the end, unless `profile` is given and no longer open.
    pub fn enqueue(&self, songs: &[u8], next: bool, profile: Option<String>) -> Result<(), JsValue> {
        if profile.is_some_and(|id| self.app.settings.prefs(|p| p.active_server_id != id)) {
            return Ok(());
        }
        let songs: Vec<Song> = unpack(songs)?;
        self.with(|h| h.enqueue(songs, next)).ok_or_else(|| error("not signed in"))
    }

    pub fn toggle(&self) {
        self.with(|h| h.toggle());
    }

    /// Plays, as the browser's media session asks (a headset's play).
    pub fn play_on(&self) {
        self.with(|h| h.resume());
    }

    /// Pauses, as the browser's media session asks (a headset's pause).
    pub fn pause(&self) {
        self.with(|h| h.halt());
    }

    /// The sleep timer's choices: `[{minutes, end, songs}]`, all zeros for "Off" (first, while one
    /// runs).
    pub fn sleep_choices(&self) -> Vec<u8> {
        let (running, elsewhere) = self.with(|h| (h.sleep() != nori_core::sleep::Sleep::Off, h.elsewhere().is_some())).unwrap_or_default();
        let rows: Vec<Value> = nori_core::menus::sleep_choices(running, elsewhere).iter().map(|c| json!({ "minutes": c.minutes, "end": c.end_of_track, "songs": c.songs })).collect();
        packed(&rows)
    }

    /// Sets the sleep timer to one of its choices (all zeros: off).
    pub fn sleep_pick(&self, minutes: u32, end: bool, songs: u32) {
        self.with(|h| h.sleep_pick(nori_core::menus::SleepChoice { minutes, end_of_track: end, songs }));
    }

    /// The page came into sight or left it.
    pub fn in_sight(&self, seen: bool) {
        self.live.hidden.set(!seen);
        self.with(|h| h.in_sight(seen));
    }

    /// The browser has a network again ([`nori_host::session::Handle::network_back`]).
    pub fn network_back(&self) {
        self.with(|h| h.network_back());
    }

    /// The page went out of sight, where a browser may close it without a word: the queue is kept as
    /// it is when an app closes (`rules::queue_keep`).
    pub fn hidden(&self) {
        self.with(|h| h.keep(QueueMoment::Closing));
    }

    pub fn next(&self) {
        self.with(|h| h.next());
    }

    pub fn previous(&self) {
        self.with(|h| h.previous());
    }

    pub fn wheel_seek(&self, steps: i32) {
        self.with(|h| {
            let now = h.now();
            if let Some(song) = now.song.as_ref().filter(|s| s.duration > 0) {
                h.seek(nori_core::stage::wheel_seek(now.position_now(), steps, song.duration as i64 * 1000));
            }
        });
    }

    pub fn wheel_volume(&self, steps: i32) {
        if let Some(level) = self.with(|h| h.volume()) {
            self.volume(nori_core::stage::wheel_volume(level, steps));
        }
    }

    pub fn seek(&self, ms: f64) {
        self.with(|h| h.seek(ms as i64));
    }

    /// Starts a radio from song `key` in its source. Returns the number of songs found.
    pub async fn radio(&self, key: String) -> Result<usize, JsValue> {
        let key = nori_core::ItemKey::from_text(&key);
        self.pending_play()?.fetch(nori_host::Fetch::Radio(key.id, key.source), false).await.map_err(net_error)
    }

    /// Starts artist `id`'s instant mix from `source`. Returns the number of songs found.
    pub async fn artist_radio(&self, id: String, source: Option<String>) -> Result<usize, JsValue> {
        self.pending_play()?.fetch(nori_host::Fetch::ArtistRadio(id, source), false).await.map_err(net_error)
    }

    /// Plays the whole album, playlist or artist, shuffled with `shuffle`. Returns the number of songs found.
    pub async fn play_whole(&self, kind: String, id: String, shuffle: bool, source: Option<String>, mixed: Option<bool>) -> Result<usize, JsValue> {
        let what = whole(&kind, id, source, mixed.unwrap_or(false))?;
        self.pending_play()?.fetch(what, shuffle).await.map_err(net_error)
    }

    /// Append a playlist still filling in the order chosen when Add to queue was pressed.
    pub async fn queue_playlist(&self, playlist: &[u8], name: String, reversed: bool, profile: String) -> Result<Option<usize>, JsValue> {
        use nori_core::browse::{PlaylistSongOrder, PlaylistSongSort};
        if self.app.settings.prefs(|p| p.active_server_id != profile) {
            return Ok(None);
        }
        let playlist: nori_core::Playlist = unpack(playlist)?;
        let sort = PlaylistSongSort::of_name(&name).ok_or_else(|| error(format!("no playlist order {name}")))?;
        let what = nori_host::Fetch::filling_playlist(&playlist, PlaylistSongOrder { sort, reversed });
        self.queue_fetch(what, false).await.map(Some)
    }

    /// Adds album, playlist or artist (`kind`) `id` whole to the queue, after the song playing with `next`:
    /// the songs added (0: none).
    pub async fn queue_whole(&self, kind: String, id: String, next: bool, source: Option<String>, mixed: Option<bool>) -> Result<usize, JsValue> {
        self.queue_fetch(whole(&kind, id, source, mixed.unwrap_or(false))?, next).await
    }

    /// The Library's Shuffle: random albums, each whole, or with `listed` (`{ favorites, filter }`, as the
    /// songs list was asked for) random songs of those it keeps (`Client::shuffle_listed`).
    /// Returns the number of songs found.
    pub async fn shuffle_library(&self, listed: Option<Vec<u8>>) -> Result<usize, JsValue> {
        #[derive(serde::Deserialize)]
        struct Listed {
            favorites: bool,
            filter: nori_core::browse::LibraryFilter,
        }
        let listed = listed.map(|l| unpack::<Listed>(&l)).transpose()?;
        self.pending_play()?.shuffle(listed.map(|l| (l.favorites, l.filter))).await.map_err(net_error)
    }

    /// The worker before this one crashed `ms` into `song`, playing or not: the session goes on from there
    /// (`Session::carry_on`).
    pub fn carry_on(&self, song: String, ms: f64, playing: bool) {
        self.with(|h| h.carry_on(&nori_core::ItemKey::from_text(&song), ms as i64, playing));
    }

    /// Restart the same queue entry from the source the listener picked.
    pub fn play_original(&self, key: String) {
        self.with(|h| {
            if h.guest || h.elsewhere().is_some() { return }
            if let Some(index) = h.client.play_original(nori_core::ItemKey::from_text(&key)) {
                h.jump(index as usize);
            }
        });
    }

    /// Plays the queue's song `key` (its key's text), shown at list index `index`: where the queue holds it
    /// now ([`nori_core::menus::held_at`]), nothing once it left. A row with no song plays by its index.
    pub fn jump(&self, index: usize, key: Option<String>) {
        self.with(|h| {
            let shown = h.queue_shown(None);
            let at = match key {
                Some(key) => nori_core::menus::held_at(&shown.songs, index, |s| nori_core::Keyed::key(&**s).text() == key),
                None => Some(index),
            };
            if let Some(at) = at {
                h.jump(at);
            }
        });
    }

    /// Takes the song at `index` out; answers how long its undo is offered, ms ([`Nori::put_back`]).
    pub fn remove(&self, index: usize) -> f64 {
        self.with(|h| h.remove(index));
        nori_core::undo::UNDO_MS as f64
    }

    /// Puts back song `id` (its key's text), just taken out, where it was.
    pub fn put_back(&self, id: String) {
        self.with(|h| h.put_back(&nori_core::ItemKey::from_text(&id)));
    }

    /// Takes the songs after the one heard out; answers how long their undo is offered, ms
    /// ([`Nori::put_back_cleared`]).
    pub fn clear_upcoming(&self) -> f64 {
        self.with(|h| h.clear_upcoming());
        nori_core::undo::UNDO_MS as f64
    }

    /// Puts back what the last clear took out, where it was.
    pub fn put_back_cleared(&self) {
        self.with(|h| h.put_back_cleared());
    }

    /// Takes back the queue played before the one shown, by the `id` that [`Nori::now`] gave it.
    pub fn restore_queue(&self, id: f64) {
        self.with(|h| h.restore_previous(id as i64));
    }

    /// Lets go of that queue, or (`back`) undoes that; answers how long the undo is offered, ms.
    pub fn dismiss_queue(&self, id: f64, back: bool) -> f64 {
        self.with(|h| h.dismiss_previous(id as i64, back));
        nori_core::undo::UNDO_MS as f64
    }

    pub fn move_song(&self, from: usize, to: usize) {
        self.with(|h| h.move_song(from, to));
    }

    pub fn shuffle(&self, on: bool) {
        self.with(|h| h.shuffle(on));
    }

    /// Sets the volume of the device playing, 0 to 1.
    pub fn volume(&self, level: f32) {
        // A guest's mute stops the local stream and keeps the last audible level for unmute.
        // The speaker, slider, wheel and keyboard all come through here.
        if level == 0.0 && self.guest() {
            self.jam_listen(false);
            self.live.said.lock().push(Said::Remote);
            self.live.wake.call();
            return;
        }
        self.with(|h| h.set_volume(level));
    }

    /// The next repeat mode after the one shown: off, all, one.
    pub fn cycle_repeat(&self) {
        self.with(|h| h.cycle_repeat());
    }

    /// The settings the queue offers, as the device playing it has them (`Handle::queue_modes`).
    pub fn queue_settings(&self) -> Vec<u8> {
        crate::queue_settings(self.with(|h| h.queue_modes()).unwrap_or_else(|| Some(self.app.settings.prefs(nori_core::settings_model::queue_modes))))
    }

    /// Sets AutoMix or autofill of the queue shown, on the device playing it (`Handle::queue_setting`).
    pub fn queue_setting(&self, name: String, value: String) {
        if self.with(|h| h.queue_setting(&name, &value)).is_none() {
            self.app.settings.edit_by_name(&name, &value);
        }
    }

    /// Sets a setting by name and applies it; false if there is no such setting.
    pub fn setting(&self, name: String, value: String) -> bool {
        self.with(|h| h.setting(&name, &value).is_some()).unwrap_or_else(|| self.app.settings.edit_by_name(&name, &value).is_some())
    }

    /// What the plugins on override: `[[key, value]]`, as text.
    pub fn plugin_overrides(&self, overrides: &[u8]) -> Result<(), JsValue> {
        let overrides: Vec<(String, String)> = unpack(overrides)?;
        match self.with(|h| h.lay_overrides(overrides.clone())) {
            Some(()) => {}
            None => {
                self.app.settings.set_layer(nori_core::overrides::Layer { overrides, ..self.app.settings.layer() });
            }
        }
        Ok(())
    }

    /// `song` is the one the player shows; what its lyrics view shows comes as `lyrics` reports.
    pub fn lyrics_heard(&self, song: Option<String>) {
        if let Some(now) = self.with(|h| h.lyrics_heard(song.as_deref().map(nori_core::ItemKey::from_text))) {
            self.show_lyrics(now);
        }
    }

    /// A lyrics view came in sight or left it: the song heard's lyrics are looked up only while one is.
    pub fn lyrics_view(&self, open: bool) {
        self.with(|h| h.lyrics_view(open));
    }

    /// The lyrics' state at the position now: `{ song, active, glide, swept, sung, backing, held, wait }`
    /// (`swept`: the lit line's words light up as they are sung; `sung`: how much of it is sung, and
    /// `backing` of its backing vocals, in UTF-16 units; `held`: the lines before it still sung with it, each
    /// `[line, sung, backing]`, `sung` -1 for one lit whole; `wait`: ms until it next changes, a display frame
    /// being `frame_ms`; 0 never), or null without lyrics.
    pub fn lyrics_now(&self, frame_ms: u32) -> Vec<u8> {
        let lyrics = self.live.lyrics.borrow();
        let Some(shown) = lyrics.as_ref() else { return packed(&()) };
        let clock = &shown.clock;
        let sweep = self.app.settings.in_effect(|p| p.lyrics_sweep);
        let step = clock.advance(self.position_now(), sweep, true, true);
        let wait = clock.wait_ms(&step, sweep, frame_ms as u64).unwrap_or(0);
        #[derive(Serialize)]
        struct Frame<'a> {
            song: &'a str,
            active: i32,
            held: Vec<(i32, f64, f64)>,
            glide: i32,
            swept: bool,
            sung: f64,
            backing: f64,
            wait: u64,
        }
        let frame = step.frame;
        let active = frame.active;
        let held = (active - nori_look::lyrics::MOST_HELD as i32..active)
            .filter(|&line| nori_look::lyrics::is_held(clock.held(), line, active))
            .map(|line| {
                let (sung, backing) = clock.sung_of(line as usize);
                (line, if sweep && shown.swept(line) { f64::from(sung) } else { -1.0 }, f64::from(backing))
            })
            .collect();
        packed(&Frame { song: &shown.song, active, held, glide: frame.glide_ms, swept: sweep && shown.swept(active), sung: frame.sung.into(), backing: clock.backing_sung().into(), wait })
    }

    /// A tap on lyric line `line`: shows it at once and plays from where it is sung, the lyrics' timing
    /// applied. `{ active, swept, ms }`: the line lit (`swept` as in `lyrics_now`) and the place sought;
    /// null without synced lyrics, or for a
    /// jam guest who may not seek for everyone (its taps reach nothing, as on Android).
    pub fn lyrics_tap(&self, line: usize) -> Vec<u8> {
        let jam = self.remote().and_then(|r| r.jam_controls());
        if self.guest() && jam.is_none_or(|j| j.controls.seek == nori_core::remote::Reach::Nowhere) {
            return packed(&());
        }
        let lyrics = self.live.lyrics.borrow();
        let Some(shown) = lyrics.as_ref().filter(|l| l.clock.timing().synced()) else { return packed(&()) };
        let ms = shown.clock.tap(line);
        let active = shown.clock.shown().active;
        let swept = self.app.settings.in_effect(|p| p.lyrics_sweep) && shown.swept(active);
        drop(lyrics);
        self.seek(ms as f64);
        packed(&json!({ "active": active, "swept": swept, "ms": ms }))
    }

    /// The lyrics shown a step sooner (`dir` > 0) or later (< 0), or back to the sync check's timing
    /// (0); kept for those words. They come again as a `lyrics` report.
    pub fn lyrics_nudge(&self, dir: i32) {
        self.with(|h| h.lyrics_nudge(dir));
    }

    /// What the player shows playing (`nori_host::player`): this browser's playback, the account's
    /// device playing while it is another one, or a jam guest's host: `{ state, playing, index, id,
    /// page, positionMs, pace, mixing, buffering, song, queue, current, from, nextSongs, nextSeconds, reorderable, shuffle, repeat, device,
    /// deviceKind, modes, previousQueue, jam, system, asks, underruns, transition, mix, mixMs }` (`asks`: a jam guest's picks are asked of the host,
    /// and its lyric taps reach nothing). `queue` is in play order, each song with its list `index`;
    /// `page` the page that queue was started from; `current` the place in it of the song heard; `from` the album what plays next comes from (`QueueRows::from`), `nextSongs` and `nextSeconds` how many songs play next and for how long; `device` the name of the device playing elsewhere
    /// and `deviceKind` its kind (`Phone`, `Desktop`, ...), `modes` its AutoMix and autofill; `system` whether the browser's media session
    /// shows it (`Playback::shown_to_system`);
    /// `transition` the plan out of the song here, `{ kind, into, reason }`;
    /// `mix` the transition [`Nori::mix_screen`] draws (`mix_here`), and `mixMs` where the one heard is on its outgoing song's clock.
    /// The page numbers its requests in order. `queue` is null when `held` received those same rows, and
    /// only what changed when it received the ones before (`DisplayedQueue::rows_for`). `moves`: the page reads
    /// a new order of its rows. One loaded before an update may be older than this module, and does not say so.
    pub fn now(&self, request: Option<u32>, held: Option<u32>, moves: Option<bool>) -> Result<Vec<u8>, JsValue> {
        #[derive(Serialize)]
        struct Report<'a> {
            #[serde(flatten)]
            playback: Value,
            song: Option<SongRow<'a>>,
            queue: Option<QueueUpdate<'a>>,
        }
        self.live.open.borrow().as_ref().map(|o| {
            let h = &o.host;
            let n = h.now();
            let mut queue = o.queue.borrow_mut();
            let before = queue.take_if(|q| request.is_none() || h.queue_stale(Some(&q.shown)));
            let queue = queue.get_or_insert_with(move || DisplayedQueue::read(h, before));
            let shown = &queue.shown;
            let core = h.core.as_ref();
            let here = !shown.mirrored;
            let status = here.then(|| h.engine.status());
            let there = h.elsewhere().map(|e| e.mirror);
            let marks = n.mix_marks();
            let mix = status.as_ref().and_then(|s| mix_here(h, s));
            let playback = json!({
                "state": format!("{:?}", n.state),
                "playing": n.playing,
                "index": n.index,
                "id": n.song.as_ref().map(|s| nori_core::ItemKey::text_for(&s.id, s.source.as_deref())),
                "page": h.page_playing(),
                "positionMs": n.position_now(),
                "fadingMs": n.fading_ms(),
                "pace": n.pace,
                "mixing": n.mixing,
                "mixMarks": [marks.into, marks.out],
                "buffering": n.buffering,
                "current": shown.rows.now,
                "from": shown.rows.from,
                "nextSongs": shown.rows.next_songs,
                "nextSeconds": shown.rows.next_seconds,
                "reorderable": shown.rows.reorderable && here,
                "shuffle": n.shuffle,
                "repeat": n.repeat,
                "volume": h.volume(),
                "device": n.device,
                "deviceKind": there.as_ref().map(|m| format!("{:?}", m.kind)),
                "modes": there.and_then(|m| m.modes).map(|m| format!("{} {}", m.auto_mix, m.auto_fill)),
                "previousQueue": shown.previous.as_ref().map(|p| json!({
                    "id": p.id,
                    "songs": p.songs,
                    "covers": p.covers.iter().filter_map(|c| c.cover_art.as_deref()).map(|c| crate::pages::cover(core, c, 300)).collect::<Vec<_>>(),
                })),
                "jam": n.jam,
                "system": h.playback().shown_to_system(),
                "asks": h.rules().asks,
                "underruns": status.as_ref().map_or(0, |s| s.underruns),
                "transition": status.as_ref().and_then(|s| core.session.transition_notes(s.index, s.id.as_ref()?, false).0).map(|t| json!({ "kind": format!("{:?}", t.kind), "into": t.incoming_id.text(), "reason": t.reason })),
                "mix": mix,
                "mixMs": status.as_ref().and_then(|s| s.mix_clock()).map_or(0, |(_, ms)| ms),
            });
            let already_sent = matches!((held, queue.since), (Some(held), Some(since)) if held >= since);
            let rows = (!already_sent).then(|| queue.rows_for(core, held, moves == Some(true)));
            let report = nori_pack::to_vec_named(&Report { playback, song: n.song.as_ref().map(|s| SongRow(core, s)), queue: rows }).map_err(error)?;
            queue.since = queue.since.or(request);
            Ok(report)
        })
        .unwrap_or_else(|| Ok(crate::packed(&())))
    }

    /// The transition `now` named as `mix`, drawn from the plan the player holds: a `MixView`
    /// (`nori_core::mix_view`), or null once there is none.
    pub fn mix_screen(&self) -> Vec<u8> {
        let view = self.with(|h| {
            if h.guest || h.elsewhere().is_some() || !h.core.session.automixes() {
                return None;
            }
            MixSource::read(h)?.screen(&h.core.session, None)?.mix
        });
        packed(&view.flatten())
    }

    /// Seeks to `position` (0 to 1) of the mix between queue entries `from` and `to`: whether both still
    /// follow each other here. Nothing moves otherwise.
    pub fn mix_seek(&self, from: f64, to: f64, position: f32) -> bool {
        self.with(|h| h.core.session.automixes() && h.seek_mix(from as u64, to as u64, position).is_some()).unwrap_or(false)
    }

    /// Runs the engine and hands on what was said: ms until it wants to run again, -1 for when the page
    /// next pulls or asks.
    pub fn turn(&self) -> f64 {
        let next = self.live.open.borrow().as_ref().and_then(|o| o.driven.borrow_mut().turn());
        self.drain();
        match next {
            Some(Some(ms)) => ms as f64,
            _ => -1.0,
        }
    }

    /// What the rhythm model read of an end handed to `hear`: a `beats::EndRead` as MessagePack, empty where it broke on it.
    pub fn end_read(&self, key: &str, intro: bool, read: &[u8]) {
        let Ok(request) = key.parse() else { return };
        let read = if read.is_empty() { Ok(Default::default()) } else { nori_pack::from_slice(read) };
        let Ok(read) = read else { return };
        if let Some(o) = self.live.open.borrow().as_ref() {
            o.driven.borrow().end_read(request, if intro { MixEnd::Intro } else { MixEnd::Outro }, read);
        }
    }

    /// The worker heard the samples `spell` was given last of `song`.
    pub fn words_taken(&self, song: u32) {
        if let Some(o) = self.live.open.borrow().as_ref() {
            if let Some(words) = o.driven.borrow().words() {
                words.taken(song);
            }
        }
    }

    /// The lyrics handed to `spell` for `song` with their words placed, empty when they are not what is sung; undefined where
    /// it broke.
    pub fn words_placed(&self, song: u32, placed: Option<Vec<u8>>) {
        if let Some(o) = self.live.open.borrow().as_ref() {
            if let Some(words) = o.driven.borrow().words() {
                words.answered(song, placed);
            }
        }
    }

    /// This browser cannot place words: songs are no longer decoded for it.
    pub fn no_words(&self) {
        self.live.wordless.set(true);
        if let Some(o) = self.live.open.borrow().as_ref() {
            o.driven.borrow_mut().places_no_words();
        }
    }

    /// Whether a mix was planned without the network that tells singers from their band, for want of it.
    pub fn wants_singers(&self) -> bool {
        nori_player::automix::solo::missed()
    }

    /// That network (`crates/beat-model/solo.weights`) as it was fetched; false where it is not that file. The next mix
    /// is planned again with it.
    pub fn singers_network(&self, bytes: Vec<u8>) -> bool {
        let took = nori_player::automix::solo::fetched(bytes.into_boxed_slice());
        if let Some(o) = self.live.open.borrow().as_ref().filter(|_| took) {
            o.driven.borrow().replan();
        }
        took
    }

    /// This browser cannot run the rhythm model: songs' ends are no longer kept for it.
    pub fn no_reader(&self) {
        if let Some(o) = self.live.open.borrow().as_ref() {
            o.driven.borrow().reads_no_ends();
        }
    }

    /// Fills `out` with interleaved samples for the worklet, as many as the engine has made up to
    /// [`AHEAD_MS`] ahead of what it played; returns the frames written. Nothing while paused or while a
    /// flush is unanswered.
    pub fn pull(&self, out: &js_sys::Float32Array) -> usize {
        let mut card = self.live.card.lock();
        let Some((feed, samples, frames)) = card.ready() else { return 0 };
        let ch = feed.format().channels.max(1);
        let len = out.length() as usize;
        let n = (len / ch).min(frames);
        if n == 0 {
            return 0;
        }
        // A &mut [f32] argument would copy the whole buffer both ways, even on an empty pull.
        if samples.len() < len {
            samples.resize(len, 0.0);
        }
        let got = feed.pull(&mut samples[..n * ch]);
        let filled = &samples[..got * ch];
        if filled.len() == len {
            out.copy_from(filled);
        } else {
            out.subarray(0, filled.len() as u32).copy_from(filled);
        }
        card.sent += got as u64;
        got
    }

    /// What the worklet is to do, in order. Most turns have nothing to send.
    pub fn orders(&self) -> Option<Vec<u8>> {
        let mut card = self.live.card.lock();
        let orders = &mut card.orders;
        if orders.is_empty() {
            return None;
        }
        let told = packed(orders);
        orders.clear();
        Some(told)
    }

    /// The worklet's report: `played` frames in all.
    pub fn played(&self, played: f64, frame: f64, runs: bool) {
        let mut card = self.live.card.lock();
        // Dry, it plays on once it holds enough again.
        card.runs = runs;
        card.played = played as u64;
        card.frame = frame;
    }

    /// The AudioContext's time `context_ms` was heard at `at_ms` (since the epoch), and what it makes now
    /// is heard `ear_ms` later; not `steady`, it is told again soon.
    pub fn card_heard(&self, context_ms: f64, at_ms: f64, ear_ms: f64, steady: bool) {
        let mut card = self.live.card.lock();
        (card.heard_ms, card.ear_ms, card.steady) = (context_ms - at_ms, ear_ms.max(0.0), steady);
    }

    /// Other devices play in step with this one, or it with another: when each sample is heard matters,
    /// and the sound card's clock runs at its own pace.
    pub fn in_step(&self) -> bool {
        self.remote().is_some_and(|r| r.in_step())
    }

    /// The worklet answered `flushes` flushes, dropping `dropped` frames it held: they are taken back
    /// from the ring, as far as the flush kept them, so the place heard stays exact.
    pub fn flushed(&self, played: f64, frame: f64, runs: bool, dropped: f64, flushes: u32) {
        self.played(played, frame, runs);
        let mut card = self.live.card.lock();
        let dropped = dropped as u64;
        card.sent = card.sent.saturating_sub(dropped);
        card.flushing = card.flushing.saturating_sub(flushes);
        if let Some(f) = card.feed.as_mut() {
            f.rewind(dropped);
        }
    }

    /// Channels for the next pull, or 0 when there is nothing to send.
    pub fn channels(&self) -> usize {
        self.live.card.lock().ready().map_or(0, |(feed, ..)| feed.format().channels)
    }

    /// Whether music plays and more is to come: the worklet running dry is then a fault. Held, it plays
    /// what it has at once, as the last of the music, however little.
    pub fn playing(&self) -> bool {
        let ending = self.live.card.lock().feed.as_ref().is_some_and(Feed::ending);
        !ending && self.with(|h| h.engine.status().state == State::Playing).unwrap_or(false)
    }
}

/// Jams: hosting one on the server's relay, or a guest of someone's (Spotify's Jam, as on Android).
#[wasm_bindgen]
impl Nori {
    /// The jam as the page shows it: `{ start, hosting, guest, link, host, you, members: [{ id, name,
    /// role }], pending: [{ request, from, fromId, provider, song }], along, remoteSongsOffered, remoteSongs, autoAccept, listening, asks, controls }`.
    pub fn jam(&self) -> Vec<u8> {
        self.with(|h| {
            let r = h.remote();
            let start = r.as_ref().map_or(nori_core::remote::JamStart::Unavailable, |r| r.jam_start());
            let view = r.as_ref().and_then(|r| r.jam_view());
            let controls = r.as_ref().and_then(|r| r.jam_controls());
            // Only the start sheet needs this warning. A guest profile's URL is the invite.
            let home_only = if start == nori_core::remote::JamStart::Offered {
                self.app.settings.in_effect(|p| p.active_server().map(|s| s.url.clone())).filter(|u| nori_core::remote::is_home_only(u))
            } else {
                None
            };
            packed(&json!({
                "start": format!("{start:?}"),
                "route": r.as_ref().map(|r| r.jam_route()),
                "peerPrompt": view.as_ref().is_some_and(|v| v.peer_prompt),
                "guest": h.guest,
                "device": view.as_ref().and_then(|v| v.device.as_deref()),
                "hosting": view.as_ref().is_some_and(|v| v.hosting),
                "link": view.as_ref().and_then(|v| v.link.clone()),
                "host": view.as_ref().map(|v| v.host().to_string()),
                "you": view.as_ref().map(|v| v.you.clone()),
                "members": view.as_ref().map_or(Vec::new(), |v| v.members.iter().map(|m| json!({ "id": m.id, "name": m.name, "role": format!("{:?}", m.role) })).collect()),
                "pending": view.as_ref().map_or(Vec::new(), |v| v.pending.iter().map(|p| json!({ "request": p.request, "from": p.from_name, "fromId": p.from, "provider": p.provider, "song": crate::pages::song(h.core.as_ref(), &p.song.song()) })).collect()),
                "along": view.as_ref().is_some_and(|v| v.along),
                "remoteSongs": view.as_ref().is_some_and(|v| v.remote_songs),
                "remoteSongsOffered": start != nori_core::remote::JamStart::Unavailable && r.as_ref().is_some_and(|r| r.clone().jam_remote_songs_offered()),
                "autoAccept": view.as_ref().is_some_and(|v| v.auto_accept),
                "listening": view.as_ref().map(|v| format!("{:?}", v.listening)),
                "asks": controls.is_some_and(|c| c.asks),
                "audio": controls.and_then(|c| c.audio).map(|a| format!("{a:?}")),
                "musicWaits": controls.is_some_and(|c| c.waiting),
                "controls": controls.map(|c| {
                    use nori_core::remote::Reach;
                    let c = c.controls;
                    json!({
                        "playPause": c.play_pause != Reach::Nowhere,
                        "skip": c.skip != Reach::Nowhere,
                        "seek": c.seek != Reach::Nowhere,
                        "reorder": c.reorder != Reach::Nowhere,
                        "volume": c.volume != Reach::Nowhere,
                    })
                }),
                "askFirst": view.as_ref().is_some_and(|v| v.ask_first),
                "knocking": view.as_ref().filter(|v| v.admits()).map_or(Vec::new(), |v| v.knocking.iter().map(|m| json!({ "id": m.id, "name": m.name })).collect()),
                "call": view.as_ref().and_then(|v| v.call()).map(|c| jam_call(&c)),
                "asked": view.as_ref().map_or(Vec::new(), |v| v.asked.iter().map(jam_call).collect()),
                "waiting": view.as_ref().is_some_and(|v| v.waiting),
                "listsPeople": view.as_ref().is_some_and(|v| v.lists_people()),
                "note": view.as_ref().and_then(|v| v.note()).map(jam_note),
                "unplayable": view.as_ref().map_or(Vec::new(), |v| v.unplayable.clone()),
                "homeOnly": home_only,
            }))
        })
        .unwrap_or_else(|| packed(&()))
    }

    /// Starts hosting a jam with the start sheet's settings; its invite link (null when one is being
    /// started already).
    pub async fn jam_open(&self, ask_first: bool, along: bool, remote_songs: bool) -> Result<Option<String>, JsValue> {
        let remote = self.remote().ok_or_else(|| error_value(json!({ "kind": "remoteOff" })))?;
        let link = remote.clone().jam_open_with(along, ask_first).await.map_err(jam_error)?;
        // Nobody has the invite before it shows: the settings are in place before anyone can join.
        if link.is_some() && remote_songs {
            remote.jam_remote_songs(true);
        }
        Ok(link)
    }

    /// Makes who joins the jam this device hosts wait to be let in ("Ask me first"), or not.
    pub fn jam_ask_first(&self, on: bool) {
        if let Some(r) = self.remote() {
            r.jam_ask_first(on);
        }
    }

    /// Lets `member`, who knocks under Ask me first, into the jam, or turns them away (host or admin).
    pub fn jam_admit(&self, member: String, accept: bool) {
        if let Some(r) = self.remote() {
            r.jam_act(nori_core::remote::wire::Op::Admit { member, accept });
        }
    }

    /// Answers who (`member`) or what (`request`) is asked about over the page.
    pub fn jam_answer(&self, member: Option<String>, request: f64, accept: bool) {
        use nori_core::remote::wire::Op;
        if let Some(r) = self.remote() {
            r.jam_answer(match member {
                Some(member) => Op::Admit { member, accept },
                None => Op::Decide { request: request as u64, accept },
            });
        }
    }

    /// The page lists everyone and everything that waits in the jam: none of it is asked about again.
    pub fn jam_seen(&self) {
        if let Some(r) = self.remote() {
            r.jam_seen();
        }
    }

    /// Ends the jam this device hosts.
    pub fn jam_close(&self) {
        if let Some(r) = self.remote() {
            r.jam_close();
        }
    }

    /// Lets the jam's guests listen along, or not.
    pub fn jam_along(&self, on: bool) {
        if let Some(r) = self.remote() {
            r.jam_along(on);
        }
    }

    /// Lets the jam's guests ask for provider songs, or not.
    pub fn jam_remote_songs(&self, on: bool) {
        if let Some(r) = self.remote() {
            r.jam_remote_songs(on);
        }
    }

    /// Queues new guest requests automatically while enabled.
    pub fn jam_auto_accept(&self, on: bool) {
        if let Some(r) = self.remote() {
            r.jam_auto_accept(on);
        }
    }

    /// Makes member `member` an admin of the jam this device hosts, or a guest again.
    pub fn jam_promote(&self, member: String, admin: bool) {
        if let Some(r) = self.remote() {
            r.jam_act(nori_core::remote::wire::Op::Promote { member, admin });
        }
    }

    /// Sends member `member` out of the jam this device hosts.
    pub fn jam_kick(&self, member: String) {
        if let Some(r) = self.remote() {
            r.jam_act(nori_core::remote::wire::Op::Kick { member });
        }
    }

    /// Accepts or declines request `request` (host or admin).
    pub fn jam_decide(&self, request: f64, accept: bool) {
        if let Some(r) = self.remote() {
            r.jam_act(nori_core::remote::wire::Op::Decide { request: request as u64, accept });
        }
    }

    pub fn jam_peer_answer(&self, allow: bool) {
        if let Some(r) = self.remote() {
            r.jam_peer_answer(allow);
        }
    }

    /// Listens along with the jam this guest is in, or only shows it.
    pub fn jam_listen(&self, on: bool) {
        if let Some(r) = self.remote() {
            r.listen(on);
        }
    }

    /// Joins the jam `link` invites to as `name` and opens its guest profile: "joined", "own" (this
    /// device's jam) or "ended".
    pub async fn jam_join(&self, link: String, name: String) -> Result<String, JsValue> {
        use nori_core::remote::JamJoin;
        let remote = self.remote();
        let transport: Arc<dyn nori_core::transport::Transport> = Arc::new(Fetch(()));
        let pass = match nori_core::remote::jam_join(transport, self.app.settings.clone(), remote, link, name.clone()).await.map_err(jam_error)? {
            JamJoin::Joined { pass } => pass,
            JamJoin::Own => return Ok("own".into()),
            JamJoin::Ended => return Ok("ended".into()),
        };
        let guest = nori_host::jam_joined(&self.app.settings, pass, &name);
        self.enter(guest)?;
        Ok("joined".into())
    }

    /// Leaves the jam this guest is in and opens the profile used before it: true when there is one
    /// (false: sign in).
    pub fn jam_leave(&self) -> Result<bool, JsValue> {
        let back = nori_host::jam_left(&self.app.settings);
        self.leave_for(back.as_ref());
        match back {
            Some(back) => self.enter(back).map(|_| true),
            None => Ok(false),
        }
    }
}

/// The pair of queue entries shown in the player. The transition clock runs at playback
/// speed even while the tempo of either song changes.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MixHere {
    from: u64,
    to: u64,
    start_ms: i64,
    duration_ms: i64,
    live: bool,
    speed: f32,
}

fn mix_here(h: &Session, s: &nori_engine::Status) -> Option<MixHere> {
    let session = &h.core.session;
    if h.guest || s.waiting || (s.mix_out.is_none() && !s.mixing) || !session.automixes() {
        return None;
    }
    let source = MixSource::from_status(s, session.rev())?;
    let plan = source.summary(session)?;
    Some(MixHere {
        from: plan.from,
        to: plan.to,
        start_ms: plan.start_ms,
        duration_ms: plan.duration_ms,
        live: source.live_from.is_some(),
        speed: s.speed,
    })
}

/// Who waits for this browser to decide, as the page words it: the core's `JamCall`.
fn jam_call(call: &nori_core::remote::JamCall) -> serde_json::Value {
    use nori_core::remote::JamCall;
    match call {
        JamCall::Knock { member, name } => json!({ "kind": "Knock", "member": member, "name": name }),
        // Its cover and the rest are with the songs that wait.
        JamCall::Song { request, name, title, .. } => json!({ "kind": "Song", "request": request, "name": name, "title": title }),
    }
}

/// A jam's note as the page words it: `{ kind, host?, why?, plugin? }`, the core's `JamNote`.
fn jam_note(note: nori_core::remote::JamNote) -> serde_json::Value {
    use nori_core::remote::JamNote;
    match note {
        JamNote::Paused { host } => json!({ "kind": "Paused", "host": host }),
        JamNote::NeedsPlugin { plugin } => json!({ "kind": "NeedsPlugin", "plugin": plugin }),
        JamNote::Unreachable { why } => json!({ "kind": "Unreachable", "why": format!("{why:?}") }),
        n => json!({ "kind": format!("{n:?}") }),
    }
}

/// Moving the music between the account's devices ("Play on"), through the relay.
#[wasm_bindgen]
impl Nori {
    /// One snapshot for the output picker and the library's availability. `order` is the picker's rows as
    /// last given, so they keep their places. `kinds` (`{ phone, desktop, terminal, guest, tv, browser }`)
    /// words the kinds that tell devices of one name apart.
    pub fn devices(&self, kinds: &[u8], order: &[u8], expanded: bool) -> Vec<u8> {
        use nori_core::places::{places, PlaceList};
        let words = crate::sync::kind_words(kinds);
        self.with(|h| {
            let remote = h.remote().filter(|_| !h.guest);
            let devices = remote.as_ref().map(|r| r.devices()).unwrap_or_default();
            let reached = remote.as_ref().map(|r| r.outputs()).unwrap_or_default();
            let active = h.elsewhere().map(|e| e.mirror.id);
            let destination = h.destination();
            let here = matches!(destination, nori_core::destination::Destination::Here { .. });
            let input = PlaceList {
                active: active.clone(), linked: !self.sync.devices().is_empty(),
                devices: devices.iter().map(Into::into).collect(),
                reached: reached.iter().map(Into::into).collect(),
                ..Default::default()
            };
            // An order that no longer reads only loses the rows their old places.
            let order = nori_pack::from_slice(order).unwrap_or_default();
            let names = remote.as_ref().map(|r| nori_core::remote::device_names(devices.clone(), r.me(), words)).unwrap_or_default();
            let mut v = json!({
                "on": remote.is_some(), "me": remote.as_ref().map(|r| r.id()), "here": here, "active": active,
                "libraryWaits": h.core.library_waits().map(|w| format!("{w:?}")),
                "places": places(destination, input, order, expanded),
            });
            v["list"] = devices.iter().zip(names).map(|(d, name)| json!({
                "id": d.id, "name": name, "kind": format!("{:?}", d.kind), "title": d.now.as_ref().map(|e| &e.title),
                "playing": d.state.as_ref().is_some_and(|s| s.playing), "nearby": d.nearby, "refused": d.refused,
                "page": d.page.map(|p| format!("{p:?}")), "artist": d.now.as_ref().map(|e| &e.artist),
                "cover": d.now.as_ref().and_then(|e| e.cover_art.as_ref()).map(|c| crate::pages::cover(h.core.as_ref(), c, 300))
            })).collect();
            v["outputs"] = reached.iter().map(|r| json!({ "via": r.via, "name": r.output.name, "plugin": r.output.plugin, "id": r.output.id, "look": format!("{:?}", r.output.look) })).collect();
            packed(&v)
        })
        .unwrap_or_else(|| packed(&json!({ "on": false, "here": true, "active": null, "list": [] })))
    }

    pub fn cast_on(&self, plugin: String, id: String) {
        if let Some(r) = self.remote() {
            if let Some(output) = r.outputs().into_iter().find(|r| r.output.plugin == plugin && r.output.id == id) {
                r.cast_on(output);
            }
        }
    }

    /// Moves the music to device `id`, or here ("").
    pub fn pick(&self, id: String) {
        if let Some(r) = self.remote() {
            r.pick((!id.is_empty()).then_some(id));
        }
    }

    /// Leaves device `id`, controlled here, playing, and gives this browser its own queue back.
    pub fn disconnect(&self, id: String) {
        if let Some(r) = self.remote() {
            r.disconnect(id);
        }
    }

    /// Controls device `id`, which goes on with what it plays.
    pub fn connect(&self, id: String) {
        if let Some(r) = self.remote() {
            r.connect(id);
        }
    }
}

/// Lyrics' timing as the page shows it: `{ kind, ms, automatic }`.
fn timing(t: LyricsTiming) -> Value {
    match t {
        LyricsTiming::NotChecked => json!({ "kind": "NotChecked", "ms": 0 }),
        LyricsTiming::DoesNotFit => json!({ "kind": "DoesNotFit", "ms": 0 }),
        LyricsTiming::Unsure => json!({ "kind": "Unsure", "ms": 0 }),
        LyricsTiming::Automatic { ms } => json!({ "kind": "Automatic", "ms": ms }),
        LyricsTiming::Yours { ms, automatic } => json!({ "kind": "Yours", "ms": ms, "automatic": automatic }),
    }
}

/// A report of the session's as the page takes it.
fn told(s: &Said) -> Option<Value> {
    Some(match s {
        Said::Engine(Event::Error { id, kind, message }) => {
            let kind = match kind {
                PlaybackError::Output => "output",
                PlaybackError::Network => "network",
                PlaybackError::Source => "source",
                PlaybackError::Audio => "audio",
                PlaybackError::MissingFile => "missingFile",
                PlaybackError::SignIn => "signIn",
                PlaybackError::Blocked => "blocked",
                PlaybackError::Other => "other",
            };
            json!({ "kind": "playbackError", "song": id.as_ref().map(|id| id.text()), "error": { "kind": kind, "detail": message } })
        }
        // The song waits for the server, which the engine keeps asking.
        Said::Engine(Event::Waiting(true)) => json!({ "kind": "waiting" }),
        Said::Engine(_) => json!({ "kind": "engine" }),
        // Told with its timing as it is kept (`Nori::show_lyrics`).
        Said::Lyrics(_) => return None,
        Said::Search(_) => return None,
        Said::Note(n) => json!({ "kind": "note", "note": note(n) }),
        // A server that answers, if only to refuse the login, was reached.
        Said::Reachable(r) => json!({ "kind": "reachable", "ok": matches!(r, Ok(()) | Err(nori_core::transport::NetError::Api { .. })) }),
        Said::Remote => json!({ "kind": "remote" }),
        Said::JamEnded { host } => json!({ "kind": "jamEnded", "host": host }),
        // The page asks about everyone who waits in the jam it reads.
        Said::JamCalled(_) => return None,
        Said::Volume(v) => json!({ "kind": "volume", "volume": v }),
        Said::Curve { .. } => return None,
        Said::Starred => json!({ "kind": "starred" }),
        Said::Overridden => json!({ "kind": "settings" }),
        // The page keeps no downloads and no account pictures, the server it comes from updates it, `drain`
        // tells the rules, and the pages' worker syncs imported playlists and the library.
        Said::NetworkBack | Said::Working | Said::Pictured | Said::Update(_) | Said::AnalysisOffer(_) | Said::DownloadAsk(..) | Said::DownloadMobile(..) | Said::Rules | Said::Imported | Said::Syncing { .. } => return None,
    })
}

/// A note's name and number, for the page to word.
fn note(n: &Note) -> Value {
    match n {
        Note::Queued { next, songs } => json!({ "what": "queued", "next": next, "songs": songs }),
        Note::NothingToPlay => json!({ "what": "nothingToPlay" }),
        Note::SongsFailed(e) => json!({ "what": "songsFailed", "error": net_failure(e) }),
        Note::NothingToPutBack => json!({ "what": "nothingToPutBack" }),
        Note::StarFailed(e) => json!({ "what": "starFailed", "error": net_failure(e) }),
        Note::IndexStopped(e) => json!({ "what": "indexStopped", "error": net_failure(e) }),
        _ => json!({ "what": "other" }),
    }
}

fn jam_error(e: JamError) -> JsValue {
    let kind = match &e {
        JamError::NoSyncServer => "noSyncServer",
        JamError::InvalidInvite => "invalidInvite",
        JamError::BrowserLan => "browserLan",
        JamError::Local { .. } => "localJam",
        JamError::Request { error } => return error_value(net_failure(error)),
    };
    error_value(json!({ "kind": kind, "detail": e.to_string() }))
}

/// The page a queue plays from, by its `OriginKind`'s name; None when `kind` names none.
fn page_of(kind: String, id: String, source: Option<String>) -> Option<PageOrigin> {
    serde_json::from_value::<OriginKind>(Value::String(kind)).ok().map(|k| PageOrigin::of(k, id, source))
}

/// The songs of an album, playlist or artist of `source` (None: the profile's own), as the page names its kind.
fn whole(kind: &str, id: String, source: Option<String>, mixed: bool) -> Result<nori_host::Fetch, JsValue> {
    match kind {
        "album" => Ok(nori_host::Fetch::Album(id, source)),
        "playlist" => Ok(nori_host::Fetch::Playlist(id, if mixed { nori_host::PlaylistAt::Device } else { nori_host::PlaylistAt::Source { source } })),
        "artist" => Ok(nori_host::Fetch::Artist(id, source)),
        "mix" => Ok(nori_host::Fetch::Mix(id)),
        "genre" => Ok(nori_host::Fetch::Genre(id)),
        "decade" => id.parse().map(nori_host::Fetch::Decade).map_err(|_| error(format!("no such decade: {id}"))),
        _ => Err(error(format!("no such kind: {kind}"))),
    }
}
