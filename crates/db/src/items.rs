//! The library index's rows: a column per field of the songs, albums and artists it keeps (each kind
//! fills its own and leaves the rest NULL, which costs a byte), read back into the records by column.
//! An album's dates are numbers (`ReleaseDate::number`).
//! Nested fields are packed: replay gain as six little-endian f32 (NaN for none), lists as text joined
//! by unit and record separators. A song's genres keep their order and any separators in a
//! MessagePack array, shared with the queue and mixed playlists.

use std::sync::OnceLock;

use nori_model::{Album, Artist, ArtistRef, ExplicitStatus, ItemKey, Keyed, ReleaseDate, ReplayGain, Song};
use rusqlite::types::{ToSqlOutput, Value, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, Statement, ToSql};

use crate::ItemKind;

/// The `items` table and the indexes the library's queries use.
/// Place mirror fields first so SQLite can stop decoding the record header
/// early. Existing databases retain their column order. Queries name fields.
pub(crate) const TABLE: &str = "
CREATE TABLE IF NOT EXISTS items(rowid INTEGER PRIMARY KEY, server TEXT NOT NULL, kind INTEGER NOT NULL, id TEXT NOT NULL,
  size INTEGER, suffix TEXT, path TEXT, music_brainz_id TEXT,
  title TEXT, album TEXT, artist TEXT, album_id TEXT, artist_id TEXT, cover_art TEXT, duration INTEGER, track INTEGER, disc_number INTEGER,
  year INTEGER, genre TEXT, content_type TEXT, bit_rate INTEGER, sampling_rate INTEGER, bit_depth INTEGER,
  user_rating INTEGER, starred INTEGER, is_external INTEGER, replay_gain BLOB, artists TEXT, created TEXT, play_count INTEGER, played TEXT,
  explicit_status INTEGER, channel_count INTEGER, bpm INTEGER, comment TEXT, grouping TEXT, moods TEXT, genres BLOB, name TEXT, song_count INTEGER,
  release_types TEXT, is_compilation INTEGER, artist_image_url TEXT, album_count INTEGER, release_date INTEGER, original_release_date INTEGER,
  title_key BLOB, album_key BLOB, artist_key BLOB, name_key BLOB,
  UNIQUE(server, kind, id));
CREATE INDEX IF NOT EXISTS albums_name ON items(server, name_key, artist_key) WHERE kind=1;
CREATE INDEX IF NOT EXISTS items_genre ON items(server, genre COLLATE NOCASE) WHERE kind=2 AND genre IS NOT NULL;
CREATE INDEX IF NOT EXISTS items_artist ON items(server, artist_id) WHERE kind=2 AND artist_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS items_album ON items(server, album_id) WHERE kind=2 AND album_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS items_size ON items(server, size) WHERE kind=2 AND size>0;
CREATE INDEX IF NOT EXISTS items_year ON items(server, year) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_duration ON items(server, duration) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_created ON items(server, created) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_listened ON items(server, id) WHERE kind=2 AND (played IS NOT NULL OR play_count>0);
CREATE INDEX IF NOT EXISTS items_plays ON items(server, play_count) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_starred ON items(server, starred) WHERE kind=2 AND starred=1;
CREATE INDEX IF NOT EXISTS items_rated ON items(server, user_rating) WHERE kind=2 AND user_rating>=4;
CREATE INDEX IF NOT EXISTS items_title_key ON items(server, title_key) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_artist_key ON items(server, artist_key) WHERE kind=2;
CREATE INDEX IF NOT EXISTS items_album_key ON items(server, album_key) WHERE kind=2;
";

macro_rules! song_columns {
    ($list:literal) => {
        concat!(
            "title TEXT, album TEXT, artist TEXT, album_id TEXT, artist_id TEXT, cover_art TEXT, duration INTEGER, track INTEGER, disc_number INTEGER,
  year INTEGER, genre TEXT, suffix TEXT, content_type TEXT, bit_rate INTEGER, size INTEGER, sampling_rate INTEGER, bit_depth INTEGER,
  user_rating INTEGER, starred INTEGER, is_external INTEGER, replay_gain BLOB, artists ", $list, ", created TEXT, play_count INTEGER, played TEXT,
  path TEXT, explicit_status INTEGER, channel_count INTEGER, music_brainz_id TEXT, bpm INTEGER, comment TEXT, grouping TEXT, moods ", $list, ", genres BLOB"
        )
    };
}

