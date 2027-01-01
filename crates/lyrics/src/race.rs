//! Lyrics from the lyrics services (nori's, then plugins') for a song the server has no timed lyrics
//! for: each answer scored (trust.rs) and the best shown.
//!
//! The choice from last time is shown at once and kept unless it scored below [`LOW`], when the services
//! are asked again after [`LOW_RETRY_MS`]. Each service's own answers are cached (a hit for good, a miss
//! for [`MISS_KEPT_MS`]); the rest are asked in waves: the first wave together, the others only when it
//! missed or scored below [`WIDEN_BELOW`], untimed services only when nobody timed anything. A failing
//! service is rested, never cached as a miss. Provider songs are never looked up. Once the song is
//! measured, timed answers are also checked against its voice (sync.rs), and a sure offset goes out
//! with the lyrics. The lookup is one future: no thread.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use nori_time::{Duration, Instant};

use futures_util::stream::{FuturesUnordered, StreamExt};
use nori_model::{Lyrics, Song};
use nori_net::transport::Transport;
use nori_player::automix::vocal::VocalCurve;
use nori_settings::lyrics_sources::{LyricsLookup, LyricsOrigin, LyricsService};
use serde::{Deserialize, Serialize};

use crate::credits::strip_edges;
use crate::fit::{plausible, same_words, span, words};
use crate::formats::{legacy_lyrics, timing, Timing};
use crate::services::{self, Ask, LyricsMemory, Lookup, Shared};
use crate::stretched::misplaced;
use crate::sync::{self, SyncCheck, SyncKind};
use crate::trust::{name_alike, score, with_sync, Named, Other, Trust};

/// How many services are asked at once.
pub(crate) const AT_ONCE: usize = 6;
/// A miss is asked again after a week.
pub const MISS_KEPT_MS: i64 = 7 * 24 * 3_600_000;
/// An answer this sure is shown at once when evidenced (it names the song, or another agrees);
/// otherwise it waits for the first wave.
pub(crate) const SURE: f64 = 0.75;
/// Below this, the first wave's best has the other services asked.
pub(crate) const WIDEN_BELOW: f64 = 0.82;
/// Never shown below this.
pub(crate) const FLOOR: f64 = 0.4;
/// What is shown is replaced by an answer that agrees with it and scores this much more...
pub(crate) const MARGIN: f64 = 0.03;
/// ...or by one that does not agree and scores this much more.
pub(crate) const OVERRULE: f64 = 0.2;
/// A choice scored below this is asked about again after [`LOW_RETRY_MS`].
pub(crate) const LOW: f64 = 0.7;
pub(crate) const LOW_RETRY_MS: i64 = 3 * 24 * 3_600_000;
/// The user's ranking breaks near ties: the first service gets this much, the last nothing.
const RANK_BONUS: f64 = 0.03;
/// A service that failed for a song is not asked about it again for this long.
const FAILED_REST: Duration = Duration::from_secs(30 * 60);
/// A service that failed this many songs in a row rests...
const FAILURES_IN_A_ROW: u32 = 3;
/// ...for this long, for every song.
const SERVICE_REST: Duration = Duration::from_secs(10 * 60);

/// Lyrics to show, and where they came from.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct LyricsPick {
    pub lyrics: Lyrics,
    pub origin: LyricsOrigin,
}

/// Where the platform is handed each set of lyrics to show.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait LyricsShown: Send + Sync {
    fn show(&self, pick: LyricsPick);
}

/// Whether `next` replaces what is `shown`: not when it is the same lyrics read again, which would
/// restart their fade and clock.
pub fn lyrics_replaces(shown: Option<&LyricsPick>, next: &LyricsPick) -> bool {
    shown != Some(next)
}

/// Where answers are remembered: the core's response cache.
pub trait LyricsCache: Send + Sync {
    fn get(&self, key: &str) -> Option<Vec<u8>>;
    /// Whether `key` was kept less than `max_age_ms` ago.
    fn fresh(&self, key: &str, max_age_ms: i64) -> bool;
    fn put(&self, key: &str, body: Vec<u8>);
    /// Replace the old representation only if unchanged, preserving the original age.
    fn migrate(&self, key: &str, old: &[u8], new: &[u8]);
    /// The song's vocal activity curve; none before it is measured.
    fn voice(&self, _song: &Song) -> Option<VocalCurve> {
        None
    }
}

/// The prefix of every lookup cache entry: what "Clear lyrics cache" empties.
pub const CACHE_PREFIX: &str = "lyrics|";

/// One service in a race: the finest timing it can answer with, its trust, and whether it is first wave.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry {
    pub best: Timing,
    pub prior: f64,
    pub first_wave: bool,
}

impl Entry {
    pub fn of(s: LyricsService) -> Self {
        Entry { best: s.best(), prior: s.prior(), first_wave: s.first_wave() }
    }
}

/// A plugin's lyrics service, asked in the race after nori's own.
pub trait PluginLyrics: Send + Sync {
    /// Its plugin's id.
    fn plugin(&self) -> &str;
    /// Its words for `song`, what they name unknown; [`Lookup::Unreachable`] when its call failed.
    fn lookup<'a>(&'a self, song: &'a Song) -> Pin<Box<dyn Future<Output = Lookup> + Send + 'a>>;
}

/// What a plugin's service is taken to be: line-timed lyrics (the API times no words), asked in the
/// first wave, trusted like nori's own middling services.
const PLUGIN_ENTRY: Entry = Entry { best: Timing::Lines, prior: 0.8, first_wave: true };

/// One rank of a lookup: one of nori's services or a plugin's.
#[derive(Clone, Copy)]
enum Asked<'a> {
    Service(LyricsService),
    Plugin(&'a dyn PluginLyrics),
}

impl Asked<'_> {
    fn entry(self) -> Entry {
        match self {
            Asked::Service(s) => Entry::of(s),
            Asked::Plugin(_) => PLUGIN_ENTRY,
        }
    }

    fn origin(self) -> LyricsOrigin {
        match self {
            Asked::Service(s) => s.origin(),
            Asked::Plugin(p) => LyricsOrigin::Plugin { id: p.plugin().to_string() },
        }
    }

    /// Its name in the cache, and as the chosen answer's source.
    fn name(self) -> String {
        self.origin().name()
    }

    /// Its name in the log.
    fn title(self) -> String {
        match self {
            Asked::Service(s) => s.title().to_string(),
            Asked::Plugin(p) => p.plugin().to_string(),
        }
    }
}

/// Which answer is shown as answers come in. Services are ranked by position (0 best), which only breaks
/// near ties. Answers timed no better than the server's own lyrics (`server_timing`) never count.
pub struct Race {
    song: Song,
    entries: Vec<Entry>,
    prefer_words: bool,
    server_timing: Timing,
    /// Where each rank is, by rank.
    ranks: Vec<Rank>,
    /// The rank on screen.
    shown: Option<usize>,
    /// The song's vocal curve, once measured: every answer is checked against it.
    voice: Option<VocalCurve>,
    /// Whether two ranks' answers have the same words, found once as each answer comes.
    agree: Vec<Vec<bool>>,
}

/// Where a service is in the race.
enum Rank {
    /// Not asked yet.
    Waiting,
    Asking,
    /// Dropped or answered without lyrics.
    NoLyrics,
    Found(Box<Answer>),
}

struct Answer {
    lyrics: Lyrics,
    named: Named,
    /// Against the song's vocal curve, once measured.
    check: Option<SyncCheck>,
    /// Its words, for [`Race::agree`].
    words: HashSet<String>,
}

impl Race {
    pub fn new(song: &Song, entries: Vec<Entry>, prefer_words: bool, server_timing: Timing) -> Self {
        let n = entries.len();
        Race {
            song: song.clone(),
            entries,
            prefer_words,
            server_timing,
            ranks: (0..n).map(|_| Rank::Waiting).collect(),
            shown: None,
            voice: None,
            agree: vec![vec![false; n]; n],
        }
    }

    /// `rank`'s lyrics, once it answered with some.
    fn answer_of(&self, rank: usize) -> Option<&Answer> {
        match self.ranks.get(rank) {
            Some(Rank::Found(a)) => Some(a),
            _ => None,
        }
    }

    fn answered(&self, rank: usize) -> bool {
        matches!(self.ranks[rank], Rank::NoLyrics | Rank::Found(_))
    }

    /// The song's vocal curve: every timed answer, in and to come, is checked against it.
    pub fn hear(&mut self, curve: VocalCurve) {
        for r in &mut self.ranks {
            if let Rank::Found(a) = r {
                a.check = sync::check(&a.lyrics, &curve);
            }
        }
        self.voice = Some(curve);
    }

    pub fn check(&self, rank: usize) -> Option<SyncCheck> {
        self.answer_of(rank)?.check
    }

    /// `rank`'s lyrics with the offset their check is sure of.
    fn to_screen(&self, rank: usize, mut lyrics: Lyrics) -> Lyrics {
        lyrics.timing = sync::timing(self.check(rank));
        lyrics
    }

    /// Every rank's score; none without an answer or one timed no better than the server's.
    pub fn scores(&self) -> Vec<Option<Trust>> {
        let n = self.entries.len().max(1) as f64;
        (0..self.entries.len())
            .map(|r| {
                let a = self.answer_of(r)?;
                if timing(&a.lyrics) <= self.server_timing {
                    return None;
                }
                let others: Vec<Other> = (0..self.ranks.len())
                    .filter(|&o| o != r)
                    .filter_map(|o| self.answer_of(o).map(|other| Other { lyrics: &other.lyrics, named: &other.named, agrees: self.agree[r][o] }))
                    .collect();
                let len = self.ranks.len();
                let others_agree = (0..len).any(|a| a != r && (a + 1..len).any(|b| b != r && self.agree[a][b]));
                let mut t = with_sync(score(&self.song, &a.lyrics, &a.named, self.entries[r].prior, &others, others_agree, self.prefer_words), a.check.as_ref());
                t.score = (t.score + RANK_BONUS * (1.0 - r as f64 / n)).min(1.0);
                Some(t)
            })
            .collect()
    }

    /// The best (rank, score), lowest rank on ties, among `ranks`.
    fn best_of(scores: &[Option<Trust>], ranks: impl Fn(usize) -> bool) -> Option<(usize, f64)> {
        scores.iter().enumerate().filter(|(r, _)| ranks(*r)).filter_map(|(r, t)| t.map(|t| (r, t.score))).fold(None, |best, (r, s)| match best {
            Some((_, b)) if b >= s => best,
            _ => Some((r, s)),
        })
    }

