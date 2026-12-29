//! A playlist imported from a link, kept to be updated from it: each song of the list as last read and
//! what stands for it in the playlist. An update reads the list again: its new songs are looked for
//! and added at the playlist's end, and songs gone from it leave the playlist where the import put
//! them there. Songs added by hand and the playlist's order stay.

use std::collections::{HashMap, VecDeque};

use nori_model::model::{is_provider_id, M3uEntry, Playlist, Song};
use serde::{Deserialize, Serialize};

use crate::m3u::{core_title, fits, ImportPick};

/// One song of an imported list and what stands for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Imported {
    pub entry: M3uEntry,
    pub stands: Stands,
}

/// What stands for a song of an imported list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k")]
pub enum Stands {
    /// This song of the playlist, by its id and source.
    Song { id: String, source: Option<String> },
    /// Left out by hand: never looked for again.
    LeftOut,
    /// Not found: looked for again at each update; `asked` once it was shown for review.
    Missing { asked: bool },
}

impl Stands {
    fn of(song: &Song) -> Self {
        Stands::Song { id: song.id.clone(), source: song.source.clone() }
    }

    /// Whether `song` is the one standing.
    fn is(&self, song: &Song) -> bool {
        matches!(self, Stands::Song { id, source } if *id == song.id && *source == song.source)
    }
}

/// A list's songs as its import's review left them: `picks` in the list's order.
pub fn reviewed(list: Vec<M3uEntry>, picks: &[ImportPick]) -> Vec<Imported> {
    list.into_iter()
        .zip(picks)
        .map(|(entry, pick)| {
            let stands = match pick {
                ImportPick::Found { song } => Stands::of(song),
                ImportPick::LeftOut => Stands::LeftOut,
                ImportPick::Looking | ImportPick::Missing => Stands::Missing { asked: true },
            };
            Imported { entry, stands }
        })
        .collect()
}

/// What an update changes, before its songs are looked for ([`update_plan`]).
#[derive(Debug, Clone, PartialEq)]
pub struct UpdatePlan {
    /// The list as it is now, a song new to it [`Stands::Missing`] and not asked about.
    pub kept: Vec<Imported>,
    /// Rows of the playlist to take out, the last first.
    pub removed: Vec<u32>,
    /// The places in `kept` to look for: songs new to the list and those not found before.
    pub look: Vec<usize>,
    /// Which of `look` the list did not name before.
    pub new: Vec<bool>,
}

/// What two reads of a list name the same song by.
fn name_of(e: &M3uEntry) -> (&str, &str, Option<u32>) {
    (&e.title, &e.artist, e.duration_s)
}

/// How to sync the `songs` in `playlist` after its linked list changes from `before` to `list`.
/// Each song of `list` keeps what stood for it when `before` named it as often; a song `before` named
/// that `list` no longer does leaves the playlist, one of its rows that no other song of the list
/// stands on. A `list` not read `whole` takes nothing out: what it lacks is kept as it was.
pub fn update_plan(before: Vec<Imported>, playlist: &Playlist, songs: &[Song], list: Vec<M3uEntry>, whole: bool) -> UpdatePlan {
    // Which song of `before` each of `list` was: the first by its name not taken yet.
    let was: Vec<Option<usize>> = {
        let mut named: HashMap<_, VecDeque<usize>> = HashMap::new();
        before.iter().enumerate().for_each(|(i, b)| named.entry(name_of(&b.entry)).or_default().push_back(i));
        list.iter().map(|e| named.get_mut(&name_of(e))?.pop_front()).collect()
    };
    let fresh: Vec<bool> = was.iter().map(Option::is_none).collect();
    let mut left: Vec<Option<Imported>> = before.into_iter().map(Some).collect();
    let mut kept: Vec<Imported> = list
        .into_iter()
        .zip(was)
        .map(|(entry, was)| Imported { entry, stands: was.and_then(|i| left[i].take()).map_or(Stands::Missing { asked: false }, |i| i.stands) })
        .collect();
    if !whole {
        kept.extend(left.iter_mut().filter_map(Option::take));
    }
    let mut rows = Rows::of(songs, playlist.mixed);
    for i in &mut kept {
        rows.take(i);
    }
    let mut removed: Vec<u32> = left.iter_mut().flatten().filter_map(|i| rows.take(i)).collect();
    removed.sort_unstable_by(|a, b| b.cmp(a));
    let look: Vec<usize> = kept.iter().enumerate().filter(|(_, i)| matches!(i.stands, Stands::Missing { .. })).map(|(at, _)| at).collect();
    let new = look.iter().map(|&at| fresh.get(at).copied().unwrap_or(false)).collect();
    UpdatePlan { kept, removed, look, new }
}