/// Downloaded songs: their columns as in `items`, when each was queued, whether it finished, how its
/// file is named in the platform's store (`named`: 0 by the song's id, 1 by its id and `server`; NULL in a
/// row from before 1.3, until its file is found), whether its file's actual quality has been probed
/// (`probed`: 1 once the file-level columns reflect the saved bytes), and the requested quality the file
/// was downloaded at (`dl_quality`: `"0:"` for original/untouched, `"<kbps>:<format>"` for transcoded,
/// NULL for legacy downloads saved before this column existed).
pub(crate) const DOWNLOADS: &str = concat!("
CREATE TABLE IF NOT EXISTS downloads(server TEXT NOT NULL, id TEXT NOT NULL, ts INTEGER NOT NULL, done INTEGER NOT NULL DEFAULT 0,
", song_columns!("TEXT"), ",
  named INTEGER, probed INTEGER NOT NULL DEFAULT 0, partial_folder TEXT, move_folder TEXT, dl_quality TEXT, PRIMARY KEY(server, id)) WITHOUT ROWID;
");

/// The songs whole in the platform's stream cache: their columns as in `items`, when each became whole, and
/// the cache key each copy is under. The cache evicts by itself, so a row alone does not mean it is there.
pub(crate) const STREAM_CACHED: &str = concat!("
CREATE TABLE IF NOT EXISTS stream_cached(server TEXT NOT NULL, id TEXT NOT NULL, key TEXT NOT NULL, ts INTEGER NOT NULL,
", song_columns!("TEXT"), ", PRIMARY KEY(server, id, key)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS stream_cached_key ON stream_cached(key);
");

/// A saved queue is a snapshot, including provider songs and repeated ids. Only the
/// row number belongs to the queue. The song keeps its own source and favorite date.
pub(crate) const QUEUE_SONGS: &str = concat!(
    "CREATE TABLE IF NOT EXISTS queue_songs(server TEXT NOT NULL, id INTEGER NOT NULL, song_id TEXT, source TEXT, starred_at INTEGER, ",
    song_columns!("BLOB"),
    ", unreadable BLOB, CHECK((song_id IS NULL) = (unreadable IS NOT NULL)), PRIMARY KEY(server, id)) WITHOUT ROWID, STRICT;"
);

/// An unreadable old song keeps its position and bytes, outside the visible list.
pub(crate) const MIXED_SONGS: &str = concat!(
    "CREATE TABLE IF NOT EXISTS mixed_playlist_songs(server TEXT NOT NULL, playlist TEXT NOT NULL, at INTEGER NOT NULL, song_id TEXT, source TEXT, starred_at INTEGER, ",
    song_columns!("BLOB"),
    ", unreadable BLOB, CHECK((song_id IS NULL) = (unreadable IS NOT NULL)), PRIMARY KEY(server, playlist, at)) WITHOUT ROWID, STRICT;"
);

/// The queue and mixed playlists keep every list in full. So does the index for genres.
fn pack_list<'a, T: serde::Serialize>(list: &[T], buf: &'a mut Vec<u8>) -> rusqlite::Result<RefVal<'a>> {
    if list.is_empty() {
        return Ok(RefVal::Null);
    }
    buf.clear();
    rmp_serde::encode::write_named(&mut *buf, list).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    Ok(RefVal::Blob(buf))
}

fn read_list<T: serde::de::DeserializeOwned>(r: &Row, at: usize) -> rusqlite::Result<Vec<T>> {
    let Some(bytes) = r.get_ref(at)?.as_blob_or_null()? else { return Ok(Vec::new()) };
    rmp_serde::from_slice(bytes).map_err(|e| rusqlite::Error::FromSqlConversionFailure(at, rusqlite::types::Type::Blob, Box::new(e)))
}

#[derive(Default)]
struct Snapshot {
    gain: [u8; 24],
    artists: Vec<u8>,
    moods: Vec<u8>,
    genres: Vec<u8>,
}

impl Snapshot {
    fn write(&mut self, st: &mut Statement, first: usize, song: &Song) -> rusqlite::Result<()> {
        st.raw_bind_parameter(first, &song.id)?;
        st.raw_bind_parameter(first + 1, &song.source)?;
        st.raw_bind_parameter(first + 2, song.starred_at)?;
        let mut cols = [RefVal::Null; MAX_COLS];
        song_scalars(song, &mut self.gain, &mut cols);
        cols[5] = opt_ref(&song.cover_art);
        cols[21] = pack_list(&song.artists, &mut self.artists)?;
        cols[32] = pack_list(&song.moods, &mut self.moods)?;
        cols[33] = pack_list(&song.genres, &mut self.genres)?;
        for (i, &val) in cols[..Song::COLUMNS.len()].iter().enumerate() {
            if !matches!(val, RefVal::Null | RefVal::Int(0)) {
                st.raw_bind_parameter(first + 3 + i, val)?;
            }
        }
        st.raw_execute().map(drop)
    }
}

pub(crate) struct QueueWriter<'a> {
    insert: rusqlite::CachedStatement<'a>,
    scratch: Snapshot,
}

impl<'a> QueueWriter<'a> {
    pub(crate) fn new(c: &'a Connection) -> rusqlite::Result<Self> {
        static SQL: OnceLock<String> = OnceLock::new();
        let sql = SQL.get_or_init(|| format!(
            "INSERT OR REPLACE INTO queue_songs(server, id, song_id, source, starred_at, {}) VALUES(?1, ?2, ?3, ?4, ?5{})",
            Song::COLUMNS.join(", "), ", ?".repeat(Song::COLUMNS.len())
        ));
        Ok(Self { insert: c.prepare_cached(sql)?, scratch: Snapshot::default() })
    }

    pub(crate) fn write(&mut self, server: &str, row: u32, song: &Song) -> rusqlite::Result<()> {
        let st = &mut self.insert;
        st.clear_bindings();
        st.raw_bind_parameter(1, server)?;
        st.raw_bind_parameter(2, row)?;
        self.scratch.write(st, 3, song)
    }
}

pub(crate) struct MixedWriter<'a> {
    insert: rusqlite::CachedStatement<'a>,
    scratch: Snapshot,
}

impl<'a> MixedWriter<'a> {
    pub(crate) fn new(c: &'a Connection) -> rusqlite::Result<Self> {
        static SQL: OnceLock<String> = OnceLock::new();
        let sql = SQL.get_or_init(|| format!(
            "INSERT INTO mixed_playlist_songs(server, playlist, at, song_id, source, starred_at, {}) VALUES(?1, ?2, ?3, ?4, ?5, ?6{})",
            Song::COLUMNS.join(", "), ", ?".repeat(Song::COLUMNS.len())
        ));
        Ok(Self { insert: c.prepare_cached(sql)?, scratch: Snapshot::default() })
    }

    pub(crate) fn write(&mut self, server: &str, playlist: &str, at: i64, song: &Song) -> rusqlite::Result<()> {
        let st = &mut self.insert;
        st.clear_bindings();
        st.raw_bind_parameter(1, server)?;
        st.raw_bind_parameter(2, playlist)?;
        st.raw_bind_parameter(3, at)?;
        self.scratch.write(st, 4, song)
    }
}

