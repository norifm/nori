//! The songs whole in the platform's stream cache, which play without a network until they are evicted.
//! The cache knows only its keys (`<source-qualified song>:<quality>`) and drops songs by itself, so nothing here is taken
//! as still there without asking it: `stream_cached` keeps what each song was when its last piece came,
//! and which key it is under.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use parking_lot::Mutex;

use crate::{db, Core, ItemKey, Result, Song};

/// The platform's stream cache: nori-engine's `Store`, or media3's on Android. Never asked with the
/// database held: the cache may be reporting a song ([`Core::stream_cached`]) under its own lock.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait StreamCache: Send + Sync {
    /// The keys of every song it holds whole.
    fn whole(&self) -> std::result::Result<Vec<String>, StreamCacheFailure>;
    /// The first of `keys` it holds all of now.
    fn first_held(&self, keys: Vec<String>) -> std::result::Result<Option<String>, StreamCacheFailure>;
}

/// Why the platform could not say what its stream cache holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error))]
pub enum StreamCacheFailure {
    Failed { detail: String },
}

impl std::fmt::Display for StreamCacheFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let StreamCacheFailure::Failed { detail } = self;
        f.write_str(detail)
    }
}

impl std::error::Error for StreamCacheFailure {}

#[cfg(feature = "ffi")]
impl From<uniffi::UnexpectedUniFFICallbackError> for StreamCacheFailure {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        StreamCacheFailure::Failed { detail: e.reason }
    }
}

/// The cache and which copies of a song it was last known to hold.
#[derive(Default)]
pub(crate) struct Cached {
    cache: Mutex<Option<Arc<dyn StreamCache>>>,
    /// Each song's keys, newest first. Bounded by the cache's own limit.
    copies: Mutex<HashMap<ItemKey, Vec<String>>>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// The absolute song identity used to evict all qualities after a download finishes.
    pub fn stream_cache_item(&self, id: ItemKey) -> ItemKey {
        ItemKey { source: Some(id.source.unwrap_or_else(|| self.id.clone())), ..id }
    }

    /// Songs stream into `cache` from now on. Lists it, so not for a thread that may not wait.
    pub fn stream_cache_opened(&self, cache: Arc<dyn StreamCache>) {
        *self.cached.cache.lock() = Some(cache);
        if let Err(e) = self.stream_cache_read() {
            crate::alog::info(&format!("the stream cache's songs could not be read: {e}"));
        }
    }

    /// The song under `key` became whole in the stream cache. Its details are kept with it: a provider's
    /// song is in no index to look them up in later.
    pub fn stream_cached(&self, key: String) {
        let Some(id) = self.cached_item(&key) else { return };
        let Some(song) = self.session.song(&id).filter(|s| !s.title.is_empty()).or_else(|| self.indexed_song_of(&id)) else { return };
        let kept = self.db.lock().execute(&db::items::add_cached_sql(), rusqlite::params_from_iter(db::items::cached_params(&song, &key, db::now_ms())));
        if let Err(e) = kept {
            return crate::alog::info(&format!("{id} is cached, but could not be noted: {e}"));
        }
        let mut copies = self.cached.copies.lock();
        let keys = copies.entry(id).or_default();
        keys.retain(|k| *k != key);
        keys.insert(0, key);
    }
}

impl Core {
    /// A shared cache may report another profile's completion after a switch. Legacy
    /// keys without an owner cannot be attributed safely, even if a database row remains.
    fn cached_item(&self, key: &str) -> Option<ItemKey> {
        let (song, quality) = key.rsplit_once(':')?;
        let (id, owner) = song.split_once(ItemKey::SOURCE_MARK)?;
        if id.is_empty() || owner.is_empty() || quality.is_empty() || crate::is_radio(id) {
            return None;
        }
        if owner == self.id {
            return Some(ItemKey::own(id));
        }
        self.source(owner)?;
        Some(ItemKey { id: id.into(), source: Some(owner.into()) })
    }