/// A playlist's rows not taken yet, by the id of the song in each.
struct Rows<'a> {
    playlist: &'a [Song],
    mixed: bool,
    taken: Vec<bool>,
    by_id: HashMap<&'a str, VecDeque<usize>>,
    /// The library's songs by their bare titles, which [`fits`] goes by; made once one is looked for.
    by_title: Option<HashMap<String, Vec<usize>>>,
}

impl<'a> Rows<'a> {
    fn of(playlist: &'a [Song], mixed: bool) -> Rows<'a> {
        let mut by_id: HashMap<_, VecDeque<usize>> = HashMap::new();
        playlist.iter().enumerate().for_each(|(r, s)| by_id.entry(s.id.as_str()).or_default().push_back(r));
        Rows { playlist, mixed, taken: vec![false; playlist.len()], by_id, by_title: None }
    }

    /// The first row left that `i` stands on, taken.
    fn take(&mut self, i: &mut Imported) -> Option<u32> {
        let Stands::Song { id, .. } = &i.stands else { return None };
        if let Some(rows) = self.by_id.get_mut(id.as_str()) {
            if let Some(row) = rows.iter().position(|&r| !self.taken[r] && i.stands.is(&self.playlist[r])).and_then(|at| rows.remove(at)) {
                self.taken[row] = true;
                return Some(row as u32);
            }
        }
        // A server can replace a provider ID with its downloaded copy's library ID.
        // Mixed playlists keep the original ID, so a different copy was added by hand.
        if self.mixed || !is_provider_id(id) {
            return None;
        }
        let playlist = self.playlist;
        let titled = self.by_title.get_or_insert_with(|| {
            let mut titled: HashMap<String, Vec<usize>> = HashMap::new();
            playlist.iter().enumerate().filter(|(_, s)| !is_provider_id(&s.id)).for_each(|(r, s)| titled.entry(core_title(&s.title)).or_default().push(r));
            titled
        });
        let row = titled.get(&core_title(&i.entry.title))?.iter().copied().find(|&r| !self.taken[r] && fits(&playlist[r], &i.entry))?;
        i.stands = Stands::of(&playlist[row]);
        self.taken[row] = true;
        Some(row as u32)
    }
}

/// The songs `found` for places `look` of `kept`, in order, stand for them; those found, to add.
pub fn looked(kept: &mut [Imported], look: &[usize], found: Vec<Option<Song>>) -> Vec<Song> {
    let mut added = Vec::new();
    for (&at, song) in look.iter().zip(found) {
        if let Some(song) = song {
            kept[at].stands = Stands::of(&song);
            added.push(song);
        }
    }
    added
}

/// A song of an imported list not found, asked about in a review: its place in what the import keeps,
/// and the song as the list names it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ImportAsk {
    pub at: u32,
    pub entry: M3uEntry,
}

