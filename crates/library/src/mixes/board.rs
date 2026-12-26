//! The "For you" row: daily and weekly mixes, the current Top songs ranking and the favourites.
//! Tiles, pages and playback read the same draw, kept per core and stored, so a restart shows the
//! period's draw at once and the same one: a draw again over an index that has grown since would differ.

use std::collections::HashMap;
use std::ops::Deref;

use nori_look::theme::{Dye, Palette};
use nori_model::{Keyed, Song};
use rusqlite::Connection;

use super::{discover_in_turns, listen_again, quick_picks, rewind, top, Known};

/// The id of the favourites tile and page; every other id names one of [MIXES].
pub const FAVOURITES_MIX: &str = "favourites";

/// How many songs one draw holds.
pub const DRAW: usize = 50;

/// What a mix draws from the index.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    QuickPicks,
    Discover,
    ListenAgain,
    Rewind,
    Top,
}

/// Which "For you" tile or page this is; the client names it ("Quick picks", "Top songs").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[repr(u8)]
pub enum MixName {
    Favourites,
    QuickPicks,
    Discover,
    Rewind,
    ListenAgain,
    Top,
}

/// One "For you" mix: `id` is the route, `kind` the draw, `name` the tile.
pub struct Spec {
    pub id: &'static str,
    pub kind: Kind,
    pub name: MixName,
    pub weekly: bool,
    /// The tile's colour, under its covers and name.
    colour: u32,
}

impl Spec {
    /// Top songs is a ranking, not a draw: asking for another would give the same list.
    pub fn refreshable(&self) -> bool {
        self.kind != Kind::Top
    }

    /// The period `today_epoch_day` (the local date) falls in, for this mix: its draw stands until the next.
    pub fn period(&self, today_epoch_day: i64) -> i64 {
        if self.weekly { today_epoch_day / 7 } else { today_epoch_day }
    }
}

/// The mixes "For you" offers, in the order it offers them.
pub const MIXES: [Spec; 5] = [
    Spec { id: "quick-picks", kind: Kind::QuickPicks, name: MixName::QuickPicks, weekly: false, colour: 0xFF8E_3BD6 },
    Spec { id: "discover", kind: Kind::Discover, name: MixName::Discover, weekly: false, colour: 0xFF1E_88E5 },
    Spec { id: "rewind", kind: Kind::Rewind, name: MixName::Rewind, weekly: true, colour: 0xFFB0_7A1E },
    Spec { id: "listen-again", kind: Kind::ListenAgain, name: MixName::ListenAgain, weekly: false, colour: 0xFF00_897B },
    Spec { id: "top", kind: Kind::Top, name: MixName::Top, weekly: false, colour: 0xFFE0_662B },
];

/// The mix `id` names; none for an id this build does not know.
pub fn spec_of(id: &str) -> Option<&'static Spec> {
    MIXES.iter().find(|s| s.id == id)
}

/// The favourites tile's colour, and the one a mix this build does not know wears.
const FAVOURITES_COLOUR: u32 = 0xFFE0_335A;
const OTHER_COLOUR: u32 = 0xFF5C_6BC0;

/// A mix tile's colours: its own, a deeper one (45 % to black), and the deeper at 0, 72 and 94 % alpha.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn mix_tile_colours(id: String) -> Vec<u32> {
    use nori_look::compose::with_alpha;
    let (seed, deep) = (seed_of(&id), deep_of(&id));
    vec![seed, deep, with_alpha(deep, 0.0), with_alpha(deep, 0.72), with_alpha(deep, 0.94)]
}

/// A mix card's colours on Home: for favourites, the season's own raised container plate
/// ([`nori_look::theme::roles`]'s `container`) with the worn appearance's ink and seal accent, matching the
/// Continue card; for every other mix, the season's paper dyed with the tile's deeper colour as a cover's
/// page is ([`nori_look::theme::Dye`], which takes `light`, `dark` and `dark_theme`).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn mix_card_colours(id: String, light: Palette, dark: Palette, dark_theme: bool) -> Palette {
    if id == FAVOURITES_MIX {
        let season = if dark_theme { dark } else { light };
        Palette { page: nori_look::theme::roles(season).container, ..season }
    } else {
        Dye::new(deep_of(&id), light, dark, dark_theme).palette()
    }
}

fn seed_of(id: &str) -> u32 {
    if id == FAVOURITES_MIX { FAVOURITES_COLOUR } else { spec_of(id).map_or(OTHER_COLOUR, |s| s.colour) }
}

fn deep_of(id: &str) -> u32 {
    nori_look::compose::blend(seed_of(id), 0xFF00_0000, 0.45)
}

/// Four different covers, for a tile's collage.
pub fn cover_ids<'a>(songs: impl IntoIterator<Item = &'a Song>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(4);
    for art in songs.into_iter().filter_map(|s| s.cover_art.as_deref()) {
        if out.len() == 4 {
            break;
        }
        if !out.iter().any(|o| o == art) {
            out.push(art.to_string());
        }
    }
    out
}

