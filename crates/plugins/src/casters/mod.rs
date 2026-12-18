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
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use nori_model::Song;
use nori_net::transport::{Exchange, HttpMethod};

use crate::lan::{CastKind, CastLook};
use crate::manifest::Hook;
use crate::runtime::points::hooks::Event;
use crate::sink::{Encoding, Sink};
use crate::{Control, Plugins, Repeat, Value};

/// The DLNA caster's id, where a plugin's would be (a cast's `plugin`, a target's).
pub(crate) const DLNA: &str = "nori.dlna";
pub(crate) const CHROMECAST: &str = "nori.chromecast";
const ALL: [&str; 2] = [DLNA, CHROMECAST];

/// The setting that lets nori look for devices to cast to.
pub(crate) const DEVICES: &str = "castDevices";
/// The setting that sends the songs' own files instead of nori's sound.
pub(crate) const ORIGINAL: &str = "castOriginal";
/// The plugin the DLNA caster came from: while it is on, it finds the same renderers, and this one
/// stands aside.
const DLNA_PLUGIN: &str = "community.dlna";

/// What a volume key changes, of 100, as for a deep sink.
pub(crate) const VOLUME_STEP: i32 = 5;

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

    /// Whether casts send the songs' own files.
    pub(crate) fn original(&self) -> bool {
        self.plugins().is_some_and(|p| matches!(p.side.stored(ORIGINAL), Some(Value::Switch(true))))
    }

    pub(crate) fn failed(&self, device: &str) {
        if let Some(p) = self.plugins() {
            p.side.notice(self.id, true, "failed", &[device.to_string()]);
        }
    }

    // What another device fetches.

    /// Song `id`'s stream, as a device on the LAN reaches it.
    pub(crate) fn stream_url(&self, id: &str) -> Result<String, String> {
        let p = self.plugins().ok_or("gone")?;
        let url = p.lan.media().ok_or("no profile open")?.stream_url(id).ok_or_else(|| format!("no stream for {id}"))?;
        p.lan.reachable_url(self.id, url).map_err(|(_, why)| why.to_string())
    }

    pub(crate) fn cover_url(&self, id: &str, size: u32) -> Option<String> {
        let p = self.plugins()?;
        let url = p.lan.media()?.cover_url(id, size)?;
        p.lan.reachable_url(self.id, url).ok()
    }

    /// nori's own sound served at a LAN URL from now on; the URL.
    pub(crate) fn serve(&self, encoding: Encoding) -> Result<String, String> {
        let p = self.plugins().ok_or("gone")?;
        p.lan.serve_sink(self.id, Arc::new(Sink::served(encoding))).ok_or_else(|| "not on a LAN".to_string())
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

    pub(crate) fn start_cast(&mut self, kind: CastKind, device: &str) {
        let Some(p) = self.plugins() else { return };
        self.started = Some(Instant::now());
        p.lan.start_cast(self.id, kind, device.to_string());
        // Refused while a plugin's cast runs: only one cast at a time.
        p.casters.casting.store(p.lan.cast().is_some_and(|c| c.plugin == self.id), Ordering::Relaxed);
        p.rehear();
    }

    pub(crate) fn report(&self, playing: bool, position_ms: u64, volume: Option<u8>) {
        if let Some(p) = self.plugins() {
            p.lan.report_cast(self.id, playing, position_ms, volume.map(|v| v.min(100)));
        }
    }

    pub(crate) fn end_cast(&mut self) {
        let Some(p) = self.plugins() else { return };
        if let Some(at) = self.started.take() {
            self.info(&format!("cast ended after {} s", at.elapsed().as_secs()));
        }
        p.lan.end_cast(self.id);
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
        let transport = p.transport.lock().expect("not poisoned").clone().ok_or("no transport yet")?;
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
