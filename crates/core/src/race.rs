//! Lyrics calls: the server and enabled lyrics services together, through the client's transport
//! and the response cache. Service logic and ranking are nori-lyrics'.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::client::{Client, NetResult};
use crate::{Core, ItemKey, Lyrics, Song};

pub use nori_lyrics::race::*;
use nori_settings::lyrics_sources::{lyrics_lookup, LyricsLookup, LyricsOrigin};

impl LyricsCache for Core {
    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.cache_get(key.to_string()).ok().flatten()
    }

    fn fresh(&self, key: &str, max_age_ms: i64) -> bool {
        self.cache_fresh(key.to_string(), max_age_ms).unwrap_or(false)
    }

    fn put(&self, key: &str, body: Vec<u8>) {
        let _ = self.cache_put(key.to_string(), body);
    }

    fn migrate(&self, key: &str, old: &[u8], new: &[u8]) {
        let _ = self.db.lock().execute("UPDATE cache SET body=?3 WHERE server=sid() AND key=?1 AND body=?2", rusqlite::params![key, old, new]);
    }

    fn voice(&self, song: &Song) -> Option<nori_mix::automix::vocal::VocalCurve> {
        if !self.sync_lyrics() { return None; }
        self.analysis_voice(&ItemKey::own(&song.id)).ok().flatten()
    }
}

#[derive(Default)]
pub(crate) struct Prefetch {
    /// Queue entries already warmed, of those last asked for, and the lyrics found for each.
    warmed: Vec<(u64, Option<(ItemKey, Lyrics)>)>,
    /// While a lyrics view is open: only then are the songs ahead warmed.
    view: Option<Viewed>,
}

/// An open lyrics view's warm-up.
#[derive(Default)]
struct Viewed {
    /// The queue entries asked for, in order.
    entries: Vec<u64>,
    cancel: Option<futures_util::future::AbortHandle>,
}

// A cancelled caller releases its entries so a later visit can warm them again.
struct PrefetchRun<'a> {
    work: &'a parking_lot::Mutex<Prefetch>,
    entries: Vec<u64>,
}

impl PrefetchRun<'_> {
    fn warmed(&self, entry: u64, found: Option<(ItemKey, Lyrics)>) {
        let mut work = self.work.lock();
        if work.view.as_ref().is_some_and(|v| v.entries == self.entries) { work.warmed.push((entry, found)); }
    }

    fn finish(self) {
        if let Some(v) = self.work.lock().view.as_mut().filter(|v| v.entries == self.entries) { v.cancel = None; }
    }
}

impl Drop for PrefetchRun<'_> {
    fn drop(&mut self) {
        if let Some(v) = self.work.lock().view.as_mut().filter(|v| v.entries == self.entries) {
            if v.cancel.take().is_some() {
                v.entries.clear();
            }
        }
    }
}

/// Passes on only picks that replace the last one shown ([`lyrics_replaces`]), each with the timing the
/// listener gave those words of song `song_id`, if they did.
struct Screen {
    to: Arc<dyn LyricsShown>,
    last: parking_lot::Mutex<Option<Displayed>>,
    core: Arc<Core>,
    song_id: ItemKey,
    /// The view is of this device's own playback: what it shows is what devices following it show.
    own: bool,
    /// It shows the lyrics another device sent: its own lookup's answers are passed over.
    sent: AtomicBool,
}

struct Displayed {
    pick: LyricsPick,
    /// The lyrics as their source has them, before the voices were arranged for the screen: what is heard and checked.
    source: nori_model::Lyrics,
    /// The service marks the song's own words stand in for.
    original: Option<Original>,
}

struct Original {
    lyrics: nori_model::Lyrics,
    /// This version's model found the words shown: nothing is left to hear.
    current: bool,
}

/// The song's own words for some service marks.
struct Chart {
    lyrics: Lyrics,
    yours: Option<Yours>,
    current: bool,
}

/// The offset the listener gave some words.
#[derive(Debug, PartialEq)]
struct Yours {
    ms: i64,
    /// Set on exactly these words. Words moved within their lines share its key, and offsets kept before they named
    /// their words cannot tell.
    exact: bool,
}

// Line starts and text already identify the offset. Distinguish only the word
// boundaries here so adding fields to the cache encoding cannot invalidate it.
fn offset_words(lyrics: &Lyrics, ms: i64) -> String {
    let boundaries = lyrics.lines.iter().enumerate().flat_map(|(i, line)| {
        line.words.iter().flat_map(move |w| [i as i64, w.start_ms, w.end_ms, i64::from(w.start), i64::from(w.end)])
    });
    let hash = boundaries.flat_map(i64::to_le_bytes).fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("{ms} {hash:016x}")
}

impl Displayed {
    /// What to hear the song for: the service's marks, also when an earlier model's words stand in for them. None once
    /// this version found the words, or when the listener adjusted those that stand in.
    fn to_hear(&self) -> Option<LyricsPick> {
        let lyrics = match &self.original {
            Some(o) if o.current || matches!(self.pick.lyrics.timing, nori_model::LyricsTiming::Yours { .. }) => return None,
            Some(o) => &o.lyrics,
            None => &self.source,
        };
        Some(LyricsPick { lyrics: lyrics.clone(), origin: self.pick.origin.clone() })
    }
}

impl Screen {
    fn new(to: Arc<dyn LyricsShown>, core: Arc<Core>, song_id: ItemKey, own: bool) -> Screen {
        Screen { to, last: parking_lot::Mutex::new(None), core, song_id, own, sent: AtomicBool::new(false) }
    }

    /// The words the song gave for `pick`, whose own offset is `yours`: those the listener adjusted, else this version's,
    /// else an earlier one's. `adjusted`: the listener gave some words of this song an offset.
    fn aligned(&self, pick: &mut LyricsPick, yours: Option<&Yours>, adjusted: bool) -> Option<Chart> {
        let fits = self.core.align_lyrics(&pick.lyrics);
        if yours.is_some_and(|y| y.exact) || !(fits || adjusted) {
            return None;
        }
        // A shift of the whole source is not for its chart, but does not take away one the listener adjusted.
        let shift = (!fits).then(|| std::mem::take(&mut pick.lyrics.timing));
        let now = self.core.words_kept(&self.song_id, &pick.lyrics).flatten();
        let before = if now.is_none() || adjusted { self.core.words_before(&self.song_id, &pick.lyrics) } else { Vec::new() };
        if let Some(shift) = shift {
            pick.lyrics.timing = shift;
        }
        let mut charts: Vec<Chart> = now.into_iter().map(|l| (l, true)).chain(before.into_iter().map(|l| (l, false))).map(|(mut lyrics, current)| {
            nori_lyrics::stretched::mend(&mut lyrics);
            let chart = LyricsPick { lyrics, origin: pick.origin.clone() };
            let yours = adjusted.then(|| self.core.lyrics_yours(&self.song_id, &chart)).flatten();
            Chart { lyrics: chart.lyrics, yours, current }
        }).collect();
        let exact = charts.iter().position(|c| c.yours.as_ref().is_some_and(|y| y.exact));
        // An offset of the source's that names no words here stays with the source.
        let at = exact.or_else(|| {
            let any = yours.is_none().then(|| charts.iter().position(|c| c.yours.is_some()));
            any?.or((fits && !charts.is_empty()).then_some(0))
        })?;
        Some(charts.swap_remove(at))
    }

    /// Passes `pick` on with its voices arranged, unless it is what is shown or none after some; what was passed on.
    fn put(&self, mut pick: LyricsPick, original: Option<Original>) -> Option<LyricsPick> {
        let source = pick.lyrics.clone();
        nori_lyrics::voices::arrange(&mut pick.lyrics);
        let mut last = self.last.lock();
        if last.as_ref().is_some_and(|p| !p.pick.lyrics.lines.is_empty() && pick.lyrics.lines.is_empty()) || !lyrics_replaces(last.as_ref().map(|p| &p.pick), &pick) {
            return None;
        }
        *last = Some(Displayed { pick: pick.clone(), source, original });
        drop(last);
        self.to.show(pick.clone());
        Some(pick)
    }

    /// Shows what is shown for this device's playback. A nudge changes only its timing: the service's marks stay known, as
    /// the song may still be heard for them.
    fn follow(&self, pick: LyricsPick) {
        let mut last = self.last.lock();
        let Some(shown) = last.as_mut() else {
            drop(last);
            self.put(pick, None);
            return;
        };
        let before = std::mem::replace(&mut shown.pick.lyrics.timing, pick.lyrics.timing);
        if shown.pick != pick {
            shown.pick.lyrics.timing = before;
            drop(last);
            self.put(pick, None);
            return;
        }
        if before == pick.lyrics.timing {
            return;
        }
        shown.source.timing = pick.lyrics.timing;
        // Taken back: words found while the offset held are shown now.
        let free = !matches!(pick.lyrics.timing, nori_model::LyricsTiming::Yours { .. });
        let marks = free.then(|| shown.to_hear()).flatten();
        drop(last);
        self.to.show(pick);
        if let Some(marks) = marks {
            self.show(marks);
        }
    }

    /// Shows the lyrics the device playing the song sent, from now on instead of its own lookup's.
    fn sent(&self, pick: LyricsPick) {
        self.sent.store(true, Ordering::Relaxed);
        self.put(pick, None);
    }
}

impl LyricsShown for Screen {
    fn show(&self, mut pick: LyricsPick) {
        if self.sent.load(Ordering::Relaxed) {
            return;
        }
        // A server refresh can supply words after the cache check but before a service answers.
        if !pick.lyrics.synced
            && pick.origin != LyricsOrigin::Server
            && self.last.lock().as_ref().is_some_and(|p| p.pick.origin == LyricsOrigin::Server && !p.pick.lyrics.lines.is_empty())
        {
            return;
        }
        let auto = self.core.sync_lyrics();
        if !auto {
            pick.lyrics.timing = nori_model::LyricsTiming::NotChecked;
        }
        // A manual offset for the source belongs to its original line starts.
        let adjusted = self.core.lyrics_adjusted(&self.song_id);
        let mut yours = adjusted.then(|| self.core.lyrics_yours(&self.song_id, &pick)).flatten();
        // Use the same source marks for cache reads and for the request made from the display.
        nori_lyrics::stretched::mend(&mut pick.lyrics);
        let mut original = None;
        if auto {
            if let Some(chart) = self.aligned(&mut pick, yours.as_ref(), adjusted) {
                original = Some(Original { lyrics: std::mem::replace(&mut pick.lyrics, chart.lyrics), current: chart.current });
                yours = chart.yours;
            }
        }
        pick.lyrics.timing = nori_lyrics::timing::with_yours(pick.lyrics.timing, yours.map(|y| y.ms));
        if let Some(pick) = self.put(pick, original) {
            self.core.apply_lyrics(&self.song_id, &pick, LyricsUpdate::Answer { own: self.own });
            if self.own {
                self.core.lyrics_changed_here();
            }
        }
    }
}

enum LyricsUpdate {
    Answer { own: bool },
    Edit,
}

/// The timing preference key omits individual word times. Include them here because
/// they can move a vocal phrase. Lyrics serialization already omits the offset.
fn sung_words(pick: &LyricsPick) -> String {
    let source = format!("{:?}", pick.origin);
    let lyrics = nori_lyrics::formats::to_cache(&pick.lyrics).unwrap_or_default();
    let hash = source.bytes().chain(lyrics).fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3));
    format!("{hash:016x}")
}

/// The lyrics a view here showed last for its own playback, sent with this device's state to those
/// following it, and the notice that lyrics may have changed on another device.
#[derive(Default)]
pub(crate) struct ShownHere {
    last: parking_lot::Mutex<Option<(ItemKey, LyricsPick)>>,
    moved: nori_tasks::Notify,
}

