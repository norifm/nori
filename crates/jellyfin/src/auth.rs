//! Authentication and server discovery responses.

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Authentication {
    pub access_token: String,
    pub server_id: String,
    pub user: User,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct User {
    pub id: String,
    pub name: String,
    pub policy: Policy,
    pub primary_image_tag: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Policy {
    #[serde(default)]
    pub is_administrator: bool,
    pub enable_content_downloading: bool,
    pub enable_audio_playback_transcoding: bool,
    pub enable_media_playback: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Code {
    pub code: String,
    pub secret: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Approval {
    pub authenticated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Server {
    pub id: String,
    pub version: String,
}
