//! Navidrome's native API for account history and playlist images.

use std::collections::HashMap;

use crate::client::{Client, NetResult};
use crate::transport::{Exchange, NetError};

#[derive(serde::Deserialize)]
struct Login {
    token: String,
}

impl Client {
    pub(crate) async fn navidrome_login(&self) -> NetResult<Option<(String, HashMap<String, String>)>> {
        let login = self.core.account.read().as_ref().and_then(crate::Account::login);
        let Some((user, password)) = login else { return Ok(None) };
        let base = self.core.server.read().base.clone();
        let json = serde_json::json!({ "username": user, "password": password }).to_string();
        let r = self.transport.send(Exchange { url: format!("{base}/auth/login"), json: Some(json), ..Default::default() }).await?;
        if !(200..300).contains(&r.status) {
            return Err(NetError::Http { status: r.status });
        }
        let Login { token } = serde_json::from_slice(&r.body).map_err(|e| NetError::Parse { reason: e.to_string() })?;
        let headers = HashMap::from([("x-nd-authorization".to_string(), format!("Bearer {token}"))]);
        Ok(Some((base, headers)))
    }

    pub(crate) fn takes_playlist_covers(&self) -> bool {
        let said = self.core.server_said.lock();
        let mut parts = said.server_version.trim_start_matches('v').split('.');
        let version = parts.next().and_then(|v| v.parse::<u32>().ok()).zip(parts.next().and_then(|v| v.parse::<u32>().ok()));
        said.server_type.eq_ignore_ascii_case("navidrome")
            && version.is_none_or(|v| v >= (0, 61))
            && self.core.account.read().as_ref().is_some_and(|a| matches!(a.secret, crate::Secret::Password(_)))
    }

    pub(crate) async fn upload_playlist_cover(&self, id: &str, png: &[u8]) -> NetResult<()> {
        let Some((base, mut headers)) = self.navidrome_login().await? else { return Err(NetError::PlaylistReadOnly) };
        let mut url = format!("{base}/api/playlist/");
        crate::api::encode(&mut url, id);
        url.push_str("/image");
        const BOUNDARY: &str = "nori-playlist-picture";
        headers.insert("content-type".into(), format!("multipart/form-data; boundary={BOUNDARY}"));
        let mut body = format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"cover.png\"\r\nContent-Type: image/png\r\n\r\n").into_bytes();
        body.extend_from_slice(png);
        body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
        let reply = self.transport.send(Exchange { url, headers, body: Some(body), ..Default::default() }).await?;
        if !(200..300).contains(&reply.status) {
            return Err(NetError::Http { status: reply.status });
        }
        let data: serde_json::Value = serde_json::from_slice(&reply.body).map_err(|e| NetError::Parse { reason: e.to_string() })?;
        if data["status"] != "ok" {
            return Err(NetError::PlaylistReadOnly);
        }
        if let Some(key) = self.playlist_key(id) {
            self.core.playlist_written(&key, false)?;
        }
        self.core.cache_stale("page:playlists")?;
        Ok(())
    }
}
