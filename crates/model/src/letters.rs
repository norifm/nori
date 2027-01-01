//! Letters compared as they are read: without case and accents.

use alloc::{string::String, vec, vec::Vec};

/// `c` in lower case, a Latin letter without its accent.
pub fn fold(c: char) -> char {
    match c {
        'À'..='Æ' | 'à'..='æ' | 'Ā'..='ą' => 'a',
        'Ç' | 'ç' | 'Ć'..='č' => 'c',
        'Ð' | 'ð' | 'Ď'..='đ' => 'd',
        'È'..='Ë' | 'è'..='ë' | 'Ē'..='ě' => 'e',
        'Ĝ'..='ģ' => 'g',
        'Ĥ'..='ħ' => 'h',
        'Ì'..='Ï' | 'ì'..='ï' | 'Ĩ'..='ĳ' => 'i',
        'Ĵ' | 'ĵ' => 'j',
        'Ķ'..='ĸ' => 'k',
        'Ĺ'..='ł' => 'l',
        'Ñ' | 'ñ' | 'Ń'..='ŋ' => 'n',
        'Ò'..='Ö' | 'Ø' | 'ò'..='ö' | 'ø' | 'Ō'..='œ' => 'o',
        'Ŕ'..='ř' => 'r',
        'ß' | 'Ś'..='š' | 'ſ' => 's',
        'Þ' | 'þ' | 'Ţ'..='ŧ' => 't',
        'Ù'..='Ü' | 'ù'..='ü' | 'Ũ'..='ų' => 'u',
        'Ŵ' | 'ŵ' => 'w',
        'Ý' | 'ý' | 'ÿ' | 'Ŷ'..='Ÿ' => 'y',
        'Ź'..='ž' => 'z',
        c => {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(l), None) => l,
                _ => c,
            }
        }
    }
}

/// Words of a search that say how a song is wanted, not which.
const FILLERS: [&str; 15] = ["a", "and", "audio", "by", "feat", "featuring", "ft", "hd", "hq", "lyric", "lyrics", "official", "the", "video", "x"];

/// Whether `word`, folded, says how a song is wanted, not which: "lyrics", "official", "by".
pub fn is_filler(word: &str) -> bool {
    FILLERS.contains(&word)
}

/// The words of `text`, folded ([`fold`]). An apostrophe parts none: "Don't" is "dont".
pub fn words(text: &str) -> Vec<String> {
    let text: String = text.chars().filter(|c| !is_apostrophe(*c)).collect();
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.chars().map(fold).collect()).collect()
}

/// Whether `c` stands in a word without parting it.
pub fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '’' | '‘' | '`')
}

/// The words of a search that say which song: without the fillers and the "original mix" shops add to a
/// title, unless there is nothing else.
pub fn telling_words(query: &str) -> Vec<String> {
    let all = words(query);
    let mut telling = Vec::with_capacity(all.len());
    let mut rest = all.iter().peekable();
    while let Some(w) = rest.next() {
        if w == "original" && rest.peek().is_some_and(|next| *next == "mix") {
            rest.next();
        } else if !is_filler(w) {
            telling.push(w.clone());
        }
    }
    if telling.is_empty() { all } else { telling }
}

/// Words a store adds to a title, which another copy of the song may lack.
const EDITIONS: [&str; 7] = ["edit", "original", "remaster", "remastered", "song", "songs", "version"];

fn is_edition(word: &str) -> bool {
    EDITIONS.contains(&word) || (word.len() == 4 && word.bytes().all(|b| b.is_ascii_digit()))
}

/// [`telling_words`] without those that name an edition ("Remastered 2011") either, unless there is nothing
/// else: what is left to look for when all the words found nothing.
pub fn song_words(query: &str) -> Vec<String> {
    let mut words = telling_words(query);
    if words.iter().any(|w| !is_edition(w)) {
        words.retain(|w| !is_edition(w));
    }
    words
}

/// How many letters apart two spellings of a word with `letters` letters may be to count as one: none for a
/// short word, which a letter makes another.
fn slack(letters: usize) -> usize {
    match letters {
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    }
}

