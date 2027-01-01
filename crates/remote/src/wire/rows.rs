//! Catalog lists on the binary room protocol. The envelope stays MessagePack. The rows use
//! a presence mask and typed values, so the receiver does not visit every tag as a map key.
//! JSON and independently stored records keep the model's normal representation.

use super::{Entry, Song};
use alloc::{string::String, vec::Vec};
use core::fmt;
use nori_model::{Album, Artist, ArtistRef, ExplicitStatus, Genre, Playlist, ReleaseDate, ReplayGain};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

const VERSION: u8 = 1;
// An empty record needs only one to five wire bytes but owns a full record in memory.
// Bound that expansion independently of the transport's byte limit. Paged
// replies retry with fewer rows. Never silently truncate a playlist.
const MAX_ROWS: usize = 65_536;

pub(super) fn serialize<S: Serializer, T: Row + Serialize>(rows: &[T], serializer: S) -> Result<S::Ok, S::Error> {
    if rows.is_empty() || serializer.is_human_readable() {
        return rows.serialize(serializer);
    }
    if rows.len() > MAX_ROWS {
        return Err(serde::ser::Error::custom("too many rows in one binary page"));
    }
    serializer.serialize_bytes(&encode(rows))
}

pub(super) fn deserialize<'de, D: Deserializer<'de>, T: Row + Deserialize<'de>>(reader: D) -> Result<Vec<T>, D::Error> {
    // A tagged enum may buffer a binary field in a Serde content reader.
    // Select the representation by shape, even when that reader reports text mode.
    struct Rows<T>(core::marker::PhantomData<T>);
    impl<'de, T: Row + Deserialize<'de>> de::Visitor<'de> for Rows<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a Nori catalog list")
        }
        fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<Self::Value, E> {
            decode(bytes).ok_or_else(|| E::custom("invalid binary catalog list"))
        }
        fn visit_seq<S: de::SeqAccess<'de>>(self, seq: S) -> Result<Self::Value, S::Error> {
            Vec::deserialize(de::value::SeqAccessDeserializer::new(seq))
        }
    }
    reader.deserialize_any(Rows(core::marker::PhantomData))
}

pub(super) trait Row: Default {
    const MASK_BYTES: usize;
    const ESTIMATE: usize;
    fn put_row(&self, empty: &Self, out: &mut Vec<u8>);
    fn get_row(input: &mut &[u8]) -> Option<Self>;
}

fn encode<T: Row>(rows: &[T]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + rows.len().min(4096) * T::ESTIMATE);
    out.push(VERSION);
    (rows.len() as u64).put(&mut out);
    let empty = T::default();
    for row in rows {
        row.put_row(&empty, &mut out);
    }
    out
}

fn decode<T: Row>(mut input: &[u8]) -> Option<Vec<T>> {
    if u8::get(&mut input)? != VERSION {
        return None;
    }
    let n = length(&mut input)?;
    if n > MAX_ROWS || n > input.len() / T::MASK_BYTES {
        return None;
    }
    let mut rows = Vec::with_capacity(n.min(1024));
    for _ in 0..n {
        rows.push(T::get_row(&mut input)?);
    }
    input.is_empty().then_some(rows)
}

// Exhaustive destructuring catches new model fields. Rebuild derived text on read.
macro_rules! layout {
    ($ty:ident, $estimate:literal, $($derived:ident => $dress:ident,)? { $($field:ident = $bit:literal),+ $(,)? }) => {
        impl Row for $ty {
            const MASK_BYTES: usize = (0u64 $(| (1 << $bit))*).ilog2() as usize / 8 + 1;
            const ESTIMATE: usize = $estimate;

            fn put_row(&self, empty: &Self, out: &mut Vec<u8>) {
                let Self { $($field,)* $($derived: _,)? } = self;
                let mask = 0u64 $(| (u64::from(*$field != empty.$field) << $bit))*;
                out.extend_from_slice(&mask.to_le_bytes()[..Self::MASK_BYTES]);
                $(
                    if mask & (1 << $bit) != 0 {
                        $field.put_field(out);
                    }
                )*
            }

            fn get_row(input: &mut &[u8]) -> Option<Self> {
                const KNOWN: u64 = 0 $(| (1 << $bit))*;
                let mut flags = [0; 8];
                flags[..Self::MASK_BYTES].copy_from_slice(take(input, Self::MASK_BYTES)?);
                let mask = u64::from_le_bytes(flags);
                if mask & !KNOWN != 0 {
                    return None;
                }
                let mut row = Self::default();
                $(
                    if mask & (1 << $bit) != 0 {
                        row.$field = Field::get_field(input)?;
                    }
                )*
                Some(row$(.$dress())?)
            }
        }
    }
}

