//! nori's own casters: DLNA renderers ([`dlna`]) and Chromecasts ([`chromecast`]), built into the app
//! and run over the same LAN host as a plugin's cast ([`crate::lan::Lan`]): the devices list, the
//! door that serves nori's audio, the platform's locks and mDNS. Each is native code on a thread of its
//! own, told the events a plugin's `hooks` would be, and nothing else: it is started by the first event
//! it hears, waits on no clock while no timer of its runs, and hears the picker only with
//! `castDevices` on, the player only while it casts.

mod castv2;
mod chromecast;
mod dlna;
mod upnp;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use nori_model::{Keyed, Song};
use nori_net::transport::{Exchange, HttpMethod};

use crate::lan::{CastKind, CastLook, SongUrl};
use crate::manifest::Hook;
use crate::runtime::points::hooks::Event;
use crate::sink::{Encoding, Lead, Sink};
use crate::{Control, Plugins, Repeat, Value};

/// The DLNA caster's id, where a plugin's would be (a cast's `plugin`, a target's).
pub(crate) const DLNA: &str = "nori.dlna";
pub(crate) const CHROMECAST: &str = "nori.chromecast";
const ALL: [&str; 2] = [DLNA, CHROMECAST];

/// The setting that lets nori look for devices to cast to.
pub(crate) const DEVICES: &str = "castDevices";
/// The setting that sends the songs' own files instead of nori's sound.
pub(crate) const ORIGINAL: &str = "castOriginal";
/// The plugin the DLNA caster came from. It is turned off when nori starts ([`crate::Plugins::open`]):
/// left on by an update, it would keep the caster from ever running. Turned on again, until nori next
/// starts, it finds the same renderers and the caster stands aside.
pub(crate) const DLNA_PLUGIN: &str = "community.dlna";

/// What nori's sound is sent at, whatever each song's own: one stream keeps one format. A renderer
/// reads a WAV header (or L16's type) once; the engine resamples each song to it.
pub(crate) const SOUND_RATE: u32 = 44_100;
pub(crate) const SOUND_CHANNELS: u8 = 2;

/// The encoder, DIDL item and HTTP response must describe the same stream.
#[derive(Debug, PartialEq)]
struct SoundFormat {
    encoding: Encoding,
    rate: u32,
    mime: String,
}

impl SoundFormat {
    fn wav() -> Self {
        Self { encoding: Encoding::Wav, rate: SOUND_RATE, mime: "audio/wav".into() }
    }
}

/// How long the server has to answer a piece of a song nori relays, ms.
const RELAY_WAIT_MS: u32 = 20_000;

/// The part `range` of a song held whole, no more than `most` bytes of it, as its server would answer it.
fn part_of(song: &mut nori_net::whole::Whole, range: &str, most: Option<u64>, kind: Option<&'static str>) -> Result<crate::door::Fetched, String> {
    let (from, to) = crate::door::byte_range(range).ok_or("not a byte range")?;
    let total = song.len;
    if from >= total {
        return Ok(crate::door::Fetched { status: 416, headers: vec![("content-range".into(), format!("bytes */{total}"))], body: Vec::new() });
    }
    let to = to.unwrap_or(u64::MAX).min(total - 1).min(from.saturating_add(most.unwrap_or(u64::MAX) - 1));
    let body = song.read(from, to).map_err(|e| e.to_string())?;
    let kind = kind.map(str::to_string).or_else(|| song.content_type.clone()).unwrap_or_else(|| "application/octet-stream".into());
    let headers = vec![("content-type".into(), kind), ("content-range".into(), format!("bytes {from}-{to}/{total}"))];
    Ok(crate::door::Fetched { status: 206, headers, body })
}

