// Ported from nori-dlna (https://github.com/Askamov/nori-dlna). Copyright (C) 2026 Askamov.
// Licensed under the MIT License; see LICENSE-nori-dlna beside this file.

//! Finds UPnP/DLNA renderers (network receivers, speakers, TVs) over SSDP and offers them in nori's
//! devices list. Picking one casts to it in one of two ways:
//!
//! - nori's sound (a sink): nori serves its final audio at a LAN URL, and the renderer is told to play
//!   that URL. nori moves the audio; this caster only controls the renderer.
//! - the original files (a target), with `castOriginal` on: the renderer fetches each song from the
//!   server itself, and nori's queue follows it. A profile whose songs have no URL casts nori's sound.

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use nori_model::Song;
use nori_net::transport::HttpMethod;

use super::upnp::{self, About, Renderer};
use super::{Caster, Cx, Job, ORIGINAL, VOLUME_STEP};
use crate::lan::CastKind;
use crate::runtime::points::hooks::Event;
use crate::sink::Encoding;
use crate::{Control, Repeat};

/// How long renderers have to answer a search; they are asked to within a second.
const SEARCH: Duration = Duration::from_millis(1500);
/// How long a renderer has to answer a request.
const ANSWER_MS: u32 = 3000;
/// The timer that looks whether the renderer still plays the cast.
const WATCH: u32 = 1;
const WATCH_MS: u32 = 5000;
/// Casting files, the renderer is looked at less often: the song's end has its own timer.
const FILES_WATCH_MS: u32 = 15_000;
/// The timer at the end of the song the renderer plays.
const END: u32 = 2;
/// What the end timer waits past the song's end, and how soon after a song starts it looks whether it
/// plays, ms.
const PAST_END_MS: u64 = 500;
const LOAD_CHECK_MS: u32 = 3000;
/// How close to its end a song that stopped counts as ended, ms.
const NEAR_END_MS: u64 = 3000;
/// Consecutive checks that find the renderer unreachable or unexpectedly stopped.
const LOST_AFTER: u8 = 2;
/// How long after nori set the renderer's volume a look at it isn't believed: some renderers answer with
/// the volume they had for a moment.
const VOLUME_SETTLE: Duration = Duration::from_secs(4);
/// What a renderer holds before it plays, ms: the seek bar and lyrics move by it.
const LATENCY_MS: u32 = 2000;
/// What the audio is served as: WAV, which every renderer takes. nori's FLAC is no smaller (its frames
/// are verbatim), and some decoders refuse it (Yamaha's network module).
const MIME: &str = "audio/wav";
/// The cover's size the renderer is given, px.
const COVER_PX: u32 = 600;

/// Calls `action` of `service` at its control URL; the answer's body.
fn call(cx: &Cx, control: &str, service: &str, action: &str, args: &[(&str, &str)]) -> Result<String, String> {
    let soap = upnp::soap_action(service, action);
    let headers = [("Content-Type", "text/xml; charset=\"utf-8\""), ("SOAPACTION", soap.as_str())];
    let body = upnp::envelope(service, action, args).into_bytes();
    let (status, body) = cx.fetch(HttpMethod::Post, control, &headers, Some(body), ANSWER_MS).map_err(|e| format!("{action}: {e}"))?;
    let body = String::from_utf8_lossy(&body).into_owned();
    if status == 200 {
        Ok(body)
    } else {
        Err(format!("{action}: HTTP {status}, UPnP error {}", upnp::text(&body, "errorCode").unwrap_or("unknown")))
    }
}

/// The renderer described at `location`.
fn described(cx: &Cx, location: &str) -> Option<Renderer> {
    let (_, body) = cx.fetch(HttpMethod::Get, location, &[], None, ANSWER_MS).map_err(|e| cx.info(&format!("{location}: {e}"))).ok()?;
    upnp::renderer(&String::from_utf8_lossy(&body), location)
}

/// What a renderer is told of `song` at `url`: its DIDL item, and the song's length in ms.
fn item(cx: &Cx, song: &Song, url: &str) -> (String, u64) {
    let cover = cx.cover_url(&song.id, COVER_PX);
    let about = About { title: &song.title, artist: &song.artist, album: &song.album, cover: cover.as_deref(), length_ms: song.duration as u64 * 1000 };
    let mime = if song.content_type.is_empty() { "*" } else { &song.content_type };
    (upnp::didl(url, mime, &about), about.length_ms)
}

