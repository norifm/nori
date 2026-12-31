//! Download to an exclusively created track. Until the last byte is durable,
//! the first 16 bytes are a random token and the real header lives in app data.
use super::*;
use std::os::unix::fs::FileExt;

const BLOCK: usize = 1024 * 1024;
// Each slot names the exact prefix it authenticates. Alternate so a crash
// between recording the next digest and writing the block preserves the last one.
const SLOT: usize = 1 + 16 + 64 + 32;

struct Stream {
    folder: PathBuf,
    path: PathBuf,
    pending: PathBuf,
    relative: String,
    stem: String,
    journal: File,
    out: File,
    volume: u128,
    token: [u8; 16],
    header: [u8; 16],
    hash: Sha256,
    written: u64,
    slot: usize,
    total: Option<u64>,
    modified: Option<std::time::SystemTime>,
}

fn digest(hash: &Sha256) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in hash.clone().finalize() {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

impl Stream {
    fn create(folder: &Path, pending: &Path, path: PathBuf, relative: String, header: [u8; 16], total: Option<u64>, stem: &str) -> io::Result<Self> {
        let volume = ensure_card(folder, pending.parent().unwrap())?;
        let token = random()?;
        let stamp = format!("stream {} {} {volume:032x} {:032x} {:032x} {} {stem}", "-".repeat(SLOT), "-".repeat(SLOT),
            u128::from_le_bytes(token), u128::from_le_bytes(header), total.unwrap_or(0));
        stage(pending, &stamp, &relative)?;
        let journal = File::options().write(true).open(pending)?;
        let out = File::options().read(true).write(true).create_new(true).open(&path)?;
        Ok(Self {
            folder: folder.into(), path, pending: pending.into(), relative, stem: stem.into(), journal, out, volume,
            token, header, hash: Sha256::new(), written: 0, slot: 0, total, modified: None,
        })
    }

    fn checkpoint(&mut self, state: char) -> io::Result<String> {
        let hash = digest(&self.hash);
        let created = if state == '!' { birth(&self.out.metadata()?) } else { 0 };
        let entry = format!("{state}{:016x}{hash}{created:032x}", self.written);
        self.journal.write_all_at(entry.as_bytes(), (7 + self.slot * (SLOT + 1)) as u64)?;
        self.slot ^= 1;
        Ok(hash)
    }

    fn append(&mut self, block: &mut [u8]) -> io::Result<()> {
        self.unchanged()?;
        self.hash.update(&*block);
        if self.written == 0 {
            block[..16].copy_from_slice(&self.token);
        }
        let before = self.written;
        self.written += block.len() as u64;
        if let Err(e) = self.checkpoint('+') {
            if before == 0 && card(&self.folder).ok() == Some(self.volume) && same_file(&self.out, &self.path).unwrap_or(false) {
                let _ = fs::remove_file(&self.path);
            }
            return Err(e);
        }
        // Never retry a failed write from Drop. A short write has no verified
        // checkpoint and must not become a range offset.
        if let Err(e) = self.out.write_all(block) {
            if card(&self.folder).ok() == Some(self.volume) && same_file(&self.out, &self.path).unwrap_or(false) {
                if before == 0 {
                    let _ = fs::remove_file(&self.path);
                } else {
                    let _ = self.out.set_len(before);
                }
            }
            return Err(e);
        }
        self.modified = Some(self.out.metadata()?.modified()?);
        Ok(())
    }

    fn unchanged(&self) -> io::Result<()> {
        let meta = self.out.metadata()?;
        if meta.len() != self.written || self.modified.is_some_and(|time| meta.modified().ok() != Some(time)) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn check(&self) -> io::Result<()> {
        if card(&self.folder)? != self.volume || !same_file(&self.out, &self.path)? || self.out.metadata()?.len() != self.written {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn complete(mut self, recovered: bool) -> io::Result<()> {
        self.unchanged()?;
        self.check()?;
        let mut bytes = [0; 16];
        self.out.read_exact_at(&mut bytes, 0)?;
        if bytes != self.token && !(recovered && bytes == self.header) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if bytes == self.token {
            order_copy(&self.out)?;
        }
        let hash = if recovered {
            digest(&self.hash)
        } else {
            let hash = self.checkpoint('!')?;
            self.journal.sync_data()?;
            hash
        };
        if bytes == self.token {
            self.out.write_all_at(&self.header, 0)?;
        }
        self.out.sync_all()?;
        File::open(self.path.parent().unwrap())?.sync_all()?;
        let stamp = identity(self.volume, &self.out.metadata()?)?;
        self.check()?;
        stage(&self.pending, &format!("{stamp} {hash}"), &self.relative)
    }

    // Never put a real audio header on a visible partial. The private
    // intermediate name is recoverable, but invisible to normal part scans.
    fn park(mut self) -> io::Result<()> {
        let temp = self.folder.join(format!(".pause-{:032x}", u128::from_le_bytes(self.token)));
        let mut part = crate::store::Part::new(&self.folder, self.stem.clone());
        part.set_length(self.total);
        if part.path.try_exists()? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if self.path != temp {
            if temp.try_exists()? {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            self.check()?;
            fs::rename(&self.path, &temp)?;
            File::open(self.path.parent().unwrap())?.sync_all()?;
            self.path = temp;
        }
        let folder = File::open(&self.folder)?;
        folder.sync_all()?;
        self.check()?;
        self.out.write_all_at(&self.header, 0)?;
        self.out.sync_all()?;
        self.check()?;
        fs::rename(self.path, part.path)?;
        folder.sync_all()?;
        fs::remove_file(self.pending)
    }

    fn load(folder: &Path, pending: &Path, data: &str) -> io::Result<Option<(Self, bool)>> {
        let Some((stamp, relative)) = data.split_once('\n') else { return Ok(None) };
        let fields = stamp.split(' ').collect::<Vec<_>>();
        let ["stream", a, b, volume, token, header, len, stem] = fields.as_slice() else { return Ok(None) };
        let hex = |s: &str| u128::from_str_radix(s, 16);
        let (Ok(volume), Ok(token), Ok(header), Ok(len)) = (hex(volume), hex(token), hex(header), len.parse::<u64>()) else { return Ok(None) };
        if a.len() != SLOT || b.len() != SLOT || !stamp.is_ascii() || token == 0 {
            return Ok(None);
        }
        let file = pending.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix('.')).ok_or(io::ErrorKind::InvalidData)?;
        if !crate::store::part_of(file, &format!("{stem}.part")) || stem.contains(['/', '\\', ':']) || stem.len() <= file.len() {
            return Ok(None);
        }
        check_volume(folder, stamp)?;
        let temp = folder.join(format!(".pause-{token:032x}"));
        let paused = temp.try_exists()?;
        let path = if paused { temp } else { record_path(folder, data)?.0 };
        if !fs::symlink_metadata(&path)?.is_file() {
            return Ok(None);
        }
        let mut out = open(&path)?;
        let meta = out.metadata()?;
        let written = meta.len();
        if written < 16 || !same_file(&out, &path)? {
            return Ok(None);
        }
        let (token, header) = (token.to_le_bytes(), header.to_le_bytes());
        let mut bytes = [0; 16];
        out.read_exact(&mut bytes)?;
        if bytes != token && bytes != header {
            return Ok(None);
        }
        let mut hash = Sha256::new();
        hash.update(header);
        let mut block = vec![0; BLOCK];
        loop {
            let n = out.read(&mut block)?;
            if n == 0 { break }
            hash.update(&block[..n]);
        }
        let tail = format!("{written:016x}{}", digest(&hash));
        let slots = [*a, *b];
        let finished = format!("!{tail}{:032x}", birth(&meta));
        let done = slots.contains(&finished.as_str());
        let matched = if done { finished } else { format!("+{tail}{:032x}", 0) };
        let Some(slot) = slots.iter().position(|s| *s == matched) else { return Ok(None) };
        if (!paused && !done && bytes != token) || identity(volume, &out.metadata()?)? != identity(volume, &meta)? {
            return Ok(None);
        }
        let mut writer = File::options().read(true).write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&path)?;
        if !same_file(&out, &path)? || !same_file(&writer, &path)? {
            return Ok(None);
        }
        writer.seek(SeekFrom::Start(written))?;
        let journal = File::options().write(true).open(pending)?;
        let stream = Self {
            folder: folder.into(), path, pending: pending.into(), relative: relative.into(), stem: (*stem).into(), journal, out: writer,
            volume, token, header, hash, written, slot: slot ^ 1, total: (len != 0).then_some(len), modified: Some(meta.modified()?),
        };
        stream.check()?;
        Ok(Some((stream, done)))
    }
}

fn restore(folder: &Path, pending: &Path, data: &str) -> io::Result<Option<(Stream, bool)>> {
    match Stream::load(folder, pending, data) {
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) && folder.is_dir() => Ok(None),
        result => result,
    }
}

// Complete a confirmed EOF even when the network is gone. A partial can
// only be resumed by its original queue entry and encoding.
pub(in crate::store) fn recover(folder: &Path, pending: &Path, request: Option<&str>) -> io::Result<()> {
    let data = match read_record(pending) {
        Ok(data) if data.starts_with("stream ") => data,
        Err(e) if !matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidData) => return Err(e),
        _ => return Ok(()),
    };
    let same = request.is_some_and(|key| data.lines().nth(4) == Some(&crate::store::file_name(key)));
    check_volume(folder, data.lines().next().unwrap())?;
    if same && !data.lines().next().unwrap().contains('!') {
        let token = data.split(' ').nth(4).and_then(|s| u128::from_str_radix(s, 16).ok());
        let Some(token) = token else { return Ok(()) };
        if !folder.join(format!(".pause-{token:032x}")).try_exists()? {
            return Ok(());
        }
    }
    if let Some((stream, done)) = restore(folder, pending, &data)? {
        if stream.path.parent() == Some(folder) && request.is_some() {
            stream.park()?;
        } else if same && done {
            stream.complete(true)?;
        } else if !same {
            fs::remove_file(stream.path)?;
            fs::remove_file(pending)?;
        }
    }
    Ok(())
}

// A failed worker or an earlier process may have left a visible partial
// before Stop removed its queue row. Keep its verified bytes for a retry.
pub(in crate::store) fn pause_pending(folder: &Path, pending: &Path) -> io::Result<()> {
    let data = match read_record(pending) {
        Ok(data) if data.starts_with("stream ") => data,
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => return Ok(()),
    };
    if let Some((stream, false)) = restore(folder, pending, &data)? {
        stream.park()?;
    }
    Ok(())
}

// Only an opted-in exFAT writer allocates the block buffer. Delay naming
// until we have the same 4096 bytes as the staged format detector.
pub(in crate::store) struct Card {
    folder: PathBuf,
    record: PathBuf,
    pending: PathBuf,
    request: String,
    stem: String,
    stream: Option<Stream>,
    layout: Option<(Vec<String>, Option<u64>)>,
    block: Vec<u8>,
}

impl Card {
    pub(in crate::store) fn open(dir: &Path, part: &mut crate::store::Part, name: &str, request: &str) -> io::Result<Option<Box<Self>>> {
        let folder = part.path.parent().unwrap();
        if folder.parent() == Some(dir) || !matches!(publication(&File::open(folder)?), Publication::Exfat) {
            return Ok(None);
        }
        let records = index(dir, folder);
        let file = crate::store::file_name(name);
        let record = records.join(&file);
        if !records.try_exists()? || record.try_exists()? || part.path.try_exists()? {
            return Ok(None);
        }
        let pending = records.join(format!(".{file}"));
        let stream = match read_record(&pending) {
            Ok(data) if data.starts_with("stream ") && data.lines().nth(4) == Some(&crate::store::file_name(request)) => {
                restore(folder, &pending, &data)?.filter(|(_, done)| !done).map(|(stream, _)| stream)
            }
            Err(e) if !matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidData) => return Err(e),
            _ => None,
        };
        if let Some(stream) = &stream {
            part.len = stream.total;
        }
        Ok(Some(Box::new(Self {
            folder: folder.into(), record, pending, request: request.into(), stem: part.stem.clone(), stream, layout: None, block: Vec::with_capacity(BLOCK),
        })))
    }

    pub(in crate::store) fn size(&self) -> u64 {
        self.stream.as_ref().map_or(0, |s| s.written) + self.block.len() as u64
    }

    pub(in crate::store) fn restart(&mut self) -> io::Result<()> {
        self.block.clear();
        self.layout = None;
        if self.stream.take().is_some() {
            recover(&self.folder, &self.pending, None)?;
        }
        Ok(())
    }

    pub(in crate::store) fn write(&mut self, mut bytes: &[u8], total: Option<u64>, layout: impl FnOnce(Vec<u8>) -> Option<Vec<String>>) -> io::Result<Option<Vec<u8>>> {
        let mut layout = Some(layout);
        while !bytes.is_empty() {
            let n = bytes.len().min(BLOCK - self.block.len());
            self.block.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            if self.stream.is_none() && self.layout.is_none() && self.block.len() >= 4096 {
                let Some(parts) = layout.take().unwrap()(self.block[..4096].to_vec()) else {
                    self.block.extend_from_slice(bytes);
                    return Ok(Some(std::mem::take(&mut self.block)));
                };
                self.layout = Some((parts, total));
            }
            if self.block.len() == BLOCK {
                self.flush()?;
            }
        }
        Ok(None)
    }

    pub(in crate::store) fn flush(&mut self) -> io::Result<Option<Vec<u8>>> {
        if self.block.is_empty() {
            return Ok(None);
        }
        // Do not reserve an empty visible filename while waiting for the network.
        if self.stream.is_none() {
            let Some((parts, total)) = self.layout.take() else {
                return Ok(Some(std::mem::take(&mut self.block)));
            };
            let header = self.block[..16].try_into().unwrap();
            for (path, relative) in candidates(&self.folder, &parts, Some(&self.request), File::sync_all)? {
                if path.try_exists()? { continue }
                match Stream::create(&self.folder, &self.pending, path, relative, header, total, &self.stem) {
                    Ok(stream) => {
                        self.stream = Some(stream);
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        let stream = self.stream.as_mut().ok_or(io::ErrorKind::AlreadyExists)?;
        let result = stream.append(&mut self.block);
        self.block.clear();
        result?;
        Ok(None)
    }

    pub(in crate::store) fn pause(mut self, part: &Path) -> io::Result<()> {
        if self.stream.is_none() {
            if !self.block.is_empty() {
                File::create_new(part)?.write_all(&self.block)?;
            }
            return Ok(());
        }
        self.flush()?;
        pause_pending(&self.folder, &self.pending)
    }

    pub(in crate::store) fn finish(self) -> io::Result<()> {
        self.stream.ok_or(io::ErrorKind::InvalidData)?.complete(false)?;
        fs::rename(&self.pending, &self.record)?;
        File::open(self.record.parent().unwrap())?.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::prepare_download_folder;

    fn start(root: &Path) -> Card {
        let dir = root.join("music");
        let folder = prepare_download_folder(&dir, root).unwrap();
        let records = index(&dir, &folder);
        let mut card = Card {
            folder, record: records.join("song"), pending: records.join(".song"),
            request: "1 opus".into(), stem: "song.opus".into(), stream: None, layout: None, block: Vec::new(),
        };
        let mut bytes = vec![37; 65539];
        bytes[..4].copy_from_slice(b"OggS");
        bytes[3056..3064].copy_from_slice(b"OpusHead");
        for chunk in bytes.chunks(83) {
            assert!(card.write(chunk, None, |head| {
                assert_eq!(head, &bytes[..4096]);
                Some(vec!["Band".into(), "Album".into(), "Track.opus".into()])
            }).unwrap().is_none());
        }
        assert!(!card.pending.exists());
        card.flush().unwrap();
        assert_eq!(card.size(), bytes.len() as u64);
        card
    }

    #[test]
    fn offline_recovery_uses_the_directory_reserved_after_a_collision() {
        let dir = nori_testdir::TempDir::new("card-directory-collision");
        fs::write(dir.join("Band"), b"mine").unwrap();
        let mut card = start(&dir);
        let mut stream = card.stream.take().unwrap();
        stream.checkpoint('!').unwrap();
        drop(stream);
        let music = dir.join("music");
        assert!(recover_download(&music, &card.folder, "song", "1 opus").unwrap());
        let path = dir.join("Band (2)/Album/Track.opus");
        assert_eq!(resolve(&card.folder, &card.record).unwrap().0, path);
        assert_eq!(&fs::read(&path).unwrap()[..4], b"OggS");
        remove(&music, &card.folder, "song").unwrap();
        assert!(!path.exists());
        assert_eq!(fs::read(dir.join("Band")).unwrap(), b"mine");
    }

    #[test]
    fn interrupted_stream_resumes_only_a_verified_checkpoint_and_keeps_the_real_header() {
        let dir = nori_testdir::TempDir::new("card-resume");
        let mut card = start(&dir);
        let mut stream = card.stream.take().unwrap();
        let path = stream.path.clone();
        let header = stream.header;
        let mut expected = fs::read(&path).unwrap();
        assert_eq!(&expected[..16], &stream.token);
        expected[..16].copy_from_slice(&header);
        // Power cut after recording the next block, before it reached the card.
        stream.written += 4096;
        stream.checkpoint('+').unwrap();
        drop(stream);
        let data = read_record(&card.pending).unwrap();
        let (stream, done) = restore(&card.folder, &card.pending, &data).unwrap().unwrap();
        assert!(!done);
        assert!(stream.total.is_none());
        assert_eq!(stream.written, expected.len() as u64);
        card.stream = Some(stream);
        let rest = vec![81; BLOCK + 17];
        card.write(&rest, None, |_| panic!()).unwrap();
        expected.extend_from_slice(&rest);
        card.flush().unwrap();
        let saved = card.record.clone();
        let folder = card.folder.clone();
        card.finish().unwrap();
        assert_eq!(resolve(&folder, &saved).unwrap().0, path);
        assert_eq!(fs::read(path).unwrap(), expected);
    }

    #[test]
    fn confirmed_eof_recovers_offline_on_either_side_of_header_replacement() {
        for replaced in [false, true] {
            let dir = nori_testdir::TempDir::new("card-final");
            let mut card = start(&dir);
            let mut stream = card.stream.take().unwrap();
            let path = stream.path.clone();
            stream.checkpoint('!').unwrap();
            if replaced {
                stream.out.write_all_at(&stream.header, 0).unwrap();
            }
            drop(stream);
            assert!(recover_download(&dir.join("music"), &card.folder, "song", "1 opus").unwrap());
            assert_eq!(fs::read(&path).unwrap()[..4], *b"OggS");
            assert!(card.record.is_file());
            assert!(!card.pending.exists());
            let marker = card.folder.join(".volume");
            let original = fs::read(&marker).unwrap();
            fs::write(&marker, [1; 16]).unwrap();
            assert!(remove(&dir.join("music"), &card.folder, "song").is_err());
            assert!(card.record.exists() && path.exists());
            fs::write(marker, original).unwrap();
            remove(&dir.join("music"), &card.folder, "song").unwrap();
            assert!(!path.exists());
        }
    }

    #[test]
    fn cancellation_and_encoding_changes_preserve_foreign_or_modified_partials() {
        for changed in [false, true] {
            let dir = nori_testdir::TempDir::new("card-partial");
            let mut card = start(&dir);
            let stream = card.stream.take().unwrap();
            let path = stream.path.clone();
            drop(stream);
            let marker = card.folder.join(".volume");
            let original = fs::read(&marker).unwrap();
            fs::write(&marker, [1; 16]).unwrap();
            assert!(remove(&dir.join("music"), &card.folder, "song").is_err());
            assert!(card.pending.exists() && path.exists());
            fs::write(marker, original).unwrap();
            if changed {
                let edit = File::options().write(true).open(&path).unwrap();
                edit.write_all_at(b"mine", 4000).unwrap();
            }
            assert!(!recover_download(&dir.join("music"), &card.folder, "song", "1 flac").unwrap());
            remove(&dir.join("music"), &card.folder, "song").unwrap();
            assert_eq!(path.exists(), changed);
        }
    }

    #[test]
    fn stop_preserves_bytes_in_private_staging_and_an_edit_prevents_append() {
        let dir = nori_testdir::TempDir::new("card-stop");
        let mut card = start(&dir);
        let path = card.stream.as_ref().unwrap().path.clone();
        let pending = card.pending.clone();
        let part = card.folder.join("song.opus.part");
        let mut bytes = fs::read(&path).unwrap();
        bytes[..16].copy_from_slice(&card.stream.as_ref().unwrap().header);
        bytes.extend_from_slice(b"tail");
        card.write(b"tail", None, |_| panic!()).unwrap();
        card.pause(&part).unwrap();
        assert_eq!(fs::read(part).unwrap(), bytes);
        assert!(!pending.exists() && !path.exists());

        let mut card = start(&dir);
        fs::write(&path, b"my file").unwrap();
        card.write(b"tail", None, |_| panic!()).unwrap();
        assert!(card.flush().is_err());
        assert_eq!(fs::read(path).unwrap(), b"my file");
    }

    #[test]
    fn interrupted_stop_can_finish_after_the_private_rename_or_header_write() {
        for header_restored in [false, true] {
            let dir = nori_testdir::TempDir::new("card-park");
            let mut card = start(&dir);
            let stream = card.stream.take().unwrap();
            let temp = card.folder.join(format!(".pause-{:032x}", u128::from_le_bytes(stream.token)));
            fs::rename(&stream.path, &temp).unwrap();
            if header_restored {
                stream.out.write_all_at(&stream.header, 0).unwrap();
            }
            drop(stream);
            assert!(!recover_download(&dir.join("music"), &card.folder, "song", "1 opus").unwrap());
            assert!(!temp.exists() && !card.pending.exists());
            let bytes = fs::read(card.folder.join("song.opus.part")).unwrap();
            assert_eq!(bytes.len(), 65539);
            assert_eq!(&bytes[..4], b"OggS");
        }
    }

    #[test]
    fn another_card_does_not_block_or_repeat_deferred_removals() {
        use crate::store::{Settings, Store};
        let dir = nori_testdir::TempDir::new("card-swapped");
        let settings = Settings::new();
        settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
        let store = Store::open_for(dir.join("music"), settings.clone()).unwrap();
        settings.edit_by_name("downloadFolder", &dir.to_string_lossy()).unwrap();
        let card = start(&dir);
        let folder = card.folder.clone();
        let marker = folder.join(".volume");
        let original = fs::read(&marker).unwrap();
        card.finish().unwrap();
        fs::write(&marker, [1; 16]).unwrap();
        for name in ["before", "z-after"] {
            fs::write(folder.join(name), b"delete").unwrap();
        }
        let key = folder.to_string_lossy();
        settings.defer_download_removals(&key, vec!["before".into(), "song".into(), "z-after".into()]).unwrap();
        drop(store.download_writing("new").unwrap());
        assert_eq!(settings.pending_download_removals(&key).unwrap(), ["song"]);
        for name in ["before", "z-after"] {
            assert!(!folder.join(name).exists());
        }
        fs::write(folder.join("before"), b"new").unwrap();
        fs::write(&marker, original).unwrap();
        drop(store.download_writing("new").unwrap());
        assert!(settings.pending_download_removals(&key).unwrap().is_empty());
        assert_eq!(fs::read(folder.join("before")).unwrap(), b"new");
        assert!(!dir.join("Band/Album/Track.opus").exists());
    }
}
