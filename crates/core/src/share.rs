//! A public link to a song, album or playlist, made by the server it is kept on.

use std::sync::Arc;

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::CoreError;

/// What a share link opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ShareKind {
    Song,
    Album,
    Playlist,
}

/// How long a share link stays open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ShareLasts {
    Day,
    Week,
    Month,
    /// A Subsonic server's own longest default (Navidrome's).
    #[default]
    Year,
}

impl ShareLasts {
    /// Every choice, shortest first, as the share sheet lists them.
    pub const ALL: [ShareLasts; 4] = [ShareLasts::Day, ShareLasts::Week, ShareLasts::Month, ShareLasts::Year];

    fn days(self) -> i64 {
        match self {
            ShareLasts::Day => 1,
            ShareLasts::Week => 7,
            ShareLasts::Month => 30,
            ShareLasts::Year => 365,
        }
    }

    /// When a link made at `now_ms` closes, in ms since the epoch.
    pub fn expires(self, now_ms: i64) -> i64 {
        now_ms + self.days() * 86_400_000
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// A public link to the `kind` `id` of `source` (None: the profile's own), open for `lasts`;
    /// `downloadable` lets whoever opens it download what it shares.
    pub async fn share_link(self: Arc<Self>, source: Option<String>, kind: ShareKind, id: String, lasts: ShareLasts, downloadable: bool) -> NetResult<String> {
        let read = Read::ShareLink { kind, id, expires: lasts.expires(nori_time::unix_ms()), downloadable };
        match self.read_now_in(source, read).await? {
            Page::ShareUrl { v } => Ok(v),
            _ => Err(CoreError::Parse { reason: "The server did not return a share URL".into() }.into()),
        }
    }
}

