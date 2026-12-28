//! One number for a whole queue: a device that has the rows from before learns with it whether they are
//! still the player's.

use crate::wire::Entry;

/// The digest of a queue's rows, added in play order. The same on both ends, another once a row differs.
#[derive(Default)]
pub struct Digest {
    state: u64,
    /// Each device names a song's source its own way: a row is told by which of the queue's sources it is of,
    /// in the order they come.
    sources: Vec<Option<String>>,
}

pub fn digest<'a>(rows: impl IntoIterator<Item = &'a Entry>) -> u64 {
    let mut d = Digest::default();
    rows.into_iter().for_each(|e| d.add(e));
    d.end()
}

impl Digest {
    pub fn add(&mut self, e: &Entry) {
        // Each field named, so a new one is thought of here too.
        // Keep the content digest compatible with peers that do not send entry sequences.
        let Entry { sequence: _, index, turn, id, title, artist, album, album_id, artist_id, artists, cover_art, duration, starred, external, by, source } = e;
        let of = self.sources.iter().position(|s| s.as_deref() == source.as_deref()).unwrap_or_else(|| {
            self.sources.push(source.clone());
            self.sources.len() - 1
        });
        self.number(u64::from(*index) << 32 | u64::from(*turn));
        self.number(u64::from(*duration) << 32 | (of as u64) << 2 | u64::from(*starred) << 1 | u64::from(*external));
        for text in [id, title, artist, album] {
            self.text(Some(text));
        }
        for text in [album_id, artist_id, by] {
            self.text(text.as_deref());
        }
        self.number(artists.len() as u64);
        for a in artists {
            self.text(Some(&a.id));
            self.text(Some(&a.name));
        }
        // Its key names the source too.
        self.text(cover_art.as_deref().map(nori_model::cover_id).as_deref());
    }

    pub fn end(self) -> u64 {
        self.state
    }

    fn text(&mut self, text: Option<&str>) {
        self.number(text.map_or(0, |t| t.len() as u64 + 1));
        for part in text.unwrap_or_default().as_bytes().chunks(8) {
            let mut word = [0; 8];
            word[..part.len()].copy_from_slice(part);
            self.number(u64::from_le_bytes(word));
        }
    }

    /// SplitMix64's step: one number that differs always shows to the end, several but for a chance of 2^-64.
    fn number(&mut self, n: u64) {
        let mut x = (self.state ^ n).wrapping_add(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        self.state = x ^ (x >> 31);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: u32) -> Entry {
        Entry { index: n, turn: n, id: format!("s{n}"), title: format!("Song {n}"), ..Default::default() }
    }

    #[test]
    fn any_row_that_differs_shows_but_not_a_devices_names_for_its_sources() {
        let e = Entry { id: "a".into(), title: "A song".into(), cover_art: Some("mf-1".into()), album_id: Some("x".into()), ..row(1) };
        let of = |e: &Entry| digest([&row(0), e, &row(2)]);
        for other in [
            Entry { index: 4, ..e.clone() },
            Entry { turn: 4, ..e.clone() },
            Entry { title: "A sonG".into(), ..e.clone() },
            Entry { artist: "x".into(), ..e.clone() },
            Entry { album_id: None, artist_id: Some("x".into()), ..e.clone() },
            Entry { cover_art: Some("mf-2".into()), ..e.clone() },
            Entry { starred: true, ..e.clone() },
            Entry { external: true, ..e.clone() },
            Entry { duration: 9, ..e.clone() },
            Entry { by: Some(String::new()), ..e.clone() },
            Entry { source: Some("other".into()), ..e.clone() },
        ] {
            assert_ne!(of(&e), of(&other), "{other:?}");
        }
        // Two songs of one id are told apart by which source each is of, whatever its name.
        let two = |a: &str, b: &str| {
            let key = |s: &str| nori_model::ItemKey { source: Some(s.into()), id: "mf-1".into() }.text().into_owned();
            let named = |s: &str, n| Entry { source: Some(s.into()), cover_art: Some(key(s)), id: "same".into(), ..row(n) };
            digest([&named(a, 0), &named(b, 1), &named(a, 2)])
        };
        assert_eq!(two("here", "there"), two("sync:1", "sync:2"));
        assert_ne!(two("here", "there"), two("here", "here"));
        // The same on every version and platform: it goes over the wire.
        assert_eq!(of(&e), OF_E);
    }

    const OF_E: u64 = 11_409_189_894_069_629_079;
}
