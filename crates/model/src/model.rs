//! Library records shared by server responses, client bindings and local storage.

use alloc::{format, string::{String, ToString}, vec::Vec};
use serde::{Deserialize, Deserializer, Serialize};

/// A listen handed to another device; elapsed time excludes pauses and transfer time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct Listen {
    pub song_id: String,
    pub started_ms: i64,
    pub heard_ms: i64,
}

// Player types, redeclared below for uniffi.
pub use nori_audio::types::{AutoMixSettings, BarProfile, Beat, Edge, EqBand, EqKind, FadeCurve, FileQuality, MixStyle, NamedPreset, PresetKind, TrackAnalysis, TransitionKind, VocalSpan};

/// `starred` is a timestamp on the wire and a bool once stored.
fn flag<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum F {
        B(bool),
        S(String),
    }
    Ok(match Option::<F>::deserialize(d)? {
        Some(F::B(b)) => b,
        Some(F::S(s)) => !s.is_empty(),
        None => false,
    })
}

/// When an item was starred, as nori stores it. Subtidal sends its own `starredAt`, a date as text: that
/// is left out, as `starred` says the same date and the reader of the server's answer takes it from there.
fn starred_ms<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum At {
        Ms(i64),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Option::<At>::deserialize(d)? {
        Some(At::Ms(ms)) => Some(ms),
        Some(At::Other(_)) | None => None,
    })
}

/// A list of names: OpenSubsonic's `[{ "name": .. }]` (a song's `genres`) or plain strings, as nori keeps it.
fn names<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum N {
        S(String),
        Named { name: String },
    }
    Ok(Option::<Vec<N>>::deserialize(d)?.unwrap_or_default().into_iter().map(|n| match n {
        N::S(s) | N::Named { name: s } => s,
    }).filter(|s| !s.trim().is_empty()).collect())
}

/// Some servers send numeric ids; ids are strings everywhere in the app.
fn opt_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum I {
        S(String),
        N(i64),
    }
    Ok(Option::<I>::deserialize(d)?.map(|i| match i {
        I::S(s) => s,
        I::N(n) => n.to_string(),
    }))
}

/// A song's or album's content advisory (OpenSubsonic `explicitStatus`: "explicit", "clean" or empty).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ExplicitStatus {
    #[default]
    Unmarked,
    Clean,
    Explicit,
}

impl Serialize for ExplicitStatus {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(match self {
            ExplicitStatus::Unmarked => "",
            ExplicitStatus::Clean => "clean",
            ExplicitStatus::Explicit => "explicit",
        })
    }
}

impl<'de> Deserialize<'de> for ExplicitStatus {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match Option::<String>::deserialize(d)?.as_deref() {
            Some("explicit") => ExplicitStatus::Explicit,
            Some("clean") => ExplicitStatus::Clean,
            _ => ExplicitStatus::Unmarked,
        })
    }
}

/// When a release came out (OpenSubsonic `ItemDate`), month and day where the source gives them; dates
/// order by year, then month, then day, a missing part before any.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ReleaseDate {
    pub year: u32,
    pub month: Option<u8>,
    pub day: Option<u8>,
}

impl ReleaseDate {
    /// As one number that orders as the date does, a missing part 0: 2001-06 is 20010600.
    pub fn number(self) -> i64 {
        let part = |p: Option<u8>| i64::from(p.unwrap_or(0).min(99));
        i64::from(self.year) * 10_000 + part(self.month) * 100 + part(self.day)
    }

    /// The date [`ReleaseDate::number`] made `n` of; None without a year.
    pub fn from_number(n: i64) -> Option<Self> {
        let part = |p: i64| Some((p % 100) as u8).filter(|&p| p > 0);
        let year = u32::try_from(n / 10_000).ok().filter(|&y| y > 0)?;
        Some(ReleaseDate { year, month: part(n / 100), day: part(n) })
    }
}

/// An `ItemDate`, any part of which may be missing; None without a year.
fn item_date<'de, D: Deserializer<'de>>(d: D) -> Result<Option<ReleaseDate>, D::Error> {
    #[derive(Deserialize)]
    struct ItemDate {
        year: Option<u32>,
        month: Option<u8>,
        day: Option<u8>,
    }
    Ok(Option::<ItemDate>::deserialize(d)?.and_then(|i| Some(ReleaseDate { year: i.year.filter(|&y| y > 0)?, month: i.month, day: i.day })))
}

/// A string or numeric id as a string; empty when absent.
pub fn id_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(opt_id(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct ReplayGain {
    pub track_gain: Option<f32>,
    pub album_gain: Option<f32>,
    pub track_peak: Option<f32>,
    pub album_peak: Option<f32>,
    /// OpenSubsonic: the gain in the file header (Opus output gain), dB; decoders apply it themselves.
    pub base_gain: Option<f32>,
    /// OpenSubsonic: the server's gain for a song lacking the requested tag, dB.
    pub fallback_gain: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct ArtistRef {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    pub name: String,
}

/// What a like (the seal) can be put on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Starrable {
    Song,
    Album,
    Artist,
    /// Someone else's playlist, saved to the account's library where the source keeps such (a plugin's);
    /// a playlist says whether it can be ([`Playlist::starred`]).
    Playlist,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(remote = "Self", default, rename_all = "camelCase")]
pub struct Song {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    pub title: String,
    pub album: String,
    pub artist: String,
    #[serde(deserialize_with = "opt_id")]
    pub album_id: Option<String>,
    #[serde(deserialize_with = "opt_id")]
    pub artist_id: Option<String>,
    #[serde(deserialize_with = "opt_id")]
    pub cover_art: Option<String>,
    pub duration: u32,
    pub track: u32,
    pub disc_number: u32,
    pub year: u32,
    pub genre: Option<String>,
    /// Every genre (OpenSubsonic `genres`); `genre` stays the first. Empty where the source gives no
    /// list: then `genre` is all.
    #[serde(deserialize_with = "names", skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub genres: Vec<String>,
    pub suffix: String,
    pub content_type: String,
    pub bit_rate: u32,
    pub size: u64,
    pub sampling_rate: u32,
    pub bit_depth: u32,
    pub user_rating: u8,
    #[serde(deserialize_with = "flag")]
    pub starred: bool,
    /// When it was starred, in milliseconds since the epoch, where the source says (a Subsonic server's
    /// favorites, a favorite kept here); None where it does not, as for a star of this session the
    /// source has yet to list.
    #[serde(deserialize_with = "starred_ms", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub starred_at: Option<i64>,
    /// Set by octo-fiesta for provider items that are not in the library yet.
    pub is_external: bool,
    pub replay_gain: Option<ReplayGain>,
    /// Every credited artist (OpenSubsonic); `artist` stays the display string.
    pub artists: Vec<ArtistRef>,
    /// When the server first saw the file.
    pub created: Option<String>,
    /// Server-side play count and last play, across all clients.
    pub play_count: u32,
    pub played: Option<String>,
    pub path: Option<String>,
    pub explicit_status: ExplicitStatus,
    pub channel_count: u32,
    pub music_brainz_id: Option<String>,
    pub bpm: u32,
    pub comment: Option<String>,
    /// OpenSubsonic / ID3 TIT1 / Vorbis GROUPING.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub grouping: Option<String>,
    /// OpenSubsonic `moods` / Vorbis MOOD.
    #[serde(default, deserialize_with = "names", skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub moods: Vec<String>,
    /// The profile's other source it comes from, by that source's saved id; None for the profile's
    /// own. Set where sources are merged, never by a source itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub source: Option<String>,
    /// Row subtitle ([`crate::lines::song_line`]), filled when read.
    #[serde(skip)]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub line: String,
}

impl Song {
    /// Whether `file` is the untouched file the server described: same format and audio shape, and
    /// either the same byte size or a stream with no size or transcode bitrate.
    pub fn is_untouched(&self, file: &FileQuality) -> bool {
        let same_format = !self.suffix.is_empty() && self.suffix.eq_ignore_ascii_case(&file.suffix);
        let same_audio = same_format
            && (self.sampling_rate == 0 || file.sampling_rate == 0 || self.sampling_rate == file.sampling_rate)
            && (self.bit_depth == 0 || file.bit_depth == 0 || self.bit_depth == file.bit_depth);
        same_audio && ((self.size > 0 && file.size == self.size) || (file.size == 0 && file.bit_rate == 0))
    }

    /// This song with the file facts of the copy kept on disk or playing (`file`). When `file` is the
    /// untouched file the server described (same format and audio shape, and either the same size or a
    /// stream with no size or transcode rate), the server's strings and bitrate stand and missing fields
    /// are filled in; otherwise `file` replaces all file-level facts.
    pub fn with_file(mut self, file: FileQuality) -> Song {
        if self.is_untouched(&file) {
            if self.content_type.is_empty() {
                self.content_type = file.content_type;
            }
            if self.bit_rate == 0 {
                self.bit_rate = file.bit_rate;
            }
            if self.sampling_rate == 0 {
                self.sampling_rate = file.sampling_rate;
            }
            if self.bit_depth == 0 {
                self.bit_depth = file.bit_depth;
            }
            if self.channel_count == 0 {
                self.channel_count = file.channel_count;
            }
        } else {
            self.suffix = file.suffix;
            self.content_type = file.content_type;
            self.bit_rate = file.bit_rate;
            self.size = file.size;
            self.sampling_rate = file.sampling_rate;
            self.bit_depth = file.bit_depth;
            self.channel_count = file.channel_count;
        }
        self
    }

    /// The song's file-level facts.
    pub fn file_quality(&self) -> FileQuality {
        FileQuality {
            suffix: self.suffix.clone(),
            content_type: self.content_type.clone(),
            bit_rate: self.bit_rate,
            size: self.size,
            sampling_rate: self.sampling_rate,
            bit_depth: self.bit_depth,
            channel_count: self.channel_count,
        }
    }
}

/// Lossless file formats, by suffix.
const LOSSLESS: [&str; 8] = ["flac", "alac", "wav", "aiff", "ape", "wv", "dsf", "dff"];

/// Whether a file with this suffix (any case) is lossless, so its bit depth says more than its bitrate.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_lossless(suffix: &str) -> bool {
    LOSSLESS.iter().any(|s| s.eq_ignore_ascii_case(suffix))
}

/// Whether `id` is an octo-fiesta provider item's: it changes once downloaded, so it is never indexed.
/// That is `ext-...`, or a provider playlist's `pl-<provider>-<id>`, octo-fiesta's own rule; servers' own
/// ids may start with `pl-` too (gonic's playlists, Navidrome's playlist covers `pl-<id>_<timestamp>`).
/// The id is all there is to go by: octo-fiesta answers with its server's `type` and marks its provider
/// playlists by nothing else.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_provider_id(id: &str) -> bool {
    if id.starts_with("ext-") {
        return true;
    }
    let Some(rest) = id.strip_prefix("pl-") else { return false };
    match rest.split_once('-') {
        Some((provider, external)) => !provider.is_empty() && provider.bytes().all(|b| b.is_ascii_lowercase()) && !external.is_empty() && !external.contains('_'),
        None => false,
    }
}