    /// Brings the rows in line with what the cache holds: evicted songs go, and songs cached before they
    /// were noted here are taken from the index. A key another profile noted is left to that profile.
    fn stream_cache_read(&self) -> Result<()> {
        let Some(cache) = self.cached.cache.lock().clone() else { return Ok(()) };
        let whole: HashSet<String> = match cache.whole() {
            Ok(keys) => keys.into_iter().collect(),
            Err(e) => {
                // Not an empty cache: what is noted stays.
                crate::alog::info(&format!("the stream cache could not be listed: {e}"));
                return Ok(());
            }
        };
        let noted: HashSet<String> = {
            let c = self.db.lock();
            let mut st = c.prepare_cached("SELECT DISTINCT key FROM stream_cached")?;
            let rows = st.query_map([], |r| r.get(0))?;
            db::decoded(rows, "cached songs")?.into_iter().collect()
        };
        // A song may have become whole since the listing.
        let gone: Vec<&String> = noted.iter().filter(|k| {
            !k.contains(ItemKey::SOURCE_MARK) || (!whole.contains(*k) && cache.first_held(vec![k.to_string()]) == Ok(None))
        }).collect();
        let found: Vec<(String, Song)> = whole.iter().filter(|k| !noted.contains(*k)).filter_map(|k| Some((k.clone(), self.indexed_song_of(&self.cached_item(k)?)?))).collect();
        let mut c = self.db.lock();
        if !gone.is_empty() || !found.is_empty() {
            let tx = c.transaction()?;
            {
                let mut drop = tx.prepare_cached("DELETE FROM stream_cached WHERE key=?1")?;
                for key in gone {
                    drop.execute([key])?;
                }
                // When they were cached is not known: older than any that is.
                let mut add = tx.prepare_cached(&db::items::add_cached_sql())?;
                for (key, song) in &found {
                    add.execute(rusqlite::params_from_iter(db::items::cached_params(song, key, 0)))?;
                }
            }
            tx.commit()?;
        }
        let mut copies: HashMap<ItemKey, Vec<String>> = HashMap::new();
        {
            let mut st = c.prepare_cached(concat!("SELECT nullif(server, sid()), id, key FROM stream_cached WHERE server ", crate::db::in_profile!(), " ORDER BY ts DESC"))?;
            let rows = st.query_map([], |r| Ok((db::key_of(r, 0)?, r.get(2)?)))?;
            for (id, key) in db::decoded(rows, "cached songs")? {
                copies.entry(id).or_default().push(key);
            }
        }
        *self.cached.copies.lock() = copies;
        Ok(())
    }

    /// The songs the stream cache holds whole now, each once, newest first, without the finished downloads.
    pub fn cached_songs(&self) -> Result<Vec<Song>> {
        self.stream_cache_read()?;
        if self.cached.copies.lock().is_empty() {
            return Ok(Vec::new());
        }
        let c = self.db.lock();
        let mut st = c.prepare_cached(&format!(
            concat!(
                "SELECT {} FROM stream_cached i WHERE i.server ", crate::db::in_profile!(),
                " AND NOT EXISTS(SELECT 1 FROM downloads d WHERE d.server=i.server AND d.id=i.id AND d.done=1) ORDER BY i.ts DESC"
            ),
            db::items::SONG
        ))?;
        let mut songs = db::decoded(st.query_map([], |r| db::items::song(r, 0))?, "cached songs")?;
        // One song may be cached at several qualities.
        let mut seen = HashSet::new();
        songs.retain(|s| seen.insert(crate::Keyed::key(s)));
        Ok(songs)
    }

    /// The key of the newest whole copy of `id` in the stream cache, at whatever quality.
    pub fn cached_copy(&self, id: &ItemKey) -> Option<String> {
        let keys = self.cached.copies.lock().get(id).cloned()?;
        let cache = self.cached.cache.lock().clone()?;
        cache.first_held(keys).ok().flatten()
    }
}

/// A stream cache for tests: the keys it holds.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Shelf(pub Mutex<Vec<String>>);

#[cfg(test)]
impl Shelf {
    /// With this among its keys, it answers nothing but failures.
    pub(crate) const BROKEN: &'static str = "broken";
}

#[cfg(test)]
impl StreamCache for Shelf {
    fn whole(&self) -> std::result::Result<Vec<String>, StreamCacheFailure> {
        let keys = self.0.lock().clone();
        if keys.iter().any(|k| k == Shelf::BROKEN) { Err(StreamCacheFailure::Failed { detail: "broken".into() }) } else { Ok(keys) }
    }

