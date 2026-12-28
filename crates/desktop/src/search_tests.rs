//! The search page in the testing backend, filled with the local fixture server's answers
//! (tools/dev-server.sh); with `NORI_DESKTOP_SHOTS` set, each state is saved there as a PNG with the top
//! pill laid over it as the compositor lays it.

use super::*;

/// What the fixture server answers `query` with, as its search3 gives it.
pub(super) fn fixture(query: &str) -> nori_core::SearchResult {
    use nori_core::{Album, Artist, SearchResult};
    let artists = [("ar-alpha", "Alpha Waves"), ("ar-beta", "Beta Band"), ("ar-gamma", "Gamma Ray Trio"), ("ar-sessions", "Nori Sessions"), ("ar-e2e", "Nori E2E"), ("ar-lyrics", "Nori Lyrics")];
    let artist_id = |name: &str| artists.iter().find(|a| a.1 == name).map(|a| a.0.to_string());
    let album = |id: &str, name: &str, artist: &str, year: u32| Album {
        id: id.into(),
        name: name.into(),
        artist: artist.into(),
        artist_id: artist_id(artist),
        cover_art: Some(format!("al-{id}")),
        year,
        song_count: 4,
        ..Default::default()
    };
    let song = |id: &str, title: &str, artist: &str, album: &Album, duration: u32| Song {
        id: id.into(),
        title: title.into(),
        artist: artist.into(),
        artist_id: artist_id(artist),
        album: album.name.clone(),
        album_id: Some(album.id.clone()),
        cover_art: album.cover_art.clone(),
        duration,
        year: album.year,
        ..Default::default()
    };
    let first = |artist: &str, id: &str, year| album(id, "First Light", artist, year);
    let (alpha1, alpha2) = (first("Alpha Waves", "alpha-1", 2004), album("alpha-2", "Second Wind", "Alpha Waves", 2008));
    let (beta1, beta2) = (first("Beta Band", "beta-1", 2012), album("beta-2", "Second Wind", "Beta Band", 2016));
    let (gamma1, gamma2) = (first("Gamma Ray Trio", "gamma-1", 2020), album("gamma-2", "Second Wind", "Gamma Ray Trio", 2024));
    let sessions = first("Nori Sessions", "sessions", 2026);
    let long = album("long", "Long Album", "Nori E2E", 2024);
    let sung = album("sung", "Sung Album", "Nori Lyrics", 2024);
    let tracks = |a: &Album, artist: &str, from: u32| (1..=4).map(move |t| song(&format!("{}-{t}", a.id), &format!("Track {t} of {}", a.name), artist, a, from + t * 3)).collect::<Vec<_>>();
    let interleave = |a: Vec<Song>, b: Vec<Song>| a.into_iter().zip(b).flat_map(|(x, y)| [x, y]).collect::<Vec<_>>();
    match query {
        "alpha" => SearchResult {
            artists: vec![Artist { id: "ar-alpha".into(), name: "Alpha Waves".into(), album_count: Some(3), cover_art: Some("ar-alpha".into()), ..Default::default() }],
            albums: vec![alpha1.clone(), alpha2.clone()],
            songs: interleave(tracks(&alpha1, "Alpha Waves", 40), tracks(&alpha2, "Alpha Waves", 52)),
            playlists: Vec::new(),
        },
        "first" => SearchResult {
            artists: Vec::new(),
            albums: vec![beta1.clone(), alpha1.clone(), sessions.clone(), gamma1.clone()],
            songs: interleave(tracks(&beta1, "Beta Band", 64), tracks(&alpha1, "Alpha Waves", 40))
                .into_iter()
                .chain(tracks(&gamma1, "Gamma Ray Trio", 88))
                .chain(["Something New", "Hold the Line", "Morning Comes Again", "Somewhere a Light"].iter().enumerate().map(|(i, t)| song(&format!("sessions-{i}"), t, "Nori Sessions", &sessions, 120)))
                .collect(),
            playlists: Vec::new(),
        },
        "track" => SearchResult {
            songs: std::iter::once(song("sung-1", "Sung Track", "Nori Lyrics", &sung, 120))
                .chain((1..=12).map(|t| song(&format!("long-{t}"), &format!("Long Track {t:02}"), "Nori E2E", &long, 75 + t * 5)))
                .chain(interleave(tracks(&beta1, "Beta Band", 64), tracks(&alpha1, "Alpha Waves", 40)))
                .chain(interleave(tracks(&beta2, "Beta Band", 76), tracks(&alpha2, "Alpha Waves", 52)))
                .chain(interleave(tracks(&gamma1, "Gamma Ray Trio", 88), tracks(&gamma2, "Gamma Ray Trio", 100)))
                .collect(),
            ..Default::default()
        },
        _ => SearchResult::default(),
    }
}

