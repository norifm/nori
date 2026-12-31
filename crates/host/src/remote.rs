//! Remote control on the terminal and desktop clients: the session's player as the core's
//! [`RemotePlayer`], the active device while it is another one ([`Elsewhere`]), which the session's
//! controls then act on, and mDNS through mdns-sd for nearby devices (`desktop` feature). A [`Remote`] is
//! made only while remote control or jams are switched on.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(feature = "desktop")]
use std::sync::Weak;

use nori_core::remote::{JamCall, JamControls, Mirror, MirrorRow, MirrorRows, Playing, Press, Reach, Remote, RemotePlayer, RemoteShown};
#[cfg(feature = "desktop")]
use nori_core::remote::{Announcement, Discovery};
use nori_core::playlist::PlaylistView;
use nori_core::{ItemKey, PageOrigin, QueueMarks, Song};
use nori_engine::{Engine, Status};
use nori_remote::wire::Op;
use parking_lot::Mutex;

use crate::session::{Handle, Out, Said};
use crate::Level;

/// The session's remote, while there is one.
pub struct Remotes {
    slot: Mutex<Option<Arc<Remote>>>,
    level: Arc<Level>,
    /// Another device plays, as last seen.
    mirroring: AtomicBool,
    /// A plugin's cast's volume, which other devices see and set while it has one.
    cast_volume: Mutex<Option<u8>>,
}

impl Remotes {
    pub(crate) fn new(level: Arc<Level>) -> Remotes {
        Remotes { slot: Mutex::default(), level, mirroring: AtomicBool::new(false), cast_volume: Mutex::new(None) }
    }

    /// The active device while it is another one: the player shows and controls it instead of this one.
    pub fn elsewhere(&self) -> Option<Elsewhere> {
        let remote = self.get()?;
        let (mirror, rows) = remote.mirrored()?;
        Some(Elsewhere { mirror, rows, remote })
    }

    /// The jam this device is a guest in, as [`crate::session::Handle::jam_playing`] shows it.
    pub(crate) fn jam_playing(&self) -> Option<Elsewhere> {
        let remote = self.get()?;
        let mut mirror = remote.jam_playing()?;
        let rows = std::mem::take(&mut mirror.rows).into();
        Some(Elsewhere { mirror, rows, remote })
    }

    /// Notes whether another device plays now; true when it just started to.
    fn mirroring(&self, on: bool) -> bool {
        let was = self.mirroring.swap(on, Ordering::Relaxed);
        on && !was
    }

    pub fn get(&self) -> Option<Arc<Remote>> {
        self.slot.lock().clone()
    }

    pub(crate) fn set(&self, remote: Option<Arc<Remote>>) {
        // Out of the slot first: going, it tells [`Shown`], which reads the slot.
        let old = std::mem::replace(&mut *self.slot.lock(), remote);
        if let Some(old) = old {
            old.stop();
        }
    }

    /// Tells the remote (if any) where the engine is now.
    pub fn played(&self, engine: &Engine) {
        let Some(r) = self.get() else { return };
        r.played_read(|_| engine.status_with(|s| self.playing(s)));
    }

    /// The playback other devices see, from the engine's status `s`.
    fn playing(&self, s: &Status) -> Playing {
        nori_engine::core::playing(s, self.cast_volume.lock().or(self.level.percent()))
    }

    /// A plugin's cast has this volume from now on; none, this device's own again.
    #[cfg(feature = "plugins")]
    pub(crate) fn cast_volume(&self, volume: Option<u8>, engine: &Engine) {
        *self.cast_volume.lock() = volume;
        self.played(engine);
    }
}

/// The session's engine playing along with the jam this guest listens along to.
pub(crate) struct Along {
    pub(crate) engine: Arc<Engine>,
    pub(crate) session: Arc<nori_core::queue::Session>,
}

impl nori_core::remote::Follower for Along {
    fn lead(&self, lead: Option<nori_core::remote::Lead>) {
        nori_engine::core::follow(&self.engine, &self.session, lead);
    }
}

/// What another device asks of this one, done to the session's queue and engine as its own keys would.
pub(crate) struct HostPlayer(pub(crate) Handle);

impl RemotePlayer for HostPlayer {
    fn stop_cast(&self) {
        #[cfg(feature = "plugins")]
        if let Some(plugins) = &self.0.plugins {
            plugins.cast_button(nori_plugins::CastButton::Stop);
        }
    }

    fn apply(&self, op: Op) {
        let h = &self.0;
        #[cfg(feature = "plugins")]
        if h.local_receiver().is_some_and(|receiver| receiver.remote_edit(&op)) {
            return;
        }
        match op {
            Op::Play => h.play_here(),
            Op::Pause => {
                h.engine.pause();
            }
            Op::Seek { ms } => {
                h.engine.seek(ms);
            }
            Op::Next => {
                h.engine.next();
            }
            Op::Previous => {
                h.engine.previous();
            }
            Op::Jump { index, .. } => {
                h.picked();
                h.engine.play_at(index as usize, 0);
            }
            Op::Remove { index, .. } => h.remove_here(index as usize),
            Op::Clear => h.clear_here(),
            Op::RestoreCleared => {
                h.restore_all_here();
            }
            Op::RestoreQueue { id } => h.restore_previous_here(id),
            Op::DismissQueue { id, back } => {
                h.dismiss_previous_here(id, back);
            }
            Op::Move { from, to, .. } => h.move_here(from as usize, to as usize),
            Op::Restore { song, index } => h.put_back_from_afar(song, index as usize),
            Op::Add { songs, next } => h.enqueue_here(songs, next),
            Op::Replace { songs, index, position_ms, play, order, shuffle, repeat, marks, .. } => h.replace(songs, index as usize, position_ms, play, order, shuffle, repeat, marks),
            Op::Shuffle { on } => h.shuffle_here(on),
            Op::Repeat { mode } => h.repeat_here(mode),
            Op::QueueMode { name, value } => h.queue_mode_from_afar(&name, &value),
            Op::Volume { percent } => return h.volume_from_afar(percent as f32 / 100.0),
            Op::CastTo { output } => return h.cast_from_afar(output),
            // The devices see it once the core has marked it.
            Op::Star { id, on, source } => return h.star_from_afar(id, source, on),
            // The core keeps transfers, pages, time exchanges, lyrics timing and jam ops to itself.
            Op::Transfer { .. } | Op::LibraryMarks { .. } | Op::Page { .. } | Op::Clock { .. } | Op::LyricsTiming { .. } | Op::Request { .. } | Op::Decide { .. } | Op::Promote { .. } | Op::Kick { .. } | Op::Admit { .. } | Op::JamSet { .. } | Op::JamEnd => {}
        }
        h.remotes.played(&h.engine);
    }
}