/// A song file on this device, read as its server would answer a range of it: what the door serves.
/// Each connection's reads take turns on the one file.
fn file_fetch(file: Box<dyn crate::SongBytes>, content_type: &str) -> crate::door::Fetch {
    use std::io::{Read, Seek, SeekFrom};
    let file = Mutex::new(file);
    let kind = if content_type.is_empty() { "application/octet-stream" } else { content_type }.to_string();
    Arc::new(move |range: &str, _: Option<u64>| {
        let (from, to) = crate::door::byte_range(range).ok_or("not a byte range")?;
        // A read that panicked left only a position behind, which each read sets anew.
        let mut f = file.lock().unwrap_or_else(|e| e.into_inner());
        let total = f.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        if from >= total {
            return Ok(crate::door::Fetched { status: 416, headers: vec![("content-range".into(), format!("bytes */{total}"))], body: Vec::new() });
        }
        let to = to.map_or(total - 1, |t| t.min(total - 1));
        f.seek(SeekFrom::Start(from)).map_err(|e| e.to_string())?;
        let mut body = vec![0; (to - from + 1) as usize];
        f.read_exact(&mut body).map_err(|e| e.to_string())?;
        let headers = vec![("content-type".into(), kind.clone()), ("content-range".into(), format!("bytes {from}-{to}/{total}"))];
        Ok(crate::door::Fetched { status: 206, headers, body })
    })
}

pub(crate) fn builtin(id: &str) -> bool {
    ALL.contains(&id)
}

/// What a caster's thread is handed.
pub(crate) enum Job {
    Event(Event),
    /// A row of the devices list was picked: `cast:<target>`.
    Action(String),
    /// What a device said on a connection the caster holds (a Chromecast's).
    Heard(u64, castv2::Message),
    /// The connection `0` closed.
    Closed(u64),
    /// A renderer a search found.
    Found(upnp::Renderer),
    /// The search ended; the ids of the renderers that answered it, None when it couldn't ask.
    Searched(Option<Vec<String>>),
    Quit,
}

/// One caster: what its thread runs.
pub(crate) trait Caster: Send + 'static {
    fn on(&mut self, cx: &mut Cx, job: Job);
}

/// The casters, each started at its first event.
#[derive(Default)]
pub(crate) struct Casters {
    runners: Mutex<BTreeMap<&'static str, Sender<Job>>>,
    /// A caster's cast runs: it hears the player.
    casting: AtomicBool,
    /// Where DLNA searches go instead of SSDP's group: a test's renderer.
    search_to: Mutex<Option<SocketAddr>>,
}

/// A caster's word `key` in `lang` (a language tag, "pl", "zh-Hans"), as a plugin's would be: what a
/// notice of its says. English for a language it lacks.
pub(crate) fn word(key: &str, lang: &str) -> Option<String> {
    let failed = match lang.split(['-', '_']).next().unwrap_or_default() {
        "pl" => "Nie udało się odtworzyć na {0}.",
        "es" => "No se pudo reproducir en {0}.",
        "zh" if lang.contains("Hant") || lang.ends_with("TW") || lang.ends_with("HK") => "無法在 {0} 上播放。",
        "zh" => "无法在 {0} 上播放。",
        _ => "Couldn't play on {0}.",
    };
    (key == "failed").then(|| failed.to_string())
}

impl Drop for Casters {
    fn drop(&mut self) {
        for to in crate::held(&self.runners).values() {
            let _ = to.send(Job::Quit);
        }
    }
}

impl Casters {
    #[cfg(feature = "testing")]
    pub(crate) fn search_at(&self, to: SocketAddr) {
        *crate::held(&self.search_to) = Some(to);
    }

    /// Whether the user lets nori look for devices.
    pub(crate) fn on(&self, plugins: &Plugins) -> bool {
        !matches!(plugins.side.stored(DEVICES), Some(Value::Switch(false)))
    }