/// Append the songs in the caller's transaction, leaving gaps from past edits alone.
pub fn append_mixed(c: &Connection, playlist: &str, songs: &[Song]) -> rusqlite::Result<()> {
    let (server, end): (String, i64) = c.prepare_cached("SELECT sid(), coalesce(max(at) + 1, 0) FROM mixed_playlist_songs WHERE server=sid() AND playlist=?1")?
        .query_row([playlist], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut put = MixedWriter::new(c)?;
    for (at, song) in (end..).zip(songs) {
        put.write(&server, playlist, at, song)?;
    }
    Ok(())
}

fn snapshot(r: &Row) -> rusqlite::Result<Song> {
    let mut song = song_fields::<true>(r, 3)?;
    song.source = r.get(1)?;
    song.starred_at = r.get(2)?;
    Ok(song)
}

/// The same readable rows for display and edits. The position in the list
/// skips both holes from removals and any records this version can't read.
fn mixed_rows<T>(c: &Connection, playlist: &str, first: u32, count: usize, take: impl Fn(i64, Song) -> T) -> rusqlite::Result<Vec<T>> {
    static SQL: OnceLock<String> = OnceLock::new();
    let sql = SQL.get_or_init(|| format!(
        "SELECT at, source, starred_at, song_id, {} FROM mixed_playlist_songs WHERE server=sid() AND playlist=?1 AND song_id IS NOT NULL ORDER BY at",
        Song::COLUMNS.join(", ")
    ));
    let mut st = c.prepare_cached(sql)?;
    let mut rows = st.query([playlist])?;
    let mut bad = crate::Undecodable::new("mixed playlist songs");
    let mut out = Vec::new();
    let mut skip = first;
    while out.len() < count {
        let Some(row) = rows.next()? else { break };
        let Some(song) = bad.kept(snapshot(row))? else { continue };
        if skip > 0 {
            skip -= 1;
        } else {
            out.push(take(row.get(0)?, song));
        }
    }
    Ok(out)
}

pub fn mixed_songs(c: &Connection, playlist: &str) -> rusqlite::Result<Vec<Song>> {
    mixed_rows(c, playlist, 0, usize::MAX, |_, song| song)
}

pub fn mixed_positions(c: &Connection, playlist: &str, first: u32, last: u32) -> rusqlite::Result<Vec<i64>> {
    mixed_rows(c, playlist, first, ((last - first) as usize).saturating_add(1), |at, _| at)
}

/// The cover of a row that moves to a group, `?3` being [`ItemKey::SOURCE_MARK`]: a song of the profile's
/// own names it in its key.
pub(crate) const SOURCED_COVER: &str = "CASE WHEN source IS NULL THEN cover_art || ?3 || server ELSE cover_art END";

/// Replace the queue of `group` with that of its member `from`, under the same row numbers.
pub(crate) fn copy_queued(c: &Connection, from: &str, group: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM queue_songs WHERE server=?1", [group])?;
    let columns = Song::COLUMNS.join(", ");
    c.execute(
        &format!(
            "INSERT INTO queue_songs(server, id, song_id, source, starred_at, unreadable, {columns})
             SELECT ?2, id, song_id, coalesce(source, server), starred_at, unreadable, {} FROM queue_songs WHERE server=?1",
            columns.replace("cover_art", SOURCED_COVER)
        ),
        rusqlite::params![from, group, ItemKey::SOURCE_MARK.to_string()],
    ).map(drop)
}

/// Write only new or changed queue rows in the caller's transaction.
pub fn put_queued(c: &Connection, songs: &[(u32, &Song)]) -> rusqlite::Result<()> {
    if !songs.is_empty() {
        let server: String = c.prepare_cached("SELECT sid()")?.query_row([], |r| r.get(0))?;
        let mut put = QueueWriter::new(c)?;
        for &(row, song) in songs {
            put.write(&server, row, song)?;
        }
    }
    Ok(())
}

/// Visit readable queue songs by row number. Gaps stay in place until the core remaps the marks.
pub fn queued(c: &Connection, mut visit: impl FnMut(u32, Song)) -> rusqlite::Result<()> {
    static SQL: OnceLock<String> = OnceLock::new();
    let sql = SQL.get_or_init(|| format!("SELECT id, source, starred_at, song_id, {} FROM queue_songs WHERE server=sid() AND song_id IS NOT NULL ORDER BY id", Song::COLUMNS.join(", ")));
    let mut st = c.prepare_cached(sql)?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, snapshot(r)?)))?;
    let mut bad = crate::Undecodable::new("queued songs");
    for row in rows {
        if let Some((id, song)) = bad.kept(row)? {
            visit(id, song);
        }
    }
    Ok(())
}

pub const COPY_VIEW: &str = "index.copy_view";

/// Only these song fields affect OneItem::same and file_ending. Updating a play count,
/// rating or cover during a sync can keep the existing file matches.
pub const COPY_FIELDS: &[&str] = &["title", "artist", "album", "duration", "size", "suffix", "path", "music_brainz_id"];

#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct CopyMember {
    pub source: Option<String>,
    pub device: bool,
    pub revision: Option<crate::SongRevision>,
}

/// The smaller side of the partition is in copy_rows. A complete mirror needs no rows at all.
/// Rowids are valid only for this exact set of profiles and song revisions.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct CopyView {
    pub members: Vec<CopyMember>,
    pub matched: u32,
    pub extra: u32,
    /// For a verified one-to-one file join, the server song count. Resolve
    /// individual pairs through the size index instead of storing them again.
    #[serde(default)]
    pub by_file: Option<u32>,
}

impl CopyView {
    pub fn save(&self, c: &Connection) -> rusqlite::Result<()> {
        crate::kv_put(c, COPY_VIEW, &crate::pack_index(self)?)
    }

    pub fn device(&self, id: &str) -> bool {
        self.members.iter().any(|m| m.device && m.source.as_deref() == Some(id))
    }

    /// None when every file is a copy. Otherwise select the smaller of the matched
    /// and unmatched sets, applying the predicate only to local songs.
    pub fn local_rows(&self) -> Option<&'static str> {
        match (self.matched, self.extra) {
            (_, 0) => None,
            (m, n) if m <= n => Some("i.rowid NOT IN (SELECT item FROM copy_rows WHERE server=sid())"),
            _ => Some("i.rowid IN (SELECT item FROM copy_rows WHERE server=sid())"),
        }
    }

    pub fn saved(c: &Connection) -> rusqlite::Result<Option<Self>> {
        crate::kv_cached(c, COPY_VIEW)
    }

    /// Keep the view's row open so SQLite uses the same read snapshot for the
    /// revisions and any pair lookup. Older groups can have pairs but no view.
    pub fn with_current<T>(c: &Connection, members: &mut [CopyMember], read: impl FnOnce(Option<Self>) -> T) -> rusqlite::Result<T> {
        let mut st = c.prepare_cached("SELECT value FROM kv WHERE server=sid() AND key=?1")?;
        let mut rows = st.query([COPY_VIEW])?;
        let Some(row) = rows.next()? else { return Ok(read(None)) };
        let view: Self = crate::unpack(row, 0)?;
        copy_revisions(c, members)?;
        Ok(read((view.members == members).then_some(view)))
    }
}

pub fn copy_revisions(c: &rusqlite::Connection, members: &mut [CopyMember]) -> rusqlite::Result<()> {
    let mut st = c.prepare_cached("SELECT value FROM kv WHERE server=coalesce(?1,sid()) AND key=?2")?;
    for m in members {
        m.revision = st.query_row(rusqlite::params![m.source, crate::SONG_REVISION], |r| crate::unpack(r, 0)).optional()?;
    }
    Ok(())
}

/// The statement that adds a download to the rows of its song's source, its file named by its id and
/// that source: id ?1, queued at ?2, the source ?3 (NULL: the connection's own), then the song's columns
/// and the quality asked for.
pub fn add_download_sql() -> String {
    let marks = (0..=Song::COLUMNS.len()).map(|k| format!("?{}", k + 4)).collect::<Vec<_>>().join(", ");
    format!("INSERT INTO downloads(server, id, ts, named, {}, dl_quality) VALUES(coalesce(?3, sid()), ?1, ?2, 1, {marks})", Song::COLUMNS.join(", "))
}

/// [`add_download_sql`]'s parameters for `song` queued at `ts` to be saved at `quality`.
pub fn download_params(song: &Song, ts: i64, quality: Option<&str>) -> Vec<Value> {
    let mut p = vec![Value::Text(song.id.clone()), Value::Integer(ts), song.source.clone().map_or(Value::Null, Value::Text)];
    p.extend(song.values());
    p.push(quality.map_or(Value::Null, |q| Value::Text(q.into())));
    p
}