enum Retimed {
    Shown,
    Unpublished,
    Replaced,
}

impl ShownHere {
    fn retime(&self, id: &ItemKey, edit: &mut LyricsPick) -> Retimed {
        let mut last = self.last.lock();
        let Some((_, current)) = last.as_mut().filter(|(song, _)| song == id) else { return Retimed::Unpublished };
        // A better answer can arrive while the edit is saved. Only the timing may differ.
        let timing = edit.lyrics.timing;
        edit.lyrics.timing = current.lyrics.timing;
        let same = *current == *edit;
        edit.lyrics.timing = timing;
        if !same {
            return Retimed::Replaced;
        }
        current.lyrics.timing = timing;
        Retimed::Shown
    }
}

impl Core {
    /// The lyrics a view here showed last for song `id`.
    pub(crate) fn lyrics_here(&self, id: &ItemKey) -> Option<LyricsPick> {
        self.lyrics_here.last.lock().as_ref().filter(|(song, _)| song == id).map(|(_, pick)| pick.clone())
    }

    /// Lyrics may have changed on another device: views following them look again.
    pub(crate) fn lyrics_moved(&self) {
        self.lyrics_here.moved.notify();
    }

    /// Publish an answer under the same source lock that orders AutoMix writes. A lookup
    /// elsewhere or an edit may only contribute if it agrees with the view playing this song.
    fn publish_lyrics(&self, id: &ItemKey, pick: &LyricsPick, update: &LyricsUpdate) -> bool {
        let mut last = self.lyrics_here.last.lock();
        if matches!(update, LyricsUpdate::Answer { own: true }) {
            *last = Some((id.clone(), pick.clone()));
            return true;
        }
        last.as_ref().is_none_or(|(song, current)| song != id || current == pick)
    }

    /// Keep the latest answer for each song with its phrases. Another song can take the
    /// shared view while an edit is being saved, without superseding this song's answer.
    fn apply_lyrics(&self, song_id: &ItemKey, pick: &LyricsPick, update: LyricsUpdate) {
        match self.keep_sung(song_id, pick, update) {
            Ok(true) => self.session.planner.analyses_changed(),
            Ok(false) => {}
            Err(e) => crate::alog::info(&format!("lyrics: where {song_id} is sung not kept: {e}")),
        }
    }

    fn keep_sung(&self, song_id: &ItemKey, pick: &LyricsPick, update: LyricsUpdate) -> rusqlite::Result<bool> {
        let edit = matches!(update, LyricsUpdate::Edit);
        let lyrics = &pick.lyrics;
        let Some(db) = self.rows(&song_id.source).filter(|_| lyrics.synced || edit) else {
            self.publish_lyrics(song_id, pick, &update);
            return Ok(false);
        };
        let spans = (edit || lyrics.timing != nori_model::LyricsTiming::NotChecked).then(|| nori_lyrics::sync::sung_phrases(lyrics, lyrics.timing));
        let words = sung_words(pick);
        let mut db = db.lock();
        if !self.publish_lyrics(song_id, pick, &update) {
            return Ok(false);
        }
        let tx = db.transaction()?;
        let key = format!("sung_words|{}", song_id.id);
        let previous = crate::db::kv_get(&tx, &key)?;
        if previous.as_ref() != Some(&words) {
            if edit && previous.is_some() {
                return Ok(false);
            }
            crate::db::kv_put(&tx, &key, &words)?;
        }
        let changed = match spans {
            Some(spans) => nori_automix::store::put_sung(&tx, &song_id.id, &spans)?,
            None => false,
        };
        tx.commit()?;
        Ok(changed)
    }

    fn lyrics_changed_here(&self) {
        self.lyrics_moved();
        let remote = self.remote.lock().upgrade();
        if let Some(remote) = remote {
            remote.lyrics_changed();
        }
    }

    /// Song `id`'s lyrics shown here a step sooner (`dir` > 0) or later (< 0), or back to the check's
    /// timing (0), as another device following them asked.
    pub(crate) fn lyrics_retime(&self, id: ItemKey, dir: i32) {
        if let Some(pick) = self.lyrics_here(&id) {
            self.lyrics_nudge(id, pick, dir);
        }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// A lyrics view opened (`open`) or closed. While one is open [`Client::lyrics_prefetch`] warms the
    /// songs ahead, so their words are there as each comes (call it as the view opens), and songs are heard for
    /// word timing (words.rs); with none, nothing is fetched ahead or heard and a running warm-up stops. Cheap: called from the main thread, in order.
    pub fn lyrics_view(&self, open: bool) {
        self.core.words_view(open);
        let mut work = self.prefetch.lock();
        if open {
            work.view.get_or_insert_default();
        } else if let Some(cancel) = work.view.take().and_then(|v| v.cancel) {
            cancel.abort();
        }
    }

    /// The player's page is in sight, or no longer: the song playing is measured then, so that its lyrics, a tap away, are
    /// timed as they open.
    pub fn player_view(&self, shown: bool) {
        self.core.session.player_viewed(shown);
    }

    /// Warms the lyrics of the songs prepared ahead ([`nori_queue::Session::lyrics_ahead`]) one after
    /// another, without publishing them to a screen; only while a lyrics view is open ([`Client::lyrics_view`]).
    /// Runs until the songs were heard for word timing too, which waits for each to be on this device.
    pub async fn lyrics_prefetch(&self) {
        use futures_util::future::{AbortHandle, Abortable};
        if self.prefetch.lock().view.is_none() {
            return;
        }
        let next = self.core.session.lyrics_ahead(self.metered());
        let entries: Vec<u64> = next.iter().map(|(entry, _)| *entry).collect();
        let (old, todo, registration) = {
            let mut guard = self.prefetch.lock();
            let work = &mut *guard;
            // Closed meanwhile: nothing is warmed.
            let Some(view) = work.view.as_mut() else { return };
            if view.entries == entries { return; }
            work.warmed.retain(|(e, _)| entries.contains(e));
            let todo: Vec<(u64, ItemKey)> = next.into_iter().filter(|(e, _)| work.warmed.iter().all(|(w, _)| w != e)).collect();
            view.entries = entries.clone();
            let old = view.cancel.take();
            // Those warmed before still wait for their words.
            let registration = (!entries.is_empty()).then(|| {
                let (cancel, registration) = AbortHandle::new_pair();
                view.cancel = Some(cancel);
                registration
            });
            (old, todo, registration)
        };
        if let Some(old) = old { old.abort(); }
        let Some(registration) = registration else { return };
        let run = PrefetchRun { work: &self.prefetch, entries };
        let warm = async {
            let mut all = true;
            for (entry, id) in todo {
                if let Ok(pick) = self.lyrics_warm(id.clone()).await {
                    crate::alog::info(&format!("lyrics: prefetched {id}"));
                    run.warmed(entry, pick.map(|p| (id, p.lyrics)));
                } else {
                    all = false;
                }
            }
            // Their words too, as each song comes.
            let found: Vec<(ItemKey, Lyrics)> = self.prefetch.lock().warmed.iter().filter_map(|(_, found)| found.clone()).collect();
            futures_util::future::join_all(found.iter().map(|(id, lyrics)| self.core.words_asked(id, lyrics))).await;
            all
        };
        // A failed song is tried again at the next visit.
        if Abortable::new(warm, registration).await == Ok(true) {
            run.finish();
        }
    }

    /// Streams song `id`'s lyrics to `shown`: the server's (cached, then changed), then the services'
    /// when those are not timed, and an empty server answer last if nobody had any. No pick is shown
    /// twice. Timed lyrics shown before the song playing is measured are shown again once
    /// it is, checked against its voice, and those without times for their words once these were heard in
    /// it (words.rs). Dropping the future cancels its requests.
    ///
    /// With remote control on it runs until dropped. Shown here while another device plays the song,
    /// the lyrics are that device's as it sends them, timed there (only it hears the song); shown for
    /// this device's own playback, they are what it sends, and move with a nudge made elsewhere.
    pub async fn lyrics_for(&self, id: ItemKey, shown: Arc<dyn LyricsShown>) -> NetResult<()> {
        use futures_util::future::{select, Either};
        // Other devices are told of the profile's own songs alone.
        let remote = self.core.remote.lock().upgrade().filter(|_| id.source.is_none());
        let followed = remote.as_ref().and_then(|r| r.lyrics_followed(&id.id));
        let sent = matches!(followed, Some(Some(_)));
        let screen = Screen::new(shown, self.core.clone(), id.clone(), followed.is_none());
        // A jam's members ask the service its host chose, so everyone reads the same words.
        let asked = match remote.as_ref().and_then(|r| r.jam_lyrics(&id.id)) {
            Some(service) => self.lyrics_asked().only(&service),
            None => self.lyrics_asked(),
        };
        // The device playing the song sent its lyrics: nothing is looked up here.
        let lookup = async {
            if sent {
                return Ok(());
            }
            self.lyrics_in_source(&id, &asked, &screen).await?;
            futures_util::future::join(self.lyrics_checked(&id, &screen), self.words_heard_for(&id, &screen)).await;
            Ok(())
        };
        let Some(remote) = remote else { return lookup.await };
        // Until let go: the lyrics the device playing the song sends, or these retimed on another device.
        let elsewhere = async {
            loop {
                let moved = self.core.lyrics_here.moved.notified();
                match remote.lyrics_followed(&id.id) {
                    Some(Some(pick)) => screen.sent(pick),
                    Some(None) => {}
                    None if screen.own => {
                        if let Some(pick) = self.core.lyrics_here(&id) {
                            screen.follow(pick);
                        }
                    }
                    None => {}
                }
                moved.await;
            }
        };
        let ended = match select(Box::pin(lookup), Box::pin(elsewhere)).await {
            Either::Left((Err(e), _)) if screen.own => Err(e),
            // A follower's lookup is a fallback. The device playing the song may still send lyrics.
            Either::Left((_, elsewhere)) => elsewhere.await,
            Either::Right((never, _)) => never,
        };
        ended
    }
}

impl Client {
    pub(crate) fn lyrics_asked(&self) -> LyricsLookup {
        self.settings().in_effect(lyrics_lookup)
    }

    /// Song `id`'s lyrics looked up and cached, shown nowhere: what a view would show.
    async fn lyrics_warm(&self, id: ItemKey) -> NetResult<Option<LyricsPick>> {
        let screen = Screen::new(Arc::new(Unseen), self.core.clone(), id.clone(), false);
        self.lyrics_in_source(&id, &self.lyrics_asked(), &screen).await?;
        Ok(screen.last.into_inner().and_then(|d| d.to_hear()))
    }

    /// Song `id`'s lyrics looked up with the services `asked` and shown to `shown` up to the check against
    /// its voice, as no other device's.
    #[cfg(any(test, feature = "plugins"))]
    pub(crate) async fn lyrics_found(&self, id: ItemKey, asked: &LyricsLookup, shown: Arc<dyn LyricsShown>) -> NetResult<()> {
        self.lyrics_for_with(&id, asked, &Screen::new(shown, self.core.clone(), id.clone(), false)).await
    }

    /// Song `id`'s lyrics looked up through its source: its server's words and that source's cache.
    async fn lyrics_in_source(&self, id: &ItemKey, asked: &LyricsLookup, screen: &Screen) -> NetResult<()> {
        let other = self.other_source(id)?;
        other.as_deref().unwrap_or(self).lyrics_look_up(id.id.clone(), asked, screen).await
    }

    /// [`Client::lyrics_for`]'s lookup with the services given, up to the check against the voice.
    #[cfg(any(test, feature = "plugins"))]
    async fn lyrics_for_with(&self, id: &ItemKey, asked: &LyricsLookup, screen: &Screen) -> NetResult<()> {
        self.lyrics_in_source(id, asked, screen).await?;
        self.lyrics_checked(id, screen).await;
        Ok(())
    }

