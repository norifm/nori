//! What Discover knows beside the index (nori-library's `mixes::Known`): the songs of the user's own
//! playlists, and the artists the sources say are like their favorites. Learned in the background with the
//! daily look at the library, by each source of the profile for itself, so a draw waits for nothing.

use std::collections::{BTreeSet, HashMap};

use nori_library::mixes::{favorite_artists, Known};
use serde::{Deserialize, Serialize};

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::{db, Core, ItemKey, Song};

/// The `kv` key [`Learned`] is stored under (cleared with the library, `db::clear_library`).
const LEARNED: &str = "discover_learned";
const PLAYLISTS_EVERY_MS: i64 = 24 * 3_600_000;
/// Who is alike changes slowly, and asking takes requests.
const NEAR_EVERY_MS: i64 = 7 * 24 * 3_600_000;
/// Favorite artists whose like the sources are asked for.
const FAVORITES: usize = 5;

/// What one source learned, and when, in Unix ms.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Learned {
    playlisted: BTreeSet<String>,
    playlisted_ms: i64,
    near: HashMap<String, f64>,
    near_ms: i64,
}

impl Core {
    fn learned(&self) -> Learned {
        db::kv_cached(&self.db.lock(), LEARNED).ok().flatten().unwrap_or_default()
    }

    /// What a Discover draw is to know: what every source of the profile learned, the songs of nori's own
    /// playlists, and those the draws `before` showed.
    pub(crate) fn discover_known(&self, before: &[String]) -> Known {
        let mut known = Known { shown: before.iter().map(|k| ItemKey::from_text(k)).collect(), ..Known::default() };
        let mut add = |learned: Learned, source: Option<&String>| {
            known.playlisted.extend(learned.playlisted.into_iter().map(|id| ItemKey { source: source.cloned(), id }));
            for (artist, score) in learned.near {
                let best = known.near.entry(artist).or_default();
                *best = best.max(score);
            }
        };
        add(self.learned(), None);
        for (id, c) in self.others() {
            add(c.core.learned(), Some(&id));
        }
        for p in self.mixed_playlists().unwrap_or_default() {
            known.playlisted.extend(self.mixed_playlist_keys(&p.id));
        }
        known
    }
}

impl Client {
    /// Brings what Discover knows of this source up to date: its playlists' songs daily, the artists like
    /// the favorites weekly. A failure leaves what was learned before.
    pub(crate) async fn learn_for_discover(&self) {
        let now = db::now_ms();
        let taste = self.settings().in_effect(|p| p.taste_model && !p.offline_mode);
        if !taste || !self.core.rules().mixes || !self.core.index_synced() {
            return;
        }
        let mut learned = self.core.learned();
        let due = |at: i64, every: i64| !(0..every).contains(&(now - at));
        let (playlists, near) = (due(learned.playlisted_ms, PLAYLISTS_EVERY_MS), due(learned.near_ms, NEAR_EVERY_MS));
        if !playlists && !near {
            return;
        }
        if playlists {
            match self.own_playlist_songs().await {
                Ok(songs) => (learned.playlisted, learned.playlisted_ms) = (songs, now),
                Err(e) => crate::alog::info(&format!("discover: the playlists' songs stay as they were: {e}")),
            }
        }
        if near {
            let favorites = favorite_artists(&self.core.db.lock(), FAVORITES, now).unwrap_or_default();
            match self.near_artists(&favorites).await {
                Ok(near) => (learned.near, learned.near_ms) = (near, now),
                // Asked again tomorrow, not with every look at the library.
                Err(e) => {
                    crate::alog::info(&format!("discover: the artists alike stay as they were: {e}"));
                    learned.near_ms = now - NEAR_EVERY_MS + PLAYLISTS_EVERY_MS;
                }
            }
        }
        if let Err(e) = db::kv_store(&self.core.db.lock(), LEARNED, &learned) {
            crate::alog::info(&format!("discover: could not store learned data: {e}"));
        }
    }

