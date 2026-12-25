//! Finds Chromecasts (and speakers and TVs with Google Cast built in) over mDNS while the devices list
//! is open, and casts to one with Google's own Default Media Receiver, the app every one of them has:
//!
//! - nori's sound (a sink): nori serves its final audio at a LAN URL, and the receiver plays it as one
//!   long stream. It is sent as a buffered stream, not a live one: a receiver resumes a live stream at
//!   its live edge, loading it anew, where a buffered one plays on from what it holds.
//! - the original files (a target), with `castOriginal` on: the receiver fetches each song from the
//!   server itself, and nori's queue follows it, a song at a time.
//!
//! The device says what it does as it changes (no polling): its volume, and whether it plays, where and
//! why it stopped. nori pings it every few seconds, as Google's own senders do, and takes it for gone
//! after a while without a word.

use std::net::{IpAddr, SocketAddr, SocketAddrV6};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};

use super::castv2::{Link, Message, CONNECTION, HEARTBEAT, MEDIA, PLATFORM, RECEIVER};
use super::{Caster, Cx, Job, SoundFormat, ORIGINAL};
use crate::lan::{CastKind, CastLook};
use crate::runtime::points::hooks::Event;
use crate::runtime::types::Service;
use crate::sink::Lead;
use crate::Control;

/// What mDNS calls a Cast device.
const KIND: &str = "_googlecast._tcp";
/// Google's Default Media Receiver: plays a URL, on every Cast device.
const APP: &str = "CC1AD845";
/// The timer that pings the device and notices it gone.
const HEARTBEAT_TIMER: u32 = 1;
const HEARTBEAT_MS: u32 = 5000;
/// A device that says nothing for this long, pings unanswered, is gone.
const LOST_AFTER: Duration = Duration::from_secs(20);
/// The timer that gives up on the receiver app starting.
const LAUNCH_TIMER: u32 = 2;
const LAUNCH_MS: u32 = 15_000;
/// The timer after a song the device finished: nori moves on, or its queue ended.
const END_TIMER: u32 = 3;
const END_MS: u32 = 3000;
/// The timer that gives up on nori's paused stream playing on: the receiver let it go while paused.
const RESUME_TIMER: u32 = 4;
const RESUME_MS: u32 = 3000;
/// The timer that revisits a deferred unsolicited IDLE/ERROR if a fallback LOAD never answers.
const FALLBACK_TIMER: u32 = 5;
const FALLBACK_MS: u32 = 2000;
/// How far ahead of real time nori's sound is sent: the receiver (Chrome's media stack) plays once it
/// holds about 1.4 s, and in real time would stay silent that long.
const LEAD: Lead = Lead { start_ms: 3_000, ms: 3_000 };
/// The device's own delay once it holds what it plays, ms: the seek bar and lyrics move by it and the lead.
const LATENCY_MS: u32 = 300;
/// The cover's size the device is given, px.
const COVER_PX: u32 = 600;

/// A Cast device found on the network.
#[derive(Debug, Clone, PartialEq)]
struct Device {
    /// Its id in its TXT record, else its mDNS name.
    id: String,
    name: String,
    at: SocketAddr,
    look: CastLook,
}

/// The device a service found by mDNS is; None for one not on this network.
fn device(service: &Service) -> Option<Device> {
    let txt = |key: &str| service.txt.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty());
    let ip = match crate::lan::zoned(&service.host) {
        Some((ip, zone)) => SocketAddr::V6(SocketAddrV6::new(ip, service.port, 0, zone)),
        None => SocketAddr::new(service.host.parse::<IpAddr>().ok()?, service.port),
    };
    if !crate::lan::private(ip.ip()) {
        return None;
    }
    // Capabilities: bit 0 is video out.
    let look = if txt("ca").and_then(|c| c.parse::<u32>().ok()).is_some_and(|ca| ca & 1 != 0) { CastLook::Tv } else { CastLook::Speaker };
    Some(Device { id: txt("id").unwrap_or(&service.name).to_string(), name: txt("fn").unwrap_or(&service.name).to_string(), at: ip, look })
}