/// The song the renderer was told to play after the one it plays.
struct Next {
    /// Its index in nori's queue, and its id there.
    index: u32,
    id: String,
    url: String,
    length_ms: u64,
}

/// The song the renderer plays, casting files.
struct Track {
    /// Its index in nori's queue.
    index: u32,
    /// 0 when unknown.
    length_ms: u64,
    /// Whether the renderer was told to play.
    playing: bool,
    /// Where the renderer was last heard to be, and when.
    heard_ms: u64,
    heard_at: Instant,
    /// The renderer was heard playing it: stopping now means it ended, not that it couldn't fetch it.
    began: bool,
    /// Its end was told to nori, which has not moved on yet.
    ended: bool,
    next: Option<Next>,
}

impl Track {
    /// Where the renderer is now, as last heard.
    fn at(&self) -> u64 {
        self.heard_ms + if self.playing { self.heard_at.elapsed().as_millis() as u64 } else { 0 }
    }

    fn heard(&mut self, ms: u64) {
        (self.heard_ms, self.heard_at) = (ms, Instant::now());
    }

    /// Sets the end timer to the song's end, or stops it while there is none to wait for. With a next
    /// song told, it first wakes just before the end: nori's next song may have changed (repeat one,
    /// shuffle).
    fn time_end(&self, cx: &mut Cx) {
        match self.length_ms.checked_sub(self.at()).filter(|_| self.playing && !self.ended && self.length_ms > 0) {
            Some(left) => {
                let ms = if self.next.is_some() && left > NEAR_END_MS { left - NEAR_END_MS } else { left + PAST_END_MS };
                cx.start_timer(END, ms.min(u32::MAX as u64) as u32, false)
            }
            None => cx.stop_timer(END),
        }
    }
}

/// What the renderer is sent.
enum Feed {
    /// nori's final audio, served at this URL.
    Sound(String),
    /// The songs' own files; the song it has, once one is loaded.
    Files(Option<Track>),
}

#[derive(Debug, PartialEq)]
enum Check {
    Wait,
    Follow,
    Next,
    QueueEnd,
    Disconnect,
}

/// A cast that runs.
struct Casting {
    to: Renderer,
    feed: Feed,
    lost: u8,
    /// The renderer's volume, of 100, once known; nori's own count after it sets it.
    volume: Option<u8>,
    /// When nori last set the renderer's volume.
    volume_set: Option<Instant>,
    /// The renderer takes the next song ahead (SetNextAVTransportURI); off once it refuses.
    gapless: bool,
    /// The renderer went on to queue song `index` by itself; nori was told and hasn't followed yet.
    moved: Option<u32>,
}

impl Casting {
    fn new(to: Renderer, feed: Feed) -> Self {
        let gapless = matches!(feed, Feed::Files(_));
        Self { to, feed, lost: 0, volume: None, volume_set: None, gapless, moved: None }
    }

    fn transport(&self, cx: &Cx, action: &str, args: &[(&str, &str)]) -> Result<String, String> {
        call(cx, &self.to.transport, "AVTransport", action, &[&[("InstanceID", "0")], args].concat())
    }

    fn play(&self, cx: &Cx) -> Result<(), String> {
        self.transport(cx, "Play", &[("Speed", "1")]).map(|_| ())
    }

    fn seek(&self, cx: &Cx, ms: u64) -> Result<(), String> {
        self.transport(cx, "Seek", &[("Unit", "REL_TIME"), ("Target", &upnp::clock(ms))]).map(|_| ())
    }

    /// Has the renderer fetch nori's sound from now on.
    fn open(&self, cx: &Cx, url: &str) -> Result<(), String> {
        let about = About { title: "nori", ..About::default() };
        self.transport(cx, "SetAVTransportURI", &[("CurrentURI", url), ("CurrentURIMetaData", &upnp::didl(url, MIME, &about))])?;
        self.play(cx)
    }