layout!(Song, 144, line => dressed, {
    id = 0,
    title = 1,
    album = 2,
    artist = 3,
    album_id = 4,
    artist_id = 5,
    cover_art = 6,
    duration = 7,
    track = 8,
    disc_number = 9,
    year = 10,
    genre = 11,
    genres = 12,
    suffix = 13,
    content_type = 14,
    bit_rate = 15,
    size = 16,
    sampling_rate = 17,
    bit_depth = 18,
    user_rating = 19,
    starred = 20,
    starred_at = 21,
    is_external = 22,
    replay_gain = 23,
    artists = 24,
    created = 25,
    play_count = 26,
    played = 27,
    path = 28,
    explicit_status = 29,
    channel_count = 30,
    music_brainz_id = 31,
    bpm = 32,
    comment = 33,
    grouping = 34,
    moods = 35,
    source = 36,
});

layout!(Album, 112, subtitle => dressed, {
    id = 0, name = 1, artist = 2, artist_id = 3, cover_art = 4, song_count = 5,
    duration = 6, year = 7, genre = 8, starred = 9, starred_at = 10, is_external = 11,
    release_types = 12, is_compilation = 13, user_rating = 14, play_count = 15,
    created = 16, explicit_status = 17, music_brainz_id = 18, grouping = 19,
    moods = 20, release_date = 21, original_release_date = 22, source = 23,
});

layout!(Artist, 80, {
    id = 0, name = 1, cover_art = 2, artist_image_url = 3, album_count = 4,
    starred = 5, starred_at = 6, is_external = 7, source = 8, folder_song_count = 9,
});

layout!(Playlist, 80, {
    id = 0, name = 1, comment = 2, owner = 3, public = 4, read_only = 5,
    changed_ms = 6, song_count = 7, duration = 8, cover_art = 9, source = 10,
    mixed = 11, starred = 12, starred_at = 13,
});

layout!(Entry, 96, {
    sequence = 0, index = 1, turn = 2, id = 3, title = 4, artist = 5, album = 6,
    album_id = 7, artist_id = 8, artists = 9, cover_art = 10, duration = 11,
    starred = 12, external = 13, by = 14, source = 15,
});

layout!(Genre, 20, { name = 0, song_count = 1, album_count = 2 });

fn take<'a>(input: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (val, rest) = input.split_at_checked(n)?;
    *input = rest;
    Some(val)
}
fn length(input: &mut &[u8]) -> Option<usize> {
    let n = usize::try_from(u64::get(input)?).ok()?;
    (n <= input.len()).then_some(n)
}