/// Tells the client to read the devices or the jam again. Once another device plays, this one's engine
/// stops and lets its output go.
pub(crate) struct Shown {
    pub(crate) out: Out,
    pub(crate) remotes: Arc<Remotes>,
    pub(crate) engine: Arc<Engine>,
}

impl RemoteShown for Shown {
    fn marks_changed(&self) {
        (self.out)(Said::Starred);
    }

    fn changed(&self) {
        {
            // Neither a profile switch nor an incoming queue can overtake this release.
            let slot = self.remotes.slot.lock();
            if let Some(remote) = slot.as_ref() {
                remote.with_output_elsewhere(|elsewhere| {
                    if self.remotes.mirroring(elsewhere) {
                        self.engine.release_now();
                    }
                });
            } else {
                self.remotes.mirroring(false);
            }
        }
        (self.out)(Said::Remote);
    }

    fn jam_ended(&self, host: Option<String>) {
        (self.out)(Said::JamEnded { host });
    }

    fn jam_called(&self, call: JamCall) {
        (self.out)(Said::JamCalled(call));
    }
}

/// The account's active device while it is another one, as read at one moment: what the player shows
/// instead of this device's own playback, and where its controls go.
#[derive(Clone)]
pub struct Elsewhere {
    /// The device and its playback, its rows aside.
    pub mirror: Mirror,
    /// Its queue as `Mirror::rows` has it.
    pub rows: MirrorRows,
    remote: Arc<Remote>,
}

impl Elsewhere {
    /// Whether it offers previous queue `id` to be restored.
    pub(crate) fn offers(&self, id: i64) -> bool {
        self.mirror.previous_queue.as_ref().is_some_and(|p| p.id == id)
    }

    /// The song playing there.
    pub fn song(&self) -> Option<&Song> {
        self.row().map(|r| &r.song)
    }

    /// Whether song `key` is starred as the device shows it; None when it is not in its queue.
    pub(crate) fn starred(&self, key: &ItemKey) -> Option<bool> {
        self.rows.iter().find(|r| nori_core::Keyed::is(&r.song, key)).map(|r| r.song.starred)
    }

    /// [`Elsewhere::starred`] of every song in its queue, for a list of songs to look up: the queue's first
    /// row of a song says.
    pub(crate) fn hearts(&self) -> HashMap<(Option<&str>, &str), bool> {
        let mut hearts = HashMap::with_capacity(self.rows.len());
        for r in self.rows.iter() {
            hearts.entry((r.song.source.as_deref(), r.song.id.as_str())).or_insert(r.song.starred);
        }
        hearts
    }

    /// Stars song `key` there when its queue has it ([`Remote::star_where_playing`]); false otherwise.
    pub fn star(&self, key: &ItemKey, on: bool) -> bool {
        self.remote.clone().star_where_playing(key.clone(), on)
    }

    pub(crate) fn row(&self) -> Option<&MirrorRow> {
        self.mirror.at.and_then(|a| self.rows.get(a as usize))
    }

    /// Where the song is now: what the device's listener hears at this moment ([`Mirror::position_now`]).
    pub fn position_ms(&self) -> i64 {
        self.mirror.position_now()
    }

    /// The device's queue as this client reads its own: the rows known here in play order, the one
    /// playing current. Its indexes are positions in the rows; [`Elsewhere::op`] turns them back into
    /// the device's list indexes.
    pub fn view(&self) -> PlaylistView {
        PlaylistView { songs: self.rows.iter().map(|r| r.song.clone()).collect(), ..self.view_without_songs() }
    }

    /// [`Elsewhere::view`] for a reader that has the songs.
    pub(crate) fn view_without_songs(&self) -> PlaylistView {
        let m = &self.mirror;
        PlaylistView {
            songs: Vec::new(),
            held_start: 0,
            held_end: 0,
            len: self.rows.len() as u32,
            list_rev: m.rev,
            order: (0..self.rows.len() as u32).collect(),
            queued: Vec::new(),
            index: m.at.filter(|&a| (a as usize) < self.rows.len()).map_or(-1, |a| a as i32),
            shuffle: m.shuffle,
            repeat: m.repeat,
            bridging: false,
            rev: m.rev,
        }
    }

    /// The device's volume, 0 to 1, when it can be set.
    pub fn volume(&self) -> Option<f32> {
        self.mirror.volume.map(|v| v as f32 / 100.0)
    }

