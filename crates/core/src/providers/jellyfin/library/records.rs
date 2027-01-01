//! Jellyfin item metadata, including the time and audio units the players expect.

use nori_jellyfin::Item;

use crate::{Album, Artist, ArtistRef, LyricWord, Lyrics, Playlist, ReleaseDate, ReplayGain, Song};
use crate::order::Arrange;

fn cover(item: &Item) -> Option<String> {
    // Keep the image tag in the cache key so replacing a cover at the same
    // Jellyfin item ID also replaces the picture on each device.
    let (id, tag) = if let Some(tag) = item.image_tags.as_ref().and_then(|tags| tags.primary.as_deref()) {
        (&item.id, Some(tag))
    } else if let Some(parent) = &item.parent_primary_image_item_id {
        (parent, item.parent_primary_image_tag.as_deref())
    } else {
        (item.album_id.as_ref()?, Some(item.album_primary_image_tag.as_deref()?))
    };
    if id.is_empty() || id.contains([':', crate::ItemKey::SOURCE_MARK]) {
        return None;
    }
    let tag = tag.filter(|t| !t.is_empty() && !t.contains([crate::ItemKey::SOURCE_MARK, '/']));
    Some(tag.map_or_else(|| id.clone(), |t| format!("{id}:{t}")))
}

fn seconds(item: &Item) -> u32 {
    (item.run_time_ticks.unwrap_or_default().saturating_add(5_000_000) / 10_000_000).min(u32::MAX as u64) as u32
}

fn released(iso: &str) -> Option<ReleaseDate> {
    let (year, rest) = iso.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    // Unknown dates may come back as .NET's DateTime.MinValue.
    let year = year.parse().ok().filter(|&y| y > 1)?;
    let month = month.parse().ok().filter(|m| (1..=12).contains(m));
    let day = day.get(..2)?.parse().ok().filter(|d| (1..=31).contains(d));
    Some(ReleaseDate { year, month, day })
}

pub(super) fn song(item: Item) -> Song {
    let cover_art = cover(&item);
    let duration = seconds(&item);
    let artists: Vec<_> = item.artist_items.unwrap_or_default().into_iter().map(|a| ArtistRef { id: a.id, name: a.name }).collect();
    let artist = match item.artists {
        Some(list) if !list.is_empty() => list.join(", "),
        _ if !artists.is_empty() => artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "),
        _ => item.album_artist.unwrap_or_default(),
    };
    let artist_id = artists.first().map(|a| a.id.clone()).or_else(|| item.album_artists?.into_iter().next().map(|a| a.id));
    let user = item.user_data.unwrap_or_default();
    let genres = item.genres.unwrap_or_default();
    let media = item.media_sources.unwrap_or_default().into_iter().next().unwrap_or_default();
    let stream = media.media_streams.unwrap_or_default().into_iter().find(|s| s.kind == "Audio");
    let audio = stream.as_ref();
    let suffix = item.container.unwrap_or_default().to_ascii_lowercase();
    let content_type = match suffix.as_str() {
        "" => String::new(),
        "mp3" => "audio/mpeg".into(),
        "m4a" => "audio/mp4".into(),
        "oga" => "audio/ogg".into(),
        other => format!("audio/{other}"),
    };
    let replay_gain = (item.normalization_gain.is_some() || item.album_normalization_gain.is_some()).then_some(ReplayGain {
        track_gain: item.normalization_gain, album_gain: item.album_normalization_gain, ..Default::default()
    });
    Song {
        id: item.id, title: item.name, artist, artist_id, artists, album: item.album.unwrap_or_default(), album_id: item.album_id,
        duration, track: item.index_number.unwrap_or_default(), disc_number: item.parent_index_number.unwrap_or_default(),
        year: item.production_year.unwrap_or_default(), cover_art, created: item.date_created,
        starred: user.is_favorite, play_count: user.play_count, played: user.last_played_date,
        music_brainz_id: item.provider_ids.and_then(|ids| ids.music_brainz_track),
        genre: genres.first().cloned(), genres, suffix, content_type, path: item.path, replay_gain,
        size: media.size.unwrap_or_default(), bit_rate: audio.and_then(|s| s.bit_rate).or(media.bitrate).unwrap_or_default() / 1000,
        sampling_rate: audio.and_then(|s| s.sample_rate).unwrap_or_default(), bit_depth: audio.and_then(|s| s.bit_depth).unwrap_or_default(),
        channel_count: audio.and_then(|s| s.channels).unwrap_or_default(), ..Default::default()
    }.dressed()
}