// ---- what crosses to the app -----------------------------------------------

/// A "For you" tile: which it is and up to four cover ids of what is in it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixTile {
    pub id: String,
    pub name: MixName,
    pub covers: Vec<String>,
    pub favourites: bool,
}

/// A mix page: exactly the songs that play, in the order they play.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixSheet {
    pub id: String,
    pub name: MixName,
    pub songs: Vec<Song>,
    /// Up to four cover ids.
    pub covers: Vec<String>,
    /// False for favourites (they follow the hearts) and for top songs (there is only one draw of those).
    pub refreshable: bool,
    pub favourites: bool,
    /// The songs' summed length in seconds, for the line under the title ("12 songs · 48:10").
    pub seconds: u64,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum MixLookup {
    /// No mix has this id (the client says so, with the id it asked for).
    Unknown,
    /// Not drawn yet (or, for favourites, not handed over yet): the page keeps its loader.
    NotDrawn,
    Ready { sheet: MixSheet },
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum MixDraw {
    Unknown,
    /// This period's draw was already there.
    Kept,
    Drawn,
    /// The index gave nothing: call again with the server's random songs, which stand in for the mix.
    NeedsFallback,
}

/// What warming the row did: whether any tile changed, and which mixes need the server's random songs.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct MixWarm {
    pub changed: bool,
    pub needs_fallback: Vec<String>,
}

// ---- the boards ------------------------------------------------------------

/// One mix as drawn: its songs, the period it was drawn for and which draw of that period it is.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Drawn {
    pub songs: Vec<Song>,
    pub period: i64,
    pub generation: i64,
    /// Random songs standing in until the first ranked songs are available.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fallback: bool,
    /// The songs of the draws before this one, the latest first, up to [`SHOWN`]: Discover's next draw
    /// brings others, by key ([`nori_model::ItemKey::text`]). Empty for the other mixes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
}

impl Drawn {
    /// The songs of this draw and those before it, by key: what the next draw comes after.
    pub fn shown(&self) -> impl Iterator<Item = String> + '_ {
        self.songs.iter().map(|s| s.key().text().into_owned()).chain(self.before.iter().cloned())
    }
}

/// How many songs of Discover's earlier draws are remembered: ten draws.
pub const SHOWN: usize = 10 * DRAW;

/// One core's "For you" row: each mix's draw and the favourites handed over.
#[derive(Default)]
pub struct Board {
    pub drawn: HashMap<&'static str, Drawn>,
    /// Connection-local database revision at the last Top songs check. Recheck after reopening.
    pub top_checked: Option<(u64, i64)>,
    /// None until the app has handed the starred songs over once.
    pub favourites: Option<Vec<Song>>,
}

impl Board {
    /// The draws [`Board::stored`] wrote; those of mixes this build no longer has are left out.
    pub fn from_stored(stored: &str) -> Board {
        let drawn: HashMap<String, Drawn> = serde_json::from_str(stored).unwrap_or_default();
        Board { drawn: drawn.into_iter().filter_map(|(id, d)| Some((spec_of(&id)?.id, d))).collect(), ..Board::default() }
    }

    /// The draws, as the next run reads them back.
    pub fn stored(&self) -> String {
        serde_json::to_string(&self.drawn).unwrap_or_default()
    }
}

/// A draw that fails reads as an empty one, which then falls back to the server's random songs.
/// `known` is for [`Kind::Discover`], which takes the connection from `db` again for each of its reads
/// ([`discover_in_turns`]).
pub fn draw<C: Deref<Target = Connection>>(db: impl Fn() -> C, kind: Kind, seed: u64, now_ms: i64, known: &Known) -> Vec<Song> {
    match kind {
        Kind::QuickPicks => quick_picks(&db(), DRAW, seed, now_ms),
        Kind::Discover => discover_in_turns(db, DRAW, seed, now_ms, known),
        Kind::ListenAgain => listen_again(&db(), DRAW, seed, now_ms),
        Kind::Rewind => rewind(&db(), DRAW, seed, now_ms),
        Kind::Top => top(&db(), DRAW, now_ms),
    }
    .unwrap_or_default()
}