/// The receiver app nori's cast runs in, once it started.
struct App {
    session: String,
    /// Where the app's messages go.
    transport: String,
}

/// What the device is sent.
enum Feed {
    /// nori's final audio, served at this URL once the app started.
    Sound(Option<String>),
    /// The songs' own files.
    Files,
}

/// The song the device plays, casting files.
#[derive(Default)]
struct Track {
    /// Keeps the local file URL live while this track plays.
    _file: crate::lan::SongUrl,
    /// Its index in nori's queue.
    index: u32,
    /// 0 when unknown.
    length_ms: u64,
    /// It finished, and nori was told to move on.
    ended: bool,
}

/// Pending fallback `LOAD` awaiting confirmation from the receiver.
struct Fallback {
    /// The `requestId` of the fallback `LOAD`, or of the `GET_STATUS` probe sent if a deferred
    /// unsolicited `IDLE/ERROR` was still unresolved when `FALLBACK_TIMER` fired.
    request: u64,
    /// An unsolicited `IDLE/ERROR` (`requestId: 0`) seen before the fallback answered.
    error: Option<Json>,
    /// Whether `GET_STATUS` has already been sent to confirm the receiver's state.
    probed: bool,
}

/// A cast that runs.
struct Casting {
    to: Device,
    link: Link,
    feed: Feed,
    app: Option<App>,
    /// The media session of what the app plays now.
    media: Option<i64>,
    track: Track,
    /// What the device last said it does with the media: PLAYING, BUFFERING, PAUSED or IDLE; what nori
    /// asked of it since, once asked.
    state: String,
    /// The device's volume, of 100, once it said.
    volume: Option<u8>,
    /// The cast was told to nori (its kind, as it was started).
    started: Option<CastKind>,
    /// The device refused one way to cast already: refusing the other ends the cast.
    refused_once: bool,
    /// Casting nori's sound, the device was told to play on after a pause and hasn't said it does.
    resuming: bool,
    /// The request of nori's last media message: a status answering one before it is out of date.
    asked: u64,
    /// Set while a fallback `LOAD` from `refused()` awaits confirmation so a stale unsolicited
    /// `IDLE/ERROR` (`requestId: 0`) left over from the rejected load does not abort it immediately.
    fallback: Option<Fallback>,
    heard_at: Instant,
    request: u64,
}

impl Casting {
    fn request(&mut self) -> u64 {
        self.request += 1;
        self.request
    }

    fn platform(&mut self, cx: &Cx, payload: Json) {
        if let Err(e) = self.link.send(RECEIVER, PLATFORM, &payload) {
            cx.info(&format!("{}: {e}", self.to.name));
        }
    }

    /// A message to the app's media channel; None before the app started.
    fn media(&mut self, cx: &Cx, mut payload: Json) {
        let Some(transport) = self.app.as_ref().map(|a| a.transport.clone()) else { return };
        let request = self.request();
        payload["requestId"] = json!(request);
        self.asked = request;
        if let Err(e) = self.link.send(MEDIA, &transport, &payload) {
            cx.info(&format!("{}: {e}", self.to.name));
        }
    }

    /// A message about the media session playing; none while nothing does.
    fn control(&mut self, cx: &Cx, kind: &str, extra: Json) {
        let Some(session) = self.media else { return };
        let mut payload = json!({ "type": kind, "mediaSessionId": session });
        if let (Some(p), Some(e)) = (payload.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        self.media(cx, payload);
    }

    fn report(&self, cx: &Cx, playing: bool, position_ms: u64) {
        if self.started.is_some() {
            cx.report(playing, position_ms, self.volume);
        }
    }
}

#[derive(Default)]
pub(crate) struct Chromecast {
    found: Vec<Device>,
    /// The devices heard from while the list has been open this time.
    seen: Vec<String>,
    serial: u64,
    casting: Option<Casting>,
}

impl Chromecast {
    fn offer(&self, cx: &Cx) {
        cx.offer(self.found.iter().map(|d| (d.id.clone(), d.name.clone())).collect());
    }