    /// The best answer clearing the [`FLOOR`].
    fn leader_in(scores: &[Option<Trust>]) -> Option<(usize, f64)> {
        Self::best_of(scores, |_| true).filter(|(_, s)| *s >= FLOOR)
    }

    pub fn leader(&self) -> Option<(usize, f64)> {
        Self::leader_in(&self.scores())
    }

    /// Whether the first wave is in but for at most one straggler, which holds back neither the screen
    /// nor the second wave.
    fn first_wave_in(&self) -> bool {
        let mut wave = (0..self.entries.len()).filter(|&r| self.entries[r].first_wave && self.entries[r].best > self.server_timing);
        let out = wave.clone().filter(|&r| !self.answered(r)).take(2).count();
        out == 0 || (out == 1 && wave.nth(1).is_some())
    }

    /// `rank` answered, with lyrics and what it named, or with nothing.
    pub fn answer(&mut self, rank: usize, found: Option<(Lyrics, Named)>) {
        if self.answered(rank) {
            return;
        }
        let Some((lyrics, named)) = found.filter(|(l, _)| !l.lines.is_empty()) else {
            self.ranks[rank] = Rank::NoLyrics;
            return;
        };
        let check = self.voice.as_ref().and_then(|v| sync::check(&lyrics, v));
        let words = words(&lyrics);
        for other in 0..self.ranks.len() {
            if self.answer_of(other).is_some_and(|b| same_words(&words, &b.words)) {
                self.agree[rank][other] = true;
                self.agree[other][rank] = true;
            }
        }
        self.ranks[rank] = Rank::Found(Box::new(Answer { words, lyrics, named, check }));
    }

    /// Lyrics already on screen as `rank`'s answer: last time's choice.
    pub(crate) fn shown_already(&mut self, rank: usize, lyrics: Lyrics, named: Named) {
        self.answer(rank, Some((lyrics, named)));
        self.shown = Some(rank);
    }

    /// The ranks to ask now, best first, so that no more than `pool` are out; hopeless ones are dropped.
    pub fn next(&mut self, running: usize, pool: usize) -> Vec<usize> {
        let leader = self.leader();
        let wave_in = self.first_wave_in();
        let timed_done = self.entries.iter().enumerate().all(|(r, e)| e.best < Timing::Lines || self.answered(r));
        let widen = leader.is_none_or(|(_, score)| score < WIDEN_BELOW);
        let want_words = self.prefer_words && leader.and_then(|(r, _)| self.answer_of(r)).is_some_and(|a| timing(&a.lyrics) < Timing::Words);
        let slots = pool.saturating_sub(running);
        let mut start = Vec::new();
        for (r, (e, rank)) in self.entries.iter().zip(&mut self.ranks).enumerate() {
            if !matches!(rank, Rank::Waiting) {
                continue;
            }
            // Leave later waves waiting until their outcome can be decided.
            let ask = match e.best {
                best if best <= self.server_timing => false,
                Timing::Untimed if !timed_done => continue,
                Timing::Untimed => leader.is_none(),
                _ if e.first_wave => true,
                _ if !wave_in => continue,
                _ => widen || (want_words && e.best == Timing::Words),
            };
            if !ask {
                *rank = Rank::NoLyrics;
            } else if start.len() < slots {
                *rank = Rank::Asking;
                start.push(r);
            }
        }
        start
    }

    /// What to put on screen now. With nothing shown: the leader once sure, once the first wave is in, or
    /// at the `last`. Otherwise the leader only when strictly better and agreeing, or far better.
    pub(crate) fn choose_shown(&mut self, last: bool) -> Option<(usize, Lyrics)> {
        let scores = self.scores();
        let (leader, best) = Self::leader_in(&scores)?;
        let take = match self.shown {
            Some(r) if r == leader => false,
            Some(r) => {
                let had = scores[r].map_or(0.0, |t| t.score);
                let same = self.agree[r][leader];
                (best > had + MARGIN && same) || best > had + OVERRULE
            }
            None => (best >= SURE && self.evidenced(leader)) || (self.first_wave_in() && best >= WIDEN_BELOW) || last,
        };
        if !take {
            return None;
        }
        self.shown = Some(leader);
        self.answer_of(leader).map(|a| (leader, self.to_screen(leader, a.lyrics.clone())))
    }

    /// Whether the answer names this title, agrees with another, or matches the length with timing
    /// across the song.
    fn evidenced(&self, rank: usize) -> bool {
        let Some(Answer { lyrics, named, .. }) = self.answer_of(rank) else { return false };
        if self.agree[rank].iter().any(|&a| a) || named.title.as_deref().is_some_and(|t| name_alike(t, &self.song.title) >= 0.85) {
            return true;
        }
        let duration = self.song.duration as f64;
        let length = duration > 0.0 && named.duration_s.is_some_and(|s| (Named::seconds(s) - duration).abs() <= 2.0);
        length && span(lyrics).is_some_and(|(first, last)| {
            first as f64 <= duration * 300.0 && last as f64 >= duration * 750.0 && (last - first) as f64 >= duration * 600.0
        })
    }

    /// What is on screen, with its score and what its service named.
    pub fn chosen(&self) -> Option<(usize, Trust, &Lyrics, &Named)> {
        let r = self.shown?;
        let t = self.scores()[r]?;
        let a = self.answer_of(r)?;
        Some((r, t, &a.lyrics, &a.named))
    }

    /// The best of the rest.
    pub(crate) fn runner_up(&self) -> Option<(usize, f64)> {
        Self::best_of(&self.scores(), |r| Some(r) != self.shown)
    }
}

/// A sync check in the log: "sync 0.93 shifted +500 ms (sure 0.80), drift +0 ms".
pub(crate) fn sync_words(c: &SyncCheck) -> String {
    let kind = match c.kind {
        SyncKind::Unsure => "unsure",
        SyncKind::Fits => "fits",
        SyncKind::Shifted => "shifted",
        SyncKind::Drifts => "drifts",
        SyncKind::Poor => "poor",
    };
    format!("sync {:.2} {kind} {:+} ms (sure {:.2}), drift {:+} ms", c.score, c.offset_ms, c.confidence, c.drift_ms)
}

/// A service's cache key for a song. With a BetterLyrics key given, a miss without one is asked again.
fn cache_key(asked: Asked, song: &Song, lookup: &LyricsLookup) -> String {
    let keyed = matches!(asked, Asked::Service(LyricsService::BetterLyrics)) && !lookup.better_lyrics_key.is_empty();
    format!("{CACHE_PREFIX}{}{}|{}|{}|{}", asked.name(), if keyed { "+key" } else { "" }, song.artist, song.title, song.duration)
}

/// The part after the cache prefix that identifies picks kept for downloads.
pub const BEST_MARK: &str = "BEST|";

/// The cache key of the lyrics chosen for a song.
pub fn best_key(song: &Song) -> String {
    format!("{CACHE_PREFIX}{BEST_MARK}{}|{}|{}", song.artist, song.title, song.duration)
}

/// A service answer or the final choice. MessagePack stores fields in order, including empty
/// options; append new ones. Borrow lyrics and metadata when writing to avoid cloning every line and word.
#[derive(Serialize, Deserialize)]
struct Kept<L = Lyrics, N = Named> {
    lyrics: L,
    #[serde(default)]
    named: N,
    source: Option<String>,
    score: Option<f64>,
    /// Whether the choice was made against the song's vocal curve.
    #[serde(default)]
    measured: bool,
    /// The chosen lyrics only: whether they were chosen although their words lose their place (stretched.rs).
    #[serde(default)]
    misplaced: bool,
    /// The search could stop at good lines. If the listener later prefers words, try the remaining sources once.
    #[serde(default)]
    lines_enough: bool,
}

/// An answer's cache entry; the chosen one's also with its service, its score and whether the song was measured.
fn kept(lyrics: &Lyrics, named: &Named, chosen: Option<(Asked, f64, bool)>) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    kept_minding(lyrics, named, chosen, true, false)
}

/// [`kept`], and whether everything was done about words that lose their place.
fn kept_minding(lyrics: &Lyrics, named: &Named, chosen: Option<(Asked, f64, bool)>, minded: bool, lines_enough: bool) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    rmp_serde::to_vec(&Kept {
        lyrics,
        named,
        source: chosen.map(|c| c.0.name()),
        score: chosen.map(|c| c.1),
        measured: chosen.is_some_and(|c| c.2),
        misplaced: chosen.is_some() && minded && misplaced(lyrics),
        lines_enough,
    })
}

fn read_kept(cache: &dyn LyricsCache, key: &str, body: &[u8]) -> Option<Kept> {
    // A compact Kept array always starts with a UTF-8 continuation byte. Older answers were text.
    if matches!(body.first(), Some(0x90..=0x9f)) {
        return rmp_serde::from_slice(body).ok();
    }
    let text = String::from_utf8_lossy(body);
    let answer: Kept = match text.strip_prefix("nori-answer1:") {
        Some(json) => serde_json::from_str(json).ok()?,
        None => Kept { lyrics: legacy_lyrics(&text)?, named: Named::default(), source: None, score: None, measured: false, misplaced: false, lines_enough: false },
    };
    // A damaged entry may still be readable. Keep its original bytes if decoding was lossy.
    if matches!(text, std::borrow::Cow::Borrowed(_)) && !answer.lyrics.lines.is_empty() {
        if let Ok(new) = rmp_serde::to_vec(&answer) {
            cache.migrate(key, body, &new);
        }
    }
    Some(answer)
}

fn cached_answer(cache: &dyn LyricsCache, key: &str) -> Option<Kept> {
    read_kept(cache, key, &cache.get(key)?)
}

/// What a service answered before.
enum Remembered {
    Hit(Lyrics, Named),
    Miss,
    Unknown,
}

fn remembered(cache: &dyn LyricsCache, key: &str, song: &Song) -> Remembered {
    match cache.get(key) {
        // Credits are stripped again for entries cached before stripping; an entry that no longer reads
        // is asked again, and one that cannot be this song's is the miss it should have been.
        Some(b) if !b.is_empty() => match read_kept(cache, key, &b).map(|mut k| {
            strip_edges(&mut k.lyrics, &song.title, &song.artist);
            k
        }) {
            Some(k) if k.lyrics.lines.is_empty() => Remembered::Unknown,
            Some(k) if plausible(&k.lyrics, song) => Remembered::Hit(k.lyrics, k.named),
            Some(_) => Remembered::Miss,
            None => Remembered::Unknown,
        },
        Some(_) if cache.fresh(key, MISS_KEPT_MS) => Remembered::Miss,
        _ => Remembered::Unknown,
    }
}

