//! Display lines derived from a record's own fields (no translated words).

use alloc::{borrow::Cow, format, string::{String, ToString}};

/// Keep a name's strong right-to-left characters from reordering adjacent labels and numbers.
/// Only for names embedded in display text. Leave standalone names and source fields untouched.
pub fn isolate(name: &str) -> Cow<'_, str> {
    use unicode_bidi::{bidi_class, BidiClass};
    if name.chars().any(|c| c >= '\u{590}' && matches!(bidi_class(c), BidiClass::R | BidiClass::AL)) {
        Cow::Owned(format!("\u{2068}{name}\u{2069}"))
    } else {
        Cow::Borrowed(name)
    }
}

/// Album subtitle: "Artist · 2019", omitting empty parts.
pub fn album_subtitle(artist: &str, year: u32) -> String {
    match (artist.is_empty(), year > 0) {
        (false, true) => format!("{} · {year}", isolate(artist)),
        (false, false) => artist.to_string(),
        (true, true) => year.to_string(),
        (true, false) => String::new(),
    }
}

/// Song row subtitle: explicit mark, then the artist unless it matches `page_artist` (case-insensitive).
pub fn song_line(explicit_status: crate::model::ExplicitStatus, artist: &str, page_artist: Option<&str>) -> String {
    let show = page_artist.is_none_or(|p| !artist.to_lowercase().eq(&p.to_lowercase()));
    let mut out = String::new();
    if explicit_status == crate::model::ExplicitStatus::Explicit {
        out.push_str("🅴 ");
    }
    if show {
        if out.is_empty() {
            return artist.to_string();
        }
        out.push_str(&isolate(artist));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolates_only_names_with_strong_rtl_text() {
        for name in ["فيروز", "שלום", "DJ فيروز", "123 אב"] {
            assert_eq!(isolate(name), format!("\u{2068}{name}\u{2069}"));
        }
        for name in ["", "Björk", "東京", "١٢٣", "۰۱۲", "🎵"] {
            assert!(matches!(isolate(name), Cow::Borrowed(s) if s == name));
        }
        assert_eq!(album_subtitle("فيروز", 1991), "\u{2068}فيروز\u{2069} · 1991");
        assert_eq!(album_subtitle("فيروز", 0), "فيروز");
    }

    #[test]
    fn lines() {
        assert_eq!(album_subtitle("A Long Artist Name", 2019), "A Long Artist Name · 2019");
        assert_eq!((album_subtitle("", 2019), album_subtitle("A", 0), album_subtitle("", 0)), ("2019".into(), "A".into(), String::new()));

        // Song line marks explicit and hides page artist.
        assert_eq!(song_line(crate::model::ExplicitStatus::Explicit, "Muse", None), "🅴 Muse");
        assert_eq!(song_line(crate::model::ExplicitStatus::Clean, "Muse", Some("muse")), "");
        assert_eq!(song_line(crate::model::ExplicitStatus::Unmarked, "Muse", Some("Other")), "Muse");
    }

}
