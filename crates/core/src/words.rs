//! Lyrics get their times checked or supplied by the song itself: someone who has all of it on this device hears where each
//! word is sung (nori-engine words.rs) and nori-lyrics' place.rs puts the words there. Only lyrics on a screen ask, and what
//! came of it is kept with the lookups' answers.

use std::sync::{Arc, Weak};

use nori_lyrics::formats::{from_cache, to_cache};
use nori_model::{Lyrics, LyricsTiming};
use nori_player::automix::sung::Sung;
use parking_lot::Mutex;

use crate::race::CACHE_PREFIX;
use crate::{Core, ItemKey};

/// Both placements and misses depend on the weights and alignment rules, so a new version hears every song again.
/// Add the version it replaces to [`EARLIER`] if that was released.
const VERSION: u32 = 11;

/// Released versions with the same key and encoding, newest first. Version 1 had its own ([`Core::words_before`]).
const EARLIER: [u32; 1] = [2];

/// Hears songs for their lyrics.
pub trait Ear: Send + Sync {
    /// Something is wanted ([`Core::words_wanted`]), or no longer.
    fn listen(self: Arc<Self>);
}

/// Longer songs are not heard: a set or a book has no lyrics worth its minutes of work.
const LONGEST_S: u32 = 20 * 60;

/// Lyrics that wait for their words, and the song they are sung in.
#[derive(Debug, Clone)]
pub struct Wanted {
    pub song: ItemKey,
    /// On the song's own clock.
    lyrics: Lyrics,
    key: String,
}

impl PartialEq for Wanted {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Wanted {
    /// Encoded lyrics for the web worker that places the words.
    pub fn encoded(&self) -> Option<Vec<u8>> {
        to_cache(&self.lyrics).ok()
    }
}

#[derive(Default)]
pub(crate) struct Words {
    asked: Mutex<Asked>,
    ear: Mutex<Option<Weak<dyn Ear>>>,
    /// Told when a song was heard, or could not be.
    answered: nori_tasks::Notify,
}

#[derive(Default)]
struct Asked {
    /// Whether a lyrics view is open: a widget that shows a line is not worth a song's work.
    view: bool,
    /// One for each screen that waits, told apart by the number.
    waiting: Vec<(u64, Wanted)>,
    number: u64,
    /// Lyrics whose song could not be heard, which another try would not change.
    failed: Vec<String>,
}

impl Asked {
    fn wanted(&self) -> &[(u64, Wanted)] {
        if self.view { &self.waiting } else { &[] }
    }
}

/// A screen that waits. It no longer does once this is dropped.
struct Waiting<'a> {
    words: &'a Words,
    number: u64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.words.asked.lock().waiting.retain(|(n, _)| *n != self.number);
    }
}

/// What is kept replaces the lyrics, so the key covers every stored field.
fn key(song: &ItemKey, lyrics: &Lyrics) -> Option<String> {
    Some(key_of(VERSION, song, &to_cache(lyrics).ok()?))
}

fn key_of(version: u32, song: &ItemKey, encoded: &[u8]) -> String {
    format!("{CACHE_PREFIX}WORDS{version}|{}|{:016x}", song.text(), fingerprint(encoded))
}

/// `kept`, the words placed for `lyrics`, as they are shown; None for a damaged row.
fn chart(lyrics: &Lyrics, kept: Lyrics) -> Option<Lyrics> {
    let timing = if lyrics.word_timed { lyrics.timing } else { LyricsTiming::Automatic { ms: 0 } };
    (kept.synced && kept.word_timed && !kept.lines.is_empty()).then_some(Lyrics { timing, ..kept })
}

fn fingerprint(bytes: &[u8]) -> u64 {
    // FNV-1a.
    bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
}

impl Core {
    pub(crate) fn sync_lyrics(&self) -> bool {
        self.session.settings.in_effect(|p| p.lyrics_auto_sync)
    }