/// Id prefix of a radio stream.
const RADIO_PREFIX: &str = "radio:";

/// Whether `id` is an internet radio station's stream.
pub fn is_radio(id: &str) -> bool {
    id.starts_with(RADIO_PREFIX)
}

/// The id of live stream `id` (a provider's live video), played as a radio station.
pub fn radio_id(id: &str) -> String {
    format!("{RADIO_PREFIX}{id}")
}

/// `id` without the radio prefix a live stream wears.
pub fn unradio(id: &str) -> &str {
    id.strip_prefix(RADIO_PREFIX).unwrap_or(id)
}

/// Id prefix of what plays from a public link, whoever's server made it: its page by the link, a song by
/// the link and its own id there.
const SHARED_PREFIX: &str = "share:";

/// Whether `id` is of something played from a public link, not of the profile's library: a page's, or a
/// song's, which plays by its [`Song::path`].
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_shared(id: &str) -> bool {
    id.starts_with(SHARED_PREFIX)
}

/// The id of the page of public link `link`, which has no fragment.
pub fn shared_page(link: &str) -> String {
    format!("{SHARED_PREFIX}{link}")
}

/// The id of song `song` of public link `link`.
pub fn shared_song(link: &str, song: &str) -> String {
    format!("{SHARED_PREFIX}{link}#{song}")
}

/// The public link page `id` is of; None for a song's id and any other.
pub fn shared_link(id: &str) -> Option<&str> {
    id.strip_prefix(SHARED_PREFIX).filter(|link| !link.contains('#'))
}

/// The public sync relay, also named in settings, pairing codes and Jam invites.
pub const NORI_SERVER: &str = "https://sync.nori.fm";

/// Only the old HTTPS root is an alias. Paths, ports and other servers keep their own identity.
pub fn current_relay(server: &str) -> &str {
    if server.trim_end_matches('/') == "https://sync.norifm.com" { NORI_SERVER } else { server }
}

/// Upgrade a stored relay address without changing a self-hosted address.
pub fn migrate_relay(server: &mut String) {
    if current_relay(server) != server {
        *server = NORI_SERVER.into();
    }
}

/// The API key of a visitor's profile, of no source: it plays a public link where no profile is in use, and
/// gives way to any that is saved.
pub const VISITOR_KEY: &str = "nori-share";

/// Whether song `id` is a library's, to mark a favorite and put in a playlist: not a radio station's, nor one
/// played from a public link.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn song_starrable(id: &str) -> bool {
    !is_radio(id) && !is_shared(id)
}

/// Whether AutoMix can analyse `id`: not a radio stream. A provider's song is analyzed from the bytes
/// played or downloaded, never fetched for it.
pub fn analysable(id: &str) -> bool {
    !is_radio(id)
}

pub use nori_audio::key::ItemKey;

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct ItemKey {
    pub source: Option<String>,
    pub id: String,
}

/// `keys` as one string each ([`ItemKey::text`]), for a platform player whose items carry a string id.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn item_key_texts(keys: Vec<ItemKey>) -> Vec<String> {
    keys.iter().map(|k| k.text().into_owned()).collect()
}

/// The keys [`item_key_texts`] wrote.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn item_keys_of(texts: Vec<String>) -> Vec<ItemKey> {
    texts.iter().map(|t| ItemKey::from_text(t)).collect()
}

/// An item a profile's sources list.
pub trait Keyed {
    fn key(&self) -> ItemKey;
    /// Whether this is the item `key` names.
    fn is(&self, key: &ItemKey) -> bool;
    /// The item as the profile has it from other source `source`: it says so, and its cover is the
    /// cover's key in that source ([`ItemKey::text`]), so the cover's id names its source wherever it
    /// goes alone (a mix's tiles, the car's art). The profile's own items keep their covers' ids.
    fn of_source(&mut self, source: &str);
}

/// The id cover `cover` (an item's [`Keyed::of_source`] cover) has in its own source.
pub fn cover_id(cover: &str) -> String {
    ItemKey::parts(cover).0.into()
}

macro_rules! keyed {
    ($($t:ty),*) => {$(
        impl Keyed for $t {
            fn key(&self) -> ItemKey {
                ItemKey { source: self.source.clone(), id: self.id.clone() }
            }

            fn is(&self, key: &ItemKey) -> bool {
                self.id == key.id && self.source == key.source
            }

            fn of_source(&mut self, source: &str) {
                self.source = Some(source.to_string());
                self.cover_art = self.cover_art.as_deref().map(|id| ItemKey::text_for(id, Some(source)).into_owned());
            }
        }
    )*};
}

keyed!(Song, Album, Artist, Playlist);

impl Song {
    /// A provider's song, not yet in the library.
    pub fn is_provider(&self) -> bool {
        self.is_external || is_provider_id(&self.id)
    }

    /// Whether its title or its album's name says it is a live recording. The album's release types,
    /// which a song doesn't carry, may say so too ([`Album::is_live`]).
    pub fn is_live(&self) -> bool {
        crate::live::title_is_live(&self.title) || crate::live::album_is_live(&self.album)
    }

    fn dress(&mut self) {
        self.line = crate::lines::song_line(self.explicit_status, &self.artist, None);
    }

