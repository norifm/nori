//! Stream targets and cache keys. Caches are keyed by song (its source and id) and quality, never by URL.

use nori_model::ItemKey;

/// JSON and XML API responses may carry an error with HTTP status 200.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn is_stream_error_type(content_type: &str) -> bool {
    let mime = content_type.split(';').next().unwrap_or_default().trim();
    ["application/json", "text/json", "application/xml", "text/xml"].iter().any(|kind| mime.eq_ignore_ascii_case(kind))
}

/// A quality setting: `bit_rate` 0 and an empty `format` mean the original file.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct StreamQuality {
    pub bit_rate: u32,
    pub format: String,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct StreamTarget {
    pub url: String,
    /// The cache key: `<source-qualified song>:<quality>` in the rolling stream cache ([`stream_cache_key`]), `dl:<name>`
    /// for downloads ([`download_key`]).
    pub key: String,
}

/// Where a provider streams a song from, and what its quality is called in a cache key (`192opus`, `0`).
pub struct Stream {
    pub url: String,
    pub quality: String,
}

/// A song to fetch whole into the stream cache ahead of its turn.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Fetch {
    pub id: ItemKey,
    pub url: String,
    pub key: String,
}

/// The rolling cache is shared across profiles. Always include the owning source, even
/// when playing directly from that profile, in the same form as [`ItemKey::text`].
pub fn stream_cache_key(id: &str, owner: &str, quality: &str) -> String {
    format!("{id}{}{owner}:{quality}", ItemKey::SOURCE_MARK)
}

/// The cache key of the download saved under `name`: the name its row keeps (nori-transfers'
/// `Held::name`), the same from the profile that holds it and from a group it is a member of.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn download_key(name: &str) -> String {
    format!("dl:{name}")
}

/// The name of the download cache key `key` is ([`download_key`]); None for a stream cache key.
pub fn download_name_of(key: &str) -> Option<&str> {
    key.strip_prefix("dl:")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_key_gives_its_name_back() {
        assert_eq!(download_key("s1\u{1f}nd2"), "dl:s1\u{1f}nd2");
        assert_eq!(download_name_of("dl:s1\u{1f}nd2"), Some("s1\u{1f}nd2"));
        assert_eq!(download_name_of("s1:192opus"), None);
    }

    #[test]
    fn stream_keys_include_the_owner_at_every_quality() {
        assert_eq!(stream_cache_key("s1", "nd1", "0"), "s1\u{1f}nd1:0");
        assert_eq!(stream_cache_key("s1", "nd2", "0"), "s1\u{1f}nd2:0");
        assert_eq!(stream_cache_key("s1", "nd2", "192opus"), "s1\u{1f}nd2:192opus");
        assert_eq!(stream_cache_key("s1", "nd1", "192opus"), "s1\u{1f}nd1:192opus");
    }
}
