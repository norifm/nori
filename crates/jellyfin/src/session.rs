//! The saved session belongs to one user and one pair of server addresses.

use serde::{Deserialize, Serialize};

/// A device-local login returned by Jellyfin. Profile sync needs the stable
/// account identity even when no player has opened the saved profile.
#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub server: String,
    pub uid: String,
    pub picture_tag: Option<String>,
    pub user: String,
    pub token: String,
    pub device: String,
    pub base: String,
    pub alt: String,
    pub admin: bool,
    pub downloads: bool,
    pub transcode: bool,
    pub playback: bool,
}

impl Session {
    pub fn read(key: &str, url: &str, alt: &str, user: &str) -> Option<Self> {
        // A synced address change must never forward an old login to another host.
        let s: Self = serde_json::from_str(key).ok()?;
        (s.base == base(url) && s.alt == base(alt) && s.user == user.trim()
            && valid(&s.base) && (s.alt.is_empty() || valid(&s.alt))
            && !s.user.is_empty() && !s.uid.is_empty() && !s.server.is_empty()
            && header_value(&s.token) && header_value(&s.device)).then_some(s)
    }

    pub fn account(&self) -> String {
        format!("jellyfin:{}:{}", self.server, self.uid)
    }
}

pub fn base(address: &str) -> String {
    let address = address.trim().trim_end_matches('/');
    if address.is_empty() || address.contains("://") { address.into() } else { format!("https://{address}") }
}

pub fn valid(address: &str) -> bool {
    url::Url::parse(address).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https") && u.host().is_some() && u.username().is_empty()
            && u.password().is_none() && u.query().is_none() && u.fragment().is_none()
    })
}

pub fn header_value(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|c| c.is_ascii_graphic() && !matches!(c, b'"' | b'\\' | b','))
}