    /// A song with only its id (and derived fields) set.
    pub fn only_id(id: String) -> Self {
        let mut s = Song { id, ..Default::default() };
        s.dress();
        s
    }

    /// A song with only its source and id (and derived fields) set.
    pub fn only_key(key: ItemKey) -> Self {
        Song { source: key.source, ..Song::only_id(key.id) }
    }

    /// `self` with derived fields filled, as a read returns it.
    pub fn dressed(mut self) -> Self {
        self.dress();
        self
    }
}

impl Serialize for Song {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Song::serialize(self, s)
    }
}

impl<'de> Deserialize<'de> for Song {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut v = Song::deserialize(d)?;
        v.dress();
        Ok(v)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(remote = "Self", default, rename_all = "camelCase")]
pub struct Album {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    pub name: String,
    pub artist: String,
    #[serde(deserialize_with = "opt_id")]
    pub artist_id: Option<String>,
    #[serde(deserialize_with = "opt_id")]
    pub cover_art: Option<String>,
    pub song_count: u32,
    pub duration: u32,
    pub year: u32,
    pub genre: Option<String>,
    #[serde(deserialize_with = "flag")]
    pub starred: bool,
    /// When it was starred, in milliseconds since the epoch, where the source says (a Subsonic server's
    /// favorites, a favorite kept here); None where it does not, as for a star of this session the
    /// source has yet to list.
    #[serde(deserialize_with = "starred_ms", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub starred_at: Option<i64>,
    /// Set by octo-fiesta for provider items that are not in the library yet.
    pub is_external: bool,
    /// OpenSubsonic: "Album", "EP", "Single", "Compilation", "Live", ... Empty on older servers.
    #[serde(deserialize_with = "names")]
    pub release_types: Vec<String>,
    pub is_compilation: bool,
    pub user_rating: u8,
    pub play_count: u32,
    pub created: Option<String>,
    pub explicit_status: ExplicitStatus,
    pub music_brainz_id: Option<String>,
    /// OpenSubsonic / ID3 TIT1 / Vorbis GROUPING.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub grouping: Option<String>,
    /// OpenSubsonic `moods` / Vorbis MOOD.
    #[serde(default, deserialize_with = "names", skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub moods: Vec<String>,
    /// OpenSubsonic: when this release came out.
    #[serde(deserialize_with = "item_date")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub release_date: Option<ReleaseDate>,
    /// OpenSubsonic: when its music first came out (a reissue's original release).
    #[serde(deserialize_with = "item_date")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub original_release_date: Option<ReleaseDate>,
    /// The profile's other source it comes from, by that source's saved id; None for the profile's
    /// own. Set where sources are merged, never by a source itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub source: Option<String>,
    /// Card subtitle ([`crate::lines::album_subtitle`]), filled when read.
    #[serde(skip)]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub subtitle: String,
}

impl Album {
    /// When its music came out, as far as the source says: the original release, else this one.
    pub fn released(&self) -> Option<ReleaseDate> {
        self.original_release_date.or(self.release_date)
    }

    /// When its music first came out, as a [`ReleaseDate::number`]: the original release (taking a more
    /// specific month or day from `release_date` when both are in the same year), else `release_date`,
    /// else `year` alone (0 when undated). `nori_db::items::ALBUM_RELEASED_DAY` is the same in SQL.
    pub fn released_day(&self) -> i64 {
        let number = |d: Option<ReleaseDate>| d.map_or(0, ReleaseDate::number);
        // Compared as numbers: a server may send a missing month or day as 0.
        match (number(self.original_release_date), number(self.release_date)) {
            (0, 0) => i64::from(self.year) * 10_000,
            (0, this) => this,
            (first, this) if first % 10_000 == 0 && first / 10_000 == this / 10_000 => this,
            (first, this) if first % 100 == 0 && first / 100 == this / 100 => this,
            (first, _) => first,
        }
    }

    /// Where it goes in a list by year, as a [`ReleaseDate::number`]: the day it came out, by the first of
    /// its dates in the year it shows, else that year alone. `nori_db::items::ALBUM_YEAR_DAY` is the same in SQL.
    pub fn year_day(&self) -> i64 {
        let of_year = [self.original_release_date, self.release_date].into_iter().flatten().find(|d| d.year == self.year);
        of_year.unwrap_or(ReleaseDate { year: self.year, month: None, day: None }).number()
    }

    /// A provider's album, not yet in the library.
    pub fn is_provider(&self) -> bool {
        self.is_external || is_provider_id(&self.id)
    }

    /// Whether it is a live album, by its release types or its name.
    pub fn is_live(&self) -> bool {
        self.release_types.iter().any(|t| t.eq_ignore_ascii_case("live")) || crate::live::album_is_live(&self.name)
    }

    fn dress(&mut self) {
        self.subtitle = crate::lines::album_subtitle(&self.artist, self.year);
    }

    /// `self` with derived fields filled, as a read returns it.
    pub fn dressed(mut self) -> Self {
        self.dress();
        self
    }
}

impl Serialize for Album {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Album::serialize(self, s)
    }
}

impl<'de> Deserialize<'de> for Album {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Servers like Subtidal and Gonic (and OpenSubsonic's getAlbumList2 example) repeat the
        // name in `title` and `album` alongside `name`; `serde(alias)` rejects that as a duplicate.
        #[derive(Deserialize)]
        struct Wire {
            #[serde(default)]
            title: Option<String>,
            #[serde(default, rename = "album")]
            album_name: Option<String>,
            #[serde(flatten, with = "Album")]
            album: Album,
        }
        let Wire { title, album_name, mut album } = Wire::deserialize(d)?;
        if album.name.is_empty() {
            album.name = title.filter(|s| !s.is_empty()).or(album_name).unwrap_or_default();
        }
        album.dress();
        Ok(album)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct Artist {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "opt_id")]
    pub cover_art: Option<String>,
    pub artist_image_url: Option<String>,
    /// None where the source does not say (a provider's search results).
    pub album_count: Option<u32>,
    #[serde(deserialize_with = "flag")]
    pub starred: bool,
    /// When it was starred, in milliseconds since the epoch, where the source says (a Subsonic server's
    /// favorites, a favorite kept here); None where it does not, as for a star of this session the
    /// source has yet to list.
    #[serde(deserialize_with = "starred_ms", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub starred_at: Option<i64>,
    /// Set by octo-fiesta for provider items that are not in the library yet.
    pub is_external: bool,
    /// The profile's other source it comes from, by that source's saved id; None for the profile's
    /// own. Set where sources are merged, never by a source itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub source: Option<String>,
    /// For a folder, the songs it holds itself, not those in its folders, where the source says (the
    /// device's folders, counted as listed); see [`Artist::folder_items`]. A name of nori's own: no
    /// server sends it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub folder_song_count: Option<u32>,
}

impl Artist {
    /// A provider's artist, not yet in the library.
    pub fn is_provider(&self) -> bool {
        self.is_external || is_provider_id(&self.id)
    }

    /// For a folder ([`Directory::folders`], `Read::FolderIndex`): whether it holds folders, by the
    /// count of them its listing gives as `album_count`. None when only reading it would tell, as
    /// with a Subsonic folder's subfolders.
    pub fn holds_folders(&self) -> Option<bool> {
        self.album_count.map(|n| n > 0)
    }

    /// For a folder: how many items it holds, its folders and its own songs, as
    /// [`Directory::item_count`] counts them once it is read; None when only reading it would tell.
    pub fn folder_items(&self) -> Option<usize> {
        Some(self.album_count? as usize + self.folder_song_count? as usize)
    }
}

/// A song taken out of a playlist or moved in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RowEdit {
    song: String,
    /// Which of the song's rows, and how many it had then.
    nth: u32,
    of: u32,
    /// Only the preview may remove from the older page the user edited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removal_page: Option<u64>,
    /// Where a move puts it; None: taken out.
    to: Option<RowPlace>,
}

/// The place after song `after` (its `nth` row; None: at the start), which was row `at`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct RowPlace {
    after: Option<(String, u32)>,
    at: u32,
    /// The list's order before and after a move that was sent, whose answer may have been lost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent_order: Option<(u64, u64)>,
}

