//! `.m3u` playlists beside the music: each line a song's path, absolute or from the playlist's folder.

use std::path::{Component, Path, PathBuf};

/// A playlist file read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3u {
    /// Its `#PLAYLIST:` name, else its file's.
    pub name: String,
    /// The paths it lists, in order, as absolute paths; web addresses are left out.
    pub paths: Vec<String>,
}

/// The id of the playlist in the file at `path`.
pub fn id(path: &str) -> String {
    format!("local-pl-{:016x}", crate::Fnv::of(path))
}

/// The playlist at `path` holding `text`.
pub fn parse(path: &str, text: &str) -> M3u {
    let dir = Path::new(path).parent().unwrap_or(Path::new("/"));
    let mut name = Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut paths = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(n) = line.strip_prefix("#PLAYLIST:") {
            name = n.trim().to_string();
        } else if is_file_uri(line) {
            paths.extend(file_uri_path(line));
        } else if !line.starts_with('#') && !line.contains("://") {
            paths.push(song_path(dir, line));
        }
    }
    M3u { name, paths }
}

fn is_file_uri(line: &str) -> bool {
    line.get(.."file:/".len()).is_some_and(|s| s.eq_ignore_ascii_case("file:/"))
}

/// A local file URI's absolute path. Only URI entries use percent escapes. A plain path
/// from an exported playlist can contain a literal `%20`.
pub fn file_uri_path(line: &str) -> Option<String> {
    if !is_file_uri(line) {
        return None;
    }
    let mut path = line["file:".len()..].split(['?', '#']).next()?;
    if let Some(rest) = path.strip_prefix("//") {
        let (host, tail) = rest.split_at(rest.find('/')?);
        if (!host.is_empty() && !host.eq_ignore_ascii_case("localhost")) || tail.starts_with("//") {
            return None;
        }
        path = tail;
    }
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            let byte = (high * 16 + low) as u8;
            if byte == 0 || std::path::is_separator(char::from(byte)) {
                return None;
            }
            decoded.push(byte);
        } else {
            decoded.push(b);
        }
    }
    let path = std::str::from_utf8(&decoded).ok()?;
    #[cfg(windows)]
    let path = windows_drive_path(path)?;
    let path = Path::new(path);
    path.is_absolute().then(|| normal(path))
}

/// Windows also considers UNC and device paths absolute. A local file URI must name a drive.
#[cfg(any(windows, test))]
fn windows_drive_path(path: &str) -> Option<&str> {
    let path = path.strip_prefix('/')?;
    match path.as_bytes() {
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => Some(path),
        _ => None,
    }
}

/// A song's path from the playlist's folder, resolved without opening the song.
pub fn song_path(dir: &Path, line: &str) -> String {
    normal(&dir.join(line.replace('\\', "/")))
}

fn normal(path: &Path) -> String {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_playlist_lists_its_songs_paths() {
        let text = "\u{feff}#EXTM3U\n#PLAYLIST:Road trip\n#EXTINF:123,Ann - One\nFirst/01.flac\n\n../Other/02.mp3\nsub\\03.mp3\n/abs/04.ogg\nhttps://radio.example/live\n";
        let m = parse("/m/lists/trip.m3u8", text);
        assert_eq!(m.name, "Road trip");
        assert_eq!(m.paths, ["/m/lists/First/01.flac", "/m/Other/02.mp3", "/m/lists/sub/03.mp3", "/abs/04.ogg"]);
        assert_eq!(parse("/m/Chill.m3u", "a.mp3").name, "Chill");
    }

    #[test]
    fn windows_file_uris_require_a_local_drive() {
        assert_eq!(windows_drive_path("/C:/Music/song.flac"), Some("C:/Music/song.flac"));
        assert_eq!(windows_drive_path(r"/c:\Music\song.flac"), Some(r"c:\Music\song.flac"));
        for path in [r"/\\nas\music\song.flac", r"/\/nas/music/song.flac", r"/\\.\C:\song.flac", "/C:song.flac", "/music/song.flac"] {
            assert_eq!(windows_drive_path(path), None, "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_playlist_keeps_only_drive_uris() {
        let text = "file:///C:/Music/one.flac\nfile://localhost/D%3A/two.flac\nfile:///\\\\nas\\music\\three.flac\nfile:/\\/nas/music/four.flac\n";
        assert_eq!(parse("C:/mix.m3u", text).paths, [r"C:\Music\one.flac", r"D:\two.flac"]);
    }

    #[cfg(unix)]
    #[test]
    fn only_local_file_uris_name_songs() {
        let text = "FILE://localhost/m/J%C3%B3ga%20%2520.flac\nfile:/m/sub/../%23one+two.mp3#t=5\n\
                    file://nas/m/a.mp3\nfile:////nas/m/b.mp3\nfile:///m/%ff.mp3\nfile:/m/%zz.mp3\nfile:///m%2Fa.mp3\n";
        assert_eq!(parse("/m/list.m3u8", text).paths, ["/m/Jóga %20.flac", "/m/#one+two.mp3"]);
    }
}