pub(super) fn album(item: Item) -> Album {
    let cover_art = cover(&item);
    let duration = seconds(&item);
    let user = item.user_data.unwrap_or_default();
    let artists = item.album_artists.or(item.artist_items).unwrap_or_default();
    let artist = item.album_artist.filter(|s| !s.is_empty()).unwrap_or_else(|| artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "));
    let release_date = item.premiere_date.as_deref().and_then(released);
    Album {
        id: item.id, name: item.name, artist, artist_id: artists.into_iter().next().map(|a| a.id), cover_art,
        duration, song_count: item.song_count.or(item.child_count).unwrap_or_default(),
        year: item.production_year.or_else(|| release_date.map(|d| d.year)).unwrap_or_default(), release_date,
        music_brainz_id: item.provider_ids.and_then(|ids| ids.music_brainz_album),
        genre: item.genres.and_then(|g| g.into_iter().next()), created: item.date_created,
        starred: user.is_favorite, play_count: user.play_count, ..Default::default()
    }.dressed()
}

pub(super) fn artist(item: Item) -> Artist {
    let cover_art = cover(&item);
    Artist { id: item.id, name: item.name, cover_art, album_count: item.album_count, starred: item.user_data.is_some_and(|u| u.is_favorite), ..Default::default() }
}

pub(super) fn playlist(item: Item) -> Playlist {
    let cover_art = cover(&item);
    let duration = seconds(&item);
    Playlist {
        id: item.id, name: item.name, cover_art, duration, song_count: item.child_count, comment: item.overview,
        starred: item.user_data.map(|u| u.is_favorite), ..Default::default()
    }
}

pub(super) fn lyrics(dto: nori_jellyfin::Lyrics) -> Lyrics {
    let offset = dto.metadata.as_ref().and_then(|m| m.offset).unwrap_or(0);
    let ms = |ticks: i64| (ticks.saturating_sub(offset) / 10_000).clamp(0, 86_400_000);
    let synced = dto.metadata.and_then(|m| m.is_synced).unwrap_or_else(|| dto.lyrics.iter().any(|line| line.start.is_some()));
    let mut lines = dto.lyrics;
    if synced {
        // Match from_lines' order even when only one of two simultaneous
        // lines has cues. It omits blank lines from timed lyrics.
        lines.retain(|line| !line.text.trim().is_empty());
        lines.arrange_by_key(|line| ms(line.start.unwrap_or_default()));
    }
    let (lines, cues): (Vec<_>, Vec<_>) = lines.into_iter().map(|line| ((ms(line.start.unwrap_or_default()), line.text), line.cues)).unzip();
    let mut lyrics = nori_lyrics::formats::from_lines(synced, lines);
    if lyrics.synced {
        // Jellyfin's positions, like nori's, count UTF-16 code units and exclude the end.
        for (line, words) in lyrics.lines.iter_mut().zip(cues) {
            let Some(words) = words else { continue };
            let len = line.text.encode_utf16().count() as u32;
            for (i, word) in words.iter().enumerate() {
                let start_ms = ms(word.start);
                let end_ms = word.end.or_else(|| words.get(i + 1).map(|w| w.start)).map_or(line.end_ms, ms);
                let end = word.end_position.min(len);
                if word.position < end && start_ms < end_ms {
                    line.words.push(LyricWord { start: word.position, end, start_ms, end_ms });
                    lyrics.word_timed = true;
                }
            }
        }
    }
    lyrics
}