    /// The devices list opened: what was found stays offered while mDNS finds them again.
    fn look(&mut self, cx: &Cx, open: bool) {
        cx.browse(KIND, open);
        if open {
            self.seen.clear();
            self.offer(cx);
            return;
        }
        let casting = self.casting.as_ref().map(|c| c.to.id.clone());
        let before = self.found.len();
        self.found.retain(|d| self.seen.contains(&d.id) || Some(&d.id) == casting.as_ref());
        if self.found.len() != before {
            self.offer(cx);
        }
    }

    fn discovered(&mut self, cx: &Cx, service: &Service) {
        let Some(d) = device(service) else { return };
        if !self.seen.contains(&d.id) {
            self.seen.push(d.id.clone());
        }
        if self.found.contains(&d) {
            return;
        }
        cx.show_as(&d.id, d.look);
        self.found.retain(|f| f.id != d.id);
        self.found.push(d);
        self.offer(cx);
    }

    /// Connects to `to` and starts the receiver app there; the cast starts once it runs.
    fn start(&mut self, cx: &mut Cx, to: Device) {
        self.stop(cx, true);
        self.serial += 1;
        cx.face(&to.at.ip().to_string());
        let link = match Link::open(to.at, self.serial, cx.sender()) {
            Ok(link) => link,
            Err(e) => return self.failed(cx, &to.name, &e),
        };
        let files = cx.original() && cx.now().song.is_some_and(|s| cx.has_file(&s));
        let feed = if files { Feed::Files } else { Feed::Sound(None) };
        let mut casting = Casting { to, link, feed, app: None, media: None, track: Track::default(), state: String::new(), volume: None, started: None, refused_once: false, resuming: false, asked: 0, fallback: None, heard_at: Instant::now(), request: 0 };
        let launch = json!({ "type": "LAUNCH", "appId": APP, "requestId": casting.request() });
        let opened = casting.link.send(CONNECTION, PLATFORM, &json!({ "type": "CONNECT" })).and_then(|()| casting.link.send(RECEIVER, PLATFORM, &launch));
        if let Err(e) = opened {
            return self.failed(cx, &casting.to.name, &e);
        }
        cx.info(&format!("{}: starting the receiver ({})", casting.to.name, if files { "files" } else { "sound" }));
        cx.start_timer(HEARTBEAT_TIMER, HEARTBEAT_MS, true);
        cx.start_timer(LAUNCH_TIMER, LAUNCH_MS, false);
        self.casting = Some(casting);
    }

    fn failed(&mut self, cx: &mut Cx, name: &str, e: &str) {
        cx.info(&format!("{name}: {e}"));
        self.stop(cx, false);
        cx.failed(name);
    }

    /// Ends the cast. `tell`: the device still plays it and its app is stopped.
    fn stop(&mut self, cx: &mut Cx, tell: bool) {
        let Some(mut casting) = self.casting.take() else { return };
        for timer in [HEARTBEAT_TIMER, LAUNCH_TIMER, END_TIMER, RESUME_TIMER, FALLBACK_TIMER] {
            cx.stop_timer(timer);
        }
        if let (true, Some(session)) = (tell, casting.app.as_ref().map(|a| a.session.clone())) {
            let request = casting.request();
            casting.platform(cx, json!({ "type": "STOP", "sessionId": session, "requestId": request }));
        }
        if matches!(casting.feed, Feed::Sound(Some(_))) {
            cx.stop_sound();
        }
        if casting.started.is_some() {
            cx.end_cast();
        } else {
            cx.no_cast();
        }
    }

    /// The app runs: what the cast sends goes to it.
    fn load(&mut self, cx: &mut Cx) {
        let Some(casting) = &mut self.casting else { return };
        match &casting.feed {
            Feed::Sound(_) => self.load_sound(cx),
            Feed::Files => {
                let now = cx.now();
                match now.index {
                    Some(index) => self.load_file(cx, index, now.position_ms),
                    None => self.send_sound_instead(cx),
                }
            }
        }
    }