/// A cover as the fixture's are: one colour, picked from its id.
pub(super) fn fixture_art(id: &str) -> Image {
    let h = id.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    let [r, g, b, _] = h.to_le_bytes();
    let mut px = SharedPixelBuffer::<Rgba8Pixel>::new(8, 8);
    px.make_mut_slice().fill(Rgba8Pixel { r: r / 2 + 60, g: g / 2 + 60, b: b / 2 + 60, a: 255 });
    Image::from_rgba8(px)
}

pub(super) struct Rig {
    pub ui: AppWindow,
    pub top: crate::TopBar,
    pub width: f32,
}

/// Day or Night, autumn, as the app paints them.
fn look(night: bool) -> crate::look::Look {
    let prefs = nori_core::settings::StoredPrefs { theme: if night { nori_core::settings::ThemeMode::Dark } else { nori_core::settings::ThemeMode::Light }, ..Default::default() };
    crate::look::plain(&Default::default(), &prefs, night, crate::look::Today { month: 10, day: 19, southern: false })
}

/// A main window and a top pill `width` by `height`, laid out as the compositor lays them.
pub(super) fn rig(width: f32, height: f32, night: bool) -> Rig {
    let _ = slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
    )));
    let ui = AppWindow::new().unwrap();
    let top = crate::TopBar::new().unwrap();
    let look = look(night);
    look.paint(&ui);
    look.paint(&top);
    ui.window().set_size(slint::LogicalSize::new(width, height));
    let top_w = (width - 2.0 * 84.0).clamp(200.0, 1040.0);
    let chrome = ui.global::<crate::Chrome>();
    chrome.set_top_x((width - top_w) / 2.0);
    chrome.set_top_w(top_w);
    top.window().set_size(slint::LogicalSize::new(top_w, 48.0));
    top.set_room(top_w);
    top.set_view(View::Search);
    ui.on_art(|id, _, _| fixture_art(&id));
    ui.set_view(View::Search);
    ui.show().unwrap();
    top.show().unwrap();
    Rig { ui, top, width }
}

impl Rig {
    /// Lets the frame settle: what was set is laid out, animations ended.
    pub fn settle(&self) {
        for _ in 0..3 {
            self.ui.window().take_snapshot().unwrap();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(500));
            slint::platform::update_timers_and_animations();
        }
    }

    /// The window now, the top pill over it, saved as `name`.png under `NORI_DESKTOP_SHOTS`.
    pub fn shot(&self, name: &str) {
        self.settle();
        self.save(name);
    }

    /// The window as it is this moment, animations included, saved as `shot` does.
    pub fn save(&self, name: &str) {
        let Some(dir) = std::env::var_os("NORI_DESKTOP_SHOTS") else { return };
        let page = self.ui.window().take_snapshot().unwrap();
        let pill = self.top.window().take_snapshot().unwrap();
        let (w, h) = (page.width() as usize, page.height() as usize);
        let mut px = page.as_bytes().to_vec();
        let x0 = ((self.width - self.ui.get_dock_w() - self.top.window().size().width as f32) / 2.0).max(0.) as usize;
        let (pw, ph) = (pill.width() as usize, pill.height() as usize);
        for y in 0..ph {
            for x in 0..pw {
                let s = &pill.as_bytes()[(y * pw + x) * 4..][..4];
                let d = &mut px[((y + 12) * w + x0 + x) * 4..][..4];
                let a = s[3] as u32;
                for c in 0..3 {
                    // Premultiplied, as Skia draws.
                    d[c] = (s[c] as u32 + d[c] as u32 * (255 - a) / 255).min(255) as u8;
                }
            }
        }
        let file = std::fs::File::create(std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
        let mut png = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
        png.set_color(png::ColorType::Rgba);
        png.write_header().unwrap().write_image_data(&px).unwrap();
    }
}

