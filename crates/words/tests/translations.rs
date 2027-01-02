use nori_words::{language, set_language, tr, tr_plural, Noun};

#[test]
fn translations_lookup_and_plurals() {
    for (tag, albums) in [("en", "Albums"), ("es", "Álbumes"), ("pl", "Albumy"), ("zh-Hant", "專輯")] {
        set_language(tag);
        assert_eq!(language(), tag);
        assert_eq!(tr("Albums"), albums);
        let place = nori_words::offer_place("Artist", 1, 2);
        assert_eq!(nori_words::offer_place("فيروز", 1, 2), place.replace("Artist", "\u{2068}فيروز\u{2069}"));
        assert_eq!(tr("untranslated-key"), "untranslated-key");
    }
    for (tag, n, expected) in [
        ("es", 1u64, "1 canción"),
        ("es", 3, "3 canciones"),
        ("pl", 1, "1 utwór"),
        ("pl", 2, "2 utwory"),
        ("pl", 5, "5 utworów"),
        ("pl", 12, "12 utworów"),
        ("pl", 22, "22 utwory"),
        ("zh-Hans", 1, "1 首歌"),
    ] {
        set_language(tag);
        assert_eq!(tr_plural("songs", n, "%d song", "%d songs"), expected);
        assert_eq!(Noun::Song.count(n), expected);
    }
    set_language("unknown");
    assert_eq!(language(), "en");
    assert_eq!(Noun::Song.count(1u32), "1 song");
    assert_eq!(Noun::Song.count(2u32), "2 songs");
}