    /// The hooks the casters hear now besides the picker, which [`Casters::on`] says: the player's and
    /// the settings', while one casts.
    pub(crate) fn hooks(&self) -> &'static [Hook] {
        if self.casting() {
            &[Hook::PlaybackStarted, Hook::PlaybackPaused, Hook::QueueChanged, Hook::SettingChanged]
        } else {
            &[]
        }
    }

    pub(crate) fn casting(&self) -> bool {
        self.casting.load(Ordering::Relaxed)
    }

    /// The casters that hear `hook` now: the picker, those that may look; the player, the one casting.
    pub(crate) fn hearing(&self, plugins: &Plugins, hook: Hook) -> Vec<&'static str> {
        match hook {
            Hook::OutputPicker if self.on(plugins) => ALL.into_iter().filter(|id| *id != DLNA || !plugins.running().iter().any(|i| i.manifest.id == DLNA_PLUGIN)).collect(),
            Hook::OutputPicker => Vec::new(),
            _ => plugins.lan.cast().map(|c| c.plugin).and_then(|p| ALL.into_iter().find(|id| *id == p)).filter(|_| self.casting()).into_iter().collect(),
        }
    }

    /// Hands `job` to caster `id`, starting its thread at the first.
    pub(crate) fn tell(&self, plugins: &Arc<Plugins>, id: &str, job: Job) {
        let Some(id) = ALL.into_iter().find(|i| *i == id) else { return };
        let mut runners = crate::held(&self.runners);
        if let Some(to) = runners.get(id) {
            if to.send(job).is_ok() {
                return;
            }
            // Its thread ended (a panic): a new one.
            runners.remove(id);
            return self.start(&mut runners, plugins, id, None);
        }
        self.start(&mut runners, plugins, id, Some(job));
    }

    fn start(&self, runners: &mut BTreeMap<&'static str, Sender<Job>>, plugins: &Arc<Plugins>, id: &'static str, first: Option<Job>) {
        let (to, from) = mpsc::channel();
        if let Some(job) = first {
            let _ = to.send(job);
        }
        let mut cx = Cx { id, plugins: Arc::downgrade(plugins), me: to.clone(), timers: BTreeMap::new(), started: None };
        let spawned = std::thread::Builder::new().name(format!("nori-cast-{}", &id[5..])).spawn(move || {
            let mut caster: Box<dyn Caster> = match id {
                DLNA => Box::new(dlna::Dlna::default()),
                _ => Box::new(chromecast::Chromecast::default()),
            };
            loop {
                let job = match cx.next_timer() {
                    Some((timer, at)) => match from.recv_timeout(at.saturating_duration_since(Instant::now())) {
                        Ok(job) => job,
                        Err(RecvTimeoutError::Timeout) => {
                            cx.fired(timer);
                            Job::Event(Event::Timer(timer))
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                    },
                    None => match from.recv() {
                        Ok(job) => job,
                        Err(_) => return,
                    },
                };
                if matches!(job, Job::Quit) || cx.plugins.strong_count() == 0 {
                    caster.on(&mut cx, Job::Quit);
                    return;
                }
                caster.on(&mut cx, job);
            }
        });
        match spawned {
            Ok(_) => {
                runners.insert(id, to);
            }
            Err(e) => nori_model::alog::info(&format!("{id}: no thread: {e}")),
        }
    }
}

/// What the player is doing, as a caster reads it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Now {
    pub(crate) song: Option<Song>,
    pub(crate) index: Option<u32>,
    pub(crate) playing: bool,
    pub(crate) position_ms: u64,
    pub(crate) shuffle: bool,
    pub(crate) repeat: Repeat,
}

/// What a caster reaches of nori, on its own thread.
pub(crate) struct Cx {
    id: &'static str,
    plugins: Weak<Plugins>,
    /// Its own thread's jobs, for a connection's reader.
    me: Sender<Job>,
    /// Its timers: when each fires, and every how long it fires again.
    timers: BTreeMap<u32, (Instant, Option<Duration>)>,
    /// When the cast running started, for the log.
    started: Option<Instant>,
}

impl Cx {
    fn plugins(&self) -> Option<Arc<Plugins>> {
        self.plugins.upgrade()
    }

    pub(crate) fn info(&self, line: &str) {
        nori_model::alog::info(&format!("{}: {line}", self.id));
    }

    /// Where a DLNA search goes instead of SSDP's group, in a test.
    pub(crate) fn search_to(&self) -> Option<SocketAddr> {
        *crate::held(&self.plugins()?.casters.search_to)
    }

    /// This caster's reach of nori for a thread of its own beside the caster's: no timers, no cast.
    pub(crate) fn apart(&self) -> Cx {
        Cx { id: self.id, plugins: self.plugins.clone(), me: self.me.clone(), timers: BTreeMap::new(), started: None }
    }

    /// What nori serves is for the device at `host` from now on ([`crate::lan::Lan::face`]).
    pub(crate) fn face(&self, host: &str) {
        if let Some(p) = self.plugins() {
            p.lan.face(host);
        }
    }

    pub(crate) fn sender(&self) -> Sender<Job> {
        self.me.clone()
    }

    // Timers.

    pub(crate) fn start_timer(&mut self, timer: u32, ms: u32, repeat: bool) {
        let every = Duration::from_millis(ms as u64);
        self.timers.insert(timer, (Instant::now() + every, repeat.then_some(every)));
    }

