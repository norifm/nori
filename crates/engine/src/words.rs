//! Songs heard for the words of their lyrics (nori-core words.rs): decoded whole, once all of one is on this device, on a
//! lowest-priority thread that lives while a song is there to be heard. The network is loaded with it and goes with it.
//! A song that is not there yet is looked for again when one arrives ([`Measurer::arrived`]), never by polling.

use std::sync::{Arc, LazyLock};

use nori_core::words::{Ear, Wanted};
use nori_core::Core;
use nori_player::automix::neural::{LetterListener, LetterModel};
use symphonia::core::io::MediaSource;

use crate::core::Measurer;

/// Whether the thread runs, and whether it has seen the latest news.
#[derive(Default)]
pub(crate) struct Listening {
    running: bool,
    news: bool,
}

impl Ear for Measurer {
    fn listen(self: Arc<Self>) {
        if self.analyses.client().is_none_or(|c| !c.core().words_wait()) {
            return;
        }
        let mut words = self.words.lock();
        words.news = true;
        if std::mem::replace(&mut words.running, true) {
            return;
        }
        drop(words);
        let me = self.clone();
        if std::thread::Builder::new().name("nori-words".into()).spawn(move || me.hear_all()).is_err() {
            self.words.lock().running = false;
        }
    }
}

impl Measurer {
    /// The profile's lyrics get their words from here.
    pub(crate) fn hears(self: &Arc<Self>) {
        if let Some(client) = self.analyses.client() {
            let me: Arc<dyn Ear> = self.clone();
            client.core().heard_by(Arc::downgrade(&me));
        }
    }

    /// Whether a song is heard for its words right now.
    pub fn hearing(&self) -> bool {
        self.words.lock().running
    }

    fn hear_all(&self) {
        crate::arriving::lower_priority();
        let model = LazyLock::new(|| Arc::new(LetterModel::bundled()));
        loop {
            {
                let mut words = self.words.lock();
                if !std::mem::take(&mut words.news) {
                    words.running = false;
                    break;
                }
            }
            let Some(client) = self.analyses.client() else { continue };
            let core = client.core();
            for wanted in core.words_wanted() {
                if core.words_too_long(&wanted) {
                    core.words_failed(&wanted);
                    continue;
                }
                let heard = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let Some((song, hint)) = self.on_device(&client, &wanted.song) else { return };
                    let cpu = crate::arriving::thread_cpu_ms();
                    hear(core, &wanted, &model, song, hint.as_deref());
                    if let (Some(a), Some(b)) = (cpu, crate::arriving::thread_cpu_ms()) {
                        nori_core::alog::info(&format!("hearing the words of {} took {} ms of CPU", wanted.song, b.saturating_sub(a)));
                    }
                }));
                if let Err(p) = heard {
                    nori_core::alog::info(&format!("hearing the words of {}: {}", wanted.song, crate::panic_words(&*p)));
                    core.words_failed(&wanted);
                }
            }
        }
        drop(model);
        crate::arriving::give_memory_back();
    }
}

/// Hears `song` for `wanted` and tells the core, unless nobody waits any more before its end.
fn hear(core: &Core, wanted: &Wanted, model: &Arc<LetterModel>, song: Box<dyn MediaSource>, hint: Option<&str>) {
    let mut listener = None;
    let mut left = false;
    let whole = crate::demux::decode_whole(song, hint, |rate, channels, samples| {
        left = !core.words_awaited(wanted);
        if !left {
            listener.get_or_insert_with(|| LetterListener::new(model.clone(), rate, channels)).feed(samples);
        }
        !left
    });
    if left {
        return;
    }
    match listener.filter(|_| matches!(whole, Ok(true))) {
        Some(listener) => core.words_heard(wanted, &listener.finish()),
        None => {
            nori_core::alog::info(&format!("the words of {}: not decoded to its end", wanted.song));
            core.words_failed(wanted);
        }
    }
}