    /// Checks what the lookup showed last against the song's voice, once it is measured.
    async fn lyrics_checked(&self, id: &ItemKey, screen: &Screen) {
        if !self.core.sync_lyrics() { return; }
        let last = screen.last.lock().as_ref().map(|d| {
            let lyrics = d.original.as_ref().map(|o| &o.lyrics).filter(|l| l.word_timed).unwrap_or(&d.source);
            LyricsPick { lyrics: lyrics.clone(), origin: d.pick.origin.clone() }
        });
        let Some(mut pick) = last.filter(|p| p.lyrics.synced) else { return };
        if !matches!(pick.lyrics.timing, nori_model::LyricsTiming::NotChecked | nori_model::LyricsTiming::Yours { automatic: None, .. }) {
            return;
        }
        if let Some(voice) = self.core.voice_measured(id).await {
            pick.lyrics.timing = nori_lyrics::sync::timing_against(&pick.lyrics, &voice);
            screen.show(pick);
        }
    }

    /// Shows what the lookup showed last again once its words were heard in the song (words.rs).
    async fn words_heard_for(&self, id: &ItemKey, screen: &Screen) {
        let shown = || screen.last.lock().as_ref().filter(|_| !screen.sent.load(Ordering::Relaxed)).and_then(Displayed::to_hear);
        let Some(pick) = shown() else { return };
        self.core.words_asked(id, &pick.lyrics).await;
        // As they are now: they may have been checked against the voice meanwhile.
        shown().into_iter().for_each(|pick| screen.show(pick));
    }

    /// The lookup of [`Client::lyrics_for`], up to its last answer, shown on `screen`.
    async fn lyrics_look_up(&self, id: String, asked: &LyricsLookup, screen: &Screen) -> NetResult<()> {
        use crate::cache_policy::{Page, Read};
        let read = || Read::LyricsBySong { song_id: id.clone() };
        let show_server = |v: &crate::Lyrics| {
            let timed = screen.last.lock().as_ref().is_some_and(|d| d.pick.lyrics.synced);
            if !v.lines.is_empty() && (!timed || v.synced) {
                let mut lyrics = v.clone();
                // Prefetch finishes without waiting for analysis. Use a curve already on disk.
                if lyrics.synced && screen.core.sync_lyrics() {
                    if let Ok(Some(voice)) = screen.core.analysis_voice(&screen.song_id) {
                        lyrics.timing = nori_lyrics::sync::timing_against(&lyrics, &voice);
                    }
                }
                screen.show(LyricsPick { lyrics, origin: LyricsOrigin::Server });
            }
        };
        let stored = self.read_stored(read()).ok();
        let digest = stored.as_ref().and_then(|s| s.digest);
        let fresh = stored.as_ref().is_some_and(|s| s.fresh);
        let server = match stored.and_then(|s| s.page) {
            Some(Page::LyricsPage { v }) => Some(v),
            _ => None,
        };
        let has_lines = server.as_ref().is_some_and(|l| !l.lines.is_empty());
        let synced = server.as_ref().is_some_and(|l| l.synced);
        // The playing profile holds the group's queue. Each member has a separate session.
        // Keep getSong as the fallback for entries without enough metadata to match a service.
        let song = self.stored_song_of(&id).or_else(|| {
            screen.song_id.source.as_ref()?;
            screen.core.session.song(&screen.song_id).filter(|s| !s.title.trim().is_empty() && !s.artist.trim().is_empty() && s.duration > 0)
        });
        let plugins = self.core.kinds.read().lyrics_services();
        // A service's words kept from before first: shown after the server's plain ones, those flashed up
        // in between on a song come back to.
        let cached = song.as_ref().and_then(|song| cached_pick(&*self.core, song, has_lines, synced, asked, &plugins));
        let has_words = has_lines || cached.is_some();
        if let Some(pick) = cached {
            screen.show(pick);
        }
        if let Some(v) = &server {
            show_server(v);
        }
        // Give a download a week between refreshes only if the server or a service
        // supplied words. With nothing to show, retry after the usual hour.
        let downloaded = !fresh && server.is_some() && self.core.download_song(&ItemKey::own(&id)).is_some();
        let saved = downloaded && has_words;
        let due = !fresh && (!saved || self.read_stored_within(read(), DOWNLOADED_SERVER_KEPT_MS).is_ok_and(|s| !s.fresh));
        let refresh_server = due && (!downloaded || (!self.offline_mode() && !self.offline()));
        let refresh = async {
            if refresh_server && !saved {
                if let Ok(Some(Page::LyricsPage { v })) = self.read_refresh(read(), digest).await {
                    show_server(&v);
                    return v.synced;
                }
            }
            synced
        };
        let services = async {
            let song = match song { Some(song) => song, None => self.song_of(id.clone()).await? };
            if let Some(line) = lookup(&*self.transport, &*self.core, &song, has_lines, synced, asked, screen, &self.lyrics, &plugins).await {
                nori_perf::perf_log::note_core("lyrics", line.trim_start_matches("lyrics: "));
                let remote = self.core.remote.lock().upgrade();
                if let Some(remote) = remote {
                    remote.lyrics_changed();
                }
            }
            Ok::<(), crate::transport::NetError>(())
        };
        // Timed server lyrics finish the lookup; otherwise both sources can publish as they arrive.
        use futures_util::future::{select, Either};
        match select(Box::pin(refresh), Box::pin(services)).await {
            Either::Left((timed, services)) => { if !timed { services.await?; } }
            Either::Right((result, refresh)) => { result?; refresh.await; }
        }
        if refresh_server && saved {
            // Newly timed server lyrics win; anything else is used next time.
            if let Ok(Some(Page::LyricsPage { v })) = self.read_refresh(read(), digest).await {
                if v.synced && !synced {
                    show_server(&v);
                }
            }
        }
        Ok(())
    }
}

/// Freshness of a downloaded song's cached server lyrics.
pub(crate) const DOWNLOADED_SERVER_KEPT_MS: i64 = MISS_KEPT_MS;

impl Core {
    /// Whether the listener gave any words of song `song_id` an offset.
    fn lyrics_adjusted(&self, song_id: &ItemKey) -> bool {
        let prefix = format!("lyrics_timing:{}:", song_id.text());
        self.db.lock()
            .prepare_cached("SELECT 1 FROM kv WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff' LIMIT 1")
            .and_then(|mut s| s.exists([prefix]))
            .unwrap_or(true)
    }

    /// The offset the listener gave `pick`'s words of song `song_id`, if they did.
    fn lyrics_yours(&self, song_id: &ItemKey, pick: &LyricsPick) -> Option<Yours> {
        let key = |lyrics: &Lyrics| nori_lyrics::timing::key(&song_id.text(), &pick.origin, lyrics);
        let mut words = pick.clone();
        nori_lyrics::voices::arrange(&mut words.lyrics);
        let (shown, before) = (key(&words.lyrics), key(&pick.lyrics));
        let c = self.db.lock();
        let kept = |key: &str| crate::db::kv_get(&c, key).ok().flatten();
        let yours = kept(&shown).or_else(|| {
            // Given before the voices of these words were arranged: kept for them as they are shown now.
            let yours = kept(&before)?;
            if crate::db::kv_put(&c, &shown, &yours).is_ok() {
                let _ = crate::db::kv_delete(&c, &before);
            }
            Some(yours)
        });
        let ms = yours?.parse().ok()?;
        let stamp = kept(&format!("{shown}.words"));
        drop(c);
        Some(Yours { ms, exact: stamp.is_some_and(|s| s == offset_words(&words.lyrics, ms)) })
    }

