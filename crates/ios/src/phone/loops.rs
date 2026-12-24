//! A plugin's looping sleeve, brought to one file the player loops without asking the network again: a loop
//! is the same few seconds over and over.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// All loops kept take no more than this.
const KEPT: u64 = 64 << 20;
/// The still cover is about as many pixels a side; a video larger is only more bytes and more decoding.
const MAX_SIDE: u32 = 1080;
pub(super) const TIMEOUT_MS: u32 = 30_000;

#[derive(Debug, PartialEq)]
pub(super) enum Loop {
    /// Kept whole in this file.
    File(PathBuf),
    /// One that can't be put together to a file: played from its address.
    Stream(String),
}

/// Why a loop didn't come: the status its address answered, or None without an answer.
pub(super) type Missed = Option<u16>;

/// Reads an address whole.
type Get<'a> = &'a dyn Fn(&str) -> Result<Vec<u8>, Missed>;

/// The loop at `url`, from `dir` or brought there by `get`.
pub(super) fn bring(dir: &Path, get: Get, url: &str) -> Result<Loop, Missed> {
    let file = dir.join(named(url));
    if let Ok(kept) = std::fs::File::options().append(true).open(&file) {
        // The one shown longest ago goes first.
        let _ = kept.set_modified(SystemTime::now());
        return Ok(Loop::File(file));
    }
    let bytes = if is_playlist(url) {
        let master = text(get, url)?;
        let media = match rendition(url, &master) {
            Some(media) => media,
            None if master.contains("#EXT-X-STREAM-INF") => return Ok(Loop::Stream(url.into())),
            None => url.into(),
        };
        let playlist = if media == url { master } else { text(get, &media)? };
        let Some(parts) = parts(&media, &playlist) else { return Ok(Loop::Stream(url.into())) };
        let mut whole = Vec::new();
        for part in parts {
            whole.extend(get(&part)?);
        }
        whole
    } else {
        get(url)?
    };
    let made = std::fs::create_dir_all(dir).and_then(|()| {
        let partial = file.with_extension("part");
        std::fs::write(&partial, bytes)?;
        std::fs::rename(partial, &file)
    });
    if let Err(e) = made {
        nori_core::alog::info(&format!("a loop could not be kept: {e}"));
        return Ok(Loop::Stream(url.into()));
    }
    trim(dir, KEPT, &file);
    Ok(Loop::File(file))
}

fn named(url: &str) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    format!("{:016x}.mp4", h.finish())
}

fn is_playlist(url: &str) -> bool {
    url.split(['?', '#']).next().is_some_and(|path| path.ends_with(".m3u8"))
}

fn text(get: Get, url: &str) -> Result<String, Missed> {
    get(url).map(|body| String::from_utf8_lossy(&body).into_owned())
}

/// The variant of `master` to show: the most bits a second within [`MAX_SIDE`]; None in a playlist of segments.
fn rendition(base: &str, master: &str) -> Option<String> {
    let lines: Vec<&str> = master.lines().map(str::trim).collect();
    let one = |i: usize| {
        let tag = lines[i].strip_prefix("#EXT-X-STREAM-INF:")?;
        let side = attribute(tag, "RESOLUTION").and_then(|r| r.split('x').filter_map(|n| n.parse::<u32>().ok()).max()).unwrap_or(0);
        let bits: u64 = attribute(tag, "BANDWIDTH")?.parse().ok()?;
        let at = lines[i + 1..].iter().find(|l| !l.is_empty() && !l.starts_with('#'))?;
        (side <= MAX_SIDE).then(|| (bits, resolve(base, at)))
    };
    (0..lines.len()).filter_map(one).max_by_key(|(bits, _)| *bits).map(|(_, url)| url)
}

/// Attribute `name` of a tag's list, without its quotes.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some((key, after)) = rest.split_once('=') {
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"')?,
            None => after.split_once(',').map_or((after, ""), |(v, n)| (v, n)),
        };
        if key.trim_start_matches(',').trim() == name {
            return Some(value);
        }
        rest = next;
    }
    None
}

