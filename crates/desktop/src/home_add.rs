//! Adding a section to Home: the dialog's steps and what each line does.

use nori_core::home::HomeAdditions;
use nori_core::settings::HomeKind;

use crate::i18n_gen::tr;
use crate::words;

/// Which list the dialog shows: the kinds that need no choice, or the playlists, genres or decades to pick from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Kinds,
    Playlists,
    Genres,
    Decades,
}

impl Step {
    /// The dialog's title on this step, and the line that opens it.
    pub fn title(self) -> &'static str {
        match self {
            Step::Kinds => tr("Add section"),
            Step::Playlists => tr("Playlist"),
            Step::Genres => tr("Genre"),
            Step::Decades => tr("Decade"),
        }
    }
}

/// What a line of the dialog does.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    Add(HomeKind),
    Open(Step),
    /// Pins the playlist at this place among those offered.
    Pin(usize),
}

/// What Home can add, and the step the dialog is on.
pub struct Offer {
    pub found: HomeAdditions,
    pub step: Step,
}

impl Offer {
    pub fn new(found: HomeAdditions) -> Offer {
        Offer { found, step: Step::Kinds }
    }

    /// The dialog's lines in order: each its words, what it does, and whether it opens a list.
    pub fn lines(&self) -> Vec<(String, Pick, bool)> {
        let found = &self.found;
        match self.step {
            Step::Kinds => {
                let kinds = found.kinds.iter().map(|k| (words::home_section(k, None), Pick::Add(k.clone()), false));
                let lists = [
                    (!found.playlists.is_empty(), Step::Playlists),
                    (!found.genres.is_empty(), Step::Genres),
                    (!found.decades.is_empty(), Step::Decades),
                ];
                let lists = lists.into_iter().filter(|(any, _)| *any).map(|(_, step)| (step.title().to_string(), Pick::Open(step), true));
                kinds.chain(lists).collect()
            }
            Step::Playlists => found.playlists.iter().enumerate().map(|(at, p)| (p.name.clone(), Pick::Pin(at), false)).collect(),
            Step::Genres => found.genres.iter().map(|g| (g.clone(), Pick::Add(HomeKind::Genre { name: g.clone() }), false)).collect(),
            Step::Decades => found.decades.iter().map(|d| (words::decade(*d), Pick::Add(HomeKind::Decade { start: *d }), false)).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found() -> HomeAdditions {
        HomeAdditions {
            kinds: vec![HomeKind::Random],
            playlists: vec![nori_core::Playlist { id: "p".into(), name: "Road".into(), ..Default::default() }],
            genres: vec!["Jazz".into()],
            decades: vec![1990],
        }
    }

    #[test]
    fn the_first_step_offers_the_kinds_then_the_lists_with_something_in_them() {
        let lines = Offer::new(found()).lines();
        assert_eq!(lines.iter().map(|l| (l.0.as_str(), l.1.clone(), l.2)).collect::<Vec<_>>(), [
            ("Random", Pick::Add(HomeKind::Random), false),
            ("Playlist", Pick::Open(Step::Playlists), true),
            ("Genre", Pick::Open(Step::Genres), true),
            ("Decade", Pick::Open(Step::Decades), true),
        ]);
        let bare = Offer::new(HomeAdditions { genres: Vec::new(), decades: Vec::new(), playlists: Vec::new(), ..found() }).lines();
        assert_eq!(bare.len(), 1, "a list with nothing to pick is not offered");
    }

    #[test]
    fn a_list_names_what_picking_adds() {
        let at = |step| Offer { found: found(), step }.lines().into_iter().map(|l| (l.0, l.1)).collect::<Vec<_>>();
        assert_eq!(at(Step::Playlists), [("Road".to_string(), Pick::Pin(0))]);
        assert_eq!(at(Step::Genres), [("Jazz".to_string(), Pick::Add(HomeKind::Genre { name: "Jazz".into() }))]);
        assert_eq!(at(Step::Decades), [("1990s".to_string(), Pick::Add(HomeKind::Decade { start: 1990 }))]);
    }
}
