//! Sort positions first so the library views share one stable sort. This also keeps large
//! records in place during comparisons. Each row moves into place in the final pass.

use std::cmp::Ordering;

pub(crate) trait Arrange<T> {
    /// As `slice::sort_by`.
    fn arrange_by(&mut self, compare: impl FnMut(&T, &T) -> Ordering);

    /// As `slice::sort_by_key`.
    fn arrange_by_key<K: Ord>(&mut self, key: impl FnMut(&T) -> K);
}

impl<T> Arrange<T> for [T] {
    fn arrange_by(&mut self, mut compare: impl FnMut(&T, &T) -> Ordering) {
        if self.len() < 2 {
            return;
        }
        let places = places(self.len(), &mut |a, b| compare(&self[a], &self[b]));
        put(places, &mut |a, b| self.swap(a, b));
    }

    fn arrange_by_key<K: Ord>(&mut self, mut key: impl FnMut(&T) -> K) {
        self.arrange_by(|a, b| key(a).cmp(&key(b)));
    }
}

/// For each place of the sorted list, where its row stands now.
fn places(len: usize, compare: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut places: Vec<usize> = (0..len).collect();
    places.sort_by(|&a, &b| compare(a, b));
    places
}

/// Brings the row of `places[i]` to `i`, with at most one swap per row.
fn put(mut places: Vec<usize>, swap: &mut dyn FnMut(usize, usize)) {
    for start in 0..places.len() {
        let mut at = start;
        loop {
            let from = std::mem::replace(&mut places[at], at);
            if from == start {
                break;
            }
            swap(at, from);
            at = from;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arranges_as_the_standard_sort_does() {
        let mut rng = crate::mixes::Rng::new(7);
        for len in (0..40).chain([500, 3000]) {
            for kinds in [1, 3, 50, u64::MAX] {
                // The second field tells equal rows apart.
                let rows: Vec<(u64, usize)> = (0..len).map(|i| (rng.next_u64() % kinds, i)).collect();
                let (mut ours, mut std) = (rows.clone(), rows);
                ours.arrange_by(|a, b| b.0.cmp(&a.0));
                std.sort_by_key(|r| std::cmp::Reverse(r.0));
                assert_eq!(ours, std);
                ours.arrange_by_key(|r| r.0);
                std.sort_by_key(|r| r.0);
                assert_eq!(ours, std);
            }
        }
    }
}
