//! Run with tools/subsonic/run.py. It owns the disposable account and the generated songs.

use std::io::Read as _;
use std::sync::Arc;

use nori_core::browse::AlbumSort;
use nori_core::cache_policy::{Page, Read};
use nori_core::client::{login_check, Client, NetProfile, Starrable, Write};
use nori_core::transport::{block_on, NetError};
use nori_core::{Core, Keyed, ServerConfig};
use nori_engine::ByteSource;
use nori_http::Http;

#[test]
#[ignore = "requires the disposable servers from tools/subsonic/run.py"]
fn server() {
    let server = std::env::var("NORI_TEST_SERVER").unwrap();
    let http = Http::new();
    let mut config = ServerConfig {
        url: std::env::var("NORI_TEST_URL").unwrap(),
        user: std::env::var("NORI_TEST_USER").unwrap(),
        password: std::env::var("NORI_TEST_PASSWORD").unwrap(),
        // Supysonic 0.7.9 predates token authentication and reports missing p (10), not 41.
        legacy_auth: server == "supysonic",
        ..Default::default()
    };
    assert_eq!(url::Url::parse(&config.url).unwrap().host_str(), Some("127.0.0.1"));
    let login = block_on(login_check(http.clone(), config.clone(), String::new()));
    if server == "subtidal" {
        // A public ping succeeds even with no upstream session.
        assert!(matches!(&login, Err(NetError::Api { code: 0, reason }) if reason.contains("/setup")), "{login:?}");
    } else {
        config.legacy_auth |= login.expect("sign in");
        library(&server, &http, &config);
    }

    let wrong = ServerConfig { password: "wrong".into(), ..config };
    let refused = block_on(login_check(http, wrong, String::new()));
    assert!(matches!(refused, Err(NetError::Api { code: 40, .. } | NetError::Http { status: 401 | 403 })), "wrong password: {refused:?}");
}

fn library(server: &str, http: &Arc<Http>, config: &ServerConfig) {
    let open = || {
        let core = Core::new(String::new(), "fixture".into(), Arc::default()).unwrap();
        let url = core.configure(config.clone()).unwrap();
        let client = Client::new(core, http.clone(), Default::default());
        client.set_profile(NetProfile { url, ..Default::default() });
        client
    };
    let client = open();
    let read = |r: Read| block_on(client.read_now(r.clone())).unwrap_or_else(|e| panic!("{r:?}: {e:?}"));
    let write = |w: Write| block_on(client.write(w.clone())).unwrap_or_else(|e| panic!("{w:?}: {e:?}"));

    let Page::Folders { v } = read(Read::MusicFolders) else { panic!() };
    assert!(!v.is_empty());
    let indexed = block_on(client.sync_library()).expect("sync");
    if server == "navidrome" {
        assert_eq!(indexed.songs, 3);
        assert_eq!(v.len(), 2);
        // Keep the same index while hiding either library, then show both again.
        let other = v.iter().find(|f| f.name == "Other").unwrap();
        let music = v.iter().find(|f| f.id != other.id).unwrap();
        for (ids, expected) in [
            (vec![other.id.clone()], vec!["Other Signals"]),
            (vec![music.id.clone()], vec!["Test Signals"]),
            (vec![], vec!["Other Signals", "Test Signals"]),
        ] {
            client.set_profile(NetProfile { url: config.url.clone(), music_folder_ids: ids, ..Default::default() });
            assert!(block_on(client.sync_due()));
            block_on(client.sync_automatic(false)).expect("sync changed selection");
            let albums = client.core().albums_indexed(AlbumSort::ByName, false, 0, 10).unwrap();
            assert_eq!(albums.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), expected);
        }
    } else {
        assert_eq!(indexed.songs, 2, "{indexed:?}");
    }
    let Page::Artists { v } = read(Read::ArtistIndex) else { panic!() };
    let artist = v.iter().find(|a| a.name == "Nori Quartet").expect("artist index");
    let Page::ArtistPage { v } = read(Read::ArtistById { id: artist.id.clone() }) else { panic!() };
    assert!(v.albums.iter().any(|a| a.name == "Test Signals"));
    let Page::Found { v } = read(Read::Search { query: "Beacon".into(), songs: 10, albums: 0, artists: 0 }) else { panic!() };
    let song = v.songs.iter().find(|s| s.title == "Beacon" && !s.is_provider()).expect("search for Beacon");
    assert!(!song.id.is_empty());
    let Page::OneSong { v: Some(detail) } = read(Read::SongById { id: song.id.clone() }) else { panic!("song detail") };
    assert_eq!(detail.title, song.title);
    let albums = read(Read::AlbumList { kind: AlbumSort::ByName, size: 10, offset: 0, genre: None }).albums();
    let album = albums.iter().find(|a| a.name == "Test Signals").expect("album list");
    let tracks = read(Read::AlbumById { id: album.id.clone() }).songs();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].id, song.id);
    assert_eq!(tracks[1].title, "Lantern");

    let target = client.resolve(song.key(), false, nori_core::transport::Network::Unmetered).unwrap();
    let original = std::fs::read(std::env::var_os("NORI_TEST_TRACK").unwrap()).unwrap();
    let mut bytes = Vec::new();
    http.open(&target.url, 0).unwrap().reader.take(original.len() as u64 + 1).read_to_end(&mut bytes).unwrap();
    assert!(bytes == original, "stream differs from the original MP3 ({} bytes received)", bytes.len());

    // A new client has no optimistic edits, cached pages or queued writes.
    for on in [true, false] {
        write(Write::Star { kind: Starrable::Song, id: song.id.clone(), on });
        let favorites = block_on(open().read_now(Read::StarredItems)).expect("favorites").songs();
        assert_eq!(favorites.iter().any(|s| s.id == song.id), on);
    }

    let name = "Test & music";
    write(Write::CreatePlaylist { name: name.into(), song_ids: vec![song.id.clone()] });
    let playlists = || {
        let Page::Playlists { v } = block_on(open().read_now(Read::PlaylistList)).expect("list playlists") else { panic!() };
        v.into_iter().find(|p| p.name == name)
    };
    let id = playlists().expect("created playlist").id;
    write(Write::AddToPlaylist { id: id.clone(), song_ids: vec![tracks[1].id.clone()] });
    let listed = block_on(open().read_now(Read::PlaylistById { id: id.clone() })).expect("playlist entries").songs();
    assert_eq!(listed.iter().map(|s| &s.id).collect::<Vec<_>>(), [&song.id, &tracks[1].id]);
    write(Write::DeletePlaylist { id });
    assert!(playlists().is_none());
}
