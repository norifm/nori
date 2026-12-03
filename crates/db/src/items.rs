//! The library index's rows: a column per field of the songs, albums and artists it keeps (each kind
//! fills its own and leaves the rest NULL, which costs a byte), read back into the records by column.
//! Nested fields are packed: replay gain as six little-endian f32 (NaN for none), lists as text joined
//! by unit and record separators.

use std::collections::{HashMap, HashSet};

use nori_model::{Album, Artist, ArtistRef, ExplicitStatus, ItemKey, Keyed, ReplayGain, Song};
use rusqlite::types::{ToSqlOutput, Value, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, ToSql};

use crate::ItemKind;

/// The `items` table and the indexes the library's queries use.
pub(crate) const TABLE: &str = "
CREATE TABLE IF NOT EXISTS items(rowid INTEGER PRIMARY KEY, server TEXT NOT NULL, kind INTEGER NOT NULL, id TEXT NOT NULL,
  title TEXT, album TEXT, artist TEXT, album_id TEXT, artist_id TEXT, cover_art TEXT, duration INTEGER, track INTEGER, disc_number INTEGER,
  year INTEGER, genre TEXT, suffix TEXT, content_type TEXT, bit_rate INTEGER, size INTEGER, sampling_rate INTEGER, bit_depth INTEGER,
  user_rating INTEGER, starred INTEGER, is_external INTEGER, replay_gain BLOB, artists TEXT, created TEXT, play_count INTEGER, played TEXT,
  path TEXT, explicit_status INTEGER, channel_count INTEGER, music_brainz_id TEXT, bpm INTEGER, comment TEXT, grouping TEXT, moods TEXT, name TEXT, song_count INTEGER,
  release_types TEXT, is_compilation INTEGER, artist_image_url TEXT, album_count INTEGER,
  title_key BLOB, album_key BLOB, artist_key BLOB, name_key BLOB,
  UNIQUE(server, kind, id));
CREATE INDEX IF NOT EXISTS items_genre ON items(server, genre COLLATE NOCASE) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_artist ON items(server, artist_id) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_album ON items(server, album_id) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_year ON items(server, year) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_duration ON items(server, duration) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_created ON items(server, created) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_plays ON items(server, play_count) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_starred ON items(server, starred) WHERE kind=2 AND starred=1;
CREATE INDEX IF NOT EXISTS items_rated ON items(server, user_rating) WHERE kind=2 AND user_rating>=4;
CREATE INDEX IF NOT EXISTS items_title_key ON items(server, title_key) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_artist_key ON items(server, artist_key) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_album_key ON items(server, album_key) WHERE kind=2;
";

/// Downloaded songs: their columns as in `items`, when each was queued, whether it finished, and how its
/// file is named in the platform's store (`named`: 0 by the song's id, 1 by its id and `server`; NULL in a
/// row from before 1.3, until its file is found).
pub(crate) const DOWNLOADS: &str = "
CREATE TABLE IF NOT EXISTS downloads(server TEXT NOT NULL, id TEXT NOT NULL, ts INTEGER NOT NULL, done INTEGER NOT NULL DEFAULT 0,
  title TEXT, album TEXT, artist TEXT, album_id TEXT, artist_id TEXT, cover_art TEXT, duration INTEGER, track INTEGER, disc_number INTEGER,
  year INTEGER, genre TEXT, suffix TEXT, content_type TEXT, bit_rate INTEGER, size INTEGER, sampling_rate INTEGER, bit_depth INTEGER,
  user_rating INTEGER, starred INTEGER, is_external INTEGER, replay_gain BLOB, artists TEXT, created TEXT, play_count INTEGER, played TEXT,
  path TEXT, explicit_status INTEGER, channel_count INTEGER, music_brainz_id TEXT, bpm INTEGER, comment TEXT, grouping TEXT, moods TEXT,
  named INTEGER, PRIMARY KEY(server, id)) WITHOUT ROWID;
";

