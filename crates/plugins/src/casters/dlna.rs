// Ported from nori-dlna (https://github.com/Askamov/nori-dlna). Copyright (C) 2026 Askamov.
// Licensed under the MIT License; see LICENSE-nori-dlna beside this file.

//! Finds UPnP/DLNA renderers (network receivers, speakers, TVs) over SSDP and offers them in nori's
//! devices list. Picking one casts to it in one of two ways:
//!
//! - nori's sound (a sink): nori serves its final audio at a LAN URL, and the renderer is told to play
//!   that URL. nori moves the audio; this caster only controls the renderer.
//! - the original files (a target), with `castOriginal` on: the renderer fetches each song from nori's
//!   door, which relays it from the server as a file server would (DLNA renderers ask HEAD first, and
//!   a Subsonic API refuses it), and nori's queue follows it. A profile whose songs have no URL casts
//!   nori's sound.
//!
//! A renderer that answers but won't play what it was sent gets the other once: Android-based TVs
//! (Sony BRAVIA) play a song's file but refuse a stream with no end, and a file in a format the
//! renderer lacks may play as nori's sound. When neither plays, the cast fails and says so.

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use nori_model::{ItemKey, Keyed, Song};
use nori_net::transport::HttpMethod;

use super::upnp::{self, About, Renderer, Service};
use super::{Caster, Cx, Job, SoundFormat, ORIGINAL};
use crate::door::FILE_FEATURES;
use crate::lan::{CastKind, SongUrl};
use crate::runtime::points::hooks::Event;
use crate::sink::Lead;
use crate::{Control, Repeat};

/// How long renderers have to answer a search; they are asked to within a second.
const SEARCH: Duration = Duration::from_millis(1500);
/// Devices asked for their description in one search.
const DEVICES_MOST: usize = 32;
/// How long a renderer has to answer a request.
const ANSWER_MS: u32 = 3000;
/// How long it has when told what to play: some fetch the song's head before they answer.
const PLAY_ANSWER_MS: u32 = 10_000;
/// UPnP errors that say "not now": 701, no such transition from this state, and 705, the transport is
/// locked. A renderer still taking its URI answers Play with one.
const NOT_NOW: [&str; 2] = ["UPnP error 701", "UPnP error 705"];
/// How often Play is tried on a renderer that answers "not now", and how long nori waits in between.
const PLAY_TRIES: u32 = 6;
const PLAY_AGAIN: Duration = Duration::from_millis(400);
/// How soon after a song is sent nori looks whether it plays, and again until it does, ms: sooner when
/// it is to go on from within the song, which is heard from its start until the renderer is told.
const BEGIN_MS: u32 = 1000;
const SEEK_BEGIN_MS: u32 = 400;
/// How long a renderer sent something may say it stopped before that means it won't play it: a Sony
/// BRAVIA says so for a second, and plays after three. Its ERROR_OCCURRED may be of what it had before.
const STOPPED_REFUSED: Duration = Duration::from_secs(6);
const FAILED_REFUSED: Duration = Duration::from_millis(2500);
/// How long it may stay between states without ever playing.
const STUCK: Duration = Duration::from_secs(30);
/// The timer that looks whether the renderer still plays the cast.
const WATCH: u32 = 1;
const WATCH_MS: u32 = 5000;
/// Casting files, the renderer is looked at less often: the song's end has its own timer.
const FILES_WATCH_MS: u32 = 15_000;
/// The timer at the end of the song the renderer plays.
const END: u32 = 2;
/// Check a resumed stream independently of the song's end, which can arrive first.
const RESUME: u32 = 3;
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
/// How far ahead of real time nori's sound is sent, measured with Android 12's player (a Sony BRAVIA's
/// renderer is built on it): it plays only once it holds 2 MiB, 11.9 s of 44.1 kHz stereo WAV, so that
/// much goes at once as a renderer starts the stream. Playing, it holds on down to 2.5 s and stops to
/// wait for more (for good, it seemed) at 2: once it has played the rest down to 4 s, 4 s are kept
/// ahead. A skip or a seek is heard that much later.
const LEAD: Lead = Lead { start_ms: 12_500, ms: 4_000 };
/// A renderer's own delay once it holds what it plays, ms: the seek bar and lyrics move by it and the lead.
const LATENCY_MS: u32 = 300;
/// The cover's size the renderer is given, px.
const COVER_PX: u32 = 160;

/// Calls `action` of `service`; the answer's body.
fn call(cx: &Cx, service: &Service, action: &str, args: &[(&str, &str)]) -> Result<String, String> {
    let soap = upnp::soap_action(&service.kind, action);
    let headers = [("Content-Type", "text/xml; charset=\"utf-8\""), ("SOAPACTION", soap.as_str())];
    let body = upnp::envelope(&service.kind, action, args).into_bytes();
    let wait = if matches!(action, "SetAVTransportURI" | "Play") { PLAY_ANSWER_MS } else { ANSWER_MS };
    let (status, body) = cx.fetch(HttpMethod::Post, &service.control, &headers, Some(body), wait).map_err(|e| format!("{action}: {e}"))?;
    let body = String::from_utf8_lossy(&body).into_owned();
    if status == 200 {
        Ok(body)
    } else {
        Err(format!("{action}: HTTP {status}, UPnP error {}", upnp::text(&body, "errorCode").unwrap_or("unknown")))
    }
}