/// Last time's choice for `song`, while its service is still asked, with its rank.
fn chosen_before(cache: &dyn LyricsCache, song: &Song, asked: &[Asked]) -> Option<(usize, Kept)> {
    let k = cached_answer(cache, &best_key(song))?;
    let rank = asked.iter().position(|a| Some(a.name()) == k.source)?;
    plausible(&k.lyrics, song).then_some((rank, k))
}

/// The name of the service whose lyrics were chosen for `song` last.
pub fn chosen_service(cache: &dyn LyricsCache, song: &Song) -> Option<String> {
    cached_answer(cache, &best_key(song))?.source
}

/// What a lookup asks, in rank order: the services `lookup` names, each once, then `plugins` when it
/// asks them.
fn ranks<'a>(lookup: &LyricsLookup, plugins: &'a [Arc<dyn PluginLyrics>]) -> Vec<Asked<'a>> {
    let mut services: Vec<LyricsService> = Vec::new();
    for s in &lookup.services {
        if !services.contains(s) {
            services.push(*s);
        }
    }
    services.into_iter().map(Asked::Service).chain(plugins.iter().filter(|_| lookup.plugins).map(|p| Asked::Plugin(&**p))).collect()
}

/// The last chosen service lyrics (nori's or `plugins`'), without making requests. Timed server lyrics
/// take precedence.
pub fn cached_pick(cache: &dyn LyricsCache, song: &Song, server_has_lines: bool, server_synced: bool, lookup: &LyricsLookup, plugins: &[Arc<dyn PluginLyrics>]) -> Option<LyricsPick> {
    if server_has_lines && server_synced { return None; }
    let asked = ranks(lookup, plugins);
    let (rank, Kept { mut lyrics, .. }) = chosen_before(cache, song, &asked)?;
    let server_timing = if server_has_lines { Timing::Untimed } else { Timing::Empty };
    if timing(&lyrics) <= server_timing { return None; }
    lyrics.timing = sync::timing(cache.voice(song).and_then(|voice| sync::check(&lyrics, &voice)));
    Some(LyricsPick { lyrics, origin: asked[rank].origin() })
}

/// Services that failed lately: for which song (cache key) and when, and each one's failures in a row.
#[derive(Default)]
pub(crate) struct Failures {
    songs: Vec<(String, Instant)>,
    services: Vec<(LyricsService, u32, Option<Instant>)>,
}
/// How many songs' failures are remembered.
const FAILURES_KEPT: usize = 64;

impl Failures {
    /// Whether `service` should not be asked about the song under `key` now.
    fn resting(&self, service: LyricsService, key: &str, now: Instant) -> bool {
        let song = self.songs.iter().any(|(k, at)| k == key && now.duration_since(*at) < FAILED_REST);
        let all = self.services.iter().any(|(s, _, until)| *s == service && until.is_some_and(|u| now < u));
        song || all
    }

    fn failed(&mut self, service: LyricsService, key: String, now: Instant) {
        if self.songs.len() >= FAILURES_KEPT {
            self.songs.remove(0);
        }
        self.songs.push((key, now));
        match self.services.iter_mut().find(|(s, _, _)| *s == service) {
            Some(e) => {
                e.1 += 1;
                if e.1 >= FAILURES_IN_A_ROW {
                    e.1 = 0;
                    e.2 = Some(now + SERVICE_REST);
                }
            }
            None => self.services.push((service, 1, None)),
        }
    }

    fn answered(&mut self, service: LyricsService) {
        self.services.retain(|(s, _, _)| *s != service);
    }
}

/// Looks `song` up with the services `lookup` names, then `plugins`, the server's own lyrics (described by
/// `server_has_lines`, `server_synced`) already shown. Each choice goes to `shown`; with nothing from
/// the server or anyone, an empty server answer goes out at the end. Returns the log line of the choice
/// ("lyrics: chose BiniLyrics (0.91, word-timed), runner-up LRCLIB (0.84)").
#[allow(clippy::too_many_arguments)]
pub async fn lookup(
    transport: &dyn Transport,
    cache: &dyn LyricsCache,
    song: &Song,
    server_has_lines: bool,
    server_synced: bool,
    lookup: &LyricsLookup,
    shown: &dyn LyricsShown,
    memory: &LyricsMemory,
    plugins: &[Arc<dyn PluginLyrics>],
) -> Option<String> {
    let none = || LyricsPick { lyrics: Lyrics::default(), origin: LyricsOrigin::Server };
    let services = ranks(lookup, plugins);
    if services.is_empty() || (server_has_lines && server_synced) {
        if !server_has_lines {
            shown.show(none());
        }
        return None;
    }
    let server_timing = if server_has_lines { Timing::Untimed } else { Timing::Empty };
    let mut race = Race::new(song, services.iter().map(|s| s.entry()).collect(), lookup.prefer_words, server_timing);
    if let Some(v) = cache.voice(song) {
        race.hear(v);
    }
    // Last time's choice: shown at once, and final unless it scored low (or no longer fits the voice)
    // and a few days passed, or it was chosen before the song was measured and the check now finds a problem, or
    // before words that lose their place were minded: then at once, the problem weighed in.
    let mut before: Option<(usize, f64)> = None;
    let shared = Shared::over(memory);
    let keys: Vec<String> = services.iter().map(|s| cache_key(*s, song, lookup)).collect();
    let resting = |rank: usize, now| match services[rank] {
        Asked::Service(s) => memory.failures.lock().resting(s, &keys[rank], now),
        Asked::Plugin(_) => false,
    };
    let mut minded = true;
    let mut cached_only = false;
    if let Some((rank, Kept { mut lyrics, mut named, score, measured, misplaced: weighed, lines_enough, .. })) = chosen_before(cache, song, &services).filter(|c| timing(&c.1.lyrics) > server_timing) {
        let was = score.unwrap_or(0.0);
        let check = race.voice.as_ref().and_then(|v| sync::check(&lyrics, v));
        let mut on_screen = lyrics.clone();
        on_screen.timing = sync::timing(check);
        shown.show(LyricsPick { lyrics: on_screen, origin: services[rank].origin() });
        let mut line = format!("lyrics: kept {} ({was:.2}, {})", services[rank].title(), timing(&lyrics).words());
        if let Some(c) = &check {
            line.push_str(&format!(", {}", sync_words(c)));
        }
        let misfit = check.is_some_and(|c| matches!(c.kind, SyncKind::Drifts | SyncKind::Poor));
        let lost = !weighed && misplaced(&lyrics);
        let recheck = (lookup.prefer_words && lines_enough) || (!measured && (misfit || check.is_some_and(|c| c.kind == SyncKind::Shifted))) || lost;
        if !recheck && ((was >= LOW && !misfit) || cache.fresh(&best_key(song), LOW_RETRY_MS)) {
            // The first choice may have arrived before the audio. Compare the saved answers
            // once, even if the winner looks plausible. This never widens the network lookup.
            if measured || race.voice.is_none() {
                nori_model::alog::info(&line);
                return Some(line);
            }
            cached_only = true;
        }
        // NetEase's line times, which say where such words are, came with its answer and were not kept.
        if lost && matches!(services[rank], Asked::Service(LyricsService::Netease)) {
            let again = if resting(rank, memory.clock.now()) { Err(Unanswered) } else { ask(transport, cache, lookup, &shared, services[rank], &keys[rank], song).await };
            minded = again.is_ok();
            if let Ok(Some((l, n))) = again.map(|a| a.filter(|(l, _)| timing(l) >= timing(&lyrics))) {
                let mut on_screen = l.clone();
                on_screen.timing = sync::timing(race.voice.as_ref().and_then(|v| sync::check(&l, v)));
                shown.show(LyricsPick { lyrics: on_screen, origin: services[rank].origin() });
                (lyrics, named) = (l, n);
            } else if minded {
                // It has nothing as good any more: what it gave before stays.
                if let Ok(body) = kept(&lyrics, &named, None) {
                    cache.put(&keys[rank], body);
                }
            }
        }
        race.shown_already(rank, lyrics, named);
        before = Some((rank, was));
    }
    let now = memory.clock.now();
    for (rank, key) in keys.iter().enumerate() {
        if race.answered(rank) || race.entries[rank].best <= server_timing {
            continue;
        }
        match remembered(cache, key, song) {
            Remembered::Hit(l, n) => race.answer(rank, Some((l, n))),
            Remembered::Miss => race.answer(rank, None),
            Remembered::Unknown if cached_only || resting(rank, now) => race.answer(rank, None),
            Remembered::Unknown => {}
        }
    }
    let asking = |rank: usize| {
        let answer = ask(transport, cache, lookup, &shared, services[rank], &keys[rank], song);
        async move { answer.await.unwrap_or(None) }
    };
    if cached_only {
        // Keep the original unless the same text scores better and fits the recording as supplied.
        if let Some((rank, _)) = race.leader() {
            let better = race.shown.is_some_and(|old| {
                race.agree[old][rank] && race.check(rank).is_some_and(|c| {
                    c.kind == SyncKind::Fits && race.check(old).is_none_or(|was| c.score > was.score + MARGIN)
                })
            });
            if better {
                if let Some((rank, lyrics)) = race.choose_shown(true) {
                    shown.show(LyricsPick { lyrics, origin: services[rank].origin() });
                }
            }
        }
    } else {
        run_race(&mut race, asking, |rank, lyrics| shown.show(LyricsPick { lyrics, origin: services[rank].origin() })).await;
    }
    let Some((rank, trust, lyrics, named)) = race.chosen() else {
        if !server_has_lines {
            shown.show(none());
        }
        return None;
    };
    let chosen = Some((services[rank], trust.score, race.voice.is_some()));
    if let Ok(body) = kept_minding(lyrics, named, chosen, minded, !lookup.prefer_words && !lyrics.word_timed) {
        cache.put(&best_key(song), body);
    }
    let mut line = format!("lyrics: chose {} ({:.2}, {})", services[rank].title(), trust.score, timing(lyrics).words());
    if let Some((r, s)) = race.runner_up() {
        line.push_str(&format!(", runner-up {} ({s:.2})", services[r].title()));
    }
    if let Some((r, was)) = before {
        line.push_str(&format!(", was {} ({was:.2})", services[r].title()));
    }
    for (r, service) in services.iter().enumerate() {
        if let Some(c) = race.check(r) {
            line.push_str(&format!("; {} {}", service.title(), sync_words(&c)));
        }
    }
    nori_model::alog::info(&line);
    Some(line)
}