/// The view of `query` answered with the fixture's answer, with `kind` picked.
fn answered(query: &str, kind: Option<nori_core::search::SearchKind>) -> SearchView {
    use nori_core::search::{search_ranked, Answer, Session};
    let mut s = Session { text: query.into(), answer: Answer::Server(search_ranked(fixture(query), query)), ..Default::default() };
    s.pick(kind);
    s.view()
}

/// Shows `v` as the app does, its songs as plain rows.
fn show(r: &Rig, v: SearchView) -> SearchPage {
    r.top.set_search_text(v.text.as_str().into());
    let page = search_shown(&r.ui, v);
    let rows = |songs: &[Song]| ModelRc::new(VecModel::from(songs.iter().enumerate().map(|(i, s)| row(s, i, false)).collect::<Vec<_>>()));
    r.ui.set_search_songs(rows(&page.songs));
    let groups = r.ui.get_search_groups();
    for (i, (g, shown)) in page.groups.iter().zip(groups.iter()).enumerate() {
        groups.set_row_data(i, FoundGroup { songs: rows(&g.songs), ..shown });
    }
    page
}

fn titles(m: ModelRc<Card>) -> Vec<String> {
    m.iter().map(|c| c.title.to_string()).collect()
}

#[test]
fn the_page_draws_the_cores_layout_and_a_kind_picked_whole() {
    use nori_core::search::SearchKind;
    let r = rig(1280.0, 800.0, true);
    let ui = &r.ui;
    show(&r, answered("alpha", None));
    r.settle();
    assert_eq!(ui.get_search_chips().iter().map(|c| (c.label, c.count)).collect::<Vec<_>>(), [("All", ""), ("Songs", "8"), ("Albums", "2"), ("Artists", "1")].map(|(label, count)| (label.into(), count.into())), "tabs count the complete answer, including the top result");
    assert_eq!((ui.get_search_chip(), ui.get_search_picked()), (0, -1));
    assert!(ui.get_search_has_top());
    assert_eq!((ui.get_search_top().title.to_string(), ui.get_search_top_kind().to_string()), ("Alpha Waves".to_string(), "ARTIST".to_string()));
    assert_eq!(ui.get_search_songs().row_count(), 4, "the best few songs beside it");
    assert!(ui.get_search_artists().row_count() == 0, "the artist is not listed again under itself");

    let page = show(&r, answered("first", Some(SearchKind::Albums)));
    r.settle();
    assert_eq!((ui.get_search_chip(), ui.get_search_picked(), ui.get_search_has_top()), (2, 1, false));
    assert_eq!(titles(ui.get_search_albums()).len(), 4, "every album, the top result's own among them");
    assert_eq!(page.songs.len(), 0);

    show(&r, answered("zzzz", None));
    r.settle();
    assert!(ui.get_search_nothing());
    assert_eq!(ui.get_search_chips().row_count(), 0, "nothing to narrow");
}

#[test]
fn search_library_keeps_cloud_results_but_blocks_their_actions() {
    use nori_core::search::{search_ranked, Answer, Session};
    let r = rig(1280.0, 800.0, true);
    let mut found = fixture("alpha");
    found.artists[0].is_external = true;
    found.songs[0].is_external = true;
    found.albums[0].is_external = true;
    let mut session = Session { text: "alpha".into(), answer: Answer::Server(search_ranked(found, "alpha")), ..Default::default() };
    let actions = Rc::new(RefCell::new(Vec::new()));
    let record = actions.clone();
    r.ui.on_search_top_open(move || record.borrow_mut().push("top"));
    let record = actions.clone();
    r.ui.on_search_top_play(move || record.borrow_mut().push("play"));
    let record = actions.clone();
    r.ui.on_song(move |_, _, _, _| record.borrow_mut().push("song"));
    let click = |x, y| super::tests::press(r.ui.window(), x, y, slint::platform::PointerEventButton::Left);
    show(&r, session.view());
    r.shot("desktop-mixed");
    click(230.0, 240.0);
    click(372.0, 375.0); // Play on the featured result is separate from opening it.
    click(630.0, 215.0);
    assert_eq!(*actions.borrow(), ["top", "play", "song"]);
    assert!(i_slint_backend_testing::ElementHandle::find_by_element_type_name(&r.ui, "ToggleLine").next().is_none());
    actions.borrow_mut().clear();
    session.library_only = true;
    show(&r, session.view());
    r.shot("desktop-library");
    assert_eq!(r.ui.get_search_songs().row_count(), 4);
    click(230.0, 240.0);
    click(372.0, 375.0); // Play on the featured result is separate from opening it.
    click(630.0, 215.0);
    assert!(actions.borrow().is_empty());
    click(630.0, 271.0);
    assert_eq!(*actions.borrow(), ["song"]);
}

