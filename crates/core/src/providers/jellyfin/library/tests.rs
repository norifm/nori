use super::*;
use crate::{client::tests::block, providers::jellyfin::tests::logged_in};

const VIEWS: &str = r#"{"Items":[
    {"Id":"main","Name":"Recordings","Type":"CollectionFolder","CollectionType":"music"},
    {"Id":"other","Name":"Family","Type":"CollectionFolder","CollectionType":"music"},
    {"Id":"videos","Name":"Videos","Type":"CollectionFolder","CollectionType":"movies"}
],"TotalRecordCount":3}"#;
const EMPTY: &str = r#"{"Items":[],"TotalRecordCount":0}"#;

#[test]
fn a_complete_walk_of_selected_music_prunes_only_after_the_last_page() {
    let (c, wire) = logged_in();
    c.profile.write().music_folder_ids = vec!["main".into()];
    wire.route("/UserViews?", VIEWS);
    wire.route("includeItemTypes=Playlist", EMPTY);
    wire.route("/Artists?", r#"{"Items":[{"Id":"ar","Name":"Band","Type":"MusicArtist","AlbumCount":1}],"TotalRecordCount":1}"#);
    wire.route("includeItemTypes=MusicAlbum", r#"{"Items":[{"Id":"al","Name":"Show","Type":"MusicAlbum","AlbumArtist":"Band","ChildCount":2}],"TotalRecordCount":1}"#);
    let first = r#"{"Items":[{"Id":"a","Name":"One","Type":"Audio","AlbumId":"al","Album":"Show","ArtistItems":[{"Id":"ar","Name":"Band"}],
        "AlbumPrimaryImageTag":"tag","RunTimeTicks":350000000,"Container":"flac","UserData":{"IsFavorite":true},
        "Genres":["First","Second"],"MediaSources":[{"Size":548565,"MediaStreams":[{"Type":"Audio","SampleRate":44100,"Channels":2,"BitDepth":16,"BitRate":125386}]}]}],
        "StartIndex":0,"TotalRecordCount":2}"#;
    wire.route("sortBy=DateCreated", first);
    wire.answer(first);
    wire.answer(r#"{"Items":[{"Id":"b","Name":"Two","Type":"Audio","AlbumId":"al"}],"StartIndex":1,"TotalRecordCount":2}"#);
    let stats = block(c.sync_library()).unwrap();
    assert_eq!((stats.artists, stats.albums, stats.songs), (1, 1, 2));
    let calls = wire.asked();
    assert!(calls.iter().any(|u| u.contains("startIndex=1")));
    assert!(calls.iter().all(|u| !u.contains("/Audio/") && !u.contains("parentId=other") && !u.contains("parentId=videos")));
    let song = c.core.indexed_song("a").unwrap();
    assert_eq!((song.duration, song.sampling_rate, song.bit_depth, song.channel_count, song.bit_rate, song.size), (35, 44_100, 16, 2, 125, 548_565));
    assert_eq!(song.artist, "Band");
    assert_eq!(song.artist_id.as_deref(), Some("ar"));
    assert!(song.starred);
    assert_eq!(song.genres, ["First", "Second"]);
    assert_eq!(song.cover_art.as_deref(), Some("al:tag"));
    let cover = c.core.cover_address(song.cover_art.unwrap(), 320).unwrap();
    assert!(cover.contains("/Items/al/Images/Primary?") && cover.contains("tag=tag"));
    assert!(c.index_current());

    // Retagging the older song leaves both parts of the automatic check unchanged.
    assert!(!block(c.sync_due()));
    assert!(block(c.sync_asked()));
    wire.answer(first);
    wire.answer(r#"{"Items":[{"Id":"b","Name":"Retagged","Type":"Audio","AlbumId":"al"}],"StartIndex":1,"TotalRecordCount":2}"#);
    block(c.sync_automatic(false)).unwrap();
    assert_eq!(c.core.indexed_song("b").unwrap().title, "Retagged");
    // Browsers without pull-to-refresh catch older edits on the next daily walk.
    assert!(!block(c.sync_due()));
    c.core.kv_put(crate::providers::SYNCED_AT, "1");
    c.core.kv_put(crate::providers::STATE_CHECKED, "1");
    assert!(block(c.sync_due()));

    // The latest-item query can time out even when ordinary library pages work.
    wire.unroute("sortBy=DateCreated");
    wire.answers.lock().push_back(Ok((504, Vec::new())));
    assert!(block(c.sync_asked()));
    wire.answer(first);
    wire.answer(r#"{"Items":[{"Id":"b","Name":"Recovered","Type":"Audio","AlbumId":"al"}],"StartIndex":1,"TotalRecordCount":2}"#);
    block(c.sync_automatic(false)).unwrap();
    assert_eq!(c.core.indexed_song("b").unwrap().title, "Recovered");
    wire.route("sortBy=DateCreated", first);

    wire.answer(r#"{"Items":[{"Id":"other-song","Type":"Audio","Name":"Different folder"},
        {"Id":"a","Type":"Audio","Name":"One"},{"Id":"b","Type":"Audio","Name":"Two"}],"TotalRecordCount":3}"#);
    let mix = block(c.read_now(Read::SimilarSongs { id: "a".into(), count: 10 })).unwrap().songs();
    assert_eq!(mix.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b"]);

    wire.answer(first);
    wire.answer(r#"{"Items":[],"StartIndex":1,"TotalRecordCount":2}"#);
    assert!(block(c.sync_library()).is_err());
    assert!(c.core.indexed_song("b").is_some(), "a truncated reply should not forget the last song");
    wire.answer(&first.replace("\"TotalRecordCount\":2", "\"TotalRecordCount\":1"));
    assert_eq!(block(c.sync_library()).unwrap().songs, 1);
    assert!(c.core.indexed_song("b").is_none());
}

#[test]
fn an_interrupted_refresh_retries_even_if_the_newest_song_has_not_changed() {
    let (c, wire) = logged_in();
    c.profile.write().music_folder_ids = vec!["main".into()];
    wire.route("/UserViews?", VIEWS);
    wire.route("includeItemTypes=Playlist", EMPTY);
    wire.route("/Artists?", EMPTY);
    wire.route("includeItemTypes=MusicAlbum", EMPTY);
    let newest = r#"{"Items":[{"Id":"a","Name":"Newest","Type":"Audio"}],"TotalRecordCount":2}"#;
    wire.route("sortBy=DateCreated", newest);
    wire.answer(newest);
    wire.answer(r#"{"Items":[{"Id":"b","Name":"Old","Type":"Audio"}],"StartIndex":1,"TotalRecordCount":2}"#);
    block(c.sync_library()).unwrap();
    assert!(!block(c.sync_due()));

    let replacement = r#"{"Items":[{"Id":"c","Name":"Another","Type":"Audio"}],"TotalRecordCount":2}"#;
    wire.answer(replacement);
    wire.answer(r#"{"Items":[],"StartIndex":1,"TotalRecordCount":2}"#);
    assert!(block(c.sync_library()).is_err());
    assert!(c.core.indexed_song("c").is_some());
    assert!(c.core.indexed_song("b").is_some());

    *wire.metered.lock() = true;
    let asked = wire.asked().len();
    assert!(!block(c.sync_due()));
    assert_eq!(wire.asked().len(), asked);
    *wire.metered.lock() = false;
    assert!(block(c.sync_due()), "the same song count and newest song cannot rule out a partial index");
    wire.answer(replacement);
    wire.answer(r#"{"Items":[{"Id":"a","Name":"Newest","Type":"Audio"}],"StartIndex":1,"TotalRecordCount":2}"#);
    assert_eq!(block(c.sync_automatic(false)).unwrap().songs, 2);
    assert!(c.core.indexed_song("b").is_none());
    assert!(!block(c.sync_due()));
}

#[test]
fn malformed_views_and_inconsistent_empty_replies_preserve_the_old_index() {
    let (c, wire) = logged_in();
    c.profile.write().music_folder_ids = vec!["main".into()];
    wire.route("/UserViews?", VIEWS);
    wire.route("includeItemTypes=Playlist", EMPTY);
    wire.route("/Artists?", EMPTY);
    wire.route("includeItemTypes=MusicAlbum", EMPTY);
    let track = r#"{"Items":[{"Id":"a","Name":"One","Type":"Audio"}],"TotalRecordCount":1}"#;
    wire.route("sortBy=DateCreated", track);
    wire.answer(track);
    assert_eq!(block(c.sync_library()).unwrap().songs, 1);
    for bad in [
        r#"{"Items":[]}"#, r#"{"TotalRecordCount":0}"#,
        r#"{"Items":[{"Id":"a","Name":"One"}],"TotalRecordCount":1}"#,
        r#"{"Items":[{"Id":"a","Name":"One","Type":"Audio"}],"TotalRecordCount":1,"StartIndex":1}"#,
        EMPTY, // The independent 1-song probe still sees a song.
    ] {
        wire.answer(bad);
        assert!(block(c.sync_library()).is_err());
        assert!(c.core.indexed_song("a").is_some());
    }
    wire.unroute("/UserViews?");
    for bad in [r#"{"Items":[],"TotalRecordCount":1}"#, EMPTY] {
        wire.route("/UserViews?", bad);
        assert!(block(c.sync_library()).is_err());
        assert!(c.core.indexed_song("a").is_some());
        wire.unroute("/UserViews?");
    }
    wire.route("/UserViews?", VIEWS);
    wire.unroute("sortBy=DateCreated");
    wire.route("includeItemTypes=Audio", EMPTY);
    assert_eq!(block(c.sync_library()).unwrap().songs, 0);
    assert!(c.core.indexed_song("a").is_none());
}

#[test]
fn a_playlist_can_repeat_a_song_across_pages_and_stays_playable_offline() {
    let (c, wire) = logged_in();
    wire.route("/Items/list?", r#"{"Id":"list","Type":"Playlist","Name":"Twice","ChildCount":1,"ImageTags":{"Primary":"new-art"}}"#);
    for start in [0, 1] {
        wire.answer(&format!(r#"{{"Items":[{{"Id":"a","Name":"One","Type":"Audio","PlaylistItemId":"entry-{start}"}}],"StartIndex":{start},"TotalRecordCount":2}}"#));
    }
    let read = Read::PlaylistById { id: "list".into() };
    let Some(Page::PlaylistPage { v }) = block(c.read_fetch(read, None, None)).unwrap() else { panic!("no playlist") };
    assert_eq!(v.playlist.song_count, Some(2));
    assert_eq!(v.playlist.cover_art.as_deref(), Some("list:new-art"));
    let songs = block(c.read_now(Read::PlaylistSongs { id: "list".into() })).unwrap().songs();
    assert_eq!(songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["a", "a"]);
}

#[test]
fn song_lyrics_keep_jellyfin_ticks_and_utf16_word_offsets() {
    let (c, wire) = logged_in();
    wire.answer(r#"{"Metadata":{"Offset":2500000},"Lyrics":[
        {"Text":"background","Start":10000000},
        {"Text":"🎵 now","Start":10000000,"Cues":[{"Position":0,"EndPosition":2,"Start":10000000,"End":11000000},
         {"Position":3,"EndPosition":6,"Start":11000000}]},{"Text":"later","Start":42500000}]}"#);
    let Page::LyricsPage { v } = block(c.read_now(Read::LyricsBySong { song_id: "a".into() })).unwrap() else { panic!("no lyrics") };
    assert!(v.synced && v.word_timed);
    assert!(v.lines[0].words.is_empty());
    assert_eq!((v.lines[1].start_ms, v.lines[2].start_ms), (750, 4000));
    let word = &v.lines[1].words[1];
    assert_eq!((word.start, word.end, word.start_ms, word.end_ms), (3, 6, 850, 4000));
}

#[test]
fn cached_favorites_keep_the_filtered_artists_and_account_playlists() {
    let (c, wire) = logged_in();
    c.profile.write().music_folder_ids = vec!["main".into()];
    wire.route("/UserViews?", VIEWS);
    wire.route("/Artists?", r#"{"Items":[{"Id":"ar","Name":"Band","Type":"MusicArtist","UserData":{"IsFavorite":false}}],"TotalRecordCount":1}"#);
    wire.route("includeItemTypes=Playlist", r#"{"Items":[{"Id":"pl","Name":"List","Type":"Playlist","UserData":{"IsFavorite":true}}],"TotalRecordCount":1}"#);
    wire.route("includeItemTypes=MusicAlbum", EMPTY);
    wire.route("includeItemTypes=Audio", EMPTY);
    block(c.read_fetch(Read::StarredItems, None, None)).unwrap();
    let Some(Page::StarredPage { v }) = c.read_stored(Read::StarredItems).unwrap().page else { panic!("no favorites") };
    assert!(v.artists[0].starred);
    assert_eq!(v.playlists[0].starred, Some(true));
    assert!(wire.asked().iter().filter(|u| !u.contains("/UserViews?")).all(|u| u.contains("isFavorite=true") && !u.contains("parentId=other")));
}

#[test]
fn recent_account_tracks_use_the_last_play_without_inventing_repeat_plays() {
    use crate::browse::{ServerHistory, StatsPeriod, StatsSource};
    let (c, wire) = logged_in();
    wire.route("/UserViews?", VIEWS);
    wire.route("parentId=main", r#"{"Items":[{"Id":"a","Type":"Audio","Name":"A","UserData":{"PlayCount":5,"LastPlayedDate":"2025-03-01T00:00:00Z"}}],"TotalRecordCount":1}"#);
    wire.route("parentId=other", r#"{"Items":[{"Id":"b","Type":"Audio","Name":"B","UserData":{"PlayCount":2,"LastPlayedDate":"2025-04-04T00:00:00Z"}}],"TotalRecordCount":1}"#);
    let page = block(c.listening_stats(StatsPeriod::AllTime, StatsSource::ServerAccount, 0, true)).unwrap();
    assert_eq!(page.server, Some(ServerHistory::Recent));
    assert_eq!(page.stats.plays, 2);
    assert_eq!(page.stats.top_songs[0].song.id, "b");
    assert!(wire.asked()[1..].iter().all(|u| u.contains("isPlayed=true") && u.contains("sortBy=DatePlayed")));
    assert!(c.core.indexed_song("b").is_none());
}

#[test]
fn search_more_combines_music_libraries_before_applying_the_offset() {
    let (c, wire) = logged_in();
    wire.route("/UserViews?", VIEWS);
    wire.route("parentId=main", r#"{"Items":[{"Id":"a","Type":"Audio","Name":"A"},{"Id":"c","Type":"Audio","Name":"C"}],"TotalRecordCount":2}"#);
    wire.route("parentId=other", r#"{"Items":[{"Id":"b","Type":"Audio","Name":"B"}],"TotalRecordCount":1}"#);
    let read = Read::SearchMore { query: "ab & cd".into(), kind: SearchKind::Songs, offset: 1, count: 1 };
    let Page::Found { v } = block(c.read_now(read)).unwrap() else { panic!("no matches") };
    assert_eq!(v.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b"]);
    let calls = wire.asked();
    assert_eq!(calls.len(), 3);
    assert!(calls[1..].iter().all(|u| u.contains("searchTerm=ab%20%26%20cd") && u.contains("startIndex=0") && u.contains("limit=2")));
}

#[test]
fn paging_frequent_albums_keeps_jellyfins_order_within_ties() {
    let (c, wire) = logged_in();
    wire.route("/UserViews?", VIEWS);
    wire.route("parentId=other", r#"{"Items":[{"Id":"b","Type":"MusicAlbum","Name":"Blue","UserData":{"PlayCount":2}}],"TotalRecordCount":1}"#);
    // The server sorts by play count alone. The tied albums arrive in reverse title order.
    let first = r#"{"Id":"z","Type":"MusicAlbum","Name":"Zen","UserData":{"PlayCount":5}}"#;
    let second = r#"{"Id":"a","Type":"MusicAlbum","Name":"Amber","UserData":{"PlayCount":5}}"#;
    let order = crate::browse::AlbumOrder { sort: AlbumSort::Frequent, reversed: false };
    let mut ids = Vec::new();
    for offset in 0..3 {
        let albums = if offset == 0 { first.to_string() } else { format!("{first},{second}") };
        wire.answer(&format!(r#"{{"Items":[{albums}],"TotalRecordCount":2,"StartIndex":0}}"#));
        let mut shown = Vec::new();
        block(c.read_album_grid(order, false, Default::default(), offset, 1, |page| shown = page.albums())).unwrap();
        ids.extend(shown.into_iter().map(|a| a.id));
    }
    assert_eq!(ids, ["z", "a", "b"]);
    assert_eq!(wire.asked().len(), 7);
}

#[test]
fn pages_kept_as_json_by_an_earlier_beta_still_open() {
    let list = Playlist { id: "p".into(), name: "Road".into(), song_count: Some(1), ..Default::default() };
    let songs = vec![Song { id: "a".into(), title: "One".into(), starred: true, ..Default::default() }];
    let kept = (list, songs);
    for raw in [serde_json::to_vec(&kept).unwrap(), crate::db::pack(&kept).unwrap()] {
        let Page::PlaylistPage { v } = parse(&Read::PlaylistById { id: "p".into() }, &raw).unwrap() else { panic!("no playlist") };
        assert_eq!((v.playlist.name.as_str(), v.songs), ("Road", kept.1.clone()));
    }
}