    /// Has the renderer fetch queue song `index`, `song`, from `url`, from `from_ms`, and play it if
    /// `play`.
    fn load(&mut self, cx: &mut Cx, index: u32, song: &Song, url: &str, play: bool, from_ms: u64) -> Result<(), String> {
        let (item, length_ms) = item(cx, song, url);
        self.transport(cx, "SetAVTransportURI", &[("CurrentURI", url), ("CurrentURIMetaData", &item)])?;
        if play {
            self.play(cx)?;
            // A renderer seeks only once it has the stream; one that can't starts at the beginning.
            if from_ms >= 1000 {
                if let Err(e) = self.seek(cx, from_ms) {
                    cx.info(&e);
                }
            }
        }
        let track = Track { index, length_ms, playing: play, heard_ms: from_ms, heard_at: Instant::now(), began: false, ended: false, next: None };
        self.feed = Feed::Files(Some(track));
        (self.lost, self.moved) = (0, None);
        if play {
            cx.start_timer(END, LOAD_CHECK_MS, false);
        }
        Ok(())
    }

    /// PLAYING, PAUSED_PLAYBACK, TRANSITIONING, STOPPED or NO_MEDIA_PRESENT.
    fn state(&self, cx: &Cx) -> Result<String, String> {
        let answer = self.transport(cx, "GetTransportInfo", &[])?;
        upnp::text(&answer, "CurrentTransportState").filter(|s| !s.is_empty()).map(str::to_string).ok_or_else(|| "GetTransportInfo: no state".to_string())
    }

    /// Only a reply from the renderer can confirm that a file finished.
    fn check(&mut self, playing: bool, state: Option<&str>) -> Check {
        let check = match (state, &self.feed) {
            (Some(_), _) if !playing => Check::Wait,
            (Some("PLAYING" | "TRANSITIONING" | "PAUSED_PLAYBACK"), _) => Check::Follow,
            (Some("STOPPED" | "NO_MEDIA_PRESENT"), Feed::Files(Some(track))) if track.ended => Check::QueueEnd,
            (Some("STOPPED" | "NO_MEDIA_PRESENT"), Feed::Files(Some(track))) if track.began && track.at() + NEAR_END_MS >= track.length_ms => Check::Next,
            _ => {
                self.lost += 1;
                return if self.lost >= LOST_AFTER { Check::Disconnect } else { Check::Wait };
            }
        };
        self.lost = 0;
        check
    }

    /// Where the renderer is in the song it plays, and that song's URL, where it says them.
    fn position(&self, cx: &Cx) -> (Option<u64>, Option<String>) {
        let Ok(answer) = self.transport(cx, "GetPositionInfo", &[]) else { return (None, None) };
        let uri = upnp::text(&answer, "TrackURI").filter(|u| !u.is_empty()).map(upnp::unescape);
        (upnp::text(&answer, "RelTime").and_then(upnp::ms), uri)
    }

    /// Tells the renderer the song nori plays after this one, so it goes on without a gap. Shuffled,
    /// the order is nori's own, and repeating one song, the renderer couldn't be heard moving on: then
    /// it is told of none, and waits for nori.
    fn queue_next(&mut self, cx: &Cx) {
        let Feed::Files(Some(track)) = &self.feed else { return };
        if !self.gapless || !track.playing {
            return;
        }
        let now = cx.now();
        let index = match track.index + 1 {
            _ if now.shuffle || now.repeat == Repeat::One => None,
            next if next < cx.queue_length() => Some(next),
            _ if now.repeat == Repeat::All => Some(0),
            _ => None,
        };
        let Some(index) = index else {
            if track.next.is_some() {
                if let Err(e) = self.transport(cx, "SetNextAVTransportURI", &[("NextURI", ""), ("NextURIMetaData", "")]) {
                    cx.info(&format!("{}: {e}", self.to.name));
                }
                if let Feed::Files(Some(track)) = &mut self.feed {
                    track.next = None;
                }
            }
            return;
        };
        let Some(song) = cx.queued(index) else { return };
        if track.next.as_ref().is_some_and(|n| n.index == index && n.id == song.id) {
            return;
        }
        let Ok(url) = cx.stream_url(&song.id) else { return };
        let (item, length_ms) = item(cx, &song, &url);
        match self.transport(cx, "SetNextAVTransportURI", &[("NextURI", &url), ("NextURIMetaData", &item)]) {
            Ok(_) => {
                if let Feed::Files(Some(track)) = &mut self.feed {
                    track.next = Some(Next { index, id: song.id, url, length_ms });
                }
            }
            Err(e) => {
                cx.info(&format!("{}: {e}", self.to.name));
                // A renderer that answered doesn't take it; one that didn't may next time.
                self.gapless = !e.contains("UPnP error");
            }
        }
    }

