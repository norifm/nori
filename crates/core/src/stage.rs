//! UI timings, gradient stops and small display rules shared by every client. [`stage`] is read once;
//! the rules are asked on events, never per frame. Layout and gestures are each platform's own.

use nori_look::sleeve;

use crate::{Core, Song};

/// Data arriving this soon after a page opens appears without animation ([`Stage::quick_load_ms`]).
pub const QUICK_LOAD_MS: i64 = 250;

/// UI constants, read once.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Stage {
    /// Share of the sleeve height that fades at the bottom (`nori_look::cover::FADE_SHARE`). The page
    /// colours are sampled from a shallower band (`cover::SAMPLE_SHARE`), which no client draws.
    pub melt: f32,
    pub rub_out: Vec<sleeve::Stop>,
    /// The same on its side, where the right edge goes soft over this share of the width.
    pub across_melt: f32,
    pub across_rub_out: Vec<sleeve::Stop>,
    pub across_soft: Vec<sleeve::Stop>,
    /// The upright sleeve's fade into its page, as a share of the sleeve height, and the power of its ease
    /// (`nori_look::sleeve::sleeve_keep`).
    pub fade_melt: f32,
    pub fade_power: f32,
    pub soft: Vec<sleeve::Stop>,
    pub soft_from: f32,
    pub soft_to: f32,
    pub status_shade: f32,
    pub status_shade_to: f32,
    pub floor_stops: Vec<f32>,
    pub lyrics_mask: Vec<sleeve::Stop>,

    /// Buffering time before Play shows a spinner (most skips start within it).
    pub spinner_after_ms: i64,
    /// A move from rest: the player opened by a tap, a panel changed.
    pub move_ms: i32,
    /// A move's curve, a cubic Bézier's two control points (x1, y1, x2, y2): most of the way early, a long
    /// soft landing.
    pub move_ease: Vec<f32>,
    /// Something appearing where nothing moved: content arriving, a tab's page, a colour changing.
    pub fade_ms: i32,
    /// Something going away: quicker than it came.
    pub fade_out_ms: i32,
    /// Stiffness of the spring that settles what a finger let go (damping ratio 1: no bounce).
    pub settle_stiffness: f32,
    /// A change of page: both pages shift a little and cross-fade.
    pub page_ms: i32,
    /// A change of page's curve, a cubic Bézier's two control points (x1, y1, x2, y2).
    pub page_ease: Vec<f32>,
    /// How far each page shifts in a change of page, dp.
    pub page_shift: f32,
    /// A page opened from a cover grows out of it, and goes back into it.
    pub zoom: PageZoom,
    /// How long the previous cover stays while the new one loads, before the placeholder.
    pub sleeve_hold_ms: i64,
    /// How long the previous page colours stay while the new ones are computed.
    pub colour_wait_ms: i64,
    /// Page colour cross-fade.
    pub colour_fade_ms: i32,
    /// How long scrolled lyrics stay before following playback again.
    pub lyrics_reading_ms: i64,
    /// Word animation: minimum rise, settle, hold time before glowing, and glow fade (`nori_look::lyrics`).
    pub lyrics_rise_min_ms: i64,
    pub lyrics_settle_ms: i64,
    pub lyrics_held_ms: i64,
    pub lyrics_glow_fade_ms: i64,
    /// Brightness of unsung words in the active line.
    pub lyrics_unsung: f32,
    /// Data arriving this soon after a page opens appears without animation; a page still reading after it
    /// shows its placeholders (`sketch`).
    pub quick_load_ms: i64,
    /// One pass of the shimmer over a loading page's placeholders, and of the sheen over a loading cover.
    pub sheen_ms: i32,
    /// Limiter meter poll interval on the equalizer screen.
    pub meter_ms: i64,
    /// How long the undo of a song taken out of the queue is offered (`nori_queue::undo::UNDO_MS`).
    pub undo_ms: i64,
    /// How far burn-in protection moves the screen either way: what runs to the screen's edges reaches this
    /// far past them, so no edge shows as it moves.
    pub burn_in_reach_dp: f32,
}