/// The statement that notes a song whole in the stream cache, replacing what was noted of that copy: id ?1,
/// its cache key ?2, when ?3, its source ?4 (NULL: the connection's own), then the song's columns.
pub fn add_cached_sql() -> String {
    let marks = (0..Song::COLUMNS.len()).map(|k| format!("?{}", k + 5)).collect::<Vec<_>>().join(", ");
    format!("INSERT OR REPLACE INTO stream_cached(server, id, key, ts, {}) VALUES(coalesce(?4, sid()), ?1, ?2, ?3, {marks})", Song::COLUMNS.join(", "))
}

/// [`add_cached_sql`]'s parameters for `song`, whole under `key` since `ts`.
pub fn cached_params(song: &Song, key: &str, ts: i64) -> Vec<Value> {
    let mut p = vec![Value::Text(song.id.clone()), Value::Text(key.into()), Value::Integer(ts), song.source.clone().map_or(Value::Null, Value::Text)];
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
    SONG / LOAD_SONG = "i.id, i.title, i.album, i.artist, i.album_id, i.artist_id, i.cover_art, i.duration, i.track, i.disc_number, i.year, i.genre, i.suffix, i.content_type, i.bit_rate, i.size, i.sampling_rate, i.bit_depth, i.user_rating, i.starred, i.is_external, i.replay_gain, i.artists, i.created, i.play_count, i.played, i.path, i.explicit_status, i.channel_count, i.music_brainz_id, i.bpm, i.comment, i.grouping, i.moods, i.genres, nullif(i.server, sid())";
    /// An album's columns, in [`album`]'s order, its source last as in [`SONG`].
    ALBUM / LOAD_ALBUM = "i.id, i.name, i.artist, i.artist_id, i.cover_art, i.song_count, i.duration, i.year, i.genre, i.starred, i.is_external, i.release_types, i.is_compilation, i.user_rating, i.play_count, i.created, i.explicit_status, i.music_brainz_id, i.grouping, i.moods, i.release_date, i.original_release_date, nullif(i.server, sid())";
    /// An artist's columns, in [`artist`]'s order, its source last as in [`SONG`].
    ARTIST / LOAD_ARTIST = "i.id, i.name, i.cover_art, i.artist_image_url, i.album_count, i.starred, i.is_external, nullif(i.server, sid())";
}

/// Where album row `i` goes in a list by year: `Album::year_day` in SQL.
pub const ALBUM_YEAR_DAY: &str = "CASE i.year WHEN i.original_release_date/10000 THEN i.original_release_date WHEN i.release_date/10000 THEN i.release_date ELSE i.year*10000 END";

/// When album row `i` first came out: `Album::released_day` in SQL.
pub const ALBUM_RELEASED_DAY: &str = "CASE WHEN i.original_release_date > 0 THEN CASE WHEN i.release_date > 0 AND i.original_release_date/10000 = i.release_date/10000 AND i.original_release_date%10000 = 0 THEN i.release_date WHEN i.release_date > 0 AND i.original_release_date/100 = i.release_date/100 AND i.original_release_date%100 = 0 THEN i.release_date ELSE i.original_release_date END WHEN i.release_date > 0 THEN i.release_date ELSE i.year*10000 END";

const UNIT: char = '\u{1f}';
const RECORD: char = '\u{1e}';

/// The song whose [`SONG`] columns start at `at`.
pub fn song(r: &Row, at: usize) -> rusqlite::Result<Song> {
    let cols = r.as_ref().column_count();
    if at.checked_add(36).is_none_or(|end| end > cols) {
        return Err(rusqlite::Error::InvalidColumnIndex(at.saturating_add(35).min(cols)));
    }
    Ok(in_source(song_fields::<false>(r, at)?, opt_str(r, at + 35)?))
}

fn song_fields<const SNAPSHOT: bool>(r: &Row, at: usize) -> rusqlite::Result<Song> {
    Ok(Song {
        id: r.get(at)?,
        title: text(r, at + 1)?,
        album: text(r, at + 2)?,
        artist: text(r, at + 3)?,
        album_id: opt_text(r, at + 4)?,
        artist_id: opt_text(r, at + 5)?,
        cover_art: opt_text(r, at + 6)?,
        duration: number(r, at + 7)?,
        track: number(r, at + 8)?,
        disc_number: number(r, at + 9)?,
        year: number(r, at + 10)?,
        genre: opt_text(r, at + 11)?,
        suffix: text(r, at + 12)?,
        content_type: text(r, at + 13)?,
        bit_rate: number(r, at + 14)?,
        size: int(r, at + 15)? as u64,
        sampling_rate: number(r, at + 16)?,
        bit_depth: number(r, at + 17)?,
        user_rating: number(r, at + 18)? as u8,
        starred: flag(r, at + 19)?,
        // The index keeps the flag alone: the favorites' own read dates them.
        starred_at: None,
        is_external: flag(r, at + 20)?,
        replay_gain: match r.get_ref(at + 21)? {
            ValueRef::Null => None,
            ValueRef::Blob(b) => Some(unpack_gain(b)),
            v => return Err(bad_type(r, at + 21, v)),
        },
        artists: if SNAPSHOT { read_list(r, at + 22)? } else { opt_str(r, at + 22)?.map_or_else(Vec::new, unpack_artists) },
        created: opt_text(r, at + 23)?,
        play_count: number(r, at + 24)?,
        played: opt_text(r, at + 25)?,
        path: opt_text(r, at + 26)?,
        explicit_status: explicit(number(r, at + 27)?),
        channel_count: number(r, at + 28)?,
        music_brainz_id: opt_text(r, at + 29)?,
        bpm: number(r, at + 30)?,
        comment: opt_text(r, at + 31)?,
        grouping: opt_text(r, at + 32)?,
        moods: if SNAPSHOT { read_list(r, at + 33)? } else { opt_str(r, at + 33)?.map_or_else(Vec::new, unpack_list) },
        // A damaged index list leaves the primary tag available. A snapshot must round-trip in full.
        genres: if SNAPSHOT { read_list(r, at + 34)? } else { read_list(r, at + 34).unwrap_or_default() },
        source: None,
        line: String::new(),
    }
    .dressed())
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
        starred_at: None,
        is_external: flag(r, g(10))?,
        release_types: r.get_ref(g(11))?.as_str_or_null()?.map_or_else(Vec::new, unpack_list),
        is_compilation: flag(r, g(12))?,
        user_rating: number(r, g(13))? as u8,
        play_count: number(r, g(14))?,
        created: r.get(g(15))?,
        explicit_status: explicit(number(r, g(16))?),
        music_brainz_id: r.get(g(17))?,
        grouping: r.get(g(18))?,
        moods: r.get_ref(g(19))?.as_str_or_null()?.map_or_else(Vec::new, unpack_list),
        release_date: ReleaseDate::from_number(int(r, g(20))?),
        original_release_date: ReleaseDate::from_number(int(r, g(21))?),
        source: None,
        subtitle: String::new(),
    }
    .dressed();
    Ok(in_source(album, r.get_ref(g(22))?.as_str_or_null()?))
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
        starred_at: None,
        is_external: flag(r, g(6))?,
        source: None,
        folder_song_count: None,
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

