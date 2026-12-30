//! The player for platforms without one (desktop, terminal): songs loaded in bursts, demuxed, decoded,
//! run through the sound chain and transition engine, and pulled by a sound card. A client provides an
//! [`AudioOutput`] (or `nori-output-cpal`) and a [`Library`] (with a [`ByteSource`] for HTTP), drives
//! an [`Engine`] and follows its [`Event`]s. Playback is `nori_player::pipeline`, shared with Android.

pub mod ahead;
mod apart;
pub mod arriving;
#[cfg(feature = "plugins")]
pub mod cast;
pub mod clock;
mod cores;
pub mod demux;
mod flac;
mod fragment;
mod engine;
pub mod library;
mod mpeg;
mod mp4;
pub mod offload;
pub mod output;
pub mod pieces;
pub mod source;
mod span;
pub mod store;
pub mod wav;
pub mod watch;
mod webm;

#[cfg(feature = "core")]
pub mod core;
#[cfg(feature = "core")]
mod hls;
#[cfg(feature = "core")]
pub mod processing;
#[cfg(feature = "neural-beats")]
mod words;
#[cfg(feature = "core")]
pub mod words_elsewhere;

#[cfg(test)]
mod no_alloc;
#[cfg(feature = "testing")]
pub mod testing;

pub use clock::{Clock, Monotonic};
/// The clock music plays by, which a [`Status`] place runs on by (its `at`) and the engine's own clock reads.
pub use nori_time::{music_us, Moment};
#[cfg(feature = "plugins")]
pub use engine::receiver;
pub use engine::{run_ms, runs, Config, Driven, Engine, Event, Followed, FocusRequest, Lead, OutputFacts, Path, Settings, State, Status, Woken, REMAKE_LEAD_MS};
pub use offload::{Coded, Coding, OffloadOutput, OnCpu, Support};
pub use fragment::Entry;
pub use library::{FromSecond, Library, Located, Source, Sources};
pub use nori_player::decode::Platform;
pub use nori_player::pipeline::{App, Queue, Sound};
pub use nori_player::types::{MixMarks, MixSpan};
pub use output::{Beside, AudioOutput, Device, Direct, DeviceWatch, Feed, Heard, OutputFormat, OutputKind};
pub use source::{answer_span, Announced, Body, ByteSource, Cancel, Fetching, Filling, Held, Loader, Next, OpenError, Tuning, Waits, Window};
pub use store::{CacheOrder, Store};
pub use wav::WavOutput;

/// A panic's message.
pub(crate) fn panic_words(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "a panic with no message".into())
}

/// A client-owned playlist shared with the engine: edit it, then call [`Engine::queue_changed`].
#[derive(Clone, Default)]
pub struct SharedQueue(pub std::sync::Arc<parking_lot::Mutex<nori_player::playlist::Playlist>>);

impl Queue for SharedQueue {
    fn read<R>(&self, f: impl FnOnce(&nori_player::playlist::Playlist) -> R) -> R {
        f(&self.0.lock())
    }

    fn moved_to(&mut self, index: usize) {
        self.0.lock().moved_to(index);
    }
}
