//! A scan's plan: what a platform lists now against what the last scan kept. A file at a path kept, of
//! the same size and time, is not read again. A song is the row a scan keeps for its file, not its
//! path: a file that moved or was renamed is known again by its audio's fingerprint ([`rematch`]), so
//! its song, with its plays and seal, stays the same.

use std::collections::hash_map::Entry;
use std::collections::HashMap;

use crate::FoundFile;

/// A music file as the last scan kept it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    /// The row that is its song.
    pub row: i64,
    pub path: String,
    pub size: u64,
    pub modified_ms: i64,
    /// Its audio's ([`crate::tags::Read::fingerprint`]); None for a file left out as no music nori plays.
    pub fingerprint: Option<u64>,
    /// Not listed by the last scan either: its drive may be unplugged, so its song is known again.
    pub gone: bool,
}

/// What a scan does with each music file.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Kept rows whose file changed in place: read again.
    pub changed: Vec<(i64, FoundFile)>,
    /// Files at paths not kept: read, then [`rematch`]ed against `gone`.
    pub new: Vec<FoundFile>,
    /// Rows of files gone that are listed again as they were.
    pub back: Vec<i64>,
    /// Kept files not listed: moved, renamed, deleted, or on a drive that is not there.
    pub gone: Vec<Known>,
}

impl Plan {
    /// Nothing to read or drop: the library stands as it is.
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.new.is_empty() && self.back.is_empty() && self.gone.iter().all(|k| k.gone)
    }

    /// The files to read.
    pub fn to_read(&self) -> usize {
        self.changed.len() + self.new.len()
    }
}

/// What to do with the music files `found` (other kinds are not planned) when the last scan kept `known`.
pub fn plan(known: Vec<Known>, found: &[FoundFile]) -> Plan {
    let mut kept: HashMap<&str, &Known> = known.iter().map(|k| (k.path.as_str(), k)).collect();
    let mut plan = Plan::default();
    let mut seen = std::collections::HashSet::with_capacity(found.len());
    for f in found {
        // A file listed twice is one song.
        if !seen.insert(f.path.as_str()) {
            continue;
        }
        match kept.remove(f.path.as_str()) {
            Some(k) if k.size == f.size && k.modified_ms == f.modified_ms => {
                if k.gone {
                    plan.back.push(k.row);
                }
            }
            Some(k) => plan.changed.push((k.row, f.clone())),
            None => plan.new.push(f.clone()),
        }
    }
    let mut gone: Vec<Known> = kept.into_values().cloned().collect();
    // When copies share a fingerprint, prefer the one that disappeared this scan.
    // An older missing copy may still be on an unplugged drive.
    gone.sort_by(|a, b| a.gone.cmp(&b.gone).then_with(|| a.path.cmp(&b.path)));
    plan.gone = gone;
    plan
}

/// The row of a gone file whose audio has `fingerprint`, taken out of `gone`: a new file is that song,
/// moved or renamed. None for a song new to the library.
pub fn rematch(gone: &mut Vec<Known>, fingerprint: u64) -> Option<i64> {
    let at = gone.iter().position(|k| k.fingerprint == Some(fingerprint))?;
    Some(gone.remove(at).row)
}

/// Indexed view of gone files for O(1) fingerprint rematching across many moved or renamed files,
/// preserving the same tie-breaking order as [`rematch`].
#[derive(Debug, Default)]
pub struct Rematcher {
    gone: Vec<Known>,
    taken: Vec<bool>,
    /// Next index in `gone` sharing the same fingerprint.
    next: Vec<Option<usize>>,
    /// Earliest unmatched index in `gone` for each fingerprint.
    heads: HashMap<u64, usize>,
}

impl Rematcher {
    /// Indexes `gone` by fingerprint. Duplicate fingerprints are yielded in `gone`'s original order.
    pub fn new(gone: Vec<Known>) -> Self {
        if gone.is_empty() {
            return Self::default();
        }
        let len = gone.len();
        let mut next = vec![None; len];
        let mut heads = HashMap::with_capacity(len);
        // Insert in reverse so each chain's head is the earliest matching position in `gone`.
        for i in (0..len).rev() {
            if let Some(fp) = gone[i].fingerprint {
                next[i] = heads.insert(fp, i);
            }
        }
        Self { gone, taken: vec![false; len], next, heads }
    }