    /// `songs` from `start` (or shuffled) as the device's queue, playing, its repeat kept. `page`: the one
    /// they are the list of. `keep`: the start is the song playing there, which goes on where it is.
    fn replace(&self, songs: Vec<Song>, start: usize, shuffle: bool, page: Option<PageOrigin>, keep: bool) -> Op {
        let (position_ms, play) = if keep { (self.position_ms(), self.mirror.playing) } else { (0, true) };
        let marks = QueueMarks { origin: page, ..Default::default() };
        Op::Replace { songs, index: start as u32, position_ms, play, order: None, shuffle, repeat: self.mirror.repeat, transfer: None, listen: None, mix: None, marks: Some(marks), jam: None }
    }

    pub(crate) fn play(&self, songs: Vec<Song>, start: usize, shuffle: bool, page: Option<PageOrigin>, keep: bool) {
        self.send(self.replace(songs, start, shuffle, page, keep));
    }

    /// Puts song `id`, removed here, back where it was in the device's queue; false when it was not.
    pub(crate) fn put_back(&self, key: &ItemKey) -> bool {
        self.remote.clone().put_back(self.mirror.id.clone(), key.clone())
    }

    /// Puts back what the last clear from here took out of the device's queue; false when there was none.
    pub(crate) fn put_back_cleared(&self) -> bool {
        self.remote.clone().put_back_cleared(self.mirror.id.clone())
    }

    /// This jam guest's `press` as a control ([`Remote::jam_op`]).
    pub(crate) fn jam_op(&self, press: Press) -> Option<Op> {
        self.remote.jam_op(press)
    }

    /// This jam guest's control `op`, by its role ([`Remote::jam_press`]).
    pub(crate) fn jam_press(&self, op: Op) -> Reach {
        self.remote.clone().jam_press(op)
    }

    /// What this jam guest's controls reach, and what its play button shows; None outside a jam.
    pub fn jam_controls(&self) -> Option<JamControls> {
        self.remote.jam_controls()
    }

    /// `press`, naming rows by their place in [`Elsewhere::view`], as a command for the device.
    pub(crate) fn op(&self, press: Press) -> Option<Op> {
        let index = |k: u32| self.rows.get(k as usize).map(|r| r.index);
        self.mirror.op(match press {
            Press::Jump { index: k } => Press::Jump { index: index(k)? },
            Press::Remove { index: k } => Press::Remove { index: index(k)? },
            Press::Move { from, to } => Press::Move { from: index(from)?, to: index(to)? },
            press => press,
        })
    }

    pub(crate) fn send(&self, op: Op) {
        self.remote.clone().send(self.mirror.id.clone(), op);
    }
}

/// The process's media controls while a session drives them: what they last saw, and the cover they
/// show.
#[cfg(feature = "desktop")]
pub(crate) struct Media {
    pub(crate) mpris: Arc<nori_mpris::Mpris>,
    pub(crate) seen: Mutex<crate::PlaceSeen>,
    pub(crate) cover: NowCover,
}

#[cfg(feature = "desktop")]
impl Media {
    pub(crate) fn new(mpris: Arc<nori_mpris::Mpris>, covers: Option<Arc<nori_covers::loader::Loader>>, core: Arc<nori_core::Core>) -> Media {
        let read = covers.map(|covers| {
            Arc::new(move |id: &str| {
                let url = core.cover_address(id.to_string(), nori_core::covers::cover_rendition(NOW_COVER_PX))?;
                read_cover(&covers, &url)
            }) as Arc<ReadCover>
        });
        let media = Arc::downgrade(&mpris);
        let told = Arc::new(move || {
            if let Some(m) = media.upgrade() {
                m.changed();
            }
        });
        Media { mpris, seen: Mutex::default(), cover: NowCover::new(read, told) }
    }
}

/// Reads cover `id`: its bytes, and its file in the cover cache where the cache keeps it.
#[cfg(feature = "desktop")]
type ReadCover = dyn Fn(&str) -> Option<(Vec<u8>, Option<std::path::PathBuf>)> + Send + Sync;

/// The cover of the song the media controls show: its bytes where they draw them, and its file where the
/// cover cache keeps it, for MPRIS, never the signed server address. One worker reads and converts the
/// covers, one at a time, and only the one wanted now.
#[cfg(feature = "desktop")]
pub(crate) struct NowCover {
    /// None without a cover cache.
    read: Option<Arc<ReadCover>>,
    /// Tells the media controls a cover is in.
    told: Arc<dyn Fn() + Send + Sync>,
    shared: Arc<CoverShared>,
    /// The worker, started at the first cover asked for.
    worker: std::sync::Once,
}

#[cfg(feature = "desktop")]
#[derive(Default)]
struct CoverShared {
    shown: Mutex<CoverShown>,
    /// Signalled when `next` is filled or the cover is closed.
    asked: parking_lot::Condvar,
}

/// The cover the media controls show.
#[cfg(feature = "desktop")]
#[derive(Default)]
struct CoverShown {
    /// The cover wanted now; none while nothing with a cover plays.
    wanted: Option<String>,
    /// Its file, once read.
    file: Option<CoverFile>,
    /// The cover for the worker to read next: the latest one asked for while it read another.
    next: Option<String>,
    closed: bool,
}

/// A cover read for the media controls.
#[cfg(feature = "desktop")]
#[derive(Clone)]
pub(crate) struct CoverFile {
    /// Its bytes as the controls draw them ([`art`]); none where they take the file.
    pub(crate) bytes: Option<Arc<[u8]>>,
    /// Its file in the cover cache; none for a cover the cache does not keep (a provider's).
    pub(crate) path: Option<std::path::PathBuf>,
}

#[cfg(feature = "desktop")]
impl NowCover {
    fn new(read: Option<Arc<ReadCover>>, told: Arc<dyn Fn() + Send + Sync>) -> NowCover {
        NowCover { read, told, shared: Arc::default(), worker: std::sync::Once::new() }
    }