    fn load_sound(&mut self, cx: &mut Cx) {
        let Some(casting) = &mut self.casting else { return };
        let url = match &casting.feed {
            Feed::Sound(Some(url)) => url.clone(),
            _ => match cx.serve(&SoundFormat::wav(), LEAD) {
                Ok(url) => {
                    casting.feed = Feed::Sound(Some(url.clone()));
                    url
                }
                Err(e) => {
                    let name = casting.to.name.clone();
                    return self.failed(cx, &name, &format!("serve: {e}"));
                }
            },
        };
        // nori's sound is no one song. The Default Media Receiver shows the metadata of the LOAD and
        // nothing in the stream, and nothing sent later redraws it (Music Assistant and AirConnect use
        // receivers of their own for that): nori itself, the whole time.
        let mut metadata = json!({ "metadataType": 0, "title": "nori" });
        if let Some(picture) = cx.picture_url(true) {
            metadata["images"] = json!([{ "url": picture }]);
        }
        let media = json!({
            "contentId": url,
            "contentUrl": url,
            "contentType": "audio/wav",
            "streamType": "BUFFERED",
            "metadata": metadata,
        });
        casting.media(cx, json!({ "type": "LOAD", "media": media, "autoplay": true }));
        casting.fallback = None;
        cx.stop_timer(FALLBACK_TIMER);
        casting.resuming = false;
        cx.stop_timer(RESUME_TIMER);
        if casting.started.is_none() {
            casting.started = Some(CastKind::Sink);
            cx.start_cast(CastKind::Sink, &casting.to.name);
            cx.set_latency(LATENCY_MS);
            casting.report(cx, cx.now().playing, 0);
        }
    }

    /// Has the device fetch queue song `index` from `from_ms`, playing as nori does. A song with no file
    /// to send turns the cast to nori's sound.
    fn load_file(&mut self, cx: &mut Cx, index: u32, from_ms: u64) {
        let Some(song) = cx.queued(index) else { return };
        let file = match cx.song_url(&song, true, None) {
            Ok(url) => url,
            Err(e) => {
                cx.info(&format!("{}: no file to send ({e}), nori's sound instead", song.id));
                return self.send_sound_instead(cx);
            }
        };
        let Some(casting) = &mut self.casting else { return };
        let url = &file.url;
        let cover = cx.cover_url(&song, COVER_PX);
        let mut metadata = json!({ "metadataType": 3, "title": song.title, "artist": song.artist, "albumName": song.album });
        if let Some(cover) = cover {
            metadata["images"] = json!([{ "url": cover }]);
        }
        let content_type = if !song.content_type.is_empty() {
            song.content_type.as_str()
        } else if let Some(ct) = file.content_type.as_deref() {
            ct
        } else {
            "audio/mpeg"
        };
        let mut media = json!({
            "contentId": url,
            "contentUrl": url,
            "contentType": content_type,
            "streamType": "BUFFERED",
            "metadata": metadata,
        });
        if song.duration > 0 {
            media["duration"] = json!(song.duration);
        }
        let playing = cx.now().playing;
        casting.media(cx, json!({ "type": "LOAD", "media": media, "autoplay": playing, "currentTime": from_ms as f64 / 1000.0 }));
        casting.fallback = None;
        cx.stop_timer(FALLBACK_TIMER);
        casting.resuming = false;
        cx.stop_timer(RESUME_TIMER);
        casting.track = Track { _file: file, index, length_ms: song.duration as u64 * 1000, ended: false };
        cx.stop_timer(END_TIMER);
        if casting.started.is_none() {
            casting.started = Some(CastKind::Target);
            cx.start_cast(CastKind::Target, &casting.to.name);
        }
        casting.report(cx, playing, from_ms);
    }

    /// The files can't be sent (a song without one, a format the device refused): nori's sound instead,
    /// in the same app.
    fn send_sound_instead(&mut self, cx: &mut Cx) {
        let Some(casting) = &mut self.casting else { return };
        if matches!(casting.feed, Feed::Sound(_)) {
            return;
        }
        casting.feed = Feed::Sound(None);
        casting.track = Track::default();
        cx.stop_timer(END_TIMER);
        if casting.started.take().is_some() {
            cx.end_cast();
        }
        self.load_sound(cx);
    }

