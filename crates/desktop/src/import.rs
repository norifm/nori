//! An import under review, as Android's page: the list read, each song as the core found it, changed one
//! at a time, then made a playlist.

use nori_words::{tr, Noun};
use std::time::Instant;

use nori_core::imported::ImportAsk;
use nori_core::m3u::{import_seconds_left, ImportList, ImportPick, ImportReview};
use nori_core::{Playlist, Song};

use crate::{words, ImportLine};

/// The import under review, the link it was read from, the song whose stand-ins show with those found for
/// it, and when its songs began to be looked for; or the songs a sync of an imported playlist could not
/// find, `answering` it.
pub struct Review {
    pub review: ImportReview,
    pub link: Option<String>,
    pub standing: Option<usize>,
    pub stand_ins: Vec<Song>,
    pub answering: Option<(Playlist, Vec<ImportAsk>)>,
    /// Its playlist is being made, or its answer sent.
    pub sending: bool,
    started: Instant,
}

impl Review {
    pub fn new(list: ImportList, cut: bool, link: Option<String>) -> Self {
        Review { review: ImportReview::new(list, cut), link, standing: None, stand_ins: Vec::new(), answering: None, sending: false, started: Instant::now() }
    }

    /// The songs a sync of `playlist` asked about, each not found, to choose songs for.
    pub fn missed(playlist: Playlist, asked: Vec<ImportAsk>) -> Self {
        let list = ImportList { name: Some(playlist.name.clone()), songs: asked.iter().map(|a| a.entry.clone()).collect() };
        let mut review = ImportReview::new(list, false);
        review.matched(0, vec![None; asked.len()]);
        Review { review, link: None, standing: None, stand_ins: Vec::new(), answering: Some((playlist, asked)), sending: false, started: Instant::now() }
    }

    pub fn title(&self) -> String {
        words::import_name(&self.review.list)
    }

    /// How far looking for the songs is and about how long the rest takes, then how many were found; and
    /// that Spotify gave only part of the list.
    pub fn line(&self) -> String {
        let r = &self.review;
        let (looked, songs) = (r.looked(), r.picks.len());
        let found = match looked < songs {
            true => {
                let left = import_seconds_left(looked as u32, songs as u32, self.started.elapsed().as_millis() as u64);
                words::import_finding(looked, songs, left)
            }
            false => words::import_found(r.found(), songs),
        };
        if r.cut { format!("{found} · {}", words::import_cut(songs)) } else { found }
    }

    /// The share of the songs looked for while they are; None once all were.
    pub fn progress(&self) -> Option<f32> {
        let (looked, songs) = (self.review.looked(), self.review.picks.len());
        (looked < songs).then_some(looked as f32 / songs as f32)
    }

    pub fn rows(&self) -> Vec<ImportLine> {
        self.review.list.songs.iter().zip(&self.review.picks).map(|(entry, pick)| match pick {
            ImportPick::Found { song } => song_line(song),
            _ => ImportLine {
                title: entry.title.as_str().into(),
                line: entry.artist.as_str().into(),
                state: match pick {
                    ImportPick::Missing => tr("Not found").into(),
                    ImportPick::LeftOut => words::left_out().into(),
                    _ => Default::default(),
                },
                looking: *pick == ImportPick::Looking,
                ..Default::default()
            },
        }).collect()
    }
}

/// A song of the profile's, as an import's row draws it.
pub fn song_line(s: &Song) -> ImportLine {
    ImportLine {
        title: words::title(&s.title).into(),
        line: s.artist.as_str().into(),
        art: s.cover_art.clone().unwrap_or_default().into(),
        source: s.source.clone().unwrap_or_default().into(),
        found: true,
        ..Default::default()
    }
}

/// A list of a picked file, to choose from: its name and how many songs it has.
pub fn list_line(l: &ImportList) -> ImportLine {
    ImportLine { title: words::import_name(l).into(), line: Noun::Song.count(l.songs.len() as u64).into(), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::M3uEntry;

    #[test]
    fn rows_show_the_song_found_or_what_became_of_the_lists_own() {
        let entry = |title: &str| M3uEntry { title: title.into(), artist: "Duran Duran".into(), ..Default::default() };
        let mut r = Review::new(ImportList { name: Some("Eighties".into()), songs: vec![entry("Rio"), entry("Nowhere"), entry("Late")] }, false, None);
        r.review.matched(0, vec![Some(Song { id: "rio".into(), title: "Rio (Remastered)".into(), cover_art: Some("al-1".into()), ..Default::default() }), None]);
        r.review.choose(1, None);
        let rows: Vec<(String, bool, String, bool)> = r.rows().into_iter().map(|l| (l.title.into(), l.found, l.state.into(), l.looking)).collect();
        assert_eq!(rows, [
            ("Rio (Remastered)".into(), true, String::new(), false),
            ("Nowhere".into(), false, words::left_out().into(), false),
            ("Late".into(), false, String::new(), true),
        ]);
    }
}
