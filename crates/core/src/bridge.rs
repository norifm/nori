//! Offline bridge calls over the songs on this device: the downloads, then the stream cache's. The policy is nori-queue's.

use crate::cache_policy::Read;
use crate::client::Client;
use crate::playlist::QueueEdit;
use crate::{db, Core, Result};

pub use nori_queue::bridge::*;

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Handles a network failure routed to the bridge (`OnError::Bridge`): jump to a queued download,
    /// else start a bridge, else skip or stop like any failure.
    pub fn bridge_take(&self) -> BridgeTake {
        let next = self.bridge_next_here().unwrap_or_else(|e| {
            nori_model::alog::info(&format!("bridge: the songs on this device could not be read: {e}"));
            None
        });
        if let Some(index) = next {
            self.session.bridged();
            return BridgeTake::Jump { index };
        }
        if let Some(edit) = self.bridge_start().ok().flatten() {
            nori_model::alog::info(&format!("bridge: bridging with {} songs", edit.songs.len()));
            self.session.bridged();
            return BridgeTake::Bridged { edit };
        }
        if self.session.bridge_failed() { BridgeTake::Skip } else { BridgeTake::Stop }
    }
}

/// Whether the server is back is the server's answer to a ping, asked at each song of the bridge, when the
/// user skips out of it and when the platform reports another network; never on a timer.
#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// The parked song is next (`BridgeStep::Parked`): the parked queue comes back if the server answers,
    /// else more downloads go in before it. None when nothing changes.
    pub async fn bridge_parked(&self) -> Option<QueueEdit> {
        if self.server_answers().await {
            self.resume_after_ping()
        } else {
            self.core.bridge_start().ok().flatten()
        }
    }

    /// A bridge song began with more before the parked song (`BridgeStep::Bridging`): if the server
    /// answers, those go and the parked song comes after this one. None when nothing changes.
    pub async fn bridge_ahead(&self) -> Option<QueueEdit> {
        if !self.server_answers().await {
            return None;
        }
        self.core.session.shorten_bridge()
    }

    /// The user skipped out of the bridge (`BridgeStep::Left`): the bridge's songs go if the server
    /// answers, the song playing staying on. None when the server is still gone.
    pub async fn bridge_left(&self) -> Option<QueueEdit> {
        if !self.server_answers().await {
            return None;
        }
        self.core.session.leave_bridge()
    }

    /// The platform moved to another network while bridging: the parked queue comes back if the server
    /// answers. None when nothing is bridged or the server is still gone.
    pub async fn bridge_network_changed(&self) -> Option<QueueEdit> {
        if !self.core.session.bridge_state().bridging || !self.server_answers().await {
            return None;
        }
        self.resume_after_ping()
    }
}

impl Client {
    /// The user may have skipped to their own song before the network changed or while the ping was
    /// in flight. Check which entry is playing under the same lock that removes the bridge songs.
    fn resume_after_ping(&self) -> Option<QueueEdit> {
        self.core.session.edit_splice(|p| if p.left_bridge() { p.leave_bridge() } else { p.unbridge() }, Vec::new())
    }

    /// Whether the server of the parked song (in a group, its member's) answers.
    async fn server_answers(&self) -> bool {
        let parked = self.core.session.bridge_state().parked;
        match parked.map(|song| self.other_source(&song)) {
            Some(Ok(Some(member))) => member.read_now(Read::Ping).await.is_ok(),
            Some(Err(_)) => false,
            _ => self.read_now(Read::Ping).await.is_ok(),
        }
    }
}

impl Core {
    /// Inserts songs on this device most similar to the current song (none already queued), parking the queue
    /// behind them. None when no song qualifies.
    pub fn bridge_start(&self) -> Result<Option<QueueEdit>> {
        let (current, queued) = self.session.snapshot();
        let mut pool = self.downloads(true)?;
        pool.extend(self.cached_songs()?);
        let seed = current.and_then(|id| self.session.song(&id));
        let picks = pick(seed.as_ref(), &pool, &queued, BATCH as usize, db::now_ms() as u64);
        if picks.is_empty() {
            return Ok(None);
        }
        let ids = picks.iter().map(crate::Keyed::key).collect();
        self.session.register(picks.clone());
        Ok(self.session.edit_splice(|p| p.bridge(ids), picks))
    }

    /// The first song after the current one in play order that is on this device.
    pub(crate) fn bridge_next_here(&self) -> Result<Option<u32>> {
        let after: Vec<(usize, crate::ItemKey)> = self.session.playlist(|p| p.upcoming().skip(1).map(|i| (i, p.ids()[i].clone())).collect());
        let downloaded = {
            let c = self.db.lock();
            let mut st = c.prepare_cached(concat!("SELECT 1 FROM downloads WHERE ", crate::db::of_key!(), " AND done=1"))?;
            let mut found = None;
            for (at, (_, id)) in after.iter().enumerate() {
                if st.exists(crate::db::key_params(id))? {
                    found = Some(at);
                    break;
                }
            }
            found
        };
        let before = &after[..downloaded.unwrap_or(after.len())];
        Ok(before.iter().find(|(_, id)| self.cached_copy(id).is_some()).or(downloaded.map(|at| &after[at])).map(|(i, _)| *i as u32))
    }
}