/// The addresses that make `playlist` one fragmented MP4 end to end: its header, then its segments, or the one
/// file they are all ranges of. None for anything else (encrypted, MPEG-TS, open-ended).
fn parts(base: &str, playlist: &str) -> Option<Vec<String>> {
    if !playlist.contains("#EXT-X-ENDLIST") || playlist.contains("#EXT-X-KEY") {
        return None;
    }
    let maps: Vec<&str> = playlist.lines().filter_map(|l| l.trim().strip_prefix("#EXT-X-MAP:")).collect();
    let [map] = maps[..] else { return None };
    let mut all = vec![resolve(base, attribute(map, "URI")?)];
    all.extend(playlist.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| resolve(base, l)));
    if playlist.contains("BYTERANGE") {
        all.dedup();
        return (all.len() == 1).then_some(all);
    }
    (all.len() > 1).then_some(all)
}

fn resolve(base: &str, to: &str) -> String {
    if to.contains("://") {
        return to.into();
    }
    let origin = base.find("://").and_then(|i| base[i + 3..].find('/').map(|j| i + 3 + j)).unwrap_or(base.len());
    let path = base.split(['?', '#']).next().unwrap_or(base);
    if to.starts_with('/') { format!("{}{to}", &base[..origin]) } else { format!("{}/{to}", path[..path.rfind('/').filter(|i| *i >= origin).unwrap_or(origin)].trim_end_matches('/')) }
}

/// Lets go of the loops shown longest ago until they take no more than `most` bytes; never of `shown`.
fn trim(dir: &Path, most: u64, shown: &Path) {
    let mut all: Vec<(SystemTime, u64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok().and_then(|m| Some((m.modified().ok()?, m.len(), e.path()))))
        .collect();
    all.sort();
    let mut sum: u64 = all.iter().map(|(_, len, _)| len).sum();
    for (_, len, path) in all {
        if sum <= most {
            break;
        }
        if path != shown && std::fs::remove_file(&path).is_ok() {
            sum -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "#EXTM3U\n#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=9,BANDWIDTH=300,CODECS=\"hvc1.2,x\",RESOLUTION=2160x2160\nbig.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=200,RESOLUTION=1080x1080\nmid.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=480x480\nlow.m3u8\n";

    #[test]
    fn a_loop_comes_as_one_file_and_is_kept() {
        let dir = nori_testdir::TempDir::new("ios-loops");
        let served = [
            ("https://a.example/v/loop.m3u8?x=1", MASTER),
            ("https://a.example/v/mid.m3u8", "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2,\n1.m4s\n#EXTINF:2,\n/w/2.m4s\n#EXT-X-ENDLIST\n"),
            ("https://a.example/v/init.mp4", "head "),
            ("https://a.example/v/1.m4s", "one "),
            ("https://a.example/w/2.m4s", "two"),
        ];
        let asked = std::cell::Cell::new(0);
        let get = |url: &str| {
            asked.set(asked.get() + 1);
            served.iter().find(|(u, _)| *u == url).map(|(_, b)| b.as_bytes().to_vec()).ok_or(Some(403))
        };
        let url = "https://a.example/v/loop.m3u8?x=1";
        let Ok(Loop::File(file)) = bring(dir.path(), &get, url) else { panic!("a file") };
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "head one two", "the largest that fits, end to end");
        let before = asked.get();
        assert_eq!(bring(dir.path(), &get, url), Ok(Loop::File(file.clone())));
        assert_eq!(asked.get(), before, "shown again without the network");
        assert_eq!(bring(dir.path(), &get, "https://a.example/gone.mp4"), Err(Some(403)), "its status, for the plugin");
        trim(dir.path(), 0, Path::new(""));
        assert!(!file.exists());
    }

    #[test]
    fn ranges_of_one_file_are_that_file_and_the_rest_is_streamed() {
        let of = |list: &str| parts("https://a.example/v/m.m3u8", list);
        assert_eq!(of("#EXT-X-MAP:URI=\"all.mp4\",BYTERANGE=\"800@0\"\n#EXT-X-BYTERANGE:900@800\nall.mp4\n#EXT-X-BYTERANGE:900\nall.mp4\n#EXT-X-ENDLIST"), Some(vec!["https://a.example/v/all.mp4".into()]));
        assert_eq!(of("#EXTINF:2,\n1.ts\n#EXT-X-ENDLIST"), None, "a transport stream has no header to join to");
        assert_eq!(of("#EXT-X-KEY:METHOD=AES-128\n#EXT-X-MAP:URI=\"i.mp4\"\n1.m4s\n#EXT-X-ENDLIST"), None);
        assert_eq!(of("#EXT-X-MAP:URI=\"i.mp4\"\n1.m4s\n"), None, "one that goes on");
        assert_eq!(rendition("https://a.example/v/m.m3u8", "#EXTINF:2,\n1.m4s"), None);
    }
}
