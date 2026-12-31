//! Subsonic request signing and URL building.

use md5::{Digest, Md5};

pub const CLIENT: &str = "nori";

#[derive(Debug, Clone, Default)]
pub struct Server {
    pub base: String,
    /// The credentials including the trailing separator, so one login cannot match a longer key.
    auth: String,
}

fn hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 15) as usize] as char);
    }
    s
}

/// The MD5 of `text`, in lower-case hex.
pub fn md5_hex(text: &str) -> String {
    hex(&Md5::digest(text.as_bytes()))
}

/// Percent-encodes `v` into `out` (RFC 3986 unreserved characters kept).
pub fn encode(out: &mut String, v: &str) {
    const H: &[u8; 16] = b"0123456789ABCDEF";
    for b in v.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => {
                out.push('%');
                out.push(H[(b >> 4) as usize] as char);
                out.push(H[(b & 15) as usize] as char);
            }
        }
    }
}

/// How a request proves who it is from.
pub enum Auth<'a> {
    /// `t` + `s`: md5(password + salt).
    Token { user: &'a str, password: &'a str },
    /// `p=enc:<hex>`, for servers without token auth (error 41).
    Legacy { user: &'a str, password: &'a str },
    /// OpenSubsonic `apiKey`, which replaces the user name too.
    ApiKey(&'a str),
}

/// Trims the address, drops a trailing `/rest` and defaults the scheme to https.
pub fn normalize(base: &str) -> String {
    let mut base = base.trim().trim_end_matches('/').to_string();
    if let Some(b) = base.strip_suffix("/rest") {
        base = b.to_string();
    }
    if !base.is_empty() && !base.contains("://") {
        base = format!("https://{base}");
    }
    base
}

impl Server {
    /// What every request signs in with: who first (`u=` or `apiKey=`), then the password's token.
    pub fn login(&self) -> &str {
        &self.auth
    }

    #[cfg(test)]
    pub fn new(base: &str, user: &str, password: &str) -> Self {
        Self::with(base, Auth::Token { user, password })
    }

    /// The token salt is derived from the address and user, not random, so URLs stay stable across
    /// sessions and HTTP/media caches keep hitting.
    pub fn with(base: &str, auth: Auth) -> Self {
        let base = normalize(base);
        let mut q = String::new();
        match auth {
            Auth::Token { user, password } => {
                let salt = &hex(&Md5::digest(format!("nori:{base}:{user}").as_bytes()))[..12];
                let token = hex(&Md5::digest(format!("{password}{salt}").as_bytes()));
                q.push_str("u=");
                encode(&mut q, user);
                q.push_str(&format!("&t={token}&s={salt}"));
            }
            Auth::Legacy { user, password } => {
                q.push_str("u=");
                encode(&mut q, user);
                q.push_str("&p=enc:");
                q.push_str(&hex(password.as_bytes()));
            }
            Auth::ApiKey(key) => {
                q.push_str("apiKey=");
                encode(&mut q, key);
            }
        }
        q.push('&');
        Server { base, auth: q }
    }

    /// Same credentials at another address (LAN / WAN switch).
    pub fn rebased(&self, base: &str) -> Self {
        Server { base: normalize(base), auth: self.auth.clone() }
    }

    pub fn url(&self, endpoint: &str, params: &[(String, String)]) -> String {
        let mut u = String::with_capacity(self.base.len() + self.auth.len() + 64);
        u.push_str(&self.base);
        u.push_str("/rest/");
        u.push_str(endpoint);
        u.push('?');
        u.push_str(&self.auth);
        // Airsonic-Advanced refuses even ping and stream with error 30 above 1.15.
        // Radio edits were added in 1.16. Keep that version for OpenSubsonic extensions too.
        u.push_str(match endpoint {
            "createInternetRadioStation" | "deleteInternetRadioStation" | "getLyricsBySongId" | "getOpenSubsonicExtensions" | "reportPlayback" | "tokenInfo" => "v=1.16.1",
            _ => "v=1.15.0",
        });
        u.push_str("&c=");
        u.push_str(CLIENT);
        u.push_str("&f=json");
        if !params.is_empty() {
            u.push('&');
            u.push_str(&form(params));
        }
        u
    }
}

/// `params` encoded as a query string or form body.
pub fn form(params: &[(String, String)]) -> String {
    let mut f = String::new();
    for (k, v) in params {
        if !f.is_empty() {
            f.push('&');
        }
        f.push_str(k);
        f.push('=');
        encode(&mut f, v);
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_declare_the_version_the_endpoint_needs() {
        let s = Server::new("example.org", "user", "password");
        for endpoint in ["ping", "getMusicFolders", "search3", "getCoverArt", "stream", "getInternetRadioStations"] {
            assert!(s.url(endpoint, &[]).contains("&v=1.15.0&"), "{endpoint}");
        }
        for endpoint in ["createInternetRadioStation", "deleteInternetRadioStation", "getLyricsBySongId", "getOpenSubsonicExtensions", "reportPlayback", "tokenInfo"] {
            assert!(s.url(endpoint, &[]).contains("&v=1.16.1&"), "{endpoint}");
        }
    }

    #[test]
    fn urls_are_signed_and_encoded() {
        let s = Server::new("example.com/rest/", "jo e", "sesame");
        let a = s.url("search3", &[("query".into(), "a b&c".into())]);
        // OpenSSL MD5 of "nori:https://example.com:jo e" gives the salt's first 12 hex digits,
        // then MD5 of "sesame43577ef24caa" gives the token. Cache keys survive a new session.
        let credentials = "u=jo%20e&t=c5d31347f56e6135e3abcafe63379ba8&s=43577ef24caa&";
        assert_eq!(Server::new("https://example.com", "jo e", "sesame").login(), credentials);
        assert_eq!(a, format!("https://example.com/rest/search3?{credentials}v=1.15.0&c=nori&f=json&query=a%20b%26c"));

        let legacy = Server::with("http://h", Auth::Legacy { user: "u", password: "ab" }).url("ping", &[]);
        assert!(legacy.contains("u=u&p=enc:6162&v="));
        let key = Server::with("http://h", Auth::ApiKey("k y")).url("ping", &[]);
        assert!(key.contains("/rest/ping?apiKey=k%20y&v=") && !key.contains("u="));
        assert_eq!(s.rebased("http://lan:4533/").url("ping", &[]), format!("http://lan:4533/rest/ping?{credentials}v=1.15.0&c=nori&f=json"));
    }
}
