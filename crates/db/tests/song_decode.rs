use nori_db::{decoded, items::{self, SONG}, open};
use nori_model::ArtistRef;

#[test]
fn nullable_song_fields_at_a_nonzero_offset() {
    let c = open("", "home").unwrap();
    c.execute(
        "INSERT INTO items(server,kind,id,title,genre,artists,moods,genres,replay_gain)
         VALUES('home',2,'song','夜に駆ける','',?1,?2,?3,X'0000803F')",
        rusqlite::params!["a\u{1f}Björk\u{1e}b\u{1f}山", "\u{1e}calm\u{1e}\u{1e}bright", nori_db::pack(&["R&B / \"Soul\"", "電子音楽"]).unwrap()],
    ).unwrap();
    let sql = format!("SELECT 0, {SONG} FROM items i");
    let song = c.query_row(&sql, [], |r| items::song(r, 1)).unwrap();
    assert_eq!(song.title, "夜に駆ける");
    assert_eq!(song.genre.as_deref(), Some(""));
    assert_eq!(song.album_id, None);
    assert_eq!(song.artists, [
        ArtistRef { id: "a".into(), name: "Björk".into() },
        ArtistRef { id: "b".into(), name: "山".into() },
    ]);
    assert_eq!(song.moods, ["calm", "bright"]);
    assert_eq!(song.genres, ["R&B / \"Soul\"", "電子音楽"]);
    let gain = song.replay_gain.unwrap();
    assert_eq!(gain.track_gain, Some(1.0));
    assert_eq!(gain.album_gain, None);
}

#[test]
fn invalid_song_values_skip_only_the_damaged_row() {
    let c = open("", "home").unwrap();
    for (id, value) in ["title=CAST(X'FFFE' AS TEXT)", "genre=X'80'", "duration='long'", "replay_gain='bad'", "artists=X'FF'", "starred='yes'", "title='OK'"].iter().enumerate() {
        c.execute("INSERT INTO items(server,kind,id) VALUES('home',2,?1)", [id as i64]).unwrap();
        c.execute(&format!("UPDATE items SET {value} WHERE rowid=last_insert_rowid()"), []).unwrap();
    }
    let mut st = c.prepare(&format!("SELECT {SONG} FROM items i")).unwrap();
    let kept = decoded(st.query_map([], |r| items::song(r, 0)).unwrap(), "songs").unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].title, "OK");
    let err = c.query_row("SELECT 1", [], |r| items::song(r, 0)).unwrap_err();
    assert!(matches!(err, rusqlite::Error::InvalidColumnIndex(_)));
}
