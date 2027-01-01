//! The lyrics shown for the song heard (`nori_core::lyrics_follow`), looked up while a lyrics view is
//! open. The client says which song is heard and whether a view is open, and draws each
//! [`Said::Lyrics`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use futures_util::future::{AbortHandle, Abortable};
use nori_core::lyrics_follow::{LyricsEnd, LyricsHeard, LyricsNow};
use nori_core::race::{LyricsPick, LyricsShown};
use nori_core::settings_store::Settings;
use nori_core::ItemKey;

use crate::session::{Handle, Parts, Said};

#[derive(Clone, Copy)]
struct Mode {
    auto_sync: bool,
    sweep: bool,
    whole_words: bool,
}

impl Mode {
    fn read(settings: &Settings) -> Self {
        settings.in_effect(|p| Self {
            auto_sync: p.lyrics_auto_sync,
            sweep: p.lyrics_sweep,
            whole_words: p.lyrics_sweep && !p.lyrics_syllables,
        })
    }
}

enum Posting {
    Idle,
    Sending,
    Changed,
}

/// The session's lyrics: what is shown, and whether a view is open.
pub(crate) struct Lyrics {
    heard: LyricsHeard,
    // Restores and plugin overrides reach the host after the preferences have changed.
    mode: parking_lot::Mutex<Mode>,
    posting: parking_lot::Mutex<Posting>,
    viewed: AtomicBool,
    /// The lookup running, for its song: it follows changes from other devices until let go.
    lookup: parking_lot::Mutex<Option<(ItemKey, AbortHandle)>>,
}

impl Lyrics {
    pub(crate) fn new(settings: &Settings) -> Self {
        Self {
            heard: LyricsHeard::default(),
            mode: parking_lot::Mutex::new(Mode::read(settings)),
            posting: parking_lot::Mutex::new(Posting::Idle),
            viewed: AtomicBool::new(false),
            lookup: Default::default(),
        }
    }
}

/// A lookup may keep answering across changes to how the words are drawn.
struct Answers {
    song: ItemKey,
    session: Weak<Parts>,
}

fn display(mut now: LyricsNow, whole_words: bool) -> LyricsNow {
    if whole_words {
        if let LyricsNow::Shown { pick, .. } = &mut now {
            pick.lyrics = nori_core::look::whole_words(std::mem::take(&mut pick.lyrics));
        }
    }
    now
}

impl LyricsShown for Answers {
    fn show(&self, pick: LyricsPick) {
        let Some(session) = self.session.upgrade().map(Handle::of) else { return };
        if session.lyrics.heard.answer(self.song.clone(), pick) {
            session.post_lyrics();
        }
    }
}

impl Handle {
    fn whole_words(&self) -> bool {
        Mode::read(&self.core.session.settings).whole_words
    }

    /// `song` is the one the player shows: what its lyrics view shows now. Later changes come as
    /// [`Said::Lyrics`].
    pub fn lyrics_heard(&self, song: Option<ItemKey>) -> LyricsNow {
        if self.lyrics.lookup.lock().as_ref().is_some_and(|(of, _)| song.as_ref() != Some(of)) {
            self.lyrics_stop();
        }
        let now = self.lyrics.heard.hear(song);
        self.lyrics_fetch();
        display(now, self.whole_words())
    }

    /// A lyrics view opened or closed: the song heard's lyrics are looked up only while one is open,
    /// and the core warms the songs ahead's meanwhile.
    pub fn lyrics_view(&self, open: bool) {
        self.lyrics.viewed.store(open, Ordering::Relaxed);
        self.client.lyrics_view(open);
        if !open {
            self.lyrics_stop();
        }
        if open {
            let client = self.client.clone();
            self.run(async move { client.lyrics_prefetch().await });
            self.lyrics_fetch();
        }
    }

    pub(crate) fn lyrics_settings_changed(&self) {
        let mut mode = self.lyrics.mode.lock();
        let next = Mode::read(&self.core.session.settings);
        let before = std::mem::replace(&mut *mode, next);
        drop(mode);
        if before.auto_sync != next.auto_sync || before.sweep != next.sweep {
            self.lyrics_timing_changed();
        } else if before.whole_words != next.whole_words {
            // Join syllables only on the displayed copy. Keep the lookup and analysis running.
            if matches!(self.lyrics.heard.now(), LyricsNow::Shown { .. }) {
                self.post_lyrics();
            }
        }
    }

    /// A timing switch invalidates the displayed copy and any pending analysis, even
    /// when the panel is closed. Reopening it may reuse the saved model result.
    fn lyrics_timing_changed(&self) {
        let open = self.lyrics.viewed.load(Ordering::Relaxed);
        self.lyrics_view(false);
        self.lyrics.heard.timing_changed();
        if open {
            self.lyrics_view(true);
        }
    }

    /// Looks the song heard's lyrics up again, even if they were found.
    pub fn lyrics_refresh(&self) {
        if let Some(song) = self.lyrics.heard.refresh() {
            self.lyrics_look_up(song);
        }
    }

