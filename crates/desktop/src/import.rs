//! An import under review, as Android's page: the list read, each song as the core found it, changed one
//! at a time, then made a playlist.

use nori_core::m3u::{ImportList, ImportPick, ImportReview};
use nori_core::Song;

use crate::{words, ImportLine};

/// The import under review, and the song whose stand-ins show with those found for it.
pub struct Review {
    pub review: ImportReview,
    pub standing: Option<usize>,
    pub stand_ins: Vec<Song>,
}

impl Review {
    pub fn new(list: ImportList, cut: bool) -> Self {
        Review { review: ImportReview::new(list, cut), standing: None, stand_ins: Vec::new() }
    }

    pub fn title(&self) -> String {
        words::import_name(&self.review.list)
    }

    /// How many were found, and that Spotify gave only part of the list.
    pub fn line(&self) -> String {
        let r = &self.review;
        let found = words::import_found(r.found(), r.picks.len());
        if r.cut { format!("{found} · {}", words::import_cut(r.picks.len())) } else { found }
    }

    pub fn rows(&self) -> Vec<ImportLine> {
        self.review.list.songs.iter().zip(&self.review.picks).map(|(entry, pick)| match pick {
            ImportPick::Found(s) => song_line(s),
            _ => ImportLine {
                title: entry.title.as_str().into(),
                line: entry.artist.as_str().into(),
                state: match pick {
                    ImportPick::Missing => words::not_found().into(),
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
    ImportLine { title: words::import_name(l).into(), line: words::count(l.songs.len() as u64, "song", "songs").into(), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::M3uEntry;

    #[test]
    fn rows_show_the_song_found_or_what_became_of_the_lists_own() {
        let entry = |title: &str| M3uEntry { title: title.into(), artist: "Duran Duran".into(), ..Default::default() };
        let mut r = Review::new(ImportList { name: Some("Eighties".into()), songs: vec![entry("Rio"), entry("Nowhere"), entry("Late")] }, false);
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