fn pending() -> SearchView {
    SearchView { query: "alpha".into(), text: "alpha".into(), answer: SearchShown::Asking { index: None }, ..Default::default() }
}

#[test]
fn search_preview_waits_before_showing_placeholders() {
    let r = rig(1280.0, 800.0, false);
    wear_stage(&r.ui);
    r.ui.set_view(View::Albums);
    r.settle();
    r.ui.set_search_preview_open(true);
    r.ui.global::<Motion>().set_reduced(true);
    show(&r, pending());
    slint::platform::update_timers_and_animations();
    assert!(!r.ui.get_search_preview_shown());
    r.settle();
    assert!(r.ui.get_search_preview_shown() && !r.ui.get_search_nothing());
    show(&r, answered("alpha", None));
    r.settle();
    assert!(r.ui.get_search_preview_shown() && r.ui.get_search_preview().row_count() > 0);
    show(&r, SearchView::default());
    r.settle();
    assert!(r.ui.get_search_preview_shown() && r.ui.get_search_preview().row_count() == 0);
    r.ui.set_view(View::Search);
    r.settle();
    assert!(!r.ui.get_search_preview_shown());
}

#[test]
fn search_sketch_waits_for_the_first_usable_answer() {
    let r = rig(1280.0, 800.0, false);
    wear_stage(&r.ui);
    let stage = nori_core::stage::stage();
    let step = |ms| {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
        slint::platform::update_timers_and_animations();
        let frame = r.ui.window().take_snapshot().unwrap();
        // Below the progress bar, which also runs while the index's answer shows.
        frame.as_bytes()[1280 * 4 * 120..].to_vec()
    };
    r.settle();
    show(&r, pending());
    let blank = step(1);
    assert!(step(100) == blank);
    step(stage.quick_load_ms as u64);
    let rows = step(stage.fade_ms as u64);
    assert!(rows != blank, "a slow search draws the songs' places");
    assert!(step(400) != rows, "the sheen moves");
    let mut early = answered("alpha", None);
    early.answer = SearchShown::Asking { index: early.answer.into_result() };
    show(&r, early);
    let start = step(1);
    let result = step(stage.fade_ms as u64 + 1);
    assert!(result != start && result != blank, "the first results fade in");
    assert!(step(400) == result, "while the server reads, the first answer stays");
    show(&r, answered("alpha", None));
    assert!(step(1) == result, "the same answer stays in place");
    r.ui.global::<Motion>().set_reduced(true);
    show(&r, pending());
    step(1);
    let still = step(stage.quick_load_ms as u64 + 1);
    assert!(still != blank && step(500) == still);
    show(&r, answered("alpha", None));
    assert!(step(1) == result, "reduced motion goes straight to the answer");
}

#[test]
fn the_search_pages_states_drawn() {
    use nori_core::search::SearchKind;
    for (w, h) in [(1600.0, 1000.0), (1280.0, 800.0)] {
        for night in [false, true] {
            let r = rig(w, h, night);
            let name = |what: &str| format!("desktop-{}x{}-{}-{what}", w as u32, h as u32, if night { "night" } else { "day" });
            for q in ["alpha", "first", "track", "zzzz"] {
                show(&r, answered(q, None));
                r.shot(&name(q));
                // The top result and the songs stand where they are when the server's answer replaces the
                // index's, one kind picked and All again.
                if q == "first" {
                    let before = r.ui.window().take_snapshot().unwrap();
                    show(&r, answered(q, Some(SearchKind::Albums)));
                    r.shot(&name("first-albums"));
                    show(&r, answered(q, Some(SearchKind::Songs)));
                    r.shot(&name("first-songs"));
                    show(&r, answered(q, None));
                    r.settle();
                    assert!(r.ui.window().take_snapshot().unwrap().as_bytes() == before.as_bytes(), "All again is drawn as it was");
                }
            }
        }
    }
}