#[cold]
#[inline(never)]
fn bad_type(r: &Row, at: usize, val: ValueRef<'_>) -> rusqlite::Error {
    let name = r.as_ref().column_name(at).unwrap_or("").into();
    rusqlite::Error::InvalidColumnType(at, name, val.data_type())
}

#[inline]
fn text(r: &Row, at: usize) -> rusqlite::Result<String> {
    Ok(opt_str(r, at)?.unwrap_or_default().to_owned())
}

#[inline]
fn opt_text(r: &Row, at: usize) -> rusqlite::Result<Option<String>> {
    Ok(opt_str(r, at)?.map(str::to_owned))
}

#[inline]
fn opt_str<'a>(r: &'a Row<'_>, at: usize) -> rusqlite::Result<Option<&'a str>> {
    match r.get_ref(at)? {
        ValueRef::Null => Ok(None),
        ValueRef::Text([]) => Ok(Some("")),
        ValueRef::Text(b) => Ok(Some(std::str::from_utf8(b).map_err(|e| rusqlite::Error::Utf8Error(at, e))?)),
        v => Err(bad_type(r, at, v)),
    }
}

#[inline]
fn int(r: &Row, at: usize) -> rusqlite::Result<i64> {
    match r.get_ref(at)? {
        ValueRef::Null => Ok(0),
        ValueRef::Integer(n) => Ok(n),
        v => Err(bad_type(r, at, v)),
    }
}

#[inline]
fn number(r: &Row, at: usize) -> rusqlite::Result<u32> {
    Ok(int(r, at)? as u32)
}

#[inline]
fn flag(r: &Row, at: usize) -> rusqlite::Result<bool> {
    Ok(int(r, at)? != 0)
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

/// A song's list takes precedence over its single tag. A damaged list still has that tag.
pub fn genres<'a>(genre: Option<&'a str>, packed: Option<&'a [u8]>) -> impl Iterator<Item = &'a str> {
    let (one, many) = genre_list(genre, packed);
    one.into_iter().chain(many)
}

// A source may send a list even for a single genre. Borrow it without allocating a vector.
fn genre_list<'a>(genre: Option<&'a str>, packed: Option<&'a [u8]>) -> (Option<&'a str>, Vec<&'a str>) {
    let Some(bytes) = packed else { return (genre, Vec::new()) };
    if let Ok([one]) = rmp_serde::from_slice::<[&str; 1]>(bytes) {
        return (Some(one), Vec::new());
    }
    let many = rmp_serde::from_slice::<Vec<&str>>(bytes).unwrap_or_default();
    (genre.filter(|_| many.is_empty()), many)
}

/// The library uses SQLite NOCASE (ASCII). Smart playlists also support Unicode and
/// partial matches, with the search text already folded by their compiler.
pub(crate) fn genre_functions(c: &Connection, flags: rusqlite::functions::FunctionFlags) -> rusqlite::Result<()> {
    let register = |name, matches: fn(&str, &str) -> bool| {
        c.create_scalar_function(name, 3, flags, move |ctx| {
            let genre = ctx.get_raw(0).as_str().ok();
            let packed = ctx.get_raw(1).as_blob().ok();
            let wanted = ctx.get_raw(2).as_str()?;
            Ok(genres(genre, packed).any(|tag| matches(tag, wanted)))
        })
    };
    fn fold(tag: &str, wanted: &str) -> String {
        if wanted.is_ascii() { tag.to_ascii_lowercase() } else { tag.to_lowercase() }
    }
    c.create_scalar_function("other_genre", 2, flags, |ctx| {
        // The primary tag was already compared in SQL.
        let (_, many) = genre_list(None, ctx.get_raw(0).as_blob().ok());
        if many.is_empty() {
            return Ok(false);
        }
        let wanted = ctx.get_raw(1).as_str()?;
        Ok(many.iter().any(|tag| tag.eq_ignore_ascii_case(wanted)))
    })?;
    register("genre_is", |tag, v| if v.is_ascii() { tag.eq_ignore_ascii_case(v) } else { tag.to_lowercase() == v })?;
    register("genre_contains", |tag, v| fold(tag, v).contains(v))?;
    register("genre_starts", |tag, v| fold(tag, v).starts_with(v))?;
    register("genre_ends", |tag, v| fold(tag, v).ends_with(v))
}

/// Whether row `i` matches a genre, ignoring ASCII case. A single tag needs no function call.
pub fn has_genre(param: &str) -> String {
    has_genre_of("i", param)
}

/// [`has_genre`] for the row named `row` in the query.
pub fn has_genre_of(row: &str, param: &str) -> String {
    format!("({row}.genre = {param} COLLATE NOCASE OR ({row}.genres IS NOT NULL AND other_genre({row}.genres, {param})))")
}

/// The table `items i` for a query that reads every item `rows` selects. An index hands them over in the order
/// of their ids, which is random, so past what the page cache holds nearly each one is another read of a page:
/// 71,000 pages for 100,000 songs. Going through the table in its own order reads each page once (6,000), but
/// those of other profiles too ([`by_table`]).
pub fn read_through(c: &Connection, rows: &str) -> rusqlite::Result<&'static str> {
    // The rows between the first and the last are at least as many as there are, and found without counting other
    // profiles' (a disk read each 200 rows). Those counted are the ones the index would find.
    let sql = format!("SELECT count(*), coalesce((SELECT max(rowid) FROM items) - (SELECT min(rowid) FROM items) + 1, 0) FROM items i WHERE {rows}");
    let (own, all) = c.prepare_cached(&sql)?.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(if by_table(own, all) { "items i NOT INDEXED" } else { "items i" })
}

/// Whether reading `all` rows of the table in its order costs less than finding `own` of them by an index, with
/// nothing read from the disk yet. The page cache (4 MB) holds some 7,500 songs: up to that, the index reads
/// no page twice and the table must be nearly all theirs; a larger library makes up for twice as many others.
fn by_table(own: i64, all: i64) -> bool {
    let most = if own < 10_000 { own + own / 2 } else { own.saturating_mul(3) };
    own > 0 && all <= most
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

/// The ids of the artists a song's `artists` column credits (its lead and its guests), as the index packs them.
pub fn credited_ids(packed: &str) -> impl Iterator<Item = &str> {
    packed.split(RECORD).map(|a| a.rsplit_once(UNIT).map_or(a, |(id, _)| id)).filter(|id| !id.is_empty())
}

fn unpack_artists(t: &str) -> Vec<ArtistRef> {
    // From the end: a jam's artist id names its source after the same separator.
    let artist = |a: &str| {
        let (id, name) = a.rsplit_once(UNIT).unwrap_or((a, ""));
        ArtistRef { id: id.into(), name: name.into() }
    };
    let Some((first, rest)) = t.split_once(RECORD) else {
        return vec![artist(t)];
    };
    if !rest.contains(RECORD) {
        return vec![artist(first), artist(rest)];
    }
    t.split(RECORD).map(artist).collect()
}

fn unpack_list(t: &str) -> Vec<String> {
    t.split(RECORD).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn opt_ref(s: &Option<String>) -> RefVal<'_> {
    s.as_deref().map_or(RefVal::Null, RefVal::Text)
}

fn date_ref(date: Option<ReleaseDate>) -> RefVal<'static> {
    date.map_or(RefVal::Null, |d| RefVal::Int(d.number()))
}

