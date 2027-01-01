//! Favorites kept on this device, for a profile whose provider's account can't keep them
//! (`ProfileRules::stars_here`): a seal keeps the item's record in the profile's database
//! (`nori_db::favorites`), and the favorites list them after the source's. They are never indexed or
//! synced, and a seal asks nothing of the source when this session showed the item.
//!
//! The profile's own playlists are sealed here in every profile, as no Subsonic server can star a
//! playlist: their seal marks them where the source lists them, with when it was made.

use crate::cache_policy::{records, Page, Read};
use crate::client::{Client, NetResult, Starrable};
use crate::db::favorites::{self, Favorite};
use crate::stars::Ids;
use crate::transport::NetError;
use crate::{Album, Artist, Core, Result, Song, Starred};

/// An item's record, as a favorite kept here holds it.
pub(crate) enum Record {
    Song(Box<Song>),
    Album(Box<Album>),
    Artist(Artist),
}

impl Record {
    /// The record of item `id` of `kind` that `page` shows.
    pub(crate) fn in_page(page: &mut Page, kind: Starrable, id: &str) -> Option<Record> {
        records(page).find_map(|(songs, albums, artists)| match kind {
            Starrable::Song => songs.iter().find(|s| s.id == id).map(|s| Record::Song(Box::new(s.clone()))),
            Starrable::Album => albums.iter().find(|a| a.id == id).map(|a| Record::Album(Box::new(a.clone()))),
            Starrable::Artist => artists.iter().find(|a| a.id == id).map(|a| Record::Artist(a.clone())),
            Starrable::Playlist => None,
        })
    }

    fn seal(&self, id: String, ms: i64) -> rusqlite::Result<Favorite> {
        match self {
            Record::Song(s) => Favorite::new(Starrable::Song, id, s, ms),
            Record::Album(a) => Favorite::new(Starrable::Album, id, a, ms),
            Record::Artist(a) => Favorite::new(Starrable::Artist, id, a, ms),
        }
    }
}

/// Where the source has the record of an item of `kind`.
fn lookup(kind: Starrable, id: String) -> Read {
    match kind {
        Starrable::Song => Read::SongById { id },
        Starrable::Album => Read::AlbumById { id },
        Starrable::Artist => Read::ArtistById { id },
        Starrable::Playlist => Read::PlaylistById { id },
    }
}

impl Core {
    /// Reads which items the profile keeps here, when its provider keeps any, and which of its own
    /// playlists are sealed here.
    pub(crate) fn load_favorites_here(&self) -> Result<()> {
        let mut playlists = std::collections::HashMap::new();
        let mut kept = Ids::default();
        let here = self.provider().favorites_here();
        favorites::seals(&self.db.lock(), |kind, id, ms| {
            if kind == Starrable::Playlist {
                playlists.insert(id.to_owned(), ms);
            } else if here {
                kept.set(kind, id, true);
            }
        })?;
        *self.playlists_here.lock() = playlists;
        *self.here.lock() = kept;
        Ok(())
    }

    /// The favorites kept here, the newest sealed first, each marked starred when it was sealed.
    fn favorites_here(&self) -> Result<Starred> {
        Ok(kept_items(favorites::favorites(&self.db.lock())?))
    }

    /// When the profile's own playlist `id` was sealed here, if it is.
    pub(crate) fn playlist_sealed_here(&self, id: &str) -> Option<i64> {
        self.playlists_here.lock().get(id).copied()
    }

    /// The source's favourites with those kept here after them, when the provider keeps any; the items
    /// kept here are read anew (a restore may have added some).
    pub(crate) fn with_favorites_here(&self, source: Starred) -> Starred {
        if !self.provider().favorites_here() {
            return source;
        }
        match self.favorites_here() {
            Ok(kept) => {
                *self.here.lock() = Ids::of(&kept);
                crate::stars::with_here(source, kept)
            }
            Err(e) => {
                crate::alog::info(&format!("favorites kept here: {e}"));
                source
            }
        }
    }
}

