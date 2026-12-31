//! The terminal picker and the Slint dialog use the same filter keys, labels and display order.

use nori_core::browse::{FilterFacet, FilterField::{self, *}, LibraryFilter};
use nori_host::desktop::folder::Client;

use crate::tr;

pub fn title(albums: bool) -> &'static str {
    if albums { tr("Filter albums") } else { tr("Filter songs") }
}

pub fn key(field: FilterField) -> &'static str {
    match field {
        Genre => "genre",
        Year => "year",
        Grouping => "grouping",
        Mood => "mood",
        ReleaseType => "release_type",
        Compilation => "compilation",
    }
}

pub fn field(name: &str) -> Option<FilterField> {
    FilterField::ALL.into_iter().find(|&f| key(f) == name)
}

pub fn label(field: FilterField) -> &'static str {
    match field {
        Genre => tr("Genre"),
        Year => tr("Year"),
        Grouping => tr("Grouping"),
        Mood => tr("Mood"),
        ReleaseType => tr("Release type"),
        Compilation => tr("Compilation"),
    }
}

fn words(field: FilterField, value: &str) -> &str {
    match (field, value) {
        (Compilation, "1") => tr("Compilations"),
        (Compilation, "0") => tr("Not compilations"),
        _ => value,
    }
}

/// Keep active fields available even after the last matching item disappears.
pub fn rows(f: &LibraryFilter, facets: &[FilterFacet], mut add: impl FnMut(FilterField, Option<&str>)) {
    for row in facets {
        let value = row.field.current(f);
        if !row.values.is_empty() || value.is_some() {
            add(row.field, value.as_deref().map(|v| words(row.field, v)));
        }
    }
}

pub fn chips(f: &LibraryFilter, mut add: impl FnMut(FilterField, &str)) {
    for field in FilterField::ALL {
        if field == Year && f.year_from > 0 && f.year_to > f.year_from {
            add(Year, &format!("{}–{}", f.year_from, f.year_to));
        } else if let Some(value) = field.current(f) {
            add(field, words(field, &value));
        }
    }
}

/// Search before copying into the client's list. The terminal cursor starts at the first
/// year of a range, while desktop checks only an exact year.
pub fn choices(field: FilterField, f: &LibraryFilter, facets: &[FilterFacet], client: Client, query: &str, mut add: impl FnMut(&str, &str, bool)) -> bool {
    let current = field.current(f);
    let row = facets.iter().find(|row| row.field == field);
    let searchable = row.is_some_and(|r| r.searchable);
    let searching = searchable && !query.trim().is_empty();
    if !searching {
        add("", tr("Any"), current.is_none());
    }
    let exact = field != Year || client == Client::Terminal || f.year_from == f.year_to;
    let matches = nori_core::browse::choice_matcher(query);
    let mut offer = |v: &str| {
        if !searching || matches(v) {
            add(v, words(field, v), exact && current.as_deref() == Some(v));
        }
    };
    if field == Compilation {
        offer("1");
        offer("0");
    } else if let Some(row) = row {
        for v in &row.values { offer(v); }
    }
    searchable
}

#[test]
fn a_decade_has_a_starting_cursor_but_no_single_selected_year() {
    let filter = LibraryFilter { year_from: 1990, year_to: 1999, ..Default::default() };
    let facets = nori_core::browse::LibraryFacets { years: vec![1989, 1990, 1999], ..Default::default() }.into_choices(false);
    let selected = |client| {
        let mut years = Vec::new();
        choices(Year, &filter, &facets, client, "", |value, _, chosen| {
            if chosen {
                years.push(value.to_owned());
            }
        });
        years
    };
    assert_eq!(selected(Client::Terminal), ["1990"]);
    assert!(selected(Client::Desktop).is_empty());
}

#[test]
fn filter_rows_keep_lost_picks_and_search_only_matches_values() {
    let f = LibraryFilter { mood: Some("Quiet".into()), ..Default::default() };
    let facets = nori_core::browse::LibraryFacets { years: (1990..1999).collect(), ..Default::default() }.into_choices(false);
    let mut fields = Vec::new();
    rows(&f, &facets, |field, _| fields.push(field));
    assert_eq!(fields, [Year, Mood]);
    let mut shown = Vec::new();
    assert!(choices(Year, &f, &facets, Client::Desktop, "94", |v, _, _| shown.push(v.to_owned())));
    assert_eq!(shown, ["1994"]);
}