/// Borrowed column value for zero-allocation comparison and statement binding.
#[derive(Clone, Copy)]
pub enum RefVal<'a> {
    Null,
    Int(i64),
    Text(&'a str),
    Blob(&'a [u8]),
}

impl<'a> RefVal<'a> {
    fn borrowed(self) -> ValueRef<'a> {
        match self {
            Self::Null => ValueRef::Null,
            Self::Int(n) => ValueRef::Integer(n),
            Self::Text(s) => ValueRef::Text(s.as_bytes()),
            Self::Blob(b) => ValueRef::Blob(b),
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
        Ok(ToSqlOutput::Borrowed(self.borrowed()))
    }
}

const MAX_COLS: usize = 36;

/// Reusable buffers for packing nested columns during a batch index.
#[derive(Default)]
pub struct ColScratch {
    gain: [u8; 24],
    artists: String,
    moods: String,
    genres: Vec<u8>,
    release_types: String,
}

/// Reusable buffers for sort keys and FTS text during a batch index.
#[derive(Default)]
pub(crate) struct IndexScratch {
    cols: ColScratch,
    keys: [Vec<u8>; 3],
    fts: String,
    pub(crate) matching_changed: bool,
    pub(crate) added: Option<(i64, i64)>,
    pub(crate) first_songs: bool,
    pub(crate) inserted_songs: usize,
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
    fn id(&self) -> &str;
    fn write_text(&self, out: &mut String);
    fn columns<'a>(&'a self, scratch: &'a mut ColScratch, out: &mut [RefVal<'a>; MAX_COLS]) -> usize;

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
        "channel_count", "music_brainz_id", "bpm", "comment", "grouping", "moods", "genres",
    ];
    const SORTED: &'static [&'static str] = &["title", "album", "artist"];
    const SORTED_IDX: &'static [usize] = &[0, 1, 2];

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
        song_scalars(self, &mut scratch.gain, out);
        out[5] = cover_ref(&self.cover_art);
        out[21] = pack_artists_into(&self.artists, &mut scratch.artists);
        out[32] = join_into(&self.moods, &mut scratch.moods);
        out[33] = pack_list(&self.genres, &mut scratch.genres).expect("strings serialize into memory");
        Self::COLUMNS.len()
    }
}

fn song_scalars<'a>(song: &'a Song, gain: &'a mut [u8; 24], out: &mut [RefVal<'a>; MAX_COLS]) {
    let gain = match &song.replay_gain {
        None => RefVal::Null,
        Some(g) => {
            pack_gain_into(g, gain);
            RefVal::Blob(gain)
        }
    };
    out[0] = RefVal::Text(&song.title);
    out[1] = RefVal::Text(&song.album);
    out[2] = RefVal::Text(&song.artist);
    out[3] = opt_ref(&song.album_id);
    out[4] = opt_ref(&song.artist_id);
    out[6] = RefVal::Int(song.duration.into());
    out[7] = RefVal::Int(song.track.into());
    out[8] = RefVal::Int(song.disc_number.into());
    out[9] = RefVal::Int(song.year.into());
    out[10] = opt_ref(&song.genre);
    out[11] = RefVal::Text(&song.suffix);
    out[12] = RefVal::Text(&song.content_type);
    out[13] = RefVal::Int(song.bit_rate.into());
    out[14] = RefVal::Int(song.size as i64);
    out[15] = RefVal::Int(song.sampling_rate.into());
    out[16] = RefVal::Int(song.bit_depth.into());
    out[17] = RefVal::Int(song.user_rating.into());
    out[18] = RefVal::Int(song.starred.into());
    out[19] = RefVal::Int(song.is_external.into());
    out[20] = gain;
    out[22] = opt_ref(&song.created);
    out[23] = RefVal::Int(song.play_count.into());
    out[24] = opt_ref(&song.played);
    out[25] = opt_ref(&song.path);
    out[26] = RefVal::Int(explicit_number(song.explicit_status));
    out[27] = RefVal::Int(song.channel_count.into());
    out[28] = opt_ref(&song.music_brainz_id);
    out[29] = RefVal::Int(song.bpm.into());
    out[30] = opt_ref(&song.comment);
    out[31] = opt_ref(&song.grouping);
}

impl Item for Album {
    const KIND: ItemKind = ItemKind::Album;
    const COLUMNS: &'static [&'static str] = &[
        "name", "artist", "artist_id", "cover_art", "song_count", "duration", "year", "genre", "starred", "is_external", "release_types", "is_compilation", "user_rating",
        "play_count", "created", "explicit_status", "music_brainz_id", "grouping", "moods", "release_date", "original_release_date",
    ];
    const SORTED: &'static [&'static str] = &["name", "artist"];
    const SORTED_IDX: &'static [usize] = &[0, 1];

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
        out[19] = date_ref(self.release_date);
        out[20] = date_ref(self.original_release_date);
        21
    }
}

impl Item for Artist {
    const KIND: ItemKind = ItemKind::Artist;
    const COLUMNS: &'static [&'static str] = &["name", "cover_art", "artist_image_url", "album_count", "starred", "is_external"];
    const SORTED: &'static [&'static str] = &["name"];
    const SORTED_IDX: &'static [usize] = &[0];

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

/// Whether the row read, from its column `first` on, holds `cols`.
fn holds(r: &Row, cols: &[RefVal<'_>], first: usize) -> bool {
    cols.iter().enumerate().all(|(k, &val)| r.get_ref(first + k).is_ok_and(|v| v == val.borrowed()))
}

/// How the index's row of an item compares with a record of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    Missing,
    Other,
    Same,
}

/// How this server's rows compare with `items`, as indexing them would find them.
pub fn compared<T: Item>(c: &Connection, items: &[T]) -> rusqlite::Result<Vec<Kept>> {
    let mut find = c.prepare_cached(&format!("SELECT {} FROM items WHERE server=sid() AND kind=?1 AND id=?2", T::COLUMNS.join(", ")))?;
    let mut scratch = ColScratch::default();
    items.iter().map(|item| {
        let mut cols = [RefVal::Null; MAX_COLS];
        let n = item.columns(&mut scratch, &mut cols);
        let same = find.query_row(rusqlite::params![T::KIND, item.id()], |r| Ok(holds(r, &cols[..n], 0))).optional()?;
        Ok(match same {
            None => Kept::Missing,
            Some(false) => Kept::Other,
            Some(true) => Kept::Same,
        })
    }).collect()
}