impl RowEdit {
    /// Identify both the song and its new neighbor by occurrence. The neighbor
    /// is counted in the list with the moving song removed.
    pub fn new<'a, T>(rows: &'a [T], from: u32, to: Option<u32>, id: impl Fn(&'a T) -> &'a str) -> Option<Self> {
        let from = from as usize;
        let song = id(rows.get(from)?);
        if to.is_some_and(|at| at as usize >= rows.len()) {
            return None;
        }
        let count = |slice: &'a [T]| slice.iter().filter(|row| id(row) == song).count() as u32;
        let nth = count(&rows[..from]);
        let of = nth + 1 + count(&rows[from + 1..]);
        let to = to.map(|at| {
            let after = (at as usize).checked_sub(1).map(|before| {
                let left = rows[..from].iter().chain(&rows[from + 1..]);
                let neighbor = id(&rows[before + usize::from(before >= from)]);
                (neighbor.to_string(), left.take(before).filter(|row| id(row) == neighbor).count() as u32)
            });
            RowPlace { after, at, sent_order: None }
        });
        Some(Self { song: song.to_string(), nth, of, removal_page: None, to })
    }

    fn row_of<'a>(ids: impl Iterator<Item = &'a str>, song: &str, nth: u32) -> Option<usize> {
        ids.enumerate().filter(|(_, id)| *id == song).map(|(at, _)| at).take(nth as usize + 1).last()
    }

    pub fn is_removal(&self) -> bool {
        self.to.is_none()
    }

    /// After a lost reply, compare against the count at send time, including copies added elsewhere.
    pub fn remember_removal(&mut self, ids: &[String]) {
        self.of = ids.iter().filter(|id| **id == self.song).count() as u32;
    }

    /// The preview still shows this removal even if the server had more copies when we sent it.
    pub fn preview_removal<'a>(&self, ids: impl Iterator<Item = &'a str>, order: impl FnOnce() -> u64) -> Option<u32> {
        if self.is_removal() && self.removal_page? == order() {
            return Self::row_of(ids, &self.song, self.nth).map(|from| from as u32);
        }
        None
    }

    /// The list's order before and after the move, when it was sent before.
    pub fn sent_order(&self) -> Option<(u64, u64)> {
        self.to.as_ref()?.sent_order
    }

    /// Remembers the order a move is sent in, so a retry can tell whether the source already made it.
    pub fn set_sent_order(&mut self, before: u64, after: u64) {
        if let Some(place) = &mut self.to {
            place.sent_order = Some((before, after));
        }
    }

    /// Resolve against the current playlist, ignoring a move or removal already applied.
    pub fn within<'a, T>(&self, rows: &'a [T], id: impl Fn(&'a T) -> &'a str) -> Option<(u32, Option<u32>)> {
        let from = Self::row_of(rows.iter().map(&id), &self.song, self.nth)?;
        let Some(place) = &self.to else {
            let left = rows.iter().filter(|row| id(row) == self.song).count() as u32;
            return (left >= self.of).then_some((from as u32, None));
        };
        let others = rows[..from].iter().chain(&rows[from + 1..]).map(id);
        let to = match &place.after {
            None => 0,
            Some((song, n)) => Self::row_of(others, song, *n).map_or((place.at as usize).min(rows.len() - 1), |before| before + 1),
        };
        (to != from).then_some((from as u32, Some(to as u32)))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct Playlist {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    pub name: String,
    pub comment: Option<String>,
    pub owner: Option<String>,
    pub public: bool,
    /// Whether the account signed in may not change it, as the source says (OpenSubsonic `readonly`);
    /// None where the source doesn't say.
    #[serde(rename = "readonly", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub read_only: Option<bool>,
    /// Last known edit, in milliseconds since the epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub changed_ms: Option<i64>,
    /// None where the source doesn't count it (YouTube's liked songs, in a list): shown with no count.
    pub song_count: Option<u32>,
    pub duration: u32,
    #[serde(deserialize_with = "opt_id")]
    pub cover_art: Option<String>,
    /// The profile's other source it comes from, by that source's saved id; None for the profile's
    /// own. Set where sources are merged, never by a source itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub source: Option<String>,
    /// nori's own playlist, kept on this device: its songs may come from any of the profile's sources,
    /// so no source keeps it.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub mixed: bool,
    /// Whether it is sealed: someone else's saved to the account's library, or the account's own or
    /// nori's sealed on this device (the core's `favorites.rs`). None where it shows no seal: as a source
    /// lists the account's own, and for a jam guest.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub starred: Option<bool>,
    /// When it was sealed, in milliseconds since the epoch, where known (one sealed on this device).
    #[serde(deserialize_with = "starred_ms", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub starred_at: Option<i64>,
}

impl Playlist {
    /// Octo-fiesta lists a provider playlist with zero songs until it has counted them.
    pub fn known_song_count(&self) -> Option<u32> {
        self.song_count.filter(|&n| n > 0 || !is_provider_id(&self.id))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct RadioStation {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    pub name: String,
    pub stream_url: String,
    pub home_page_url: Option<String>,
    /// Its logo: the server's own picture of it, or the address of the one its home page wears.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub cover_art: Option<String>,
    /// The profile's other source it comes from, as [`Song::source`].
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub source: Option<String>,
}

/// What the address of a station's own tile starts with, one of [`STATION_TILES`] after it.
pub const STATION_TILE: &str = "nori-station://";
/// How many tiles there are for the stations without a logo, told apart by their colour.
pub const STATION_TILES: u32 = 8;

impl RadioStation {
    /// The station as the queue plays it: a song by its name and the site it is from, its stream's address
    /// its path. One without a logo wears a tile, always the same for its name.
    pub fn song(&self) -> Song {
        let cover = self.cover_art.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| {
                let sum = self.name.trim().bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
                format!("{STATION_TILE}{}", (sum >> 16) % STATION_TILES)
            });
        Song { id: radio_id(&self.id), title: self.name.clone(), artist: self.site(), path: Some(self.stream_url.clone()), cover_art: Some(cover), source: self.source.clone(), ..Song::default() }.dressed()
    }

    /// The site it is from: its home page's host, or its stream's.
    fn site(&self) -> String {
        let of = |url: &str| {
            let host = url.split_once("://")?.1.split(['/', '?', '#']).next()?;
            let host = host.rsplit('@').next()?;
            Some(host.strip_prefix("www.").unwrap_or(host).to_string()).filter(|h| !h.is_empty())
        };
        self.home_page_url.as_deref().and_then(of).or_else(|| of(&self.stream_url)).unwrap_or_default()
    }
}

/// [`RadioStation::song`].
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn station_song(station: RadioStation) -> Song {
    station.song()
}

/// What a station named `station` announces, as a song: its title and its artist. Stations send
/// `Artist - Title`; some put their own name before it, and some send a program's name alone, which has no
/// artist. None while it announces nothing but itself.
pub fn announced_song(station: &str, announced: &str) -> Option<(String, Option<String>)> {
    // One half of `Artist - Title` may be left out.
    let bare = |s: &'_ str| -> String {
        s.trim().trim_start_matches("- ").trim_end_matches(" -").trim().into()
    };
    let (station, said) = (station.trim(), &*bare(announced));
    let itself = |s: &str| s.to_lowercase() == station.to_lowercase();
    let said = match said.split_once(" - ") {
        Some((name, rest)) if itself(name.trim()) => rest.trim(),
        _ => said,
    };
    if said.is_empty() || said == "-" || itself(said) {
        return None;
    }
    Some(match said.split_once(" - ") {
        Some((artist, title)) if !artist.trim().is_empty() && !title.trim().is_empty() => {
            (title.trim().into(), Some(artist.trim().into()))
        }
        _ => (said.into(), None),
    })
}

/// `station` (a queued radio stream) as it is shown while it plays: the song it announces
/// ([`announced_song`]) under `cover`, the station's name in the album's place, or by a program's name
/// alone in the artist's. Its own name and logo while it announces nothing.
pub fn on_air(station: Song, announced: Option<&str>, cover: Option<String>) -> Song {
    let Some((title, artist)) = announced.and_then(|a| announced_song(&station.title, a)) else { return station };
    let (artist, album) = match artist {
        Some(artist) => (artist, station.title.clone()),
        None => (station.title.clone(), String::new()),
    };
    Song { title, artist, album, cover_art: cover.or(station.cover_art.clone()), ..station }.dressed()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct Genre {
    #[serde(rename = "value")]
    pub name: String,
    #[serde(rename = "songCount")]
    pub song_count: u32,
    #[serde(rename = "albumCount")]
    pub album_count: u32,
}

/// One row of a source's own home feed (`ProfileRules::feed`), titled as the source titles it, or a shelf a
/// plugin puts on Home beside the sources'.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct FeedShelf {
    pub title: String,
    pub songs: Vec<Song>,
    pub albums: Vec<Album>,
    pub playlists: Vec<Playlist>,
    pub artists: Vec<Artist>,
    /// The plugin that put it on Home, by id; None for a source's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SearchResult {
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub songs: Vec<Song>,
    /// Matching playlists from the library and providers.
    pub playlists: Vec<Playlist>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct DiscTitle {
    pub disc: u32,
    pub title: String,
}

/// One level of the server's folder tree. A folder in it is an [`Artist`]; see [`Artist::holds_folders`].
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Directory {
    pub id: String,
    pub name: String,
    pub folders: Vec<Artist>,
    pub songs: Vec<Song>,
}

impl Directory {
    /// How many items it holds, as a folder's row counts them: its folders and its songs.
    pub fn item_count(&self) -> usize {
        self.folders.len() + self.songs.len()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct ArtistInfo {
    pub last_fm_url: Option<String>,
    pub music_brainz_id: Option<String>,
    pub biography: Option<String>,
    pub image_url: Option<String>,
    pub similar: Vec<Artist>,
}

/// One word (or syllable) of a lyric line and when it is sung. `start`/`end` index the line's text in UTF-16 units.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct LyricWord {
    pub start_ms: i64,
    pub end_ms: i64,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct LyricLine {
    /// Milliseconds from track start; -1 when the lyrics are unsynced.
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    /// Empty for unsynced lyrics. See [Lyrics::word_timed] for whether these are real or estimated.
    pub words: Vec<LyricWord>,
    pub translation: Option<String>,
    /// A line of nothing but backing vocals, where the source says so.
    pub background: bool,
    /// Backing vocals sung over this line; empty for none.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub backing: String,
    /// The word timings inside [LyricLine::backing], as UTF-16 offsets into it.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub backing_words: Vec<LyricWord>,
    /// Duet voice: 0 first (or only), 1 second (drawn right), 2 together.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub voice: u8,
}

/// Cached as MessagePack arrays. Append fields only, including on LyricLine and LyricWord.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct Lyrics {
    pub synced: bool,
    /// Word times come from the source or were heard in the song; false when estimated from line times or absent.
    pub word_timed: bool,
    pub lines: Vec<LyricLine>,
    /// How they are fitted to the song: the offset the clock adds to the playhead, and whose it is.
    #[serde(skip)]
    pub timing: LyricsTiming,
}

/// Who set the offset lyrics are shown with, and what it is: the vocal sync check (nori-lyrics sync.rs)
/// or the listener (nori-lyrics timing.rs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LyricsTiming {
    /// The words have not been checked against the song's voice yet.
    #[default]
    NotChecked,
    /// Heard against the voice and moved by `ms` (0: they were on time).
    Automatic { ms: i64 },
    /// Heard against the voice and found not to fit it: another song's or another version's timing.
    DoesNotFit,
    /// Heard against the voice, which could not tell: too few timed lines, or no voice the curve could find.
    Unsure,
    /// Moved by the listener to `ms`; `automatic` is what the check gave, none if it has not run.
    Yours { ms: i64, automatic: Option<i64> },
}

impl LyricsTiming {
    /// What the clock adds to the playhead to find the lyrics' time.
    pub fn offset_ms(self) -> i64 {
        match self {
            LyricsTiming::NotChecked | LyricsTiming::DoesNotFit | LyricsTiming::Unsure => 0,
            LyricsTiming::Automatic { ms } | LyricsTiming::Yours { ms, .. } => ms,
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlayQueue {
    pub songs: Vec<Song>,
    pub index: u32,
    pub position_ms: u64,
    /// The page the queue was started from; None if unknown.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub origin: Option<PageOrigin>,
    /// The play order under shuffle (indexes into `songs`, each once); None: list order, shuffle off.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub order: Option<Vec<u32>>,
    /// media3's repeat mode (`nori_player::playlist::REPEAT_*`).
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub repeat: u8,
    /// Indexes of the songs added by hand (Play next, Add to queue).
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub queued: Vec<u32>,
    /// Indexes of the songs the queue added itself (autofill).
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub auto: Vec<u32>,
    /// Under shuffle, the index of the last song in play order that AutoMix or the user put in its place: AutoMix
    /// leaves the order as it is up to there. None when unknown.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub arranged: Option<u32>,
}

/// A song's cover, standing for the queue it is in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct QueueCover {
    pub song: String,
    pub source: Option<String>,
    pub cover_art: Option<String>,
}

/// The queue played before this one, which the queue view offers to restore.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PreviousQueue {
    /// When it was replaced, ms since the epoch on the device it played on. A restore names it, so a press
    /// meant for one queue never brings back another.
    pub id: i64,
    pub songs: u32,
    /// The first few different ones, for its picture.
    #[serde(default)]
    pub covers: Vec<QueueCover>,
}

/// How a device's queue plays on: the values of its AutoMix and autofill settings, as they are stored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct QueueModes {
    pub auto_mix: String,
    pub auto_fill: String,
}

/// What a queue handed to another device keeps besides its songs and order, as [`PlayQueue`] has it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct QueueMarks {
    /// The page the queue was started from; None if unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<PageOrigin>,
    /// Indexes of the songs added by hand (Play next, Add to queue).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<u32>,
    /// Indexes of the songs the queue added itself (autofill).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub auto: Vec<u32>,
    /// How far the shuffled order is settled ([`PlayQueue::arranged`]); None from an older peer.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "index_or_none")]
    pub arranged: Option<u32>,
    /// Songs added by hand to an empty queue started it; those carry no mark.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub started: bool,
}

/// An index into a queue; anything else reads as none, so that a damaged one costs nothing around it.
pub fn index_or_none<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Read {
        Index(u32),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Read::deserialize(d)? {
        Read::Index(i) => Some(i),
        Read::Other(_) => None,
    })
}

