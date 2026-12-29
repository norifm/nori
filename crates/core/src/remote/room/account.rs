//! Optional access for listeners without their own account or a usable share.
//! Never put credentials in the invite, a state snapshot, or the guest's saved profiles.
use super::{server_base, JamMusic, JamSaid, Remote, ServerKind};
use crate::settings::SavedServer;
use nori_remote::jam::By;
use std::sync::Arc;

pub(super) type Cache = Arc<futures_util::lock::Mutex<Option<(SavedServer, SavedServer)>>>;

#[derive(Default)]
pub(super) enum Access {
    #[default]
    Unknown,
    Waiting(u64),
    Ready(Grant),
    Unavailable,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Grant {
    base: String,
    jellyfin: bool,
    query: String,
}

pub(super) enum Stream { Waiting, Ready(String), Unavailable }

fn dedicated(p: &SavedServer) -> Option<SavedServer> {
    let user = p.jam_user.trim();
    if user.is_empty() || p.jam_password.is_empty() || p.user.trim().is_empty()
        || user.to_lowercase() == p.user.trim().to_lowercase() || p.jam_password == p.password
        || !matches!(p.kind, ServerKind::Jellyfin | ServerKind::Subsonic) { return None }
    let https = |s: &str| server_base(s).filter(|u| u.starts_with("https://"));
    let url = https(&p.url).filter(|u| !nori_remote::is_home_only(u)).or_else(|| https(&p.alt_url)).or_else(|| https(&p.url))?;
    // In particular, do not inherit an API key, legacy authentication, or an existing Jellyfin session.
    Some(SavedServer { id: format!("{}-jam", p.id), kind: p.kind.clone(), url, user: user.into(), password: p.jam_password.clone(), ..Default::default() })
}

impl Grant {
    fn stream(&self, music: &JamMusic, id: &str, kbps: u32) -> Option<String> {
        let primary = if self.jellyfin { &music.jellyfin } else { &music.server };
        if !self.base.starts_with("https://") || primary.is_none()
            || ![primary.as_ref(), music.alternate.as_ref()].contains(&Some(&self.base)) { return None }
        let mut song = String::new();
        crate::api::encode(&mut song, id);
        if self.jellyfin {
            if matches!(id, "" | "." | "..") { return None }
            return Some(format!("{}/Audio/{song}/stream?{}", self.base, self.query));
        }
        let mut url = format!("{}/rest/stream?{}&id={song}", self.base, self.query);
        if kbps != 0 { url.push_str(&format!("&maxBitRate={kbps}")); }
        Some(url)
    }
}

impl Remote {
    pub(in crate::remote) fn guest_login(&self) -> Option<SavedServer> {
        self.client.core.session.settings.with_prefs(|p| {
            let saved = p.active_server().filter(|s| s.id == self.profile && !s.jam_user.is_empty())?;
            if self.client.core.kind() != saved.kind { return None }
            dedicated(saved)
        }).flatten()
    }

    async fn grant(&self, login: &SavedServer, cache: &mut Option<(SavedServer, SavedServer)>) -> Option<Grant> {
        let base = login.url.clone();
        let jellyfin = login.kind == ServerKind::Jellyfin;
        let url = if jellyfin {
            // A new Listen can recover from a revoked session. Recheck the cached
            // token with Users/Me before creating another Jellyfin device.
            let provider = self.client.core.provider();
            let check = |profile| provider.check(self.client.transport.clone(), profile);
            let checked = match cache.take().filter(|(saved, _)| saved == login) {
                Some((_, session)) => match check(session).await {
                    Ok(checked) => checked,
                    Err(crate::transport::NetError::Http { status: 401 | 403 }) => check(login.clone()).await.ok()?,
                    Err(_) => return None,
                },
                None => check(login.clone()).await.ok()?,
            };
            if !checked.user.eq_ignore_ascii_case(&login.user) { return None }
            let url = crate::providers::jellyfin::own_stream_url(&checked, "0", 0)?;
            *cache = Some((login.clone(), checked));
            url
        } else {
            // Use token authentication only. Legacy Subsonic URLs contain a reversible password.
            crate::api::Server::with(&base, crate::api::Auth::Token { user: &login.user, password: &login.password }).url("stream", &[])
        };
        let query = url.split_once('?')?.1.to_owned();
        Some(Grant { base, jellyfin, query })
    }