/// What `to` says it plays (GetProtocolInfo's `Sink`), asked each time a cast starts (one call); empty
/// when it can't say.
fn plays(cx: &Cx, to: &Renderer) -> String {
    let Some(connection) = &to.connection else { return String::new() };
    match call(cx, connection, "GetProtocolInfo", &[]) {
        Ok(answer) => upnp::unescape(upnp::text(&answer, "Sink").unwrap_or_default()),
        Err(e) => {
            cx.info(&format!("{}: {e}", to.name));
            String::new()
        }
    }
}

/// The renderer described at `location`.
fn described(cx: &Cx, location: &str) -> Option<Renderer> {
    let (_, body) = cx.fetch(HttpMethod::Get, location, &[], None, ANSWER_MS).map_err(|e| cx.info(&format!("{location}: {e}"))).ok()?;
    upnp::renderer(&String::from_utf8_lossy(&body), location)
}

/// What a renderer is told of `song` at `url`, of type `kind` or its own: its DIDL item, and the song's
/// length in ms.
fn item(cx: &Cx, song: &Song, url: &str, kind: Option<&str>) -> (String, u64) {
    let cover = cx.cover_url(song, COVER_PX);
    let about = About { title: &song.title, artist: &song.artist, album: &song.album, cover: cover.as_deref(), length_ms: song.duration as u64 * 1000 };
    let mime = kind.unwrap_or(if song.content_type.is_empty() { "*" } else { &song.content_type });
    (upnp::didl(url, mime, FILE_FEATURES, &about), about.length_ms)
}

/// The song the renderer was told to play after the one it plays.
struct Next {
    /// Its index in nori's queue, and its id there.
    index: u32,
    key: ItemKey,
    file: SongUrl,
    length_ms: u64,
}

/// The song the renderer plays, casting files.
struct Track {
    /// Keeps the file available until the renderer advances or the cast ends.
    file: SongUrl,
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
    /// Where it is to go on from once it plays: a renderer seeks only in what it plays.
    from: Option<u64>,
    /// Its end was told to nori, which has not moved on yet.
    ended: bool,
    next: Option<Next>,
}

impl Track {
    /// Where the renderer is now, as last heard; loading, where it will start.
    fn at(&self) -> u64 {
        self.heard_ms + if self.playing && self.began { self.heard_at.elapsed().as_millis() as u64 } else { 0 }
    }

    fn finished(&self, resuming: bool, position: Option<u64>) -> bool {
        // After Play, STOPPED can also mean the paused stream expired. The local clock
        // advances either way, so only the renderer can confirm it played the tail.
        if resuming {
            self.began && self.length_ms > 0 && self.at() >= self.length_ms && position.is_some_and(|ms| ms >= self.length_ms)
        } else {
            self.began && self.at() + NEAR_END_MS >= self.length_ms
        }
    }

    fn heard(&mut self, ms: u64) {
        (self.heard_ms, self.heard_at) = (ms, Instant::now());
    }

    /// Until the renderer starts, loading time does not consume any of the song.
    fn check_in_ms(&self) -> Option<u32> {
        if !self.playing || self.ended {
            return None;
        }
        if !self.began {
            // Catch a reloaded tail playing, even if it takes longer to load than to play.
            return Some(match self.length_ms.saturating_sub(self.heard_ms) {
                left if left > 0 && left <= LOAD_CHECK_MS as u64 => (left as u32 / 2).max(250),
                _ if self.from.is_some() => SEEK_BEGIN_MS,
                _ => BEGIN_MS,
            });
        }
        // With a next song told, wake just before the end in case the queue changed.
        let left = self.length_ms.checked_sub(self.at()).filter(|_| self.length_ms > 0)?;
        let ms = if self.next.is_some() && left > NEAR_END_MS { left - NEAR_END_MS } else { left + PAST_END_MS };
        Some(ms.min(u32::MAX as u64) as u32)
    }

    fn time_end(&self, cx: &mut Cx) {
        match self.check_in_ms() {
            Some(ms) => cx.start_timer(END, ms, false),
            None => cx.stop_timer(END),
        }
    }
}

/// What the renderer is sent.
enum Feed {
    /// nori's final audio, served at this URL.
    Sound(String),
    /// The songs' own files; the song it has, once one is loaded.
    Files(Option<Box<Track>>),
}

#[derive(Debug, PartialEq)]
enum Check {
    Wait,
    Follow,
    Next,
    QueueEnd,
    Disconnect,
    Reopen,
    /// The renderer answers, but never played what it was sent.
    Refused,
}

/// What a renderer says it does (GetTransportInfo).
struct Transport {
    /// PLAYING, PAUSED_PLAYBACK, TRANSITIONING, STOPPED or NO_MEDIA_PRESENT.
    state: String,
    /// Its status is ERROR_OCCURRED: it couldn't play what it has.
    failed: bool,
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
    /// Casting nori's sound, the renderer was heard playing it since it was last sent the stream.
    began: bool,
    /// Waiting for confirmation that Play resumed the buffered stream.
    resuming: Option<Instant>,
    /// The other way to cast was tried already, or can't be: a refusal ends the cast.
    last_resort: bool,
    /// What nori's sound is sent in, and the type the renderer was told it has.
    format: SoundFormat,
    /// What the renderer says it plays (GetProtocolInfo).
    sink: String,
    /// It was told to play what it was last sent, and when.
    told: bool,
    sent: Instant,
    /// nori paused, then, while the renderer was starting or fetching: it is paused once it plays.
    pause_due: Option<Instant>,
}