/// Whether a listed album is complete in the index, differs only in plays, or needs its songs read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlbumChange {
    Same,
    Plays,
    Refresh,
}

/// Check a page in one read transaction. Use the input position for duplicate IDs and leave
/// missing albums marked for refresh. The song count uses the items_album index.
pub fn album_changes(c: &Connection, albums: &[Album]) -> rusqlite::Result<Vec<AlbumChange>> {
    let mut changes = vec![AlbumChange::Refresh; albums.len()];
    if albums.is_empty() {
        return Ok(changes);
    }
    let ids = albums.iter().map(|a| a.id.as_str()).collect::<Vec<_>>();
    let sql = format!(
        "SELECT p.key, (SELECT count(*) FROM items WHERE server=sid() AND kind=2 AND album_id=i.id), {}
         FROM json_each(?1) p CROSS JOIN items i ON i.server=sid() AND i.kind=1 AND i.id=p.value",
        Album::COLUMNS.join(", ")
    );
    let mut st = c.prepare_cached(&sql)?;
    let mut rows = st.query([serde_json::to_string(&ids).expect("album ids are strings")])?;
    let mut scratch = ColScratch::default();
    let plays = Album::COLUMNS.iter().position(|&name| name == "play_count").unwrap();
    while let Some(row) = rows.next()? {
        let at = row.get::<_, u32>(0)? as usize;
        let album = &albums[at];
        // Browsing can update the album record before its new songs reach the index.
        if row.get::<_, u32>(1)? < album.song_count {
            continue;
        }
        let mut cols = [RefVal::Null; MAX_COLS];
        let n = album.columns(&mut scratch, &mut cols);
        if holds(row, &cols[..n], 2) {
            changes[at] = AlbumChange::Same;
        } else if let Ok(count) = row.get::<_, u32>(2 + plays) {
            cols[plays] = RefVal::Int(count.into());
            if holds(row, &cols[..n], 2) {
                changes[at] = AlbumChange::Plays;
            }
        }
    }
    Ok(changes)
}

/// After clearing the statement bindings, bind `cols` from parameter `first` on, then the natural keys of the sorted ones.
fn bind_row<T: Item>(stmt: &mut Statement<'_>, first: usize, cols: &[RefVal<'_>], keys: &mut [Vec<u8>; 3]) -> rusqlite::Result<()> {
    for (k, &val) in cols.iter().enumerate() {
        if !matches!(val, RefVal::Null) {
            stmt.raw_bind_parameter(first + k, val)?;
        }
    }
    for (slot, (&at, key)) in T::SORTED_IDX.iter().zip(keys).enumerate() {
        let param = first + cols.len() + slot;
        if let RefVal::Text(t) = cols[at] {
            crate::natural_key_into(t, key);
            stmt.raw_bind_parameter(param, key.as_slice())?;
        }
    }
    Ok(())
}

// Keep the SQL shape fixed so all full pages share SQLite's prepared
// statement. The tail and any mixed pages use the normal update path.
#[cfg(not(target_arch = "wasm32"))]
const BATCH_ROWS: usize = 100;
// The browser supplies its own SQLite build. Fit even a 999-variable limit.
#[cfg(target_arch = "wasm32")]
const BATCH_ROWS: usize = 25;

fn batch_sql<T: Item>(written: &[String]) -> &'static str {
    static ARTISTS: OnceLock<String> = OnceLock::new();
    static ALBUMS: OnceLock<String> = OnceLock::new();
    static SONGS: OnceLock<String> = OnceLock::new();
    let sql = match T::KIND {
        ItemKind::Artist => &ARTISTS,
        ItemKind::Album => &ALBUMS,
        ItemKind::Song => &SONGS,
    };
    sql.get_or_init(|| {
        // The server and kind are constant across the batch. Give each
        // row its ID explicitly so search and prune use the same rowids.
        let fields = ",?".repeat(1 + written.len());
        let values = (0..BATCH_ROWS).map(|i| format!("(?1,?2,?3+{i}{fields})")).collect::<Vec<_>>().join(",");
        format!("INSERT OR FAIL INTO items(server,kind,rowid,id,{}) VALUES {values}", written.join(","))
    })
}

/// The transaction holds the writer lock. Append whole new chunks until
/// a duplicate ID requires comparing and updating rows individually.
fn append_batches<T: Item>(
    c: &Connection, items: &[&T], written: &[String], rows: &mut Vec<i64>, scratch: &mut IndexScratch,
) -> rusqlite::Result<usize> {
    let mut insert = c.prepare_cached(batch_sql::<T>(written))?;
    let mut search = c.prepare_cached("INSERT INTO fts(rowid, text) VALUES(?1, ?2)")?;
    let server: String = c.prepare_cached("SELECT sid()")?.query_row([], |r| r.get(0))?;
    let mut last: i64 = c.prepare_cached("SELECT coalesce(max(rowid),0) FROM items")?.query_row([], |r| r.get(0))?;
    let mut added = 0;
    for chunk in items.as_chunks::<BATCH_ROWS>().0 {
        let Some(end) = last.checked_add(BATCH_ROWS as i64) else { break };
        let first = last + 1;
        insert.clear_bindings();
        insert.raw_bind_parameter(1, &server)?;
        insert.raw_bind_parameter(2, T::KIND)?;
        insert.raw_bind_parameter(3, first)?;
        for (i, item) in chunk.iter().enumerate() {
            let at = 4 + i * (1 + written.len());
            insert.raw_bind_parameter(at, item.id())?;
            let mut cols = [RefVal::Null; MAX_COLS];
            let n = item.columns(&mut scratch.cols, &mut cols);
            bind_row::<T>(&mut insert, at + 1, &cols[..n], &mut scratch.keys)?;
        }
        // FAIL retains the prefix preceding a duplicate and avoids journaling
        // a second copy of every changed index page inside the transaction.
        // On any other error the outer transaction rolls back the full page.
        let inserted = match insert.raw_execute() {
            Ok(BATCH_ROWS) => BATCH_ROWS,
            Ok(n) => return Err(rusqlite::Error::StatementChangedRows(n)),
            Err(rusqlite::Error::SqliteFailure(e, _)) if e.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE => {
                let count = c.query_row("SELECT count(*) FROM items WHERE rowid BETWEEN ?1 AND ?2", [first, end], |r| r.get::<_, u32>(0))? as usize;
                if count == 0 { break; }
                count
            }
            Err(e) => return Err(e),
        };
        for (rowid, item) in (first..=end).zip(&chunk[..inserted]) {
            item.write_text(&mut scratch.fts);
            search.execute(rusqlite::params![rowid, &scratch.fts])?;
            rows.push(rowid);
        }
        if T::KIND == ItemKind::Song {
            scratch.inserted_songs += inserted;
            scratch.added.get_or_insert((first, first)).1 = last + inserted as i64;
        }
        added += inserted;
        if inserted < BATCH_ROWS { break; }
        last = end;
    }
    Ok(added)
}

