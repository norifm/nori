//! Whether a song's or an album's name says it is a live recording, for music whose release types
//! don't. "Live" is also a verb ("Live and Let Die", "The Way We Live"), so it counts only where names
//! put a version (in brackets, after a dash) and beside words a version has.

/// Words that may stand before "live" in a version: "Recorded Live", "Acoustic Live", "2009 Live".
const BEFORE: [&str; 9] = ["recorded", "acoustic", "remaster", "remastered", "version", "bonus", "track", "edit", "mix"];
/// Words that may follow it.
const AFTER: [&str; 21] = [
    "at", "from", "in", "on", "version", "versions", "session", "sessions", "recording", "recordings", "performance", "take", "acoustic", "bonus", "track", "edit", "mix", "remaster",
    "remastered", "album", "video",
];
/// Words after "live" that make it a recording whatever stands before: "BBC Radio, Live at Maida Vale".
const SURE: [&str; 7] = ["at", "from", "version", "session", "sessions", "recording", "performance"];
/// A version that is live, in one word.
const WORDS: [&str; 6] = ["unplugged", "live版", "现场版", "現場版", "现场", "ライブ"];
/// The same in two words, in the languages music is often tagged in.
const PAIRS: [[&str; 2]; 8] = [["in", "concert"], ["en", "vivo"], ["ao", "vivo"], ["dal", "vivo"], ["en", "directo"], ["en", "concierto"], ["en", "concert"], ["na", "żywo"]];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

fn number(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_digit())
}

/// Whether version `text` ("Live at Leeds", "2009 Remaster") is a live one.
fn version_is_live(text: &str) -> bool {
    let words = words(text);
    let one = |w: &String| WORDS.contains(&w.as_str());
    let two = |w: &[String]| PAIRS.iter().any(|p| w[0] == p[0] && w[1] == p[1]);
    let live = |(i, w): (usize, &String)| {
        let after = words.get(i + 1).map(String::as_str);
        let before = i.checked_sub(1).map(|b| words[b].as_str());
        w == "live"
            && after.is_none_or(|a| AFTER.contains(&a) || number(a))
            && (before.is_none_or(|b| BEFORE.contains(&b) || number(b)) || after.is_some_and(|a| SURE.contains(&a)))
    };
    words.iter().any(one) || words.windows(2).any(two) || words.iter().enumerate().any(live)
}

/// The versions `name` gives: what its brackets hold, and what follows each spaced dash.
fn versions(name: &str) -> impl Iterator<Item = &str> {
    let bracketed = name.split(['(', '[', '（', '【']).skip(1).map(|s| s.split([')', ']', '）', '】']).next().unwrap_or(s));
    let dashed = [" - ", " – ", " — "].into_iter().flat_map(|dash| name.split(dash).skip(1));
    bracketed.chain(dashed.map(|s| s.split(['(', '[', '（', '【']).next().unwrap_or(s)))
}

/// Whether song title `title` says the recording is live: "Dogs (Live)", "Dogs - Live at Wembley".
pub fn title_is_live(title: &str) -> bool {
    versions(title).any(version_is_live)
}

/// Whether album name `name` says it is live, which it may do outright: "Live at Leeds", "Live",
/// "MTV Unplugged in New York".
pub fn album_is_live(name: &str) -> bool {
    if title_is_live(name) {
        return true;
    }
    let words = words(name);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let outright = match words.as_slice() {
        ["live"] => true,
        // "Live in Japan", "Live on KEXP"; not "Live On" or "Live in the Moment".
        ["live", "in" | "on", next, ..] => *next != "the",
        ["live", next, ..] => number(next),
        _ => false,
    };
    outright || words.contains(&"unplugged") || words.windows(2).any(|w| matches!(w, ["live", "at" | "from"] | ["recorded", "live"] | ["in", "concert"] | ["en" | "ao" | "dal", "vivo"]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_say_live_only_as_a_version() {
        for live in [
            "Dogs (Live)",
            "Dogs [live]",
            "Dogs - Live",
            "Dogs - Live at Wembley",
            "Dogs (Live in Paris, 1994)",
            "Dogs - Live / 2009 Remaster",
            "Dogs - 2009 Remaster (Live)",
            "Dogs (2004 Live Version)",
            "Dogs (feat. Someone) [Recorded Live]",
            "Dogs (Acoustic Live)",
            "Dogs (BBC Session, Live at Maida Vale)",
            "Dogs (MTV Unplugged)",
            "Dogs (In Concert)",
            "Perros (En Vivo)",
            "Cães - Ao Vivo",
            "Psy (Na żywo)",
            "狗 (Live版)",
            "狗（现场版）",
        ] {
            assert!(title_is_live(live), "{live}");
        }
        for not in [
            "Live and Let Die",
            "Live Forever",
            "Live in the Moment",
            "Live",
            "Alive (Remastered)",
            "Stayin' Alive - 2007 Remaster",
            "Where Do You Go (The Way We Live)",
            "Glory (Long Live the King)",
            "Song (I Live for You)",
            "Song (Live and Let Die)",
            "Song - Live Forever",
            "Song (Olive)",
            "Dogs (Remastered)",
            "",
            "(",
            " - ",
        ] {
            assert!(!title_is_live(not), "{not}");
        }
    }

    #[test]
    fn albums_say_live_outright_too() {
        for live in ["Live", "Live at Leeds", "Live in Japan", "Live 1975-85", "Live on KEXP", "MTV Unplugged in New York", "Pulse (Live)", "Roseland NYC - Live", "Pearl Jam Live at the Garden", "Acústico En Vivo"] {
            assert!(album_is_live(live), "{live}");
        }
        for not in ["Live in the Moment", "Live On", "Live Through This", "Live and Let Die", "Alive", "The Way We Live", "Animals", ""] {
            assert!(!album_is_live(not), "{not}");
        }
    }
}