    /// The songs, by id, of this source's playlists the account made: not another account's, nor one a
    /// server fills by its rules, which may hold the whole library.
    async fn own_playlist_songs(&self) -> NetResult<BTreeSet<String>> {
        // A provider without a Subsonic account names no user: its own playlists name no owner.
        let user = self.core.account.read().as_ref().map(|a| a.user.clone()).unwrap_or_default();
        let mut out = BTreeSet::new();
        let Page::Playlists { v: lists } = self.read_now_own(Read::PlaylistList).await? else { return Ok(out) };
        for p in lists {
            if p.mixed || !crate::menus::playlist_editable(&p, &user, true) {
                continue;
            }
            let page = if self.core.rules().rescans {
                self.read_now_own(Read::PlaylistSongs { id: p.id }).await.ok()
            } else {
                self.indexed_playlist(&p.id).ok().flatten()
            };
            out.extend(page.map(|p| p.songs()).unwrap_or_default().into_iter().map(|s: Song| s.id));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;

    /// The daily look learns which songs are in the account's own playlists and who is like its favorite
    /// artists, once; a playlist of another account's counts for nothing.
    #[test]
    fn what_discover_knows_is_learned_once() {
        let (c, fake) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let song = |id: &str, artist: &str, starred| Song { id: id.into(), title: id.into(), artist: artist.into(), artist_id: Some(format!("ar-{artist}")), starred, ..Default::default() };
        db::index(&mut c.core.db.lock(), &[], &[], &[song("loved", "Loved", true), song("other", "Other", false), song("alike", "Alike", false)]).unwrap();
        c.core.kv_put("index.synced_state", "1");
        fake.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"p1","name":"Mine","owner":"u","changed":"2026-01-01T00:00:00Z"},{"id":"p2","name":"Theirs","owner":"you","changed":"2026-01-01T00:00:00Z"}]}}}"#);
        for (list, held) in [("p1", "mine"), ("p2", "theirs")] {
            fake.route(&format!("id={list}"), &format!(r#"{{"subsonic-response":{{"status":"ok","playlist":{{"id":"{list}","name":"{list}","entry":[{{"id":"{held}","title":"{held}","isDir":false}}]}}}}}}"#));
        }
        fake.route("getArtistInfo2", r#"{"subsonic-response":{"status":"ok","artistInfo2":{"similarArtist":[{"id":"ar-Alike","name":"Alike"}]}}}"#);
        fake.route("acr-lookup", r#"[{"recording_mbid":"mb-loved","artist_mbids":["mb-artist"]}]"#);
        fake.route("similar-artists", r#"[{"name":"Other","score":100},{"name":"Alike","score":50}]"#);
        fake.route("getSimilarSongs?", r#"{"subsonic-response":{"status":"ok","similarSongs":{"song":[]}}}"#);
        fake.route("similar-recordings", "[]");
        block(c.index_playlists()).unwrap();
        block(c.learn_for_discover());
        let known = c.core.discover_known(&["shown".into()]);
        assert_eq!(known.playlisted, std::collections::HashSet::from([ItemKey::own("mine")]));
        // Alike scores 1 from the server and 0.5 from ListenBrainz. Other scores 1 from ListenBrainz.
        assert_eq!(known.near.get("ar-Alike"), Some(&1.0));
        assert_eq!(known.near.get("ar-Other"), Some(&(2.0 / 3.0)));
        assert_eq!(known.shown, std::collections::HashSet::from([ItemKey::own("shown")]));
        let asked = fake.asked();
        let calls = |part: &str| asked.iter().filter(|url| url.contains(part)).count();
        assert_eq!((calls("getArtistInfo2"), calls("acr-lookup"), calls("similar-artists")), (1, 1, 1));
        assert_eq!((calls("getSimilarSongs"), calls("similar-recordings")), (0, 0));
        block(c.learn_for_discover());
        assert_eq!(fake.asked().len(), asked.len(), "learned lately");
    }
}