/// The statement that adds a download to the rows of its song's source, its file named by its id and
/// that source: id ?1, queued at ?2, the source ?3 (NULL: the connection's own), then the song's columns.
pub fn add_download_sql() -> String {
    let marks = (0..Song::COLUMNS.len()).map(|k| format!("?{}", k + 4)).collect::<Vec<_>>().join(", ");
    format!("INSERT INTO downloads(server, id, ts, named, {}) VALUES(coalesce(?3, sid()), ?1, ?2, 1, {marks})", Song::COLUMNS.join(", "))
}

/// [`add_download_sql`]'s parameters for `song` queued at `ts`.
pub fn download_params(song: &Song, ts: i64) -> Vec<Value> {
    let mut p = vec![Value::Text(song.id.clone()), Value::Integer(ts), song.source.clone().map_or(Value::Null, Value::Text)];
    p.extend(song.values());
    p
}

macro_rules! item_cols {
    ($($(#[$meta:meta])* $name:ident / $load:ident = $cols:literal;)*) => {$(
        $(#[$meta])*
        pub const $name: &str = $cols;
        pub(crate) const $load: &str = concat!("SELECT ", $cols, " FROM items i WHERE rowid = ?1");
    )*};
}

item_cols! {
    /// A song's columns, in [`song`]'s order; the query names the table `i`. The last is the source whose
    /// rows it is in: NULL for the connection's own ([`crate::IN_PROFILE`]).
    SONG / LOAD_SONG = "i.id, i.title, i.album, i.artist, i.album_id, i.artist_id, i.cover_art, i.duration, i.track, i.disc_number, i.year, i.genre, i.suffix, i.content_type, i.bit_rate, i.size, i.sampling_rate, i.bit_depth, i.user_rating, i.starred, i.is_external, i.replay_gain, i.artists, i.created, i.play_count, i.played, i.path, i.explicit_status, i.channel_count, i.music_brainz_id, i.bpm, i.comment, i.grouping, i.moods, nullif(i.server, sid())";
    /// An album's columns, in [`album`]'s order, its source last as in [`SONG`].
    ALBUM / LOAD_ALBUM = "i.id, i.name, i.artist, i.artist_id, i.cover_art, i.song_count, i.duration, i.year, i.genre, i.starred, i.is_external, i.release_types, i.is_compilation, i.user_rating, i.play_count, i.created, i.explicit_status, i.music_brainz_id, i.grouping, i.moods, nullif(i.server, sid())";
    /// An artist's columns, in [`artist`]'s order, its source last as in [`SONG`].
    ARTIST / LOAD_ARTIST = "i.id, i.name, i.cover_art, i.artist_image_url, i.album_count, i.starred, i.is_external, nullif(i.server, sid())";
}

const UNIT: char = '\u{1f}';
const RECORD: char = '\u{1e}';

/// The song whose [`SONG`] columns start at `at`.
pub fn song(r: &Row, at: usize) -> rusqlite::Result<Song> {
    let g = |k: usize| at + k;
    let song = Song {
        id: r.get(g(0))?,
        title: text(r, g(1))?,
        album: text(r, g(2))?,
        artist: text(r, g(3))?,
        album_id: r.get(g(4))?,
        artist_id: r.get(g(5))?,
        cover_art: r.get(g(6))?,
        duration: number(r, g(7))?,
        track: number(r, g(8))?,
        disc_number: number(r, g(9))?,
        year: number(r, g(10))?,
        genre: r.get(g(11))?,
        suffix: text(r, g(12))?,
        content_type: text(r, g(13))?,
        bit_rate: number(r, g(14))?,
        size: r.get::<_, Option<i64>>(g(15))?.unwrap_or(0) as u64,
        sampling_rate: number(r, g(16))?,
        bit_depth: number(r, g(17))?,
        user_rating: number(r, g(18))? as u8,
        starred: flag(r, g(19))?,
        is_external: flag(r, g(20))?,
        replay_gain: r.get_ref(g(21))?.as_blob_or_null()?.map(unpack_gain),
        artists: r.get_ref(g(22))?.as_str_or_null()?.map(unpack_artists).unwrap_or_default(),
        created: r.get(g(23))?,
        play_count: number(r, g(24))?,
        played: r.get(g(25))?,
        path: r.get(g(26))?,
        explicit_status: explicit(number(r, g(27))?),
        channel_count: number(r, g(28))?,
        music_brainz_id: r.get(g(29))?,
        bpm: number(r, g(30))?,
        comment: r.get(g(31))?,
        grouping: r.get(g(32))?,
        moods: r.get_ref(g(33))?.as_str_or_null()?.map(|t| t.split(RECORD).filter(|s| !s.is_empty()).map(str::to_string).collect()).unwrap_or_default(),
        source: None,
        source_marked: false,
        line: String::new(),
    }
    .dressed();
    Ok(in_source(song, r.get_ref(g(34))?.as_str_or_null()?))
}

/// The album whose [`ALBUM`] columns start at `at`.
pub fn album(r: &Row, at: usize) -> rusqlite::Result<Album> {
    let g = |k: usize| at + k;
    let album = Album {
        id: r.get(g(0))?,
        name: text(r, g(1))?,
        artist: text(r, g(2))?,
        artist_id: r.get(g(3))?,
        cover_art: r.get(g(4))?,
        song_count: number(r, g(5))?,
        duration: number(r, g(6))?,
        year: number(r, g(7))?,
        genre: r.get(g(8))?,
        starred: flag(r, g(9))?,
        is_external: flag(r, g(10))?,
        release_types: r.get_ref(g(11))?.as_str_or_null()?.map(|t| t.split(RECORD).filter(|s| !s.is_empty()).map(str::to_string).collect()).unwrap_or_default(),
        is_compilation: flag(r, g(12))?,
        user_rating: number(r, g(13))? as u8,
        play_count: number(r, g(14))?,
        created: r.get(g(15))?,
        explicit_status: explicit(number(r, g(16))?),
        music_brainz_id: r.get(g(17))?,
        grouping: r.get(g(18))?,
        moods: r.get_ref(g(19))?.as_str_or_null()?.map(|t| t.split(RECORD).filter(|s| !s.is_empty()).map(str::to_string).collect()).unwrap_or_default(),
        // Not kept: only an artist's page orders by them, and it reads the server's answer.
        release_date: None,
        original_release_date: None,
        source: None,
        source_marked: false,
        subtitle: String::new(),
    }
    .dressed();
    Ok(in_source(album, r.get_ref(g(20))?.as_str_or_null()?))
}

/// The artist whose [`ARTIST`] columns start at `at`.
pub fn artist(r: &Row, at: usize) -> rusqlite::Result<Artist> {
    let g = |k: usize| at + k;
    let artist = Artist {
        id: r.get(g(0))?,
        name: text(r, g(1))?,
        cover_art: r.get(g(2))?,
        artist_image_url: r.get(g(3))?,
        album_count: r.get::<_, Option<i64>>(g(4))?.map(|n| n as u32),
        starred: flag(r, g(5))?,
        is_external: flag(r, g(6))?,
        source: None,
        source_marked: false,
    };
    Ok(in_source(artist, r.get_ref(g(7))?.as_str_or_null()?))
}

/// `item` as the profile has it from the source its row is in (`source`, None: the connection's own).
fn in_source<T: Keyed>(mut item: T, source: Option<&str>) -> T {
    if let Some(source) = source {
        item.of_source(source);
    }
    item
}

fn cover_ref(cover: &Option<String>) -> RefVal<'_> {
    match cover.as_deref() {
        None => RefVal::Null,
        Some(c) => RefVal::Text(c.split_once(ItemKey::SOURCE_MARK).map_or(c, |(id, _)| id)),
    }
}

fn text(r: &Row, at: usize) -> rusqlite::Result<String> {
    Ok(r.get::<_, Option<String>>(at)?.unwrap_or_default())
}

fn number(r: &Row, at: usize) -> rusqlite::Result<u32> {
    Ok(r.get::<_, Option<i64>>(at)?.unwrap_or(0) as u32)
}

fn flag(r: &Row, at: usize) -> rusqlite::Result<bool> {
    Ok(r.get::<_, Option<i64>>(at)?.unwrap_or(0) != 0)
}

fn explicit(n: u32) -> ExplicitStatus {
    match n {
        1 => ExplicitStatus::Clean,
        2 => ExplicitStatus::Explicit,
        _ => ExplicitStatus::Unmarked,
    }
}

fn explicit_number(e: ExplicitStatus) -> i64 {
    match e {
        ExplicitStatus::Unmarked => 0,
        ExplicitStatus::Clean => 1,
        ExplicitStatus::Explicit => 2,
    }
}

fn pack_gain_into(g: &ReplayGain, out: &mut [u8; 24]) {
    let vals = [g.track_gain, g.album_gain, g.track_peak, g.album_peak, g.base_gain, g.fallback_gain];
    for (i, v) in vals.into_iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.unwrap_or(f32::NAN).to_le_bytes());
    }
}

