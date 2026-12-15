use super::*;
use nori_testdir::TempDir;

#[test]
fn first_page_follows_filters_and_changes_from_both_connections() {
    let dir = TempDir::new("first-page");
    let path = dir.join("nori.db").to_string_lossy().into_owned();
    let open = || Core::new(path.clone(), "library".into(), Default::default()).unwrap();
    let core = open();
    let song = |id: &str, year| Song { id: id.into(), title: id.into(), year, ..Default::default() };
    db::index(&mut core.db.lock(), &[], &[], &[song("A", 1999), song("B", 2000)]).unwrap();
    let page = |from, limit| core.songs_read("title", false, false, from, 2001, 0, limit).unwrap().0;
    assert_eq!(page(1999, 1)[0].id, "A");
    assert_eq!(page(2000, 1)[0].id, "B");
    assert_eq!(page(1999, 1).len(), 1);
    assert_eq!(page(1999, 2).len(), 2);

    let other = open();
    other.db.lock().execute("UPDATE items SET user_rating=4 WHERE server=sid() AND id='A'", []).unwrap();
    assert_eq!(page(1999, 2)[0].user_rating, 4);
    core.db.lock().execute("UPDATE items SET starred=1 WHERE server=sid() AND id='A'", []).unwrap();
    assert!(page(1999, 2)[0].starred);
    assert_eq!(core.songs_read("title", false, true, 1999, 2001, 0, 2).unwrap().0.len(), 1);
    assert_eq!(core.songs_read("title", true, false, 1999, 2001, 0, 2).unwrap().0[0].id, "B");

    // A corrupt song still occupies its slot in the index, including on a cache hit.
    core.db.lock().execute("UPDATE items SET duration='broken' WHERE server=sid() AND id='A'", []).unwrap();
    for _ in 0..2 {
        let (songs, read) = core.songs_read("title", false, false, 0, 0, 0, 1).unwrap();
        assert!(songs.is_empty());
        assert_eq!(read, 1);
    }
    assert_eq!(core.songs_read("title", false, false, 0, 0, 1, 1).unwrap().0[0].id, "B");
}
