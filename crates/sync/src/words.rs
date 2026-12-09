//! The three words both screens show while pairing, made from both devices' one-time keys and the
//! meeting. The list (words.txt) is 512 short music words: genres, instruments, tempo and dynamics
//! terms, English on every client so two screens in different languages still compare, and no two of
//! them within two letters' change of each other, so none is mistaken for another.
//!
//! Three words are 27 bits. That is enough without a slow hash: the device with the profiles commits to
//! its key before it learns the new device's random answer (pairing.rs), so neither side, nor a server
//! in the middle, can search for keys that read as the other screen's words. An attacker gets one guess.

const LIST: &str = include_str!("words.txt");
const COUNT: usize = 512;

/// The words `digest` (a digest of both keys and the meeting) reads as.
pub(crate) fn words(digest: &[u8; 32]) -> Vec<String> {
    let list: Vec<&str> = LIST.lines().collect();
    let mut n = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) as usize;
    (0..3)
        .map(|_| {
            let word = list[n % COUNT];
            n /= COUNT;
            word.to_string()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Levenshtein distance.
    fn distance(a: &str, b: &str) -> usize {
        let b: Vec<char> = b.chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.chars().enumerate() {
            let mut next = vec![i + 1];
            for (j, cb) in b.iter().enumerate() {
                next.push((row[j + 1] + 1).min(next[j] + 1).min(row[j] + usize::from(ca != *cb)));
            }
            row = next;
        }
        row[b.len()]
    }

    #[test]
    fn the_list_is_512_short_lowercase_words_no_two_alike() {
        let list: Vec<&str> = LIST.lines().collect();
        assert_eq!(list.len(), COUNT);
        for w in &list {
            assert!((3..=9).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_lowercase()), "{w:?}");
        }
        for (i, a) in list.iter().enumerate() {
            for b in &list[i + 1..] {
                assert!(distance(a, b) >= 3, "{a} and {b} are too alike");
            }
        }
    }

    #[test]
    fn one_digest_reads_as_the_same_words_and_another_as_others() {
        let a = words(&[7; 32]);
        assert_eq!(a.len(), 3);
        assert_eq!(words(&[7; 32]), a);
        let mut other = [7; 32];
        other[2] = 8;
        assert_ne!(words(&other), a);
        assert_eq!(distance("kitten", "sitting"), 3, "the distance the list is checked with");
    }
}