fn unpack_gain(b: &[u8]) -> ReplayGain {
    let v = |k: usize| b.get(k * 4..k * 4 + 4).map(|x| f32::from_le_bytes(x.try_into().unwrap())).filter(|f| !f.is_nan());
    ReplayGain { track_gain: v(0), album_gain: v(1), track_peak: v(2), album_peak: v(3), base_gain: v(4), fallback_gain: v(5) }
}

fn pack_artists_into<'a>(a: &[ArtistRef], out: &'a mut String) -> RefVal<'a> {
    if a.is_empty() {
        return RefVal::Null;
    }
    out.clear();
    for (i, r) in a.iter().enumerate() {
        if i > 0 {
            out.push(RECORD);
        }
        out.push_str(&r.id);
        out.push(UNIT);
        out.push_str(&r.name);
    }
    RefVal::Text(out.as_str())
}

fn join_into<'a>(items: &[String], out: &'a mut String) -> RefVal<'a> {
    if items.is_empty() {
        return RefVal::Null;
    }
    out.clear();
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push(RECORD);
        }
        out.push_str(s);
    }
    RefVal::Text(out.as_str())
}

fn unpack_artists(t: &str) -> Vec<ArtistRef> {
    t.split(RECORD).map(|a| a.split_once(UNIT).map_or_else(|| ArtistRef { id: a.to_string(), name: String::new() }, |(id, name)| ArtistRef { id: id.into(), name: name.into() })).collect()
}