    pub(crate) fn stop_timer(&mut self, timer: u32) {
        self.timers.remove(&timer);
    }

    fn next_timer(&self) -> Option<(u32, Instant)> {
        self.timers.iter().map(|(t, (at, _))| (*t, *at)).min_by_key(|(_, at)| *at)
    }

    fn fired(&mut self, timer: u32) {
        match self.timers.get(&timer).copied() {
            Some((at, Some(every))) => {
                self.timers.insert(timer, ((at + every).max(Instant::now()), Some(every)));
            }
            _ => {
                self.timers.remove(&timer);
            }
        }
    }

    // The player.

    pub(crate) fn now(&self) -> Now {
        let Some(p) = self.plugins() else { return Now::default() };
        let library = p.library();
        let (moment, position_ms) = p.moment();
        let song = moment.song.as_ref().zip(library.as_ref()).and_then(|(id, l)| l.queued(id));
        Now {
            song,
            index: moment.index,
            playing: moment.playing,
            position_ms,
            shuffle: library.as_ref().is_some_and(|l| l.shuffle()),
            repeat: library.as_ref().map_or(Repeat::Off, |l| l.repeat()),
        }
    }

    pub(crate) fn queued(&self, index: u32) -> Option<Song> {
        self.plugins()?.library()?.queue(index, 1).into_iter().next()
    }

    pub(crate) fn queue_length(&self) -> u32 {
        self.plugins().and_then(|p| p.library()).map_or(0, |l| l.queue_length())
    }

    pub(crate) fn control(&self, c: Control) {
        if let Some(p) = self.plugins() {
            p.side.control(c);
        }
    }

    // Settings.

    /// Whether casts send the songs' own files: unless the user turned it off.
    pub(crate) fn original(&self) -> bool {
        self.plugins().is_some_and(|p| !matches!(p.side.stored(ORIGINAL), Some(Value::Switch(false))))
    }

    /// What a volume key changes the device's volume by, of 100.
    pub(crate) fn volume_step(&self) -> i32 {
        self.plugins().map_or(5, |p| p.cast_volume_step())
    }

    pub(crate) fn failed(&self, device: &str) {
        if let Some(p) = self.plugins() {
            p.side.notice(self.id, true, "failed", &[device.to_string()]);
        }
    }

    // What another device fetches.

    /// Checking availability must not publish a proxy URL.
    pub(crate) fn has_file(&self, song: &Song) -> bool {
        let Some(media) = self.plugins().and_then(|p| p.lan.media()) else { return false };
        let key = song.key();
        let id = key.text();
        media.stream_url(&id).is_some() || media.file(&id).is_some() || media.has_resolved_stream(&id)
    }

    /// `song`'s file at a URL a device on the LAN fetches. A file on this device is served at nori's
    /// door. A song on a server: at the server's own URL when `direct` (a device that fetches as a
    /// browser does), else served at the door ([`Cx::relayed_stream_url`]). A provider plugin's song
    /// (such as YouTube Music) is resolved on demand and relayed through the door so it shares nori's
    /// transport and bounded range requests. The door says its type is `kind`, or what its server says
    /// it is.
    pub(crate) fn song_url(&self, song: &Song, direct: bool, kind: Option<&'static str>) -> Result<SongUrl, String> {
        let p = self.plugins().ok_or("gone")?;
        let media = p.lan.media().ok_or("no profile open")?;
        let key = song.key();
        let id = key.text();
        if let Some(file) = media.file(&id) {
            return p.lan.relay(file_fetch(file, kind.unwrap_or(&song.content_type))).ok_or_else(|| "not on a LAN".to_string());
        }
        if let Some(url) = media.stream_url(&id) {
            return if direct {
                p.lan.reachable_url(self.id, url).map(SongUrl::direct).map_err(|(_, why)| why.to_string())
            } else {
                self.relayed_stream_url(url, kind, None, None)
            };
        }
        let resolved = media.resolve_stream(&id).ok_or_else(|| format!("no stream for {key}"))?;
        let mut relayed = self.relayed_stream_url(resolved.url, kind, resolved.part, Some(id.into_owned()))?;
        relayed.content_type = resolved.content_type;
        Ok(relayed)
    }