    fn get_volume(&self, cx: &Cx) -> Option<i32> {
        let answer = call(cx, self.to.rendering.as_ref()?, "RenderingControl", "GetVolume", &[("InstanceID", "0"), ("Channel", "Master")]).ok()?;
        upnp::text(&answer, "CurrentVolume")?.parse().ok()
    }

    /// Reports volume changes from the renderer and returns whether it answered.
    fn look_at_volume(&mut self, cx: &Cx) -> bool {
        if self.volume.is_none() || self.volume_set.is_some_and(|at| at.elapsed() < VOLUME_SETTLE) {
            return false;
        }
        let Some(now) = self.get_volume(cx).map(|v| v.clamp(0, 100) as u8) else { return false };
        if self.volume.replace(now) != Some(now) && self.moved.is_none() {
            self.report(cx);
        }
        true
    }

    /// Tells nori what the renderer does: casting files, nori's place in the song follows it.
    fn report(&self, cx: &Cx) {
        match &self.feed {
            Feed::Files(Some(track)) => cx.report(track.playing, track.at(), self.volume),
            _ => cx.report(cx.now().playing, 0, self.volume),
        }
    }
}

#[derive(Default)]
pub(crate) struct Dlna {
    /// The renderers the last search found.
    found: Vec<Renderer>,
    casting: Option<Casting>,
}

impl Dlna {
    fn offer(&self, cx: &Cx) {
        cx.offer(self.found.iter().map(|r| (r.id.clone(), r.name.clone())).collect());
    }

    /// Asks the network for renderers and offers each as it answers. Those the last search found stay
    /// offered until this one ends without them.
    fn search(&mut self, cx: &Cx) {
        self.offer(cx);
        let question = upnp::search();
        let to = cx.search_to().unwrap_or_else(|| SocketAddr::from(([239, 255, 255, 250], upnp::PORT)));
        // Asked twice: a datagram may be lost.
        let asked = UdpSocket::bind(("0.0.0.0", 0)).and_then(|udp| {
            udp.send_to(question.as_bytes(), to)?;
            udp.send_to(question.as_bytes(), to)?;
            Ok(udp)
        });
        let udp = match asked {
            Ok(udp) => udp,
            Err(e) => return cx.info(&format!("search: {e}")),
        };
        let (began, mut seen, mut answered) = (Instant::now(), Vec::new(), Vec::new());
        let mut buffer = [0u8; 2048];
        while let Some(left) = SEARCH.checked_sub(began.elapsed()).filter(|l| !l.is_zero()) {
            if udp.set_read_timeout(Some(left)).is_err() {
                break;
            }
            let Ok((n, from)) = udp.recv_from(&mut buffer) else { break };
            // Only a device on this network describes a renderer nori may talk to.
            if !crate::lan::private(from.ip()) {
                continue;
            }
            let answer = String::from_utf8_lossy(&buffer[..n]);
            let Some(location) = upnp::location(&answer).filter(|l| !seen.iter().any(|s| s == l)) else { continue };
            seen.push(location.to_string());
            if let Some(renderer) = described(cx, location) {
                answered.push(renderer.id.clone());
                self.found.retain(|r| r.id != renderer.id);
                self.found.push(renderer);
                self.offer(cx);
            }
        }
        if self.found.len() != answered.len() {
            self.found.retain(|r| answered.contains(&r.id));
            self.offer(cx);
        }
    }

    /// Casts to `to`: its files when the setting asks for them and the song playing has a URL, else
    /// nori's sound.
    fn start(&mut self, cx: &mut Cx, to: Renderer) {
        self.stop(cx, true);
        let now = cx.now();
        if let (Some(song), Some(index)) = (now.song.as_ref().filter(|_| cx.original()), now.index) {
            match cx.stream_url(&song.id) {
                Ok(url) => return self.start_files(cx, to, index, song, &url, now.playing, now.position_ms),
                Err(e) => cx.info(&format!("{}: no file to send ({e}), nori's sound instead", song.id)),
            }
        }
        self.start_sound(cx, to);
    }

