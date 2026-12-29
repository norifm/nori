//! The subset of Jellyfin's JSON responses used for music. A page must actually
//! have its list and count: an incomplete reply must never look like an empty library.

pub mod auth;
pub mod session;

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Items {
    pub items: Vec<Item>,
    pub total_record_count: u32,
    pub start_index: Option<u32>,
}

/// Jellyfin returns BaseItemDto for songs, albums, artists, playlists, genres and folders.
/// Additional fields vary by endpoint and by the fields requested.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Item {
    pub id: String,
    pub name: String,
    #[serde(rename = "Type")]
    pub kind: String,
    pub collection_type: Option<String>,
    pub is_folder: Option<bool>,
    pub sort_name: Option<String>,
    pub image_tags: Option<ImageTags>,
    pub album_primary_image_tag: Option<String>,
    pub parent_primary_image_item_id: Option<String>,
    pub parent_primary_image_tag: Option<String>,
    pub album_id: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub album_artists: Option<Vec<Artist>>,
    pub artists: Option<Vec<String>>,
    pub artist_items: Option<Vec<Artist>>,
    pub user_data: Option<UserData>,
    pub provider_ids: Option<ProviderIds>,
    pub run_time_ticks: Option<u64>,
    pub index_number: Option<u32>,
    pub parent_index_number: Option<u32>,
    pub production_year: Option<u32>,
    pub premiere_date: Option<String>,
    pub date_created: Option<String>,
    pub genres: Option<Vec<String>>,
    pub overview: Option<String>,
    pub path: Option<String>,
    pub container: Option<String>,
    pub media_sources: Option<Vec<MediaSource>>,
    pub normalization_gain: Option<f32>,
    pub album_normalization_gain: Option<f32>,
    pub child_count: Option<u32>,
    pub album_count: Option<u32>,
    pub song_count: Option<u32>,
    pub playlist_item_id: Option<String>,
    pub etag: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Artist {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ImageTags {
    pub primary: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct UserData {
    pub is_favorite: bool,
    pub play_count: u32,
    pub last_played_date: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ProviderIds {
    pub music_brainz_artist: Option<String>,
    pub music_brainz_album: Option<String>,
    pub music_brainz_track: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MediaSource {
    pub size: Option<u64>,
    pub bitrate: Option<u32>,
    pub media_streams: Option<Vec<MediaStream>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MediaStream {
    #[serde(rename = "Type")]
    pub kind: String,
    pub bit_rate: Option<u32>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u32>,
    pub channels: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Lyrics {
    pub metadata: Option<LyricMetadata>,
    pub lyrics: Vec<Line>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct LyricMetadata {
    pub offset: Option<i64>,
    pub is_synced: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Line {
    pub text: String,
    pub start: Option<i64>,
    pub cues: Option<Vec<Cue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Cue {
    pub position: u32,
    pub end_position: u32,
    pub start: i64,
    pub end: Option<i64>,
}

/// Playlists/{id} identifies every entry, including ones hidden in the user's view.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Playlist {
    pub item_ids: Vec<String>,
}