    /// Cover `id`'s file once read, `id` being the cover wanted now (none: no cover is); asked for another
    /// cover, the worker reads it next and the media controls are told when it is in.
    pub(crate) fn of(&self, id: Option<&str>) -> Option<CoverFile> {
        let read = self.read.as_ref()?;
        let mut shown = self.shared.shown.lock();
        if shown.wanted.as_deref() == id {
            return shown.file.clone();
        }
        shown.wanted = id.map(str::to_string);
        shown.file = None;
        shown.next = shown.wanted.clone();
        if shown.next.is_some() {
            self.worker.call_once(|| {
                let (shared, read, told) = (self.shared.clone(), read.clone(), self.told.clone());
                crate::spawn("nori-now-cover", move || read_covers(&shared, &*read, &*told));
            });
            self.shared.asked.notify_one();
        }
        None
    }
}

#[cfg(feature = "desktop")]
impl Drop for NowCover {
    fn drop(&mut self) {
        self.shared.shown.lock().closed = true;
        self.shared.asked.notify_one();
    }
}

/// The worker: reads each cover asked for, converts it for the controls, and keeps it if it is still the
/// one wanted; a cover no longer wanted is dropped as soon as that is known.
#[cfg(feature = "desktop")]
fn read_covers(shared: &CoverShared, read: &ReadCover, told: &(dyn Fn() + Send + Sync)) {
    let still_wanted = |id: &str| shared.shown.lock().wanted.as_deref() == Some(id);
    loop {
        let id = {
            let mut shown = shared.shown.lock();
            loop {
                if shown.closed {
                    return;
                }
                if let Some(id) = shown.next.take() {
                    break id;
                }
                shared.asked.wait(&mut shown);
            }
        };
        let Some((file, path)) = read(&id) else { continue };
        if !still_wanted(&id) {
            continue;
        }
        let file = CoverFile { bytes: art(file, nori_mpris::DRAWS_ART, nori_mpris::DRAWS_WEBP), path };
        {
            let mut shown = shared.shown.lock();
            if shown.wanted.as_deref() != Some(id.as_str()) {
                continue;
            }
            shown.file = Some(file);
            // Asked for again while it was read: it is in.
            if shown.next.as_deref() == Some(id.as_str()) {
                shown.next = None;
            }
        }
        told();
    }
}

/// Reads the cover at `url` on this thread, fetching it into the cover cache if it is not there: its
/// bytes, and its file in the cache where the cache keeps it.
#[cfg(feature = "desktop")]
fn read_cover(covers: &nori_covers::loader::Loader, url: &str) -> Option<(Vec<u8>, Option<std::path::PathBuf>)> {
    let mut file = Vec::new();
    covers.read(url, &mut file).ok()?;
    let key = covers.key(url);
    let path = covers.disk().filter(|d| d.contains(key)).map(|d| d.path(key));
    Some((file, path))
}

/// The cover `file` as the system's controls draw it: none where they take its path (`draws_art`), and
/// where they draw no WebP (`draws_webp`), a WebP one as a PNG of at most [`NOW_COVER_PX`] a side.
#[cfg(feature = "desktop")]
fn art(file: Vec<u8>, draws_art: bool, draws_webp: bool) -> Option<Arc<[u8]>> {
    if !draws_art {
        return None;
    }
    if draws_webp || nori_covers::format(&file) != Some(nori_covers::Format::WebP) {
        return Some(file.into());
    }
    let header = nori_covers::header(&file).ok()?;
    let scale = (NOW_COVER_PX as f64 / header.width.max(header.height) as f64).min(1.0);
    let side = |pixels: usize| ((pixels as f64 * scale).round() as usize).max(1);
    let (width, height) = (side(header.width), side(header.height));
    let rgba = nori_covers::Decoder::new().decode(&file, width, height, nori_covers::Alpha::Straight).ok()?;
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header().ok()?.write_image_data(&rgba).ok()?;
    Some(png.into())
}

/// Now Playing's cover size, in pixels.
#[cfg(feature = "desktop")]
const NOW_COVER_PX: u32 = 600;

/// mDNS for nearby doors, over mdns-sd's own thread; running while something is announced or
/// looked for.
#[cfg(feature = "desktop")]
pub(crate) struct Mdns {
    state: Mutex<MdnsState>,
    remote: std::sync::OnceLock<Weak<Remote>>,
}

#[cfg(feature = "desktop")]
#[derive(Default)]
struct MdnsState {
    daemon: Option<mdns_sd::ServiceDaemon>,
    announced: Option<String>,
    browsing: bool,
}

#[cfg(feature = "desktop")]
impl MdnsState {
    fn daemon(&mut self) -> Option<&mdns_sd::ServiceDaemon> {
        if self.daemon.is_none() {
            self.daemon = mdns_daemon();
            // A door listens on IPv4: over IPv6 the daemon would announce it at every interface's link-local
            // address, on each link, where it does not answer.
            if let Some(d) = &self.daemon {
                let _ = d.disable_interface(mdns_sd::IfKind::IPv6);
            }
        }
        self.daemon.as_ref()
    }

    /// Stops the daemon when nothing is announced or looked for.
    fn settle(&mut self) {
        if self.announced.is_none() && !self.browsing {
            if let Some(d) = self.daemon.take() {
                let _ = d.shutdown();
            }
        }
    }
}

#[cfg(feature = "desktop")]
const SERVICE_TYPE: &str = "_nori._tcp.local.";

/// How often an mDNS daemon looks for new network interfaces and addresses: a joined network is
/// announced on within a minute, and the client does not wake every 5 s for it (the library's default).
#[cfg(feature = "desktop")]
const INTERFACES_CHECKED_S: u32 = 60;