// Top-level flags carry booleans and Option discriminants. A present empty
// string is distinct from an absent string.
trait Value: Sized {
    fn put(&self, out: &mut Vec<u8>);
    fn get(input: &mut &[u8]) -> Option<Self>;
}
trait Field: Sized {
    fn put_field(&self, out: &mut Vec<u8>);
    fn get_field(input: &mut &[u8]) -> Option<Self>;
}
impl<T: Value> Field for T {
    fn put_field(&self, out: &mut Vec<u8>) { self.put(out) }
    fn get_field(input: &mut &[u8]) -> Option<Self> { Self::get(input) }
}
impl Field for bool {
    fn put_field(&self, _: &mut Vec<u8>) {}
    fn get_field(_: &mut &[u8]) -> Option<Self> {
        Some(true)
    }
}
// A present optional flag still needs a value byte, unlike a plain flag.
impl Value for Option<bool> {
    fn put(&self, out: &mut Vec<u8>) {
        if let Some(flag) = self {
            out.push(u8::from(*flag));
        }
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        match u8::get(input)? {
            0 => Some(Some(false)),
            1 => Some(Some(true)),
            _ => None,
        }
    }
}
impl Value for ReleaseDate {
    fn put(&self, out: &mut Vec<u8>) {
        self.year.put(out);
        out.push(u8::from(self.month.is_some()) | (u8::from(self.day.is_some()) << 1));
        self.month.put(out);
        self.day.put(out);
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        let year = u32::get(input)?;
        let mask = u8::get(input)?;
        if mask > 3 {
            return None;
        }
        let month = if mask & 1 != 0 { Some(u8::get(input)?) } else { None };
        let day = if mask & 2 != 0 { Some(u8::get(input)?) } else { None };
        Some(Self { year, month, day })
    }
}
impl<T: Value> Value for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        if let Some(value) = self {
            value.put(out);
        }
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        Some(Some(T::get(input)?))
    }
}
impl Value for u8 {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(*self);
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        let (&x, rest) = input.split_first()?;
        *input = rest;
        Some(x)
    }
}
impl Value for u64 {
    fn put(&self, out: &mut Vec<u8>) {
        let mut v = *self;
        while v >= 128 {
            out.push(v as u8 | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        let mut v = 0;
        for shift in (0..64).step_by(7) {
            let b = u8::get(input)?;
            if shift == 63 && b > 1 {
                return None;
            }
            v |= u64::from(b & 127) << shift;
            if b < 128 {
                return Some(v);
            }
        }
        None
    }
}
impl Value for u32 {
    fn put(&self, out: &mut Vec<u8>) {
        u64::from(*self).put(out);
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        Self::try_from(u64::get(input)?).ok()
    }
}
impl Value for i64 {
    fn put(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        Some(Self::from_le_bytes(take(input, 8)?.try_into().ok()?))
    }
}
impl Value for String {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u64).put(out);
        out.extend_from_slice(self.as_bytes());
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        let n = length(input)?;
        Some(core::str::from_utf8(take(input, n)?).ok()?.into())
    }
}
impl<T: Value> Value for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u64).put(out);
        for v in self {
            v.put(out);
        }
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        let n = length(input)?;
        let mut out = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            out.push(T::get(input)?);
        }
        Some(out)
    }
}
impl Value for ArtistRef {
    fn put(&self, out: &mut Vec<u8>) {
        self.id.put(out);
        self.name.put(out);
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        Some(Self { id: Value::get(input)?, name: Value::get(input)? })
    }
}
impl Value for ExplicitStatus {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Unmarked => 0,
            Self::Clean => 1,
            Self::Explicit => 2,
        });
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        match u8::get(input)? {
            1 => Some(Self::Clean),
            2 => Some(Self::Explicit),
            _ => None,
        }
    }
}
impl Value for ReplayGain {
    fn put(&self, out: &mut Vec<u8>) {
        let fields = [self.track_gain, self.album_gain, self.track_peak, self.album_peak, self.base_gain, self.fallback_gain];
        let mask = fields.iter().enumerate().fold(0u8, |mask, (i, v)| mask | (u8::from(v.is_some()) << i));
        out.push(mask);
        for v in fields.into_iter().flatten() {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    fn get(input: &mut &[u8]) -> Option<Self> {
        let mask = u8::get(input)?;
        if mask >= 64 {
            return None;
        }
        let mut fields = [None; 6];
        for (i, v) in fields.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                *v = Some(f32::from_le_bytes(take(input, 4)?.try_into().ok()?));
            }
        }
        let [track_gain, album_gain, track_peak, album_peak, base_gain, fallback_gain] = fields;
        Some(Self { track_gain, album_gain, track_peak, album_peak, base_gain, fallback_gain })
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::wire::{packed, GroupSaid, HostPage, JamSaid};

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    enum PreviousPage {
        Songs { songs: Vec<Song> },
        Found { songs: Vec<Song>, albums: Vec<Album>, artists: Vec<Artist>, playlists: Vec<Playlist> },
        Genres { genres: Vec<Genre> },
    }

    #[test]
    fn typed_rows_survive_nested_tagged_replies_and_keep_json_unchanged() {
        let full = Song {
            id: "ext-12".into(),
            title: "音".into(),
            album: "Album".into(),
            artist: "Artist".into(),
            album_id: Some("a".into()),
            artist_id: Some("b".into()),
            cover_art: Some("c".into()),
            duration: 183,
            track: 3,
            disc_number: 2,
            year: 2001,
            genre: Some("Jazz".into()),
            genres: vec!["Jazz".into(), "Soul".into()],
            suffix: "flac".into(),
            content_type: "audio/flac".into(),
            bit_rate: 900,
            size: u64::MAX,
            sampling_rate: 44100,
            bit_depth: 24,
            user_rating: 5,
            starred: true,
            starred_at: Some(0),
            is_external: true,
            replay_gain: Some(ReplayGain {
                track_gain: Some(-3.5),
                album_gain: Some(-1.0),
                track_peak: Some(0.9),
                album_peak: Some(0.8),
                base_gain: Some(1.0),
                fallback_gain: Some(2.5),
            }),
            artists: vec![ArtistRef { id: "b".into(), name: "Artist".into() }],
            created: Some("2025".into()),
            play_count: 7,
            played: Some("2026".into()),
            path: Some("a/b".into()),
            explicit_status: ExplicitStatus::Clean,
            channel_count: 2,
            music_brainz_id: Some("m".into()),
            bpm: 105,
            comment: Some(String::new()),
            grouping: Some("Part".into()),
            moods: vec!["Calm".into()],
            source: Some("radio".into()),
            line: String::new(),
        }
        .dressed();

        let songs = vec![Song::only_id("s".into()), full, Song::default().dressed()];
        let body = encode(&songs);
        assert_eq!(decode::<Song>(&body).unwrap(), songs);
        for i in 0..body.len() {
            assert!(decode::<Song>(&body[..i]).is_none());
        }
        let old = PreviousPage::Songs { songs: songs.clone() };
        let page = HostPage::Songs { songs };
        let json = serde_json::to_vec(&page).unwrap();
        assert_eq!(json, serde_json::to_vec(&old).unwrap());
        assert_eq!(serde_json::from_slice::<HostPage>(&json).unwrap(), page);
        let previous = nori_pack::to_vec_named(&old).unwrap();
        assert_eq!(packed::read_page(&previous).unwrap(), page);
        let new = packed::write_page(&page).unwrap();
        assert!(new.len() < previous.len());
        assert_eq!(packed::read_page(&new).unwrap(), page);
        let jam = JamSaid::Page { to: "peer".into(), id: 9, page: Some(Box::new(page.clone())) };
        let packet = packed::write_message(&jam, &[]).unwrap();
        assert_eq!(packed::jam_message(&packet).unwrap().0, jam);
        let group = GroupSaid::CatalogPage { id: 12, page: Some(Box::new(page)) };
        let bytes = nori_pack::to_vec_named(&group).unwrap();
        assert_eq!(nori_pack::from_slice::<GroupSaid>(&bytes).unwrap(), group);
    }

    #[test]
    fn validate_headers_flags_and_values_before_use() {
        let mut oversized = vec![VERSION];
        ((MAX_ROWS + 1) as u64).put(&mut oversized);
        oversized.resize(oversized.len() + (MAX_ROWS + 1) * Song::MASK_BYTES, 0);
        assert!(decode::<Song>(&oversized).is_none());
        let mut bytes = encode(&[Song::only_id("x".into())]);
        assert_eq!(bytes, [1, 1, 1, 0, 0, 0, 0, 1, b'x']);
        bytes.push(0);
        assert!(decode::<Song>(&bytes).is_none());
        for broken in [
            &[2, 0][..],
            &[1, 1, 0, 0, 0, 0, 128],
            &[1, 1, 1, 0, 0, 0, 0, 1, 255],
            &[1, 1, 128, 0, 0, 0, 0, 255, 255, 255, 255, 16],
            &[1, 255, 255, 255, 255, 255, 255, 255, 255, 255, 2],
            &[1, 1, 0, 0, 0, 32, 0, 3],
            &[1, 1, 0, 0, 128, 0, 0, 64],
        ] {
            assert!(decode::<Song>(broken).is_none());
        }
    }

    #[test]
    fn catalog_rows_preserve_unknown_counts_false_flags_and_partial_dates() {
        let albums = vec![Album {
            artist: "音".into(), year: 2001, release_types: vec!["Live".into()],
            release_date: Some(ReleaseDate { year: 2001, month: Some(0), day: None }),
            original_release_date: Some(ReleaseDate { year: 2000, month: None, day: Some(1) }),
            source: Some(String::new()), ..Default::default()
        }.dressed()];
        let artists = vec![Artist::default(), Artist {
            album_count: Some(0), folder_song_count: Some(u32::MAX), ..Default::default()
        }];
        let playlists = vec![Playlist::default(), Playlist {
            read_only: Some(false), starred: Some(true), song_count: Some(0), ..Default::default()
        }, Playlist {
            read_only: Some(true), starred: Some(false), public: true, changed_ms: Some(0), ..Default::default()
        }];
        let old = PreviousPage::Found {
            songs: vec![], albums: albums.clone(), artists: artists.clone(), playlists: playlists.clone(),
        };
        let page = HostPage::Found { songs: vec![], albums, artists, playlists };
        let genres = vec![Genre { name: "Jazz".into(), song_count: 128, album_count: 9 }];
        for (old, page) in [
            (old, page),
            (PreviousPage::Genres { genres: genres.clone() }, HostPage::Genres { genres, next: None }),
        ] {
            assert_eq!(serde_json::to_vec(&old).unwrap(), serde_json::to_vec(&page).unwrap());
            let previous = nori_pack::to_vec_named(&old).unwrap();
            assert_eq!(packed::read_page(&previous).unwrap(), page);
            let bytes = packed::write_page(&page).unwrap();
            assert!(bytes.len() < previous.len());
            assert_eq!(packed::read_page(&bytes).unwrap(), page);
            let group = GroupSaid::CatalogPage { id: 1, page: Some(Box::new(page)) };
            let bytes = nori_pack::to_vec_named(&group).unwrap();
            assert_eq!(nori_pack::from_slice::<GroupSaid>(&bytes).unwrap(), group);
        }
    }

    #[test]
    fn queue_occurrences_survive_a_state_and_a_queue_edit() {
        use super::super::{Body, DeviceState, Edited, Member};
        let first = Entry {
            sequence: Some(u64::MAX), index: 3, turn: 8, id: "same".into(), title: "Lato".into(),
            artist: "A & B".into(), album: "Album".into(), album_id: Some("al".into()), artist_id: Some("ar".into()),
            artists: vec![ArtistRef { id: "ar".into(), name: "A".into() }],
            cover_art: Some("art".into()), duration: 230, starred: true, external: true,
            by: Some("guest".into()), source: Some("desk".into()),
        };
        let entries = vec![first.clone(), Entry { sequence: Some(0), index: 4, turn: 9, ..first }];
        let state = DeviceState { entries: entries.clone(), ..Default::default() };
        let member = Box::new(Member { id: "desk".into(), state: Some(state), ..Default::default() });
        let page = Body::Page {
            id: 2, rev: 9, from: 6, entries: entries.clone(), digest: Some(u64::MAX),
            edit: Some(Edited { gone: vec![3], came: entries }), waits: false,
        };
        for said in [
            GroupSaid::Here { member, ask: false, instance: None, catalogs: vec![] },
            GroupSaid::Event { from: "desk".into(), to: "other".into(), body: page, at: None },
        ] {
            let packed = said.message().unwrap();
            assert!(packed.is_playback());
            assert_eq!(packed.read().as_ref(), Some(&said));
            assert_eq!(serde_json::from_slice::<GroupSaid>(&serde_json::to_vec(&said).unwrap()).unwrap(), said);
        }
    }

    #[test]
    fn reject_unknown_catalog_bits_invalid_flags_and_trailing_data() {
        assert!(decode::<Artist>(&[1, 1, 0, 4]).is_none());
        assert!(decode::<Genre>(&[1, 1, 8]).is_none());
        assert!(decode::<Genre>(&[1, 1, 0, 0]).is_none());
        assert!(decode::<Playlist>(&[1, 1, 32, 0, 2]).is_none());
        assert!(decode::<Album>(&[1, 1, 0, 0, 32, 0, 4]).is_none());
    }
}
