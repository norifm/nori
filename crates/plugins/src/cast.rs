//! The LAN and casting interfaces a plugin calls (`discovery`, `lan-serve`, `media`, `audio-out`,
//! `cast`), over the host's [`Lan`](crate::lan::Lan), and what a client hands the plugins of them.

use std::sync::{Arc, Weak};

use wasmtime::component::Resource;

use crate::lan::{Cast, CastButton, CastKind, CastLook, CastTarget};
use crate::runtime::nori::plugin::{audio_out, cast, discovery, lan_serve, media};
use crate::runtime::points::hooks::Event;
use crate::runtime::{types, Host};
use crate::deep::Deep;
use crate::sink::{Encoding, Sink};
use crate::sockets::{error, Tcp};
use crate::manifest::Hook;
use crate::Plugins;

/// A stream resolved on demand for a song whose URL isn't fixed ahead of time (a provider plugin's
/// song, such as YouTube Music).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStream {
    pub url: String,
    /// When set, each ranged fetch asks for at most this many bytes (for servers that throttle long
    /// ranges, such as YouTube).
    pub part: Option<u64>,
    /// Audio MIME type inferred from the resolved stream, when known (e.g. `audio/webm`, `audio/mp4`).
    pub content_type: Option<String>,
}

/// What makes a song's URLs for another device: the open profile.
pub trait Media: Send + Sync {
    /// Song `id`'s stream at its own quality.
    fn stream_url(&self, id: &str) -> Option<String>;
    fn cover_url(&self, id: &str, size: u32) -> Option<String>;
    /// Song `id`'s file on this device, opened, when it plays from one (a local profile's song): nori
    /// serves it to the device itself.
    fn file(&self, _id: &str) -> Option<Box<dyn SongBytes>> {
        None
    }
    /// Whether `id` has a stream that can be resolved on demand (a provider plugin's song). Checking
    /// this must not perform network I/O or publish a proxy URL.
    fn has_resolved_stream(&self, _id: &str) -> bool {
        false
    }
    /// Resolves `id`'s stream URL when it has no fixed HTTP URL (a provider plugin's song).
    fn resolve_stream(&self, _id: &str) -> Option<ResolvedStream> {
        None
    }
    /// Marks `id`'s resolved stream URL as refused (e.g. HTTP 401/403 / expired), so the next
    /// [`Media::resolve_stream`] call fetches a fresh URL.
    fn stream_refused(&self, _id: &str) {}
}

/// A song file's bytes, read from anywhere in it.
pub trait SongBytes: std::io::Read + std::io::Seek + Send {}

impl<T: std::io::Read + std::io::Seek + Send> SongBytes for T {}

/// Where nori's music plays while a plugin casts it.
pub enum Card {
    /// Its audio is pumped into this sink instead of the device's own output.
    Sink(Arc<Sink>),
    /// On the device's own output again.
    Here,
    /// The cast's device plays the songs itself: the player here lets its output go and keeps the
    /// queue for it (nori_engine's `play_elsewhere`); whether it plays and where in the song, as it
    /// last said (None: not said yet).
    Elsewhere { playing: Option<bool>, position_ms: Option<u64> },
    /// The cast whose device played the songs ended: the music plays on here from where it was there.
    Back,
}

/// What a client does with each [`Card`]: its engine's.
pub type Cards = Box<dyn Fn(Card) + Send + Sync>;

/// A service mDNS found.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Service {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub txt: Vec<TxtEntry>,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct TxtEntry {
    pub key: String,
    pub value: String,
}

fn needs_lan(h: &Host) -> Result<(), types::Error> {
    if h.manifest.lan() {
        Ok(())
    } else {
        Err(error(types::ErrorKind::Refused, "needs lan"))
    }
}

impl discovery::Host for Host {
    fn browse(&mut self, kind: String) {
        match needs_lan(self) {
            Ok(()) => self.lan.browse(&self.id, &kind),
            Err(e) => nori_model::alog::info(&format!("plugin {}: no browsing: {}", self.id, e.detail)),
        }
    }