    /// Local corrections assume the supplied marks are on the recording's clock.
    /// Never stack them with a listener's adjustment or a separate whole-song shift.
    pub(crate) fn align_lyrics(&self, lyrics: &Lyrics) -> bool {
        self.sync_lyrics() && !matches!(lyrics.timing, LyricsTiming::Yours { .. })
            && (!lyrics.word_timed || (lyrics.timing.offset_ms() == 0 && lyrics.timing != LyricsTiming::DoesNotFit))
    }

    /// Songs are heard by `ear` from now on.
    pub fn heard_by(&self, ear: Weak<dyn Ear>) {
        *self.words.ear.lock() = Some(ear);
    }

    /// A lyrics view opened or closed. Songs are only heard while one is open.
    pub(crate) fn words_view(&self, open: bool) {
        let was = std::mem::replace(&mut self.words.asked.lock().view, open);
        if open && !was {
            if let Some(ear) = self.words_ear() {
                ear.listen();
            }
        }
        if open != was {
            self.session.lyrics_viewed(open);
        }
    }

    fn words_ear(&self) -> Option<Arc<dyn Ear>> {
        self.words.ear.lock().as_ref().and_then(Weak::upgrade)
    }

    /// Whether any lyrics on a screen want their words.
    pub fn words_wait(&self) -> bool {
        self.sync_lyrics() && !self.words.asked.lock().wanted().is_empty()
    }

    /// Lyrics that want their words, each once.
    pub fn words_wanted(&self) -> Vec<Wanted> {
        if !self.sync_lyrics() { return Vec::new(); }
        let mut out: Vec<Wanted> = Vec::new();
        for (_, w) in self.words.asked.lock().wanted() {
            if !out.contains(w) {
                out.push(w.clone());
            }
        }
        out
    }

    /// Whether `wanted` still is.
    pub fn words_awaited(&self, wanted: &Wanted) -> bool {
        self.sync_lyrics() && self.words.asked.lock().wanted().iter().any(|(_, w)| w == wanted)
    }

    /// Whether the song of `wanted` is one nobody should hear.
    pub fn words_too_long(&self, wanted: &Wanted) -> bool {
        self.session.song(&wanted.song).is_some_and(|s| s.duration > LONGEST_S)
    }

    /// The song of `wanted` was heard.
    pub fn words_heard(&self, wanted: &Wanted, sung: &Sung) {
        match nori_lyrics::place::placed(&wanted.lyrics, sung).as_ref().map(to_cache).transpose() {
            Ok(placed) => self.words_found(wanted, placed.unwrap_or_default()),
            Err(_) => self.words_failed(wanted),
        }
    }

    /// `placed` is [`Wanted::encoded`] with its words where they are sung, empty when nothing should change.
    pub fn words_found(&self, wanted: &Wanted, placed: Vec<u8>) {
        crate::alog::info(&format!("lyrics: the words of {} {}", wanted.song, if placed.is_empty() { "keep their original timing" } else { "are where they are sung" }));
        let _ = self.cache_put(wanted.key.clone(), placed);
        self.words_answered(wanted);
    }

    /// The song of `wanted` cannot be heard.
    pub fn words_failed(&self, wanted: &Wanted) {
        self.words.asked.lock().failed.push(wanted.key.clone());
        self.words_answered(wanted);
    }

    fn words_answered(&self, wanted: &Wanted) {
        self.words.asked.lock().waiting.retain(|(_, w)| w != wanted);
        self.words.answered.notify();
    }

    /// What hearing `song` gave for these `lyrics`: with their words timed, or none when the source should stand. None
    /// when it was not heard for them.
    pub(crate) fn words_kept(&self, song: &ItemKey, lyrics: &Lyrics) -> Option<Option<Lyrics>> {
        if !self.align_lyrics(lyrics) {
            return None;
        }
        self.placed_words(lyrics, &key(song, lyrics)?)
    }

    fn placed_words(&self, lyrics: &Lyrics, key: &str) -> Option<Option<Lyrics>> {
        let kept = self.cache_get(key.to_owned()).ok()??;
        if kept.is_empty() {
            return Some(None);
        }
        chart(lyrics, from_cache(&kept).ok()?).map(Some)
    }