/// The songs of `kept` not found and not asked about yet, asked about now: a review shows them once.
pub fn asking(kept: &mut [Imported]) -> Vec<ImportAsk> {
    kept.iter_mut()
        .enumerate()
        .filter(|(_, i)| i.stands == Stands::Missing { asked: false })
        .map(|(at, i)| {
            i.stands = Stands::Missing { asked: true };
            ImportAsk { at: at as u32, entry: i.entry.clone() }
        })
        .collect()
}

/// The review of `asked` answered with `picks`, in order; the songs chosen, to add. A song left out is
/// looked for no more; one still not found stays looked for at each update. An answer for a place
/// that names another song now (the list changed since) is dropped.
pub fn answered(kept: &mut [Imported], asked: &[ImportAsk], picks: Vec<ImportPick>) -> Vec<Song> {
    let mut added = Vec::new();
    for (ask, pick) in asked.iter().zip(picks) {
        let Some(i) = kept.get_mut(ask.at as usize).filter(|i| i.entry == ask.entry) else { continue };
        match pick {
            ImportPick::Found { song } => {
                i.stands = Stands::of(&song);
                added.push(song);
            }
            ImportPick::LeftOut => i.stands = Stands::LeftOut,
            ImportPick::Looking | ImportPick::Missing => {}
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(title: &str) -> M3uEntry {
        M3uEntry { duration_s: Some(200), artist: "Band".into(), title: title.into(), path: String::new() }
    }

    fn song(id: &str) -> Song {
        Song { id: id.into(), title: id.into(), ..Default::default() }
    }

    fn standing(title: &str, stands: Stands) -> Imported {
        Imported { entry: entry(title), stands }
    }

    fn on(id: &str) -> Stands {
        Stands::Song { id: id.into(), source: None }
    }

    #[test]
    fn a_review_keeps_what_each_song_became() {
        let picks = [ImportPick::Found { song: song("a") }, ImportPick::LeftOut, ImportPick::Missing];
        let kept = reviewed(vec![entry("A"), entry("B"), entry("C")], &picks);
        assert_eq!(kept.iter().map(|i| i.stands.clone()).collect::<Vec<_>>(), [on("a"), Stands::LeftOut, Stands::Missing { asked: true }]);
    }

    /// A new song is looked for, one gone leaves the playlist; songs added by hand, those left out and
    /// the playlist's order stay, and one not found is looked for again.
    #[test]
    fn an_update_follows_the_list_and_keeps_the_rest() {
        let before = vec![standing("A", on("a")), standing("Gone", on("g")), standing("Out", Stands::LeftOut), standing("Lost", Stands::Missing { asked: true })];
        let playlist = [song("g"), song("mine"), song("a")];
        let plan = update_plan(before, &Playlist::default(), &playlist, vec![entry("New"), entry("A"), entry("Out"), entry("Lost")], true);
        assert_eq!(plan.removed, [0], "only the gone song's row");
        assert_eq!(plan.look, [0, 3], "the new song and the one not found");
        let stands: Vec<_> = plan.kept.iter().map(|i| i.stands.clone()).collect();
        assert_eq!(stands, [Stands::Missing { asked: false }, on("a"), Stands::LeftOut, Stands::Missing { asked: true }]);
    }

    /// A provider's song, downloaded once the playlist took it, stands there by the library's id: the
    /// update knows it by its entry, and takes it out when the list drops it.
    #[test]
    fn a_downloaded_provider_song_is_known_by_its_library_id() {
        let before = vec![standing("Kept", on("ext-bridge-song-1")), standing("Gone", on("ext-bridge-song-2"))];
        let copy = |title: &str| Song { id: format!("lib-{title}"), title: title.into(), artist: "Band".into(), duration: 200, ..Default::default() };
        let playlist = [copy("Gone"), song("mine"), copy("Kept")];
        let plan = update_plan(before, &Playlist::default(), &playlist, vec![entry("Kept")], true);
        assert_eq!(plan.removed, [0], "the dropped song's library copy");
        assert!(plan.look.is_empty(), "nothing looked for again, so nothing added twice");
        assert_eq!(plan.kept[0].stands, on("lib-Kept"), "remembered by its library id");
        // Not yet downloaded: the provider song stands where it is, and nothing else is taken for it.
        let plan = update_plan(vec![standing("Kept", on("ext-bridge-song-1"))], &Playlist::default(), &[song("mine")], vec![entry("Kept")], true);
        assert_eq!(plan.kept[0].stands, on("ext-bridge-song-1"));
    }

    /// A song the list names twice stands on two rows: one leaving takes one row, not the other's.
    #[test]
    fn a_song_named_twice_leaves_one_row() {
        let before = vec![standing("A", on("a")), standing("A", on("a"))];
        let plan = update_plan(before, &Playlist::default(), &[song("a"), song("x"), song("a")], vec![entry("A")], true);
        assert_eq!(plan.removed, [2]);
        let plan = update_plan(vec![standing("A", on("a")), standing("B", on("b"))], &Playlist::default(), &[song("b")], vec![entry("B")], true);
        assert!(plan.removed.is_empty(), "a song already taken out by hand stays out");
    }

    #[test]
    fn rows_go_last_first() {
        let before = vec![standing("A", on("a")), standing("B", on("b"))];
        assert_eq!(update_plan(before, &Playlist::default(), &[song("a"), song("b")], Vec::new(), true).removed, [1, 0]);
    }

    /// Spotify stopped giving a long list's pages: what it didn't give stays, in the playlist and kept.
    #[test]
    fn a_list_read_in_part_takes_nothing_out() {
        let before = vec![standing("A", on("a")), standing("B", on("b"))];
        let plan = update_plan(before, &Playlist::default(), &[song("a"), song("b")], vec![entry("A"), entry("New")], false);
        assert!(plan.removed.is_empty());
        assert_eq!(plan.kept.iter().map(|i| i.entry.title.as_str()).collect::<Vec<_>>(), ["A", "New", "B"]);
        assert_eq!(plan.look, [1]);
    }

    /// Songs found stand and are added; those not found are asked about once, and stay looked for
    /// unless left out.
    #[test]
    fn songs_found_are_added_and_the_rest_asked_about_once() {
        let mut plan = update_plan(Vec::new(), &Playlist::default(), &[], vec![entry("A"), entry("B"), entry("C"), entry("D")], true);
        let added = looked(&mut plan.kept, &plan.look, vec![Some(song("a")), None, None, None]);
        assert_eq!(added, [song("a")]);
        let ask = asking(&mut plan.kept);
        assert_eq!(ask.iter().map(|a| a.at).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(asking(&mut plan.kept).is_empty(), "asked once");
        let added = answered(&mut plan.kept, &ask, vec![ImportPick::Found { song: song("b2") }, ImportPick::Missing, ImportPick::LeftOut]);
        assert_eq!(added, [song("b2")]);
        let stands: Vec<Stands> = plan.kept.iter().map(|i| i.stands.clone()).collect();
        assert_eq!(stands, [on("a"), on("b2"), Stands::Missing { asked: true }, Stands::LeftOut]);
        let replan = update_plan(plan.kept, &Playlist::default(), &[song("a"), song("b2")], vec![entry("A"), entry("B"), entry("C"), entry("D")], true);
        assert_eq!(replan.look, [2], "the one not found is looked for again");
    }

    /// An answer for a place the list moved since is dropped.
    #[test]
    fn an_answer_for_a_moved_song_is_dropped() {
        let mut kept = vec![standing("A", Stands::Missing { asked: true })];
        let ask = [ImportAsk { at: 0, entry: entry("B") }, ImportAsk { at: 5, entry: entry("A") }];
        let added = answered(&mut kept, &ask, vec![ImportPick::Found { song: song("b") }, ImportPick::Found { song: song("a") }]);
        assert!(added.is_empty());
        assert_eq!(kept[0].stands, Stands::Missing { asked: true });
    }
}