/// A song's download state. `Queued` is shown for a waiting song with no stored mark; the last three are
/// post-download processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DownloadPhase {
    Queued,
    Downloading,
    Failed,
    Done,
    FindingLyrics,
    Analysing,
    DetectingBeats,
}

/// The kind of page a queue was started from. Saved by name: only add variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum OriginKind {
    /// An album played whole.
    Album,
    /// All of an artist's songs.
    Artist,
    /// The top songs on an artist's page.
    ArtistTop,
    Playlist,
    Smart,
    /// A mix, by its key.
    Mix,
    Genre,
    Folder,
    /// The library's song list.
    Songs,
    /// Search results, by query.
    Search,
    /// A home shelf, by its key.
    Shelf,
    Downloads,
    /// "Shuffle songs": refills with random songs.
    ShuffleSongs,
    /// "Shuffle albums": refills with random whole albums.
    ShuffleAlbums,
    /// A jam's host's queue, played along with it: the host's to fill, never refilled here.
    Jam,
}

impl OriginKind {
    /// Whether its pages are each of one item, which a group's member has.
    pub fn of_item(self) -> bool {
        matches!(self, OriginKind::Album | OriginKind::Artist | OriginKind::ArtistTop | OriginKind::Playlist | OriginKind::Folder)
    }
}

/// The page a queue was started from. A page is "playing" only when this matches it (nori-queue `playlist_from`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PageOrigin {
    pub kind: OriginKind,
    pub id: String,
    /// The source of the item the page is of (a group's member); None for the profile's own, or a page
    /// of no one item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub source: Option<String>,
}

impl PageOrigin {
    pub fn new(kind: OriginKind, id: impl Into<String>) -> Self {
        PageOrigin { kind, id: id.into(), source: None }
    }