    /// The words earlier versions found for `lyrics`, newest first. They stand in until this version finds its own, and
    /// do not keep the song from being heard. Their misses say nothing about this version.
    pub(crate) fn words_before(&self, song: &ItemKey, lyrics: &Lyrics) -> Vec<Lyrics> {
        if !self.align_lyrics(lyrics) {
            return Vec::new();
        }
        let Ok(encoded) = to_cache(lyrics) else { return Vec::new() };
        let read = |key: String| self.cache_get(key).ok().flatten();
        let mut found: Vec<Lyrics> = EARLIER.iter()
            .filter_map(|&version| chart(lyrics, from_cache(&read(key_of(version, song, &encoded))?).ok()?))
            .collect();
        found.extend(self.words_from_json(song, lyrics));
        found
    }

    /// Version 1 kept JSON and hashed it for the key, which is only worth doing for a song that has such a row.
    fn words_from_json(&self, song: &ItemKey, lyrics: &Lyrics) -> Option<Lyrics> {
        const MARK: &[u8] = b"nori-lyrics-1\n";
        let prefix = format!("{CACHE_PREFIX}WORDS1|{}|", song.text());
        let any = self.db.lock()
            .prepare_cached("SELECT 1 FROM cache WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff' LIMIT 1").ok()?
            .exists([&prefix]).ok()?;
        if !any {
            return None;
        }
        let mut input = MARK.to_vec();
        serde_json::to_writer(&mut input, lyrics).ok()?;
        let kept = self.cache_get(key_of(1, song, &input)).ok()??;
        chart(lyrics, serde_json::from_slice(kept.strip_prefix(MARK)?).ok()?)
    }