fn opt_ref(s: &Option<String>) -> RefVal<'_> {
    match s.as_deref() {
        None => RefVal::Null,
        Some(t) => RefVal::Text(t),
    }
}

/// Borrowed column value for zero-allocation comparison and statement binding.
#[derive(Clone, Copy)]
pub enum RefVal<'a> {
    Null,
    Int(i64),
    Text(&'a str),
    Blob(&'a [u8]),
}

impl RefVal<'_> {
    fn matches(self, read: ValueRef<'_>) -> bool {
        match (read, self) {
            (ValueRef::Null, Self::Null) => true,
            (ValueRef::Integer(a), Self::Int(b)) => a == b,
            (ValueRef::Text(a), Self::Text(b)) => a == b.as_bytes(),
            (ValueRef::Blob(a), Self::Blob(b)) => a == b,
            _ => false,
        }
    }

    fn to_owned_value(self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Int(n) => Value::Integer(n),
            Self::Text(s) => Value::Text(s.to_owned()),
            Self::Blob(b) => Value::Blob(b.to_vec()),
        }
    }
}

impl ToSql for RefVal<'_> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match *self {
            Self::Null => ToSqlOutput::Borrowed(ValueRef::Null),
            Self::Int(n) => ToSqlOutput::Borrowed(ValueRef::Integer(n)),
            Self::Text(s) => ToSqlOutput::Borrowed(ValueRef::Text(s.as_bytes())),
            Self::Blob(b) => ToSqlOutput::Borrowed(ValueRef::Blob(b)),
        })
    }
}

const MAX_COLS: usize = 36;

/// Reusable buffers for packing nested columns during a batch index.
#[derive(Default)]
pub struct ColScratch {
    gain: [u8; 24],
    artists: String,
    moods: String,
    release_types: String,
}

