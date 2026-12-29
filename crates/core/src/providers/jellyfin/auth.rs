//! Password sign-in and Quick Connect both end in a per-device access token.
//! Keep it in the profile's private sign-in fields, never in the music index.

use std::sync::Arc;
use nori_jellyfin::auth::{Approval, Authentication, Code, Server, User};
use nori_time::Duration;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

use super::{Client, Jellyfin, NetError, NetResult, Provider, SavedServer, Transport};
use crate::providers::code::{CodeCheck, SignInCode, StartedCode};
use crate::providers::SignInResult;
use crate::transport::{Exchange, HttpMethod};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Session {
    server: String,
    uid: String,
    picture_tag: Option<String>,
    user: String,
    pub token: String,
    device: String,
    base: String,
    alt: String,
    pub admin: bool,
    pub downloads: bool,
    pub transcode: bool,
    pub playback: bool,
}

impl Session {
    pub fn of(p: &SavedServer) -> Option<Self> {
        // A synced address change must never forward an old login to another host.
        let s: Self = serde_json::from_str(&p.api_key).ok()?;
        (s.base == base(&p.url) && s.alt == base(&p.alt_url) && s.user == p.user.trim()
            && valid(&s.base) && (s.alt.is_empty() || valid(&s.alt))
            && !s.user.is_empty() && !s.uid.is_empty() && !s.server.is_empty()
            && header_value(&s.token) && header_value(&s.device)).then_some(s)
    }

    pub fn account(&self) -> String {
        format!("jellyfin:{}:{}", self.server, self.uid)
    }

    pub(super) fn check_account(&self, settings: &crate::settings_store::Settings, id: &str) -> NetResult<()> {
        nori_sync::accepts_account(settings, id, &self.account()).then_some(()).ok_or(UNAUTHORIZED)
    }

    pub fn picture(&self) -> Option<String> {
        let tag = self.picture_tag.as_ref()?;
        Some(format!("{}/UserImage?userId={}&tag={}", self.base, segment(&self.uid), segment(tag)))
    }

    fn save(&self, p: &mut SavedServer) -> NetResult<()> {
        p.api_key = serde_json::to_string(self).map_err(invalid)?;
        p.user = self.user.clone();
        // An account picture can travel with the profile. Keep device-only addresses private.
        p.picture = if p.own_address { None } else { self.picture() };
        p.password.clear();
        Ok(())
    }
}

#[derive(Default, Clone)]
pub(super) struct Login {
    pub session: Option<Arc<Session>>,
    user: String,
    base: String,
    alt: String,
    device: String,
}

pub(in crate::providers) fn base(address: &str) -> String {
    let address = address.trim().trim_end_matches('/');
    if address.is_empty() || address.contains("://") { address.into() } else { format!("https://{address}") }
}

fn valid(address: &str) -> bool {
    url::Url::parse(address).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https") && u.host().is_some() && u.username().is_empty()
            && u.password().is_none() && u.query().is_none() && u.fragment().is_none()
    })
}

fn header_value(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|c| c.is_ascii_graphic() && !matches!(c, b'"' | b'\\' | b','))
}

impl Login {
    pub fn of(p: &SavedServer) -> Self {
        let (base, alt) = (base(&p.url), base(&p.alt_url));
        let user = p.user.trim().to_owned();
        let session = Session::of(p).map(Arc::new);
        let device = session.as_ref().map_or_else(nori_remote::new_id, |s| s.device.clone());
        Self { session, user, base, alt, device }
    }

    pub fn address(&self, client: &Client) -> &str {
        if client.on_second_address() && !self.alt.is_empty() { &self.alt } else { &self.base }
    }