/// Append new pages in batches. For repeats and edits, look up individual
/// IDs so work stays proportional to the page even on large libraries.
pub(crate) fn upsert_all<'a, T: Item + 'a>(c: &Connection, items: impl IntoIterator<Item = &'a T>, rows: &mut Vec<i64>, scratch: &mut IndexScratch) -> rusqlite::Result<()> {
    // Provider items are not library rows.
    let kept: Vec<_> = items.into_iter().filter(|item| !item.id().is_empty() && !nori_model::is_provider_id(item.id())).collect();
    if kept.is_empty() {
        return Ok(());
    }

    let written: Vec<String> = T::COLUMNS.iter().map(|c| c.to_string()).chain(T::SORTED.iter().map(|c| format!("{c}_key"))).collect();
    let has_existing: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM items WHERE server=sid() AND kind=?1)", [T::KIND], |r| r.get(0))?;
    if T::KIND == ItemKind::Song {
        scratch.first_songs = !has_existing;
    }
    let mut kept = &kept[..];
    if kept.len() >= BATCH_ROWS {
        // A repeat sync usually starts with an existing ID.
        let append = !has_existing || c.prepare_cached("SELECT 1 FROM items WHERE server=sid() AND kind=?1 AND id=?2")?
            .query_row(rusqlite::params![T::KIND, kept[0].id()], |_| Ok(())).optional()?.is_none();
        if append {
            let added = append_batches(c, kept, &written, rows, scratch)?;
            kept = &kept[added..];
            if kept.is_empty() {
                return Ok(());
            }
        }
    }
    let marks = (0..written.len()).map(|k| format!("?{}", k + 3)).collect::<Vec<_>>().join(", ");
    let sets = written.iter().enumerate().map(|(k, c)| format!("{c}=?{}", k + 2)).collect::<Vec<_>>().join(", ");

    let mut find = c.prepare_cached(&format!("SELECT rowid, {} FROM items WHERE server=sid() AND kind=?1 AND id=?2", T::COLUMNS.join(", ")))?;
    let mut update = c.prepare_cached(&format!("UPDATE items SET {sets} WHERE rowid=?1"))?;
    let mut insert = c.prepare_cached(&format!("INSERT INTO items(server, kind, id, {}) VALUES(sid(), ?1, ?2, {marks})", written.join(", ")))?;
    let mut fts_insert = c.prepare_cached("INSERT INTO fts(rowid, text) VALUES(?1, ?2)")?;
    let mut fts_replace = c.prepare_cached("INSERT OR REPLACE INTO fts(rowid, text) VALUES(?1, ?2)")?;
    let mut fts_find = c.prepare_cached("SELECT text FROM fts WHERE rowid=?1")?;

    for &item in kept {
        let id = item.id();
        let mut cols = [RefVal::Null; MAX_COLS];
        let n = item.columns(&mut scratch.cols, &mut cols);
        let cols = &cols[..n];

        let old = find.query_row(rusqlite::params![T::KIND, id], |r| {
            let unchanged = holds(r, cols, 1);
            if !unchanged && T::KIND == ItemKind::Song && !scratch.matching_changed {
                scratch.matching_changed = T::COLUMNS.iter().enumerate().any(|(i, name)| {
                    COPY_FIELDS.contains(name) && !r.get_ref(i + 1).is_ok_and(|v| v == cols[i].borrowed())
                });
            }
            // The fields in write_text are exactly the naturally sorted fields.
            // New contentless FTS indexes keep tokens, so compare the original
            // values here before overwriting them in items.
            let same_text = unchanged || T::SORTED_IDX.iter().all(|&i| r.get_ref(i + 1).is_ok_and(|v| v == cols[i].borrowed()));
            Ok((r.get::<_, i64>(0)?, unchanged, same_text))
        }).optional()?;
        let rowid = match old {
            Some((rowid, true, _)) => rowid,
            // A changed row is written whole with its sort keys; its search text unless it holds it.
            Some((rowid, false, same_text)) => {
                update.clear_bindings();
                update.raw_bind_parameter(1, rowid)?;
                bind_row::<T>(&mut update, 2, cols, &mut scratch.keys)?;
                update.raw_execute()?;
                item.write_text(&mut scratch.fts);
                let held = fts_find.query_row([rowid], |r| Ok(match r.get_ref(0)? {
                    ValueRef::Null => same_text,
                    ValueRef::Text(text) => text == scratch.fts.as_bytes(),
                    _ => false,
                })).optional()?;
                if held != Some(true) {
                    fts_replace.execute(rusqlite::params![rowid, scratch.fts.as_str()])?;
                }
                rowid
            }
            None => {
                insert.clear_bindings();
                insert.raw_bind_parameter(1, T::KIND)?;
                insert.raw_bind_parameter(2, id)?;
                bind_row::<T>(&mut insert, 3, cols, &mut scratch.keys)?;
                insert.raw_execute()?;
                let rowid = c.last_insert_rowid();
                if T::KIND == ItemKind::Song {
                    scratch.inserted_songs += 1;
                    scratch.added.get_or_insert((rowid, rowid)).1 = rowid;
                }
                item.write_text(&mut scratch.fts);
                fts_insert.execute(rusqlite::params![rowid, scratch.fts.as_str()])?;
                rowid
            }
        };
        rows.push(rowid);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::by_table;

    #[test]
    fn album_changes_keep_missing_and_repeated_positions() {
        use super::{album_changes, Album, AlbumChange::*, Song};

        let mut c = crate::open("", "s").unwrap();
        let album = Album { id: "音".into(), name: "One".into(), song_count: 1, ..Default::default() };
        let song = Song { id: "track".into(), album_id: Some(album.id.clone()), ..Default::default() };
        let short = Album { id: "short".into(), ..album.clone() };
        crate::index(&mut c, &[], &[album.clone(), short.clone()], &[song]).unwrap();
        let page = [
            Album { play_count: 1, ..album.clone() },
            Album { id: "missing".into(), ..album.clone() },
            album.clone(),
            short,
            Album { name: "Two".into(), ..album },
        ];
        assert_eq!(album_changes(&c, &page).unwrap(), [Plays, Refresh, Same, Refresh, Refresh]);
        assert!(album_changes(&c, &[]).unwrap().is_empty());
    }

    #[test]
    fn a_table_is_read_through_only_where_that_reads_less() {
        assert!(by_table(5_000, 5_700), "alone, with its albums and artists");
        assert!(!by_table(5_000, 14_000), "its pages fit the cache, twice as many others would not");
        assert!(by_table(100_000, 114_000) && by_table(10_000, 30_000), "too large for the cache");
        assert!(!by_table(10_000, 40_000) && !by_table(0, 0));
    }
}
