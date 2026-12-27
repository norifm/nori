//! What a scan reads of a music file, through symphonia's readers (the engine's, plus the ID3v2, ID3v1
//! and APE tag readers on a probe of this module's own): its tags, its audio's rate, channels and
//! length, whether it holds a picture, and a fingerprint of its audio. A file with no audio nori
//! decodes is left out.

use std::sync::OnceLock;

use nori_model::{ReleaseDate, ReplayGain};
use nori_player::decode::Codec;
use serde::{Deserialize, Serialize};
use symphonia::core::codecs::audio::well_known::{CODEC_ID_OPUS, CODEC_ID_PCM_F32LE, CODEC_ID_PCM_S16LE, CODEC_ID_PCM_S24LE, CODEC_ID_PCM_S32LE, CODEC_ID_PCM_U8};
use symphonia::core::formats::probe::{Hint, Probe};
use symphonia::core::formats::{Attachment, FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::{MetadataOptions, MetadataRevision, RawTag, RawValue, StandardTag, StandardVisualKey, Visual};
use symphonia_metadata::{ape::ApeReader, id3v1::Id3v1Reader, id3v2::Id3v2Reader};

use crate::Fnv;

/// The tags of a music file and the facts of its audio, as a scan keeps them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tags {
    pub title: Option<String>,
    /// Each artist credited, in order.
    pub artists: Vec<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub year: Option<u32>,
    pub release_date: Option<ReleaseDate>,
    pub original_release_date: Option<ReleaseDate>,
    /// The first genre.
    pub genre: Option<String>,
    /// Every genre, each tag's split at `;`, the first one's case kept for each.
    pub genres: Vec<String>,
    pub grouping: Option<String>,
    pub moods: Vec<String>,
    pub release_types: Vec<String>,
    /// Tagged as part of a compilation.
    pub compilation: bool,
    pub gain: Option<ReplayGain>,
    /// The MusicBrainz recording.
    pub recording: Option<String>,
    pub bpm: Option<u32>,
    pub comment: Option<String>,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u32,
    pub bit_depth: Option<u32>,
    /// It holds a picture ([`picture`]).
    pub picture: bool,
}

impl Tags {
    /// Older scans could keep the original year in `year` even with a separate release date.
    pub(crate) fn display_year(&self) -> Option<u32> {
        self.release_date.map(|date| date.year).or(self.year)
    }
}

/// What a scan read of a music file.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    pub tags: Tags,
    /// A hash of its first audio packets and its audio's facts: the same for the same audio whatever its
    /// tags, name or folder, so a song is known again after it moved ([`crate::scan::rematch`]).
    pub fingerprint: u64,
}

/// Why a file was left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Left {
    /// No container nori reads, or a broken one.
    Unread,
    /// No audio track, or one in a codec nori does not decode.
    NotPlayable,
}

/// Bytes of audio packets the fingerprint hashes: a few seconds of any codec.
const FINGERPRINT_BYTES: usize = 128 << 10;

/// The probe: the engine's container readers and the tag readers around them. Global: it is fixed
/// once made and symphonia's own is kept the same way.
fn probe() -> &'static Probe {
    static PROBE: OnceLock<Probe> = OnceLock::new();
    PROBE.get_or_init(|| {
        let mut p = Probe::new();
        symphonia::default::register_enabled_formats(&mut p);
        p.register_metadata::<Id3v2Reader<'_>>();
        p.register_metadata::<Id3v1Reader<'_>>();
        p.register_metadata::<ApeReader<'_>>();
        p
    })
}

fn open(source: Box<dyn MediaSource>, extension: &str) -> Result<Box<dyn FormatReader>, Left> {
    let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    probe().probe(&hint, mss, FormatOptions::default(), MetadataOptions::default()).map_err(|_| Left::Unread)
}