/// What [`Core::bridge_take`] did, for the platform to mirror.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum BridgeTake {
    /// Play the queued download at `index`.
    Jump { index: u32 },
    /// A bridge started: apply `edit` and play, then watch the network.
    Bridged { edit: QueueEdit },
    Skip,
    Stop,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ItemKey;
    use crate::Song;

    fn song(id: &str, artist: &str, album: &str, starred: bool) -> Song {
        Song { id: id.into(), artist: artist.into(), album_id: Some(album.into()), starred, ..Default::default() }
    }

    #[test]
    fn bridge_cycle() {
        let core = crate::playlist::tests::core(&["on1", "on2"], 0);
        for id in ["dl1", "dl2"] {
            core.download_queue(vec![song(id, "Muse", "x", false)]).unwrap();
            core.download_done(ItemKey::own(id)).unwrap();
        }
        core.session.register(vec![song("on1", "Muse", "y", false), song("on2", "Muse", "y", false)]);
        assert_eq!(core.bridge_next_here().unwrap(), None);
        let e = core.bridge_start().unwrap().unwrap();
        assert_eq!((e.at, e.seek, e.songs.len(), e.remove.len()), (0, Some(0), 2, 0));
        assert!(core.session.bridge_state().bridging);
        let back = core.session.unbridge().unwrap();
        assert_eq!((back.remove, back.seek), (vec![0, 2], Some(0)));
        assert_eq!(core.session.upcoming(5), crate::tests::keys(&["on1", "on2"]));

        // Bridge take prefers jump then bridge.
        let core = crate::playlist::tests::core(&["tk1", "tk2", "tk3"], 0);
        core.session.register(vec![song("tk1", "Muse", "y", false), song("tk2", "Muse", "y", false), song("tk3", "Muse", "y", false)]);
        assert!(matches!(core.bridge_take(), BridgeTake::Skip), "nothing downloaded");
        core.download_queue(vec![song("tk3", "Muse", "y", false)]).unwrap();
        core.download_done(ItemKey::own("tk3")).unwrap();
        assert!(matches!(core.bridge_take(), BridgeTake::Jump { index: 2 }));
        core.session.moved_to(2);
        core.download_queue(vec![song("tk9", "Muse", "x", false)]).unwrap();
        core.download_done(ItemKey::own("tk9")).unwrap();
        match core.bridge_take() {
            BridgeTake::Bridged { edit } => assert_eq!(edit.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["tk9"]),
            t => panic!("{t:?}"),
        }
        assert!(core.session.bridge_state().bridging);
    }

    /// Songs whole in the stream cache keep the music going as downloads do, at whatever quality they are.
    #[test]
    fn cached_songs_bridge() {
        use crate::client::tests::client;
        let (c, _) = client(crate::client::NetProfile { url: "h".into(), ..Default::default() });
        c.core.session.set(["on1", "on2", "on3"].map(ItemKey::own).to_vec(), Some(0), false, None);
        c.core.session.register(["on1", "on2", "on3", "kept"].map(|id| Song { title: id.into(), ..song(id, "Muse", "y", false) }).to_vec());
        let shelf = std::sync::Arc::new(crate::cached::Shelf::default());
        c.core.stream_cache_opened(shelf.clone());
        let cache = |key: &str| {
            shelf.0.lock().push(key.into());
            c.core.stream_cached(key.into());
        };
        cache("on3\u{1f}t:192opus");
        assert!(matches!(c.core.bridge_take(), BridgeTake::Jump { index: 2 }), "still queued");
        c.core.session.moved_to(2);
        cache("kept\u{1f}t:192opus");
        match c.core.bridge_take() {
            BridgeTake::Bridged { edit } => assert_eq!(edit.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["kept"]),
            t => panic!("{t:?}"),
        }
        assert_eq!(c.resolve_now(&ItemKey::own("kept")).unwrap().key, "kept\u{1f}t:192opus", "bridging, the copy that is here plays");
        shelf.0.lock().clear();
        assert_eq!(c.resolve_now(&ItemKey::own("kept")).unwrap().key, "kept\u{1f}t:0", "evicted");
    }

    #[test]
    fn reconnecting_keeps_the_song_chosen_during_the_bridge() {
        use crate::client::tests::{block, client, OK};
        use crate::transport::FailureKind;
        use std::{future::Future, task::{Context, Waker}};

        for network_changed in [false, true] {
            let (c, fake) = client(crate::client::NetProfile { url: "h".into(), ..Default::default() });
            let session = &c.core.session;
            let queue = crate::tests::keys(&["saved", "online"]);
            session.set(queue.clone(), Some(1), false, None);
            for id in ["saved", "other"] {
                c.core.download_queue(vec![song(id, "Muse", "x", false)]).unwrap();
                c.core.download_done(ItemKey::own(id)).unwrap();
            }
            assert!(matches!(c.core.bridge_take(), BridgeTake::Bridged { .. }));
            assert!(session.bridge_state().next_is_parked);
            let edit = if network_changed {
                // Back to the earlier download while still offline. The network returns later.
                session.moved_to(0);
                fake.fail(FailureKind::Connect);
                assert!(block(c.bridge_left()).is_none());
                fake.answer(OK);
                block(c.bridge_network_changed())
            } else {
                // The last bridge song's ping is still in flight when the user skips back.
                *fake.pends.lock() = true;
                fake.answer(OK);
                let mut ping = std::pin::pin!(c.bridge_parked());
                assert!(ping.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
                session.moved_to(0);
                block(ping)
            };
            assert_eq!(edit.unwrap().seek, None, "the chosen song plays on");
            assert_eq!(session.upcoming(3), queue);
            assert!(!session.bridge_state().bridging);
        }
    }

    /// The parked queue comes back when the server answers a ping, on the parked song or another network.
    #[test]
    fn back_when_the_server_answers() {
        use crate::client::tests::{block, client, Fake, OK};
        use crate::transport::FailureKind;
        let profile = || crate::client::NetProfile { url: "h".into(), ..Default::default() };
        let bridged = || {
            let (c, fake) = client(profile());
            c.core.session.set(vec![ItemKey::own("on1"), ItemKey::own("on2")], Some(0), false, None);
            c.core.session.register(vec![song("on1", "Muse", "y", false), song("on2", "Muse", "y", false)]);
            // Enough for a second batch.
            for k in 0..BATCH * 2 {
                let id = format!("dl{k}");
                c.core.download_queue(vec![song(&id, "Muse", "x", false)]).unwrap();
                c.core.download_done(ItemKey::own(id)).unwrap();
            }
            assert!(c.core.bridge_start().unwrap().is_some());
            (c, fake)
        };
        let ping = |fake: &Fake, up: bool| if up { fake.answer(OK) } else { fake.fail(FailureKind::Connect) };
        let pings = |fake: &Fake| fake.asked().iter().filter(|u| u.contains("/rest/ping")).count();

        for up in [false, true] {
            let (c, fake) = bridged();
            ping(&fake, up);
            let edit = block(c.bridge_network_changed());
            assert_eq!((edit.is_some(), c.core.session.bridge_state().bridging), (up, !up), "network changed, server up {up}");
            assert_eq!(pings(&fake), 1);

            let (c, fake) = bridged();
            ping(&fake, up);
            let edit = block(c.bridge_parked()).expect("the queue changes either way");
            assert_eq!(c.core.session.bridge_state().bridging, !up, "parked, server up {up}");
            assert_eq!(edit.remove.is_empty(), !up, "back: the bridge's songs go; still gone: more go in");
        }

        for up in [false, true] {
            let (c, fake) = bridged();
            c.core.session.settings.open("").unwrap();
            c.core.session.settings.put(crate::settings::StoredPrefs { bridge_offline: true, ..Default::default() });
            assert_eq!(c.core.session.song_arrived().bridge, crate::rules::BridgeStep::Bridging);
            let before = c.core.session.playlist(|p| p.len());
            ping(&fake, up);
            let edit = block(c.bridge_ahead());
            assert_eq!(edit.is_some(), up, "a bridge song, server up {up}");
            let now = c.core.session.playlist(|p| (p.len(), p.next_is_parked()));
            assert_eq!(now, if up { (3, true) } else { (before, false) }, "back: the song playing, then the parked queue");
        }

        for up in [false, true] {
            let (c, fake) = bridged();
            c.core.session.settings.open("").unwrap();
            c.core.session.settings.put(crate::settings::StoredPrefs { bridge_offline: true, ..Default::default() });
            let last = c.core.session.playlist(|p| p.len() - 1);
            c.core.session.moved_to(last as i32);
            assert_eq!(c.core.session.song_arrived().bridge, crate::rules::BridgeStep::Left);
            ping(&fake, up);
            let edit = block(c.bridge_left());
            assert_eq!((edit.is_some(), c.core.session.bridge_state().bridging), (up, !up), "left the bridge, server up {up}");
            if let Some(edit) = edit {
                assert_eq!(edit.seek, None, "the song skipped to plays on");
                assert_eq!(c.core.session.bridge_state().current, Some(ItemKey::own("on2")));
            }
        }

        let (c, fake) = client(profile());
        assert!(block(c.bridge_network_changed()).is_none());
        assert_eq!(pings(&fake), 0, "nothing bridged, nothing asked");
    }

}