    /// The page of item `id` of `source`.
    pub fn of(kind: OriginKind, id: impl Into<String>, source: Option<String>) -> Self {
        PageOrigin { kind, id: id.into(), source }
    }
}

/// Ordinals are read from the flat band array by `dsp.rs`: only append.
#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum EqKind {
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    BandPass,
    Notch,
    AllPass,
    /// Shelves whose `q` is the RBJ slope S (1: steepest without ripple).
    LowShelfSlope,
    HighShelfSlope,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct EqBand {
    pub kind: EqKind,
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct EqPreset {
    pub preamp_db: f32,
    pub bands: Vec<EqBand>,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum PresetKind {
    Flat,
    BassBoost,
    BassCut,
    TrebleBoost,
    TrebleCut,
    VocalBoost,
    Loudness,
    SmallSpeakers,
}

/// A built-in curve (`dsp::eq_presets`).
#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct NamedPreset {
    pub kind: PresetKind,
    pub preamp_db: f32,
    pub bands: Vec<EqBand>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ServerInfo {
    pub version: String,
    pub server_type: String,
    pub server_version: String,
    pub open_subsonic: bool,
}

#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct IngestStats {
    pub artists: u32,
    pub albums: u32,
    pub songs: u32,
    /// Files skipped while reading this scan's changes.
    pub skipped_files: u32,
    /// Album pictures the platform failed to keep: those albums show none until a sync keeps theirs.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub pictures_failed: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default)]
pub struct MusicFolder {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct HistoryEntry {
    pub song: Song,
    pub started_ms: i64,
    pub heard_ms: i64,
    pub completed: bool,
    pub skipped: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct TopSong {
    pub song: Song,
    pub plays: u32,
    pub listened_ms: i64,
}

/// An artist, album or genre in a top list. Entries grouped by name have an empty `id`.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct TopEntry {
    pub id: String,
    pub name: String,
    /// Cover of the most played song of the entry.
    pub cover_art: Option<String>,
    pub plays: u32,
    pub listened_ms: i64,
    /// The group member that owns `id`. None for standalone profiles and entries grouped by name.
    #[cfg_attr(feature = "ffi", uniffi(default))]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ListeningStats {
    pub plays: u32,
    pub skips: u32,
    /// Everything heard, skipped plays included.
    pub listened_ms: i64,
    pub distinct_songs: u32,
    pub distinct_artists: u32,
    pub distinct_albums: u32,
    pub top_songs: Vec<TopSong>,
    pub top_artists: Vec<TopEntry>,
    pub top_albums: Vec<TopEntry>,
    pub top_genres: Vec<TopEntry>,
    /// 24 entries, local hour of day.
    pub plays_per_hour: Vec<u32>,
    /// 7 entries, Monday first.
    pub plays_per_weekday: Vec<u32>,
    pub active_days: u32,
    pub longest_streak_days: u32,
    pub first_play: Option<HistoryEntry>,
}

/// A built-in smart playlist; the client names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[repr(u8)]
pub enum SmartBuiltin {
    MostPlayed,
    RecentlyPlayed,
    RecentlyAdded,
    NeverPlayed,
    TopRated,
    ForgottenFavourites,
    LongTracks,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SmartPlaylist {
    pub id: String,
    /// User-given name; empty for a built-in.
    pub name: String,
    /// Set only on built-in definitions (`smart_defaults`).
    pub builtin: Option<SmartBuiltin>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct M3uEntry {
    /// None when the playlist does not say.
    pub duration_s: Option<u32>,
    pub artist: String,
    pub title: String,
    pub path: String,
}

/// One headphone measurement in the AutoEQ database.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct AutoEqEntry {
    pub name: String,
    /// Measurer: oratory1990, crinacle, ...
    pub source: String,
    /// over-ear, in-ear, earbud, ...
    pub form: String,
    /// Target curve.
    pub target: String,
    /// Path in the AutoEQ results tree.
    pub path: String,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct VocalSpan {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// One `track_analysis` row (documented on `nori_audio::types::TrackAnalysis`).
#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct TrackAnalysis {
    pub song_id: String,
    pub analysis_version: i32,
    pub duration_ms: i64,
    pub bpm: f64,
    pub bpm_confidence: f32,
    pub beat_offset_ms: f64,
    pub stability: f32,
    pub downbeat_phase: i32,
    pub downbeat_confidence: f32,
    pub beats_per_bar: i32,
    pub lufs: f32,
    pub key: i32,
    pub key_confidence: f32,
    pub silence_start_ms: i64,
    pub silence_end_ms: i64,
    pub mixramp_start_ms: i64,
    pub mixramp_end_ms: i64,
    pub intro_end_ms: i64,
    pub outro_start_ms: i64,
    pub outro_centroid: f32,
    pub intro_centroid: f32,
    pub outro_bpm: f64,
    pub outro_bpm_confidence: f32,
    pub outro_beat_offset_ms: f64,
    pub outro_stability: f32,
    pub outro_downbeat_phase: i32,
    pub intro_bpm: f64,
    pub intro_bpm_confidence: f32,
    pub intro_beat_offset_ms: f64,
    pub intro_stability: f32,
    pub intro_downbeat_phase: i32,
    pub drop_ms: i64,
    pub exit_ms: i64,
    pub gap_ms: i64,
    pub gap_end_ms: i64,
    pub stop_ms: i64,
    pub drop_runup_tonal_db: f32,
    pub intro_beats_per_bar: i32,
    pub outro_beats_per_bar: i32,
    pub intro_grid_source: i32,
    pub outro_grid_source: i32,
    pub last_drop_ms: i64,
    pub vocal_start_ms: i64,
    pub vocal_end_ms: i64,
    pub vocals: Vec<VocalSpan>,
    pub steady_intro_ms: i64,
    pub intro_grid_from_ms: i64,
    pub intro_grid_to_ms: i64,
    pub outro_grid_from_ms: i64,
    pub outro_grid_to_ms: i64,
    pub intro_bars: Vec<BarProfile>,
    pub outro_bars: Vec<BarProfile>,
    pub intro_beats: Vec<Beat>,
    pub outro_beats: Vec<Beat>,
    pub head: Option<Edge>,
    pub tail: Option<Edge>,
    /// Peak envelope over the whole recording, in equal time bins. Empty on older rows.
    pub overview: Vec<u8>,
    pub analysed_ms: i64,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct Beat {
    pub at_ms: i64,
    pub downbeat: bool,
    pub sure: bool,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct Edge {
    pub db: f32,
    pub bands: Vec<f32>,
    pub chroma: Vec<f32>,
    /// Up to a minute from this end in playback order, half dB below
    /// full scale per 200 ms. Empty on rows measured before version 34.
    pub levels: Vec<u8>,
    /// Bass power as a percentage of the total near each level
    /// measurement. A silent mono window uses u8::MAX.
    /// Empty for older analyses.
    pub bass_percent: Vec<u8>,
    /// AutoMix display envelope, one byte per 20 ms. Empty on older measurements.
    pub waveform: Vec<u8>,
    /// The levels of its middle, where voices and instruments are, and of its highs, each as `levels`.
    /// Empty for older analyses.
    pub mids: Vec<u8>,
    pub highs: Vec<u8>,
    /// The levels of its drums, its bass, its instruments and its singers, one behind the other, each as `levels`.
    /// Empty until the beat model has listened to this end.
    pub parts: Vec<u8>,
    /// How strongly each of the twelve notes sounds over the music's first or last seconds, a unit vector from C.
    /// Empty for older analyses.
    pub harmony: Vec<f32>,
    /// How far the song is tuned off A = 440 Hz, semitones; 0 where its notes do not say, and for older analyses.
    pub tuning: f32,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct BarProfile {
    pub start_ms: i64,
    pub level_db: f32,
    pub low_db: f32,
    pub pulse: f32,
    pub voice: f32,
    pub change: f32,
    pub repeat1: Option<f32>,
    pub repeat4: Option<f32>,
    pub repeat8: Option<f32>,
    /// Stable local harmony. 0 unknown, 1..12 major, 13..24 minor,
    /// 25..36 dominant seventh, each in chromatic order from C.
    pub chord: u8,
    /// A distinctive four-bar phrase here also occurs elsewhere in the song.
    pub reprise: bool,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct AutoMixSettings {
    pub max_transition_s: f32,
    pub beat_match: bool,
    pub max_tempo_change_pct: f32,
    pub bass_swap: bool,
    pub filter_effects: bool,
    pub keep_pitch: bool,
    pub gapless: bool,
    pub match_loudness: bool,
    pub out_tag_bpm: f32,
    pub in_tag_bpm: f32,
    pub style: MixStyle,
    pub previous: Option<TransitionKind>,
    #[uniffi(default = false)]
    pub part_singers: bool,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum TransitionKind {
    Gapless,
    EqualPowerFade,
    MixRampFade,
    BeatMatched,
    EchoOut,
    Cut,
    FilterRide,
    FilterOut,
    Brake,
    ReverbWash,
    BeatlessBlend,
    LoopRamp,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum MixStyle {
    ShortBlend,
    Dj,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum FadeCurve {
    EqualPower,
    Linear,
    SineSquared,
}

pub use nori_audio::policy::{AudioPrefs, GainMode, OutputState};

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum GainMode {
    Off,
    Track,
    Album,
    Auto,
}

pub use nori_audio::compressor::CompressorPreset;

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum CompressorPreset {
    Light,
    Car,
    Night,
}

pub use nori_audio::device::{Arrival, ArrivalPlan, CurveStep};

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct Arrival {
    pub bound: bool,
    pub per_output: bool,
    pub speaker: bool,
    pub quiet: bool,
    pub auto_apply: bool,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum CurveStep {
    None,
    Offer,
    Apply,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct ArrivalPlan {
    pub load_bound: bool,
    pub restore: bool,
    pub curve: CurveStep,
}

#[cfg(feature = "std")]
pub use nori_audio::transitions::{TransitionPrefs, WindowSong};

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct WindowSong {
    pub id: ItemKey,
    pub title: String,
    pub duration_ms: i64,
    pub album_id: Option<ItemKey>,
    pub disc: i32,
    pub track: i32,
    pub tag_bpm: f32,
    pub radio: bool,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct TransitionPrefs {
    pub auto_mix: bool,
    pub crossfade_s: i32,
    pub auto_mix_max_s: i32,
    pub beat_match: bool,
    pub max_tempo_change_pct: f32,
    pub bass_swap: bool,
    pub filter_effects: bool,
    pub keep_pitch: bool,
    pub keep_albums: bool,
    pub replay_gain: bool,
    pub style: MixStyle,
}

pub use nori_audio::transport::{Dip, Switch};

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum Switch {
    Seek,
    ToSong,
    Skip,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct Dip {
    pub down_ms: i32,
    pub up_ms: i32,
}

pub use nori_audio::dac::{DacBlock, DacMode};

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct DacMode {
    pub rate: u32,
    pub bits: u32,
    pub float: bool,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum DacBlock {
    NoModeAtRate { rate: u32 },
    NeedsExclusive { rate: u32, depths: u8 },
    PlatformTooOld,
    Refused,
}

#[cfg(feature = "std")]
pub use nori_audio::queue::PlaybackError;

#[cfg(feature = "ffi")]
#[uniffi::remote(Record)]
pub struct FileQuality {
    pub suffix: String,
    pub content_type: String,
    pub bit_rate: u32,
    pub size: u64,
    pub sampling_rate: u32,
    pub bit_depth: u32,
    pub channel_count: u32,
}

#[cfg(feature = "ffi")]
#[uniffi::remote(Enum)]
pub enum PlaybackError {
    Output,
    Network,
    Source,
    Audio,
    MissingFile,
    SignIn,
    Blocked,
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A queued station goes by its name until it announces what is on, which then leads with the name under it.
    #[test]
    fn a_station_shows_what_it_announces_over_its_name() {
        let station = RadioStation { id: "7".into(), name: "FM 4".into(), stream_url: "http://fm4.example/live".into(), source: Some("b".into()), ..Default::default() };
        let song = station.song();
        assert_eq!((song.id.as_str(), song.title.as_str(), song.path.as_deref(), song.source.as_deref()), ("radio:7", "FM 4", Some("http://fm4.example/live"), Some("b")));
        assert!(is_radio(&song.id));
        for nothing in [None, Some(""), Some("  "), Some("FM 4"), Some("fm 4 - "), Some(" - ")] {
            assert_eq!(on_air(song.clone(), nothing, Some("art".into())), song, "{nothing:?}");
        }
        let on = |said: &str| {
            let s = on_air(song.clone(), Some(said), None);
            assert_eq!((s.key(), &s.cover_art), (song.key(), &song.cover_art));
            [s.title, s.artist, s.album]
        };
        assert_eq!(on(" Muse - Uprising "), ["Uprising", "Muse", "FM 4"]);
        assert_eq!(on("FM 4 - Muse - Uprising - Live"), ["Uprising - Live", "Muse", "FM 4"], "its own name before the song");
        assert_eq!(on("FM 4 - Morning Show"), ["Morning Show", "FM 4", ""], "a program has no artist");
        assert_eq!(on("Morning Show"), ["Morning Show", "FM 4", ""]);
        assert_eq!(on_air(song.clone(), Some("Muse - Uprising"), Some("art".into())).cover_art.as_deref(), Some("art"));
    }

    /// A station without a logo wears a tile that stays its own; its row says where it is from.
    #[test]
    fn a_station_always_has_a_cover_and_a_site() {
        let station = RadioStation { name: "FM 4".into(), stream_url: "http://user:pw@fm4.example:8000/live".into(), ..Default::default() };
        let tile = station.song().cover_art.unwrap();
        assert!(tile.strip_prefix(STATION_TILE).unwrap().parse::<u32>().unwrap() < STATION_TILES);
        assert_eq!(station.song().cover_art.as_deref(), Some(tile.as_str()));
        assert_eq!(RadioStation { cover_art: Some("ra-1".into()), ..station.clone() }.song().cover_art.as_deref(), Some("ra-1"));
        assert_eq!(RadioStation { cover_art: Some(String::new()), ..station.clone() }.song().cover_art, Some(tile), "Navidrome sends an empty one for none");
        assert_eq!(station.site(), "fm4.example:8000");
        assert_eq!(RadioStation { home_page_url: Some("https://www.fm4.example/home".into()), ..station }.site(), "fm4.example");
    }

    /// The ids servers give, octo-fiesta's providers' and every other server's own.
    #[test]
    fn provider_ids_are_octo_fiestas_and_no_other_servers() {
        let provider = [
            "ext-deezer-song-7",
            "pl-deezer-123456",
            "pl-qobuz-1578664",
            "pl-squidwtf-tidal-playlist-123",
            "pl-tidal-0dfc3b10-fbdb-4419-bf54-11b90051fa6c",
            "pl-yandex-f3063016-5636-454e-916e-00a756e9b25d",
            "pl-applemusic-pl.f4d106fed2bd41149aaacabb233eb5eb",
        ];
        let own = [
            // gonic: `pl-` and the base64url of `<user id>/<file>`, which starts with a capital.
            "pl-Mi8xNzk2NjUxNjMzNjc2LTE3OTY2NTE2MzM2NzYubTN1",
            "pl-MTAvbXkgbGlzdC5tM3U=",
            "pl-MS8-Pj5-fn4_Lm0zdQ==",
            "al-12",
            "ar-3",
            "tr-40",
            // Navidrome: a playlist, its cover, and an older version's cover of a UUID playlist.
            "vpF9RQkDvQJicUQFTYlOJS",
            "pl-vpF9RQkDvQJicUQFTYlOJS_697738a2",
            "pl-abcdefab-1234-4321-9876-0123456789ab_65f0",
            // Numeric and UUID ids (Airsonic, Supysonic, LMS).
            "42",
            "0dfc3b10-fbdb-4419-bf54-11b90051fa6c",
            // Not octo-fiesta's shape.
            "pl-123456",
            "pl-deezer-",
            "pl-",
            "",
        ];
        for id in provider {
            assert!(is_provider_id(id), "{id}");
        }
        for id in own {
            assert!(!is_provider_id(id), "{id}");
        }

        for (id, zero) in [("pl-deezer-123", None), ("pl-123", Some(0))] {
            let count = |song_count| Playlist { id: id.into(), song_count, ..Default::default() }.known_song_count();
            assert_eq!([count(None), count(Some(0)), count(Some(3))], [None, zero, Some(3)], "{id}");
        }
    }

    #[test]
    fn explicit_status_reads_and_keeps_the_servers_words() {
        for (wire, status) in [(r#""explicit""#, ExplicitStatus::Explicit), (r#""clean""#, ExplicitStatus::Clean), (r#""""#, ExplicitStatus::Unmarked), ("null", ExplicitStatus::Unmarked)] {
            let song: Song = serde_json::from_str(&format!(r#"{{"id":"1","explicitStatus":{wire}}}"#)).unwrap();
            assert_eq!(song.explicit_status, status, "{wire}");
            let kept: Song = serde_json::from_str(&serde_json::to_string(&song).unwrap()).unwrap();
            assert_eq!(kept.explicit_status, status, "{wire} stored and read back");
        }
    }

    /// A song of the profile's own source is stored as before; another source's keeps its source.
    #[test]
    fn a_song_keeps_its_source_when_it_has_another() {
        let own = Song { id: "1".into(), ..Default::default() };
        assert!(!serde_json::to_string(&own).unwrap().contains("source"));
        let other = Song { source: Some("yt".into()), ..own };
        assert_eq!(serde_json::from_str::<Song>(&serde_json::to_string(&other).unwrap()).unwrap().source.as_deref(), Some("yt"));
    }

    #[test]
    fn an_album_comes_out_on_its_original_release_date() {
        let date = |year, month, day| Some(ReleaseDate { year, month, day });
        for (wire, released) in [
            (r#""releaseDate":{"year":2011,"month":5,"day":2},"originalReleaseDate":{"year":1997,"month":9}"#, date(1997, Some(9), None)),
            (r#""releaseDate":{"year":2011,"month":5,"day":2},"originalReleaseDate":{}"#, date(2011, Some(5), Some(2))),
            (r#""releaseDate":{"month":5}"#, None),
            (r#""year":2011"#, None),
        ] {
            let album: Album = serde_json::from_str(&format!(r#"{{"id":"1",{wire}}}"#)).unwrap();
            assert_eq!(album.released(), released, "{wire}");
            let kept: Album = serde_json::from_str(&serde_json::to_string(&album).unwrap()).unwrap();
            assert_eq!(kept, album, "{wire} stored and read back");
        }
        let album = |year, release_date, original_release_date| Album { year, release_date, original_release_date, ..Default::default() };
        assert_eq!(album(2026, date(2026, Some(5), Some(2)), date(1973, Some(3), Some(1))).released_day(), 19730301, "reissue keeps original date");
        assert_eq!(album(2026, date(2026, Some(5), Some(2)), date(2026, None, None)).released_day(), 20260502, "same-year original inherits month and day");
        assert_eq!(album(2026, date(2026, Some(5), Some(2)), date(2026, Some(5), None)).released_day(), 20260502, "same-month original inherits day");
        assert_eq!(album(2026, date(2026, Some(11), Some(20)), date(2026, Some(2), None)).released_day(), 20260200, "same-year reissue keeps original month");
        assert_eq!(album(2026, date(2026, Some(5), Some(2)), date(2026, Some(0), Some(0))).released_day(), 20260502, "a month and day of 0 are missing");
        assert_eq!(album(2026, None, None).released_day(), 20260000, "falls back to year");
        assert_eq!(album(0, None, None).released_day(), 0, "undated is zero");
    }

    /// gonic sends `"releaseTypes":[""]` for an album without the tag.
    #[test]
    fn blank_release_types_and_moods_are_dropped() {
        for (wire, kept) in [
            (r#""releaseTypes":[""],"moods":[""]"#, &[][..]),
            (r#""releaseTypes":[" ","EP"],"moods":["","EP"]"#, &["EP"][..]),
            (r#""releaseTypes":null,"moods":null"#, &[][..]),
        ] {
            let album: Album = serde_json::from_str(&format!(r#"{{"id":"1",{wire}}}"#)).unwrap();
            assert_eq!(album.release_types, kept, "{wire}");
            assert_eq!(album.moods, kept, "{wire}");
            let song: Song = serde_json::from_str(&format!(r#"{{"id":"1",{wire}}}"#)).unwrap();
            assert_eq!(song.moods, kept, "{wire}");
        }
    }

    #[test]
    fn album_name_accepts_legacy_aliases_alongside_name() {
        for (wire, expected) in [
            (r#""album":"Forget and Remember","title":"Forget and Remember","name":"Forget and Remember""#, "Forget and Remember"),
            (r#""name":"Primary","title":"Secondary","album":"Tertiary""#, "Primary"),
            (r#""name":"","title":"From title","album":"From album""#, "From title"),
            (r#""title":"Only title""#, "Only title"),
            (r#""album":"Only album""#, "Only album"),
            (r#""title":"","album":"From album""#, "From album"),
            (r#""title":null,"album":"From album""#, "From album"),
        ] {
            let album: Album = serde_json::from_str(&format!(r#"{{"id":"al1","artist":"Comfort Fit","year":2005,{wire}}}"#)).unwrap();
            assert_eq!(album.name, expected, "{wire}");
            assert_eq!(album.subtitle, "Comfort Fit · 2005", "{wire}");
            let stored = serde_json::to_string(&album).unwrap();
            let kept: Album = serde_json::from_str(&stored).unwrap();
            assert_eq!(kept, album, "{wire} stored and read back");
        }
    }

    #[test]
    fn with_file_replaces_transcoded_copy_and_keeps_untouched_original() {
        let flac = Song {
            id: "s1".into(),
            suffix: "flac".into(),
            content_type: "audio/flac".into(),
            bit_rate: 950,
            size: 25_000_000,
            sampling_rate: 44_100,
            bit_depth: 16,
            channel_count: 2,
            ..Default::default()
        };
        let opus = FileQuality {
            suffix: "opus".into(),
            content_type: "audio/opus".into(),
            bit_rate: 128,
            size: 3_200_000,
            sampling_rate: 48_000,
            bit_depth: 0,
            channel_count: 2,
        };
        let transcoded = flac.clone().with_file(opus.clone());
        assert_eq!(transcoded.file_quality(), opus, "transcoded download replaces all file facts including bit depth");

        let same = FileQuality {
            suffix: "flac".into(),
            content_type: "audio/flac".into(),
            bit_rate: 1000,
            size: 25_000_000,
            sampling_rate: 44_100,
            bit_depth: 16,
            channel_count: 2,
        };
        assert_eq!(flac.clone().with_file(same).bit_rate, 950, "untouched original keeps server bitrate");

        let unsized_original = FileQuality {
            suffix: "flac".into(),
            content_type: "audio/flac".into(),
            bit_rate: 0,
            size: 0,
            sampling_rate: 44_100,
            bit_depth: 16,
            channel_count: 2,
        };
        let kept = flac.clone().with_file(unsized_original);
        assert_eq!((kept.bit_rate, kept.size), (950, 25_000_000), "unsized untranscoded stream preserves server bitrate and size");

        let unsized_transcode = FileQuality { size: 0, ..opus };
        let streamed = flac.clone().with_file(unsized_transcode);
        assert_eq!((streamed.suffix.as_str(), streamed.bit_rate, streamed.size, streamed.bit_depth), ("opus", 128, 0, 0), "unsized transcode drops original size and bit depth");

        let mp3_320 = Song {
            id: "s2".into(),
            suffix: "mp3".into(),
            content_type: "audio/mpeg".into(),
            bit_rate: 320,
            size: 8_000_000,
            sampling_rate: 44_100,
            bit_depth: 0,
            channel_count: 2,
            ..Default::default()
        };
        let mp3_128 = FileQuality {
            suffix: "mp3".into(),
            content_type: "audio/mpeg".into(),
            bit_rate: 128,
            size: 3_200_000,
            sampling_rate: 44_100,
            bit_depth: 0,
            channel_count: 2,
        };
        assert_eq!(mp3_320.with_file(mp3_128.clone()).file_quality(), mp3_128, "same-codec lower-bitrate transcode replaces facts");
    }
}