    /// Ready once `song` was heard for `lyrics`, at once when it was before or nobody can. Until then it must be on this
    /// device whole, which may take as long as the song.
    pub(crate) async fn words_asked(&self, song: &ItemKey, lyrics: &Lyrics) {
        let Some(ear) = self.words_ear() else { return };
        if !self.align_lyrics(lyrics) || !crate::queue::analysable(&song.id) || !nori_lyrics::place::can_place(lyrics) {
            return;
        }
        let Some(key) = key(song, lyrics) else { return };
        if self.placed_words(lyrics, &key).is_some() {
            return;
        }
        let wanted = Wanted { song: song.clone(), lyrics: nori_lyrics::place::on_time(lyrics), key };
        let waiting = {
            let mut asked = self.words.asked.lock();
            if asked.failed.contains(&wanted.key) {
                return;
            }
            asked.number += 1;
            let number = asked.number;
            asked.waiting.push((number, wanted.clone()));
            Waiting { words: &self.words, number }
        };
        ear.listen();
        self.words.answered.until(|| self.words.asked.lock().waiting.iter().all(|(_, w)| *w != wanted)).await;
        drop(waiting);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use nori_player::automix::sung::{KINDS, LETTERS, RATE};

    use super::*;
    use crate::client::tests::{block, client, Fake};
    use crate::client::{Client, NetProfile};
    use crate::race::{LyricsPick, LyricsShown};
    use crate::Song;

    pub(crate) const LINES: [(f64, &str); 4] = [
        (5., "I walked along the river bend"),
        (9., "my shadow was my only friend"),
        (30., "the morning found me far from home"),
        (34., "a thousand miles of dust alone"),
    ];

    /// `lines` sung at their seconds, their words half a second apart.
    pub(crate) fn heard(lines: &[(f64, &str)]) -> Sung {
        let mut letters = vec![[-6f32; KINDS]; (45. * RATE) as usize / 2 * 2];
        letters.iter_mut().for_each(|row| row[0] = -0.05);
        let mut events = vec![[-5f32; 2]; letters.len() / 2];
        for (at, text) in lines {
            for (k, word) in text.to_lowercase().split(' ').enumerate() {
                let first = ((at + 0.5 * k as f64) * RATE).round() as usize;
                events[first / 2..first / 2 + 20].iter_mut().for_each(|e| e[0] = 5.);
                events[first / 2][1] = 5.;
                for (n, letter) in std::iter::once(' ').chain(word.chars()).enumerate() {
                    let row = &mut letters[first + 5 * n];
                    row[0] = -5.;
                    row[LETTERS.find(letter).unwrap()] = -0.1;
                }
            }
        }
        Sung { letters, events, ..Default::default() }
    }

    /// Is told that something is wanted, and hears nothing by itself.
    #[derive(Default)]
    struct Told(Mutex<usize>);

    impl Ear for Told {
        fn listen(self: Arc<Self>) {
            *self.0.lock() += 1;
        }
    }

    #[derive(Default)]
    struct Seen(Mutex<Vec<LyricsPick>>);

    impl LyricsShown for Seen {
        fn show(&self, pick: LyricsPick) {
            self.0.lock().push(pick);
        }
    }

    impl Seen {
        fn last(&self) -> Lyrics {
            self.0.lock().last().expect("lyrics shown").lyrics.clone()
        }
    }

    /// Song `id` and what the server says are its lyrics: `lines`, each at its second and `late` ms.
    fn on_server(c: &Client, fake: &Fake, id: &str, late: i64) -> ItemKey {
        let lines: Vec<String> = LINES.iter().map(|(at, text)| format!(r#"{{"start":{},"value":"{text}"}}"#, (at * 1000.) as i64 + late)).collect();
        fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","lyricsList":{{"structuredLyrics":[{{"synced":true,"line":[{}]}}]}}}}}}"#, lines.join(",")));
        c.core.session.register(vec![Song { id: id.into(), title: "River".into(), duration: 45, ..Default::default() }]);
        ItemKey::own(id)
    }

    fn setup() -> (Arc<Client>, Arc<Fake>, Arc<Told>) {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.lyrics_view(true);
        let ear = Arc::new(Told::default());
        let known: Arc<dyn Ear> = ear.clone();
        c.core.heard_by(Arc::downgrade(&known));
        (c, fake, ear)
    }

    fn poll<F: Future>(f: std::pin::Pin<&mut F>) -> Poll<F::Output> {
        f.poll(&mut Context::from_waker(Waker::noop()))
    }

    /// Lines shown at once, their words once the song was heard, and both at once the next time.
    #[test]
    fn a_view_gets_the_words_once_the_song_is_heard() {
        let (c, fake, ear) = setup();
        let id = on_server(&c, &fake, "a", 700);
        let seen = Arc::new(Seen::default());
        let mut view = pin!(c.lyrics_for(id.clone(), seen.clone()));
        assert!(poll(view.as_mut()).is_pending(), "waits for its words");
        assert!(!seen.last().word_timed, "the lines are there meanwhile");
        assert_eq!(*ear.0.lock(), 1);

        let wanted = c.core.words_wanted();
        assert_eq!(wanted.iter().map(|w| &w.song).collect::<Vec<_>>(), [&id]);
        c.core.words_heard(&wanted[0], &heard(&LINES));
        let _ = poll(view.as_mut());
        let placed = seen.last();
        assert!(placed.word_timed);
        assert!((placed.lines[0].words[1].start_ms - 5500).abs() < 100, "where it is sung, not where the lines said: {}", placed.lines[0].words[1].start_ms);
        assert!(c.core.words_wanted().is_empty(), "nothing is wanted twice");

        let again = Arc::new(Seen::default());
        let mut view = pin!(c.lyrics_for(id, again.clone()));
        let _ = poll(view.as_mut());
        assert_eq!(again.0.lock().iter().map(|p| p.lyrics.word_timed).collect::<Vec<_>>(), [true], "kept: shown so from the first");
        assert_eq!(*ear.0.lock(), 1, "and not heard again");

        c.settings().open("").unwrap();
        for enabled in [false, true] {
            c.settings().edit_by_name("lyricsAutoSync", &enabled.to_string()).unwrap();
            let shown = Arc::new(Seen::default());
            let _ = poll(pin!(c.lyrics_for(wanted[0].song.clone(), shown.clone())));
            assert_eq!(shown.last().word_timed, enabled);
            assert_eq!(*ear.0.lock(), 1, "switching never reruns the model");
        }

        c.core.cache_put(wanted[0].key.clone(), br#"{"lines":"#.to_vec()).unwrap();
        assert!(c.core.words_kept(&wanted[0].song, &wanted[0].lyrics).is_none(), "damaged: as if never kept");
    }

    #[test]
    fn supplied_words_are_checked_once_per_version_even_when_nothing_moves() {
        let (c, fake, ear) = setup();
        let id = on_server(&c, &fake, "a", 0);
        let voice = heard(&LINES);
        let text = nori_lyrics::formats::from_lines(true, LINES.iter().map(|(s, l)| ((*s * 1000.) as i64, l.to_string())).collect());
        let original = nori_lyrics::place::placed(&text, &voice).unwrap();
        let mut source = original.clone();
        for change in [false, true] {
            if change {
                source.lines[0].words[0].start_ms -= 400;
                source.lines[0].start_ms -= 400;
            }
            let mut pending = pin!(c.core.words_asked(&id, &source));
            assert!(poll(pending.as_mut()).is_pending());
            let wanted = c.core.words_wanted().pop().unwrap();
            assert_eq!(from_cache(&wanted.encoded().unwrap()).unwrap().lines, source.lines, "native and web check the same source marks");
            c.core.words_heard(&wanted, &voice);
            assert!(poll(pending.as_mut()).is_ready());
            let kept = c.core.words_kept(&id, &source).expect("remember the decision");
            assert_eq!(kept.is_some(), change);
            assert_eq!(kept.as_ref().unwrap_or(&source).lines, original.lines);
            block(c.core.words_asked(&id, &source));
        }
        assert_eq!(*ear.0.lock(), 2);
    }

    /// What earlier versions kept for `lyrics`: the key and encoding of each, newest first.
    pub(crate) fn earlier(song: &ItemKey, lyrics: &Lyrics, chart: &Lyrics) -> [(String, Vec<u8>); 2] {
        let json = |l: &Lyrics| format!("nori-lyrics-1\n{}", serde_json::to_string(l).unwrap()).into_bytes();
        [
            (format!("lyrics|WORDS2|{}|{:016x}", song.text(), fingerprint(&to_cache(lyrics).unwrap())), to_cache(chart).unwrap()),
            (format!("lyrics|WORDS1|{}|{:016x}", song.text(), fingerprint(&json(lyrics))), json(chart)),
        ]
    }

    /// The server's lyrics of song `id`, and a chart an earlier model made of them.
    fn with_old_chart(c: &Arc<Client>, fake: &Fake, id: &str) -> (ItemKey, Lyrics, Lyrics) {
        let id = on_server(c, fake, id, 0);
        let seen = Arc::new(Seen::default());
        assert!(poll(pin!(c.lyrics_for(id.clone(), seen.clone()))).is_pending());
        let lyrics = seen.last();
        let mut old = nori_lyrics::place::placed(&lyrics, &heard(&LINES)).unwrap();
        old.lines[0].start_ms += 60;
        old.lines[0].words[0].start_ms += 60;
        (id, lyrics, old)
    }

    /// An earlier model's words show at once and until the song was heard anew, whatever becomes of that.
    #[test]
    fn an_old_chart_stands_in_until_a_new_one_is_found() {
        let other = [(5., "completely different sentences here"), (9., "nobody knows what these words say"), (30., "quick brown foxes jumping past"), (34., "zebras hum through every evening")];
        for format in 0..2 {
            for outcome in ["found", "rejected", "failed"] {
                let (c, fake, _ear) = setup();
                let (id, lyrics, old) = with_old_chart(&c, &fake, "a");
                let (old_key, body) = earlier(&id, &lyrics, &old)[format].clone();
                c.core.cache_put(old_key.clone(), body.clone()).unwrap();

                let seen = Arc::new(Seen::default());
                let mut view = pin!(c.lyrics_for(id.clone(), seen.clone()));
                assert!(poll(view.as_mut()).is_pending(), "the song is heard anew");
                assert!(seen.0.lock().iter().all(|p| p.lyrics.lines == old.lines), "the old words from the first");
                let wanted = c.core.words_wanted().pop().unwrap();
                match outcome {
                    "found" => c.core.words_heard(&wanted, &heard(&LINES)),
                    "rejected" => c.core.words_heard(&wanted, &heard(&other)),
                    _ => c.core.words_failed(&wanted),
                }
                let _ = poll(view.as_mut());
                assert!(c.core.words_wanted().is_empty());
                let replaced = seen.last().lines != old.lines;
                assert_eq!(replaced, outcome == "found", "{outcome}");
                assert_eq!(seen.0.lock().len(), 1 + usize::from(replaced), "nothing is shown twice");

                let again = Arc::new(Seen::default());
                let _ = poll(pin!(c.lyrics_for(id, again.clone())));
                assert_eq!(again.0.lock().iter().map(|p| &p.lyrics.lines).collect::<Vec<_>>(), [&seen.last().lines]);
                assert!(c.core.words_wanted().is_empty(), "heard once per version");
                assert_eq!(c.core.cache_get(old_key).unwrap(), Some(body), "the old row stays intact");
            }
        }
    }

    #[test]
    fn old_misses_damage_and_other_lyrics_stand_in_for_nothing() {
        let (c, fake, _ear) = setup();
        let (id, lyrics, old) = with_old_chart(&c, &fake, "a");
        let mut changed = lyrics.clone();
        changed.lines[0].text.push_str(" again");
        let other = ItemKey::own("b");
        let rows = earlier(&id, &lyrics, &old).into_iter().flat_map(|(key, _)| [(key.clone(), Vec::new()), (key, b"nori-lyrics-1\n{".to_vec())]);
        for (key, body) in rows.chain(earlier(&other, &lyrics, &old)).chain(earlier(&id, &changed, &old)) {
            c.core.cache_put(key.clone(), body).unwrap();
            let seen = Arc::new(Seen::default());
            assert!(poll(pin!(c.lyrics_for(id.clone(), seen.clone()))).is_pending(), "{key}: the song is heard");
            assert!(!seen.last().word_timed, "{key}");
        }
        // An unreadable newer row does not hide the one before it.
        let [_, (key, body)] = earlier(&id, &lyrics, &old);
        c.core.cache_put(key, body).unwrap();
        let seen = Arc::new(Seen::default());
        assert!(poll(pin!(c.lyrics_for(id, seen.clone()))).is_pending());
        assert_eq!(seen.last().lines, old.lines);
    }

    /// The listener's offset belongs to the words it was set on, so those stay until it is reset.
    #[test]
    fn an_old_chart_the_listener_adjusted_stays() {
        let (c, fake, _ear) = setup();
        let (id, lyrics, old) = with_old_chart(&c, &fake, "a");
        let (key, body) = earlier(&id, &lyrics, &old)[0].clone();
        c.core.cache_put(key, body).unwrap();

        // Adjusted while the song is heard.
        let seen = Arc::new(Seen::default());
        let mut view = pin!(c.lyrics_for(id.clone(), seen.clone()));
        assert!(poll(view.as_mut()).is_pending());
        let shown = seen.0.lock().last().unwrap().clone();
        let nudged = c.core.lyrics_nudge(id.clone(), shown, 1);
        let wanted = c.core.words_wanted().pop().unwrap();
        c.core.words_heard(&wanted, &heard(&LINES));
        let _ = poll(view.as_mut());
        assert_eq!(seen.last(), nudged.lyrics);

        // Adjusted before: nothing to hear the song for.
        c.core.cache_drop(&wanted.key).unwrap();
        let seen = Arc::new(Seen::default());
        let _ = poll(pin!(c.lyrics_for(id.clone(), seen.clone())));
        assert_eq!(seen.last(), nudged.lyrics);
        let mut view = pin!(c.lyrics_for(id.clone(), seen.clone()));
        let _ = poll(view.as_mut());
        assert!(c.core.words_wanted().is_empty());

        c.core.lyrics_nudge(id.clone(), nudged, 0);
        assert!(poll(pin!(c.lyrics_for(id, seen))).is_pending(), "reset: heard anew");
    }

    /// Words that are not what is sung leave the lyrics as they were, and the song is not heard for them again.
    #[test]
    fn lyrics_of_another_song_stay_as_they_were() {
        let (c, fake, ear) = setup();
        let id = on_server(&c, &fake, "a", 0);
        let seen = Arc::new(Seen::default());
        let mut view = pin!(c.lyrics_for(id.clone(), seen.clone()));
        assert!(poll(view.as_mut()).is_pending());
        let other = [(5., "completely different sentences here"), (9., "nobody knows what these words say"), (30., "quick brown foxes jumping past"), (34., "zebras hum through every evening")];
        c.core.words_heard(&c.core.words_wanted()[0], &heard(&other));
        let _ = poll(view.as_mut());
        assert_eq!(seen.0.lock().len(), 1, "shown once, as the server had them");
        let _ = poll(pin!(c.lyrics_for(id, seen.clone())));
        assert_eq!(*ear.0.lock(), 1);
        assert!(!seen.last().word_timed);
    }

    /// A closed view wants nothing, nor does a widget's line with none open; and a song that cannot be heard is not tried
    /// over and over.
    #[test]
    fn only_views_want_words() {
        let (c, fake, ear) = setup();
        let id = on_server(&c, &fake, "a", 0);
        {
            let mut view = pin!(c.lyrics_for(id.clone(), Arc::new(Seen::default())));
            assert!(poll(view.as_mut()).is_pending());
            assert!(c.core.words_awaited(&c.core.words_wanted()[0]));
        }
        assert!(c.core.words_wanted().is_empty(), "closed");

        c.lyrics_view(false);
        let mut widget = pin!(c.lyrics_for(id.clone(), Arc::new(Seen::default())));
        assert!(poll(widget.as_mut()).is_pending());
        assert!(!c.core.words_wait());
        let told = *ear.0.lock();
        c.lyrics_view(true);
        assert_eq!((c.core.words_wanted().len(), *ear.0.lock()), (1, told + 1), "opened: heard for whoever waits");

        c.core.words_failed(&c.core.words_wanted()[0]);
        let _ = poll(widget.as_mut());
        let _ = poll(pin!(c.lyrics_for(id, Arc::new(Seen::default()))));
        assert_eq!((c.core.words_wanted().len(), *ear.0.lock()), (0, told + 1));
    }

    /// Nobody waits where no one hears songs or automatic timing is off.
    #[test]
    fn nothing_is_wanted_without_need() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let id = on_server(&c, &fake, "a", 0);
        let seen = Arc::new(Seen::default());
        let _ = poll(pin!(c.lyrics_for(id.clone(), seen.clone())));
        block(c.core.words_asked(&id, &seen.last()));

        let ear: Arc<dyn Ear> = Arc::new(Told::default());
        c.core.heard_by(Arc::downgrade(&ear));
        let placed = nori_lyrics::place::placed(&seen.last(), &heard(&LINES)).expect("its words");
        c.settings().open("").unwrap();
        c.settings().edit_by_name("lyricsAutoSync", "false").unwrap();
        assert!(poll(pin!(c.core.words_asked(&id, &placed))).is_ready());
        assert!(c.core.words_wanted().is_empty());
    }

    struct Quiet;

    impl crate::remote::RemotePlayer for Quiet {
        fn apply(&self, _: nori_remote::wire::Op) {}
        fn stop_cast(&self) {}
    }

    impl crate::remote::RemoteShown for Quiet {
        fn changed(&self) {}
        fn marks_changed(&self) {}
        fn jam_ended(&self, _: Option<String>) {}
        fn jam_called(&self, _: crate::remote::JamCall) {}
    }

    /// With remote control on the view follows each nudge. One taken back leaves the new words to come, whether the song
    /// was heard before, between or after the two taps.
    #[test]
    fn a_nudge_taken_back_with_remote_on_still_gets_the_new_words() {
        use crate::remote::{Remote, RemoteMe};
        use nori_remote::wire::DeviceKind;
        for stood_in in [true, false] {
            for heard_at in 0..3 {
                let (c, fake, _ear) = setup();
                let (id, lyrics, old) = with_old_chart(&c, &fake, "a");
                if stood_in {
                    let (key, body) = earlier(&id, &lyrics, &old)[0].clone();
                    c.core.cache_put(key, body).unwrap();
                }
                let new = nori_lyrics::place::placed(&lyrics, &heard(&LINES)).unwrap();
                let _remote = Remote::new(c.clone(), RemoteMe { name: "Test".into(), kind: DeviceKind::Desktop }, Arc::new(Quiet), Arc::new(Quiet), None, None);
                let seen = Arc::new(Seen::default());
                let mut view = pin!(c.lyrics_for(id.clone(), seen.clone()));
                assert!(poll(view.as_mut()).is_pending());
                let before = seen.last();
                let wanted = c.core.words_wanted().pop().unwrap();
                for (step, dir) in [1, 0].into_iter().enumerate() {
                    if heard_at == step {
                        c.core.words_heard(&wanted, &heard(&LINES));
                        if step == 1 {
                            let _ = poll(view.as_mut());
                            assert_eq!(seen.last().lines, before.lines, "adjusted words stay");
                        }
                    }
                    let shown = seen.0.lock().last().unwrap().clone();
                    c.core.lyrics_nudge(id.clone(), shown, dir);
                    let _ = poll(view.as_mut());
                }
                if heard_at == 2 {
                    assert_eq!(c.core.words_wanted().len(), 1);
                    c.core.words_heard(&wanted, &heard(&LINES));
                    let _ = poll(view.as_mut());
                }
                assert_eq!(seen.last().lines, new.lines, "old chart {stood_in}, heard at {heard_at}");
                assert!(c.core.words_wanted().is_empty());
                assert_eq!(c.core.lyrics_here(&id).unwrap().lyrics, seen.last(), "and sent to those following");
            }
        }
    }

    /// The songs ahead of an open lyrics view are heard too, so their words are there from their first line on.
    #[test]
    fn the_next_songs_words_are_wanted_before_it_plays() {
        let (c, fake, _ear) = setup();
        *fake.metered.lock() = true;
        // Words an earlier model found do not keep the song from being heard.
        let (next, lyrics, old) = with_old_chart(&c, &fake, "next");
        let (key, body) = earlier(&next, &lyrics, &old)[0].clone();
        c.core.cache_put(key, body).unwrap();
        c.core.session.register(vec![Song { id: "now".into(), title: "Now".into(), duration: 45, ..Default::default() }]);
        c.core.session.set(vec![ItemKey::own("now"), next.clone()], Some(0), false, None);
        let mut ahead = pin!(c.lyrics_prefetch());
        assert!(poll(ahead.as_mut()).is_pending());
        let wanted = c.core.words_wanted();
        assert_eq!(wanted.iter().map(|w| &w.song).collect::<Vec<_>>(), [&next]);
        c.core.words_heard(&wanted[0], &heard(&LINES));
        assert!(poll(ahead.as_mut()).is_ready());
        let seen = Arc::new(Seen::default());
        let _ = poll(pin!(c.lyrics_for(next, seen.clone())));
        assert!(seen.0.lock().iter().all(|p| p.lyrics.word_timed && p.lyrics.lines != old.lines), "with its words from the first");
    }
}