    /// nori paused or plays again: the device does what nori does now.
    fn follow(&mut self, cx: &mut Cx) {
        let playing = cx.now().playing;
        let Some(casting) = &mut self.casting else { return };
        if casting.app.is_none() {
            return;
        }
        // A cast that starts brings both events at once, as nori moves its output: what the device does
        // already is left as it is.
        let plays = matches!(casting.state.as_str(), "PLAYING" | "BUFFERING");
        match (&casting.feed, playing) {
            // Paused again before the device said it plays on: what it says late is of the request
            // before, and it is paused all the same.
            (_, false) if plays || casting.resuming => {
                casting.control(cx, "PAUSE", json!({}));
                casting.state = "PAUSED".into();
                casting.resuming = false;
                cx.stop_timer(RESUME_TIMER);
            }
            (_, false) => {}
            (_, true) if plays => {}
            // nori's stream waited while both were paused (its pump writes nothing then): the device
            // plays on from what it holds, at once. If it let the stream go meanwhile, it is loaded anew.
            (Feed::Sound(_), true) if casting.media.is_some() && casting.state == "PAUSED" => {
                casting.control(cx, "PLAY", json!({}));
                casting.state = "PLAYING".into();
                casting.resuming = true;
                cx.start_timer(RESUME_TIMER, RESUME_MS, false);
            }
            (Feed::Sound(_), true) => self.load_sound(cx),
            (Feed::Files, true) if casting.media.is_some() && !casting.track.ended && casting.state == "PAUSED" => {
                casting.control(cx, "PLAY", json!({}));
                casting.state = "PLAYING".into();
            }
            (Feed::Files, true) => self.load(cx),
        }
    }

    /// Sets the device's volume to what `to` makes of the one it has.
    fn volume(&mut self, cx: &Cx, to: impl FnOnce(i32) -> i32) {
        let Some(casting) = &mut self.casting else { return };
        let Some(now) = casting.volume else { return };
        let next = to(now as i32).clamp(0, 100) as u8;
        let request = casting.request();
        casting.platform(cx, json!({ "type": "SET_VOLUME", "volume": { "level": next as f64 / 100.0 }, "requestId": request }));
        casting.volume = Some(next);
        let (playing, at) = (cx.now().playing, cx.now().position_ms);
        casting.report(cx, playing, at);
    }

    /// The device went away or stopped nori's app: the cast ends, and the device isn't told.
    fn lost(&mut self, cx: &mut Cx, why: &str) {
        if let Some(c) = &self.casting {
            cx.info(&format!("{}: the cast ends: {why}", c.to.name));
        }
        self.stop(cx, false);
    }

    fn heard(&mut self, cx: &mut Cx, m: Message) {
        let Some(casting) = &mut self.casting else { return };
        casting.heard_at = Instant::now();
        let payload: Json = serde_json::from_str(&m.payload).unwrap_or_default();
        let kind = payload["type"].as_str().unwrap_or_default();
        // Ignore late errors as well as late status replies. Unsolicited changes carry id zero.
        let answering = payload["requestId"].as_u64().unwrap_or(0);
        if m.namespace == MEDIA && answering != 0 && answering < casting.asked {
            return;
        }
        match (m.namespace.as_str(), kind) {
            (HEARTBEAT, "PING") => {
                let _ = casting.link.send(HEARTBEAT, &m.source, &json!({ "type": "PONG" }));
            }
            (CONNECTION, "CLOSE") if casting.app.as_ref().is_some_and(|a| a.transport == m.source) || m.source == PLATFORM => self.lost(cx, "the device closed the connection"),
            (RECEIVER, "RECEIVER_STATUS") => self.receiver_status(cx, &payload["status"]),
            (RECEIVER, "LAUNCH_ERROR") => {
                let name = casting.to.name.clone();
                self.failed(cx, &name, &format!("the receiver didn't start: {}", payload["reason"]));
            }
            (MEDIA, "MEDIA_STATUS") => {
                if let Some(status) = payload["status"].as_array().and_then(|s| s.first()) {
                    self.media_status(cx, status, answering);
                } else if let Some(error) = casting.fallback.take().filter(|f| f.probed && f.request == answering).and_then(|f| f.error) {
                    cx.stop_timer(FALLBACK_TIMER);
                    self.refused(cx, &error);
                }
            }
            (MEDIA, "INVALID_REQUEST" | "INVALID_PLAYER_STATE") if casting.resuming => self.load_sound(cx),
            (MEDIA, "LOAD_FAILED" | "INVALID_REQUEST") => self.refused(cx, &payload),
            _ => {}
        }
    }

