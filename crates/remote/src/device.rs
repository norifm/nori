//! What a controlled device does with a command, by how its queue stands now.

use crate::wire::{Op, Refusal};

/// Whether the platform's player may carry out `op`, the queue at revision `rev` with `len` songs.
pub fn admit(op: &Op, rev: u64, len: u32) -> Result<(), Refusal> {
    let at = |index: u32, of: u64| {
        if of != rev {
            Err(Refusal::Stale)
        } else if index >= len {
            Err(Refusal::Unknown)
        } else {
            Ok(())
        }
    };
    match *op {
        Op::Jump { index, rev } | Op::Remove { index, rev } => at(index, rev),
        Op::Move { from, to, rev } => at(from, rev).and(at(to, rev)),
        Op::Restore { index, .. } if index > len => Err(Refusal::Unknown),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_admitted() {
        let jump = |index, rev| Op::Jump { index, rev };
        let cases: &[(Op, Result<(), Refusal>)] = &[
            (Op::Play, Ok(())),
            (jump(2, 7), Ok(())),
            (jump(2, 6), Err(Refusal::Stale)),
            (jump(3, 7), Err(Refusal::Unknown)),
            (Op::Move { from: 0, to: 3, rev: 7 }, Err(Refusal::Unknown)),
            (Op::Remove { index: 1, rev: 8 }, Err(Refusal::Stale)),
            (Op::Restore { song: Default::default(), index: 3 }, Ok(())),
            (Op::Restore { song: Default::default(), index: 4 }, Err(Refusal::Unknown)),
        ];
        for (op, want) in cases {
            assert_eq!(admit(op, 7, 3), *want, "{op:?}");
        }
    }
}