    /// The row of the earliest unmatched gone file with `fingerprint`, marking it taken.
    /// None when no unmatched gone file has that fingerprint.
    pub fn take(&mut self, fingerprint: u64) -> Option<i64> {
        let Entry::Occupied(mut entry) = self.heads.entry(fingerprint) else {
            return None;
        };
        let idx = *entry.get();
        if let Some(next) = self.next[idx] {
            *entry.get_mut() = next;
        } else {
            entry.remove();
        }
        self.taken[idx] = true;
        Some(self.gone[idx].row)
    }

    /// The gone files that were not rematched, in their original order.
    pub fn into_remaining(self) -> impl Iterator<Item = Known> {
        self.gone.into_iter().zip(self.taken).filter_map(|(k, taken)| (!taken).then_some(k))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(path: &str, size: u64, modified_ms: i64) -> FoundFile {
        FoundFile { path: path.into(), size, modified_ms }
    }

    fn known(row: i64, path: &str, size: u64, fingerprint: u64) -> Known {
        Known { row, path: path.into(), size, modified_ms: 1, fingerprint: Some(fingerprint), gone: false }
    }

    #[test]
    fn only_files_new_or_changed_are_read() {
        let kept = vec![known(1, "/m/a.flac", 10, 7), known(2, "/m/b.flac", 10, 8), known(3, "/m/c.flac", 10, 9), known(4, "/m/e.flac", 10, 10)];
        let p = plan(kept, &[found("/m/a.flac", 10, 1), found("/m/b.flac", 11, 1), found("/m/d.flac", 10, 1), found("/m/e.flac", 10, 2)]);
        assert_eq!(p.changed, [(2, found("/m/b.flac", 11, 1)), (4, found("/m/e.flac", 10, 2))], "a same-size edit also needs new tags");
        assert_eq!(p.new, vec![found("/m/d.flac", 10, 1)]);
        assert_eq!(p.gone.iter().map(|k| k.row).collect::<Vec<_>>(), [3]);
        assert_eq!(p.to_read(), 3);
        assert!(plan(vec![known(1, "/m/a.flac", 10, 7)], &[found("/m/a.flac", 10, 1)]).is_empty(), "nothing changed: nothing to do");
    }

    /// A file gone and listed again is the song it was; a list naming one twice reads it once.
    #[test]
    fn a_file_that_comes_back_is_not_read() {
        let away = || Known { gone: true, ..known(1, "/m/a.flac", 10, 7) };
        assert!(plan(vec![away()], &[]).is_empty(), "gone already");
        let back = found("/m/a.flac", 10, 1);
        let p = plan(vec![away()], &[back.clone(), back.clone()]);
        assert_eq!((p.back.as_slice(), p.to_read(), p.gone.len()), ([1].as_slice(), 0, 0));
        let new = found("/m/b.flac", 10, 1);
        assert_eq!(plan(Vec::new(), &[new.clone(), new]).to_read(), 1);
    }

    /// A moved file takes the gone row with its fingerprint, once; another new file is a new song.
    #[test]
    fn a_moved_file_is_its_gone_song_again() {
        let mut gone = vec![known(3, "/m/c.flac", 10, 9), known(4, "/m/e.flac", 10, 9)];
        assert_eq!(rematch(&mut gone, 9), Some(3));
        assert_eq!(rematch(&mut gone, 9), Some(4), "a second copy is the second song");
        assert_eq!(rematch(&mut gone, 9), None);
        assert_eq!(rematch(&mut vec![known(5, "/x", 1, 1)], 2), None);
        assert_eq!(rematch(&mut vec![Known { fingerprint: None, ..known(6, "/y", 1, 1) }], 1), None, "a file left out is no song to know again");
    }

    #[test]
    fn rematcher_preserves_order_duplicates_and_ids() {
        // Renamed files keep their row IDs via plan() + Rematcher, including duplicate fingerprints.
        let kept = vec![
            known(10, "/m/dup_b.flac", 10, 42),
            known(20, "/m/dup_a.flac", 10, 42),
            known(30, "/m/dup_c.flac", 10, 42),
            known(40, "/m/renamed.flac", 10, 99),
            known(50, "/m/kept.flac", 10, 100),
            known(60, "/m/changed.flac", 10, 101),
            Known { fingerprint: None, ..known(70, "/m/unreadable.flac", 10, 42) },
            known(80, "/m/deleted.flac", 10, 200),
        ];
        let p = plan(
            kept,
            &[
                found("/m/kept.flac", 10, 1),
                found("/m/changed.flac", 11, 1),
                found("/m/moved/renamed_new.flac", 10, 1),
                found("/m/moved/dup_1.flac", 10, 1),
                found("/m/moved/dup_2.flac", 10, 1),
                found("/m/brand_new.flac", 10, 1),
            ],
        );
        assert_eq!(p.changed, vec![(60, found("/m/changed.flac", 11, 1))]);
        assert_eq!(p.new.len(), 4);

        // Compare Rematcher step-for-step against linear rematch on the same gone list.
        let mut linear_gone = p.gone.clone();
        let mut rematcher = Rematcher::new(p.gone);
        let queries = [99u64, 42, 42, 777, 42, 42, 99];
        let expected_rows = [Some(40), Some(20), Some(10), None, Some(30), None, None];
        for (&fp, &expected) in queries.iter().zip(expected_rows.iter()) {
            let linear = rematch(&mut linear_gone, fp);
            let indexed = rematcher.take(fp);
            assert_eq!(indexed, expected, "fp={fp}");
            assert_eq!(indexed, linear, "Rematcher must match linear rematch for fp={fp}");
        }

        // Remaining gone files preserve original path-sorted order and keep fingerprint: None rows.
        let remaining: Vec<Known> = rematcher.into_remaining().collect();
        assert_eq!(remaining, linear_gone);
        assert_eq!(remaining.iter().map(|k| k.row).collect::<Vec<_>>(), vec![80, 70]);

        // Partial consumption of duplicate fingerprints leaves unconsumed tail in original order.
        let dup_gone = vec![known(1, "/m/a.flac", 10, 5), known(2, "/m/b.flac", 10, 7), known(3, "/m/c.flac", 10, 5), known(4, "/m/d.flac", 10, 5)];
        let mut partial = Rematcher::new(dup_gone);
        assert_eq!(partial.take(5), Some(1));
        assert_eq!(partial.take(5), Some(3));
        let left: Vec<i64> = partial.into_remaining().map(|k| k.row).collect();
        assert_eq!(left, vec![2, 4]);

        // Empty rematcher handles lookups cleanly.
        let mut empty = Rematcher::new(Vec::new());
        assert_eq!(empty.take(42), None);
        assert_eq!(empty.into_remaining().count(), 0);
    }

    #[test]
    #[ignore]
    fn bench_rematch_large_move() {
        let total_moved = 20_000usize;
        let total_deleted = 1_000usize;
        let mut gone = Vec::with_capacity(total_moved + total_deleted);
        let mut lookups = Vec::with_capacity(total_moved);
        for i in 0..total_moved {
            // Every 20th file shares a duplicate fingerprint with the previous one.
            let fp = if i % 20 == 19 { (i - 1) as u64 + 1_000 } else { i as u64 + 1_000 };
            gone.push(known(i as i64 + 1, &format!("/music/old/dir_{:03}/track_{:05}.flac", i / 12, i), 1000, fp));
            lookups.push(fp);
        }
        for i in 0..total_deleted {
            let idx = total_moved + i;
            let fp = if i % 5 == 0 { None } else { Some(1_000_000 + i as u64) };
            gone.push(Known {
                row: idx as i64 + 1,
                path: format!("/music/old/deleted/track_{:05}.flac", i),
                size: 1000,
                modified_ms: 1,
                fingerprint: fp,
                gone: false,
            });
        }
        gone.sort_by(|a, b| a.path.cmp(&b.path));
        // Lookup in reverse order to simulate realistic non-prefix matching.
        lookups.reverse();

        let start = std::time::Instant::now();
        let mut rematcher = Rematcher::new(gone);
        let mut matched = 0usize;
        for &fp in &lookups {
            if rematcher.take(fp).is_some() {
                matched += 1;
            }
        }
        let remaining: Vec<Known> = rematcher.into_remaining().collect();
        let elapsed = start.elapsed();
        eprintln!(
            "bench_rematch_large_move (indexed): matched={} remaining={} elapsed={:?}",
            matched,
            remaining.len(),
            elapsed,
        );
        assert_eq!(matched, total_moved);
        assert_eq!(remaining.len(), total_deleted);
    }
}