    fn receiver_status(&mut self, cx: &mut Cx, status: &Json) {
        let Some(casting) = &mut self.casting else { return };
        if let Some(level) = status["volume"]["level"].as_f64() {
            let volume = if status["volume"]["muted"].as_bool() == Some(true) { 0 } else { (level.clamp(0.0, 1.0) * 100.0).round() as u8 };
            if casting.volume.replace(volume) != Some(volume) {
                let now = cx.now();
                let at = if matches!(casting.feed, Feed::Files) { now.position_ms } else { 0 };
                casting.report(cx, now.playing, at);
            }
        }
        let app = status["applications"].as_array().into_iter().flatten().find(|a| a["appId"] == APP);
        let running = app.and_then(|a| Some(App { session: a["sessionId"].as_str()?.to_string(), transport: a["transportId"].as_str()?.to_string() }));
        match (&casting.app, running) {
            (None, Some(app)) => {
                cx.stop_timer(LAUNCH_TIMER);
                if let Err(e) = casting.link.send(CONNECTION, &app.transport, &json!({ "type": "CONNECT" })) {
                    let name = casting.to.name.clone();
                    return self.failed(cx, &name, &e);
                }
                cx.info(&format!("{}: the receiver runs", casting.to.name));
                casting.app = Some(app);
                self.load(cx);
            }
            // Another app took the device, or someone stopped nori's from elsewhere.
            (Some(ours), running) if running.as_ref().is_none_or(|r| r.session != ours.session) => self.lost(cx, "the receiver stopped"),
            _ => {}
        }
    }

    fn media_status(&mut self, cx: &mut Cx, status: &Json, answering: u64) {
        let Some(casting) = &mut self.casting else { return };
        let state = status["playerState"].as_str().unwrap_or_default();
        if let Some(fallback) = &mut casting.fallback {
            if fallback.request != casting.asked {
                casting.fallback = None;
                cx.stop_timer(FALLBACK_TIMER);
            } else if answering == 0 && state == "IDLE" && status["idleReason"].as_str() == Some("ERROR") {
                // An unsolicited IDLE/ERROR arriving right after a fallback switch may belong to
                // the previously failed LOAD; hold it until the fallback answers or a status probe
                // confirms the receiver is idle.
                fallback.error = Some(status.clone());
                return;
            } else if fallback.probed && answering == fallback.request && state == "IDLE" {
                let error = casting.fallback.take().and_then(|f| f.error).unwrap_or_else(|| status.clone());
                cx.stop_timer(FALLBACK_TIMER);
                return self.refused(cx, &error);
            } else if answering == fallback.request || matches!(state, "PLAYING" | "BUFFERING" | "PAUSED") {
                casting.fallback = None;
                cx.stop_timer(FALLBACK_TIMER);
            }
        }
        if let Some(session) = status["mediaSessionId"].as_i64() {
            casting.media = Some(session);
        }
        let at = status["currentTime"].as_f64().map(|s| (s.max(0.0) * 1000.0) as u64);
        if !state.is_empty() {
            casting.state = state.to_string();
        }
        if casting.resuming && matches!(casting.feed, Feed::Sound(_)) {
            match state {
                "PLAYING" => {
                    casting.resuming = false;
                    cx.stop_timer(RESUME_TIMER);
                }
                // The stream it held is gone: not a refusal, it is loaded anew.
                "IDLE" => return self.load_sound(cx),
                _ => {}
            }
        }
        match (&casting.feed, state, status["idleReason"].as_str()) {
            (Feed::Files, "PLAYING" | "BUFFERING", _) => casting.report(cx, true, at.unwrap_or_default()),
            (Feed::Files, "PAUSED", _) => casting.report(cx, false, at.unwrap_or_default()),
            (Feed::Files, "IDLE", Some("FINISHED")) if !casting.track.ended => {
                casting.track.ended = true;
                casting.media = None;
                let length = casting.track.length_ms;
                casting.report(cx, true, length);
                cx.control(Control::Next);
                // nori answers with the next song (`jump`); without one, the queue ended.
                cx.start_timer(END_TIMER, END_MS, false);
            }
            (_, "IDLE", Some("ERROR")) => self.refused(cx, status),
            (Feed::Sound(_), "PLAYING" | "BUFFERING" | "PAUSED", _) => casting.report(cx, cx.now().playing, 0),
            // CANCELLED, INTERRUPTED: what nori loaded next took its place.
            _ => {}
        }
    }

