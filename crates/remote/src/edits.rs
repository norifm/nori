//! What an edit changed in a queue, so a device mirroring the queue need not read it all again. The mirror
//! checks what comes out against the player's [`digest`](crate::digest), and reads the pages where they differ.

use std::collections::HashMap;
use std::sync::Arc;

use crate::wire::{DeviceState, Edited, Entry};

/// The entries of a queue at revision `rev`, by the numbers they keep while they are in it.
#[derive(Debug, Clone, Default)]
pub struct Order {
    pub rev: u64,
    /// In list order.
    pub seqs: Arc<Vec<u64>>,
    /// The list indexes in the order they play; None in list order.
    pub turns: Option<Vec<u32>>,
}

impl Order {
    fn at(&self, turn: usize) -> usize {
        self.turns.as_ref().map_or(turn, |t| t[turn] as usize)
    }
}

/// What lies between two orders of one queue: the list indexes of the older one that go, and the turns of
/// the newer one whose rows come. The rest keep their order, in the list and in playing.
#[derive(Debug, PartialEq)]
pub struct Changed {
    pub gone: Vec<u32>,
    pub came: Vec<u32>,
}

pub fn changed(old: &Order, new: &Order) -> Changed {
    let (was, is) = (old.seqs.len(), new.seqs.len());
    let now: HashMap<u64, u32> = new.seqs.iter().enumerate().map(|(i, &s)| (s, i as u32)).collect();
    let mut turn_of = vec![0; is];
    (0..is).for_each(|t| turn_of[new.at(t)] = t as u32);
    // Those that stay, as they played: (index then, index now).
    let stay: Vec<(usize, u32)> = (0..was).filter_map(|t| {
        let i = old.at(t);
        Some((i, *now.get(&old.seqs[i])?))
    }).collect();
    let turns: Vec<u32> = stay.iter().map(|&(_, i)| turn_of[i as usize]).collect();
    // Of those that play in the same order, the ones listed in the same order too.
    let mut stay: Vec<(usize, u32)> = rising(&turns).into_iter().map(|k| stay[k]).collect();
    stay.sort_unstable();
    let listed: Vec<u32> = stay.iter().map(|&(_, i)| i).collect();
    let (mut left, mut kept) = (vec![true; was], vec![false; is]);
    for k in rising(&listed) {
        left[stay[k].0] = false;
        kept[stay[k].1 as usize] = true;
    }
    Changed {
        gone: (0..was).filter(|&i| left[i]).map(|i| i as u32).collect(),
        came: (0..is).filter(|&t| !kept[new.at(t)]).map(|t| t as u32).collect(),
    }
}

/// The places of a longest rising run of `v`, whose numbers are all different.
fn rising(v: &[u32]) -> Vec<usize> {
    if v.is_sorted() {
        return (0..v.len()).collect();
    }
    // `ends[n]`: where the run of n + 1 numbers that ends lowest ends.
    let (mut ends, mut before): (Vec<usize>, Vec<Option<usize>>) = (Vec::new(), Vec::with_capacity(v.len()));
    for (k, n) in v.iter().enumerate() {
        let at = ends.partition_point(|&e| v[e] < *n);
        before.push(at.checked_sub(1).map(|p| ends[p]));
        if at == ends.len() { ends.push(k) } else { ends[at] = k }
    }
    let mut run: Vec<usize> = std::iter::successors(ends.last().copied(), |&k| before[k]).collect();
    run.reverse();
    run
}

/// `rows`, of a queue in play order, with edit `e` in it, `len` songs long then; None when that does not fit.
/// Rows of songs that go may be missing already.
fn laid(mut rows: Vec<Entry>, e: &Edited, len: usize) -> Option<Vec<Entry>> {
    // The numbers may be anything: nothing is made longer than the rows there are.
    let was = len.checked_add(e.gone.len())?.checked_sub(e.came.len()).filter(|&was| was <= rows.len() + e.gone.len())?;
    let mut goes = vec![false; was];
    for &i in &e.gone {
        *goes.get_mut(i as usize)? = true;
    }
    rows.retain(|r| goes.get(r.index as usize) != Some(&true));
    if rows.len() + e.came.len() != len {
        return None;
    }
    let (mut listed, mut played) = (vec![false; len], vec![None; len]);
    for r in &e.came {
        if std::mem::replace(listed.get_mut(r.index as usize)?, true) || played.get_mut(r.turn as usize)?.replace(r).is_some() {
            return None;
        }
    }
    // The others take the places left, in the order they had.
    let mut free = (0..len as u32).filter(|&i| !listed[i as usize]);
    let now: Vec<Option<u32>> = goes.iter().map(|&goes| if goes { None } else { free.next() }).collect();
    let mut rest = rows.into_iter();
    played.into_iter().enumerate().map(|(turn, came)| match came {
        Some(r) => Some(r.clone()),
        None => rest.next().and_then(|r| Some(Entry { index: (*now.get(r.index as usize)?)?, turn: turn as u32, ..r })),
    }).collect()
}