    fn stop(&mut self, kind: String) {
        self.lan.stop_browsing(&self.id, &kind);
    }
}

impl lan_serve::Host for Host {
    fn base(&mut self) -> Option<String> {
        self.lan.base().map(|b| format!("{b}/p/{}", self.id))
    }

    fn open(&mut self) {
        match needs_lan(self) {
            Ok(()) => self.lan.serve(&self.id, true),
            Err(e) => nori_model::alog::info(&format!("plugin {}: no door: {}", self.id, e.detail)),
        }
    }

    fn close(&mut self) {
        self.lan.serve(&self.id, false);
    }
}

impl Host {
    fn reachable_url(&self, url: String) -> Result<String, types::Error> {
        self.lan.reachable_url(&self.id, url).map_err(|(kind, why)| error(kind, why))
    }

    fn media(&self) -> Result<Arc<dyn Media>, types::Error> {
        self.lan.media().ok_or_else(|| error(types::ErrorKind::Unsupported, "no profile open"))
    }
}

impl media::Host for Host {
    fn stream_url(&mut self, id: String) -> Result<String, types::Error> {
        let url = self.media()?.stream_url(&id).ok_or_else(|| error(types::ErrorKind::NotFound, format!("no stream for {id}")))?;
        self.reachable_url(url)
    }

    fn cover_url(&mut self, id: String, size: u32) -> Result<String, types::Error> {
        let url = self.media()?.cover_url(&id, size).ok_or_else(|| error(types::ErrorKind::NotFound, format!("no cover for {id}")))?;
        self.reachable_url(url)
    }
}

fn encoding(e: audio_out::Encoding) -> Encoding {
    match e {
        audio_out::Encoding::Pcm16 => Encoding::Pcm16,
        audio_out::Encoding::Wav => Encoding::Wav,
        audio_out::Encoding::Flac => Encoding::Flac,
    }
}

impl audio_out::Host for Host {
    fn to_socket(&mut self, socket: Resource<Tcp>, e: audio_out::Encoding, rate: Option<u32>, channels: Option<u8>, pace: audio_out::Pace) -> Result<(), types::Error> {
        if rate.is_some_and(|r| !(8_000..=192_000).contains(&r)) || channels.is_some_and(|c| !(1..=8).contains(&c)) {
            return Err(error(types::ErrorKind::Refused, format!("{rate:?} Hz, {channels:?} channels")));
        }
        let tcp = self.table.get(&socket).map_err(|e| error(types::ErrorKind::Other, e.to_string()))?;
        let plain = tcp.plain().ok_or_else(|| error(types::ErrorKind::Unsupported, "audio over TLS"))?;
        let stream = plain.try_clone().map_err(|e| error(types::ErrorKind::Network, e.to_string()))?;
        let sink = match pace {
            audio_out::Pace::RealTime => Sink::to_socket(encoding(e), stream, rate, channels),
            audio_out::Pace::Deep(depth_ms) => Sink::deep(Deep::connect(stream, depth_ms, self.lan.waits().caps).map_err(|e| error(types::ErrorKind::Network, e))?, rate, channels),
        };
        self.lan.pump_sink(&self.id, Arc::new(sink));
        Ok(())
    }

    fn serve(&mut self, e: audio_out::Encoding) -> Result<String, types::Error> {
        needs_lan(self)?;
        self.lan.serve_sink(&self.id, Arc::new(Sink::served(encoding(e)))).ok_or_else(|| error(types::ErrorKind::Network, "not on a LAN"))
    }

    fn set_latency(&mut self, ms: u32) {
        self.lan.sink_latency(&self.id, ms);
    }

    fn stop(&mut self) {
        self.lan.stop_sink(&self.id);
    }
}

impl cast::Host for Host {
    fn show_as(&mut self, id: String, look: cast::Look) {
        let look = match look {
            cast::Look::Speaker => CastLook::Speaker,
            cast::Look::Headphones => CastLook::Headphones,
            cast::Look::Phone => CastLook::Phone,
            cast::Look::Tv => CastLook::Tv,
        };
        self.lan.show_as(&self.id, id, look);
    }