/// An mDNS daemon that looks at the network interfaces every [`INTERFACES_CHECKED_S`].
#[cfg(feature = "desktop")]
pub(crate) fn mdns_daemon() -> Option<mdns_sd::ServiceDaemon> {
    let daemon = mdns_sd::ServiceDaemon::new().ok()?;
    let _ = daemon.set_ip_check_interval(INTERFACES_CHECKED_S);
    Some(daemon)
}

#[cfg(feature = "desktop")]
impl Mdns {
    pub(crate) fn new() -> Arc<Mdns> {
        Arc::new(Mdns { state: Mutex::default(), remote: Default::default() })
    }

    pub(crate) fn serve(&self, remote: &Arc<Remote>) {
        let _ = self.remote.set(Arc::downgrade(remote));
    }
}

#[cfg(feature = "desktop")]
impl Drop for Mdns {
    fn drop(&mut self) {
        if let Some(d) = self.state.get_mut().daemon.take() {
            let _ = d.shutdown();
        }
    }
}

#[cfg(feature = "desktop")]
impl Discovery for Mdns {
    fn announce(&self, door: Option<Announcement>) {
        let mut s = self.state.lock();
        if let (Some(old), Some(d)) = (s.announced.take(), &s.daemon) {
            let _ = d.unregister(&old);
        }
        if let Some(door) = door {
            let host = format!("{}.local.", door.name);
            let txt: std::collections::HashMap<String, String> = door.txt.into_iter().map(|p| (p.key, p.value)).collect();
            if let Ok(info) = mdns_sd::ServiceInfo::new(SERVICE_TYPE, &door.name, &host, "", door.port, txt) {
                let info = info.enable_addr_auto();
                let name = info.get_fullname().to_string();
                if s.daemon().is_some_and(|d| d.register(info).is_ok()) {
                    s.announced = Some(name);
                }
            }
        }
        s.settle();
    }

    fn browse(&self, on: bool) {
        let mut s = self.state.lock();
        if !on {
            s.browsing = false;
            if let Some(d) = &s.daemon {
                let _ = d.stop_browse(SERVICE_TYPE);
            }
            return s.settle();
        }
        let (Some(events), Some(remote)) = (s.daemon().and_then(|d| d.browse(SERVICE_TYPE).ok()), self.remote.get().cloned()) else { return s.settle() };
        s.browsing = true;
        crate::spawn("nori-mdns", move || {
            while let Ok(e) = events.recv() {
                let Some(r) = remote.upgrade() else { return };
                match e {
                    mdns_sd::ServiceEvent::ServiceResolved(s) => {
                        let hosts = s.addresses.iter().map(|a| a.to_ip_addr().to_string()).collect();
                        let txt = s.txt_properties.iter().map(|p| nori_core::Param { key: p.key().to_string(), value: p.val_str().to_string() }).collect();
                        r.lan_found(s.fullname.clone(), hosts, s.port, txt);
                    }
                    mdns_sd::ServiceEvent::ServiceRemoved(_, name) => r.lan_lost(name),
                    mdns_sd::ServiceEvent::SearchStopped(_) => return,
                    _ => {}
                }
            }
        });
    }
}

