//! What a long list costs the window, by hand (`cargo test --release -p nori-desktop -- long_lists --ignored
//! --nocapture`): opening it and each frame it scrolls, at a hundred, a thousand and ten thousand songs. Both
//! must stay level: only the rows in sight are drawn.

use std::time::Instant;

use slint::platform::WindowEvent;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::app::tests::testing_window;
use crate::{AppWindow, Card, FolderNode, PageLayout, SongRow, View};

/// Milliseconds `f` takes.
fn ms(f: impl FnOnce()) -> f64 {
    let at = Instant::now();
    f();
    at.elapsed().as_secs_f64() * 1000.0
}

fn songs(n: usize) -> ModelRc<SongRow> {
    let row = |i: usize| SongRow {
        title: format!("Song {i}").into(),
        artist: format!("Artist {}", i % 97).into(),
        album: format!("Album {}", i % 997).into(),
        time: "3:20".into(),
        id: format!("s{i}").into(),
        index: i as i32,
        ..Default::default()
    };
    ModelRc::new(VecModel::from((0..n).map(row).collect::<Vec<_>>()))
}

fn cards(n: usize) -> ModelRc<Card> {
    ModelRc::new(VecModel::from((0..n).map(|i| Card { id: format!("a{i}").into(), title: format!("Album {i}").into(), ..Default::default() }).collect::<Vec<_>>()))
}

fn frame(ui: &AppWindow) {
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
    slint::platform::update_timers_and_animations();
    ui.window().take_snapshot().unwrap();
}

#[test]
#[ignore = "a measurement"]
fn long_lists() {
    let sizes: Vec<usize> = std::env::var("NORI_SCALE").map_or(vec![100, 1000, 10_000], |s| s.split(',').map(|n| n.parse().unwrap()).collect());
    type Show = fn(&AppWindow, usize);
    let lists: [(&str, Show); 9] = [
        ("playlist", |ui, n| {
            ui.set_page_kind(PageLayout::List);
            ui.set_page_songs(songs(n));
            ui.set_view(View::Page);
        }),
        ("favorites", |ui, n| {
            ui.set_songs(songs(n));
            ui.set_view(View::Favorites);
        }),
        ("downloads", |ui, n| {
            ui.set_songs(songs(n));
            ui.set_view(View::Downloads);
        }),
        ("folder", |ui, n| {
            ui.set_folder_chosen("f".into());
            ui.set_folder_songs(songs(n));
            ui.set_view(View::Folders);
        }),
        ("tree", |ui, n| {
            let node = |i: usize| FolderNode { id: format!("f{i}").into(), name: format!("Folder {i}").into(), has_children: true, ..Default::default() };
            ui.set_folder_tree(ModelRc::new(VecModel::from((0..n).map(node).collect::<Vec<_>>())));
            ui.set_view(View::Folders);
        }),
        ("subfolders", |ui, n| {
            ui.set_folder_tree(ModelRc::default());
            ui.set_folder_songs(ModelRc::default());
            ui.set_folder_chosen("f".into());
            ui.set_folder_children(cards(n));
            ui.set_view(View::Folders);
        }),
        ("genres", |ui, n| {
            ui.set_genres(cards(n));
            ui.set_view(View::Genres);
        }),
        ("songs", |ui, n| {
            ui.set_songs(songs(n));
            ui.set_view(View::Songs);
        }),
        ("albums", |ui, n| {
            ui.set_albums(cards(n));
            ui.set_view(View::Albums);
        }),
    ];
    println!("ms to open, then per frame scrolled");
    let ui = testing_window();
    ui.show().unwrap();
    for (name, open) in lists {
        for &n in &sizes {
            ui.set_view(View::Home);
            frame(&ui);
            let opened = ms(|| {
                open(&ui, n);
                frame(&ui);
            });
            (0..60).for_each(|_| frame(&ui));
            let still = ms(|| (0..20).for_each(|_| frame(&ui))) / 20.0;
            // The tree is the pane at the left.
            let position = slint::LogicalPosition::new(if name == "tree" { 200.0 } else { 700.0 }, 500.0);
            ui.window().dispatch_event(WindowEvent::PointerMoved { position });
            let scrolled = ms(|| {
                for _ in 0..60 {
                    ui.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -90.0 });
                    frame(&ui);
                }
            }) / 60.0;
            println!("{name:<10} {n:>7}  open {opened:>8.1}  still {still:>7.2}  scrolling {scrolled:>7.2}");
        }
    }
}