    /// The lyrics shown a step sooner (`dir` > 0) or later (< 0), or back to the check's timing (0),
    /// kept by the core for those words; they come as [`Said::Lyrics`].
    pub fn lyrics_nudge(&self, dir: i32) {
        let LyricsNow::Shown { song, pick } = self.lyrics.heard.now() else { return };
        let pick = self.core.lyrics_nudge(song.clone(), pick, dir);
        if self.lyrics.heard.retimed(song, pick) {
            self.post_lyrics();
        }
    }

    /// What the lyrics view shows now.
    pub fn lyrics_now(&self) -> LyricsNow {
        display(self.lyrics.heard.now(), self.whole_words())
    }

    // A redraw can arrive while a lookup is sending the old spans. Let that sender
    // post the latest copy last. The client can call back into us while it posts.
    fn post_lyrics(&self) {
        let mut posting = self.lyrics.posting.lock();
        if !matches!(*posting, Posting::Idle) {
            *posting = Posting::Changed;
            return;
        }
        loop {
            *posting = Posting::Sending;
            drop(posting);
            (self.out)(Said::Lyrics(self.lyrics_now()));
            posting = self.lyrics.posting.lock();
            if matches!(*posting, Posting::Sending) {
                *posting = Posting::Idle;
                return;
            }
        }
    }

    fn lyrics_fetch(&self) {
        if !self.lyrics.viewed.load(Ordering::Relaxed) {
            return;
        }
        if let Some(song) = self.lyrics.heard.fetch() {
            self.lyrics_look_up(song);
        }
    }

    fn lyrics_stop(&self) {
        if let Some((_, stop)) = self.lyrics.lookup.lock().take() {
            stop.abort();
        }
    }