    fn start_sound(&mut self, cx: &mut Cx, to: Renderer) {
        let name = to.name.clone();
        let started = cx.serve(Encoding::Wav).map_err(|e| format!("serve: {e}")).and_then(|url| {
            let casting = Casting::new(to, Feed::Sound(url.clone()));
            casting.open(cx, &url).map(|_| casting)
        });
        match started {
            Ok(casting) => {
                cx.start_cast(CastKind::Sink, &name);
                cx.set_latency(LATENCY_MS);
                cx.start_timer(WATCH, WATCH_MS, true);
                self.casting = Some(casting);
                self.volume(cx, |v| v);
            }
            Err(e) => {
                cx.stop_sound();
                self.failed(cx, &name, &e);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_files(&mut self, cx: &mut Cx, to: Renderer, index: u32, song: &Song, url: &str, playing: bool, position_ms: u64) {
        let name = to.name.clone();
        let mut casting = Casting::new(to, Feed::Files(None));
        match casting.load(cx, index, song, url, playing, position_ms) {
            Ok(()) => {
                cx.start_cast(CastKind::Target, &name);
                cx.start_timer(WATCH, FILES_WATCH_MS, true);
                self.casting = Some(casting);
                self.volume(cx, |v| v);
            }
            Err(e) => {
                cx.stop_timer(END);
                self.failed(cx, &name, &e);
            }
        }
    }

    fn failed(&self, cx: &Cx, name: &str, e: &str) {
        cx.info(&format!("{name}: {e}"));
        cx.failed(name);
    }

    /// Ends the cast. `tell`: the renderer still plays it and is told to stop.
    fn stop(&mut self, cx: &mut Cx, tell: bool) {
        let Some(casting) = self.casting.take() else { return };
        cx.stop_timer(WATCH);
        cx.stop_timer(END);
        if tell {
            let _ = casting.transport(cx, "Stop", &[]);
        }
        if matches!(casting.feed, Feed::Sound(_)) {
            cx.stop_sound();
        }
        cx.end_cast();
    }

    /// Casting files, has the renderer play queue song `index` from `from_ms`, as nori plays or not. A
    /// song with no file to send turns the cast to nori's sound.
    fn load(&mut self, cx: &mut Cx, index: u32, from_ms: u64) {
        let Some(song) = cx.queued(index) else { return };
        let playing = cx.now().playing;
        let Some(casting) = &mut self.casting else { return };
        let loaded = match cx.stream_url(&song.id) {
            Ok(url) => casting.load(cx, index, &song, &url, playing, from_ms),
            Err(e) => {
                cx.info(&format!("{}: no file to send ({e}), nori's sound instead", song.id));
                let to = casting.to.clone();
                self.stop(cx, true);
                return self.start_sound(cx, to);
            }
        };
        match loaded {
            Ok(()) => casting.report(cx),
            Err(e) => cx.info(&format!("{}: {e}", casting.to.name)),
        }
    }

    /// nori moved to queue song `index`: where the renderer went by itself, or it is sent there.
    fn jumped(&mut self, cx: &mut Cx, index: u32) {
        if let Some(casting) = self.casting.as_mut().filter(|c| c.moved == Some(index)) {
            casting.moved = None;
            return casting.report(cx);
        }
        let now = cx.now();
        self.load(cx, index, if now.index == Some(index) { now.position_ms } else { 0 });
    }

    /// nori moved to `ms` in its song. After an end nori was told of, or the renderer going on by
    /// itself, it is the song nori stayed on (repeat one).
    fn sought(&mut self, cx: &mut Cx, ms: u64) {
        let Some(Casting { feed: Feed::Files(Some(track)), moved, .. }) = &self.casting else { return };
        if track.ended || moved.is_some() {
            if let Some(index) = cx.now().index {
                self.load(cx, index, ms);
            }
            return;
        }
        let Some(casting) = &mut self.casting else { return };
        if let Err(e) = casting.seek(cx, ms) {
            cx.info(&e);
        }
        if let Feed::Files(Some(track)) = &mut casting.feed {
            track.heard(ms);
            track.time_end(cx);
        }
        casting.report(cx);
    }

    /// nori paused or plays again: the renderer does what nori does now. What nori does is asked, not
    /// taken from the event: a cast that starts brings both events at once, as nori moves its output,
    /// and a renderer paused or stopped then drops the audio it had just begun to fetch.
    ///
    /// Casting nori's sound, a paused renderer reads no more, and nori closes a connection that takes
    /// nothing for two seconds. So a renderer that was paused fetches the audio anew: told only to play
    /// on, it would play what it held and stop at the end of a stream that is gone.
    fn follow(&mut self, cx: &mut Cx) {
        let Some(casting) = &mut self.casting else { return };
        let (now, state) = (cx.now(), casting.state(cx));
        if state.is_ok() {
            casting.lost = 0;
        }
        cx.info(&format!("{}: nori {}, the renderer {state:?}", casting.to.name, if now.playing { "plays" } else { "paused" }));
        let followed = match (&casting.feed, now.playing, state.as_deref()) {
            (_, true, Ok("PLAYING" | "TRANSITIONING")) => Ok(()),
            (Feed::Sound(url), true, _) => casting.open(cx, &url.clone()),
            (Feed::Files(_), true, Ok("PAUSED_PLAYBACK")) => casting.play(cx),
            (Feed::Files(_), true, _) => match now.index {
                Some(index) => return self.load(cx, index, now.position_ms),
                None => Ok(()),
            },
            // Paused, the renderer is silent at once; stopped, it would play out what it holds.
            (_, false, Ok("PLAYING")) => casting.transport(cx, "Pause", &[]).map(|_| ()),
            (_, false, _) => Ok(()),
        };
        if let Err(e) = followed {
            cx.info(&e);
        }
        if let Feed::Files(Some(track)) = &mut casting.feed {
            let at = track.at();
            track.heard(at);
            track.playing = now.playing;
            track.began |= matches!(state.as_deref(), Ok("PLAYING" | "PAUSED_PLAYBACK"));
            track.time_end(cx);
            casting.queue_next(cx);
        }
    }

    /// Ends the cast once the renderer stopped playing it: switched to another input, turned off, gone.
    /// It is not told to stop: what it plays now is no longer nori's.
    fn watch(&mut self, cx: &mut Cx) {
        let Some(casting) = &mut self.casting else { return };
        let nori_playing = cx.now().playing;
        // While paused, a volume reply already tells us the renderer is reachable.
        if !nori_playing && casting.look_at_volume(cx) {
            casting.lost = 0;
            return;
        }
        let state = casting.state(cx);
        if nori_playing && state.is_ok() {
            casting.look_at_volume(cx);
        }
        let check = casting.check(nori_playing, state.as_deref().ok());
        let playing = nori_playing && state.as_deref() == Ok("PLAYING");
        let (position, uri) = if playing && matches!(casting.feed, Feed::Files(Some(_))) { casting.position(cx) } else { (None, None) };
        match (check, &mut casting.feed) {
            (Check::Disconnect, _) => {
                cx.info(&format!("{}: no longer plays the cast ({state:?})", casting.to.name));
                if state.is_err() {
                    // The picker shows the cast target again as soon as the cast ends.
                    let (id, transport) = (casting.to.id.clone(), casting.to.transport.clone());
                    self.found.retain(|r| r.id != id || r.transport != transport);
                    self.offer(cx);
                }
                self.stop(cx, false);
            }
            (Check::Follow, Feed::Files(Some(track))) => {
                // The renderer went on to the next song by itself: it says so, or it plays the start of a
                // song after this one should have ended. nori follows it.
                let over = track.length_ms > 0 && track.at() >= track.length_ms && position.is_some_and(|ms| ms + NEAR_END_MS < track.length_ms);
                if let Some(next) = track.next.take_if(|n| uri.as_ref() == Some(&n.url) || over) {
                    *track = Track { index: next.index, length_ms: next.length_ms, playing: true, heard_ms: 0, heard_at: Instant::now(), began: true, ended: false, next: None };
                    casting.moved = Some(next.index);
                    cx.control(Control::Next);
                }
                track.began |= playing;
                if let Some(ms) = position {
                    track.heard(ms);
                }
                track.time_end(cx);
                if casting.moved.is_none() {
                    casting.report(cx);
                }
                casting.queue_next(cx);
            }
            // nori moved on from the song that ended, or would have: at the queue's end it didn't.
            (Check::QueueEnd, Feed::Files(Some(track))) => {
                (track.playing, track.ended) = (false, false);
                track.time_end(cx);
                casting.report(cx);
            }
            (Check::Next, Feed::Files(Some(track))) => {
                let at = track.length_ms;
                track.heard(at);
                track.ended = true;
                cx.control(Control::Next);
                // nori answers with the next song; without one, the queue ended.
                cx.start_timer(END, LOAD_CHECK_MS, false);
            }
            _ => {}
        }
    }

    /// Sets the renderer's volume to what `to` makes of the one it has, and tells nori where it is. The
    /// volume nori counts is the one it moves from, not a fresh look: a renderer that is slow to take a
    /// change would answer with the old one, and the keys would put it back.
    fn volume(&mut self, cx: &mut Cx, to: impl FnOnce(i32) -> i32) {
        let Some(casting) = &mut self.casting else { return };
        let Some(control) = casting.to.rendering.clone() else { return };
        let Some(now) = casting.volume.map(i32::from).or_else(|| casting.get_volume(cx)) else { return };
        let next = to(now).clamp(0, 100);
        if next != now {
            if let Err(e) = call(cx, &control, "RenderingControl", "SetVolume", &[("InstanceID", "0"), ("Channel", "Master"), ("DesiredVolume", &next.to_string())]) {
                return cx.info(&e);
            }
            casting.volume_set = Some(Instant::now());
        }
        casting.volume = Some(next as u8);
        casting.report(cx);
    }

    fn on_event(&mut self, cx: &mut Cx, event: Event) {
        match event {
            // Searches only when a picker could list what it finds.
            Event::OutputPicker(true) => self.search(cx),
            Event::PlaybackPaused | Event::PlaybackStarted => self.follow(cx),
            Event::QueueChanged => {
                if let Some(casting) = &mut self.casting {
                    casting.queue_next(cx);
                }
            }
            Event::Timer(WATCH | END) => self.watch(cx),
            // The cast that runs goes on in the way the setting now asks.
            Event::SettingChanged((key, _)) if key == ORIGINAL => {
                if let Some(to) = self.casting.as_ref().map(|c| c.to.clone()) {
                    self.start(cx, to);
                }
            }
            Event::MediaButton(button) => match button.split_once(':') {
                Some(("jump", index)) => index.parse().into_iter().for_each(|i| self.jumped(cx, i)),
                Some(("seek", ms)) => ms.parse().into_iter().for_each(|ms| self.sought(cx, ms)),
                Some(("volume", percent)) => percent.parse().into_iter().for_each(|p: i32| self.volume(cx, |_| p)),
                _ => match button.as_str() {
                    "cast-stop" => self.stop(cx, true),
                    "volume-up" => self.volume(cx, |v| v + VOLUME_STEP),
                    "volume-down" => self.volume(cx, |v| v - VOLUME_STEP),
                    _ => {}
                },
            },
            _ => {}
        }
    }
}

impl Caster for Dlna {
    fn on(&mut self, cx: &mut Cx, job: Job) {
        match job {
            Job::Event(event) => self.on_event(cx, event),
            Job::Action(id) => {
                if let Some(renderer) = id.strip_prefix("cast:").and_then(|id| self.found.iter().find(|r| r.id == id)).cloned() {
                    self.start(cx, renderer);
                }
            }
            Job::Heard(..) | Job::Closed(_) | Job::Quit => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn casting(feed: Feed) -> Casting {
        let to = Renderer { id: "1".into(), name: "speaker".into(), transport: "http://speaker/".into(), rendering: None };
        Casting::new(to, feed)
    }

    fn file_at_end() -> Feed {
        Feed::Files(Some(Track { index: 0, length_ms: 60_000, playing: true, heard_ms: 60_000, heard_at: Instant::now(), began: true, ended: false, next: None }))
    }

    #[test]
    fn only_consecutive_missed_replies_end_a_cast() {
        for (playing, reply, expected) in [(false, "STOPPED", Check::Wait), (true, "PLAYING", Check::Follow)] {
            for feed in [Feed::Sound("stream".into()), file_at_end()] {
                let mut cast = casting(feed);
                assert_eq!(cast.check(playing, None), Check::Wait);
                assert_eq!(cast.check(playing, Some(reply)), expected);
                assert_eq!(cast.check(playing, None), Check::Wait);
                assert_eq!(cast.check(playing, None), Check::Disconnect);
            }
        }
    }

    #[test]
    fn only_a_confirmed_stop_can_finish_a_file() {
        for (state, expected) in [("STOPPED", Check::Next), ("NO_MEDIA_PRESENT", Check::Next), ("", Check::Wait), ("UNKNOWN", Check::Wait)] {
            let mut cast = casting(file_at_end());
            assert_eq!(cast.check(true, Some(state)), expected, "{state:?}");
        }
    }
}