    fn offer(&mut self, targets: Vec<cast::Target>) {
        self.lan.offer(&self.id, targets.into_iter().map(|t| (t.id, t.name)).collect());
    }

    fn start(&mut self, kind: cast::Kind, device_name: String) {
        let kind = match kind {
            cast::Kind::Sink => CastKind::Sink,
            cast::Kind::Target => CastKind::Target,
        };
        self.lan.start_cast(&self.id, kind, device_name, None);
    }

    fn report(&mut self, playing: bool, position_ms: u64, volume: Option<u8>) {
        self.lan.report_cast(&self.id, playing, Some(position_ms), volume.map(|v| v.min(100)));
    }

    fn end(&mut self) {
        self.lan.end_cast(&self.id);
    }
}

impl Plugins {
    /// What makes songs' URLs for plugins (`media`): the open profile; held weakly.
    pub fn set_media(&self, media: Weak<dyn Media>) {
        self.lan.set_media(Some(media));
    }

    /// What a volume key changes a cast's volume by, of 100: the user's setting.
    pub(crate) fn cast_volume_step(&self) -> i32 {
        match self.side.stored("castVolumeStep") {
            Some(crate::Value::Level(step)) => (step.round() as i32).clamp(1, 100),
            _ => 5,
        }
    }

    /// Where nori's audio goes while a plugin casts it ([`Cards`]); the client's engine.
    pub fn set_cards(&self, cards: Cards) {
        self.lan.set_cards(cards);
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Plugins {
    /// mDNS found `service` while browsing `kind`: the plugins that browse it hear of it.
    pub fn discovered(&self, kind: String, service: Service) {
        for id in self.lan.browsers(&kind) {
            let s = types::Service { name: service.name.clone(), host: service.host.clone(), port: service.port, txt: service.txt.iter().map(|t| (t.key.clone(), t.value.clone())).collect() };
            self.tell_one(&id, Event::Discovered(s));
        }
    }

    /// The cast running, for the output picker and the platform's session.
    pub fn cast(&self) -> Option<Cast> {
        self.lan.cast()
    }

    /// A key or control for the cast running (the volume keys, another output picked): its plugin
    /// hears it. Whether a cast runs to take it.
    pub fn cast_button(&self, button: CastButton) -> bool {
        let Some(c) = self.lan.cast() else { return false };
        // A deep sink's volume is nori's to send.
        let step = match button {
            CastButton::VolumeUp => self.cast_volume_step() as i16,
            CastButton::VolumeDown => -(self.cast_volume_step() as i16),
            CastButton::Stop => 0,
        };
        if step != 0 && self.lan.deep_volume((c.volume.unwrap_or(50) as i16 + step).clamp(0, 100) as u8) {
            return true;
        }
        self.tell_one(&c.plugin, Event::MediaButton(button.name().to_string()));
        true
    }

    /// The cast's volume, of 100, as a slider sets it: a deep sink takes it as it is, a plugin's own
    /// device hears it as `volume:<percent>` (a step toward it would put the slider back a step from
    /// where it was let go). Whether a cast runs to take it.
    pub fn cast_volume(&self, percent: u8) -> bool {
        let Some(c) = self.lan.cast() else { return false };
        let percent = percent.min(100);
        if self.lan.deep_volume(percent) {
            return true;
        }
        if c.volume.is_some_and(|v| v != percent) {
            self.tell_one(&c.plugin, Event::MediaButton(format!("volume:{percent}")));
        }
        true
    }

    /// The devices plugins can cast to now, for a client's devices list.
    pub fn cast_targets(&self) -> Vec<CastTarget> {
        self.lan.targets()
    }

    /// Casts to `target`, as the plugin offering it does.
    pub fn cast_to(&self, target: CastTarget) {
        self.lan.pick_target(&target.plugin, &target.id);
        self.act(target.plugin, format!("cast:{}", target.id));
    }

    /// Whether a plugin looks for devices while the devices list is open: it opens even with nothing
    /// else on it, for what they find.
    pub fn finds_outputs(&self) -> bool {
        self.hears(Hook::OutputPicker)
    }
}