/// Whether nori decodes a track of `codec`: by its own decoders, or as WAV's PCM.
fn decoded(codec: symphonia::core::codecs::audio::AudioCodecId) -> bool {
    Codec::of(codec).is_some() || [CODEC_ID_PCM_U8, CODEC_ID_PCM_S16LE, CODEC_ID_PCM_S24LE, CODEC_ID_PCM_S32LE, CODEC_ID_PCM_F32LE].contains(&codec)
}

/// Reads the file in `source`, whose extension is `extension`.
pub fn read(source: Box<dyn MediaSource>, extension: &str) -> Result<Read, Left> {
    let mut reader = open(source, extension)?;
    let track = reader.default_track(TrackType::Audio).ok_or(Left::NotPlayable)?;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or(Left::NotPlayable)?;
    if !decoded(params.codec) {
        return Err(Left::NotPlayable);
    }
    let (id, sample_rate) = (track.id, params.sample_rate.filter(|rate| *rate > 0).ok_or(Left::NotPlayable)?);
    let channels = params.channels.as_ref().map_or(0, |c| c.count() as u32);
    let bit_depth = params.bits_per_sample.or(params.bits_per_coded_sample);
    let mut fingerprint = Fnv::default();
    fingerprint.add(params.codec.to_string().as_bytes());
    fingerprint.add(&sample_rate.to_le_bytes());
    fingerprint.add(&channels.to_le_bytes());
    let stated_ms = match (track.num_frames, track.time_base, track.duration) {
        (Some(frames), _, _) => Some(frames * 1000 / sample_rate as u64),
        (None, Some(base), Some(d)) => base.calc_duration(d).map(|t| t.as_millis().max(0) as u64),
        _ => None,
    };
    let base = track.time_base;
    let opus = params.codec == CODEC_ID_OPUS;
    let mut tags = Tags { sample_rate, channels, bit_depth, ..Tags::default() };
    while let Some(revision) = reader.metadata().pop() {
        take(&mut tags, &revision, opus);
    }
    if let Some(revision) = reader.metadata().current() {
        take(&mut tags, revision, opus);
    }
    tags.year = tags.display_year();
    tags.picture |= reader.attachments().iter().any(|a| image_of(a).is_some());
    // The fingerprint's packets, and with no length stated, every packet's length added up.
    let (mut hashed, mut ticks) = (0, 0u64);
    while hashed < FINGERPRINT_BYTES || stated_ms.is_none() {
        let Ok(Some(packet)) = reader.next_packet() else { break };
        if packet.track_id != id {
            continue;
        }
        if hashed < FINGERPRINT_BYTES {
            fingerprint.add(&packet.data);
            hashed += packet.data.len();
        }
        ticks += packet.dur.get();
    }
    if hashed == 0 {
        return Err(Left::NotPlayable);
    }
    tags.duration_ms = stated_ms.unwrap_or_else(|| base.and_then(|b| b.calc_duration(ticks.into())).map_or(0, |t| t.as_millis().max(0) as u64));
    Ok(Read { tags, fingerprint: fingerprint.0 })
}

/// The picture in the file in `source`: its front cover, else the first it holds; None without one.
pub fn picture(source: Box<dyn MediaSource>, extension: &str) -> Option<Vec<u8>> {
    let mut reader = open(source, extension).ok()?;
    let mut visuals: Vec<Visual> = Vec::new();
    while let Some(revision) = reader.metadata().pop() {
        visuals.extend(revision.media.visuals);
    }
    if let Some(revision) = reader.metadata().current() {
        visuals.extend(revision.media.visuals.iter().cloned());
    }
    let front = visuals.iter().position(|v| v.usage == Some(StandardVisualKey::FrontCover)).unwrap_or(0);
    match visuals.into_iter().nth(front) {
        Some(v) => Some(v.data.into_vec()),
        None => reader.attachments().iter().find_map(image_of).map(<[u8]>::to_vec),
    }
}

