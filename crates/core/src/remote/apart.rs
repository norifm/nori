//! The devices disconnected from this one: neither follows what the other plays, and each plays on its own,
//! until either is connected to the other again. Both keep the choice, so it holds whichever of them looks for
//! music first, and after a restart. Each device's published state carries its side ([`Apart`]), at its door as
//! in the group's room.

use nori_remote::wire::Apart;

use crate::settings_store::Settings;

/// Where they are kept.
const KEPT: &str = "remoteApart";

#[derive(Debug, Default)]
pub(super) struct Aparts(pub Vec<Apart>);

impl Aparts {
    pub fn load(settings: &Settings) -> Aparts {
        Aparts(settings.app_value(KEPT).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
    }

    pub fn save(&self, settings: &Settings) {
        settings.keep_app_value(KEPT, serde_json::to_string(&self.0).expect("plain data"));
    }

    fn of(&self, id: &str) -> Option<&Apart> {
        self.0.iter().find(|a| a.id == id)
    }

    pub fn has(&self, id: &str) -> bool {
        self.of(id).is_some_and(|a| a.on)
    }

    fn put(&mut self, apart: Apart) {
        self.0.retain(|a| a.id != apart.id);
        self.0.push(apart);
    }

    /// The user disconnects device `id` or connects to it again; `theirs` is what it last said of this one.
    /// Whether that changed anything.
    pub fn choose(&mut self, id: &str, on: bool, theirs: Option<&Apart>) -> bool {
        if self.has(id) == on {
            return false;
        }
        let n = self.of(id).into_iter().chain(theirs).map(|a| a.n).max().unwrap_or(0) + 1;
        self.put(Apart { id: id.into(), n, on });
        true
    }

    /// Device `id` said `theirs` of this one, or nothing. Whether anything changed here. A pair connected again
    /// keeps its count: forgotten, an older word still on its way would part the two once more.
    pub fn heard(&mut self, id: &str, theirs: Option<&Apart>) -> bool {
        let Some(t) = theirs else { return false };
        let news = match self.of(id) {
            // Two choices made at once, neither knowing of the other: apart, on both.
            Some(m) => t.n > m.n || t.n == m.n && t.on && !m.on,
            // Kept when it says connected too: an older word may still follow it.
            None => true,
        };
        if news {
            self.put(Apart { id: id.into(), ..t.clone() });
        }
        news
    }

    /// Device `id` left the group.
    pub fn forget(&mut self, id: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|a| a.id != id);
        self.0.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_come_to_the_last_choice_whatever_arrives_late() {
        let (mut a, mut b) = (Aparts::default(), Aparts::default());
        let said = |s: &Aparts, of: &str| s.of(of).cloned();
        assert!(a.choose("b", true, None) && !a.choose("b", true, None));
        let first = said(&a, "b");
        assert!(b.heard("a", first.as_ref()) && b.has("a"));
        assert!(!b.heard("a", first.as_ref()), "said again, it is no news");
        // Connected again before `b`'s word is back: what `b` said before it heard, nothing or the first
        // choice, does not part them.
        assert!(a.choose("b", false, None));
        assert!(!a.heard("b", None) && !a.heard("b", said(&b, "a").as_ref()) && !a.has("b"));
        assert!(b.heard("a", said(&a, "b").as_ref()) && !b.has("a"));
        assert!(!b.heard("a", first.as_ref()) && !b.has("a"));
        // To a device that never heard the first choice, the second comes first.
        let mut late = Aparts::default();
        assert!(late.heard("a", said(&a, "b").as_ref()) && !late.heard("a", first.as_ref()) && !late.has("a"));
        // The other one's turn, and then both at once.
        assert!(b.choose("a", true, said(&a, "b").as_ref()) && a.heard("b", said(&b, "a").as_ref()) && a.has("b"));
        assert!(a.choose("b", false, None) && b.choose("a", false, None));
        assert!(!a.heard("b", said(&b, "a").as_ref()) && !b.heard("a", said(&a, "b").as_ref()));
        assert!(!a.has("b") && !b.has("a"));
    }
}