/// A resolved service's address: its first IPv4 one, else its first.
#[cfg(feature = "desktop")]
pub(crate) fn address_of(s: &mdns_sd::ResolvedService) -> Option<std::net::IpAddr> {
    s.addresses.iter().map(|a| a.to_ip_addr()).find(|a| a.is_ipv4()).or_else(|| s.addresses.iter().next().map(|a| a.to_ip_addr()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nori_engine::State;

    /// A server whose every answer is one small PNG.
    #[cfg(feature = "desktop")]
    struct Png;

    #[cfg(feature = "desktop")]
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot much more";

    #[cfg(feature = "desktop")]
    #[async_trait::async_trait]
    impl nori_core::transport::Transport for Png {
        async fn get(&self, _: String, _: u32) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
            Ok(nori_core::transport::TransportResponse { status: 200, body: PNG.to_vec(), headers: Vec::new() })
        }
        async fn send(&self, e: nori_core::transport::Exchange) -> Result<nori_core::transport::TransportResponse, nori_core::transport::TransportError> {
            self.get(e.url, e.timeout_ms).await
        }
        fn address_changed(&self) {}
        fn network(&self) -> nori_core::transport::Network {
            nori_core::transport::Network::Unmetered
        }
    }

    /// mDNS on Linux wakes only for packets that name what this device announces or looks for, at any place
    /// in them and in any case; one too long to look through whole passes.
    #[cfg(all(feature = "desktop", target_os = "linux"))]
    #[test]
    fn mdns_sleeps_through_other_devices_packets() {
        /// A packet: a DNS header, `pad` bytes, then `name` as it is sent.
        fn packet(pad: usize, name: &str) -> Vec<u8> {
            let labels = name.split('.').flat_map(|l| std::iter::once(l.len() as u8).chain(l.bytes()));
            [0; 12].into_iter().chain(std::iter::repeat_n(0xAA, pad)).chain(labels).chain([0, 0, 12, 0, 1]).collect()
        }
        let to = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        to.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        let from = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        from.connect(to.local_addr().unwrap()).unwrap();
        let passing = |packets: &[Vec<u8>]| {
            for p in packets.iter().chain([&packet(0, "_nori._tcp.local")]) {
                from.send(p).unwrap();
            }
            let mut got = Vec::new();
            let mut buf = [0; 4096];
            loop {
                let n = to.recv(&mut buf).unwrap();
                if buf[..n] == packet(0, "_nori._tcp.local") {
                    return got;
                }
                got.push(buf[..n].to_vec());
            }
        };
        let others = [packet(0, "_googlecast._tcp.local"), packet(300, "_airplay._tcp.local"), packet(0, "nora._http._tcp.local"), vec![0; 3], Vec::new()];
        // At every place the filter's steps can meet a name.
        let anywhere = (1..12).flat_map(|pad| [packet(pad, "_nori._tcp.local"), packet(pad, "Den-PC.local")]);
        let ours: Vec<_> = [packet(0, "den._NORI._tcp.local"), packet(517, "_nori._tcp.local"), packet(3000, "_airplay._tcp.local")].into_iter().chain(anywhere).collect();
        let all: Vec<Vec<u8>> = others.iter().chain(&ours).cloned().collect();
        mdns_sd::only_mentioning(&to, &["_nori._tcp.local.", "den-pc.local."]).unwrap();
        assert_eq!(passing(&all), ours);
        // A name too short to tell by: every packet passes.
        mdns_sd::only_mentioning(&to, &["_nori._tcp.local.", "tv.local."]).unwrap();
        assert_eq!(passing(&all), all);
    }

    /// The media controls get the cover's file in the cache, named without the signed address's
    /// credentials; a provider's cover, which the cache does not keep, gets none.
    #[cfg(feature = "desktop")]
    #[test]
    fn a_cover_read_points_at_its_cached_file() {
        let dir = nori_testdir::TempDir::new("host-now-cover");
        let covers = nori_covers::loader::Loader::new(nori_covers::loader::Config::new(dir.path()), nori_core::covers::CoverNet::over(Arc::new(Png)));
        let url = "http://music.example/rest/getCoverArt?u=ann&t=token123&s=salt456&id=al-1&size=600";
        let (file, path) = read_cover(&covers, url).unwrap();
        let path = path.unwrap();
        assert_eq!((file.as_slice(), std::fs::read(&path).unwrap().as_slice()), (PNG, PNG));
        let name = path.strip_prefix(dir.path()).unwrap().to_string_lossy();
        assert!(!name.contains("token123") && !name.contains("salt456") && !name.contains("ann"), "{name}");

        let provider = "http://music.example/rest/getCoverArt?u=ann&t=token123&s=salt456&id=ext-deezer-song-1&size=600";
        assert!(read_cover(&covers, provider).unwrap().1.is_none());
    }

    /// A cover reader each read of which says which cover it reads and waits to be let go; and the
    /// controls' word that a cover is in.
    #[cfg(feature = "desktop")]
    struct HeldReads {
        cover: NowCover,
        reading: std::sync::mpsc::Receiver<String>,
        go: std::sync::mpsc::SyncSender<()>,
        told: std::sync::mpsc::Receiver<()>,
    }

    #[cfg(feature = "desktop")]
    impl HeldReads {
        fn new() -> HeldReads {
            let (reads, reading) = std::sync::mpsc::channel();
            let (go, gone) = std::sync::mpsc::sync_channel(0);
            let (tell, told) = std::sync::mpsc::channel();
            let (reads, gone, tell) = (Mutex::new(reads), Mutex::new(gone), Mutex::new(tell));
            let read = Arc::new(move |id: &str| {
                reads.lock().send(id.to_string()).unwrap();
                gone.lock().recv().ok()?;
                Some((id.as_bytes().to_vec(), Some(std::path::PathBuf::from(id))))
            });
            let cover = NowCover::new(Some(read), Arc::new(move || tell.lock().send(()).unwrap()));
            HeldReads { cover, reading, go, told }
        }

        /// The cover read now.
        fn read(&self) -> String {
            self.reading.recv_timeout(nori_testdir::STUCK).expect("a cover is read")
        }

        fn shown(&self, id: &str) -> Option<std::path::PathBuf> {
            self.cover.of(Some(id)).and_then(|f| f.path)
        }
    }

    /// Covers asked for while another is read wait, the latest only; the one read meanwhile, no longer
    /// wanted, is dropped, and the wanted one is shown.
    #[cfg(feature = "desktop")]
    #[test]
    fn covers_are_read_one_at_a_time_the_latest_only() {
        let held = HeldReads::new();
        assert!(held.cover.of(Some("A")).is_none());
        assert_eq!(held.read(), "A");
        assert!(held.cover.of(Some("B")).is_none());
        assert!(held.cover.of(Some("C")).is_none());
        held.go.send(()).unwrap();
        assert_eq!(held.read(), "C", "B, skipped past while A was read, is never read");
        assert!(held.told.try_recv().is_err(), "A, no longer wanted, is dropped");
        held.go.send(()).unwrap();
        held.told.recv_timeout(nori_testdir::STUCK).expect("C is in");
        assert_eq!(held.shown("C"), Some("C".into()));
        assert!(held.reading.try_recv().is_err() && held.told.try_recv().is_err());
    }

    /// A cover read while the song moves on to one without a cover, or playback stops, is dropped.
    #[cfg(feature = "desktop")]
    #[test]
    fn a_cover_no_longer_wanted_is_dropped() {
        let held = HeldReads::new();
        held.cover.of(Some("A"));
        assert_eq!(held.read(), "A");
        held.cover.of(None);
        held.go.send(()).unwrap();
        held.cover.of(Some("D"));
        assert_eq!(held.read(), "D");
        held.go.send(()).unwrap();
        held.told.recv_timeout(nori_testdir::STUCK).expect("D is in");
        assert!(held.told.try_recv().is_err(), "one cover came in, D: A was dropped");
        assert_eq!(held.shown("D"), Some("D".into()));
    }

    #[cfg(feature = "desktop")]
    const WEBP: &[u8] = include_bytes!("../../covers/testdata/photo.webp");

    #[cfg(feature = "desktop")]
    fn rgba(file: &[u8], width: usize, height: usize) -> Vec<u8> {
        nori_covers::Decoder::new().decode(file, width, height, nori_covers::Alpha::Straight).unwrap()
    }

    /// Controls that take the file get no bytes; controls that draw no WebP get a WebP cover as a PNG of
    /// the same picture, at most the controls' size a side; any other cover, and every cover where they
    /// draw WebP, comes as it is.
    #[cfg(feature = "desktop")]
    #[test]
    fn the_controls_get_a_cover_they_draw() {
        let (webp, jpeg) = (WEBP.to_vec(), include_bytes!("../../covers/testdata/photo.jpg").to_vec());
        assert_eq!(art(webp.clone(), false, false), None);
        assert_eq!(art(webp.clone(), true, true).as_deref(), Some(webp.as_slice()));
        assert_eq!(art(jpeg.clone(), true, false).as_deref(), Some(jpeg.as_slice()));
        let png = art(webp.clone(), true, false).unwrap();
        assert_eq!(nori_covers::format(&png), Some(nori_covers::Format::Png));
        assert_eq!(rgba(&png, 40, 30), rgba(&webp, 40, 30));

        let (width, height) = (NOW_COVER_PX as usize * 2, NOW_COVER_PX as usize);
        let mut large = Vec::new();
        image_webp::WebPEncoder::new(&mut large).encode(&vec![128; width * height * 4], width as u32, height as u32, image_webp::ColorType::Rgba8).unwrap();
        let header = nori_covers::header(&art(large, true, false).unwrap()).unwrap();
        assert_eq!((header.format, header.width, header.height), (nori_covers::Format::Png, width / 2, height / 2));
    }

    /// This system's controls get the cover in a form they draw: SMTC a WebP one as a PNG its decoder
    /// reads, Now Playing the file, MPRIS no bytes (it takes the path).
    #[cfg(feature = "desktop")]
    #[test]
    fn the_system_gets_the_cover_it_draws() {
        let webp = WEBP.to_vec();
        let art = art(webp.clone(), nori_mpris::DRAWS_ART, nori_mpris::DRAWS_WEBP);
        #[cfg(target_os = "linux")]
        assert_eq!(art, None);
        #[cfg(target_os = "macos")]
        assert_eq!(art.as_deref(), Some(webp.as_slice()));
        #[cfg(target_os = "windows")]
        assert_eq!(windows_decoded(&art.expect("SMTC draws the cover's bytes")), (40, 30, rgba(&webp, 40, 30)));
    }

    /// `file` read by Windows' own decoder, as the shell reads SMTC's thumbnail: its size and RGBA.
    #[cfg(all(feature = "desktop", target_os = "windows"))]
    fn windows_decoded(file: &[u8]) -> (u32, u32, Vec<u8>) {
        use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode};
        use windows::Storage::Streams::IRandomAccessStream;
        use windows::Win32::System::WinRT::{CreateRandomAccessStreamOverStream, BSOS_DEFAULT};
        use windows::Win32::UI::Shell::SHCreateMemStream;

        // SAFETY: the stream copies `file`; both calls take and return owned COM references.
        let stream: IRandomAccessStream = unsafe { CreateRandomAccessStreamOverStream(&SHCreateMemStream(Some(file)).unwrap(), BSOS_DEFAULT).unwrap() };
        let decoder = BitmapDecoder::CreateAsync(&stream).unwrap().join().unwrap();
        let pixels = decoder
            .GetPixelDataTransformedAsync(BitmapPixelFormat::Rgba8, BitmapAlphaMode::Straight, &BitmapTransform::new().unwrap(), ExifOrientationMode::IgnoreExifOrientation, ColorManagementMode::DoNotColorManage)
            .unwrap()
            .join()
            .unwrap()
            .DetachPixelData()
            .unwrap();
        (decoder.PixelWidth().unwrap(), decoder.PixelHeight().unwrap(), pixels.to_vec())
    }

    #[test]
    fn other_devices_see_a_casts_volume_while_it_has_one() {
        let remotes = Remotes::new(Level::new(0.4, Some(Box::new(|_| {}))));
        let status = Status::default();
        assert_eq!(remotes.playing(&status).volume, Some(40));
        *remotes.cast_volume.lock() = Some(85);
        assert_eq!(remotes.playing(&status).volume, Some(85));
        *remotes.cast_volume.lock() = None;
        assert_eq!(remotes.playing(&status).volume, Some(40), "this device's own again");
    }

    #[test]
    fn other_devices_see_and_set_the_volume() {
        let card = Arc::new(Mutex::new(0.0f32));
        let to_card = card.clone();
        let remotes = Remotes::new(Level::new(0.4, Some(Box::new(move |v| *to_card.lock() = v))));
        let status = Status { state: State::Playing, ..Default::default() };
        assert_eq!(remotes.playing(&status).volume, Some(40));
        remotes.level.set(0.25);
        assert_eq!((*card.lock(), remotes.playing(&status).volume), (0.25, Some(25)));
        // Waiting for audio as the status says it: the place is held, whenever the event is followed. Two
        // seconds ago.
        let at = nori_time::Moment::now() - nori_time::Duration::from_secs(2);
        let waiting = Status { state: State::Playing, buffering: true, position_ms: 5_000, at, ..Default::default() };
        let p = remotes.playing(&waiting);
        assert_eq!((p.buffering, p.position_ms), (true, 5_000));

        // A volume this client cannot set is followed, not offered.
        let system = Remotes::new(Level::new(0.4, None));
        assert_eq!(system.playing(&status).volume, None);
    }

    struct Nothing;

    impl RemotePlayer for Nothing {
        fn stop_cast(&self) {}
        fn apply(&self, _: Op) {}
    }

    impl RemoteShown for Nothing {
    fn marks_changed(&self) {}

        fn changed(&self) {}
        fn jam_ended(&self, _: Option<String>) {}
        fn jam_called(&self, _: JamCall) {}
    }

    /// The desk mirrored playing the second of three songs (200 s each) 10 s in, at volume 40.
    pub(crate) fn desk() -> Elsewhere {
        let core = nori_core::Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let client = nori_core::client::Client::new(core, Arc::new(crate::session::Offline), Default::default());
        let me = nori_core::remote::RemoteMe { name: "Mac".into(), kind: nori_remote::wire::DeviceKind::Desktop };
        let remote = Remote::new(client, me, Arc::new(Nothing), Arc::new(Nothing), None, None);
        let row = |index: u32, id: &str| MirrorRow { index, sequence: Some(10 + u64::from(index)), song: Song { id: id.into(), duration: 200, ..Default::default() } };
        let mirror = Mirror {
            id: "desk".into(),
            name: "Desk".into(),
            kind: nori_remote::wire::DeviceKind::Desktop,
            rows: Vec::new(),
            duration: 200,
            fade_us: 0,
            rows_rev: 1,
            page: None,
            at: Some(1),
            len: 3,
            rev: 7,
            playing: true,
            buffering: false,

            mixing: false,
            mix_in_ms: None,
            mix_out: None,
            position_ms: 10_000,
            rate: 1.0,
            at_us: 0,
            shuffle: true,
            repeat: 0,
            modes: None,
            previous_queue: None,
            next: Some(2),
            previous: Some(0),
            volume: Some(40),
            refused: None,
        };
        Elsewhere { mirror, rows: vec![row(2, "a"), row(0, "b"), row(1, "c")].into(), remote }
    }

    #[test]
    fn a_device_elsewhere_runs_on_within_its_song() {
        let mut e = desk();
        assert_eq!(e.song().map(|s| s.id.as_str()), Some("b"));
        assert_eq!((e.mirror.position_at(2_500_000), e.mirror.position_at(500_000_000)), (12_500, 200_000), "held at the song's end");
        e.mirror.playing = false;
        assert_eq!(e.mirror.position_at(2_500_000), 10_000, "paused");
        let v = e.view();
        let ids: Vec<&str> = v.songs.iter().map(|s| s.id.as_str()).collect();
        assert_eq!((ids, v.order.clone(), v.index), (vec!["a", "b", "c"], vec![0, 1, 2], 1), "in play order");
        assert_eq!(e.op(Press::Jump { index: 0 }), Some(Op::Jump { index: 2, rev: 7 }), "by the device's list index");
        assert_eq!(e.op(Press::Move { from: 0, to: 2 }), Some(Op::Move { from: 2, to: 1, rev: 7 }));
        assert_eq!(e.op(Press::Remove { index: 3 }), None, "a row not known here");
        let mut known = e.clone();
        known.rows = known.rows[1..].to_vec().into();
        assert_eq!(known.view().songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b", "c"], "as far as the rows are known");
        e.mirror.at = None;
        assert_eq!(e.view().index, -1);
        assert_eq!(e.volume(), Some(0.4));
        e.rows = {
            let mut rows = e.rows.to_vec();
            rows[2].song.starred = true;
            rows.into()
        };
        let own = |id: &str| e.starred(&ItemKey::own(id));
        assert_eq!((own("c"), own("a"), own("x")), (Some(true), Some(false), None), "hearts of its queue only");
        assert_eq!(e.starred(&ItemKey { source: Some("acct2".into()), id: "c".into() }), None, "another source's song of the same id");
        let hearts = e.hearts();
        assert_eq!((hearts.len(), hearts[&(None, "c")], hearts[&(None, "a")]), (3, true, false), "the same for a whole list");
        e.rows = {
            let mut rows = e.rows.to_vec();
            rows.push(MirrorRow { index: 3, sequence: Some(13), song: Song { id: "c".into(), ..Default::default() } });
            rows.into()
        };
        assert_eq!((e.starred(&ItemKey::own("c")), e.hearts()[&(None, "c")]), (Some(true), true), "queued twice, its first row says");
    }

    #[test]
    fn a_huge_list_index_from_a_host_sizes_nothing() {
        let mut e = desk();
        let mut rows = e.rows.to_vec();
        rows[0].index = u32::MAX - 1;
        e.rows = rows.into();
        assert_eq!(e.view().songs.len(), e.rows.len());
    }

    #[test]
    fn a_replace_keeps_the_devices_repeat() {
        let mut device = desk();
        for mode in [nori_core::rules::REPEAT_OFF, nori_core::rules::REPEAT_ALL, nori_core::rules::REPEAT_ONE] {
            device.mirror.repeat = mode;
            let songs = vec![Song { id: "x".into(), ..Default::default() }];
            let op = device.replace(songs, 0, false, None, false);
            assert!(matches!(op, Op::Replace { play: true, position_ms: 0, shuffle: false, repeat, .. } if repeat == mode), "{op:?}");
        }
    }

    #[test]
    fn a_mirrored_pause_runs_only_until_the_fade_ends() {
        let mut m = desk().mirror;
        m.playing = false;
        m.rate = 1.25;
        m.position_ms = 9_000;
        m.at_us = 2_000_000;
        m.fade_us = 180_000;
        assert_eq!(m.position_at(1_999_000), 9_000);
        assert_eq!(m.position_at(2_060_000), 9_075);
        assert_eq!(m.fading_us(2_060_000), 120_000);
        assert_eq!(m.position_at(2_400_000), 9_225);
        assert_eq!(m.fading_us(2_400_000), 0);
    }

    #[test]
    fn the_engine_lets_go_once_each_time_another_device_starts_playing() {
        let remotes = Remotes::new(Level::new(1.0, None));
        let seen: Vec<bool> = [false, true, true, false, true].into_iter().map(|on| remotes.mirroring(on)).collect();
        assert_eq!(seen, [false, true, false, false, true]);
    }
}