    /// A song served at nori's door, fetched from its server through nori's own HTTP (the
    /// profile's TLS, proxy and login), for a device that can't take the server's URL as it is: DLNA
    /// renderers ask HEAD first, which a Subsonic API refuses, and provider plugins (YouTube Music)
    /// require nori's transport and bounded range requests. When `resolve_id` is set, an HTTP 401/403
    /// (expired provider stream URL) notifies the provider and re-resolves once.
    fn relayed_stream_url(&self, url: String, kind: Option<&'static str>, piece_limit: Option<u64>, resolve_id: Option<String>) -> Result<SongUrl, String> {
        let p = self.plugins().ok_or("gone")?;
        let plugins = self.plugins.clone();
        // The song once it came whole, from a server that ignores ranges.
        let whole: Mutex<Option<nori_net::whole::Whole>> = Mutex::default();
        let active_url: Mutex<String> = Mutex::new(url);
        let fetch: crate::door::Fetch = Arc::new(move |range: &str, most: Option<u64>| {
            let p = plugins.upgrade().ok_or("gone")?;
            let transport = p.transport.lock().unwrap_or_else(PoisonError::into_inner).clone().ok_or("no transport yet")?;
            let refresh = |current: &str| -> Option<String> {
                let id = resolve_id.as_deref()?;
                let media = p.lan.media()?;
                // Only one concurrent reader refreshes a given expired URL.
                let mut guard = active_url.lock().unwrap_or_else(PoisonError::into_inner);
                if guard.as_str() != current {
                    return Some(guard.clone());
                }
                media.stream_refused(id);
                let fresh = media.resolve_stream(id)?;
                *guard = fresh.url.clone();
                Some(fresh.url)
            };
            // A read that panicked left only a position behind, which each read sets anew.
            let mut whole = whole.lock().unwrap_or_else(|e| e.into_inner());
            if most.is_none() && whole.is_none() {
                let mut current = active_url.lock().unwrap_or_else(PoisonError::into_inner).clone();
                let mut retried = false;
                loop {
                    match nori_tasks::block_on(nori_net::whole::Whole::fetch(&*transport, current.clone(), &p.dir)).map_err(|e| e.to_string())? {
                        Ok(song) => {
                            *whole = Some(song);
                            break;
                        }
                        Err(status @ (401 | 403)) if !retried => {
                            if let Some(next) = refresh(&current) {
                                current = next;
                                retried = true;
                                continue;
                            }
                            return Ok(crate::door::Fetched { status, headers: Vec::new(), body: Vec::new() });
                        }
                        Err(status) => return Ok(crate::door::Fetched { status, headers: Vec::new(), body: Vec::new() }),
                    }
                }
            }
            if let Some(song) = whole.as_mut() {
                return part_of(song, range, most, kind);
            }
            drop(whole);
            let mut current = active_url.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let mut retried = false;
            loop {
                let exchange = Exchange {
                    url: current.clone(),
                    headers: [("Range".to_string(), range.to_string())].into(),
                    method: Some(HttpMethod::Get),
                    timeout_ms: RELAY_WAIT_MS,
                    most,
                    ..Default::default()
                };
                let r = nori_tasks::block_on(transport.send(exchange)).map_err(|e| e.to_string())?;
                if matches!(r.status, 401 | 403) && !retried {
                    if let Some(next) = refresh(&current) {
                        current = next;
                        retried = true;
                        continue;
                    }
                }
                let mut headers: Vec<_> = r.headers.into_iter().map(|h| (h.name.to_ascii_lowercase(), h.value)).collect();
                if let Some(kind) = kind {
                    headers.retain(|(name, _)| name != "content-type");
                    headers.push(("content-type".into(), kind.into()));
                }
                return Ok(crate::door::Fetched { status: r.status, headers, body: r.body });
            }
        });
        p.lan.relay_limited(fetch, piece_limit).ok_or_else(|| "not on a LAN".to_string())
    }

    /// nori's picture, for a device playing nori's sound ([`crate::lan::Lan::picture_url`]).
    pub(crate) fn picture_url(&self, big: bool) -> Option<String> {
        self.plugins()?.lan.picture_url(big)
    }

    pub(crate) fn cover_url(&self, song: &Song, size: u32) -> Option<String> {
        let p = self.plugins()?;
        let key = song.key();
        let fallback = key.text();
        let id = song.cover_art.as_deref().filter(|s| !s.is_empty()).unwrap_or(&fallback);
        let url = p.lan.media()?.cover_url(id, size)?;
        p.lan.reachable_url(self.id, url).ok()
    }