/// Runs `race` out: each rank `ask`ed once it may be, no more than [`AT_ONCE`] out, and every choice
/// handed to `show` as it is made.
async fn run_race<F: Future<Output = Option<(Lyrics, Named)>>>(race: &mut Race, ask: impl Fn(usize) -> F, show: impl Fn(usize, Lyrics)) {
    let ask = &ask;
    let mut out = FuturesUnordered::new();
    loop {
        for rank in race.next(out.len(), AT_ONCE) {
            out.push(async move { (rank, ask(rank).await) });
        }
        let last = out.is_empty();
        if let Some((rank, lyrics)) = race.choose_shown(last) {
            show(rank, lyrics);
        }
        if last {
            break;
        }
        let Some((rank, answer)) = out.next().await else { break };
        race.answer(rank, answer);
    }
}

/// A service that could not be asked, which says nothing about what it has.
struct Unanswered;

/// Asks one service and caches its answer, credits stripped; a failure is only rested in memory.
async fn ask(transport: &dyn Transport, cache: &dyn LyricsCache, lookup: &LyricsLookup, shared: &Shared, asked: Asked<'_>, key: &str, song: &Song) -> Result<Option<(Lyrics, Named)>, Unanswered> {
    let answered = |service| shared.memory.failures.lock().answered(service);
    let found = match asked {
        Asked::Service(service) => services::ask(service, &Ask::new(transport, lookup, shared, service), song).await,
        Asked::Plugin(p) => p.lookup(song).await,
    };
    match (found, asked) {
        (Lookup::Found(mut l, named), _) => {
            if let Asked::Service(service) = asked {
                answered(service);
            }
            strip_edges(&mut l, &song.title, &song.artist);
            if l.lines.is_empty() || !plausible(&l, song) {
                nori_model::alog::info(&format!("{} lyrics do not fit the song: taken as a miss", asked.title()));
                cache.put(key, Vec::new());
                return Ok(None);
            }
            if let Ok(body) = kept(&l, &named, None) {
                cache.put(key, body);
            }
            Ok(Some((l, named)))
        }
        (Lookup::Missing, _) => {
            if let Asked::Service(service) = asked {
                answered(service);
            }
            cache.put(key, Vec::new());
            Ok(None)
        }
        (Lookup::Failed, Asked::Service(service)) => {
            shared.memory.failures.lock().failed(service, key.to_string(), shared.memory.clock.now());
            Err(Unanswered)
        }
        // The device was offline (or a plugin's call failed): asked again the next time, not rested.
        (Lookup::Failed | Lookup::Unreachable, _) => Err(Unanswered),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fit::tests::timed;
    use crate::services::tests::{block, song, Web};
    use nori_net::transport::FailureKind;
    use parking_lot::Mutex;
    use serde_json::json;
    use std::collections::{HashMap, HashSet};

    // ---- what the screen takes ---------------------------------------------------------------------------

    fn pick(text: &str, origin: LyricsOrigin) -> LyricsPick {
        let line = nori_model::LyricLine { start_ms: 1000, end_ms: 2000, text: text.into(), ..Default::default() };
        LyricsPick { lyrics: Lyrics { synced: true, word_timed: false, lines: vec![line], ..Default::default() }, origin }
    }

    #[test]
    fn same_lyrics_do_not_replace() {
        let shown = pick("hold on", LyricsOrigin::Lrclib);
        assert!(lyrics_replaces(None, &shown), "anything over nothing");
        assert!(!lyrics_replaces(Some(&shown), &pick("hold on", LyricsOrigin::Lrclib)), "the lookup run again");
        assert!(lyrics_replaces(Some(&shown), &pick("let go", LyricsOrigin::Lrclib)), "other words");
        assert!(lyrics_replaces(Some(&shown), &pick("hold on", LyricsOrigin::Binilyrics)), "another source's");
        let mut untimed = pick("hold on", LyricsOrigin::Lrclib);
        untimed.lyrics.synced = false;
        assert!(lyrics_replaces(Some(&shown), &untimed), "other timing");
    }

    // ---- the race, answer by answer ----------------------------------------------------------------------

    /// Six invented lines, and six others: two songs' words.
    const OURS: [&str; 6] = ["first line of the song", "line two goes here", "a third one follows", "and then the fourth", "the chorus comes around", "and the chorus ends"];
    const THEIRS: [&str; 6] = ["something else entirely", "nothing alike at all", "words of another tune", "a verse we never heard", "somebody else's chorus", "and a different ending"];

    fn tune() -> Song {
        Song { title: "Glass Harbour".into(), artist: "The Lanterns".into(), album: "Low Tide".into(), duration: 180, ..Default::default() }
    }

    /// `lines` over the song, a line every nine seconds from ten, word-timed or line-timed.
    fn words(lines: &[&str], word_timed: bool) -> Lyrics {
        let at: Vec<(i64, &str)> = (0..18).map(|i| (10_000 + i * 9_000, lines[i as usize % lines.len()])).collect();
        timed(&at, word_timed)
    }

    fn naming(title: &str) -> Named {
        Named::new(title, "The Lanterns", "", 180.0)
    }

    const W: Timing = Timing::Words;
    const L: Timing = Timing::Lines;
    const U: Timing = Timing::Untimed;

    fn entry(prior: f64, first_wave: bool, best: Timing) -> Entry {
        Entry { best, prior, first_wave }
    }

    #[test]
    fn wrong_songs_lose() {
        // A service that matches loosely and names nothing answers first, word by word, with another song;
        // LRCLIB (line by line, naming the song) and Unison (word by word) have this one's words.
        let mut r = Race::new(&tune(), vec![entry(0.9, true, W), entry(0.85, true, W), entry(0.85, true, W)], true, Timing::Empty);
        assert_eq!(r.next(0, 6), [0, 1, 2]);
        r.answer(0, Some((words(&THEIRS, true), Named::default())));
        assert_eq!(r.choose_shown(false), None, "a lone answer naming nothing waits for the first wave");
        r.answer(1, Some((words(&OURS, false), naming("Glass Harbour"))));
        r.answer(2, Some((words(&OURS, true), Named::default())));
        let scores = r.scores();
        assert!(scores[0].unwrap().score + OVERRULE < scores[2].unwrap().score, "outvoted: {:?}", scores[0]);
        let (rank, _) = r.choose_shown(false).expect("shown");
        assert_eq!(rank, 2, "the word-timed answer the others agree with");
        assert!(r.runner_up().is_some_and(|(r, _)| r == 1));

        // Other songs words never replace shown.
        let (web, cache) = (Web::default(), Kept::default());
        // LRCLIB's lines; Unison, below it, times words - but of another song, and a fragment of one.
        lrclib_synced(&web, &lrc(&OURS, false));
        unison(&web, &lrc(&THEIRS[..3], true));
        let s = Song { title: "Glass Harbour".into(), id: "stable".into(), ..song() };
        let picks = run(&web, &cache, &s, (false, false), &asked(&[LyricsService::Lrclib, LyricsService::Unison]));
        assert_eq!(picks.len(), 1, "shown once: {:?}", picks.iter().map(|p| p.origin.clone()).collect::<Vec<_>>());
        assert_eq!((picks[0].origin.clone(), picks[0].lyrics.lines[0].text.as_str()), (LyricsOrigin::Lrclib, OURS[0]));

        // Fragments are misses even cached.
        let (web, cache) = (Web::default(), Kept::default());
        let s = Song { title: "Fragment".into(), ..song() };
        let only = asked(&[LyricsService::Unison]);
        unison(&web, "[00:05.00]<00:05.00>la <00:05.50>la\n[00:09.00]<00:09.00>line <00:09.50>two\n[00:13.00]three\n[00:17.00]<00:17.00>la <00:17.50>la\n");
        let picks = run(&web, &cache, &s, (false, false), &only);
        assert_eq!(picks, [LyricsPick { lyrics: Lyrics::default(), origin: LyricsOrigin::Server }], "nothing found");
        assert_eq!(cache.0.lock().values().next(), Some(&Vec::new()), "kept as a miss");
        // The same fragment, kept for good by a build before the check: not shown either.
        let (web, cache) = (Web::default(), Kept::default());
        let junk = crate::lyrics::from_lrc("[00:05.00]la la\n[00:09.00]line two\n[00:13.00]la la\n");
        cache.put(&cache_key(Asked::Service(LyricsService::Unison), &s, &only), format!("nori-lyrics-1\n{}", serde_json::to_string(&junk).unwrap()).into_bytes());
        assert_eq!(run(&web, &cache, &s, (false, false), &only)[0].origin, LyricsOrigin::Server);
        assert!(web.asked().is_empty(), "a miss for the week, not asked again");
    }

    #[test]
    fn timing_ranks() {
        // First wave: two agreeing line-timed answers, scoring well; second wave: a word timer, asked
        // only when words are preferred.
        let wave = || vec![entry(0.95, true, W), entry(0.9, true, W), entry(0.75, false, W)];
        let answered = |prefer: bool| {
            let mut r = Race::new(&tune(), wave(), prefer, Timing::Empty);
            assert_eq!(r.next(0, 6), [0, 1]);
            r.answer(0, Some((words(&OURS, false), naming("Glass Harbour"))));
            r.answer(1, Some((words(&OURS, false), naming("Glass Harbour"))));
            r
        };
        let mut r = answered(true);
        assert!(r.leader().is_some_and(|(_, s)| s >= WIDEN_BELOW), "agreeing line-timed answers score well: {:?}", r.leader());
        assert_eq!(r.next(0, 6), [2], "the word-timing service is asked all the same");
        let mut lines_will_do = answered(false);
        assert!(lines_will_do.next(0, 6).is_empty(), "words not preferred: a good line-timed answer is enough");

        // Named line timing beats unbacked word timing.
        let mut r = Race::new(&tune(), vec![entry(0.85, true, W), entry(0.85, true, W)], true, Timing::Empty);
        r.next(0, 6);
        r.answer(0, Some((words(&OURS, false), naming("Glass Harbour"))));
        r.answer(1, Some((words(&THEIRS, true), Named::default())));
        assert_eq!(r.choose_shown(true).map(|x| x.0), Some(0), "the answer naming the song, though timed by line");
        // A third answer with the named one's words, timed word by word, then wins over both.
        let mut three = Race::new(&tune(), vec![entry(0.85, true, W), entry(0.85, true, W), entry(0.9, true, W)], true, Timing::Empty);
        three.next(0, 6);
        three.answer(0, Some((words(&OURS, false), naming("Glass Harbour"))));
        three.answer(1, Some((words(&THEIRS, true), Named::default())));
        three.answer(2, Some((words(&OURS, true), naming("Glass Harbour"))));
        assert_eq!(three.choose_shown(true).map(|x| x.0), Some(2));

        // Word timed words win over line timed ones.
        let (web, cache) = (Web::default(), Kept::default());
        unison(&web, &lrc(&OURS, true));
        lrclib_synced(&web, &lrc(&OURS, false));
        let s = Song { title: "Glass Harbour".into(), id: "both".into(), ..song() };
        let picks = run(&web, &cache, &s, (true, false), &asked(&[LyricsService::Lrclib, LyricsService::Unison]));
        assert_eq!(picks.last().unwrap().origin, LyricsOrigin::Unison);
        assert!(picks.last().unwrap().lyrics.word_timed);
    }

    #[test]
    fn junk_loses() {
        // Word-timed, but one line over and over with a credit and a placeholder left in the middle.
        let junk: Vec<(i64, &str)> = (0..18).map(|i| (10_000 + i * 9_000, match i {
            6 => "Lyrics by: Some Person",
            12 => "[Instrumental]",
            _ => "la la la",
        })).collect();
        let mut r = Race::new(&tune(), vec![entry(0.9, true, W), entry(0.85, true, W)], true, Timing::Empty);
        r.next(0, 6);
        r.answer(0, Some((timed(&junk, true), naming("Glass Harbour"))));
        r.answer(1, Some((words(&OURS, false), naming("Glass Harbour"))));
        let s = r.scores();
        assert!(s[0].unwrap().penalty > 0.2, "{:?}", s[0]);
        assert_eq!(r.choose_shown(true).map(|x| x.0), Some(1));

        // Credits stripped before scoring.
        let (web, cache) = (Web::default(), Kept::default());
        let s = Song { title: "Glass Harbour".into(), id: "credited".into(), ..song() };
        let body = format!("[00:00.00]Lyrics by: Some Person\n[00:02.00]Composed by: Another Person\n{}[03:50.00]Transcribed by A. Listener\n", lrc(&OURS, false));
        unison(&web, &body);
        let picks = run(&web, &cache, &s, (false, false), &asked(&[LyricsService::Unison]));
        let l = &picks.last().unwrap().lyrics;
        assert_eq!((l.lines.len(), l.lines[0].text.as_str(), l.lines[0].start_ms), (18, OURS[0], 10_000));
        let kept = cached_answer(&cache, &cache_key(Asked::Service(LyricsService::Unison), &s, &asked(&[LyricsService::Unison]))).unwrap();
        assert_eq!(kept.lyrics.lines.len(), 18, "the cached copy is already clean");
    }

    #[test]
    fn matching_length_and_full_timing_show_early() {
        for (length, short, early) in [(180.0, false, true), (182.0, false, true), (178_000.0, false, true), (183.0, false, false), (0.0, false, false), (180.0, true, false)] {
            let mut r = Race::new(&tune(), vec![entry(0.85, true, W); 3], true, Timing::Empty);
            r.next(0, 6);
            let mut lyrics = words(&OURS, true);
            if short {
                for line in &mut lyrics.lines { line.start_ms /= 4; }
            }
            r.answer(1, Some((lyrics, Named::new("", "", "", length))));
            assert_eq!(r.choose_shown(false).is_some(), early, "length {length}, short {short}");
        }
    }

    #[test]
    fn shown_replaced() {
        let mut r = Race::new(&tune(), vec![entry(0.85, true, W), entry(0.85, true, W), entry(0.85, true, W)], true, Timing::Empty);
        r.next(0, 6);
        r.answer(1, Some((words(&OURS, false), naming("Glass Harbour"))));
        assert_eq!(r.choose_shown(false).map(|x| x.0), Some(1), "sure, and naming the song: shown at once");
        let mut alike = words(&OURS, false);
        alike.lines[0].text = "first line of this song".into();
        r.answer(0, Some((alike, naming("Glass Harbour"))));
        assert_eq!(r.choose_shown(false), None, "timed alike and scored alike: no swap");
        r.answer(2, Some((words(&OURS, true), naming("Glass Harbour"))));
        assert_eq!(r.choose_shown(false).map(|x| x.0), Some(2), "word timing of the same words: strictly better");

        // Server untimed not replaced by untimed.
        let mut r = Race::new(&tune(), vec![entry(0.85, true, W), entry(0.7, false, U)], true, Timing::Untimed);
        assert_eq!(r.next(0, 6), [0]);
        r.answer(0, None);
        assert!(r.next(0, 6).is_empty(), "an untimed service cannot beat the server's words");
        let mut plain = words(&OURS, false);
        plain.synced = false;
        let mut s = Race::new(&tune(), vec![entry(0.85, true, U)], true, U);
        s.answer(0, Some((plain, Named::default())));
        assert_eq!(s.choose_shown(true), None);
    }

    // ---- checked against the song's voice ----------------------------------------------------------------

    /// A synthetic song with a sung line at known times, its curve, and a song record of its length.
    fn measured() -> (Song, nori_player::automix::vocal::VocalCurve, Vec<Vec<(f64, f64)>>) {
        use nori_player::automix::eval::{Song as Synthetic, Style, FULL, SUNG};
        let synthetic = Synthetic { sections: vec![(4, FULL), (12, SUNG), (6, FULL), (12, SUNG), (4, FULL)], ..Synthetic::new("race", Style::Backbeat, 112.0, 2, false) };
        let (curve, phrases, secs) = crate::sync::tests::sung(&synthetic);
        (Song { duration: secs.round() as u32, ..tune() }, curve, phrases)
    }

    #[test]
    fn voice_fit_beats_drifting_timing() {
        let (s, curve, phrases) = measured();
        let named = Named::new("Glass Harbour", "The Lanterns", "", s.duration as f64);
        let fits = crate::sync::tests::lyrics(&phrases, true, false, &|t| t);
        // The same words, timed by word, but a bar and a half late in the second half: another version's.
        let mid = phrases[phrases.len() / 2][0].0 - 0.1;
        let other_version = crate::sync::tests::lyrics(&phrases, true, true, &|t| if t < mid { t } else { t + 3.2 });
        let race = |voice: bool| {
            let mut r = Race::new(&s, vec![entry(0.9, true, W), entry(0.85, true, W)], true, Timing::Empty);
            if voice {
                r.hear(curve.clone());
            }
            r.next(0, 6);
            r.answer(0, Some((other_version.clone(), named.clone())));
            r.answer(1, Some((fits.clone(), named.clone())));
            r
        };
        let mut deaf = race(false);
        assert_eq!(deaf.choose_shown(true).map(|x| x.0), Some(0), "unmeasured, word timing wins as before");
        assert!(deaf.scores()[0].unwrap().sync.is_none());
        let mut hearing = race(true);
        let scores = hearing.scores();
        assert_eq!(hearing.check(0).map(|c| c.kind), Some(SyncKind::Drifts), "{:?}", hearing.check(0));
        assert_eq!(hearing.check(1).map(|c| c.kind), Some(SyncKind::Fits), "{:?}", hearing.check(1));
        assert!(scores[1].unwrap().score > scores[0].unwrap().score, "{scores:?}");
        assert_eq!(hearing.choose_shown(true).map(|x| x.0), Some(1), "the timing that fits the voice");
    }

    #[test]
    fn late_lyrics_carry_offset() {
        let (s, curve, phrases) = measured();
        let late = crate::sync::tests::lyrics(&phrases, true, false, &|t| t + 1.0);
        let mut r = Race::new(&s, vec![entry(0.9, true, W)], true, Timing::Empty);
        r.hear(curve);
        r.next(0, 6);
        r.answer(0, Some((late, Named::new("Glass Harbour", "The Lanterns", "", s.duration as f64))));
        let (_, shown) = r.choose_shown(true).expect("shown");
        assert!((shown.timing.offset_ms() - 1000).abs() < 120, "{:?}", shown.timing);
        assert!(sync_words(&r.check(0).unwrap()).starts_with("sync 0."), "{}", sync_words(&r.check(0).unwrap()));
        let pick = |lyrics| LyricsPick { lyrics, origin: LyricsOrigin::Lrclib };
        assert!(lyrics_replaces(Some(&pick(shown.clone())), &pick(Lyrics { timing: Default::default(), ..shown })), "another offset is other lyrics to show");
    }

    /// Venom (testdata/rap/venom): its curve, the song, what each answer named, and the answers of LyricsPlus and
    /// BetterLyrics (Apple's line timing, on time), and LRCLIB (timed loosely: its lines start a little early and
    /// its words are squeezed, so a repeating beat suggests a spurious one-second correction).
    fn venom() -> (nori_player::automix::vocal::VocalCurve, Song, Named, [Lyrics; 3]) {
        let (curve, answers) = crate::sync::tests::real_song("rap/venom");
        let of = |service: &str| answers.iter().find(|a| a.0 == service).unwrap().1.clone();
        let s = Song { title: "Venom".into(), artist: "Eminem".into(), duration: 270, ..Default::default() };
        (curve, s, Named::new("Venom", "Eminem", "", 270.0), [of("LyricsPlus"), of("BetterLyrics"), of("Lrclib")])
    }

    #[test]
    fn lyrics_on_time_beat_mistimed_words_without_applying_a_spurious_shift() {
        let (curve, s, named, [plus, better, lrclib]) = venom();
        let mut r = Race::new(&s, vec![Entry::of(LyricsService::LyricsPlus), Entry::of(LyricsService::BetterLyrics), Entry::of(LyricsService::Lrclib)], true, Timing::Empty);
        r.hear(curve);
        r.next(0, 6);
        // On screen first: it answered first, or was chosen before the song was measured.
        r.shown_already(2, lrclib, named.clone());
        let check = r.check(2).unwrap();
        assert!(check.offset_ms > 500, "{check:?}");
        assert_eq!((check.kind, check.applied_ms()), (SyncKind::Poor, 0));
        r.answer(0, Some((plus, named.clone())));
        r.answer(1, Some((better, named)));
        assert_eq!(r.check(1).map(|c| c.kind), Some(SyncKind::Fits));
        let shown = r.choose_shown(true).map(|x| x.0);
        assert!(matches!(shown, Some(0 | 1)), "on time as they are, Apple's lines replace it: {shown:?}, {:?}", r.scores());
    }

    #[test]
    fn a_plausible_pick_is_compared_with_cached_alternatives_once_without_requests() {
        let (song, curve, phrases) = measured();
        let named = Named::new("Glass Harbour", "The Lanterns", "", song.duration as f64);
        // A service anticipating the singer still passes the global shift threshold.
        let lines = crate::sync::tests::lyrics(&phrases, true, true, &|t| t - 0.12);
        let words = crate::sync::tests::lyrics(&phrases, true, true, &|t| t + 0.1);
        assert_eq!(sync::check(&lines, &curve).unwrap().kind, SyncKind::Fits);
        let lookup = asked(&[LyricsService::LyricsPlus, LyricsService::Lrclib, LyricsService::BetterLyrics]);
        let cache = Kept(Default::default(), Default::default(), Some(curve));
        let web = Web::default();
        cache.put(&best_key(&song), super::kept(&lines, &named, Some((Asked::Service(LyricsService::Lrclib), 0.94, false))).unwrap());
        cache.put(&cache_key(Asked::Service(LyricsService::LyricsPlus), &song, &lookup), super::kept(&words, &named, None).unwrap());
        let (picks, said) = run_saying(&web, &cache, &song, (false, false), &lookup);
        assert_eq!(picks.first().unwrap().origin, LyricsOrigin::Lrclib);
        assert_eq!(picks.last().unwrap().origin, LyricsOrigin::LyricsPlus, "{said:?}");
        let (again, kept) = run_saying(&web, &cache, &song, (false, false), &lookup);
        assert_eq!(again, [picks.last().unwrap().clone()]);
        assert!(kept.is_some_and(|s| s.starts_with("lyrics: kept")));
        assert!(web.asked().is_empty());
    }

    #[test]
    fn a_real_offset_also_reopens_an_unmeasured_choice_once() {
        let (song, curve, phrases) = measured();
        let named = Named::new("Glass Harbour", "The Lanterns", "", song.duration as f64);
        let late = crate::sync::tests::lyrics(&phrases, true, false, &|t| t + 1.0);
        let service = Asked::Service(LyricsService::Lrclib);
        let lookup = asked(&[LyricsService::Lrclib]);
        let cache = Kept(Default::default(), Default::default(), Some(curve));
        cache.put(&best_key(&song), super::kept(&late, &named, Some((service, 0.95, false))).unwrap());
        let (picks, _) = run_saying(&Web::default(), &cache, &song, (false, false), &lookup);
        let shown = picks.last().unwrap();
        assert_eq!(shown.origin, LyricsOrigin::Lrclib);
        assert!((shown.lyrics.timing.offset_ms() - 1000).abs() < 120);
        assert!(cached_answer(&cache, &best_key(&song)).unwrap().measured);
        let (again, kept) = run_saying(&Web::default(), &cache, &song, (false, false), &lookup);
        assert_eq!(again.as_slice(), std::slice::from_ref(shown));
        assert!(kept.is_some_and(|s| s.starts_with("lyrics: kept")));
    }

    #[test]
    fn a_choice_made_unmeasured_is_reconsidered_once_when_it_fails_the_check() {
        let (curve, s, named, [plus, better, lrclib]) = venom();
        let l = asked(&[LyricsService::LyricsPlus, LyricsService::BetterLyrics, LyricsService::Lrclib]);
        let cache = Kept(Default::default(), Default::default(), Some(curve));
        for (service, lyrics) in [(LyricsService::LyricsPlus, &plus), (LyricsService::BetterLyrics, &better), (LyricsService::Lrclib, &lrclib)] {
            cache.put(&cache_key(Asked::Service(service), &s, &l), super::kept(lyrics, &named, None).unwrap());
        }
        // Chosen by its word timing before the song was measured.
        cache.put(&best_key(&s), super::kept(&lrclib, &named, Some((Asked::Service(LyricsService::Lrclib), 0.95, false))).unwrap());
        let (picks, said) = run_saying(&Web::default(), &cache, &s, (false, false), &l);
        assert_eq!(picks.first().unwrap().origin, LyricsOrigin::Lrclib);
        let shown = picks.last().unwrap();
        let source = match &shown.origin {
            LyricsOrigin::LyricsPlus => "LYRICS_PLUS",
            LyricsOrigin::BetterLyrics => "BETTER_LYRICS",
            other => panic!("expected a replacement for the mistimed words, got {other:?}, {said:?}"),
        };
        let best = cached_answer(&cache, &best_key(&s)).unwrap();
        assert_eq!((best.measured, best.source.as_deref()), (true, Some(source)), "{said:?}");
        let (again, kept) = run_saying(&Web::default(), &cache, &s, (false, false), &l);
        assert_eq!(again.as_slice(), std::slice::from_ref(shown));
        assert!(kept.is_some_and(|k| k.starts_with("lyrics: kept")), "chosen measured, kept from then on");
    }

    #[test]
    fn a_choice_whose_words_lose_their_place_is_reconsidered_once() {
        let s = tune();
        let named = naming("Glass Harbour");
        let whole = crate::fit::tests::song_words(true);
        let mut broken = whole.clone();
        // The first word of the third line runs for longer than anyone sings.
        let line = &mut broken.lines[2];
        let units = line.text.encode_utf16().count() as u32;
        let word = |start_ms, end_ms, start, end| nori_model::LyricWord { start_ms, end_ms, start, end };
        line.words = vec![word(line.start_ms, line.start_ms + 40_000, 0, 2), word(line.start_ms + 40_000, line.start_ms + 40_100, 3, units)];
        let l = asked(&[LyricsService::Netease, LyricsService::LyricsPlus]);
        let netease = Asked::Service(LyricsService::Netease);
        // As it was chosen before such words were minded, beside what LyricsPlus answered.
        let chosen_before = |plus: Option<&Lyrics>| {
            let cache = Kept::default();
            cache.put(&cache_key(netease, &s, &l), super::kept(&broken, &named, None).unwrap());
            cache.put(&cache_key(Asked::Service(LyricsService::LyricsPlus), &s, &l), plus.map_or_else(Vec::new, |o| super::kept(o, &named, None).unwrap()));
            let old = json!({"lyrics": broken, "named": named, "source": netease.name(), "score": 0.95, "measured": false});
            cache.put(&best_key(&s), format!("nori-answer1:{old}").into_bytes());
            cache
        };
        let settled = |web: &Web, cache: &Kept| {
            let (again, kept) = run_saying(web, cache, &s, (false, false), &l);
            again.len() == 1 && kept.is_some_and(|k| k.starts_with("lyrics: kept"))
        };

        // Another service's words keep theirs.
        let (web, cache) = (Web::default(), chosen_before(Some(&whole)));
        let (picks, said) = run_saying(&web, &cache, &s, (false, false), &l);
        assert_eq!(picks.last().map(|p| p.origin.clone()), Some(LyricsOrigin::LyricsPlus), "{said:?}");
        assert!(settled(&web, &cache));

        // Nobody has better ones and NetEase is out of reach: they stay, and it is asked the next time.
        let cache = chosen_before(None);
        let (picks, _) = run_saying(&Web::default(), &cache, &s, (false, false), &l);
        assert_eq!(picks.last().map(|p| (p.origin.clone(), p.lyrics.clone())), Some((LyricsOrigin::Netease, broken.clone())));
        // It answers with nothing, or with less: they stay too, and that is that.
        let search = r#"{"code": 200, "result": {"songs": [{"id": 8, "name": "Glass Harbour", "duration": 180000, "artists": [{"name": "The Lanterns"}]}]}}"#;
        let plain: Vec<&str> = whole.lines.iter().map(|l| l.text.as_str()).collect();
        for (found, answer) in [(r#"{"code": 200, "result": {"songs": []}}"#, json!({})), (search, json!({"lrc": {"lyric": plain.join("\n")}}))] {
            let (web, cache) = (Web::default(), chosen_before(None));
            web.answer("https://music.163.com/api/search/get", 200, found);
            web.answer("https://music.163.com/api/song/lyric/v1?id=8", 200, &answer.to_string());
            let (picks, said) = run_saying(&web, &cache, &s, (false, false), &l);
            assert_eq!(picks.last().map(|p| p.lyrics.clone()), Some(broken.clone()), "{said:?}");
            assert!(settled(&web, &cache));
            assert_eq!(cache.get(&cache_key(netease, &s, &l)), Some(super::kept(&broken, &named, None).unwrap()));
        }
        let web = Web::default();
        web.answer("https://music.163.com/api/search/get", 200, search);
        // The third line is sung 5 s after its first word is said to begin.
        let (yrc, lrc): (Vec<String>, Vec<String>) = broken.lines.iter().enumerate().map(|(i, l)| {
            let at = l.start_ms;
            let (first, sung) = if i == 2 { (40_000, at + 5_000) } else { (500, at) };
            let (head, rest) = l.text.split_once(' ').unwrap();
            (format!("[{at},{}]({at},{first},0){head} ({},100,0){rest}", first + 100, at + first), format!("[{:02}:{:02}.000]{}", sung / 60_000, sung / 1_000 % 60, l.text))
        }).unzip();
        web.answer("https://music.163.com/api/song/lyric/v1?id=8", 200, &json!({"yrc": {"lyric": yrc.join("\n")}, "lrc": {"lyric": lrc.join("\n")}}).to_string());
        let (picks, said) = run_saying(&web, &cache, &s, (false, false), &l);
        let third = |p: &LyricsPick| p.lyrics.lines.iter().find(|x| x.words.is_empty()).map(|x| (x.start_ms, x.text.clone()));
        assert_eq!(picks.last().and_then(third), Some((broken.lines[2].start_ms + 5_000, broken.lines[2].text.clone())), "{said:?}");
        assert!(settled(&web, &cache), "kept from then on");
    }

    // ---- the lookup, through the fake web and cache ----------------------------------------------------

    /// The response cache in memory, keys in the second set counting as old, and the song's vocal curve.
    #[derive(Default)]
    struct Kept(Mutex<HashMap<String, Vec<u8>>>, Mutex<HashSet<String>>, Option<nori_player::automix::vocal::VocalCurve>);

    impl LyricsCache for Kept {
        fn get(&self, key: &str) -> Option<Vec<u8>> {
            self.0.lock().get(key).cloned()
        }
        fn fresh(&self, key: &str, _max_age_ms: i64) -> bool {
            self.0.lock().contains_key(key) && !self.1.lock().contains(key)
        }
        fn put(&self, key: &str, body: Vec<u8>) {
            self.1.lock().remove(key);
            self.0.lock().insert(key.to_string(), body);
        }
        fn migrate(&self, key: &str, old: &[u8], new: &[u8]) {
            if let Some(body) = self.0.lock().get_mut(key).filter(|b| b.as_slice() == old) {
                *body = new.to_vec();
            }
        }
        fn voice(&self, _: &Song) -> Option<nori_player::automix::vocal::VocalCurve> {
            self.2.clone()
        }
    }

    #[derive(Default)]
    struct Screen(Mutex<Vec<LyricsPick>>);

    impl LyricsShown for Screen {
        fn show(&self, pick: LyricsPick) {
            self.0.lock().push(pick);
        }
    }

    fn asked(services: &[LyricsService]) -> LyricsLookup {
        LyricsLookup { services: services.to_vec(), plugins: true, prefer_words: true, paxsenix_key: String::new(), better_lyrics_key: String::new() }
    }

    fn run_saying(web: &Web, cache: &Kept, s: &Song, server: (bool, bool), l: &LyricsLookup) -> (Vec<LyricsPick>, Option<String>) {
        run_remembering(web, cache, s, server, l, &web.memory())
    }

    /// A lookup by a client that remembers `memory` of its lookups before.
    fn run_remembering(web: &Web, cache: &Kept, s: &Song, server: (bool, bool), l: &LyricsLookup, memory: &LyricsMemory) -> (Vec<LyricsPick>, Option<String>) {
        let screen = Screen::default();
        let said = block(lookup(web, cache, s, server.0, server.1, l, &screen, memory, &[]));
        (screen.0.into_inner(), said)
    }

    /// A plugin's service answering `lines` a line every ten seconds, or failing its call; counts its calls.
    struct Plugged {
        lines: Option<&'static [&'static str]>,
        calls: Mutex<u32>,
    }

    impl PluginLyrics for Plugged {
        fn plugin(&self) -> &str {
            "fm.nori.test"
        }
        fn lookup<'a>(&'a self, _: &'a Song) -> Pin<Box<dyn Future<Output = Lookup> + Send + 'a>> {
            *self.calls.lock() += 1;
            let found = self.lines.map(|lines| {
                let timed = lines.iter().cycle().take(18).enumerate().map(|(i, l)| (10_000 + i as i64 * 10_000, l.to_string())).collect();
                Lookup::Found(crate::formats::from_lines(true, timed), Named::default())
            });
            Box::pin(async move { found.unwrap_or(Lookup::Unreachable) })
        }
    }

    #[test]
    fn a_plugins_service_runs_in_the_race_and_a_failed_call_is_asked_again() {
        let (web, cache, s) = (Web::default(), Kept::default(), tune());
        let run_with = |p: &Arc<Plugged>, l: &LyricsLookup| {
            let screen = Screen::default();
            let plugins: [Arc<dyn PluginLyrics>; 1] = [p.clone()];
            block(lookup(&web, &cache, &s, false, false, l, &screen, &web.memory(), &plugins));
            screen.0.into_inner()
        };
        let run = |p: &Arc<Plugged>| run_with(p, &asked(&[]));
        let failing = Arc::new(Plugged { lines: None, calls: Mutex::new(0) });
        run_with(&failing, &LyricsLookup { plugins: false, ..asked(&[]) });
        assert_eq!(*failing.calls.lock(), 0, "plugins not asked");
        assert_eq!(run(&failing).last().map(|p| p.origin.clone()), Some(LyricsOrigin::Server), "nothing: the empty server answer");
        run(&failing);
        assert_eq!(*failing.calls.lock(), 2, "a failed call is no miss");
        let answering = Arc::new(Plugged { lines: Some(&OURS), calls: Mutex::new(0) });
        let picks = run(&answering);
        let last = picks.last().unwrap();
        assert_eq!(last.origin, LyricsOrigin::Plugin { id: "fm.nori.test".into() });
        assert_eq!((last.lyrics.synced, last.lyrics.lines[0].text.as_str(), last.lyrics.lines[0].start_ms), (true, OURS[0], 10_000));
        assert_eq!(chosen_service(&cache, &s).as_deref(), Some("plugin:fm.nori.test"));
        let plugins: [Arc<dyn PluginLyrics>; 1] = [answering.clone()];
        let kept = cached_pick(&cache, &s, false, false, &asked(&[]), &plugins).map(|p| p.origin);
        assert_eq!(kept, Some(LyricsOrigin::Plugin { id: "fm.nori.test".into() }), "its choice shown at once next time");
        assert!(cached_pick(&cache, &s, false, false, &LyricsLookup { plugins: false, ..asked(&[]) }, &plugins).is_none(), "not while plugins aren't asked");
        assert_eq!(*answering.calls.lock(), 1);
    }

    fn run(web: &Web, cache: &Kept, s: &Song, server: (bool, bool), l: &LyricsLookup) -> Vec<LyricsPick> {
        run_saying(web, cache, s, server, l).0
    }

    /// `lines` as LRC across the song, a line every ten seconds; `words` times each word inline.
    fn lrc(lines: &[&str], words: bool) -> String {
        let at = |ms: usize| format!("{:02}:{:02}.{:02}", ms / 60_000, ms / 1000 % 60, ms % 1000 / 10);
        let mut out = String::new();
        for (i, line) in lines.iter().cycle().take(18).enumerate() {
            let ms = 10_000 + i * 10_000;
            out.push_str(&format!("[{}]", at(ms)));
            if words {
                for (k, w) in line.split(' ').enumerate() {
                    out.push_str(&format!("<{}>{w} ", at(ms + k * 400)));
                }
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        out
    }

    fn lrclib_synced(web: &Web, body: &str) {
        web.answer("https://lrclib.net/api/get", 200, &json!({"syncedLyrics": body}).to_string());
    }

    fn unison(web: &Web, body: &str) {
        web.answer("https://unison.boidu.dev/", 200, &json!({"success": true, "data": {"lyrics": body, "format": "lrc", "duration": 239, "title": "Glass Harbour", "artist": "The Lanterns"}}).to_string());
    }

    #[test]
    fn preferring_words_after_lines_tries_the_remaining_sources_once() {
        let (web, cache) = (Web::default(), Kept::default());
        let s = song();
        let mut lookup = asked(&[LyricsService::Lrclib]);
        lookup.prefer_words = false;
        lrclib_synced(&web, &lrc(&OURS, false));
        let lines = run(&web, &cache, &s, (false, false), &lookup);
        assert!(lines.last().is_some_and(|p| p.lyrics.synced && !p.lyrics.word_timed));
        lookup.services.insert(0, LyricsService::Unison);
        unison(&web, &lrc(&OURS, true));
        lookup.prefer_words = true;
        let words = run(&web, &cache, &s, (false, false), &lookup);
        assert!(words.last().unwrap().lyrics.word_timed);
        let asked = web.asked().len();
        lookup.prefer_words = false;
        assert!(run(&web, &cache, &s, (false, false), &lookup).last().unwrap().lyrics.word_timed);
        assert_eq!(web.asked().len(), asked, "line display can use the best supplied words");
    }

    #[test]
    fn old_answers_keep_metadata_and_word_times_on_first_read() {
        let cache = Kept::default();
        let body = br#"nori-answer1:{"lyrics":{"synced":true,"word_timed":true,"lines":[{"text":"word","words":[{"start_ms":1300,"end_ms":1700,"end":4}]}]},"named":{"title":"Title","duration_s":120},"source":"LRCLIB","score":0.55,"measured":true}"#;
        cache.put("pick", body.to_vec());
        cache.1.lock().insert("pick".into());
        for _ in 0..2 {
            let k = cached_answer(&cache, "pick").unwrap();
            assert_eq!(k.named, Named::new("Title", "", "", 120.));
            assert_eq!((k.source.as_deref(), k.score, k.measured), (Some("LRCLIB"), Some(0.55), true));
            assert_eq!(k.lyrics.lines[0].words[0].start_ms, 1300);
            assert!(!cache.fresh("pick", LOW_RETRY_MS));
            assert!(rmp_serde::from_slice::<super::Kept>(&cache.get("pick").unwrap()).is_ok());
        }
        for old in [b"[00:01.00]old".as_slice(), b"nori-lyrics-1\n{\"lines\":[{\"text\":\"old\"}]}"] {
            cache.put("answer", old.to_vec());
            assert_eq!(cached_answer(&cache, "answer").unwrap().lyrics.lines[0].text, "old");
            assert!(rmp_serde::from_slice::<super::Kept>(&cache.get("answer").unwrap()).is_ok());
        }
        let lossy = b"[00:01.00]old\xff";
        cache.put("lossy", lossy.to_vec());
        assert_eq!(cached_answer(&cache, "lossy").unwrap().lyrics.lines[0].text, "old\u{fffd}");
        assert_eq!(cache.get("lossy").unwrap(), lossy);
        for damaged in [b"nori-answer1:{".as_slice(), b"nori-lyrics-1\n{", b"\x95\x93"] {
            cache.put("damaged", damaged.to_vec());
            assert!(cached_answer(&cache, "damaged").is_none());
            assert_eq!(cache.get("damaged").unwrap(), damaged);
        }
    }

    #[test]
    fn cached_choices() {
        let (web, cache) = (Web::default(), Kept::default());
        unison(&web, &lrc(&OURS, true));
        // LRCLIB has nothing: a 404 to the exact lookup and an empty search (a miss, not a failure).
        web.answer("https://lrclib.net/api/search", 200, "[]");
        web.answer("https://lrclib.net/", 404, r#"{"statusCode":404}"#);
        let l = asked(&[LyricsService::Unison, LyricsService::Lrclib]);
        let s = Song { title: "Glass Harbour".into(), id: "remembered".into(), ..song() };
        let (first, said) = run_saying(&web, &cache, &s, (false, false), &l);
        assert_eq!(first.len(), 1);
        assert!(first[0].lyrics.word_timed && first[0].origin == LyricsOrigin::Unison);
        let said = said.unwrap();
        assert!(said.starts_with("lyrics: chose Unison (0.") && said.contains("word-timed"), "{said}");
        let best = cached_answer(&cache, &best_key(&s)).unwrap();
        assert_eq!((best.source.as_deref(), best.lyrics.lines.len()), (Some("UNISON"), 18));
        assert_eq!(chosen_service(&cache, &s).as_deref(), Some("UNISON"));
        assert!(best.score.unwrap() >= LOW);
        let asked_first = web.asked().len();
        let (again, kept) = run_saying(&web, &cache, &s, (false, false), &l);
        assert_eq!(again, first, "the same answer");
        assert!(kept.unwrap().starts_with("lyrics: kept Unison"));
        assert_eq!(web.asked().len(), asked_first, "and nothing asked again: it came out of the cache");

        // Choice is served from cache.
        let (web, cache) = (Web::default(), Kept::default());
        let s = Song { title: "Glass Harbour".into(), id: "chosen".into(), ..song() };
        unison(&web, &lrc(&OURS, true));
        run(&web, &cache, &s, (false, false), &asked(&[LyricsService::Unison]));
        let n = web.asked().len();
        lrclib_synced(&web, &lrc(&OURS, false));
        let picks = run(&web, &cache, &s, (false, false), &asked(&[LyricsService::Lrclib, LyricsService::Unison]));
        assert_eq!(picks.iter().map(|p| p.origin.clone()).collect::<Vec<_>>(), [LyricsOrigin::Unison]);
        assert_eq!(web.asked().len(), n, "no network");
        // A jam's host chose LRCLIB: its guest shows LRCLIB's, not its own choice.
        let both = asked(&[LyricsService::Lrclib, LyricsService::Unison]);
        let picks = run(&web, &cache, &s, (false, false), &both.only("LRCLIB"));
        assert_eq!(picks.iter().map(|p| p.origin.clone()).collect::<Vec<_>>(), [LyricsOrigin::Lrclib]);
        // Its service switched off: the choice no longer stands, and the others are asked.
        let picks = run(&web, &cache, &s, (false, false), &asked(&[LyricsService::Lrclib]));
        assert_eq!(picks.last().unwrap().origin, LyricsOrigin::Lrclib);

        // Low choice retried after days.
        let (web, cache) = (Web::default(), Kept::default());
        let s = Song { title: "Glass Harbour".into(), id: "low".into(), ..song() };
        let l = asked(&[LyricsService::Lrclib, LyricsService::Unison]);
        let lines = crate::lyrics::from_lrc(&lrc(&OURS, false));
        cache.put(&best_key(&s), super::kept(&lines, &Named::default(), Some((Asked::Service(LyricsService::Lrclib), 0.5, false))).unwrap());
        unison(&web, &lrc(&OURS, true));
        let picks = run(&web, &cache, &s, (false, false), &l);
        assert_eq!(picks.iter().map(|p| p.origin.clone()).collect::<Vec<_>>(), [LyricsOrigin::Lrclib], "shown at once");
        assert!(web.asked().is_empty(), "low, but kept only lately: not asked again yet");
        cache.1.lock().insert(best_key(&s));
        let (picks, said) = run_saying(&web, &cache, &s, (false, false), &l);
        assert_eq!(picks.iter().map(|p| p.origin.clone()).collect::<Vec<_>>(), [LyricsOrigin::Lrclib, LyricsOrigin::Unison], "some days later: better lyrics replace them");
        assert!(said.unwrap().contains("was LRCLIB (0.50)"));
        let best = cached_answer(&cache, &best_key(&s)).unwrap();
        assert_eq!(best.source.as_deref(), Some("UNISON"), "and the better choice is what is kept");
    }

    /// A device offline for a while, or a network that times out (a handover), rests no service: back
    /// online, the songs it missed are asked again.
    #[test]
    fn offline_rests_no_service() {
        for fails in [FailureKind::Connect, FailureKind::Timeout] {
            let (web, cache) = (Web::default(), Kept::default());
            *web.fails.lock() = fails;
            let memory = web.memory();
            let l = asked(&[LyricsService::Unison]);
            let s = Song { title: "Glass Harbour".into(), id: "offline".into(), ..song() };
            for _ in 0..4 {
                assert!(run_remembering(&web, &cache, &s, (false, false), &l, &memory).0.last().is_none_or(|p| p.lyrics.lines.is_empty()));
            }
            unison(&web, &lrc(&OURS, true));
            let picks = run_remembering(&web, &cache, &s, (false, false), &l, &memory).0;
            assert_eq!(picks.last().map(|p| p.origin.clone()), Some(LyricsOrigin::Unison), "after {fails:?}");
        }
    }

    /// A network so slow that a service's time runs out between its requests rests it no more than a
    /// timeout does: the song is asked again at the next lookup.
    #[test]
    fn a_slow_network_rests_no_service() {
        let (web, cache) = (Web::default(), Kept::default());
        web.answer("https://lrclib.net/api/get", 404, "");
        web.answer("https://lrclib.net/api/search", 200, "[]");
        *web.takes.lock() = Duration::from_millis(4_300);
        let (memory, l) = (web.memory(), asked(&[LyricsService::Lrclib]));
        let s = Song { title: "Slow".into(), ..song() };
        run_remembering(&web, &cache, &s, (false, false), &l, &memory);
        let first = web.asked().len();
        assert!(cache.0.lock().is_empty(), "no time left for the search: no answer");
        run_remembering(&web, &cache, &s, (false, false), &l, &memory);
        assert!(web.asked().len() > first, "asked again at the next lookup");
    }

    #[test]
    fn asking() {
        let (web, cache) = (Web::default(), Kept::default());
        let l = asked(&[LyricsService::Unison]);
        assert!(run(&web, &cache, &song(), (true, true), &l).is_empty());
        assert_eq!(run(&web, &cache, &song(), (false, false), &asked(&[])).len(), 1, "nothing asked: the empty answer, once");
        assert!(web.asked().is_empty());
        let ext = Song { id: "ext-deezer-1".into(), ..song() };
        run(&web, &cache, &ext, (false, false), &l);
        assert!(!web.asked().is_empty(), "a provider's song played or downloaded is looked up too");

        // Second wave only after a weak first.
        let entries = vec![entry(0.95, true, W), entry(0.85, true, L), entry(0.75, false, W), entry(0.7, false, U)];
        let mut good = Race::new(&tune(), entries.clone(), true, Timing::Empty);
        assert_eq!(good.next(0, 6), [0, 1], "the first wave only");
        good.answer(0, Some((words(&OURS, true), naming("Glass Harbour"))));
        good.answer(1, Some((words(&OURS, false), naming("Glass Harbour"))));
        assert!(good.leader().unwrap().1 >= WIDEN_BELOW);
        assert!(good.next(0, 6).is_empty(), "nobody else asked");
        let mut missed = Race::new(&tune(), entries.clone(), true, Timing::Empty);
        missed.next(0, 6);
        missed.answer(0, None);
        assert_eq!(missed.next(1, 6), [2], "the first wave missed but for a straggler: the next one, still timed");
        missed.answer(2, None);
        missed.answer(1, None);
        assert_eq!(missed.next(0, 6), [3], "untimed words last, when nobody timed anything");
        let mut low = Race::new(&tune(), entries, true, Timing::Empty);
        low.next(0, 6);
        low.answer(0, None);
        low.answer(1, Some((words(&OURS, false), Named::default())));
        assert!(low.leader().unwrap().1 < WIDEN_BELOW);
        assert_eq!(low.next(0, 6), [2], "a lone line-timed answer naming nothing: widened");

        // Failure rests in memory only.
        let (web, cache) = (Web::default(), Kept::default());
        let s = Song { title: "Failing".into(), ..song() };
        let l = asked(&[LyricsService::Unison]);
        web.answer("https://unison.boidu.dev/", 503, "busy");
        let memory = web.memory();
        assert_eq!(run_remembering(&web, &cache, &s, (false, false), &l, &memory).0[0].origin, LyricsOrigin::Server);
        assert!(cache.0.lock().is_empty(), "a failure is never an answer");
        run_remembering(&web, &cache, &s, (false, false), &l, &memory);
        assert_eq!(web.asked().len(), 1, "the same song is not asked again straight away");
        // Another client's lookups remember nothing of it.
        run_remembering(&web, &cache, &s, (false, false), &l, &web.memory());
        assert_eq!(web.asked().len(), 2, "each client its own memory");
        web.pass(FAILED_REST);
        run_remembering(&web, &cache, &s, (false, false), &l, &memory);
        assert_eq!(web.asked().len(), 3, "asked again once the song's rest is over");
    }

    #[test]
    fn straggler_holds_nothing() {
        // The first wave's second service hangs for a minute; the first misses at once, and the second
        // wave's word-timed answer naming the song comes 1 s after it is asked.
        let entries = vec![entry(0.9, true, W), entry(0.85, true, W), entry(0.85, false, W)];
        let mut r = Race::new(&tune(), entries, true, Timing::Empty);
        let answers = [(100, None), (60_000, None), (1_000, Some((words(&OURS, true), naming("Glass Harbour"))))];
        let (shown, asked) = race_on_clock(&mut r, &answers);
        assert_eq!(asked, [(0, 0), (0, 1), (100, 2)], "the second wave asked once the first missed");
        assert_eq!(shown.iter().map(|(t, rank, _)| (*t, *rank)).collect::<Vec<_>>(), [(1_100, 2)], "shown on arrival");
    }

    // ---- on a clock the test moves ----------------------------------------------------------------------

    /// Virtual time: a sleep wakes when the clock reaches it, and the clock jumps to the next sleep
    /// whenever nothing else can run.
    #[derive(Clone, Default)]
    struct Clock(std::rc::Rc<std::cell::RefCell<(u64, Vec<Sleeper>)>>);

    /// When a sleep is due, and whom it wakes.
    type Sleeper = (u64, std::task::Waker);
    /// Each pick shown (when, rank, lyrics), and each rank asked (when, rank).
    type Seen = (Vec<(u64, usize, Lyrics)>, Vec<(u64, usize)>);

    impl Clock {
        fn now(&self) -> u64 {
            self.0.borrow().0
        }

        fn sleep(&self, ms: u64) -> impl Future<Output = ()> + '_ {
            let at = self.now() + ms;
            std::future::poll_fn(move |cx| {
                let mut c = self.0.borrow_mut();
                if c.0 >= at {
                    return std::task::Poll::Ready(());
                }
                c.1.push((at, cx.waker().clone()));
                std::task::Poll::Pending
            })
        }

        fn run<F: Future>(&self, f: F) -> F::Output {
            let mut f = std::pin::pin!(f);
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            loop {
                if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                    return v;
                }
                let due: Vec<Sleeper> = {
                    let mut c = self.0.borrow_mut();
                    let at = c.1.iter().map(|(at, _)| *at).min().expect("waiting on nothing");
                    c.0 = at;
                    let (due, later) = std::mem::take(&mut c.1).into_iter().partition(|(t, _)| *t <= at);
                    c.1 = later;
                    due
                };
                for (_, w) in due {
                    w.wake();
                }
            }
        }
    }

    /// `race` run with each rank answering `answers[rank]` after its delay: every pick shown, with when,
    /// and each rank asked, with when.
    fn race_on_clock(race: &mut Race, answers: &[(u64, Option<(Lyrics, Named)>)]) -> Seen {
        let clock = Clock::default();
        let (shown, asked) = (std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let ask = |rank: usize| {
            asked.borrow_mut().push((clock.now(), rank));
            let (ms, answer) = answers[rank].clone();
            let clock = &clock;
            async move {
                clock.sleep(ms).await;
                answer
            }
        };
        clock.run(run_race(race, ask, |rank, lyrics| shown.borrow_mut().push((clock.now(), rank, lyrics))));
        (shown.into_inner(), asked.into_inner())
    }
}

