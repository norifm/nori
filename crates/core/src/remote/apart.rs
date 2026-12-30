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

    /// Device `id` said `theirs` of this one, or nothing. Whether anything changed here.
    pub fn heard(&mut self, id: &str, theirs: Option<&Apart>) -> bool {
        let mine = self.of(id);
        if let Some(t) = theirs.filter(|t| mine.is_none_or(|m| t.n > m.n)) {
            // Connected is how two devices start: there is nothing to keep of it.
            if mine.is_none() && !t.on {
                return false;
            }
            self.put(Apart { id: id.into(), ..t.clone() });
            return true;
        }
        // Connected again, and the other knows, as it says the same or keeps nothing anymore.
        if mine.is_some_and(|m| !m.on && theirs.is_none_or(|t| t.n == m.n)) {
            return self.forget(id);
        }
        false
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

    /// Two devices, each hearing the other's side in turn.
    #[test]
    fn both_come_to_the_last_choice_and_keep_nothing_once_connected() {
        let (mut a, mut b) = (Aparts::default(), Aparts::default());
        let said = |s: &Aparts, of: &str| s.of(of).cloned();
        assert!(a.choose("b", true, None));
        assert!(!a.choose("b", true, None));
        assert!(b.heard("a", said(&a, "b").as_ref()) && b.has("a"));
        assert!(!b.heard("a", said(&a, "b").as_ref()), "said again, it is no news");
        // Connected on the other one, while this one is away and still says otherwise.
        assert!(b.choose("a", false, said(&a, "b").as_ref()));
        assert!(!b.heard("a", said(&a, "b").as_ref()) && !b.has("a"));
        assert!(a.heard("b", said(&b, "a").as_ref()) && !a.has("b"));
        assert!(b.heard("a", said(&a, "b").as_ref()) && b.0.is_empty());
        // Before `a` heard that `b` keeps nothing, it is disconnected there again: that is the newer choice.
        assert!(b.choose("a", true, said(&a, "b").as_ref()));
        assert!(a.heard("b", said(&b, "a").as_ref()) && a.has("b"));
    }
}