    /// The device couldn't play what it was sent: the other way once (a file it lacks the format of
    /// may play as nori's sound, and nori's stream may be refused where a file plays), else the cast
    /// fails.
    fn refused(&mut self, cx: &mut Cx, said: &Json) {
        let Some(casting) = &mut self.casting else { return };
        let name = casting.to.name.clone();
        cx.info(&format!("{name}: refused what it was sent: {said}"));
        if std::mem::replace(&mut casting.refused_once, true) {
            return self.failed(cx, &name, "it plays neither the file nor nori's sound");
        }
        match casting.feed {
            Feed::Files => self.send_sound_instead(cx),
            Feed::Sound(_) => {
                let index = cx.now().index.filter(|&i| cx.queued(i).is_some_and(|s| cx.has_file(&s)));
                let Some(index) = index else { return self.failed(cx, &name, "it doesn't play nori's sound") };
                if matches!(casting.feed, Feed::Sound(Some(_))) {
                    cx.stop_sound();
                }
                casting.feed = Feed::Files;
                if casting.started.take().is_some() {
                    cx.end_cast();
                }
                let at = cx.now().position_ms;
                self.load_file(cx, index, at);
            }
        }
        if let Some(casting) = &mut self.casting {
            casting.fallback = Some(Fallback { request: casting.asked, error: None, probed: false });
            cx.start_timer(FALLBACK_TIMER, FALLBACK_MS, false);
        }
    }