/// Reusable buffers for sort keys and FTS text during a batch index.
#[derive(Default)]
pub(crate) struct IndexScratch {
    cols: ColScratch,
    keys: [Vec<u8>; 3],
    fts: String,
}

/// A record the index keeps: its kind, id, searched text and columns.
pub trait Item {
    const KIND: ItemKind;
    /// The columns [`Item::values`] fills, in order.
    const COLUMNS: &'static [&'static str];
    /// The columns, of [`Item::COLUMNS`], sorted in natural order: each has its [`crate::natural_key`] in
    /// `<column>_key`.
    const SORTED: &'static [&'static str];
    /// Indices of [`Item::SORTED`] in [`Item::COLUMNS`].
    const SORTED_IDX: &'static [usize];
    /// Bitmask of [`Item::COLUMNS`] indices that feed the FTS text.
    const FTS_MASK: u64;
    fn id(&self) -> &str;
    fn write_text(&self, out: &mut String);
    fn columns<'a>(&'a self, scratch: &'a mut ColScratch, out: &mut [RefVal<'a>; MAX_COLS]) -> usize;

    fn text(&self) -> String {
        let mut s = String::new();
        self.write_text(&mut s);
        s
    }

    fn values(&self) -> Vec<Value> {
        let mut scratch = ColScratch::default();
        let mut cols = [RefVal::Null; MAX_COLS];
        let n = self.columns(&mut scratch, &mut cols);
        cols[..n].iter().map(|v| v.to_owned_value()).collect()
    }
}

impl Item for Song {
    const KIND: ItemKind = ItemKind::Song;
    const COLUMNS: &'static [&'static str] = &[
        "title", "album", "artist", "album_id", "artist_id", "cover_art", "duration", "track", "disc_number", "year", "genre", "suffix", "content_type", "bit_rate", "size",
        "sampling_rate", "bit_depth", "user_rating", "starred", "is_external", "replay_gain", "artists", "created", "play_count", "played", "path", "explicit_status",
        "channel_count", "music_brainz_id", "bpm", "comment", "grouping", "moods",
    ];
    const SORTED: &'static [&'static str] = &["title", "album", "artist"];
    const SORTED_IDX: &'static [usize] = &[0, 1, 2];
    const FTS_MASK: u64 = (1 << 0) | (1 << 1) | (1 << 2);

    fn id(&self) -> &str {
        &self.id
    }

    fn write_text(&self, out: &mut String) {
        out.clear();
        out.push_str(&self.title);
        out.push(' ');
        out.push_str(&self.artist);
        out.push(' ');
        out.push_str(&self.album);
    }

    fn columns<'a>(&'a self, scratch: &'a mut ColScratch, out: &mut [RefVal<'a>; MAX_COLS]) -> usize {
        let gain = match &self.replay_gain {
            None => RefVal::Null,
            Some(g) => {
                pack_gain_into(g, &mut scratch.gain);
                RefVal::Blob(&scratch.gain)
            }
        };
        out[0] = RefVal::Text(&self.title);
        out[1] = RefVal::Text(&self.album);
        out[2] = RefVal::Text(&self.artist);
        out[3] = opt_ref(&self.album_id);
        out[4] = opt_ref(&self.artist_id);
        out[5] = cover_ref(&self.cover_art);
        out[6] = RefVal::Int(self.duration.into());
        out[7] = RefVal::Int(self.track.into());
        out[8] = RefVal::Int(self.disc_number.into());
        out[9] = RefVal::Int(self.year.into());
        out[10] = opt_ref(&self.genre);
        out[11] = RefVal::Text(&self.suffix);
        out[12] = RefVal::Text(&self.content_type);
        out[13] = RefVal::Int(self.bit_rate.into());
        out[14] = RefVal::Int(self.size as i64);
        out[15] = RefVal::Int(self.sampling_rate.into());
        out[16] = RefVal::Int(self.bit_depth.into());
        out[17] = RefVal::Int(self.user_rating.into());
        out[18] = RefVal::Int(self.starred.into());
        out[19] = RefVal::Int(self.is_external.into());
        out[20] = gain;
        out[21] = pack_artists_into(&self.artists, &mut scratch.artists);
        out[22] = opt_ref(&self.created);
        out[23] = RefVal::Int(self.play_count.into());
        out[24] = opt_ref(&self.played);
        out[25] = opt_ref(&self.path);
        out[26] = RefVal::Int(explicit_number(self.explicit_status));
        out[27] = RefVal::Int(self.channel_count.into());
        out[28] = opt_ref(&self.music_brainz_id);
        out[29] = RefVal::Int(self.bpm.into());
        out[30] = opt_ref(&self.comment);
        out[31] = opt_ref(&self.grouping);
        out[32] = join_into(&self.moods, &mut scratch.moods);
        33
    }
}