/// How a page grows out of the cover that opened it and shrinks back into it: a card that a finger holds by
/// the point it took, and that a spring carries on at the finger's speed.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PageZoom {
    /// Stiffness of the spring that takes the card to the cover, or back to the whole screen (damping ratio 1).
    pub stiffness: f32,
    /// How much of its size the card has lost once the finger has crossed the whole width.
    pub shrink: f32,
    /// The size of the page under a card that fills the screen; whole again once the card is in its cover.
    pub under: f32,
    /// The card's corners while it is a page, dp.
    pub corner: f32,
    /// Between which shares of the way into the cover the cover's own picture comes in over the page.
    pub melt_from: f32,
    pub melt_to: f32,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn stage() -> Stage {
    Stage {
        melt: nori_look::cover::FADE_SHARE,
        rub_out: sleeve::RUB_OUT.to_vec(),
        across_melt: sleeve::ACROSS_MELT,
        across_rub_out: sleeve::ACROSS_RUB_OUT.to_vec(),
        across_soft: sleeve::ACROSS_SOFT.to_vec(),
        fade_melt: nori_look::cover::FADE_SHARE * sleeve::MELT_REACH,
        fade_power: sleeve::FADE_POWER,
        soft: sleeve::SOFT.to_vec(),
        soft_from: sleeve::SOFT_FROM,
        soft_to: sleeve::SOFT_TO,
        status_shade: sleeve::STATUS_SHADE,
        status_shade_to: sleeve::STATUS_SHADE_TO,
        floor_stops: sleeve::FLOOR_STOPS.to_vec(),
        lyrics_mask: sleeve::LYRICS_MASK.to_vec(),
        spinner_after_ms: 300,
        move_ms: 340,
        move_ease: vec![0.25, 1.0, 0.5, 1.0],
        fade_ms: 180,
        fade_out_ms: 120,
        settle_stiffness: 450.0,
        page_ms: 200,
        page_ease: vec![0.4, 0.0, 0.2, 1.0],
        page_shift: 48.0,
        zoom: PageZoom { stiffness: 320.0, shrink: 0.55, under: 0.94, corner: 36.0, melt_from: 0.25, melt_to: 0.7 },
        sleeve_hold_ms: 180,
        colour_wait_ms: 180,
        colour_fade_ms: 420,
        lyrics_reading_ms: nori_look::lyrics::READING_MS,
        lyrics_rise_min_ms: nori_look::lyrics::RISE_MIN_MS,
        lyrics_settle_ms: nori_look::lyrics::SETTLE_MS,
        lyrics_held_ms: nori_look::lyrics::HELD_MS,
        lyrics_glow_fade_ms: nori_look::lyrics::GLOW_FADE_MS,
        lyrics_unsung: nori_look::lyrics::UNSUNG,
        quick_load_ms: QUICK_LOAD_MS,
        sheen_ms: 1500,
        meter_ms: 120,
        undo_ms: nori_queue::undo::UNDO_MS,
        burn_in_reach_dp: nori_look::burn_in::REACH_DP,
    }
}

/// What the play button shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum TransportGlyph {
    Play,
    Pause,
    /// Buffering long enough to notice.
    Spinner,
}

/// The play button's glyph: Spinner once buffering outlasted `spinner_after_ms` (`waited`), Pause while
/// playing or buffering, else Play.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn transport_glyph(playing: bool, buffering: bool, waited: bool) -> TransportGlyph {
    if waited {
        TransportGlyph::Spinner
    } else if playing || buffering {
        TransportGlyph::Pause
    } else {
        TransportGlyph::Play
    }
}

/// The times either side of the seek bar, in whole seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SeekTimes {
    pub at_s: i64,
    pub left_s: i64,
}

/// Seek bar times for the drag position while `dragging`, else the pending seek `held_ms` (-1: none),
/// else the playback position.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn seek_times(dragging: bool, drag: f32, held_ms: i64, position_ms: i64, duration_ms: i64) -> SeekTimes {
    let d = duration_ms.max(1) as f32;
    let shown = if dragging {
        (drag * d) as i64
    } else if held_ms >= 0 {
        held_ms
    } else {
        position_ms
    };
    SeekTimes { at_s: shown / 1000, left_s: (duration_ms - shown).max(0) / 1000 }
}

/// Positive wheel steps move forward or raise the volume.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn wheel_seek(position_ms: i64, steps: i32, duration_ms: i64) -> i64 {
    seek_by(position_ms, i64::from(steps) * 5_000, duration_ms)
}