    fn first_held(&self, keys: Vec<String>) -> std::result::Result<Option<String>, StreamCacheFailure> {
        self.whole().map(|held| keys.into_iter().find(|k| held.contains(k)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::client;
    use crate::client::NetProfile;

    fn song(id: &str) -> Song {
        Song { id: id.into(), title: format!("Title {id}"), ..Default::default() }
    }

    fn ids(core: &Core) -> Vec<String> {
        core.cached_songs().unwrap().into_iter().map(|s| s.id).collect()
    }

    #[test]
    fn removing_a_profile_does_not_transfer_its_cached_stream() {
        let dir = nori_testdir::TempDir::new("stream-owners");
        let db = dir.join("nori.db").display().to_string();
        let a = crate::providers::fake::source(db.clone(), "a");
        let b = crate::providers::fake::source(db, "b");
        let shelf = Arc::new(Shelf::default());
        let id = ItemKey::own("f-1");
        for c in [&a, &b] {
            db::index(&mut c.core.db.lock(), &[], &[], &[song(&id.id)]).unwrap();
        }
        let key = a.resolve(id.clone(), false, crate::transport::Network::Unmetered).unwrap().key;
        shelf.0.lock().push(key.clone());
        a.core.stream_cache_opened(shelf.clone());
        assert_eq!(ids(&a.core), ["f-1"]);
        db::forget_server(&b.core.db.lock(), "a").unwrap();
        b.core.stream_cache_opened(shelf.clone());
        assert!(ids(&b.core).is_empty());
        assert_eq!(b.core.cached_copy(&id), None);
        assert_ne!(b.resolve(id.clone(), false, crate::transport::Network::Unmetered).unwrap().key, key);
        b.core.stream_cached(key);
        assert_eq!(b.core.cached_copy(&id), None);
    }

    #[test]
    fn legacy_streams_are_ignored_even_with_an_existing_row() {
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        let shelf = Arc::new(Shelf::default());
        let old = song("old");
        db::index(&mut c.core.db.lock(), &[], &[], &[old.clone(), song("untracked")]).unwrap();
        c.core.db.lock().execute(&db::items::add_cached_sql(), rusqlite::params_from_iter(db::items::cached_params(&old, "old:0", 1))).unwrap();
        *shelf.0.lock() = vec!["old:0".into(), "untracked:0".into()];
        c.core.stream_cache_opened(shelf);
        c.core.stream_cached("old:0".into());
        assert_eq!(c.core.cached_copy(&ItemKey::own("old")), None);
        assert!(ids(&c.core).is_empty());
    }

    #[test]
    fn a_group_and_its_member_share_one_stream() {
        let dir = nori_testdir::TempDir::new("stream-member");
        let db = dir.join("nori.db").display().to_string();
        let group = crate::providers::fake::source(db.clone(), "group");
        let member = crate::providers::fake::source(db, "member");
        group.core.source_added("member".into(), member.clone()).unwrap();
        let own = ItemKey::own("f-1");
        let from_member = member.core.stream_cache_item(own.clone());
        let key = member.resolve(own.clone(), false, crate::transport::Network::Unmetered).unwrap().key;
        assert_eq!(group.resolve(from_member.clone(), false, crate::transport::Network::Unmetered).unwrap().key, key);
        assert_eq!(group.core.stream_cache_item(from_member.clone()), from_member);
        let shelf = Arc::new(Shelf::default());
        shelf.0.lock().push(key.clone());
        group.core.stream_cache_opened(shelf.clone());
        group.core.session.register(vec![Song { source: from_member.source.clone(), ..song("f-1") }]);
        group.core.stream_cached(key.clone());
        assert_eq!(group.core.cached_copy(&from_member), Some(key.clone()));
        assert_eq!(group.core.cached_copy(&own), None);
        member.core.stream_cache_opened(shelf);
        assert_eq!(member.core.cached_copy(&own), Some(key));
    }

    #[test]
    fn follows_what_the_cache_holds() {
        let (c, _) = client(NetProfile { url: "h".into(), ..Default::default() });
        let shelf = Arc::new(Shelf::default());
        // Whole before its completion was noted: known through the index; without it, nothing to show.
        crate::db::index(&mut c.core.db.lock(), &[], &[], &[song("old")]).unwrap();
        *shelf.0.lock() = vec!["old\u{1f}t:0".into(), "unknown\u{1f}t:0".into()];
        c.core.stream_cache_opened(shelf.clone());
        assert_eq!(ids(&c.core), ["old"]);

        // A provider's song is in no index: its details are the queue's.
        c.core.session.register(vec![song("ext-deezer-1")]);
        for key in ["ext-deezer-1\u{1f}t:0", "ext-deezer-1\u{1f}t:192opus"] {
            shelf.0.lock().push(key.into());
            c.core.stream_cached(key.into());
        }
        let provider = ItemKey::own("ext-deezer-1");
        assert_eq!(c.core.cached_copy(&provider).as_deref(), Some("ext-deezer-1\u{1f}t:192opus"), "the newest copy");
        assert_eq!(ids(&c.core), ["ext-deezer-1", "old"], "newest first, two copies once");
        assert_eq!(c.core.cached_songs().unwrap()[0].title, "Title ext-deezer-1");

        // A cache that can't be read is not an empty one: what is noted outlives it.
        let held = std::mem::replace(&mut *shelf.0.lock(), vec![Shelf::BROKEN.into()]);
        assert_eq!((ids(&c.core).len(), c.core.cached_copy(&provider)), (2, None));
        *shelf.0.lock() = held;
        assert_eq!(ids(&c.core), ["ext-deezer-1", "old"]);

        // Evicted without a word: gone at once, copy by copy.
        shelf.0.lock().retain(|k| k != "ext-deezer-1\u{1f}t:192opus");
        assert_eq!(c.core.cached_copy(&provider).as_deref(), Some("ext-deezer-1\u{1f}t:0"));
        shelf.0.lock().retain(|k| k == "old\u{1f}t:0");
        assert_eq!((c.core.cached_copy(&provider), ids(&c.core)), (None, vec!["old".to_string()]));

        // Downloaded, it is a download's.
        c.core.download_queue(vec![song("old")]).unwrap();
        c.core.download_done(ItemKey::own("old")).unwrap();
        assert!(ids(&c.core).is_empty());
    }
}