    fn on_event(&mut self, cx: &mut Cx, event: Event) {
        match event {
            Event::OutputPicker(open) => self.look(cx, open),
            Event::Discovered(service) => self.discovered(cx, &service),
            Event::PlaybackPaused | Event::PlaybackStarted => self.follow(cx),
            Event::Timer(HEARTBEAT_TIMER) => {
                let Some(casting) = &mut self.casting else { return };
                if casting.heard_at.elapsed() >= LOST_AFTER {
                    return self.lost(cx, "it stopped answering");
                }
                let _ = casting.link.send(HEARTBEAT, PLATFORM, &json!({ "type": "PING" }));
            }
            Event::Timer(LAUNCH_TIMER) => {
                if let Some(name) = self.casting.as_ref().filter(|c| c.app.is_none()).map(|c| c.to.name.clone()) {
                    self.failed(cx, &name, "the receiver didn't start");
                }
            }
            Event::Timer(RESUME_TIMER) => {
                if self.casting.as_ref().is_some_and(|c| c.resuming) {
                    if let Some(c) = &self.casting {
                        cx.info(&format!("{}: didn't play on after the pause, loading nori's sound anew", c.to.name));
                    }
                    self.load_sound(cx);
                }
            }
            Event::Timer(END_TIMER) => {
                let Some(casting) = self.casting.as_mut().filter(|c| c.track.ended) else { return };
                // The queue ended there: paused at the end of its last song.
                casting.track.ended = false;
                let length = casting.track.length_ms;
                casting.report(cx, false, length);
            }
            Event::Timer(FALLBACK_TIMER) => {
                let Some(casting) = &mut self.casting else { return };
                let Some(mut fallback) = casting.fallback.take().filter(|f| f.request == casting.asked) else { return };
                let Some(error) = fallback.error.take() else { return };
                if fallback.probed {
                    return self.refused(cx, &error);
                }
                // Before treating the deferred unsolicited IDLE/ERROR as a fallback failure, ask
                // the receiver for its current media status so a slow but healthy fallback survives.
                casting.media(cx, json!({ "type": "GET_STATUS" }));
                casting.fallback = Some(Fallback { request: casting.asked, error: Some(error), probed: true });
                cx.start_timer(FALLBACK_TIMER, FALLBACK_MS, false);
            }
            Event::SettingChanged((key, _)) if key == ORIGINAL => {
                if let Some(to) = self.casting.as_ref().map(|c| c.to.clone()) {
                    self.start(cx, to);
                }
            }
            Event::MediaButton(button) => match button.split_once(':') {
                Some(("jump", index)) => {
                    if let (Ok(index), Some(Feed::Files)) = (index.parse::<u32>(), self.casting.as_ref().map(|c| &c.feed)) {
                        let now = cx.now();
                        self.load_file(cx, index, if now.index == Some(index) { now.position_ms } else { 0 });
                    }
                }
                Some(("seek", ms)) => {
                    let Ok(ms) = ms.parse::<u64>() else { return };
                    let Some(casting) = self.casting.as_mut().filter(|c| matches!(c.feed, Feed::Files)) else { return };
                    match casting.media {
                        Some(_) => casting.control(cx, "SEEK", json!({ "currentTime": ms as f64 / 1000.0 })),
                        // Before the device said what it plays (or after it finished), the song is
                        // loaded again from there.
                        None => {
                            let index = casting.track.index;
                            self.load_file(cx, index, ms);
                        }
                    }
                }
                Some(("volume", percent)) => {
                    if let Ok(p) = percent.parse::<i32>() {
                        self.volume(cx, |_| p);
                    }
                }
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

impl Caster for Chromecast {
    fn on(&mut self, cx: &mut Cx, job: Job) {
        match job {
            Job::Event(event) => self.on_event(cx, event),
            Job::Action(id) => {
                if let Some(to) = id.strip_prefix("cast:").and_then(|id| self.found.iter().find(|d| d.id == id)).cloned() {
                    self.start(cx, to);
                }
            }
            Job::Heard(serial, m) if self.casting.as_ref().is_some_and(|c| c.link.serial == serial) => self.heard(cx, m),
            Job::Closed(serial) if self.casting.as_ref().is_some_and(|c| c.link.serial == serial) => self.lost(cx, "the connection closed"),
            Job::Heard(..) | Job::Closed(_) | Job::Found(_) | Job::Searched(_) => {}
            Job::Quit => cx.browse(KIND, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(host: &str, txt: &[(&str, &str)]) -> Service {
        Service { name: "Chromecast-abc".into(), host: host.into(), port: 8009, txt: txt.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
    }

    #[test]
    fn a_service_is_a_device_by_its_txt() {
        let tv = device(&service("192.168.1.30", &[("id", "abc123"), ("fn", "Living room TV"), ("ca", "463365")])).unwrap();
        assert_eq!(tv, Device { id: "abc123".into(), name: "Living room TV".into(), at: "192.168.1.30:8009".parse().unwrap(), look: CastLook::Tv });
        let speaker = device(&service("fe80::1%3", &[("ca", "2052")])).unwrap();
        assert_eq!((speaker.id.as_str(), speaker.name.as_str(), speaker.look), ("Chromecast-abc", "Chromecast-abc", CastLook::Speaker));
        assert_eq!(speaker.at, SocketAddr::V6(SocketAddrV6::new("fe80::1".parse().unwrap(), 8009, 0, 3)));
        assert_eq!(device(&service("8.8.8.8", &[])), None, "not on this network");
        assert_eq!(device(&service("speaker.local", &[])), None, "a name, not an address");
    }
}