/// The picture a container attaches (a Matroska file's cover).
fn image_of(a: &Attachment) -> Option<&[u8]> {
    match a {
        Attachment::File(f) if f.media_type.as_deref().is_some_and(|t| t.starts_with("image/")) => Some(&f.data),
        _ => None,
    }
}

/// `tags` with what `revision` says; a later revision's tag stands over an earlier one's.
fn take(tags: &mut Tags, revision: &MetadataRevision, opus: bool) {
    let text = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    let mut artists = Vec::new();
    let (mut r128_track, mut r128_album) = (None, None);
    for tag in &revision.media.tags {
        let Some(std) = &tag.std else {
            if opus && tag.raw.key.eq_ignore_ascii_case("R128_TRACK_GAIN") {
                r128_track = r128_db(&tag.raw.value);
            } else if opus && tag.raw.key.eq_ignore_ascii_case("R128_ALBUM_GAIN") {
                r128_album = r128_db(&tag.raw.value);
            } else if let Some(id) = ufid_recording(&tag.raw) {
                tags.recording = Some(id);
            }
            continue;
        };
        match std {
            StandardTag::TrackTitle(s) => tags.title = text(s).or(tags.title.take()),
            StandardTag::Artist(s) => artists.extend(text(s)),
            StandardTag::AlbumArtist(s) => tags.album_artist = text(s).or(tags.album_artist.take()),
            StandardTag::Album(s) => tags.album = text(s).or(tags.album.take()),
            StandardTag::TrackNumber(n) => tags.track = Some(*n as u32),
            StandardTag::DiscNumber(n) => tags.disc = Some(*n as u32),
            StandardTag::RecordingYear(y) | StandardTag::ReleaseYear(y) if *y > 0 => {
                take_date(&mut tags.release_date, ReleaseDate { year: *y as u32, month: None, day: None });
            }
            StandardTag::OriginalReleaseYear(y) if *y > 0 => {
                let y = *y as u32;
                // Only an explicit original year is a fallback when no release date is tagged.
                tags.year.get_or_insert(y);
                take_date(&mut tags.original_release_date, ReleaseDate { year: y, month: None, day: None });
            }
            StandardTag::RecordingDate(s) | StandardTag::ReleaseDate(s) => {
                if let Some(d) = date_of(s) {
                    take_date(&mut tags.release_date, d);
                }
            }
            StandardTag::OriginalReleaseDate(s) => {
                if let Some(d) = date_of(s) {
                    take_date(&mut tags.original_release_date, d);
                }
            }
            StandardTag::Genre(s) => {
                for part in s.split(';') {
                    if let Some(g) = text(part) {
                        if !tags.genres.iter().any(|x| x.eq_ignore_ascii_case(&g)) {
                            tags.genres.push(g);
                        }
                    }
                }
                tags.genre = tags.genres.first().cloned();
            }
            StandardTag::Grouping(s) => tags.grouping = tags.grouping.take().or_else(|| text(s)),
            StandardTag::Mood(s) => {
                for part in s.split([';', ',']) {
                    if let Some(m) = text(part) {
                        if !tags.moods.iter().any(|x| x.eq_ignore_ascii_case(&m)) {
                            tags.moods.push(m);
                        }
                    }
                }
            }
            StandardTag::MusicBrainzReleaseType(s) => {
                for part in s.split([';', '/']) {
                    if let Some(r) = text(part) {
                        if !tags.release_types.iter().any(|x| x.eq_ignore_ascii_case(&r)) {
                            tags.release_types.push(r);
                        }
                    }
                }
            }
            StandardTag::CompilationFlag(on) => tags.compilation = *on,
            StandardTag::ReplayGainTrackGain(s) => gain(tags).track_gain = decibels(s),
            StandardTag::ReplayGainTrackPeak(s) => gain(tags).track_peak = decibels(s),
            StandardTag::ReplayGainAlbumGain(s) => gain(tags).album_gain = decibels(s),
            StandardTag::ReplayGainAlbumPeak(s) => gain(tags).album_peak = decibels(s),
            StandardTag::MusicBrainzRecordingId(s) => tags.recording = text(s),
            // MusicBrainz Picard writes the recording's id under the key symphonia reads as the track's
            // (Vorbis and APE `MUSICBRAINZ_TRACKID`, iTunes `MusicBrainz Track Id`).
            StandardTag::MusicBrainzTrackId(s) => tags.recording = tags.recording.take().or_else(|| text(s)),
            StandardTag::Bpm(n) => tags.bpm = Some(*n as u32),
            StandardTag::Comment(s) => tags.comment = tags.comment.take().or_else(|| text(s)),
            _ => {}
        }
    }
    // Explicit ReplayGain wins for each field, in either comment order.
    if let Some(db) = r128_track {
        gain(tags).track_gain.get_or_insert(db);
    }
    if let Some(db) = r128_album {
        gain(tags).album_gain.get_or_insert(db);
    }
    if !artists.is_empty() {
        artists.dedup();
        tags.artists = artists;
    }
    tags.picture |= !revision.media.visuals.is_empty();
}

