//! A small account library. The profile name selects a revision or a failure
//! for the host tests. Search can find songs outside this collection.

use nori_plugin_sdk::library_index::{Batch, Snapshot};
use nori_plugin_sdk::types::{Album, Artist, Error, ErrorKind, Song};
use nori_plugin_sdk::LibraryIndex;

use super::{song, Test};

#[derive(Default)]
pub(super) struct Library {
    pub user: Option<String>,
    revision: String,
}

impl Library {
    pub fn open(&mut self, profile: &super::provider::Profile) {
        self.user = (!profile.user.is_empty()).then(|| profile.user.clone());
        self.revision = profile.name.clone();
    }
}

impl LibraryIndex for Test {
    fn scope(&mut self) -> Option<String> {
        if self.library.revision == "pick" && self.channel == 0 {
            return None;
        }
        self.library.user.as_ref().map(|user| format!("{user}/{}", self.channel))
    }

    fn state(&mut self) -> Result<Snapshot, Error> {
        let revision = self.library.revision.clone();
        let songs = match revision.as_str() {
            "empty" => return Ok(Snapshot { revision, artists: 0, albums: 0, songs: 0 }),
            "edited" => 1,
            _ => 2,
        };
        Ok(Snapshot { revision, artists: 1, albums: 1, songs })
    }

    fn page(&mut self, revision: String, cursor: Option<String>, limit: u32) -> Result<Batch, Error> {
        let fail = || Error { kind: ErrorKind::Network, detail: "snapshot unavailable".into() };
        if revision != self.library.revision || limit == 0 {
            return Err(fail());
        }
        let mut batch = Batch { artists: vec![], albums: vec![], songs: vec![], next: None };
        let track = |id: &str, title: &str| Song {
            id: id.into(), artist: "Arden".into(), artist_id: Some("artist".into()),
            album: "Meadow".into(), album_id: Some("album".into()), ..song(title.into())
        };
        match cursor.as_deref() {
            None if revision == "empty" => {}
            None => {
                batch.artists.push(Artist { id: "artist".into(), name: "Arden".into(), cover: None, image_url: None, album_count: Some(1), starred: false, external: false });
                batch.next = Some("album".into());
            }
            Some("album") => {
                batch.albums.push(Album {
                    id: "album".into(), name: "Meadow".into(), artist: "Arden".into(), artist_id: Some("artist".into()),
                    cover: None, song_count: self.state()?.songs, duration: 0, year: 2020, released: None, kind: None, genre: None, starred: false, external: false,
                });
                batch.next = Some("first".into());
            }
            Some("first") => {
                batch.songs.push(track("a", if revision == "original" { "Brook" } else { "River" }));
                if revision != "edited" { batch.next = Some("last".into()); }
            }
            Some("last") => match revision.as_str() {
                "held" => {
                    super::fetch("https://allowed.example/last-page");
                    return Err(fail());
                }
                "broken" => return Err(fail()),
                "short" => {}
                "duplicate" => batch.songs.push(track("a", "Duplicate")),
                "external" => batch.songs.push(track("ext-song", "Outside")),
                "cycle" => {
                    batch.songs.push(track("b", "Forest"));
                    batch.next = Some("first".into());
                }
                _ => {
                    batch.songs.push(track("b", "Forest"));
                    if revision == "moving" { self.library.revision = "changed".into(); }
                }
            },
            _ => return Err(fail()),
        }
        Ok(batch)
    }
}