    fn lyrics_look_up(&self, song: ItemKey) {
        let (client, session) = (self.client.clone(), self.weak());
        let (stop, stopped) = AbortHandle::new_pair();
        if let Some((_, before)) = self.lyrics.lookup.lock().replace((song.clone(), stop)) {
            before.abort();
        }
        self.run(async move {
            let answers = Arc::new(Answers { song: song.clone(), session: session.clone() });
            let end = match Abortable::new(client.lyrics_for(song.clone(), answers), stopped).await {
                Ok(Ok(_)) => LyricsEnd::Done,
                Ok(Err(_)) => LyricsEnd::Failed,
                Err(_) => LyricsEnd::Stopped,
            };
            let Some(session) = session.upgrade().map(Handle::of) else { return };
            if session.lyrics.heard.ended(song, end).is_some() {
                session.post_lyrics();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use nori_core::lyrics_sources::LyricsOrigin;
    use nori_core::settings::SavedServer;
    use nori_core::{LyricLine, LyricWord};
    use nori_testdir::TempDir;

    use super::*;
    use crate::session::{test_open, Open, Out, Session};

    fn open(dir: &TempDir) -> (Session, mpsc::Receiver<LyricsNow>) {
        open_with(dir, || {})
    }

    fn open_with(dir: &TempDir, before_post: impl Fn() + Send + Sync + 'static) -> (Session, mpsc::Receiver<LyricsNow>) {
        let queue = Arc::new(nori_core::queue::Session::new(Settings::new()));
        queue.settings.open(&crate::db_path(dir.path())).unwrap();
        let profile = SavedServer { id: "own".into(), url: "http://own".into(), user: "ann".into(), ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let out: Out = Arc::new(move |s| {
            if let Said::Lyrics(now) = s {
                before_post();
                let _ = tx.send(now);
            }
        });
        let card = Box::new(nori_engine::wav::WavOutput::new(dir.join("out.wav"), 1.0));
        let s = Session::open(Open { offline: true, out, ..test_open(queue, dir.path(), profile, card) }).unwrap();
        (s, rx)
    }

    #[test]
    fn a_song_heard_is_looked_up_once_a_lyrics_view_opens() {
        let dir = TempDir::new("host-lyrics");
        let (s, rx) = open(&dir);
        assert_eq!(s.lyrics_heard(Some(ItemKey::own("a"))), LyricsNow::Looking { song: ItemKey::own("a") });
        s.lyrics_view(true);
        let now = rx.recv_timeout(nori_testdir::STUCK).expect("the lookup ends");
        assert_eq!(now.song(), Some(&ItemKey::own("a")));
        assert!(!matches!(now, LyricsNow::Looking { .. }), "{now:?}");
        for (name, value) in [("lyricsAutoSync", "false"), ("lyricsSweep", "false"), ("lyricsSweep", "true"), ("lyricsAutoSync", "true")] {
            s.setting(name, value).unwrap();
            let now = rx.recv_timeout(nori_testdir::STUCK).expect("reopens the current song");
            assert_eq!(now.song(), Some(&ItemKey::own("a")));
        }
        s.close();
    }

    fn pick() -> LyricsPick {
        let words = vec![
            LyricWord { start: 0, end: 2, start_ms: 0, end_ms: 200 },
            LyricWord { start: 2, end: 4, start_ms: 200, end_ms: 500 },
        ];
        let line = LyricLine { text: "echo".into(), end_ms: 500, words, ..Default::default() };
        LyricsPick {
            lyrics: nori_core::Lyrics { synced: true, word_timed: true, lines: vec![line], ..Default::default() },
            origin: LyricsOrigin::Server,
        }
    }

    #[test]
    fn a_redraw_during_an_answer_cannot_be_overtaken_by_the_old_spans() {
        let dir = TempDir::new("host-lyrics-redraw");
        let next = Arc::new(parking_lot::Mutex::new(None::<Weak<Parts>>));
        let waiting = next.clone();
        let (s, rx) = open_with(&dir, move || {
            // The client has not posted the answer yet when the setting changes.
            let first = waiting.lock().take();
            if let Some(session) = first {
                Handle::of(session.upgrade().unwrap()).setting("lyricsSweep", "true").unwrap();
            }
        });
        let song = ItemKey::own("a");
        s.lyrics_heard(Some(song.clone()));
        *next.lock() = Some(s.weak());
        Answers { song: song.clone(), session: s.weak() }.show(pick());
        let shown = rx.try_iter().last().unwrap();
        assert_eq!(shown.words_of(&song).unwrap().lyrics.lines[0].words.len(), 1);
        assert_eq!(shown, s.lyrics_now());
        s.close();
    }

    #[test]
    fn switching_highlights_keeps_the_lookup_and_draws_later_answers_in_the_new_mode() {
        let dir = TempDir::new("host-lyrics-display");
        let (s, rx) = open(&dir);
        let song = ItemKey::own("a");
        s.lyrics_heard(Some(song.clone()));
        // Stand in for a lookup still waiting for the song's analysis.
        assert_eq!(s.lyrics.heard.fetch(), Some(song.clone()));
        let (stop, _stopped) = AbortHandle::new_pair();
        *s.lyrics.lookup.lock() = Some((song.clone(), stop.clone()));
        let answers = Answers { song: song.clone(), session: s.weak() };
        s.lyrics_view(true);
        let shown = |pick| LyricsNow::Shown { song: song.clone(), pick };
        let mut raw = pick();
        answers.show(raw.clone());
        assert_eq!(rx.try_recv().unwrap(), shown(raw.clone()));

        s.setting("lyricsSweep", "true").unwrap();
        let mut joined = raw.clone();
        joined.lyrics.lines[0].words = vec![LyricWord { start: 0, end: 4, start_ms: 0, end_ms: 500 }];
        assert_eq!(rx.try_recv().unwrap(), shown(joined.clone()));
        assert_eq!(s.lyrics.heard.now(), shown(raw.clone()));
        raw.lyrics.lines[0].words[0].end_ms = 180;
        raw.lyrics.lines[0].words[1].start_ms = 180;
        answers.show(raw.clone());
        assert_eq!(rx.try_recv().unwrap(), shown(joined.clone()));

        s.lyrics_nudge(1);
        let moved = rx.try_recv().unwrap();
        raw.lyrics.timing = moved.words_of(&song).unwrap().lyrics.timing;
        assert!(matches!(raw.lyrics.timing, nori_core::LyricsTiming::Yours { .. }));
        joined.lyrics.timing = raw.lyrics.timing;
        assert_eq!(moved, shown(joined));

        s.setting("lyricsSweep", "syllables").unwrap();
        assert_eq!(rx.try_recv().unwrap(), shown(raw.clone()));
        assert!(!stop.is_aborted());
        assert_eq!(s.lyrics.heard.fetch(), None);
        s.lyrics_view(false);
        assert!(stop.is_aborted());
        s.lyrics_heard(None);
        assert_eq!(s.lyrics_heard(Some(song.clone())), shown(raw));
        s.close();
    }

    #[test]
    fn overrides_and_restores_use_effective_timing_even_with_the_view_closed() {
        let dir = TempDir::new("host-lyrics-overrides");
        let (s, rx) = open(&dir);
        let song = ItemKey::own("a");
        s.lyrics_heard(Some(song.clone()));
        assert!(s.lyrics.heard.answer(song.clone(), pick()));
        s.lay_overrides(vec![("lyricsSweep".into(), "true".into())]);
        let joined = rx.try_recv().unwrap();
        assert_eq!(joined.words_of(&song).unwrap().lyrics.lines[0].words.len(), 1);
        s.setting("lyricsSweep", "false").unwrap();
        assert_eq!(s.lyrics_now(), joined);
        assert!(rx.try_recv().is_err(), "the override still selects words");
        s.lay_overrides(Vec::new());
        assert_eq!(s.lyrics_now(), LyricsNow::Looking { song: song.clone() });

        s.setting("lyricsSweep", "true").unwrap();
        assert!(s.lyrics.heard.answer(song.clone(), pick()));
        let settings = &s.core.session.settings;
        s.backup_restored(&settings.edit_by_name("lyricsSweep", "syllables").unwrap());
        assert_eq!(rx.try_recv().unwrap(), LyricsNow::Shown { song: song.clone(), pick: pick() });
        s.backup_restored(&settings.edit_by_name("lyricsAutoSync", "false").unwrap());
        assert_eq!(s.lyrics_now(), LyricsNow::Looking { song });
        s.close();
    }
}