impl Casting {
    fn new(to: Renderer, feed: Feed, sink: String) -> Self {
        let gapless = matches!(feed, Feed::Files(_));
        Self {
            to,
            feed,
            lost: 0,
            volume: None,
            volume_set: None,
            gapless,
            moved: None,
            began: false,
            resuming: None,
            last_resort: false,
            format: SoundFormat::wav(),
            sink,
            told: false,
            sent: Instant::now(),
            pause_due: None,
        }
    }

    fn transport(&self, cx: &Cx, action: &str, args: &[(&str, &str)]) -> Result<String, String> {
        call(cx, &self.to.transport, action, &[&[("InstanceID", "0")], args].concat())
    }

    fn play(&self, cx: &Cx) -> Result<(), String> {
        self.transport(cx, "Play", &[("Speed", "1")]).map(|_| ())
    }

    /// Tells the renderer what to play. One that takes nothing new while it plays is stopped first.
    fn send(&self, cx: &Cx, url: &str, item: &str) -> Result<(), String> {
        let args = [("CurrentURI", url), ("CurrentURIMetaData", item)];
        match self.transport(cx, "SetAVTransportURI", &args) {
            Err(e) if NOT_NOW.iter().any(|n| e.contains(n)) => {
                let _ = self.transport(cx, "Stop", &[]);
                self.transport(cx, "SetAVTransportURI", &args).map(|_| ())
            }
            sent => sent.map(|_| ()),
        }
    }

    /// Plays what was just sent, once the renderer takes it.
    fn begin(&mut self, cx: &Cx) -> Result<(), String> {
        let mut tries = 1;
        while let Err(e) = self.play(cx) {
            if tries == PLAY_TRIES || !NOT_NOW.iter().any(|n| e.contains(n)) {
                return Err(e);
            }
            // Some play what they are sent by themselves, and refuse to be told to.
            if self.state(cx).is_ok_and(|t| matches!(t.state.as_str(), "PLAYING" | "TRANSITIONING")) {
                break;
            }
            std::thread::sleep(PLAY_AGAIN);
            tries += 1;
        }
        (self.told, self.sent, self.pause_due) = (true, Instant::now(), None);
        Ok(())
    }

    /// The renderer was told to play something and hasn't yet: a STOPPED of its may be of before.
    fn starting(&self) -> bool {
        self.told && !self.began() && self.sent.elapsed() < STOPPED_REFUSED
    }

    /// The renderer plays its file: it goes on from where it is to. Whether it was told to, which makes a
    /// position it was asked for before that outdated.
    fn go_on(&mut self, cx: &Cx) -> bool {
        let Feed::Files(Some(track)) = &mut self.feed else { return false };
        let Some(from) = track.from.take() else { return false };
        match self.seek(cx, from) {
            Ok(()) => {
                if let Feed::Files(Some(track)) = &mut self.feed {
                    track.heard(from);
                }
                true
            }
            // The renderer's last position still stands.
            Err(e) => {
                cx.info(&e);
                false
            }
        }
    }

    fn seek(&self, cx: &Cx, ms: u64) -> Result<(), String> {
        self.transport(cx, "Seek", &[("Unit", "REL_TIME"), ("Target", &upnp::clock(ms))]).map(|_| ())
    }

    /// Has the renderer fetch nori's sound from now on.
    fn open(&mut self, cx: &Cx, url: &str) -> Result<(), String> {
        // nori's sound is no one song, and a renderer shows what it was told when the stream began
        // (only one that asks for ICY metadata reads more, and a Sony BRAVIA doesn't): nori itself.
        let picture = cx.picture_url(false);
        let about = About { title: "nori", cover: picture.as_deref(), ..About::default() };
        let features = self.format.encoding.dlna_features();
        self.send(cx, url, &upnp::didl(url, &self.format.mime, &features, &about))?;
        self.begin(cx)
    }

    /// Has the renderer fetch queue song `index`, `song`, from `url`, from `from_ms`, and play it if
    /// `play`.
    fn load(&mut self, cx: &mut Cx, index: u32, song: &Song, file: SongUrl, play: bool, from_ms: u64) -> Result<(), String> {
        let kind = upnp::other_name(&self.sink, &song.content_type).or(file.content_type.as_deref());
        let (item, length_ms) = item(cx, song, &file.url, kind);
        self.send(cx, &file.url, &item)?;
        self.told = false;
        if play {
            self.begin(cx)?;
        }
        let from = (from_ms >= 1000).then_some(from_ms);
        let track = Track { file, index, length_ms, playing: play, heard_ms: from_ms, heard_at: Instant::now(), began: false, from, ended: false, next: None };
        track.time_end(cx);
        self.feed = Feed::Files(Some(Box::new(track)));
        (self.lost, self.moved, self.resuming) = (0, None, None);
        Ok(())
    }