    fn request(&self, base: &str, path: &str, params: &[(&str, String)], method: HttpMethod, json: Option<Value>) -> Exchange {
        let mut auth = format!(r#"MediaBrowser Client="nori", Device="nori", DeviceId="{}", Version="{}""#, self.device, env!("CARGO_PKG_VERSION"));
        if let Some(s) = &self.session {
            auth.push_str(&format!(r#", Token="{}""#, s.token));
        }
        let mut url = format!("{base}/{path}");
        for (i, (name, value)) in params.iter().enumerate() {
            url.push(if i == 0 { '?' } else { '&' });
            crate::api::encode(&mut url, name);
            url.push('=');
            crate::api::encode(&mut url, value);
        }
        // Before there is a session, credentials travel in the body or Quick Connect query.
        // Dropping Authorization alone on a redirect would still forward them.
        Exchange {
            url, headers: [("Authorization".into(), auth)].into(), method: Some(method), json: json.map(|v| v.to_string()),
            same_origin_only: self.session.is_none(), ..Default::default()
        }
    }

    async fn authenticate(&self, transport: &dyn Transport, base: &str, path: &str, body: Value) -> NetResult<Session> {
        let request = self.request(base, path, &[], HttpMethod::Post, Some(body));
        let auth: Authentication = decode(&exchange(transport, request).await?)?;
        self.session(auth.user, auth.server_id, auth.access_token)
    }

    fn session(&self, user: User, server: String, token: String) -> NetResult<Session> {
        if !header_value(&token) || server.is_empty() || user.id.is_empty() || user.name.trim().is_empty() {
            return Err(NetError::Parse { reason: "incomplete Jellyfin login".into() });
        }
        Ok(Session {
            server, token, device: self.device.clone(), base: self.base.clone(), alt: self.alt.clone(),
            uid: user.id, user: user.name, picture_tag: user.primary_image_tag,
            admin: user.policy.is_administrator, downloads: user.policy.enable_content_downloading,
            transcode: user.policy.enable_audio_playback_transcoding, playback: user.policy.enable_media_playback,
        })
    }

    async fn check_at(&self, transport: &dyn Transport, base: &str, p: &mut SavedServer) -> NetResult<()> {
        if self.user.is_empty() && p.password.is_empty() {
            let enabled: bool = decode(&exchange(transport, self.request(base, "QuickConnect/Enabled", &[], HttpMethod::Get, None)).await?)?;
            if !enabled {
                return Err(NetError::Http { status: 403 });
            }
            p.api_key.clear();
            p.picture = None;
            return Ok(());
        }
        if let Some(s) = self.session.as_ref().filter(|_| p.password.is_empty()) {
            let user: User = decode(&exchange(transport, self.request(base, "Users/Me", &[], HttpMethod::Get, None)).await?)?;
            if user.id != s.uid {
                return Err(UNAUTHORIZED);
            }
            return self.session(user, s.server.clone(), s.token.clone())?.save(p);
        }
        let body = json!({"Username": self.user, "Pw": p.password});
        self.authenticate(transport, base, "Users/AuthenticateByName", body).await?.save(p)
    }
}

pub(super) async fn check(transport: &dyn Transport, mut profile: SavedServer) -> NetResult<SavedServer> {
    let mut login = Login::of(&profile);
    if !valid(&login.base) || (!login.alt.is_empty() && !valid(&login.alt)) {
        return Err(NetError::Parse { reason: "invalid Jellyfin address".into() });
    }
    if !profile.password.is_empty() {
        login.session = None;
    }
    match login.check_at(transport, &login.base, &mut profile).await {
        Err(e) if !login.alt.is_empty() && e.unserved() => login.check_at(transport, &login.alt, &mut profile).await?,
        result => result?,
    }
    Ok(profile)
}

const UNAUTHORIZED: NetError = NetError::Http { status: 401 };

fn invalid(e: serde_json::Error) -> NetError {
    NetError::Parse { reason: e.to_string() }
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> NetResult<T> {
    serde_json::from_slice(body).map_err(invalid)
}

pub(super) fn segment(value: &str) -> String {
    // Dot segments would be normalized away before the server sees them.
    if matches!(value, "" | "." | "..") {
        return "invalid-id".into();
    }
    let mut out = String::new();
    crate::api::encode(&mut out, value);
    out
}

async fn exchange(transport: &dyn Transport, request: Exchange) -> NetResult<Vec<u8>> {
    let response = transport.send(request).await?;
    match response.status {
        200..=299 => Ok(response.body),
        status => Err(NetError::Http { status }),
    }
}

async fn probe(transport: &dyn Transport, address: &str, timeout: u32) -> NetResult<()> {
    let url = format!("{}/System/Info/Public", base(address));
    let _: Server = decode(&crate::transport::get(transport, url, timeout).await?)?;
    Ok(())
}

pub(in crate::providers) async fn first_answers(transport: &dyn Transport, primary: &str, alt: &str) -> bool {
    use crate::providers::subsonic::server::{prefer_first, ADDRESS_PROBE_MS};
    prefer_first(|timeout| probe(transport, primary, timeout), probe(transport, alt, ADDRESS_PROBE_MS)).await
}

impl Jellyfin {
    pub(super) fn user_id(&self) -> NetResult<String> {
        self.login.read().session.as_ref().map(|s| s.uid.clone()).ok_or(UNAUTHORIZED)
    }

    pub(super) async fn get<T: DeserializeOwned>(&self, client: &Client, path: &str, params: &[(&str, String)]) -> NetResult<T> {
        decode(&self.send(client, HttpMethod::Get, path, params, None).await?)
    }

    pub(super) async fn send(&self, client: &Client, method: HttpMethod, path: &str, params: &[(&str, String)], json: Option<Value>) -> NetResult<Vec<u8>> {
        let login = self.login.read().clone();
        client.address_chosen().await;
        let request = login.request(login.address(client), path, params, method, json);
        self.authorized(client, &login, request).await
    }

    pub(super) async fn upload(&self, client: &Client, path: &str, content_type: &str, body: Vec<u8>) -> NetResult<()> {
        let login = self.login.read().clone();
        client.address_chosen().await;
        let mut request = login.request(login.address(client), path, &[], HttpMethod::Post, None);
        request.headers.insert("Content-Type".into(), content_type.into());
        request.body = Some(body);
        self.authorized(client, &login, request).await.map(drop)
    }

    async fn authorized(&self, client: &Client, login: &Login, request: Exchange) -> NetResult<Vec<u8>> {
        let session = login.session.as_ref().ok_or(UNAUTHORIZED)?;
        let current = || self.login.read().session.as_ref().is_some_and(|s| Arc::ptr_eq(s, session));
        if !current() || client.core.signed_out() {
            return Err(UNAUTHORIZED);
        }
        let answer = exchange(&*client.transport, request).await;
        if !current() {
            return Err(UNAUTHORIZED);
        }
        if matches!(answer, Err(NetError::Http { status: 401 })) {
            client.core.set_signed_out(true);
        }
        answer
    }

    pub(super) async fn initiate(&self, client: &Client) -> NetResult<StartedCode> {
        client.address_chosen().await;
        let mut login = self.login.read().clone();
        login.session = None;
        let base = login.address(client);
        let request = login.request(base, "QuickConnect/Initiate", &[], HttpMethod::Post, None);
        let code: Code = decode(&exchange(&*client.transport, request).await?)?;
        if code.code.is_empty() || code.secret.is_empty() {
            return Err(NetError::Parse { reason: "incomplete Quick Connect code".into() });
        }
        Ok(StartedCode {
            shown: SignInCode { code: code.code, url: format!("{base}/web/#/quickconnect") },
            every: Duration::from_secs(5), lasts: Some(Duration::from_secs(600)),
            state: serde_json::to_string(&(&login.device, code.secret)).map_err(invalid)?,
        })
    }

    pub(super) async fn approve(&self, client: &Client, code: &StartedCode) -> CodeCheck {
        match self.poll(client, code).await {
            Ok(Some(name)) => CodeCheck::Done(SignInResult::SignedIn { name }),
            Ok(None) => CodeCheck::Waiting,
            Err(NetError::Http { status: 404 | 410 }) => CodeCheck::Expired,
            Err(NetError::Http { status: 401 | 403 }) => CodeCheck::Done(SignInResult::Refused),
            Err(e) => CodeCheck::Done(SignInResult::Unreachable { reason: e.to_string() }),
        }
    }

    async fn poll(&self, client: &Client, code: &StartedCode) -> NetResult<Option<String>> {
        let mut login = self.login.read().clone();
        login.session = None;
        let (device, secret): (String, String) = serde_json::from_str(&code.state).map_err(invalid)?;
        let base = login.address(client);
        if device != login.device || code.shown.url != format!("{base}/web/#/quickconnect") {
            return Err(UNAUTHORIZED);
        }
        let request = login.request(base, "QuickConnect/Connect", &[("secret", secret.clone())], HttpMethod::Get, None);
        let approval: Approval = decode(&exchange(&*client.transport, request).await?)?;
        if !approval.authenticated {
            return Ok(None);
        }
        let session = login.authenticate(&*client.transport, base, "Users/AuthenticateWithQuickConnect", json!({"Secret": secret})).await?;
        session.check_account(client.settings(), &client.core.id)?;
        let name = session.user.clone();
        let profile = client.settings().update(|p| {
            let profile = p.servers.iter_mut().find(|p| p.id == client.core.id).ok_or(UNAUTHORIZED)?;
            if self.login.read().device != device || profile.kind != crate::settings::ServerKind::Jellyfin
                || session.base != self::base(&profile.url) || session.alt != self::base(&profile.alt_url) {
                return Err(UNAUTHORIZED);
            }
            session.save(profile)?;
            Ok(profile.clone())
        }).ok_or(UNAUTHORIZED)??;
        self.configure(&client.core, &profile)?;
        Ok(Some(name))
    }

    pub(super) fn forget(&self, client: &Client) {
        {
            let mut login = self.login.write();
            login.session = None;
            login.device = nori_remote::new_id();
        }
        if let Some(Some(profile)) = client.settings().update(|p| {
            let profile = p.servers.iter_mut().find(|p| p.id == client.core.id)?;
            profile.api_key.clear();
            profile.user.clear();
            profile.picture = None;
            Some(profile.clone())
        }) {
            client.core.set_rules(self.rules(&profile, false));
        }
    }
}