    pub(super) fn give_account(self: &Arc<Self>, from: u32, member: String) {
        let access = {
            let mut i = self.inner.lock();
            if !i.hosted().is_some_and(|h| h.along && h.jam.role(By::Member(&member)).is_some()) { return }
            let Some(r) = i.room_jam.as_mut() else { return };
            let Some(g) = r.guests.get_mut(&from) else { return };
            if g.account_pending { return }
            g.account_pending = true;
            r.grant.clone()
        };
        let me = self.clone();
        self.spawn(async move {
            let login = me.guest_login();
            let mut cache = access.lock().await;
            let grant = match &login {
                Some(p) => me.grant(p, &mut cache).await.and_then(|g| serde_json::to_vec(&g).ok()),
                None => None,
            };
            drop(cache);
            let mut i = me.inner.lock();
            let allowed = i.hosted().is_some_and(|h| h.along && h.jam.role(By::Member(&member)).is_some());
            let Some(r) = i.room_jam.as_mut().filter(|r| Arc::ptr_eq(&r.grant, &access)) else { return };
            let Some(g) = r.guests.get_mut(&from).filter(|g| g.member.id == member) else { return };
            g.account_pending = false;
            if !allowed || !r.inside { return }
            let bytes = if login == me.guest_login() { grant.as_deref().unwrap_or_default() } else { &[] };
            me.say_in(r, Some(from), &JamSaid::Account { to: member }, bytes);
        });
    }

    pub(super) fn guest_stream(self: &Arc<Self>, music: &JamMusic, id: &str, kbps: u32) -> Stream {
        let mut i = self.inner.lock();
        let ticket = i.next_id();
        let Some(r) = i.room_jam.as_mut() else { return Stream::Unavailable };
        match &r.access {
            Access::Ready(grant) => return grant.stream(music, id, kbps).map_or(Stream::Unavailable, Stream::Ready),
            Access::Waiting(_) => return Stream::Waiting,
            Access::Unavailable => return Stream::Unavailable,
            Access::Unknown => {}
        }
        let Some(host) = r.host.filter(|_| r.inside) else { return Stream::Unavailable };
        r.access = Access::Waiting(ticket);
        self.say_in(r, Some(host), &JamSaid::NeedAccount, &[]);
        drop(i);
        let weak = Arc::downgrade(self);
        let tasks = self.tasks.clone();
        self.tasks.spawn(Box::pin(async move {
            tasks.sleep(nori_time::Duration::from_secs(8)).await;
            let Some(me) = weak.upgrade() else { return };
            {
                let mut i = me.inner.lock();
                let Some(r) = i.room_jam.as_mut().filter(|r| matches!(r.access, Access::Waiting(t) if t == ticket)) else { return };
                r.access = Access::Unavailable;
            }
            me.follow_lead();
        }));
        Stream::Waiting
    }

    pub(super) fn got_account(self: &Arc<Self>, tail: &[u8]) {
        {
            let mut i = self.inner.lock();
            let Some(r) = i.room_jam.as_mut().filter(|r| matches!(r.access, Access::Waiting(_))) else { return };
            r.access = serde_json::from_slice(tail).map_or(Access::Unavailable, Access::Ready);
        }
        self.follow_lead();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guest_login_cannot_inherit_the_host_or_use_cleartext() {
        let mut p = SavedServer { url: "https://music.example".into(), user: "Ada".into(), password: "admin".into(), api_key: "main".into(), legacy_auth: true, ..Default::default() };
        assert!(dedicated(&p).is_none());
        p.jam_user = " ada ".into();
        p.jam_password = "secret".into();
        assert!(dedicated(&p).is_none());
        p.jam_user = "listener".into();
        let guest = dedicated(&p).unwrap();
        assert!(guest.api_key.is_empty() && !guest.legacy_auth && guest.password == "secret");
        p.url = "http://music.example".into();
        assert!(dedicated(&p).is_none());
    }
}