/// The MusicBrainz recording an ID3 `UFID` frame of MusicBrainz's names, where Picard writes it in an MP3;
/// None for another tag.
fn ufid_recording(raw: &RawTag) -> Option<String> {
    let owner = raw.sub_fields.as_deref()?.iter().find(|f| f.field == "OWNER")?;
    let musicbrainz = matches!(&owner.value, RawValue::String(o) if o.as_str() == "http://musicbrainz.org");
    let RawValue::Binary(id) = &raw.value else { return None };
    let id = std::str::from_utf8(id).ok()?.trim();
    (raw.key == "UFID" && musicbrainz && !id.is_empty()).then(|| id.to_string())
}

fn gain(tags: &mut Tags) -> &mut ReplayGain {
    tags.gain.get_or_insert_with(ReplayGain::default)
}

/// RFC 7845 §5.2.1: signed Q7.8 dB at -23 LUFS, shifted to ReplayGain's -18 LUFS.
/// The decoder already applies the separate OpusHead output gain.
fn r128_db(value: &RawValue) -> Option<f32> {
    let RawValue::String(s) = value else { return None };
    if s.len() > 6 {
        return None;
    }
    Some(f32::from(s.parse::<i16>().ok()?) / 256.0 + 5.0)
}

/// A ReplayGain value as tagged ("-6.20 dB", "0.988"); None for one that is no number.
fn decibels(s: &str) -> Option<f32> {
    s.trim().trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace()).trim().parse().ok()
}

/// Keeps the date read first, as the year is, or `next` where it says the same date more exactly.
fn take_date(slot: &mut Option<ReleaseDate>, next: ReleaseDate) {
    let exacter = |cur: ReleaseDate| cur.year == next.year && (cur.month.is_none() || cur.month == next.month && cur.day.is_none());
    if slot.is_none_or(exacter) {
        *slot = Some(next);
    }
}