    /// Serves nori's sound at the door as `format`, the engine's pump running `lead` ahead
    /// ([`Sink::lead`]); its URL.
    fn serve(&self, format: &SoundFormat, lead: Lead) -> Result<String, String> {
        let p = self.plugins().ok_or("gone")?;
        let mut sink = Sink::served(format.encoding);
        sink.mime = Some(format.mime.clone());
        (sink.rate, sink.channels, sink.lead) = (Some(format.rate), Some(SOUND_CHANNELS), Some(lead));
        // The renderer can ask for its header before the engine has opened the output.
        sink.open(format.rate, SOUND_CHANNELS);
        p.lan.serve_sink(self.id, Arc::new(sink)).ok_or_else(|| "not on a LAN".to_string())
    }

    pub(crate) fn set_latency(&self, ms: u32) {
        if let Some(p) = self.plugins() {
            p.lan.sink_latency(self.id, ms);
        }
    }

    pub(crate) fn stop_sound(&self) {
        if let Some(p) = self.plugins() {
            p.lan.stop_sink(self.id);
        }
    }

    // The devices list and the cast.

    pub(crate) fn offer(&self, targets: Vec<(String, String)>) {
        if let Some(p) = self.plugins() {
            p.lan.offer(self.id, targets);
        }
    }

    pub(crate) fn show_as(&self, target: &str, look: CastLook) {
        if let Some(p) = self.plugins() {
            p.lan.show_as(self.id, target.to_string(), look);
        }
    }

    pub(crate) fn browse(&self, kind: &str, on: bool) {
        if let Some(p) = self.plugins() {
            if on {
                p.lan.browse(self.id, kind);
            } else {
                p.lan.stop_browsing(self.id, kind);
            }
        }
    }

    pub(crate) fn start_cast(&mut self, kind: CastKind, device: &str, target: &str) {
        let Some(p) = self.plugins() else { return };
        self.started = Some(Instant::now());
        p.lan.start_cast(self.id, kind, device.to_string(), Some(target));
        // Refused while a plugin's cast runs: only one cast at a time.
        p.casters.casting.store(p.lan.cast().is_some_and(|c| c.plugin == self.id), Ordering::Relaxed);
        p.rehear();
    }

    pub(crate) fn report(&self, playing: bool, position_ms: Option<u64>, volume: Option<u8>) {
        if let Some(p) = self.plugins() {
            p.lan.report_cast(self.id, playing, position_ms, volume.map(|v| v.min(100)));
        }
    }

    /// A cast that did not come about: what its device was to fetch is let go of.
    pub(crate) fn no_cast(&self) {
        if let Some(p) = self.plugins() {
            p.lan.forget_proxied(self.id);
        }
    }

    pub(crate) fn end_cast(&mut self) {
        let Some(p) = self.plugins() else { return };
        if let Some(at) = self.started.take() {
            self.info(&format!("cast ended after {} s", at.elapsed().as_secs()));
        }
        p.lan.end_cast(self.id);
        p.lan.forget_proxied(self.id);
        p.casters.casting.store(false, Ordering::Relaxed);
        p.rehear();
    }

    // The network.

    /// A request to a device on the LAN, through the client's transport: its status and body. Only
    /// private addresses: these are the devices nori found.
    pub(crate) fn fetch(&self, method: HttpMethod, url: &str, headers: &[(&str, &str)], body: Option<Vec<u8>>, timeout_ms: u32) -> Result<(u16, Vec<u8>), String> {
        let host = crate::host::host_of(url).ok_or_else(|| format!("{url}: not an http URL"))?;
        if crate::lan::private_addresses(host, 0).is_none() {
            return Err(format!("{host} is not on the LAN"));
        }
        let p = self.plugins().ok_or("gone")?;
        let transport = p.transport.lock().unwrap_or_else(PoisonError::into_inner).clone().ok_or("no transport yet")?;
        let exchange = Exchange {
            url: url.to_string(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body,
            method: Some(method),
            timeout_ms,
            ..Default::default()
        };
        nori_tasks::block_on(transport.send(exchange)).map(|r| (r.status, r.body)).map_err(|e| e.to_string())
    }
}