pub fn wheel_volume(level: f32, steps: i32) -> f32 {
    volume_by(level, steps * VOLUME_STEP)
}

/// What a volume key or a wheel's notch changes the volume by, of 100. A cast's has a setting of its own
/// (`castVolumeStep`).
pub const VOLUME_STEP: i32 = 5;

/// `level` moved by `percent` of 100, on a whole percent: small steps must not drift off a cast's scale.
pub fn volume_by(level: f32, percent: i32) -> f32 {
    ((level * 100.0).round() + percent as f32).clamp(0.0, 100.0) / 100.0
}

/// How far a remote's Left or Right moves the song while its seek bar is focused (a TV's D-pad).
pub const REMOTE_SEEK_MS: i64 = 15_000;

/// Where a seek `delta_ms` from `position_ms` lands in a song `duration_ms` long: never before its start, and
/// a second short of its end, so a seek forward never skips the song (none of it with no length known).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn seek_by(position_ms: i64, delta_ms: i64, duration_ms: i64) -> i64 {
    (position_ms.saturating_add(delta_ms)).clamp(0, (duration_ms - 1000).max(0))
}

/// A remote's Left (back) or Right (`forward`) on the focused seek bar: [`REMOTE_SEEK_MS`] that way ([`seek_by`]).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn remote_seek(position_ms: i64, forward: bool, duration_ms: i64) -> i64 {
    seek_by(position_ms, if forward { REMOTE_SEEK_MS } else { -REMOTE_SEEK_MS }, duration_ms)
}

/// The queue panel's rows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct QueueRows {
    /// List indexes in play order.
    pub order: Vec<u32>,
    /// The displayed rows have a known mapping to queue entries.
    pub reorderable: bool,
    /// List indexes a swipe cannot remove: the current song as shown and as queued (they differ during a mix).
    pub kept: Vec<u32>,
    /// Position in `order` of the shown current song, -1 for none; rows before it have played.
    pub now: i32,
    /// Where what plays next comes from: the album every song after the current one shares, if they do.
    pub from: Option<String>,
    /// How many songs play after the current one.
    pub next_songs: u32,
    /// How long they play, seconds; a song of unknown length adds none.
    pub next_seconds: u64,
    /// How many of all the songs can go into a playlist ([`nori_model::song_starrable`]).
    pub listable: u32,
}

impl QueueRows {
    /// List indexes of the songs after the current one, in play order.
    pub fn upcoming(&self) -> &[u32] {
        let from = usize::try_from(self.now).map_or(0, |n| n + 1);
        self.order.get(from..).unwrap_or_default()
    }

    /// These rows with what plays next ([`QueueRows::from`] and its size) read from `song`, the song at
    /// each list index.
    pub fn from_songs<'a>(self, song: impl Fn(u32) -> Option<&'a Song>) -> QueueRows {
        let next = self.upcoming();
        let from = shared_album(next.iter().map(|&i| song(i)));
        let next_seconds = next.iter().filter_map(|&i| song(i)).map(|s| u64::from(s.duration)).sum();
        let listable = self.order.iter().filter(|&&i| song(i).is_none_or(|s| nori_model::song_starrable(&s.id))).count() as u32;
        QueueRows { from, next_songs: next.len() as u32, next_seconds, listable, ..self }
    }
}

/// The album all of `songs` come from (an unknown song shares none), if there are any.
fn shared_album<'a>(mut songs: impl Iterator<Item = Option<&'a Song>>) -> Option<String> {
    let first = songs.next()??;
    let same = |s: &Song| s.album == first.album && s.album_id == first.album_id;
    (!first.album.is_empty() && songs.all(|s| s.is_some_and(same))).then(|| first.album.clone())
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Rows for the page's `len`-song queue with `shown` current (-1: none). Uses the queue's play order
    /// when it has the same length, else list order.
    pub fn queue_rows(&self, len: u32, shown: i32) -> QueueRows {
        // The playlist's lock, then the store's, as the queue takes them.
        self.session.playlist(|p| {
            let here = p.len() == len as usize;
            let mut r = rows(here.then(|| p.play_order().map(|i| i as u32).collect()), len, shown, p.current().filter(|_| here));
            r.reorderable = here;
            self.session.store(|s| r.from_songs(|i| p.ids().get(i as usize).and_then(|id| s.song(id)).map(|song| &**song)))
        })
    }
}