    fn state(&self, cx: &Cx) -> Result<Transport, String> {
        let answer = self.transport(cx, "GetTransportInfo", &[])?;
        let state = upnp::text(&answer, "CurrentTransportState").filter(|s| !s.is_empty()).ok_or_else(|| "GetTransportInfo: no state".to_string())?;
        Ok(Transport { state: state.to_string(), failed: upnp::text(&answer, "CurrentTransportStatus") == Some("ERROR_OCCURRED") })
    }

    /// The renderer was heard playing what it was last sent.
    fn began(&self) -> bool {
        match &self.feed {
            Feed::Sound(_) => self.began,
            Feed::Files(track) => track.as_ref().is_some_and(|t| t.began),
        }
    }

    /// Only a reply from the renderer can confirm that a file finished. One that never played what it was
    /// sent refused it, once it had the time to start.
    fn check(&mut self, playing: bool, state: Option<&str>, failed: bool, position: Option<u64>) -> Check {
        if playing && matches!(state, Some("PLAYING" | "PAUSED_PLAYBACK")) {
            self.began = true;
        }
        let check = match (state, &self.feed) {
            (Some(_), _) if !playing => Check::Wait,
            (Some("PLAYING"), _) => Check::Follow,
            (Some("STOPPED" | "NO_MEDIA_PRESENT"), Feed::Files(Some(track))) if track.ended => Check::QueueEnd,
            // A short remaining tail can finish before the first resume check.
            (Some("STOPPED" | "NO_MEDIA_PRESENT"), Feed::Files(Some(track))) if !failed && track.finished(self.resuming.is_some(), position) => Check::Next,
            (Some(_), _) if self.resuming.is_some() => {
                if failed || self.resuming.is_some_and(|at| at.elapsed() >= Duration::from_millis(LOAD_CHECK_MS as u64)) {
                    Check::Reopen
                } else {
                    Check::Wait
                }
            }
            (Some("TRANSITIONING"), _) if !self.began() && self.sent.elapsed() >= STUCK => Check::Refused,
            (Some("TRANSITIONING" | "PAUSED_PLAYBACK"), _) => Check::Follow,
            (Some("STOPPED" | "NO_MEDIA_PRESENT"), _) if !self.began() => {
                if self.sent.elapsed() >= if failed { FAILED_REFUSED } else { STOPPED_REFUSED } {
                    Check::Refused
                } else {
                    Check::Wait
                }
            }
            _ => {
                self.lost += 1;
                return if self.lost >= LOST_AFTER { Check::Disconnect } else { Check::Wait };
            }
        };
        if check != Check::Wait {
            self.resuming = None;
        }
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
        // Told of it while it starts this one, a renderer may drop this one.
        if !self.gapless || !track.playing || !track.began {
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
        if track.next.as_ref().is_some_and(|n| n.index == index && song.is(&n.key)) {
            return;
        }
        let kind = upnp::other_name(&self.sink, &song.content_type);
        let Ok(file) = cx.song_url(&song, false, kind) else { return };
        let (item, length_ms) = item(cx, &song, &file.url, kind.or(file.content_type.as_deref()));
        match self.transport(cx, "SetNextAVTransportURI", &[("NextURI", &file.url), ("NextURIMetaData", &item)]) {
            Ok(_) => {
                if let Feed::Files(Some(track)) = &mut self.feed {
                    track.next = Some(Next { index, key: song.key(), file, length_ms });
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
        let answer = call(cx, self.to.rendering.as_ref()?, "GetVolume", &[("InstanceID", "0"), ("Channel", "Master")]).ok()?;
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
            Feed::Files(Some(track)) => cx.report(track.playing, Some(track.at()), self.volume),
            _ => cx.report(cx.now().playing, Some(0), self.volume),
        }
    }
}

#[derive(Default)]
pub(crate) struct Dlna {
    /// The renderers the last search found.
    found: Vec<Renderer>,
    casting: Option<Casting>,
    /// A search runs, on a thread of its own.
    searching: bool,
}

/// Asks the network for renderers, telling the caster of each as it answers ([`Job::Found`]) and when the
/// time to answer is over ([`Job::Searched`]). Each is asked for its description on a thread of its own:
/// one that doesn't answer must not hold up the rest.
fn search(cx: &Cx) {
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
        Err(e) => {
            cx.info(&format!("search: {e}"));
            let _ = cx.sender().send(Job::Searched(None));
            return;
        }
    };
    let (began, mut seen) = (Instant::now(), Vec::new());
    let mut buffer = [0u8; 2048];
    let answered = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|asking| {
        while let Some(left) = SEARCH.checked_sub(began.elapsed()).filter(|l| !l.is_zero()) {
            if udp.set_read_timeout(Some(left)).is_err() {
                break;
            }
            let Ok((n, from)) = udp.recv_from(&mut buffer) else { break };
            // Only a device on this network describes a renderer nori may talk to.
            if !crate::lan::private(from.ip()) || seen.len() >= DEVICES_MOST {
                continue;
            }
            let answer = String::from_utf8_lossy(&buffer[..n]);
            let Some(location) = upnp::location(&answer).filter(|l| !seen.iter().any(|s| s == l)).map(str::to_string) else { continue };
            seen.push(location.clone());
            let answered = &answered;
            let _ = std::thread::Builder::new().name("nori-cast-describe".into()).spawn_scoped(asking, move || {
                if let Some(renderer) = described(cx, &location) {
                    crate::held(answered).push(renderer.id.clone());
                    let _ = cx.sender().send(Job::Found(renderer));
                }
            });
        }
    });
    let _ = cx.sender().send(Job::Searched(Some(answered.into_inner().unwrap_or_else(|e| e.into_inner()))));
}

impl Dlna {
    fn offer(&self, cx: &Cx) {
        cx.offer(self.found.iter().map(|r| (r.id.clone(), r.name.clone())).collect());
    }