/// The songs, albums and artists of `rows`, as their records say, each starred when it was sealed. The
/// playlists sealed here mark those the source lists instead ([`Core::playlist_sealed_here`]).
fn kept_items(rows: Vec<Favorite>) -> Starred {
    let mut kept = Starred::default();
    for f in rows {
        match f.kind {
            Starrable::Song => kept.songs.extend(f.record().map(|s| Song { starred: true, starred_at: Some(f.sealed_ms), ..s })),
            Starrable::Album => kept.albums.extend(f.record().map(|a| Album { starred: true, starred_at: Some(f.sealed_ms), ..a })),
            Starrable::Artist => kept.artists.extend(f.record().map(|a| Artist { starred: true, starred_at: Some(f.sealed_ms), ..a })),
            Starrable::Playlist => {}
        }
    }
    kept
}

impl Client {
    /// Seals (`on`) or unseals item `id` of `kind` on this device. A seal keeps the record this session
    /// showed of the item, else the one the source has for it (a read of its page, never a stream).
    pub(crate) async fn star_here(&self, kind: Starrable, id: &str, on: bool) -> NetResult<()> {
        if kind == Starrable::Playlist {
            return self.seal_playlist_here(id, on);
        }
        if !on {
            favorites::drop(&self.core.db.lock(), kind, id)?;
            self.core.here.lock().set(kind, id, false);
            return Ok(());
        }
        let Some(record) = self.record_of(kind, id).await? else { return Err(NetError::Http { status: 404 }) };
        let kept = record.seal(id.to_string(), crate::db::now_ms())?;
        favorites::keep(&self.core.db.lock(), &kept)?;
        self.core.here.lock().set(kind, id, true);
        Ok(())
    }

    /// Seals (`on`) or unseals the profile's own playlist `id` on this device: no record, as the seal
    /// marks the playlist where its source lists it. The lists that show it are stale after, as after a
    /// seal the account took ([`Client::star_moved`]), so it moves to its place in the Favorite order.
    fn seal_playlist_here(&self, id: &str, on: bool) -> NetResult<()> {
        {
            let db = self.core.db.lock();
            if on {
                let sealed_ms = crate::db::now_ms();
                favorites::keep(&db, &Favorite::playlist(id.to_string(), sealed_ms))?;
                self.core.playlists_here.lock().insert(id.to_string(), sealed_ms);
            } else {
                favorites::drop(&db, Starrable::Playlist, id)?;
                self.core.playlists_here.lock().remove(id);
            }
        }
        self.star_moved(Starrable::Playlist, None)?;
        Ok(())
    }

    /// Whether a seal of playlist `id` is kept on this device: one sealed here already, every playlist
    /// where the account keeps none, nori's own, and one the source lists without a seal of its own
    /// (the account's, where it saves others' to its library).
    pub(crate) fn seals_playlist_here(&self, id: &str) -> bool {
        self.core.playlist_sealed_here(id).is_some()
            || !self.core.provider().keeps_favorites(Starrable::Playlist)
            || self.core.rules().stars_here
            || self.core.mixed_playlist(id.to_string()).ok().flatten().is_some()
            || self.known_playlist(id).is_some_and(|p| p.starred.is_none())
    }

    /// The record of item `id` of `kind`: the queue's or a download's song, else one a page kept this
    /// session shows, else the source's page of it.
    async fn record_of(&self, kind: Starrable, id: &str) -> NetResult<Option<Record>> {
        if let Some(s) = (kind == Starrable::Song).then(|| self.stored_song_of(id)).flatten() {
            return Ok(Some(Record::Song(Box::new(s))));
        }
        if let Some(r) = self.kept_record(kind, id) {
            return Ok(Some(r));
        }
        Ok(self.cached_or_fetched(lookup(kind, id.to_string())).await?.and_then(|mut page| Record::in_page(&mut page, kind, id)))
    }
}