/// [`Core::queue_rows`] of the queue read as `view` with its `songs`, which need not be looked up again.
pub fn rows_of_view(view: &crate::playlist::PlaylistView, songs: &[std::sync::Arc<Song>], shown: i32) -> QueueRows {
    let current = usize::try_from(view.index).ok();
    rows(Some(view.order.clone()), view.len, shown, current).from_songs(|i| songs.get(i as usize).map(|s| &**s))
}

/// Rows for a mirrored queue of `songs`, listed in play order already (`remote::Mirror::rows`), with row
/// `shown` playing.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn mirrored_queue_rows(songs: Vec<Song>, shown: i32) -> QueueRows {
    rows(None, songs.len() as u32, shown, None).from_songs(|i| songs.get(i as usize))
}

fn rows(order: Option<Vec<u32>>, len: u32, shown: i32, current: Option<usize>) -> QueueRows {
    let order = order.filter(|o| o.len() == len as usize).unwrap_or_else(|| (0..len).collect());
    let mut kept: Vec<u32> = u32::try_from(shown).ok().into_iter().chain(current.map(|c| c as u32)).filter(|&i| i < len).collect();
    kept.dedup();
    let now = u32::try_from(shown).ok().and_then(|s| order.iter().position(|&i| i == s)).map_or(-1, |p| p as i32);
    QueueRows { order, reorderable: true, kept, now, from: None, next_songs: 0, next_seconds: 0, listable: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_and_seek() {
        assert_eq!(transport_glyph(false, true, false), TransportGlyph::Pause);
        assert_eq!(transport_glyph(false, true, true), TransportGlyph::Spinner);
        assert_eq!(transport_glyph(true, false, false), TransportGlyph::Pause);
        assert_eq!(transport_glyph(false, false, false), TransportGlyph::Play);

        // Seek times prefer drag then held then position.
        assert_eq!(seek_times(true, 0.5, 9_000, 1_000, 200_000), SeekTimes { at_s: 100, left_s: 100 });
        assert_eq!(seek_times(false, 0.5, 9_000, 1_000, 200_000), SeekTimes { at_s: 9, left_s: 191 });
        assert_eq!(seek_times(false, 0.5, -1, 61_500, 200_000), SeekTimes { at_s: 61, left_s: 138 });
        assert_eq!(seek_times(false, 0.0, -1, 5_000, 0), SeekTimes { at_s: 5, left_s: 0 });
    }

    #[test]
    fn seeks_stay_in_the_song() {
        assert_eq!(wheel_seek(13_000, -2, 60_000), 3_000);
        assert_eq!(wheel_seek(58_000, 1, 60_000), 59_000);
        assert_eq!(wheel_volume(0.98, 1), 1.0);
        assert_eq!(wheel_volume(0.05, -2), 0.0);
        assert_eq!((0..30).fold(0.4, |v, _| volume_by(v, 1)), 0.7, "one percent at a time, on whole percents");
        assert_eq!(remote_seek(60_000, true, 200_000), 75_000);
        assert_eq!(remote_seek(60_000, false, 200_000), 45_000);
        // Not before the start, and a second short of the end, so a step forward does not skip the song.
        assert_eq!(remote_seek(10_000, false, 200_000), 0);
        assert_eq!(remote_seek(190_000, true, 200_000), 199_000);
        assert_eq!(seek_by(5_000, 30_000, 0), 0);
        assert_eq!(seek_by(i64::MAX, 1, 200_000), 199_000);
    }

    #[test]
    fn queue_rows() {
        assert_eq!(rows(Some(vec![2, 0, 1]), 3, 2, Some(2)), QueueRows { order: vec![2, 0, 1], reorderable: true, kept: vec![2], now: 0, from: None, next_songs: 0, next_seconds: 0, listable: 0 });
        assert_eq!(rows(None, 3, -1, None), QueueRows { order: vec![0, 1, 2], reorderable: true, kept: vec![], now: -1, from: None, next_songs: 0, next_seconds: 0, listable: 0 });

        // Now is position in play order.
        assert_eq!(rows(None, 5, 2, Some(2)).now, 2);
        // Shuffled: list index 1 plays fourth.
        assert_eq!(rows(Some(vec![3, 4, 0, 1, 2]), 5, 1, Some(1)).now, 3);
        assert_eq!(rows(None, 3, -1, None).now, -1);
        assert_eq!(rows(None, 3, 7, None).now, -1);

        // Current rows are kept from swipes.
        // During a mix the page and queue disagree: both kept.
        assert_eq!(rows(None, 4, 1, Some(2)).kept, [1, 2]);
        assert_eq!(rows(None, 4, 3, None).kept, [3]);
        assert_eq!(rows(None, 2, 5, Some(7)).kept, Vec::<u32>::new(), "out of range");
    }

    #[test]
    fn queue_from_is_the_album_all_upcoming_songs_share() {
        let song = |album: &str, album_id: &str| Song { album: album.into(), album_id: Some(album_id.into()).filter(|a: &String| !a.is_empty()), ..Default::default() };
        let (a, b) = (song("Blue", "al-1"), song("Red", "al-2"));
        let from = |songs: &[&Song], order: Option<Vec<u32>>, shown: i32| {
            let len = songs.len() as u32;
            rows(order, len, shown, None).from_songs(|i| songs.get(i as usize).copied()).from
        };
        let blue = Some("Blue".to_string());
        for (songs, order, shown, want) in [
            // What played and the song playing don't count.
            (vec![&b, &a, &a], None, 0, blue.clone()),
            (vec![&a, &a, &b], None, 0, None),
            // In play order: shuffled, list index 2 has played.
            (vec![&a, &a, &b], Some(vec![1, 2, 0]), 2, blue.clone()),
            // Nothing playing: every song.
            (vec![&a, &a], None, -1, blue.clone()),
            // Nothing after the song playing.
            (vec![&b, &a], None, 1, None),
            // A namesake album is another album.
            (vec![&a, &song("Blue", "al-9")], None, -1, None),
            (vec![&song("", ""), &song("", "")], None, -1, None),
        ] {
            assert_eq!(from(&songs, order, shown), want, "{songs:?} playing {shown}");
        }
        // A song not known shares nothing.
        assert_eq!(rows(None, 2, -1, None).from_songs(|i| (i == 0).then_some(&a)).from, None);
        assert_eq!(mirrored_queue_rows(vec![b.clone(), a.clone(), a.clone()], 0).from, blue);
    }

    #[test]
    fn what_plays_next_is_counted_and_timed() {
        let song = |duration| Song { duration, ..Default::default() };
        let (one, two, three) = (song(60), song(200), song(0));
        let songs = [&one, &two, &three];
        let next = |order: Option<Vec<u32>>, shown: i32, known: u32| {
            let r = rows(order, 3, shown, None).from_songs(|i| (i < known).then(|| songs[i as usize]));
            (r.next_songs, r.next_seconds)
        };
        // After the song playing, in play order; one of unknown length counts but adds no time.
        assert_eq!(next(None, 0, 3), (2, 200));
        assert_eq!(next(Some(vec![1, 0, 2]), 1, 3), (2, 60));
        // Nothing playing: every song. A song not known still counts.
        assert_eq!(next(None, -1, 3), (3, 260));
        assert_eq!(next(None, -1, 1), (3, 60));
        // Nothing after the last.
        assert_eq!(next(None, 2, 3), (0, 0));
    }

    #[test]
    fn queue_from_reads_the_songs_queued() {
        let core = Core::new(String::new(), "t".into(), Default::default()).unwrap();
        let song = |id: &str, album: &str| Song { id: id.into(), album: album.into(), ..Default::default() };
        core.session.register(vec![song("1", "Red"), song("2", "Blue"), song("3", "Blue")]);
        core.session.set(vec![crate::ItemKey::own("1"), crate::ItemKey::own("2"), crate::ItemKey::own("3")], Some(0), false, None);
        assert_eq!(core.queue_rows(3, 0).from.as_deref(), Some("Blue"));
        assert_eq!(core.queue_rows(3, -1).from, None);
        let shared = nori_model::shared_song("https://music.example/share/x", "s1");
        core.session.register(vec![song(&shared, "Link")]);
        core.session.set(vec![crate::ItemKey::own("1"), crate::ItemKey::own(&shared), crate::ItemKey::own("unknown")], Some(0), false, None);
        assert_eq!(core.queue_rows(3, 0).listable, 2, "no playlist takes a public link's song");
    }
}