    /// Looks for renderers and offers each as it answers. Those the last search found stay offered until
    /// this one ends without them.
    fn search(&mut self, cx: &Cx) {
        self.offer(cx);
        if self.searching {
            return;
        }
        let apart = cx.apart();
        match std::thread::Builder::new().name("nori-cast-search".into()).spawn(move || search(&apart)) {
            Ok(_) => self.searching = true,
            Err(e) => cx.info(&format!("search: {e}")),
        }
    }

    fn found(&mut self, cx: &Cx, renderer: Renderer) {
        self.found.retain(|r| r.id != renderer.id);
        self.found.push(renderer);
        self.offer(cx);
    }

    /// The search ended with the renderers `answered`; None when nothing could be asked.
    fn searched(&mut self, cx: &Cx, answered: Option<Vec<String>>) {
        self.searching = false;
        let found = self.found.len();
        self.found.retain(|r| answered.as_ref().is_none_or(|a| a.contains(&r.id)));
        if self.found.len() != found {
            self.offer(cx);
        }
    }

    /// Casts to `to`: its files when the setting asks for them and the song playing has a URL, else
    /// nori's sound.
    fn start(&mut self, cx: &mut Cx, to: Renderer) {
        self.stop(cx, true);
        if let Some(host) = crate::host::host_of(&to.transport.control) {
            cx.face(host);
        }
        let sink = plays(cx, &to);
        if cx.original() && self.start_files_here(cx, &to, &sink, false) {
            return;
        }
        let no_file = cx.now().song.is_none_or(|s| !cx.has_file(&s));
        self.start_sound(cx, to, sink, no_file);
    }

    /// Casts the file of the song nori plays, if it has one; whether it does.
    fn start_files_here(&mut self, cx: &mut Cx, to: &Renderer, sink: &str, last_resort: bool) -> bool {
        let now = cx.now();
        let (Some(song), Some(index)) = (now.song.as_ref(), now.index) else { return false };
        match cx.song_url(song, false, upnp::other_name(sink, &song.content_type)) {
            Ok(file) => {
                let mut casting = Casting::new(to.clone(), Feed::Files(None), sink.to_string());
                casting.last_resort = last_resort;
                self.start_files(cx, casting, index, song, file, now.playing, now.position_ms);
                true
            }
            Err(e) => {
                cx.info(&format!("{}: no file to send ({e}), nori's sound instead", song.id));
                false
            }
        }
    }