/// A chip's count rolls to its next value as a page of songs comes, rather than changing in a frame: a
/// moment in, the window shows neither count alone.
#[test]
fn a_chip_count_rolls_to_its_next_page() {
    use nori_core::search::{search_ranked, SearchKind, Session};
    let r = rig(1280.0, 800.0, false);
    wear_stage(&r.ui);
    let size = nori_core::search::page_size(SearchKind::Songs) as usize;
    let songs = |from: usize| nori_core::SearchResult {
        songs: (from..from + size).map(|i| nori_core::Song { id: format!("s{i}"), title: format!("Alpha {i}"), artist: "Ann".into(), ..Default::default() }).collect(),
        ..Default::default()
    };
    let mut s = Session { text: "alpha".into(), ..Default::default() };
    s.answered(search_ranked(songs(0), "alpha"), [size, 0]);
    show(&r, s.view());
    r.settle();
    let chips = |r: &Rig| {
        let frame = r.ui.window().take_snapshot().unwrap();
        frame.as_bytes()[1280 * 4 * 60..1280 * 4 * 160].to_vec()
    };
    let before = chips(&r);
    assert_eq!(r.ui.get_search_chips().row_data(1).unwrap().count, format!("{size}+"));
    s.more_to_ask(SearchKind::Songs);
    s.more_found(SearchKind::Songs, size as i32, songs(size));
    show(&r, s.view());
    let mut frames = Vec::new();
    for i in 0..18 {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(if i == 0 { 1 } else { 16 }));
        slint::platform::update_timers_and_animations();
        frames.push(chips(&r));
        r.save(&format!("roll-{i:02}"));
    }
    r.settle();
    let after = chips(&r);
    assert_eq!(r.ui.get_search_chips().row_data(1).unwrap().count, format!("{}+", 2 * size));
    assert!(before != after);
    assert!(frames[5] != before && frames[5] != after, "a moment in, the count is rolling");
}

/// What plugins found shows below the server's answer whatever became of that, on the page and in the field's
/// preview, whose lines lead to the group's own songs; one that comes late moves nothing chosen.
#[test]
fn plugins_results_stand_below_the_answer() {
    use nori_core::search::{search_ranked, Answer, SearchFallback, SearchGroup, SearchKind, Session};
    let r = rig(1280.0, 800.0, false);
    let ui = &r.ui;
    let group = |plugin: &str, query: &str| SearchGroup { plugin: plugin.into(), title: format!("From {plugin}"), result: fixture(query) };
    let mut s = Session { text: "alpha".into(), answer: Answer::Asking(None), ..Default::default() };
    s.add_group(group("mood", "first"));
    show(&r, s.view());
    assert!(!ui.get_search_pending() && ui.get_search_busy() && ui.get_search_groups_shown(), "shown while the server is asked");

    s.answer = Answer::Server(Default::default());
    show(&r, s.view());
    r.shot("desktop-group-only");
    assert!(!ui.get_search_nothing() && !ui.get_search_busy() && ui.get_search_preview_plugins());
    s.answer = Answer::Failed { index: None, fallback: SearchFallback { reason: Some("No route".into()) } };
    show(&r, s.view());
    r.shot("desktop-group-failed");
    assert!(!ui.get_search_note().is_empty() && ui.get_search_groups_shown());

    s.answer = Answer::Server(search_ranked(fixture("alpha"), "alpha"));
    let page = show(&r, s.view());
    r.shot("desktop-group");
    let lines = titles(ui.get_search_preview());
    assert_eq!(lines[lines.len() - 5..], ["FROM MOOD", "Track 1 of First Light", "Track 1 of First Light", "Track 2 of First Light", "All results"]);
    assert_eq!(page.preview[lines.len() - 3..], [Hit::Song { group: Some(0), at: 1 }, Hit::Song { group: Some(0), at: 2 }, Hit::All]);
    ui.set_search_preview_at(1);
    s.add_group(group("late", "alpha"));
    show(&r, s.view());
    assert_eq!((ui.get_search_preview_at(), ui.get_search_groups().row_count()), (1, 2));

    // With a kind picked, further pages of it come in above the groups: they wait for the last.
    s.pick(Some(SearchKind::Albums));
    show(&r, s.view());
    r.shot("desktop-group-albums");
    assert!(ui.get_search_groups_shown() && ui.get_search_groups().iter().all(|g| g.songs.row_count() == 0 && g.cards.row_count() > 0));
    ui.set_search_more(true);
    assert!(!ui.get_search_groups_shown());
    s.query_changed();
    show(&r, s.view());
    assert_eq!(ui.get_search_groups().row_count(), 0);
}