impl Item for Album {
    const KIND: ItemKind = ItemKind::Album;
    const COLUMNS: &'static [&'static str] = &[
        "name", "artist", "artist_id", "cover_art", "song_count", "duration", "year", "genre", "starred", "is_external", "release_types", "is_compilation", "user_rating",
        "play_count", "created", "explicit_status", "music_brainz_id", "grouping", "moods",
    ];
    const SORTED: &'static [&'static str] = &["name", "artist"];
    const SORTED_IDX: &'static [usize] = &[0, 1];
    const FTS_MASK: u64 = (1 << 0) | (1 << 1);

    fn id(&self) -> &str {
        &self.id
    }

    fn write_text(&self, out: &mut String) {
        out.clear();
        out.push_str(&self.name);
        out.push(' ');
        out.push_str(&self.artist);
    }

    fn columns<'a>(&'a self, scratch: &'a mut ColScratch, out: &mut [RefVal<'a>; MAX_COLS]) -> usize {
        out[0] = RefVal::Text(&self.name);
        out[1] = RefVal::Text(&self.artist);
        out[2] = opt_ref(&self.artist_id);
        out[3] = cover_ref(&self.cover_art);
        out[4] = RefVal::Int(self.song_count.into());
        out[5] = RefVal::Int(self.duration.into());
        out[6] = RefVal::Int(self.year.into());
        out[7] = opt_ref(&self.genre);
        out[8] = RefVal::Int(self.starred.into());
        out[9] = RefVal::Int(self.is_external.into());
        out[10] = join_into(&self.release_types, &mut scratch.release_types);
        out[11] = RefVal::Int(self.is_compilation.into());
        out[12] = RefVal::Int(self.user_rating.into());
        out[13] = RefVal::Int(self.play_count.into());
        out[14] = opt_ref(&self.created);
        out[15] = RefVal::Int(explicit_number(self.explicit_status));
        out[16] = opt_ref(&self.music_brainz_id);
        out[17] = opt_ref(&self.grouping);
        out[18] = join_into(&self.moods, &mut scratch.moods);
        19
    }
}

impl Item for Artist {
    const KIND: ItemKind = ItemKind::Artist;
    const COLUMNS: &'static [&'static str] = &["name", "cover_art", "artist_image_url", "album_count", "starred", "is_external"];
    const SORTED: &'static [&'static str] = &["name"];
    const SORTED_IDX: &'static [usize] = &[0];
    const FTS_MASK: u64 = 1 << 0;

    fn id(&self) -> &str {
        &self.id
    }

    fn write_text(&self, out: &mut String) {
        out.clear();
        out.push_str(&self.name);
    }

    fn columns<'a>(&'a self, _scratch: &'a mut ColScratch, out: &mut [RefVal<'a>; MAX_COLS]) -> usize {
        out[0] = RefVal::Text(&self.name);
        out[1] = cover_ref(&self.cover_art);
        out[2] = opt_ref(&self.artist_image_url);
        out[3] = self.album_count.map_or(RefVal::Null, |n| RefVal::Int(n.into()));
        out[4] = RefVal::Int(self.starred.into());
        out[5] = RefVal::Int(self.is_external.into());
        6
    }
}