    fn keep_offset(&self, song_id: &ItemKey, pick: &LyricsPick) -> rusqlite::Result<()> {
        // Older players read and write a plain integer. Bind the optional
        // word identity to its value so a later edit there takes precedence.
        let key = nori_lyrics::timing::key(&song_id.text(), &pick.origin, &pick.lyrics);
        let words = format!("{key}.words");
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        if let nori_model::LyricsTiming::Yours { ms, .. } = pick.lyrics.timing {
            crate::db::kv_put(&tx, &key, &ms.to_string())?;
            crate::db::kv_put(&tx, &words, &offset_words(&pick.lyrics, ms))?;
        } else {
            crate::db::kv_delete(&tx, &key)?;
            crate::db::kv_delete(&tx, &words)?;
        }
        tx.commit()
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// `pick`, song `song_id`'s lyrics, a step sooner (`dir` > 0) or later (< 0), or back to the sync
    /// check's timing (0); the listener's timing is kept for these words and given them whenever they
    /// are shown again.
    pub fn lyrics_nudge(&self, song_id: ItemKey, mut pick: LyricsPick, dir: i32) -> LyricsPick {
        let remote = self.remote.lock().upgrade();
        // Another device's lyrics are timed where they play, and come back from there as nudged here.
        match remote.zip(song_id.own_id()).and_then(|(r, id)| r.lyrics_nudge_sent(id, dir)) {
            Some(true) => {
                pick.lyrics.timing = nori_lyrics::timing::nudged(pick.lyrics.timing, dir);
                return pick;
            }
            Some(false) => return pick,
            None => {}
        }
        pick.lyrics.timing = nori_lyrics::timing::nudged(pick.lyrics.timing, dir);
        if let Err(e) = self.keep_offset(&song_id, &pick) {
            crate::alog::info(&format!("lyrics: timing not kept: {e}"));
        }
        let changed = match self.lyrics_here.retime(&song_id, &mut pick) {
            Retimed::Shown => true,
            Retimed::Unpublished => false,
            Retimed::Replaced => return pick,
        };
        self.apply_lyrics(&song_id, &pick, LyricsUpdate::Edit);
        if changed {
            self.lyrics_changed_here();
        }
        pick
    }

    /// Bytes of cached service lyrics and picks.
    pub fn lyrics_cache_bytes(&self) -> i64 {
        let c = self.db.lock();
        c.query_row(
            "SELECT COALESCE(SUM(length(key) + length(body)), 0) FROM cache WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff'",
            [CACHE_PREFIX],
            |r| r.get(0),
        )
        .unwrap_or(0)
    }

    /// Clears cached service lyrics, keeping the picks of downloaded songs (and the server's lyrics).
    pub fn lyrics_cache_clear(&self) {
        // Match best_key directly in SQLite, including downloads from the profile's other sources.
        let _ = self.db.lock().execute(
            &format!("DELETE FROM cache WHERE server=sid() AND key >= ?1 AND key < ?1 || x'ff' AND key NOT IN (
                SELECT ?1 || ?2 || coalesce(artist, '') || '|' || coalesce(title, '') || '|' || coalesce(duration, 0)
                FROM downloads WHERE {})", crate::transfers::downloads_where(true)),
            [CACHE_PREFIX, BEST_MARK],
        );
    }
}

/// Discards picks (background lookups).
struct Unseen;

impl LyricsShown for Unseen {
    fn show(&self, _: LyricsPick) {}
}

impl Client {
    /// Fetches lyrics for offline use on the download worker. Polling here keeps the
    /// engine from compiling the provider lookup a second time.
    pub fn blocking_lyrics_for_download(&self, id: ItemKey) {
        let downloads = &self.core.downloads;
        downloads.with(|t| t.working(&id, crate::transfers::Work::Lyrics));
        let _ = crate::transport::block_on(self.lyrics_warm(id.clone()));
        downloads.with(|t| t.work_done(&id, crate::transfers::Work::Lyrics));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ItemKey;
    use crate::client::tests::{block, client, Fake};
    use crate::client::NetProfile;
    use crate::transport::FailureKind;
    use nori_settings::lyrics_sources::LyricsService;
    use nori_model::LyricsTiming;
    use parking_lot::Mutex;

    fn song() -> Song {
        Song { id: "1".into(), title: "Dogs (Remastered)".into(), artist: "Pink Floyd".into(), album: "Animals".into(), duration: 1024, ..Default::default() }
    }

    fn setup() -> (Arc<Client>, Arc<Fake>) {
        client(NetProfile { url: "h".into(), ..Default::default() })
    }

    fn lrclib() -> LyricsLookup {
        LyricsLookup { services: vec![LyricsService::Lrclib], plugins: true, prefer_words: true, paxsenix_key: String::new(), better_lyrics_key: String::new() }
    }

    #[derive(Default)]
    struct Screen(Mutex<Vec<LyricsPick>>);

    impl LyricsShown for Screen {
        fn show(&self, pick: LyricsPick) {
            self.0.lock().push(pick);
        }
    }

    fn run(c: &Client, s: &Song, has_lines: bool, synced: bool, asked: &LyricsLookup) -> Vec<LyricsPick> {
        let screen = Screen::default();
        block(lookup(&*c.transport, &*c.core, s, has_lines, synced, asked, &screen, &c.lyrics, &[]));
        screen.0.into_inner()
    }

    const SYNCED: &str = r#"{"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[{"synced":true,"line":[{"start":1500,"value":"timed"}]}]}}}"#;
    const PLAIN: &str = r#"{"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[{"synced":false,"line":[{"value":"plain words"}]}]}}}"#;
    const NONE: &str = r#"{"subsonic-response":{"status":"ok","lyricsList":{}}}"#;

    #[test]
    fn services_show_while_the_server_is_pending() {
        use crate::transport::{Exchange, Network, Transport, TransportError, TransportResponse};
        use std::future::Future;
        use std::task::{Context, Waker};

        struct SlowServer(Arc<Fake>);
        #[async_trait::async_trait]
        impl Transport for SlowServer {
            async fn get(&self, url: String, timeout: u32) -> Result<TransportResponse, TransportError> {
                if url.contains("getLyricsBySongId") { std::future::pending().await } else { self.0.get(url, timeout).await }
            }
            async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> { self.0.send(request).await }
            fn address_changed(&self) {}
            fn network(&self) -> Network { Network::Unmetered }
        }
        let (original, fake) = setup();
        let c = Client::new(original.core.clone(), Arc::new(SlowServer(fake.clone())), Default::default());
        c.set_profile(NetProfile { url: "h".into(), ..Default::default() });
        let s = song();
        c.core.session.register(vec![s.clone()]);
        fake.answer(r#"{"statusCode":404}"#);
        fake.answer(r#"[{"duration":1024,"syncedLyrics":"[00:02.00]line one\n[01:00.00]line two here\n[02:00.00]a third line\n[03:00.00]and the fourth"}]"#);
        let screen = Arc::new(Screen::default());
        let asked = lrclib();
        let mut lookup = std::pin::pin!(c.lyrics_found(ItemKey::own(s.id), &asked, screen.clone()));
        assert!(lookup.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        assert_eq!(screen.0.lock().last().map(|p| p.origin.clone()), Some(LyricsOrigin::Lrclib));
    }

    #[test]
    fn prefetch_warms_the_library_songs_prepared_ahead() {
        let stored = |c: &Client, id: &str| matches!(c.read_stored(crate::cache_policy::Read::LyricsBySong { song_id: id.into() }).ok().and_then(|s| s.page),
            Some(crate::cache_policy::Page::LyricsPage { v }) if !v.lines.is_empty());
        // Mobile data: the next song only, by default.
        for next in ["ahead", "ext-ahead"] {
            let (c, fake) = setup();
            c.lyrics_view(true);
            *fake.metered.lock() = true;
            let ahead = Song { id: next.into(), ..song() };
            c.core.session.register(vec![Song { id: "current".into(), ..song() }, ahead]);
            c.core.session.set(vec![ItemKey::own("current"), ItemKey::own(next), ItemKey::own("later")], Some(0), false, None);
            fake.answer(SYNCED);
            block(c.lyrics_prefetch());
            if next == "ahead" {
                assert!(stored(&c, next), "prefetch must store the next song's words before it is played");
                let shown = Arc::new(Screen::default());
                block(c.lyrics_for(ItemKey::own(next), shown.clone())).unwrap();
                assert_eq!(shown.0.lock()[0].lyrics.lines[0].text, "timed");
                assert_eq!(fake.asked().len(), 1, "opening the prefetched song needs no request");
                assert!(fake.asked()[0].contains("id=ahead"));
                assert!(c.core.cache_get("page:lyrics/later".into()).unwrap().is_none());
            } else {
                assert!(fake.asked().is_empty(), "a provider's: no prefetch requests");
            }
        }
        // Wi-Fi: as many as the songs prepared ahead there, three by default.
        let (c, fake) = setup();
        c.lyrics_view(true);
        let queue = ["current", "s1", "s2", "s3", "s4"];
        c.core.session.register(queue.iter().map(|id| Song { id: id.to_string(), ..song() }).collect());
        c.core.session.set(queue.iter().map(|id| id.to_string()).map(ItemKey::own).collect(), Some(0), false, None);
        (0..3).for_each(|_| fake.answer(SYNCED));
        block(c.lyrics_prefetch());
        assert_eq!(queue.map(|id| stored(&c, id)), [false, true, true, true, false]);
        // The next song moves on: only the newly prepared one is asked for.
        c.core.session.moved_to(1);
        fake.answer(SYNCED);
        block(c.lyrics_prefetch());
        assert!(stored(&c, "s4"));
        assert_eq!(fake.asked().len(), 4);
    }

    /// The songs ahead are warmed only while a lyrics view is open: nothing is fetched for a screen nobody
    /// looks at.
    #[test]
    fn prefetch_waits_for_a_lyrics_view() {
        let (c, fake) = setup();
        let queue = ["current", "s1", "s2", "s3", "s4"];
        c.core.session.register(queue.iter().map(|id| Song { id: id.to_string(), ..song() }).collect());
        c.core.session.set(queue.iter().map(|id| id.to_string()).map(ItemKey::own).collect(), Some(0), false, None);
        block(c.lyrics_prefetch());
        assert!(fake.asked().is_empty(), "no view open: nothing asked");
        (0..3).for_each(|_| fake.answer(SYNCED));
        c.lyrics_view(true);
        block(c.lyrics_prefetch());
        assert_eq!(fake.asked().len(), 3, "a view open: the songs ahead are warmed");
        c.lyrics_view(false);
        c.core.session.moved_to(1);
        fake.answer(SYNCED);
        block(c.lyrics_prefetch());
        assert_eq!(fake.asked().len(), 3, "closed again: the next song brings nothing");
        c.lyrics_view(true);
        block(c.lyrics_prefetch());
        let asked = fake.asked();
        assert_eq!(asked.len(), 4, "only the newly eligible song on reopening");
        assert!(asked[3].contains("id=s4&"), "{asked:?}");
    }

    #[test]
    fn a_new_prefetch_cancels_the_obsolete_request() {
        use crate::transport::{Exchange, Network, Transport, TransportError, TransportResponse};
        use std::future::Future;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::{Context, Waker};

        struct Pending(Arc<AtomicUsize>);
        impl Drop for Pending {
            fn drop(&mut self) { self.0.fetch_sub(1, Ordering::SeqCst); }
        }
        struct Gate { fake: Arc<Fake>, active: Arc<AtomicUsize> }
        #[async_trait::async_trait]
        impl Transport for Gate {
            async fn get(&self, url: String, timeout: u32) -> Result<TransportResponse, TransportError> {
                if url.contains("id=first") {
                    self.active.fetch_add(1, Ordering::SeqCst);
                    let _pending = Pending(self.active.clone());
                    std::future::pending().await
                } else { self.fake.get(url, timeout).await }
            }
            async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> { self.fake.send(request).await }
            fn address_changed(&self) {}
            fn network(&self) -> Network { Network::Unmetered }
        }
        let (original, fake) = setup();
        let active = Arc::new(AtomicUsize::new(0));
        let c = Client::new(original.core.clone(), Arc::new(Gate { fake: fake.clone(), active: active.clone() }), Default::default());
        c.set_profile(NetProfile { url: "h".into(), ..Default::default() });
        let dir = nori_testdir::TempDir::new("lyrics-prefetch-cancel");
        c.settings().open(&dir.join("settings.db").to_string_lossy()).unwrap();
        c.settings().edit_by_name("lyricsOnline", "false");
        c.lyrics_view(true);
        c.core.session.register(vec![Song { id: "first".into(), ..song() }, Song { id: "second".into(), ..song() }]);
        c.core.session.set(vec![ItemKey::own("now"), ItemKey::own("first")], Some(0), false, None);
        let mut first = std::pin::pin!(c.lyrics_prefetch());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(first.as_mut().poll(&mut cx).is_pending());
        assert_eq!(active.load(Ordering::SeqCst), 1);
        // Asking again for the same entry starts no second request.
        block(c.lyrics_prefetch());
        assert_eq!(active.load(Ordering::SeqCst), 1);
        c.core.session.set(vec![ItemKey::own("now"), ItemKey::own("second")], Some(0), false, None);
        fake.answer(SYNCED);
        block(c.lyrics_prefetch());
        assert!(first.as_mut().poll(&mut cx).is_ready());
        assert_eq!(active.load(Ordering::SeqCst), 0, "the obsolete network future was dropped");
        let shown = Arc::new(Screen::default());
        block(c.lyrics_for(ItemKey::own("second"), shown.clone())).unwrap();
        assert_eq!(shown.0.lock()[0].lyrics.lines[0].text, "timed");
        assert_eq!(fake.asked().len(), 1);
        c.core.session.set(vec![ItemKey::own("now"), ItemKey::own("first")], Some(0), false, None);
        let mut cancelled = Box::pin(c.lyrics_prefetch());
        assert!(cancelled.as_mut().poll(&mut cx).is_pending());
        drop(cancelled);
        assert_eq!(active.load(Ordering::SeqCst), 0);
        let mut retry = Box::pin(c.lyrics_prefetch());
        assert!(retry.as_mut().poll(&mut cx).is_pending(), "cancelling a caller allows this entry to be warmed again");
        assert_eq!(active.load(Ordering::SeqCst), 1);
        drop(retry);
        assert_eq!(active.load(Ordering::SeqCst), 0);
        let mut removed = std::pin::pin!(c.lyrics_prefetch());
        assert!(removed.as_mut().poll(&mut cx).is_pending());
        c.core.session.set(vec![ItemKey::own("now")], Some(0), false, None);
        block(c.lyrics_prefetch());
        assert!(removed.as_mut().poll(&mut cx).is_ready());
        assert_eq!(active.load(Ordering::SeqCst), 0, "removing the upcoming entry cancels its request");
        assert_eq!(fake.asked().len(), 1);
    }

    #[test]
    fn group_lyrics_use_the_queued_members_song_when_get_song_is_unavailable() {
        use crate::Keyed;
        let (_dir, group, a, b) = crate::sources::tests::saved_group();
        let track = |source: &str, title: &str| Song {
            source: Some(source.into()), id: "1".into(), title: title.into(), artist: "Lanterns".into(), duration: 200, ..Default::default()
        };
        let target = track("b", "Harbor");
        group.core.session.register(vec![track("a", "Beacon"), target.clone()]);
        // The server no longer lists a song the group queued before its last scan.
        let gone = r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"Song not found"}}}"#;
        b.route("getLyricsBySongId", gone);
        b.route("getSong?", gone);
        b.route("lrclib.net/api/get?artist_name=Lanterns&track_name=Harbor&", r#"{"syncedLyrics":"[00:02.00]line one\n[01:00.00]line two here\n[02:00.00]a third line\n[03:00.00]and the fourth"}"#);
        let shown = Arc::new(Screen::default());
        block(group.lyrics_found(target.key(), &lrclib(), shown.clone())).unwrap();
        assert_eq!(shown.0.lock().last().unwrap().origin, LyricsOrigin::Lrclib);
        assert!(a.asked().is_empty());
        assert!(!b.asked().iter().any(|url| url.contains("getSong?")));

        let incomplete = track("a", "");
        group.core.session.register(vec![incomplete.clone()]);
        a.route("getLyricsBySongId", NONE);
        a.route("getSong?", gone);
        let result = block(group.lyrics_found(incomplete.key(), &lrclib(), Arc::new(Screen::default())));
        assert!(matches!(result, Err(crate::transport::NetError::Api { code: 70, .. })));
        assert!(a.asked().iter().any(|url| url.contains("getSong?")));
    }

    #[test]
    fn server_and_services() {
        let (c, fake) = setup();
        // Unique titles: a failing service rests per song across tests.
        c.core.session.register(vec![Song { id: "lf1".into(), title: "In Order One".into(), ..song() }, Song { id: "lf2".into(), title: "In Order Two".into(), ..song() }]);
        fake.answer(SYNCED);
        let page = Arc::new(Screen::default());
        block(c.lyrics_for(ItemKey::own("lf1"), page.clone())).unwrap();
        let got = page.0.lock().clone();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].origin.clone(), got[0].lyrics.lines[0].text.as_str()), (LyricsOrigin::Server, "timed"));
        assert_eq!(fake.asked().len(), 1, "timed server lyrics: no service asked");
        // Stale, unchanged answer: not shown again.
        c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
        fake.answer(SYNCED);
        let again = Arc::new(Screen::default());
        block(c.lyrics_for(ItemKey::own("lf1"), again.clone())).unwrap();
        assert_eq!(again.0.lock().len(), 1);
        // No server lyrics: shown once, at the end.
        fake.answer(NONE);
        let none = Arc::new(Screen::default());
        block(c.lyrics_for(ItemKey::own("lf2"), none.clone())).unwrap();
        let got = none.0.lock().clone();
        assert_eq!(got.len(), 1);
        assert!(got[0].lyrics.lines.is_empty() && got[0].origin == LyricsOrigin::Server);