/// The tiles before any draw: favourites, then the mixes when the taste model is on.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn mix_tiles(taste: bool) -> Vec<MixTile> {
    let mut out = vec![MixTile { id: FAVOURITES_MIX.into(), name: MixName::Favourites, covers: vec![], favourites: true }];
    if taste {
        out.extend(MIXES.iter().map(|s| MixTile { id: s.id.into(), name: s.name, covers: vec![], favourites: false }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::tests::song;

    #[test]
    fn tiles() {
        let c = mix_tile_colours("top".into());
        // Compose's blend(Color(0xFFE0662B), Color.Black, 0.45f), and the band's alphas in 8 bits.
        assert_eq!(c, [0xFFE0_662B, 0xFF7B_3818, 0x007B_3818, 0xB87B_3818, 0xF07B_3818]);
        assert_eq!(mix_tile_colours(FAVOURITES_MIX.into())[0], FAVOURITES_COLOUR);
        assert_eq!(mix_tile_colours("gone".into())[0], OTHER_COLOUR);

        // Covers are four distinct.
        let mut l: Vec<Song> = (0..8).map(|i| song(&i.to_string(), "t", "a", "b", "", 0)).collect();
        l[1].cover_art = l[0].cover_art.clone();
        l[2].cover_art = None;
        assert_eq!(cover_ids(&l), ["cv-0", "cv-3", "cv-4", "cv-5"]);

        // Catalogue and tiles.
        assert!(MIXES.iter().all(|m| m.refreshable() == (m.id != "top")));
        let ids = |tiles: Vec<MixTile>| tiles.into_iter().map(|t| t.id).collect::<Vec<_>>();
        let every: Vec<String> = std::iter::once(FAVOURITES_MIX.to_string()).chain(MIXES.iter().map(|m| m.id.to_string())).collect();
        assert_eq!(ids(mix_tiles(true)), every);
        assert_eq!(ids(mix_tiles(false)), [FAVOURITES_MIX], "no taste yet: only favourites");
    }

    #[test]
    fn a_mix_card_is_paper_dyed_its_own_colour() {
        use nori_look::color::{color_to_hsl, luminance};
        use nori_look::theme::{palette, Season};
        let contrast = |a: u32, b: u32| {
            let (x, y) = (luminance(a) + 0.05, luminance(b) + 0.05);
            x.max(y) / x.min(y)
        };
        let ids = MIXES.iter().map(|m| m.id);
        for season in [Season::Spring, Season::Autumn] {
            let (light, dark) = (palette(Some(season), 1, 1, false, false, false), palette(Some(season), 1, 1, false, true, false));
            for dark_theme in [false, true] {
                let mut pages = Vec::new();
                for id in ids.clone() {
                    let card = mix_card_colours(id.into(), light, dark, dark_theme);
                    assert!(contrast(card.ink, card.page) >= 7.0, "{id} {season:?} dark {dark_theme}: ink on {:08x}", card.page);
                    let off = (color_to_hsl(card.page)[0] - color_to_hsl(seed_of(id))[0]).abs();
                    assert!(off.min(360.0 - off) < 20.0, "{id} {season:?} dark {dark_theme}: {:08x} is not its colour", card.page);
                    pages.push(card.page);
                }
                pages.sort();
                pages.dedup();
                assert_eq!(pages.len(), MIXES.len(), "each mix its own card");
            }
        }
    }

    #[test]
    fn favourites_card_wears_season_container_plate() {
        use nori_look::color::luminance;
        use nori_look::dress::{self, Scheme};
        use nori_look::theme::{palette, roles, SEASONS};
        let contrast = |a: u32, b: u32| {
            let (x, y) = (luminance(a) + 0.05, luminance(b) + 0.05);
            x.max(y) / x.min(y)
        };
        let mut day_accents = Vec::new();
        let mut night_accents = Vec::new();
        for season in SEASONS {
            for (dark_theme, amoled, mode) in [(false, false, "day"), (true, false, "night"), (true, true, "midnight")] {
                let light = palette(Some(season), 1, 1, false, false, amoled);
                let dark = palette(Some(season), 1, 1, false, true, amoled);
                let worn = if dark_theme { dark } else { light };
                let card = mix_card_colours(FAVOURITES_MIX.into(), light, dark, dark_theme);
                let plate = dress::plain(&Scheme::from(roles(worn)))[dress::SURFACE_CONTAINER];
                assert_eq!(card.page, plate, "{season:?} {mode} card matches container plate");
                assert_eq!((card.ink, card.accent), (worn.ink, worn.accent), "{season:?} {mode} card keeps worn ink and seal accent");
                assert_ne!(card.page, worn.page, "{season:?} {mode} card differs from page");
                assert!(contrast(card.ink, card.page) >= 7.0, "{season:?} {mode} card ink reads");
                assert!(contrast(card.accent, card.page) >= 3.0, "{season:?} {mode} card seal reads");
                if !dark_theme {
                    day_accents.push(card.accent);
                } else if !amoled {
                    night_accents.push(card.accent);
                }
            }
        }
        day_accents.sort();
        day_accents.dedup();
        night_accents.sort();
        night_accents.dedup();
        assert_eq!(day_accents.len(), SEASONS.len(), "each season wears its own seal accent in day");
        assert_eq!(night_accents.len(), SEASONS.len(), "each season wears its own seal accent in night");
    }

}