/// How many letters `word` is from what was typed, where close enough to be a slip of the finger. Both
/// folded. The `last` word of a search may be half typed: only the start of `word` is compared then too.
pub fn misspelled(typed: &str, word: &str, last: bool) -> Option<usize> {
    let (typed_len, len) = (typed.chars().count(), word.chars().count());
    let most = slack(typed_len);
    if most == 0 || len + most < typed_len || (!last && len > typed_len + most) {
        return None;
    }
    // A missed prefix is compared with the whole index vocabulary. Before allocating, rule out
    // disjoint starts: each edit consumes at most one letter per side, except a swap, which
    // already shares letters. With k edits, the first k + 1 letters must share a character.
    let prefix = most + 1;
    if !typed.chars().take(prefix).any(|c| word.chars().take(prefix).any(|w| w == c)) {
        return None;
    }
    let (a, b): (Vec<char>, Vec<char>) = (typed.chars().collect(), word.chars().collect());
    let whole = (b.len() <= a.len() + most).then(|| edits(&a, &b));
    let start = (last && b.len() > a.len()).then(|| edits(&a, &b[..a.len()]));
    whole.into_iter().chain(start).min().filter(|&n| n <= most)
}

/// The fewest letters added, left out, changed or swapped with their neighbor that make `a` into `b`.
fn edits(a: &[char], b: &[char]) -> usize {
    #[cfg(test)]
    tests::MATRICES.with(|n| n.set(n.get() + 1));
    let width = b.len() + 1;
    let mut d = vec![0usize; (a.len() + 1) * width];
    for (j, cell) in d[..width].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        d[i * width] = i;
        for j in 1..=b.len() {
            let at = i * width + j;
            let changed = d[at - width - 1] + usize::from(a[i - 1] != b[j - 1]);
            d[at] = changed.min(d[at - 1] + 1).min(d[at - width] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[at] = d[at].min(d[at - 2 * width - 2] + 1);
            }
        }
    }
    d[(a.len() + 1) * width - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_keeps_the_words_that_tell_the_song() {
        assert_eq!(telling_words("Bohemian Rhapsody by Queen (Official Video)"), ["bohemian", "rhapsody", "queen"]);
        assert_eq!(telling_words("Phobos (Original Mix) Bodzin"), ["phobos", "bodzin"]);
        assert_eq!(telling_words("Don’t Stop"), ["dont", "stop"]);
        assert_eq!(telling_words("The The"), ["the", "the"], "nothing else");
        assert_eq!(telling_words("Białas"), ["bialas"]);
        assert_eq!(song_words("Bohemian Rhapsody - Remastered 2011"), ["bohemian", "rhapsody"]);
        assert_eq!(song_words("1999"), ["1999"]);
    }

    thread_local!(pub(super) static MATRICES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

    #[test]
    fn a_mistyped_prefix_skips_unrelated_vocabulary() {
        let terms = ["ocean", "midnight", "sunset", "blue", "winter", "echoes", "love", "rhapsody"];
        MATRICES.with(|n| n.set(0));
        let found: Vec<_> = terms.into_iter().filter_map(|word| misspelled("rahps", word, true).map(|d| (word, d))).collect();
        assert_eq!(found, [("rhapsody", 1)]);
        assert_eq!(MATRICES.with(|n| n.get()), 1);

        // Only the last letter of the checked prefix survives, or the last edit swaps two.
        assert_eq!(misspelled("東京abcdef", "大阪abcdef", false), Some(2));
        assert_eq!(misspelled("東京abcdef", "大a京bcdef", false), Some(2));
    }

    #[test]
    fn a_slip_of_the_finger_is_the_same_word() {
        assert_eq!(misspelled("rapsody", "rhapsody", false), Some(1));
        assert_eq!(misspelled("qeeun", "queen", false), None, "two slips in a short word");
        assert_eq!(misspelled("quene", "queen", false), Some(1), "two letters swapped");
        assert_eq!(misspelled("bohemain", "bohemian", false), Some(1));
        assert_eq!(misspelled("live", "love", false), Some(1));
        assert_eq!(misspelled("pan", "pen", false), None, "too short to tell");
        assert_eq!(misspelled("rapso", "rhapsody", false), None);
        assert_eq!(misspelled("rahps", "rhapsody", true), Some(1), "half typed");
    }
}