        // Synced server lyrics win and failures are not cached.
        let (c, fake) = setup();
        assert!(run(&c, &song(), true, true, &lrclib()).is_empty());
        assert!(fake.asked().is_empty());
        let s = Song { title: "Offline".into(), ..song() };
        fake.fail(FailureKind::UnknownHost);
        assert_eq!(run(&c, &s, false, false, &lrclib())[0].origin, LyricsOrigin::Server);
        assert_eq!(c.core.lyrics_cache_bytes(), 0);

        // Plain service lyrics do not replace server plain and miss is cached.
        let (c, fake) = setup();
        let s = Song { title: "Plain".into(), ..song() };
        fake.answer(r#"{"plainLyrics":"just words"}"#);
        fake.answer("[]");
        assert!(run(&c, &s, true, false, &lrclib()).is_empty());
        let (c, fake) = setup();
        fake.answer(r#"{"statusCode":404}"#);
        fake.answer("[]");
        let none = run(&c, &s, false, false, &lrclib());
        assert!(none[0].lyrics.lines.is_empty() && none[0].origin == LyricsOrigin::Server);
        run(&c, &s, false, false, &lrclib());
        assert_eq!(fake.asked().len(), 2, "miss cached: {:?}", fake.asked());
    }

    #[test]
    fn cached_service_words_arrive_before_the_server_refresh() {
        struct Immediate { fake: Arc<Fake>, shown: Mutex<Vec<(LyricsPick, usize)>> }
        impl LyricsShown for Immediate {
            fn show(&self, pick: LyricsPick) { self.shown.lock().push((pick, self.fake.asked().len())); }
        }
        let (c, fake) = setup();
        let s = Song { id: "cached-before-refresh".into(), title: "Before the Rain".into(), ..song() };
        c.core.session.register(vec![s.clone()]);
        fake.answer(r#"{"statusCode":404}"#);
        fake.answer(r#"[{"duration":1022,"syncedLyrics":"[00:02.00]line one\n[01:00.00]line two here\n[02:00.00]a third line\n[03:00.00]and the fourth"}]"#);
        let found = run(&c, &s, false, false, &lrclib());
        assert_eq!(found[0].origin, LyricsOrigin::Lrclib);
        c.core.cache_put(format!("page:lyrics/{}", s.id), NONE.as_bytes().to_vec()).unwrap();
        c.core.cache_stale("page:lyrics/").unwrap();
        let before = fake.asked().len();
        fake.fail(FailureKind::Timeout);
        let screen = Arc::new(Immediate { fake: fake.clone(), shown: Mutex::new(Vec::new()) });
        block(c.lyrics_found(ItemKey::own(s.id), &lrclib(), screen.clone())).unwrap();
        let shown = screen.shown.lock();
        assert_eq!(shown[0].0.origin, LyricsOrigin::Lrclib);
        assert_eq!(shown[0].1, before, "cached words must arrive before attempting the slow server request");
        assert_eq!(fake.asked().len(), before + 1);
    }

    #[test]
    fn plain_server_lyrics_win_in_either_order() {
        use std::future::Future;
        use std::task::{Context, Waker};

        for (slow, first) in [("lrclib.net", LyricsOrigin::Server), ("getLyricsBySongId", LyricsOrigin::Lrclib)] {
            let (c, fake) = setup();
            c.core.session.register(vec![Song { id: "plain".into(), title: "Low Water".into(), artist: "The Lanterns".into(), duration: 200, ..Default::default() }]);
            fake.route("getLyricsBySongId", PLAIN);
            fake.route("lrclib.net/api/get", r#"{"plainLyrics":"line one\nline two\nline three\nline four\nline five\nline six"}"#);
            fake.route("lrclib.net/api/search", "[]");
            *fake.held_route.lock() = Some(slow.into());
            let shown = Arc::new(Screen::default());
            let asked = lrclib();
            let mut view = std::pin::pin!(c.lyrics_found(ItemKey::own("plain"), &asked, shown.clone()));
            assert!(view.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
            assert_eq!(shown.0.lock().last().unwrap().origin, first);
            fake.release();
            block(view).unwrap();
            let picks = shown.0.lock();
            let last = picks.last().unwrap();
            assert_eq!((&last.origin, last.lyrics.lines[0].text.as_str()), (&LyricsOrigin::Server, "plain words"));
        }
    }

    /// Back to a song (a quick next and previous): its timed words come first, and the server's plain
    /// ones they replaced never flash up in between.
    #[test]
    fn a_song_looked_up_again_shows_its_timed_words_only() {
        let (c, fake) = setup();
        let s = Song { id: "back-again".into(), title: "Back Again".into(), ..song() };
        c.core.session.register(vec![s.clone()]);
        fake.answer(PLAIN);
        fake.answer(r#"{"statusCode":404}"#);
        fake.answer(r#"[{"duration":1024,"syncedLyrics":"[00:02.00]line one\n[01:00.00]line two here\n[02:00.00]a third line\n[03:00.00]and the fourth"}]"#);
        let first = Arc::new(Screen::default());
        block(c.lyrics_found(ItemKey::own(s.id.clone()), &lrclib(), first.clone())).unwrap();
        assert_eq!(first.0.lock().last().map(|p| p.origin.clone()), Some(LyricsOrigin::Lrclib));
        let again = Arc::new(Screen::default());
        block(c.lyrics_found(ItemKey::own(s.id), &lrclib(), again.clone())).unwrap();
        let origins: Vec<_> = again.0.lock().iter().map(|p| p.origin.clone()).collect();
        assert_eq!(origins, [LyricsOrigin::Lrclib], "the server's plain words must not show first");
    }

    /// Every view gets its lyrics here, so a word that a service runs through a solo stands still in none of them.
    #[test]
    fn a_stretched_word_is_mended_before_it_is_shown() {
        let (c, fake) = setup();
        let s = Song { id: "stretched".into(), title: "Through the Solo".into(), ..song() };
        c.core.session.register(vec![s.clone()]);
        c.core.cache_put(format!("page:lyrics/{}", s.id), NONE.as_bytes().to_vec()).unwrap();
        fake.answer(r#"{"statusCode":404}"#);
        fake.answer(r#"[{"duration":1022,"syncedLyrics":"[00:02.00]<00:02.00>line <00:02.50>one <00:50.00>here\n[01:00.00]<01:00.00>line <01:01.00>two\n[02:00.00]<02:00.00>a <02:01.00>third\n[03:00.00]<03:00.00>the <03:01.00>fourth"}]"#);
        let screen = Arc::new(Screen::default());
        block(c.lyrics_found(ItemKey::own(s.id), &lrclib(), screen.clone())).unwrap();
        let shown = screen.0.lock().last().unwrap().lyrics.clone();
        assert!(shown.word_timed);
        assert_eq!(shown.lines.iter().map(|l| l.words.len()).collect::<Vec<_>>(), [0, 2, 2, 2]);
    }

    #[test]
    fn your_timing_stays_with_those_words() {
        let (c, fake) = setup();
        let s = Song { id: "nudged".into(), title: "Before the Rain".into(), ..song() };
        c.core.session.register(vec![s.clone()]);
        fake.answer(r#"{"statusCode":404}"#);
        fake.answer(r#"[{"duration":1022,"syncedLyrics":"[00:02.00]line one\n[01:00.00]line two here\n[02:00.00]a third line\n[03:00.00]and the fourth"}]"#);
        run(&c, &s, false, false, &lrclib());
        c.core.cache_put(format!("page:lyrics/{}", s.id), NONE.as_bytes().to_vec()).unwrap();
        let shown = || {
            let screen = Arc::new(Screen::default());
            block(c.lyrics_found(ItemKey::own(s.id.clone()), &lrclib(), screen.clone())).unwrap();
            let first = screen.0.lock()[0].clone();
            assert_eq!(first.origin, LyricsOrigin::Lrclib);
            first
        };
        let pick = shown();
        assert_eq!(pick.lyrics.timing, LyricsTiming::NotChecked);
        let measured = crate::TrackAnalysis { song_id: s.id.clone(), duration_ms: 200_000, vocal_start_ms: 12_345, ..Default::default() };
        nori_automix::store::put(&c.core.db.lock(), &measured).unwrap();
        let start = || nori_automix::store::get_with_lyrics(&c.core.db.lock(), &s.id).unwrap().unwrap().vocal_start_ms;
        let once = c.core.lyrics_nudge(ItemKey::own(s.id.clone()), pick.clone(), 1);
        assert_eq!(start(), 2_000 - nori_look::lyrics::NUDGE_STEP_MS, "AutoMix follows the edit immediately");
        let twice = c.core.lyrics_nudge(ItemKey::own(s.id.clone()), once, 1);
        assert_eq!(twice.lyrics.timing, LyricsTiming::Yours { ms: 2 * nori_look::lyrics::NUDGE_STEP_MS, automatic: None });
        assert_eq!(shown().lyrics.timing, twice.lyrics.timing, "shown again, still yours");
        assert_eq!(c.core.lyrics_yours(&crate::Keyed::key(&s), &LyricsPick { origin: LyricsOrigin::Netease, ..pick.clone() }), None, "another source's words");
        assert_eq!(c.core.lyrics_yours(&ItemKey::own("other"), &pick), None, "another song");
        assert_eq!(c.core.lyrics_nudge(ItemKey::own(s.id.clone()), shown(), 0).lyrics.timing, LyricsTiming::NotChecked);
        assert_eq!(start(), 12_345, "reset restores the measured vocal");
        assert_eq!(shown().lyrics.timing, LyricsTiming::NotChecked, "reset is forgotten for good");
    }

    fn vocal_view() -> (Arc<Client>, ItemKey, super::Screen) {
        let (c, _) = setup();
        let id = ItemKey::own("nudged");
        let measured = crate::TrackAnalysis { song_id: id.id.clone(), duration_ms: 20_000, vocal_start_ms: 500, ..Default::default() };
        nori_automix::store::put(&c.core.db.lock(), &measured).unwrap();
        let screen = super::Screen::new(Arc::new(Unseen), c.core.clone(), id.clone(), true);
        (c, id, screen)
    }

    /// A word-timed source one of whose words is off, what an earlier model made of it, and where its words are sung.
    fn corrected_words(word: usize) -> (Lyrics, Lyrics, Lyrics) {
        use crate::words::tests::{heard, LINES};
        let text = nori_lyrics::formats::from_lines(true, LINES.iter().map(|(s, l)| ((*s * 1000.) as i64, l.to_string())).collect());
        let mut sung = nori_lyrics::place::placed(&text, &heard(&LINES)).unwrap();
        sung.timing = LyricsTiming::NotChecked;
        let moved = |ms: i64| {
            let mut l = sung.clone();
            let line = &mut l.lines[0];
            line.words[word].start_ms += ms;
            match word {
                0 => line.start_ms += ms,
                _ => line.words[word - 1].end_ms = line.words[word - 1].end_ms.min(line.words[word].start_ms),
            }
            l
        };
        (moved(-400), moved(-30), sung)
    }

    fn server(lyrics: &Lyrics) -> LyricsPick {
        LyricsPick { lyrics: lyrics.clone(), origin: LyricsOrigin::Server }
    }

    /// A view's own copy, as with remote control off: nudges reach the store but not the lookup.
    fn word_view() -> (Arc<Client>, ItemKey, Arc<Screen>, super::Screen) {
        let (c, id, _) = vocal_view();
        let seen = Arc::new(Screen::default());
        let screen = super::Screen::new(seen.clone(), c.core.clone(), id.clone(), true);
        (c, id, seen, screen)
    }

    /// Moving a word within its line leaves the chart and its source one key for the listener's offset.
    #[test]
    fn an_offset_stays_with_the_words_it_was_set_on() {
        use crate::words::tests::earlier;
        let (source, old, new) = corrected_words(2);
        let key = |l: &Lyrics| nori_lyrics::timing::key("a", &LyricsOrigin::Server, l);
        assert_eq!(key(&source), key(&old));
        for current in [Some(&new), None] {
            for on_source in [false, true] {
                let (c, id, seen, screen) = word_view();
                let keep = |version: u32, chart: &Lyrics| {
                    let (key, body) = earlier(&id, &source, chart)[0].clone();
                    c.core.cache_put(key.replace("WORDS2", &format!("WORDS{version}")), body).unwrap();
                };
                if !on_source { keep(2, &old); }
                screen.show(server(&source));
                let shown = seen.0.lock().last().unwrap().clone();
                assert_eq!(shown.lyrics.lines, if on_source { &source } else { &old }.lines);
                let nudged = c.core.lyrics_nudge(id.clone(), shown, 1);
                keep(2, &old);
                if let Some(new) = current { keep(11, new); }

                // Shown again as its hearing ends, and by the next view.
                screen.show(server(&source));
                assert_eq!(seen.0.lock().last(), Some(&nudged));
                let again = Arc::new(Screen::default());
                super::Screen::new(again.clone(), c.core.clone(), id.clone(), true).show(server(&source));
                assert_eq!(again.0.lock().last(), Some(&nudged));

                c.core.lyrics_nudge(id.clone(), nudged, 0);
                screen.show(server(&source));
                assert_eq!(seen.0.lock().last().unwrap().lyrics.lines, current.unwrap_or(&old).lines);
            }
        }
    }

    #[test]
    fn word_offsets_are_readable_by_older_players() {
        let (source, old, _) = corrected_words(2);
        let (c, id, _, _) = word_view();
        let key = nori_lyrics::timing::key(&id.text(), &LyricsOrigin::Server, &source);
        let edited = c.core.lyrics_nudge(id.clone(), server(&old), 1);
        let ms = edited.lyrics.timing.offset_ms();
        let stored = || crate::db::kv_get(&c.core.db.lock(), &key).unwrap();
        assert_eq!(stored().as_deref().and_then(|v| v.parse::<i64>().ok()), Some(ms));

        // An older device can update the number without knowing which version of the words it named.
        crate::db::kv_put(&c.core.db.lock(), &key, "-150").unwrap();
        assert_eq!(c.core.lyrics_yours(&id, &server(&old)), Some(Yours { ms: -150, exact: false }));
        c.core.lyrics_nudge(id.clone(), edited, 0);
        assert!(stored().is_none());
        assert!(!c.core.lyrics_adjusted(&id));
    }

    /// An offset kept before it named its words is the source's where both have one key, as it always was.
    #[test]
    fn an_offset_from_before_stays_with_the_source() {
        use crate::words::tests::earlier;
        let (source, old, _) = corrected_words(2);
        let (c, id, seen, screen) = word_view();
        let (key, body) = earlier(&id, &source, &old)[0].clone();
        c.core.cache_put(key, body).unwrap();
        crate::db::kv_put(&c.core.db.lock(), &nori_lyrics::timing::key(&id.text(), &LyricsOrigin::Server, &source), "150").unwrap();
        screen.show(server(&source));
        let shown = seen.0.lock().last().unwrap().lyrics.clone();
        assert_eq!((&shown.lines, shown.timing), (&source.lines, LyricsTiming::Yours { ms: 150, automatic: None }));
    }

    /// The vocal check can move the source as a whole, which drops its chart, but not one the listener adjusted.
    #[test]
    fn the_vocal_check_leaves_an_adjusted_chart() {
        use crate::words::tests::earlier;
        for word in [0, 2] {
            let (source, old, _) = corrected_words(word);
            let (c, id, seen, screen) = word_view();
            let (key, body) = earlier(&id, &source, &old)[0].clone();
            c.core.cache_put(key, body).unwrap();
            screen.show(server(&source));
            let shown = seen.0.lock().last().unwrap().clone();
            assert_eq!(shown.lyrics.lines, old.lines);
            let nudged = c.core.lyrics_nudge(id.clone(), shown, 1);
            let mut checked = server(&source);
            checked.lyrics.timing = LyricsTiming::Automatic { ms: 1_200 };
            screen.show(checked.clone());
            assert_eq!(seen.0.lock().last(), Some(&nudged));
            c.core.lyrics_nudge(id.clone(), nudged, 0);
            screen.show(checked.clone());
            assert_eq!(seen.0.lock().last(), Some(&checked), "the check's shift fits only the source");
        }
    }

    fn vocal_start(c: &Client, id: &ItemKey) -> i64 {
        nori_automix::store::get_with_lyrics(&c.core.db.lock(), &id.id).unwrap().unwrap().vocal_start_ms
    }

    fn vocal_answer(start_ms: i64, timing: LyricsTiming) -> LyricsPick {
        let line = nori_model::LyricLine { start_ms, end_ms: start_ms + 1_000, text: "the first line".into(), ..Default::default() };
        LyricsPick { lyrics: Lyrics { synced: true, lines: vec![line], timing, ..Default::default() }, origin: LyricsOrigin::Server }
    }

    #[test]
    fn a_timing_given_before_the_voices_were_arranged_is_kept() {
        let (c, id, screen) = vocal_view();
        let mut pick = vocal_answer(8_000, LyricsTiming::NotChecked);
        pick.lyrics.lines[0].text = "the first line (oh yeah)".into();
        let before = nori_lyrics::timing::key(&id.text(), &pick.origin, &pick.lyrics);
        crate::db::kv_put(&c.core.db.lock(), &before, "150").unwrap();
        for _ in 0..2 {
            screen.show(pick.clone());
            let shown = c.core.lyrics_here(&id).unwrap().lyrics;
            assert_eq!((shown.lines[0].text.as_str(), shown.lines[0].backing.as_str()), ("the first line", "(oh yeah)"));
            assert_eq!(shown.timing, LyricsTiming::Yours { ms: 150, automatic: None });
            assert_eq!(crate::db::kv_get(&c.core.db.lock(), &before).unwrap(), None, "moved to the words as shown");
        }
    }

    #[test]
    fn a_late_nudge_cannot_replace_or_clear_newer_vocal_phrases() {
        use futures_util::FutureExt;

        let (c, id, screen) = vocal_view();
        let start = || vocal_start(&c, &id);
        let old = vocal_answer(2_000, LyricsTiming::NotChecked);
        screen.show(old.clone());
        let current = vocal_answer(8_000, LyricsTiming::Automatic { ms: 300 });
        screen.show(current.clone());
        assert_eq!(start(), 7_700);

        let changed = c.core.lyrics_here.moved.notified();
        let edited = c.core.lyrics_nudge(id.clone(), old.clone(), 1);
        assert_eq!(start(), 7_700, "a late edit cannot move the vocal");
        assert_eq!(c.core.lyrics_yours(&id, &old), Some(Yours { ms: edited.lyrics.timing.offset_ms(), exact: true }));
        assert_eq!(c.core.lyrics_yours(&id, &current), None);
        c.core.lyrics_nudge(id.clone(), edited, 0);
        assert_eq!(start(), 7_700, "a late reset cannot clear it either");
        assert_eq!(c.core.lyrics_yours(&id, &old), None);
        assert_eq!(c.core.lyrics_here(&id), Some(current.clone()));
        assert!(changed.now_or_never().is_none(), "neither edit wakes followers");

        let moved = c.core.lyrics_nudge(id.clone(), current, 1);
        assert_eq!(start(), 8_000 - moved.lyrics.timing.offset_ms());
        assert_eq!(c.core.lyrics_here(&id), Some(moved));
    }

    #[test]
    fn a_reset_already_accepted_still_reaches_automix_after_the_song_changes() {
        let (c, id, screen) = vocal_view();
        let checked = vocal_answer(8_000, LyricsTiming::Automatic { ms: 300 });
        screen.show(checked.clone());
        let mut reset = c.core.lyrics_nudge(id.clone(), checked, 1);
        assert_ne!(vocal_start(&c, &id), 7_700);

        // Pause the reset between updating the lyrics shown here and storing the phrases.
        reset.lyrics.timing = nori_lyrics::timing::nudged(reset.lyrics.timing, 0);
        let key = nori_lyrics::timing::key(&id.text(), &reset.origin, &reset.lyrics);
        crate::db::kv_delete(&c.core.db.lock(), &key).unwrap();
        assert!(matches!(c.core.lyrics_here.retime(&id, &mut reset), Retimed::Shown));
        let next = super::Screen::new(Arc::new(Unseen), c.core.clone(), ItemKey::own("next"), true);
        next.show(vocal_answer(4_000, LyricsTiming::NotChecked));
        c.core.apply_lyrics(&id, &reset, LyricsUpdate::Edit);
        assert_eq!(vocal_start(&c, &id), 7_700);
    }

    #[test]
    fn changing_songs_does_not_make_an_old_answer_current_again() {
        let (c, id, screen) = vocal_view();
        let old = vocal_answer(2_000, LyricsTiming::NotChecked);
        screen.show(old.clone());
        screen.show(vocal_answer(8_000, LyricsTiming::Automatic { ms: 300 }));
        let other = ItemKey::own("next");
        let next = super::Screen::new(Arc::new(Unseen), c.core.clone(), other.clone(), true);
        let shown = vocal_answer(4_000, LyricsTiming::NotChecked);
        next.show(shown.clone());
        let edited = c.core.lyrics_nudge(id.clone(), old.clone(), 1);
        assert_eq!(vocal_start(&c, &id), 7_700);
        assert_eq!(c.core.lyrics_yours(&id, &old), Some(Yours { ms: edited.lyrics.timing.offset_ms(), exact: true }));
        c.core.lyrics_nudge(id.clone(), edited, 0);
        assert_eq!(vocal_start(&c, &id), 7_700);
        assert_eq!(c.core.lyrics_here(&other), Some(shown));
    }

    #[test]
    fn service_hit_cached_and_ranked() {
        let (c, fake) = setup();
        fake.answer(r#"{"statusCode":404,"message":"not found"}"#);
        fake.answer(r#"[{"duration":1000,"syncedLyrics":"[00:01.00]far"},{"duration":1026,"plainLyrics":"close plain"},{"duration":1022,"syncedLyrics":"[00:02.00]close synced\n[01:00.00]you gotta be crazy\n[02:00.00]you gotta have a real need\n[03:00.00]you gotta sleep on your toes"}]"#);
        let got = run(&c, &song(), true, false, &lrclib());
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].origin.clone(), got[0].lyrics.lines[0].text.as_str()), (LyricsOrigin::Lrclib, "close synced"));
        let asked = fake.asked();
        assert!(asked[0].contains("track_name=Dogs&"));
        assert!(asked[1].starts_with("https://lrclib.net/api/search?track_name=Dogs&artist_name=Pink+Floyd"));
        // Cached: no request the second time.
        let again = run(&c, &song(), false, false, &lrclib());
        assert_eq!(again[0].lyrics.lines[0].text, "close synced");
        assert_eq!(fake.asked().len(), 2);
    }

    #[test]
    fn upgrading_a_pick_preserves_age_and_cannot_replace_a_newer_answer() {
        let (c, _) = setup();
        let key = best_key(&song());
        let old = br#"nori-answer1:{"lyrics":{"lines":[{"text":"old"}]},"source":"LRCLIB"}"#;
        c.core.put(&key, old.to_vec());
        c.core.db.lock().execute("UPDATE cache SET ts=1 WHERE key=?1", [&key]).unwrap();
        assert_eq!(chosen_service(&*c.core, &song()).as_deref(), Some("LRCLIB"));
        let packed = c.core.get(&key).unwrap();
        assert_ne!(packed, old);
        assert!(!c.core.fresh(&key, MISS_KEPT_MS));
        c.core.migrate(&key, old, b"stale");
        assert_eq!(c.core.get(&key).unwrap(), packed);
    }

    #[test]
    fn lyrics_cache_size_and_clear() {
        let (c, fake) = setup();
        fake.answer(r#"{"statusCode":404}"#);
        fake.answer(r#"[{"duration":1022,"syncedLyrics":"[00:02.00]line one\n[01:00.00]line two here\n[02:00.00]a third line\n[03:00.00]and the fourth"}]"#);
        assert_eq!(c.core.lyrics_cache_bytes(), 0);
        c.core.cache_put("getAlbum|1".into(), b"{}".to_vec()).unwrap();
        run(&c, &song(), false, false, &lrclib());
        let bytes = c.core.lyrics_cache_bytes();
        assert!(bytes > 100, "{bytes}");
        c.core.lyrics_cache_clear();
        assert_eq!(c.core.lyrics_cache_bytes(), 0);
        assert!(c.core.cache_get("getAlbum|1".into()).unwrap().is_some(), "other cache entries stay");
    }

    /// A sung song measured into an analyser, its first line's time, and LRCLIB's answer for it: a line
    /// per sung phrase, 1.2 s late (plus the 0.2 s lead sync.rs expects).
    fn late_lyrics() -> (nori_mix::automix::analysis::Analyzer, f64, String, u32) {
        use nori_mix::automix::analysis::Analyzer;
        use nori_mix::automix::eval::{Song as Synthetic, Style, FULL, SUNG};
        let synthetic = Synthetic { sections: vec![(4, FULL), (12, SUNG), (6, FULL), (12, SUNG), (4, FULL)], ..Synthetic::new("offset", Style::Backbeat, 112.0, 2, false) };
        let (x, truth) = synthetic.render();
        let mut a = Analyzer::new(synthetic.rate, 0);
        a.feed(&x);
        let mut lrc = String::new();
        let mut last = f64::MIN;
        for (i, (start, _)) in truth.voice.iter().enumerate() {
            if start - last > 0.3 {
                let t = start - 0.2 + 1.2;
                lrc.push_str(&format!("[{:02}:{:05.2}]lomira teshvan korupel sumidah {i} netori falquen\n", (t / 60.0) as u32, t % 60.0));
            }
            last = truth.voice[i].1;
        }
        let secs = (x.len() / synthetic.rate as usize) as u32;
        let answer = serde_json::json!({"syncedLyrics": lrc, "duration": secs, "trackName": "Offset", "artistName": "Pink Floyd"}).to_string();
        (a, truth.voice[0].0, answer, secs)
    }

    /// Lyrics of an analysed song get the offset of their times against its vocal curve.
    #[test]
    fn analysed_lyrics_get_sync_offset() {
        let (c, fake) = setup();
        let (mut a, first, answer, secs) = late_lyrics();
        nori_automix::store::put_voice(&c.core.db.lock(), "sync1", &a.take_features().voice_curve()).unwrap();
        fake.answer(&answer);
        let s = Song { id: "sync1".into(), title: "Offset".into(), duration: secs, ..song() };
        let got = run(&c, &s, false, false, &lrclib());
        let l = &got.last().expect("lyrics").lyrics;
        assert!(matches!(l.timing, LyricsTiming::Automatic { ms } if (ms - 1200).abs() < 150), "{:?}", l.timing);
        assert_eq!(l.lines[0].start_ms, ((first - 0.2 + 1.2) * 1000.0 / 10.0).round() as i64 * 10, "times unchanged");
    }

    /// Where lyrics heard to fit are sung is what AutoMix mixes around; words not checked against the voice say
    /// nothing.
    #[test]
    fn fitting_lyrics_say_where_the_song_is_sung() {
        let (c, fake) = setup();
        let (mut a, first, answer, secs) = late_lyrics();
        let measured = crate::TrackAnalysis { song_id: "sync1".into(), duration_ms: secs as i64 * 1000, vocal_start_ms: 1, vocal_end_ms: 2, ..Default::default() };
        let sung = |id: &str| nori_automix::store::get_with_lyrics(&c.core.db.lock(), id).unwrap().map(|a| (a.vocal_start_ms, a.vocal_end_ms));
        for id in ["sync1", "unheard"] {
            nori_automix::store::put(&c.core.db.lock(), &crate::TrackAnalysis { song_id: id.into(), ..measured.clone() }).unwrap();
        }
        let show = |id: &str| {
            let s = Song { id: id.into(), title: "Offset".into(), duration: secs, ..song() };
            c.core.session.register(vec![s]);
            fake.answer(NONE);
            fake.answer(&answer);
            block(c.lyrics_found(ItemKey::own(id), &lrclib(), Arc::new(Screen::default()))).unwrap();
        };
        show("unheard");
        assert_eq!(sung("unheard"), Some((1, 2)), "no voice to hear the words against");
        nori_automix::store::put_voice(&c.core.db.lock(), "sync1", &a.take_features().voice_curve()).unwrap();
        show("sync1");
        let (start, end) = sung("sync1").unwrap();
        assert!((start as f64 - first * 1000.0).abs() < 400.0, "sung from {start} ms, the voice from {first} s");
        assert!(end > secs as i64 * 1000 / 2, "to {end} ms");
    }

    #[test]
    fn server_timing_arrives_after_the_words_and_respects_edits() {
        use std::{future::Future, task::{Context, Waker}};
        let (c, fake) = setup();
        let (a, _, answer, secs) = late_lyrics();
        let song = Song { id: "server".into(), duration: secs, ..song() };
        let id = crate::Keyed::key(&song);
        c.core.session.register(vec![song]);
        c.core.session.set(vec![id.clone()], Some(0), false, None);
        c.core.session.window();
        let lrc = nori_lyrics::lrclib::pick(&serde_json::from_str(&answer).unwrap()).unwrap();
        let lines: Vec<_> = lrc.lines.iter().map(|l| serde_json::json!({"start": l.start_ms, "value": l.text})).collect();
        fake.answer(&serde_json::json!({"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[{"synced":true,"line":lines}]}}}).to_string());
        let screen = Arc::new(Screen::default());
        let asked = lrclib();
        let mut cx = Context::from_waker(Waker::noop());
        let mut lookup = std::pin::pin!(c.lyrics_found(id.clone(), &asked, screen.clone()));
        assert!(lookup.as_mut().poll(&mut cx).is_pending());
        let pick = screen.0.lock()[0].clone();
        assert_eq!(pick.origin, LyricsOrigin::Server);
        let yours = c.core.lyrics_nudge(id.clone(), pick, 1);
        c.core.analysis_finish(&id, a).unwrap().expect("stored");
        assert!(lookup.as_mut().poll(&mut cx).is_ready());
        let checked = screen.0.lock().last().unwrap().clone();
        let LyricsTiming::Yours { automatic: Some(auto), ms } = checked.lyrics.timing else { panic!("{:?}", checked.lyrics.timing) };
        assert_eq!(ms, yours.lyrics.timing.offset_ms());
        assert!((auto - 1_200).abs() < 150);
        let start = || nori_automix::store::get_with_lyrics(&c.core.db.lock(), &id.id).unwrap().unwrap().vocal_start_ms;
        assert_eq!(start(), lrc.lines[0].start_ms - ms);
        c.core.lyrics_nudge(id.clone(), checked, 0);
        assert_eq!(start(), lrc.lines[0].start_ms - auto);
    }

    /// Lyrics shown while the playing song is not measured yet are checked against its voice as soon as
    /// it is, with AutoMix off too; a song that leaves the play window is no longer waited for.
    #[test]
    fn lyrics_are_checked_once_the_playing_song_is_measured() {
        use std::future::Future;
        use std::task::{Context, Waker};
        let (c, fake) = setup();
        c.core.session.settings.open("").unwrap();
        c.core.session.settings.put(crate::settings::StoredPrefs { auto_mix: nori_settings::settings::AutoMixMode::Off, ..Default::default() });
        let (a, _, answer, secs) = late_lyrics();
        let s = Song { id: "sync2".into(), title: "Offset".into(), duration: secs, ..song() };
        let other = Song { id: "other".into(), ..s.clone() };
        c.core.session.register(vec![s.clone(), other.clone()]);
        c.core.session.set(vec![ItemKey::own(s.id.clone())], Some(0), false, None);
        c.core.session.window();
        fake.answer(NONE);
        fake.answer(&answer);
        let screen = Arc::new(Screen::default());
        let asked = lrclib();
        let mut cx = Context::from_waker(Waker::noop());
        let mut lookup = std::pin::pin!(c.lyrics_found(ItemKey::own(s.id.clone()), &asked, screen.clone()));
        assert!(lookup.as_mut().poll(&mut cx).is_pending(), "waits for the measurement");
        assert_eq!(screen.0.lock().last().map(|p| p.lyrics.timing), Some(LyricsTiming::NotChecked));
        c.core.analysis_finish(&crate::Keyed::key(&s), a).unwrap().expect("stored");
        assert!(lookup.as_mut().poll(&mut cx).is_ready());
        let timing = screen.0.lock().last().unwrap().lyrics.timing;
        assert!(matches!(timing, LyricsTiming::Automatic { ms } if (ms - 1200).abs() < 150), "{timing:?}");

        c.core.session.set(vec![ItemKey::own(other.id.clone())], Some(0), false, None);
        c.core.session.window();
        fake.answer(NONE);
        fake.answer(&answer);
        let mut lookup = std::pin::pin!(c.lyrics_found(ItemKey::own(other.id.clone()), &asked, screen.clone()));
        assert!(lookup.as_mut().poll(&mut cx).is_pending());
        c.core.session.set(vec![ItemKey::own(s.id.clone())], Some(0), false, None);
        c.core.session.window();
        assert!(lookup.as_mut().poll(&mut cx).is_ready(), "out of the play window: no longer waited for");
    }

    #[test]
    fn downloaded_lyrics_survive_an_empty_server_refresh() {
        let (c, fake) = setup();
        let s = song();
        let asked = LyricsLookup { services: vec![], plugins: false, ..lrclib() };
        c.core.download_queue(vec![s.clone()]).unwrap();
        c.core.download_done(ItemKey::own(&s.id)).unwrap();
        fake.answer(SYNCED);
        c.blocking_lyrics_for_download(ItemKey::own(&s.id));

        let read = || open(&c, &fake, &s.id, &asked);
        let first = read();
        assert_eq!(first[0].1.lyrics.lines[0].text, "timed");
        for reply in [NONE, r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"gone"}}}"#] {
            c.core.cache_stale("page:lyrics/").unwrap();
            let before = fake.asked().len();
            fake.answer(reply);
            assert_eq!(read()[0], (before, first[0].1.clone()), "show cached lyrics before refreshing");
            assert_eq!(fake.asked().len(), before + 1);
            *fake.offline.lock() = true;
            assert_eq!(read()[0].1, first[0].1, "offline after {reply}");
            *fake.offline.lock() = false;
            assert_eq!(read()[0].1, first[0].1, "online after {reply}");
            assert_eq!(fake.asked().len(), before + 1, "no repeat request on reopen");
        }
        c.core.cache_stale("page:lyrics/").unwrap();
        fake.answer(&SYNCED.replace("timed", "updated"));
        read();
        assert_eq!(read()[0].1.lyrics.lines[0].text, "updated");
    }

    #[test]
    fn cached_lyrics_survive_a_miss_only_while_the_stream_is_whole() {
        let (c, fake) = setup();
        let s = song();
        let asked = LyricsLookup { services: vec![], plugins: false, ..lrclib() };
        let shelf = Arc::new(crate::cached::Shelf::default());
        let key = format!("{}\u{1f}t:0", s.id);
        shelf.0.lock().push(key.clone());
        c.core.stream_cache_opened(shelf.clone());
        c.core.session.register(vec![s.clone()]);
        c.core.stream_cached(key);
        let read = || open(&c, &fake, &s.id, &asked);
        fake.answer(SYNCED);
        let first = read();
        for whole in [true, false] {
            if !whole { shelf.0.lock().clear(); }
            c.core.cache_stale("page:lyrics/").unwrap();
            fake.answer(NONE);
            read();
            let reopened = read();
            if whole {
                assert_eq!(reopened[0].1, first[0].1);
            } else {
                assert!(reopened[0].1.lyrics.lines.is_empty(), "evicted streams follow the server again");
            }
        }
    }

    #[test]
    fn downloaded_lyrics_retry_a_miss_when_no_words_were_saved() {
        let (c, fake) = setup();
        let s = song();
        c.settings().open("").unwrap();
        c.settings().edit_by_name("lyricsOnline", "false").unwrap();
        c.core.download_queue(vec![s.clone()]).unwrap();
        c.core.download_done(ItemKey::own(&s.id)).unwrap();
        let read = || {
            let screen = Arc::new(Screen::default());
            block(c.lyrics_for(ItemKey::own(&s.id), screen.clone())).unwrap();
            let pick = screen.0.lock().last().unwrap().clone();
            pick.lyrics
        };
        fake.answer(NONE);
        assert!(read().lines.is_empty());
        fake.answer(r#"{"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[{"synced":false,"line":[{"value":"found"}]}]}}}"#);
        assert!(read().lines.is_empty(), "a recent miss is still fresh");
        c.core.db.lock().execute("UPDATE cache SET ts = ts - ?1", [2 * 3_600_000]).unwrap();
        *fake.offline.lock() = true;
        assert!(read().lines.is_empty());
        *fake.offline.lock() = false;
        c.settings().edit_by_name("offlineMode", "true").unwrap();
        assert!(read().lines.is_empty());
        assert_eq!(fake.asked().len(), 1, "wait until online before retrying");
        c.settings().edit_by_name("offlineMode", "false").unwrap();
        let recovered = read();
        assert_eq!(recovered.lines.first().map(|l| l.text.as_str()), Some("found"));
        *fake.offline.lock() = true;
        assert_eq!(read(), recovered);
        assert_eq!(fake.asked().len(), 2);
    }

    #[test]
    fn downloaded_lyrics() {
        let (c, fake) = setup();
        let kept = Song { id: "dl-lyr".into(), title: "Paper Lanterns".into(), artist: "The Invented".into(), album: "Nowhere".into(), duration: 200, ..Default::default() };
        let other = Song { id: "st-lyr".into(), title: "Streamed Only".into(), ..kept.clone() };
        c.core.download_queue(vec![kept.clone()]).unwrap();
        c.core.download_done(ItemKey::own("dl-lyr")).unwrap();
        for s in [&kept, &other] {
            fake.answer(r#"{"statusCode":404}"#);
            fake.answer(r#"[{"duration":200,"syncedLyrics":"[00:02.00]a line made up\n[01:00.00]another made up line\n[02:00.00]a third invented one\n[03:00.00]and the last of them"}]"#);
            assert_eq!(run(&c, s, false, false, &lrclib())[0].origin, LyricsOrigin::Lrclib);
        }
        let kept_at = |c: &Client| c.core.db.lock().query_row("SELECT ts FROM cache WHERE key = ?1", [best_key(&kept)], |r| r.get::<_, i64>(0)).unwrap();
        c.core.db.lock().execute("UPDATE cache SET ts = ts - 86400000", []).unwrap();
        let aged = kept_at(&c);
        c.core.lyrics_cache_clear();
        assert_eq!(kept_at(&c), aged, "a kept pick keeps its age, which times its lookup again");
        // Offline from here.
        let asked = fake.asked().len();
        let offline = run(&c, &kept, false, false, &lrclib());
        assert_eq!((offline[0].origin.clone(), offline[0].lyrics.lines[0].text.as_str()), (LyricsOrigin::Lrclib, "a line made up"));
        assert_eq!(fake.asked().len(), asked);
        assert!(run(&c, &other, false, false, &lrclib())[0].lyrics.lines.is_empty(), "streamed song's cleared");
        c.core.download_remove(ItemKey::own("dl-lyr")).unwrap();
        c.core.lyrics_cache_clear();
        assert_eq!(c.core.lyrics_cache_bytes(), 0, "download deleted");

        // A downloaded song's lyrics open from the cache with no request, online or off; after a week the
        // server is re-asked, after showing them.
        let (c, fake) = setup();
        let s = Song { id: "dl-open".into(), title: "Harbour Of Tin".into(), artist: "The Invented".into(), album: "Nowhere".into(), duration: 200, ..Default::default() };
        let asked = LyricsLookup { services: vec![LyricsService::Lrclib, LyricsService::LyricsPlus], ..lrclib() };
        c.core.session.register(vec![s.clone()]);
        c.core.download_queue(vec![s.clone()]).unwrap();
        c.core.download_done(ItemKey::own(s.id.clone())).unwrap();
        // At download: none on the server, line-timed LRCLIB, LyricsPlus unreachable.
        fake.answer(NONE);
        fake.answer(r#"{"statusCode":404}"#);
        fake.answer(r#"[{"duration":200,"syncedLyrics":"[00:02.00]tin boats in the harbour\n[01:00.00]a lantern made of paper\n[02:00.00]nobody sings this line\n[03:00.00]and the tide goes out"}]"#);
        let first = open(&c, &fake, &s.id, &asked);
        assert_eq!(first.last().unwrap().1.origin, LyricsOrigin::Lrclib);
        let kept = |picks: &[(usize, LyricsPick)]| picks.first().is_some_and(|(_, p)| p.origin == LyricsOrigin::Lrclib && p.lyrics.lines[0].text == "tin boats in the harbour");
        let age = |ms: i64| c.core.db.lock().execute("UPDATE cache SET ts = ts - ?1", [ms]).unwrap();
        // Two hours on, online: not asked.
        age(2 * 3_600_000);
        let before = fake.asked().len();
        fake.answer(NONE);
        let online = open(&c, &fake, &s.id, &asked);
        assert!(kept(&online), "{online:?}");
        assert_eq!(fake.asked().len(), before, "opened online: {:?}", &fake.asked()[before..]);
        assert_eq!(online.len(), 1);
        fake.answers.lock().clear();
        let offline = open(&c, &fake, &s.id, &asked);
        assert!(kept(&offline), "{offline:?}");
        assert_eq!(fake.asked().len(), before, "opened offline: {:?}", &fake.asked()[before..]);
        // A week on: shown first, then the server is re-asked once.
        age(8 * DAY);
        let late = open(&c, &fake, &s.id, &asked);
        assert!(kept(&late) && late[0].0 == before, "{late:?}");
        let asked_after = &fake.asked()[before..];
        assert!(matches!(asked_after, [u] if u.contains("getLyricsBySongId")), "{asked_after:?}");

        // Song of reads downloads without server.
        let (c, fake) = setup();
        let s = Song { id: "dl-known".into(), title: "Kept Here".into(), artist: "The Invented".into(), duration: 180, ..Default::default() };
        c.core.download_queue(vec![s.clone()]).unwrap();
        c.core.download_done(ItemKey::own(s.id.clone())).unwrap();
        let got = block(c.song_of(s.id.clone())).unwrap();
        assert_eq!((got.title.as_str(), got.duration), ("Kept Here", 180));
        assert!(fake.asked().is_empty(), "{:?}", fake.asked());
    }

    /// Picks shown, each with the request count at that moment.
    struct Seen {
        fake: Arc<Fake>,
        picks: Mutex<Vec<(usize, LyricsPick)>>,
    }

    impl LyricsShown for Seen {
        fn show(&self, pick: LyricsPick) {
            self.picks.lock().push((self.fake.asked().len(), pick));
        }
    }

    fn open(c: &Client, fake: &Arc<Fake>, id: &str, asked: &LyricsLookup) -> Vec<(usize, LyricsPick)> {
        let seen = Arc::new(Seen { fake: fake.clone(), picks: Mutex::new(Vec::new()) });
        block(c.lyrics_found(ItemKey::own(id), asked, seen.clone())).unwrap();
        let picks = seen.picks.lock().clone();
        picks
    }

    const DAY: i64 = 24 * 3_600_000;

    #[test]
    fn downloads_get_their_lyrics() {
        let (c, fake) = setup();
        fake.answer(SYNCED);
        fake.answer(SYNCED);
        fake.answer(SYNCED);
        for id in ["ext-deezer-7", "dla-1", "dla-2"] {
            c.blocking_lyrics_for_download(ItemKey::own(id));
        }
        let lyrics: Vec<String> = fake.asked().into_iter().filter(|u| u.contains("getLyricsBySongId")).collect();
        assert_eq!(lyrics.len(), 3, "{lyrics:?}");
        assert!(lyrics[0].contains("id=ext-deezer-7&"), "a provider's song downloaded gets its lyrics too");
        assert!(lyrics[1].contains("id=dla-1&") && lyrics[2].contains("id=dla-2&"));
    }

}