/// Parses an ISO-like tagged date ("1997-05-21", "1997-05", "1997", "1997-05-21T12:00:00Z").
fn date_of(s: &str) -> Option<ReleaseDate> {
    let s = s.trim();
    let digits = |t: &str| t.chars().take_while(char::is_ascii_digit).collect::<String>();
    let y = digits(s);
    let year: u32 = (y.len() == 4).then(|| y.parse().ok()).flatten().filter(|&y| y > 0)?;
    let rest = &s[4..];
    let (month, day) = match rest.as_bytes().first() {
        Some(b'-' | b'/') => {
            let after_y = &rest[1..];
            let m_str = digits(after_y);
            let month = (1..=2).contains(&m_str.len()).then(|| m_str.parse::<u8>().ok()).flatten().filter(|&m| (1..=12).contains(&m));
            let day = month.and_then(|_| {
                let after_m = &after_y[m_str.len()..];
                matches!(after_m.as_bytes().first(), Some(b'-' | b'/')).then(|| {
                    let d_str = digits(&after_m[1..]);
                    (1..=2).contains(&d_str.len()).then(|| d_str.parse::<u8>().ok()).flatten().filter(|&d| (1..=31).contains(&d))
                })?
            });
            (month, day)
        }
        _ => (None, None),
    };
    Some(ReleaseDate { year, month, day })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::flac;
    use std::io::Cursor;

    fn read_flac(bytes: Vec<u8>) -> Result<Read, Left> {
        read(Box::new(Cursor::new(bytes)), "flac")
    }

    /// One silent Opus packet, with a +2 dB output gain in OpusHead.
    fn opus_gain(comments: &[&str]) -> Option<ReplayGain> {
        use symphonia::core::{checksum::Crc32, io::Monitor};

        let mut file = Vec::new();
        let mut page = |sequence: u32, flags: u8, granule: u64, packet: &[u8]| {
            assert!(packet.len() < 255);
            let mut bytes = b"OggS\0".to_vec();
            bytes.push(flags);
            bytes.extend(granule.to_le_bytes());
            bytes.extend(1u32.to_le_bytes());
            bytes.extend(sequence.to_le_bytes());
            bytes.extend([0, 0, 0, 0, 1, packet.len() as u8]);
            bytes.extend(packet);
            let mut crc = Crc32::new(0);
            crc.process_buf_bytes(&bytes);
            bytes[22..26].copy_from_slice(&crc.crc().to_le_bytes());
            file.extend(bytes);
        };
        let mut tags = b"OpusTags\0\0\0\0".to_vec();
        tags.extend((comments.len() as u32).to_le_bytes());
        for comment in comments {
            tags.extend((comment.len() as u32).to_le_bytes());
            tags.extend(comment.as_bytes());
        }
        page(0, 2, 0, b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\x02\0");
        page(1, 0, 0, &tags);
        page(2, 4, 960, b"\xf8\xff\xfe");
        read(Box::new(Cursor::new(file)), "ogg").unwrap().tags.gain
    }

    #[test]
    fn opus_r128_fills_missing_replay_gain_per_field() {
        let track = "R128_TRACK_GAIN=-2432";
        let album = "r128_album_gain=-1792";
        assert_eq!(opus_gain(&[track, album]), Some(ReplayGain { track_gain: Some(-4.5), album_gain: Some(-2.0), ..Default::default() }));
        assert_eq!(opus_gain(&["R128_TRACK_GAIN=+00128"]), Some(ReplayGain { track_gain: Some(5.5), ..Default::default() }));
        assert_eq!(opus_gain(&[album]), Some(ReplayGain { album_gain: Some(-2.0), ..Default::default() }));
        assert_eq!(
            opus_gain(&["REPLAYGAIN_TRACK_GAIN=-7.25 dB", track, album, "REPLAYGAIN_TRACK_PEAK=0.875"]),
            Some(ReplayGain { track_gain: Some(-7.25), album_gain: Some(-2.0), track_peak: Some(0.875), ..Default::default() })
        );
        assert_eq!(opus_gain(&[album, "REPLAYGAIN_ALBUM_GAIN=-3.25 dB"]), Some(ReplayGain { album_gain: Some(-3.25), ..Default::default() }));
        assert_eq!(opus_gain(&[track, "REPLAYGAIN_TRACK_GAIN=bad"]), Some(ReplayGain { track_gain: Some(-4.5), ..Default::default() }));
        assert_eq!(opus_gain(&["R128_TRACK_GAIN=32768", "R128_ALBUM_GAIN=-1 dB"]), None);
        assert_eq!(opus_gain(&["R128_TRACK_GAIN=0000001", "R128_ALBUM_GAIN= 0"]), None);
        assert_eq!(read_flac(flac(440.0, &[track, album], None)).unwrap().tags.gain, None);
    }

    #[test]
    fn a_flac_file_reads_its_tags_length_and_picture() {
        let comments = ["TITLE=Opening", "ARTIST=Ann", "ARTIST=Bo", "ALBUMARTIST=Ann", "ALBUM=First", "TRACKNUMBER=3", "DISCNUMBER=2", "DATE=1997-05-21", "ORIGINALDATE=1982-11", "GENRE=Jazz; Fusion", "GENRE=jazz", "GENRE=Funk", "GROUPING=Late Night", "MOOD=Relaxed; Atmospheric", "RELEASETYPE=album;live", "COMPILATION=1", "REPLAYGAIN_TRACK_GAIN=-6.20 dB", "REPLAYGAIN_TRACK_PEAK=0.988"];
        let r = read_flac(flac(440.0, &comments, Some(b"\x89PNG"))).unwrap();
        let t = &r.tags;
        assert_eq!((t.title.as_deref(), t.artists.as_slice(), t.album_artist.as_deref(), t.album.as_deref()), (Some("Opening"), &["Ann".to_string(), "Bo".to_string()][..], Some("Ann"), Some("First")));
        assert_eq!((t.track, t.disc, t.year, t.genre.as_deref(), t.compilation), (Some(3), Some(2), Some(1997), Some("Jazz"), true));
        assert_eq!(t.release_date, Some(ReleaseDate { year: 1997, month: Some(5), day: Some(21) }));
        assert_eq!(t.original_release_date, Some(ReleaseDate { year: 1982, month: Some(11), day: None }));
        assert_eq!(t.genres, ["Jazz", "Fusion", "Funk"], "each tag split at ;, each genre once");
        assert_eq!((t.grouping.as_deref(), t.moods.as_slice(), t.release_types.as_slice()), (Some("Late Night"), &["Relaxed".to_string(), "Atmospheric".to_string()][..], &["album".to_string(), "live".to_string()][..]));
        assert_eq!(t.gain.as_ref().map(|g| (g.track_gain, g.track_peak)), Some((Some(-6.2), Some(0.988))));
        assert_eq!((t.duration_ms, t.sample_rate, t.channels, t.picture), (1000, 8000, 2, true));
        assert_eq!(picture(Box::new(Cursor::new(flac(440.0, &[], Some(b"\x89PNG")))), "flac").as_deref(), Some(&b"\x89PNG"[..]));
        assert_eq!(picture(Box::new(Cursor::new(flac(440.0, &[], None))), "flac"), None);
    }

    /// The fingerprint follows the audio alone: the same audio tagged anew keeps it, other audio has its own.
    #[test]
    fn the_fingerprint_is_the_audio_not_the_tags() {
        let a = read_flac(flac(440.0, &["TITLE=One"], None)).unwrap().fingerprint;
        assert_eq!(read_flac(flac(440.0, &["TITLE=Renamed", "ARTIST=Someone"], Some(b"pic"))).unwrap().fingerprint, a);
        assert_ne!(read_flac(flac(660.0, &["TITLE=One"], None)).unwrap().fingerprint, a);
    }

    #[test]
    fn a_file_without_audio_nori_plays_is_left_out() {
        assert_eq!(read(Box::new(Cursor::new(b"not music at all".repeat(100))), "mp3"), Err(Left::Unread));
        let mut wav = nori_player::files::wav(8000, &nori_player::files::sine(8000, 440.0, 0.5, 8000.0));
        // An A-law WAV (format 6): a container nori reads, a codec it does not decode.
        wav[20] = 6;
        assert!(read(Box::new(Cursor::new(wav)), "wav").is_err());
        let r = read(Box::new(Cursor::new(nori_player::files::wav(8000, &nori_player::files::sine(8000, 440.0, 0.5, 8000.0)))), "wav").unwrap();
        assert_eq!((r.tags.duration_ms, r.tags.title), (500, None), "a WAV plays, untagged");
    }

    /// Picard's key for the recording in a FLAC file is MUSICBRAINZ_TRACKID; one tagged as the recording
    /// stands over it.
    #[test]
    fn the_recording_is_read_where_picard_writes_it() {
        let recording = |comments: &[&str]| read_flac(flac(440.0, comments, None)).unwrap().tags.recording;
        assert_eq!(recording(&["MUSICBRAINZ_TRACKID=ab-12"]).as_deref(), Some("ab-12"));
        assert_eq!(recording(&["MUSICBRAINZ_RECORDINGID=cd-34", "MUSICBRAINZ_TRACKID=ab-12"]).as_deref(), Some("cd-34"));
        assert_eq!(recording(&["MUSICBRAINZ_TRACKID=ab-12", "MUSICBRAINZ_RECORDINGID=cd-34"]).as_deref(), Some("cd-34"));
        assert_eq!(recording(&["MUSICBRAINZ_RELEASETRACKID=ef-56"]), None, "a release's track is no recording");
    }

    #[test]
    fn an_mp3s_musicbrainz_ufid_names_its_recording() {
        let ufid = |owner: &str, id: &[u8]| RawTag::new_with_sub_fields("UFID", id, vec![symphonia::core::meta::RawTagSubField::new("OWNER", owner)].into_boxed_slice());
        assert_eq!(ufid_recording(&ufid("http://musicbrainz.org", b"ab-12")).as_deref(), Some("ab-12"));
        assert_eq!(ufid_recording(&ufid("http://www.cddb.com/id3/taginfo1.html", b"ab-12")), None, "another owner's id");
        assert_eq!(ufid_recording(&RawTag::new("TXXX", "ab-12")), None);
    }

    /// The year shown is the release's wherever the original date stands in the file, and a date of another
    /// year never takes the place of the first.
    #[test]
    fn an_original_date_leaves_the_year_and_the_release_date_alone() {
        let d = |year, month, day| Some(ReleaseDate { year, month, day });
        for (comments, year, release, original) in [
            (&["ORIGINALDATE=1982-11", "DATE=1997-05-21"][..], Some(1997), d(1997, Some(5), Some(21)), d(1982, Some(11), None)),
            (&["ORIGINALDATE=1982-11"], None, None, d(1982, Some(11), None)),
            (&["ORIGINALYEAR=1982"], Some(1982), None, d(1982, None, None)),
            (&["DATE=1997-05-21", "ORIGINALYEAR=1982"], Some(1997), d(1997, Some(5), Some(21)), d(1982, None, None)),
            (&["ORIGINALYEAR=1982", "DATE=1997-05-21"], Some(1997), d(1997, Some(5), Some(21)), d(1982, None, None)),
            (&["DATE=1997", "ORIGINALYEAR=1982", "ORIGINALDATE=1982-11-03"], Some(1997), d(1997, None, None), d(1982, Some(11), Some(3))),
            (&["DATE=1997-05-21", "YEAR=1997"], Some(1997), d(1997, Some(5), Some(21)), None),
            (&["YEAR=1973", "DATE=2011-03-04"], Some(1973), d(1973, None, None), None),
        ] {
            let t = read_flac(flac(440.0, comments, None)).unwrap().tags;
            assert_eq!((t.year, t.release_date, t.original_release_date), (year, release, original), "{comments:?}");
        }
    }

    #[test]
    fn tagged_numbers_read_as_numbers() {
        let d = |year, month, day| Some(ReleaseDate { year, month, day });
        assert_eq!([decibels("-6.20 dB"), decibels("+1.5"), decibels("loud")], [Some(-6.2), Some(1.5), None]);
        assert_eq!(
            [date_of("1997-05-21"), date_of("1997-05-21T12:00:00Z"), date_of("1997-05"), date_of("2003"), date_of("2003-13-01"), date_of("97"), date_of("")],
            [d(1997, Some(5), Some(21)), d(1997, Some(5), Some(21)), d(1997, Some(5), None), d(2003, None, None), d(2003, None, None), None, None]
        );
    }
}