/// The queue `state` is of, from `rows`, the whole of it in play order before edit `e`. None unless every row
/// comes out as the device has it, by its `digest`.
pub fn followed(rows: Vec<Entry>, e: &Edited, state: &DeviceState, digest: u64) -> Option<Vec<Entry>> {
    let mut rows = laid(rows, e, state.len as usize)?;
    // The songs around the one playing are newest in the state.
    for e in &state.entries {
        *rows.get_mut(e.turn as usize)? = e.clone();
    }
    (crate::digest::digest(&rows) == digest).then_some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::digest;

    fn row(index: usize, turn: usize, seq: u64) -> Entry {
        Entry { index: index as u32, turn: turn as u32, id: format!("s{}", seq % 50), title: format!("Song {seq}"), ..Default::default() }
    }

    fn rows(o: &Order) -> Vec<Entry> {
        (0..o.seqs.len()).map(|t| row(o.at(t), t, o.seqs[o.at(t)])).collect()
    }

    fn edit(old: &Order, new: &Order) -> Edited {
        let c = changed(old, new);
        Edited { gone: c.gone, came: c.came.iter().map(|&t| row(new.at(t as usize), t as usize, new.seqs[new.at(t as usize)])).collect() }
    }

    fn state(new: &Order) -> (DeviceState, u64) {
        let rows = rows(new);
        (DeviceState { rev: new.rev, len: rows.len() as u32, ..Default::default() }, digest(&rows))
    }

    /// Numbers that look like any.
    fn chance() -> impl FnMut(usize) -> usize {
        let mut seed = 7u64;
        move |n| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n.max(1)
        }
    }

    /// Any run of edits of any kind, in list order or shuffled, comes out as the queue is.
    #[test]
    fn edits_lead_to_the_queue_there_is() {
        let mut any = chance();
        for round in 0..400 {
            let len = any(60) + 1;
            let mut fresh = len as u64;
            let mut turns: Vec<u32> = (0..len as u32).collect();
            for k in 0..len {
                turns.swap(k, any(len));
            }
            let mut at = Order { rev: 1, seqs: Arc::new((0..len as u64).collect()), turns: (round % 2 == 1).then_some(turns) };
            let first = at.clone();
            for rev in 2..5 {
                at.rev = rev;
                let n = at.seqs.len();
                let mut seqs = (*at.seqs).clone();
                match any(5) {
                    // Added, anywhere in the list and the order.
                    0 => for _ in 0..any(4) {
                        let i = any(seqs.len() + 1);
                        seqs.insert(i, fresh);
                        fresh += 1;
                        if let Some(t) = &mut at.turns {
                            t.iter_mut().filter(|o| **o >= i as u32).for_each(|o| *o += 1);
                            t.insert(any(t.len() + 1), i as u32);
                        }
                    },
                    // Taken out.
                    1 if n > 0 => {
                        let i = any(n);
                        seqs.remove(i);
                        if let Some(t) = &mut at.turns {
                            t.retain(|&o| o != i as u32);
                            t.iter_mut().filter(|o| **o > i as u32).for_each(|o| *o -= 1);
                        }
                    }
                    // Moved in the list, those playing in its order with it.
                    2 if n > 0 => {
                        let (from, to) = (any(n), any(n));
                        let s = seqs.remove(from);
                        seqs.insert(to, s);
                    }
                    // Moved in the order alone; or shuffled, or no longer.
                    3 if n > 0 => {
                        let mut t = at.turns.take().unwrap_or_else(|| (0..n as u32).collect());
                        let o = t.remove(any(n));
                        t.insert(any(n), o);
                        at.turns = Some(t);
                    }
                    _ => at.turns = None,
                }
                at.seqs = Arc::new(seqs);
            }
            let (st, d) = state(&at);
            let all = edit(&first, &at);
            assert_eq!(followed(rows(&first), &all, &st, d), Some(rows(&at)), "round {round}");
            // The mirror took out a song itself, which went there too.
            let mut less = rows(&first);
            less.retain(|r| Some(&r.index) != all.gone.first());
            assert_eq!(followed(less, &all, &st, d), Some(rows(&at)), "round {round}");
        }
    }

    #[test]
    fn one_song_edited_is_one_row() {
        let old = Order { rev: 1, seqs: Arc::new((0..1_000).collect()), turns: None };
        let with = |f: &dyn Fn(&mut Vec<u64>)| {
            let mut seqs = (*old.seqs).clone();
            f(&mut seqs);
            changed(&old, &Order { rev: 2, seqs: Arc::new(seqs), turns: None })
        };
        assert_eq!(with(&|s| { s.remove(20); }), Changed { gone: vec![20], came: vec![] });
        assert_eq!(with(&|s| s.insert(4, 5_000)), Changed { gone: vec![], came: vec![4] });
        assert_eq!(with(&|s| { let m = s.remove(500); s.insert(4, m) }), Changed { gone: vec![500], came: vec![4] });
        let mut turns: Vec<u32> = (0..1_000).rev().collect();
        let old = Order { turns: Some(turns.clone()), ..old };
        let m = turns.remove(7);
        turns.insert(900, m);
        let new = Order { rev: 2, turns: Some(turns), ..old.clone() };
        assert_eq!(changed(&old, &new), Changed { gone: vec![992], came: vec![900] });
    }

    /// Whatever comes over the wire: nothing or the very queue, never a panic, nor memory for the numbers in it.
    #[test]
    fn an_edit_that_does_not_fit_gives_nothing() {
        let old = Order { rev: 1, seqs: Arc::new((0..12).collect()), turns: Some(vec![3, 0, 11, 5, 1, 2, 4, 10, 6, 9, 7, 8]) };
        let new = Order { rev: 2, seqs: Arc::new(vec![0, 1, 50, 2, 3, 5, 9, 6, 7, 8, 10, 11]), turns: Some(vec![4, 0, 11, 5, 1, 2, 3, 10, 7, 6, 8, 9]) };
        let (good, (st, d)) = (edit(&old, &new), state(&new));
        assert_eq!(followed(rows(&old), &good, &st, d), Some(rows(&new)));
        assert_eq!(followed(rows(&old), &good, &st, d ^ 1), None);
        let mut any = chance();
        let mut held = 0;
        for round in 0..20_000 {
            let (mut e, mut st, mut have) = (good.clone(), st.clone(), rows(&old));
            for _ in 0..=any(3) {
                let wild = [0, 1, 11, 12, 13, u32::MAX - 1, u32::MAX, any(14) as u32][any(8)];
                match any(12) {
                    0 => e.gone.push(wild),
                    1 => { let at = any(e.gone.len()); e.gone[at..].iter_mut().take(1).for_each(|g| *g = wild); }
                    2 => e.gone.reverse(),
                    3 => e.gone.clear(),
                    4 => { let at = any(e.came.len()); e.came[at..].iter_mut().take(1).for_each(|r| r.index = wild); }
                    5 => { let at = any(e.came.len()); e.came[at..].iter_mut().take(1).for_each(|r| r.turn = wild); }
                    6 => e.came.extend(e.came.last().cloned()),
                    7 => { e.came.pop(); }
                    8 => st.len = wild,
                    9 => st.entries.push(row(wild as usize, wild as usize, 3)),
                    10 => { have.remove(any(have.len())); }
                    _ => { let at = any(have.len()); have[at].index = wild; }
                }
            }
            let out = followed(have, &e, &st, d);
            held += usize::from(out.is_some());
            assert!(out.is_none_or(|out| out == rows(&new)), "round {round}: {e:?}");
        }
        assert!(held > 0, "some of it does no harm");
        // An edit laid twice, or over the queue it leads to.
        assert_eq!(followed(rows(&new), &good, &st, d), None);
        // Nor does a queue said to be endless take memory.
        let endless = DeviceState { len: u32::MAX, ..st.clone() };
        assert_eq!(followed(rows(&old), &Edited { gone: vec![u32::MAX; 500], came: vec![] }, &endless, d), None);
    }
}