/// Builds an `UPDATE` statement touching only the columns whose bits are set in `mask` (plus the
/// `<col>_key` of any changed sorted column) so SQLite rewrites only the affected indexes.
fn update_sql<T: Item>(mask: u64) -> String {
    let mut sql = String::from("UPDATE items SET ");
    let mut param = 2usize;
    for (k, col) in T::COLUMNS.iter().enumerate() {
        if (mask & (1u64 << k)) != 0 {
            if param > 2 {
                sql.push_str(", ");
            }
            sql.push_str(col);
            sql.push_str("=?");
            sql.push_str(&param.to_string());
            param += 1;
        }
    }
    for (&idx, &col) in T::SORTED_IDX.iter().zip(T::SORTED) {
        if (mask & (1u64 << idx)) != 0 {
            sql.push_str(", ");
            sql.push_str(col);
            sql.push_str("_key=?");
            sql.push_str(&param.to_string());
            param += 1;
        }
    }
    sql.push_str(" WHERE rowid=?1");
    sql
}

fn diff_row(r: &Row, cols: &[RefVal<'_>], first_col: usize) -> u64 {
    let mut changed = 0u64;
    for (k, &val) in cols.iter().enumerate() {
        if !r.get_ref(first_col + k).is_ok_and(|v| val.matches(v)) {
            changed |= 1u64 << k;
        }
    }
    changed
}

/// Stores every kept item of one kind in one batch, reusing prepared statements and scratch buffers.
pub(crate) fn upsert_all<'a, T: Item + 'a>(
    c: &Connection,
    items: impl IntoIterator<Item = &'a T>,
    hint: usize,
    rows: &mut Vec<i64>,
    scratch: &mut IndexScratch,
) -> rusqlite::Result<()> {
    let mut kept: Vec<&'a T> = Vec::with_capacity(hint);
    for item in items {
        let id = item.id();
        // Provider items are not library rows.
        if !id.is_empty() && !nori_model::is_provider_id(id) {
            kept.push(item);
        }
    }
    if kept.is_empty() {
        return Ok(());
    }

    let col_list = T::COLUMNS.join(", ");
    let written: Vec<String> = T::COLUMNS.iter().map(|c| c.to_string()).chain(T::SORTED.iter().map(|c| format!("{c}_key"))).collect();
    let marks = (0..written.len()).map(|k| format!("?{}", k + 3)).collect::<Vec<_>>().join(", ");
    let insert_sql = format!("INSERT INTO items(server, kind, id, {}) VALUES(sid(), ?1, ?2, {marks})", written.join(", "));

    let has_existing: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM items WHERE server=sid() AND kind=?1)", [T::KIND], |r| r.get(0))?;

    // For a bulk sync against an existing library, one sequential scan of `items` replaces tens of
    // thousands of random index + primary-key B-tree lookups.
    let scanned: Option<Vec<Option<(i64, u64)>>> = if has_existing && kept.len() >= 64 {
        let mut by_id: HashMap<&'a str, usize> = HashMap::with_capacity(kept.len());
        let mut unique = true;
        for (i, item) in kept.iter().enumerate() {
            if by_id.insert(item.id(), i).is_some() {
                unique = false;
                break;
            }
        }
        if unique {
            let mut found = vec![None; kept.len()];
            let scan_sql = format!("SELECT id, rowid, {col_list} FROM items NOT INDEXED WHERE server=sid() AND kind=?1");
            let mut st = c.prepare(&scan_sql)?;
            let mut cur = st.query([T::KIND])?;
            while let Some(r) = cur.next()? {
                if let Some(&idx) = r.get_ref(0)?.as_str().ok().and_then(|id| by_id.get(id)) {
                    let rowid: i64 = r.get(1)?;
                    let mut cols = [RefVal::Null; MAX_COLS];
                    let n = kept[idx].columns(&mut scratch.cols, &mut cols);
                    let changed = diff_row(r, &cols[..n], 2);
                    found[idx] = Some((rowid, changed));
                }
            }
            Some(found)
        } else {
            None
        }
    } else {
        None
    };

    let mut seen: HashSet<&'a str> = if has_existing { HashSet::new() } else { HashSet::with_capacity(kept.len()) };
    let mut find = if scanned.is_none() {
        let find_sql = format!("SELECT rowid, {col_list} FROM items WHERE server=sid() AND kind=?1 AND id=?2");
        Some(c.prepare(&find_sql)?)
    } else {
        None
    };
    let mut insert = c.prepare(&insert_sql)?;
    let mut fts_insert = c.prepare("INSERT INTO fts(rowid, text) VALUES(?1, ?2)")?;
    let mut fts_replace = c.prepare("INSERT OR REPLACE INTO fts(rowid, text) VALUES(?1, ?2)")?;
    let mut updates: Vec<(u64, rusqlite::Statement<'_>)> = Vec::new();

    for (idx, &item) in kept.iter().enumerate() {
        let id = item.id();
        if let Some(ref found) = scanned {
            if let Some((rowid, 0)) = found[idx] {
                rows.push(rowid);
                continue;
            }
        }
        let mut cols = [RefVal::Null; MAX_COLS];
        let n = item.columns(&mut scratch.cols, &mut cols);
        let cols = &cols[..n];

        let old = if let Some(ref found) = scanned {
            found[idx]
        } else if has_existing || !seen.insert(id) {
            find.as_mut()
                .expect("prepared when not scanned")
                .query_row(rusqlite::params![T::KIND, id], |r| Ok((r.get::<_, i64>(0)?, diff_row(r, cols, 1))))
                .optional()?
        } else {
            None
        };

        match old {
            Some((rowid, 0)) => {
                rows.push(rowid);
            }
            Some((rowid, changed)) => {
                let pos = match updates.iter().position(|(m, _)| *m == changed) {
                    Some(i) => i,
                    None => {
                        let stmt = c.prepare(&update_sql::<T>(changed))?;
                        updates.push((changed, stmt));
                        updates.len() - 1
                    }
                };
                let stmt = &mut updates[pos].1;
                stmt.raw_bind_parameter(1, rowid)?;
                let mut param = 2usize;
                for (k, &val) in cols.iter().enumerate() {
                    if (changed & (1u64 << k)) != 0 {
                        stmt.raw_bind_parameter(param, val)?;
                        param += 1;
                    }
                }
                for (slot, &sidx) in T::SORTED_IDX.iter().enumerate() {
                    if (changed & (1u64 << sidx)) != 0 {
                        match cols[sidx] {
                            RefVal::Text(t) => {
                                crate::natural_key_into(t, &mut scratch.keys[slot]);
                                stmt.raw_bind_parameter(param, scratch.keys[slot].as_slice())?;
                            }
                            _ => stmt.raw_bind_parameter(param, RefVal::Null)?,
                        }
                        param += 1;
                    }
                }
                stmt.raw_execute()?;
                if (changed & T::FTS_MASK) != 0 {
                    item.write_text(&mut scratch.fts);
                    fts_replace.execute(rusqlite::params![rowid, scratch.fts.as_str()])?;
                }
                rows.push(rowid);
            }
            None => {
                insert.raw_bind_parameter(1, T::KIND)?;
                insert.raw_bind_parameter(2, id)?;
                for (k, &val) in cols.iter().enumerate() {
                    insert.raw_bind_parameter(k + 3, val)?;
                }
                for (slot, &sidx) in T::SORTED_IDX.iter().enumerate() {
                    let param = n + 3 + slot;
                    match cols[sidx] {
                        RefVal::Text(t) => {
                            crate::natural_key_into(t, &mut scratch.keys[slot]);
                            insert.raw_bind_parameter(param, scratch.keys[slot].as_slice())?;
                        }
                        _ => insert.raw_bind_parameter(param, RefVal::Null)?,
                    }
                }
                insert.raw_execute()?;
                let rowid = c.last_insert_rowid();
                item.write_text(&mut scratch.fts);
                fts_insert.execute(rusqlite::params![rowid, scratch.fts.as_str()])?;
                rows.push(rowid);
            }
        }
    }
    Ok(())
}