    fn start_sound(&mut self, cx: &mut Cx, to: Renderer, sink: String, last_resort: bool) {
        let name = to.name.clone();
        let format = upnp::sound_format(&sink);
        cx.info(&format!("{name}: nori's sound as {} ({:?})", format.mime, format.encoding));
        let Ok(url) = cx.serve(&format, LEAD) else {
            cx.stop_sound();
            return self.failed(cx, &name, "no LAN address for the stream");
        };
        let mut casting = Casting::new(to, Feed::Sound(url.clone()), sink);
        (casting.last_resort, casting.format) = (last_resort, format);
        match casting.open(cx, &url) {
            Ok(()) => {
                cx.start_cast(CastKind::Sink, &name, &casting.to.id);
                cx.set_latency(LATENCY_MS);
                cx.start_timer(WATCH, WATCH_MS, true);
                // Whether the renderer takes the stream is looked at soon, not at the first watch.
                cx.start_timer(END, LOAD_CHECK_MS, false);
                self.casting = Some(casting);
                self.volume(cx, |v| v);
            }
            Err(e) => {
                cx.stop_sound();
                if last_resort || !e.contains("UPnP error") || !self.start_files_here(cx, &casting.to, &casting.sink, true) {
                    self.failed(cx, &name, &e);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_files(&mut self, cx: &mut Cx, mut casting: Casting, index: u32, song: &Song, file: SongUrl, playing: bool, position_ms: u64) {
        let name = casting.to.name.clone();
        match casting.load(cx, index, song, file, playing, position_ms) {
            Ok(()) => {
                cx.start_cast(CastKind::Target, &name, &casting.to.id);
                cx.start_timer(WATCH, FILES_WATCH_MS, true);
                self.casting = Some(casting);
                self.volume(cx, |v| v);
            }
            Err(e) => {
                cx.stop_timer(END);
                if !casting.last_resort && e.contains("UPnP error") {
                    cx.info(&format!("{name}: {e}, nori's sound instead"));
                    self.start_sound(cx, casting.to, casting.sink, true);
                } else {
                    self.failed(cx, &name, &e);
                }
            }
        }
    }

    /// The renderer won't play what it was sent: the other way once, else the cast fails.
    fn refused(&mut self, cx: &mut Cx, said: &str) {
        let Some(casting) = &self.casting else { return };
        let (to, sink, sound, last_resort) = (casting.to.clone(), casting.sink.clone(), matches!(casting.feed, Feed::Sound(_)), casting.last_resort);
        cx.info(&format!("{}: refused {} ({said})", to.name, if sound { "nori's sound" } else { "the file" }));
        self.stop(cx, true);
        match (last_resort, sound) {
            (false, true) if self.start_files_here(cx, &to, &sink, true) => {}
            (false, false) => self.start_sound(cx, to, sink, true),
            _ => self.failed(cx, &to.name, "it plays neither the file nor nori's sound"),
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
        cx.stop_timer(RESUME);
        cx.stop_timer(END);
        if tell {
            let _ = casting.transport(cx, "Stop", &[]);
        }
        if matches!(casting.feed, Feed::Sound(_)) {
            cx.stop_sound();
        }
        drop(casting);
        cx.end_cast();
    }

    /// Casting files, has the renderer play queue song `index` from `from_ms`, as nori plays or not. A
    /// song with no file to send turns the cast to nori's sound.
    fn load(&mut self, cx: &mut Cx, index: u32, from_ms: u64) {
        let Some(song) = cx.queued(index) else { return };
        let playing = cx.now().playing;
        let Some(casting) = &mut self.casting else { return };
        let loaded = match cx.song_url(&song, false, upnp::other_name(&casting.sink, &song.content_type)) {
            Ok(file) => casting.load(cx, index, &song, file, playing, from_ms),
            Err(e) => {
                cx.info(&format!("{}: no file to send ({e}), nori's sound instead", song.id));
                let (to, sink) = (casting.to.clone(), casting.sink.clone());
                self.stop(cx, true);
                return self.start_sound(cx, to, sink, true);
            }
        };
        match loaded {
            Ok(()) => casting.report(cx),
            Err(e) if e.contains("UPnP error") => self.refused(cx, &e),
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
        let Some(Casting { feed: Feed::Files(Some(track)), moved, resuming, .. }) = &self.casting else { return };
        if track.ended || moved.is_some() {
            if let Some(index) = cx.now().index {
                self.load(cx, index, ms);
            }
            return;
        }
        // Some renderers accept a seek while paused. Those that refuse it until Play get
        // the same deferred seek as a renderer still loading the file.
        // A newer seek while resuming must wait for the same file check as the first one.
        let checking_resume = resuming.is_some() || (track.from.is_some() && track.next.is_some());
        let mut waits = !track.began || checking_resume;
        let paused = !track.playing;
        let Some(casting) = &mut self.casting else { return };
        if !waits {
            if let Err(e) = casting.seek(cx, ms) {
                waits = paused && NOT_NOW.iter().any(|n| e.contains(n));
                cx.info(&e);
            }
        }
        if let Feed::Files(Some(track)) = &mut casting.feed {
            track.from = waits.then_some(ms);
            track.heard(ms);
            if checking_resume && track.playing {
                cx.start_timer(END, SEEK_BEGIN_MS, false);
            } else {
                track.time_end(cx);
            }
        }
        casting.report(cx);
    }

    /// nori paused or plays again: the renderer does what nori does now. What nori does is asked, not
    /// taken from the event: a cast that starts brings both events at once, as nori moves its output,
    /// and a renderer paused or stopped then drops the audio it had just begun to fetch.
    ///
    /// Try the renderer's buffer first. If it dropped the stream, reload it once.
    fn follow(&mut self, cx: &mut Cx) {
        let Some(casting) = &mut self.casting else { return };
        let (now, state) = (cx.now(), casting.state(cx).map(|t| t.state));
        if state.is_ok() {
            casting.lost = 0;
        }
        cx.info(&format!("{}: nori {}, the renderer {state:?}", casting.to.name, if now.playing { "plays" } else { "paused" }));
        if !now.playing {
            casting.resuming = None;
        }
        casting.pause_due = None;
        casting.began |= matches!(state.as_deref(), Ok("PLAYING" | "PAUSED_PLAYBACK"));
        let followed = match (&casting.feed, now.playing, state.as_deref()) {
            (_, true, Ok("PLAYING" | "TRANSITIONING")) => Ok(()),
            (_, true, Ok("PAUSED_PLAYBACK")) => {
                if casting.play(cx).is_err() {
                    return self.reopen(cx);
                }
                casting.resuming = Some(Instant::now());
                cx.start_timer(RESUME, LOAD_CHECK_MS, false);
                Ok(())
            }
            // It was just told to play and is not at it yet: sent again, it would start over.
            (_, true, Ok("STOPPED" | "NO_MEDIA_PRESENT")) if casting.starting() => Ok(()),
            (Feed::Sound(_), true, _) => return self.reopen(cx),
            (Feed::Files(_), true, _) => match now.index {
                Some(index) => return self.load(cx, index, now.position_ms),
                None => Ok(()),
            },
            // Paused, the renderer is silent at once; stopped, it would play out what it holds.
            (_, false, Ok("PLAYING")) => casting.transport(cx, "Pause", &[]).map(|_| ()),
            // It can't pause before it plays.
            (_, false, Ok(state)) if state == "TRANSITIONING" || casting.starting() => {
                casting.pause_due = Some(Instant::now());
                Ok(())
            }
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
            if now.playing && track.from.is_some() && (casting.resuming.is_some() || track.next.is_some()) {
                // With a next song queued, let watch check which one plays before seeking.
                cx.start_timer(END, SEEK_BEGIN_MS, false);
                return;
            }
            track.time_end(cx);
            if now.playing && state.as_deref() == Ok("PLAYING") {
                casting.go_on(cx);
            }
            casting.queue_next(cx);
        }
        if casting.pause_due.is_some() {
            cx.start_timer(END, BEGIN_MS, false);
        }
    }

    fn reopen(&mut self, cx: &mut Cx) {
        let Some(casting) = &mut self.casting else { return };
        casting.resuming = None;
        let Feed::Sound(url) = &casting.feed else {
            let now = cx.now();
            if let Some(index) = now.index {
                let from = match &casting.feed {
                    Feed::Files(Some(track)) if track.index == index => track.from.unwrap_or(track.heard_ms),
                    _ => now.position_ms,
                };
                self.load(cx, index, from);
            }
            return;
        };
        let url = url.clone();
        casting.began = false;
        if let Err(e) = casting.open(cx, &url) {
            return self.refused(cx, &e);
        }
        cx.start_timer(END, LOAD_CHECK_MS, false);
    }

    /// Ends the cast once the renderer stopped playing it: switched to another input, turned off, gone.
    /// It is not told to stop: what it plays now is no longer nori's.
    fn watch(&mut self, cx: &mut Cx) {
        let Some(casting) = &mut self.casting else { return };
        let nori_playing = cx.now().playing;
        if let Some(since) = casting.pause_due.filter(|_| !nori_playing) {
            match casting.state(cx).map(|t| t.state).as_deref() {
                Ok("PLAYING") => {
                    casting.pause_due = None;
                    if let Err(e) = casting.transport(cx, "Pause", &[]) {
                        cx.info(&e);
                    }
                }
                _ if since.elapsed() < STUCK => cx.start_timer(END, BEGIN_MS, false),
                _ => casting.pause_due = None,
            }
            return;
        }
        // While paused, a volume reply already tells us the renderer is reachable.
        if !nori_playing && casting.look_at_volume(cx) {
            casting.lost = 0;
            return;
        }
        let transport = casting.state(cx);
        let failed = transport.as_ref().is_ok_and(|t| t.failed);
        let state = transport.map(|t| t.state);
        if nori_playing && state.is_ok() {
            casting.look_at_volume(cx);
        }
        let playing = nori_playing && state.as_deref() == Ok("PLAYING");
        let stopped_on_resume = nori_playing && casting.resuming.is_some() && matches!(state.as_deref(), Ok("STOPPED" | "NO_MEDIA_PRESENT"));
        let (position, uri) = if (playing || stopped_on_resume) && matches!(casting.feed, Feed::Files(Some(_))) { casting.position(cx) } else { (None, None) };
        // The paused song may have finished between Play and this check. If the renderer
        // could have advanced, only seek in place when it confirms the requested file.
        if let Feed::Files(Some(track)) = &casting.feed {
            if playing && track.from.is_some() && track.next.is_some() && uri.as_ref() != Some(&track.file.url) {
                return self.reopen(cx);
            }
        }
        let check = casting.check(nori_playing, state.as_deref().ok(), failed, position);
        // A renderer still deciding is looked at again soon: one that refused is told apart in seconds.
        if check == Check::Wait && nori_playing && state.is_ok() && casting.resuming.is_none() && !casting.began() {
            cx.start_timer(END, BEGIN_MS, false);
        }
        // It plays: from here on it can be told where to, and what is next.
        let position = if playing && check == Check::Follow && casting.go_on(cx) { None } else { position };
        match (check, &mut casting.feed) {
            (Check::Reopen, _) => self.reopen(cx),
            (Check::Refused, _) => self.refused(cx, &format!("{state:?}{}", if failed { ", ERROR_OCCURRED" } else { "" })),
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
                if !track.began && state.as_deref() == Ok("TRANSITIONING") {
                    track.heard_at = Instant::now();
                    track.time_end(cx);
                    return;
                }
                // The renderer went on to the next song by itself: it says so, or it plays the start of a
                // song after this one should have ended. nori follows it.
                let over = track.length_ms > 0 && track.at() >= track.length_ms && position.is_some_and(|ms| ms + NEAR_END_MS < track.length_ms);
                if let Some(next) = track.next.take_if(|n| uri.as_ref() == Some(&n.file.url) || over) {
                    **track = Track { file: next.file, index: next.index, length_ms: next.length_ms, playing: true, heard_ms: 0, heard_at: Instant::now(), began: true, from: None, ended: false, next: None };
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
            if let Err(e) = call(cx, &control, "SetVolume", &[("InstanceID", "0"), ("Channel", "Master"), ("DesiredVolume", &next.to_string())]) {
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
            Event::Timer(RESUME) if self.casting.as_ref().is_some_and(|c| c.resuming.is_some()) => self.watch(cx),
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
                    "volume-up" => {
                        let step = cx.volume_step();
                        self.volume(cx, |v| v + step);
                    }
                    "volume-down" => {
                        let step = cx.volume_step();
                        self.volume(cx, |v| v - step);
                    }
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
            Job::Found(renderer) => self.found(cx, renderer),
            Job::Searched(answered) => self.searched(cx, answered),
            Job::Heard(..) | Job::Closed(_) | Job::Quit => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn casting(feed: Feed) -> Casting {
        let transport = Service { control: "http://speaker/".into(), kind: "urn:schemas-upnp-org:service:AVTransport:1".into() };
        let to = Renderer { id: "1".into(), name: "speaker".into(), transport, rendering: None, connection: None };
        Casting::new(to, feed, String::new())
    }

    fn track(heard_ms: u64, began: bool) -> Track {
        Track { file: SongUrl::default(), index: 0, length_ms: 60_000, playing: true, heard_ms, heard_at: Instant::now(), began, from: None, ended: false, next: None }
    }

    fn file_at_end() -> Feed {
        Feed::Files(Some(Box::new(track(60_000, true))))
    }

    #[test]
    fn only_consecutive_missed_replies_end_a_cast() {
        for (playing, reply, expected) in [(false, "STOPPED", Check::Wait), (true, "PLAYING", Check::Follow)] {
            for feed in [Feed::Sound("stream".into()), file_at_end()] {
                let mut cast = casting(feed);
                assert_eq!(cast.check(playing, None, false, None), Check::Wait);
                assert_eq!(cast.check(playing, Some(reply), false, None), expected);
                assert_eq!(cast.check(playing, None, false, None), Check::Wait);
                assert_eq!(cast.check(playing, None, false, None), Check::Disconnect);
            }
        }
    }

    #[test]
    fn a_resume_check_distinguishes_a_finished_song_from_a_lost_stream() {
        let resume = Instant::now() - Duration::from_millis(LOAD_CHECK_MS as u64);
        for (length, position, expected) in [
            (60_000, Some(60_000), Check::Next),
            (60_000, None, Check::Reopen),
            (60_000, Some(58_000), Check::Reopen),
            (62_000, Some(60_000), Check::Reopen),
            (0, Some(60_000), Check::Reopen),
        ] {
            let mut file = casting(file_at_end());
            let Feed::Files(Some(track)) = &mut file.feed else { unreachable!() };
            track.length_ms = length;
            track.heard_ms = 58_000;
            track.heard_at = resume;
            file.resuming = Some(resume);
            assert_eq!(file.check(true, Some("STOPPED"), false, position), expected, "{length} {position:?}");
        }
        let mut sound = casting(Feed::Sound("stream".into()));
        sound.resuming = Some(resume);
        assert_eq!(sound.check(true, Some("PAUSED_PLAYBACK"), false, None), Check::Reopen);
    }

    #[test]
    fn a_reloaded_tail_is_checked_until_playback_starts() {
        let Feed::Files(Some(mut track)) = file_at_end() else { unreachable!() };
        track.began = false;
        track.heard_ms = 58_000;
        track.heard_at = Instant::now() - Duration::from_secs(3);
        assert_eq!(track.check_in_ms(), Some(1000));
    }

    #[test]
    fn only_a_confirmed_stop_can_finish_a_file() {
        for (state, expected) in [("STOPPED", Check::Next), ("NO_MEDIA_PRESENT", Check::Next), ("", Check::Wait), ("UNKNOWN", Check::Wait)] {
            let mut cast = casting(file_at_end());
            assert_eq!(cast.check(true, Some(state), false, None), expected, "{state:?}");
        }
    }

    /// The Sony BRAVIA case: it fetches nori's endless stream, drops it and stops with ERROR_OCCURRED.
    #[test]
    fn a_renderer_that_never_played_what_it_was_sent_refused_it() {
        for feed in [Feed::Sound("stream".into()), Feed::Files(Some(Box::new(track(0, false))))] {
            let mut cast = casting(feed);
            for (after, state, failed, expected, why) in [
                (Duration::from_secs(1), "STOPPED", true, Check::Wait, "it may have failed at what it had before"),
                (FAILED_REFUSED, "STOPPED", true, Check::Refused, "it said it failed"),
                (FAILED_REFUSED, "STOPPED", false, Check::Wait, "it may be about to fetch it"),
                (FAILED_REFUSED, "TRANSITIONING", false, Check::Follow, "still fetching"),
                (STOPPED_REFUSED, "STOPPED", false, Check::Refused, "it had the time to start"),
                (STUCK, "TRANSITIONING", false, Check::Refused, "it never starts"),
            ] {
                cast.sent = Instant::now() - after;
                assert_eq!(cast.check(true, Some(state), failed, None), expected, "{why}");
            }
            assert_eq!(cast.check(false, Some("STOPPED"), true, None), Check::Wait, "nori paused: nothing to refuse");
        }
        let mut played = casting(Feed::Sound("stream".into()));
        assert_eq!(played.check(true, Some("PLAYING"), false, None), Check::Follow);
        assert_eq!(played.check(true, Some("STOPPED"), true, None), Check::Wait, "it played: a stop now is not a refusal");
    }
}
