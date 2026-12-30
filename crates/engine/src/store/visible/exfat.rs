//! exFAT inode numbers need not survive a remount. Bind records to the
//! selected card, and check the complete contents before destructive use.
pub(in crate::store) mod stream;
use super::*;
use sha2::{Digest, Sha256};
use std::io::{Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

fn random() -> io::Result<[u8; 16]> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn open(path: &Path) -> io::Result<File> {
    File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)
}

fn card(folder: &Path) -> io::Result<u128> {
    let mut file = open(&folder.join(".volume"))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != 16 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = [0; 16];
    file.read_exact(&mut bytes)?;
    Ok(u128::from_le_bytes(bytes))
}

// Song locks are independent. Serialize the first marker write in app data,
// where locking works even if the removable filesystem lacks advisory locks.
fn ensure_card(folder: &Path, records: &Path) -> io::Result<u128> {
    // A fully written marker is immutable. Only initialization needs the lock.
    if let Ok(volume) = card(folder) {
        return Ok(volume);
    }
    let lock = File::options().write(true).create(true).truncate(false)
        .custom_flags(libc::O_NOFOLLOW).open(records.join("..volume.lock"))?;
    lock.lock()?;
    let path = folder.join(".volume");
    match fs::symlink_metadata(&path) {
        Ok(meta) if !meta.is_file() || meta.len() >= 16 => return card(folder),
        Ok(_) => fs::remove_file(&path)?, // Interrupted initialization.
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let bytes = random()?;
    let mut file = File::create_new(&path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    File::open(folder)?.sync_all()?;
    Ok(u128::from_le_bytes(bytes))
}

fn birth(meta: &fs::Metadata) -> u128 {
    meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |t| t.as_nanos())
}

fn identity(volume: u128, meta: &fs::Metadata) -> io::Result<String> {
    let modified = meta.modified()?.duration_since(std::time::UNIX_EPOCH).map_err(io::Error::other)?;
    let birth = birth(meta);
    Ok(format!("exfat {volume:032x} {} {} {birth}", meta.len(), modified.as_nanos()))
}

fn fingerprint(mut source: impl Read, mut destination: impl Write, prefix: &[u8]) -> io::Result<String> {
    let mut hash = Sha256::new();
    hash.update(prefix);
    let mut buffer = vec![0; 1024 * 1024];
    // The random token already occupies the first bytes of a copy.
    let mut offset = prefix.len();
    loop {
        let n = source.read(&mut buffer[offset..])?;
        if n == 0 {
            return Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect());
        }
        let bytes = &buffer[offset..offset + n];
        destination.write_all(bytes)?;
        hash.update(bytes);
        offset = 0;
    }
}

fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    let open = file.metadata()?;
    let current = fs::symlink_metadata(path)?;
    Ok(current.is_file() && open.dev() == current.dev() && open.ino() == current.ino())
}

// A mount path can be reused by another initialized card. A missing file
// there is not evidence that the owner's copy was deleted.
pub(super) fn check_volume(folder: &Path, stamp: &str) -> io::Result<()> {
    let mut fields = stamp.split(' ');
    let volume = match fields.next() {
        Some("exfat") => fields.next(),
        Some("copy" | "stream") => fields.nth(2),
        _ => return Ok(()),
    };
    if let Some(id) = volume.and_then(|id| u128::from_str_radix(id, 16).ok()) {
        if card(folder).ok() != Some(id) {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "download volume unavailable"));
        }
    }
    Ok(())
}

pub(super) fn matches(folder: &Path, path: &Path, meta: &fs::Metadata, expected: &str, verify: bool) -> io::Result<bool> {
    let Some((stamp, digest)) = expected.rsplit_once(' ') else { return Ok(false) };
    if identity(card(folder)?, meta)? != stamp || digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(false);
    }
    if !verify {
        return Ok(true);
    }
    let file = open(path)?;
    Ok(same_file(&file, path)? && fingerprint(&file, io::sink(), &[])? == digest && same_file(&file, path)?)
}

// Keep the journal readable until its replacement is complete.
pub(super) fn stage(pending: &Path, stamp: &str, relative: &str) -> io::Result<()> {
    let next = pending.with_file_name(format!(".!{}", pending.file_name().unwrap().to_string_lossy()));
    let mut out = File::create(&next)?;
    write!(out, "{stamp}\n{relative}")?;
    out.sync_all()?;
    fs::rename(next, pending)?;
    File::open(pending.parent().unwrap())?.sync_all()
}

// The private record precedes the first payload byte. Reserve a fixed slot
// for the digest so a torn update cannot invalidate the token or path.
fn journal(pending: &Path, relative: &str, volume: u128, token: u128, size: u64) -> io::Result<File> {
    let mut record = File::create(pending)?;
    write!(record, "copy {} {} {volume:032x} {token:032x} {size}\n{relative}", "-".repeat(64), "-".repeat(32))?;
    record.sync_all()?;
    File::open(pending.parent().unwrap())?.sync_all()?;
    Ok(record)
}

// Keep an on-card ownership token until the entire payload precedes the
// real header on disk. A disconnect can otherwise persist just the header.
fn order_copy(file: &File) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    return order_write(file);
    #[cfg(target_os = "linux")]
    file.sync_data()
}

// On macOS exFAT supports neither RENAME_EXCL nor hard links. A random
// header distinguishes our unfinished copy from a user's truncated track.
pub(super) fn publish(
    mut source: &File, folder: &Path, path: &Path, pending: &Path, relative: &str,
    stage: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<bool> {
    let volume = ensure_card(folder, pending.parent().unwrap())?;
    let size = source.metadata()?.len();
    let token = random()?;
    let mut header = [0; 16];
    let header = &mut header[..size.min(16) as usize];
    source.rewind()?;
    source.read_exact(header)?;
    let mut record = journal(pending, relative, volume, u128::from_le_bytes(token), size)?;
    let mut out = match File::create_new(path) {
        Ok(out) => out,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e),
    };
    let copy = || {
        out.write_all(&token)?;
        order_copy(&out)?;
        let digest = fingerprint(source, &mut out, header)?;
        if out.metadata()?.len() != size.max(16) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Once the token is gone, recovery needs the complete digest.
        record.seek(SeekFrom::Start(5))?;
        write!(record, "{digest} {:032x}", birth(&out.metadata()?))?;
        record.sync_data()?;
        order_copy(&out)?;
        out.rewind()?;
        out.write_all(header)?;
        if size < 16 {
            out.set_len(size)?;
        }
        out.sync_all()?;
        let meta = out.metadata()?;
        if meta.len() != size || source.metadata()?.len() != size || !same_file(&out, path)? {
            return Err(io::ErrorKind::InvalidData.into());
        }
        stage(&format!("{} {digest}", identity(volume, &meta)?))?;
        if !same_file(&out, path)? || card(folder)? != volume {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(())
    };
    if let Err(e) = copy() {
        if same_file(&out, path).unwrap_or(false) {
            let _ = fs::remove_file(path);
        }
        return Err(e);
    }
    Ok(true)
}

// Compare exactly the bytes copied after the token, even for a short write.
fn prefix(source: &Path, size: u64, copied: u64, digest: &str) -> io::Result<bool> {
    if !fs::symlink_metadata(source)?.is_file() {
        return Ok(false);
    }
    let mut source = open(source)?;
    if source.metadata()?.len() != size {
        return Ok(false);
    }
    source.seek(SeekFrom::Start(16))?;
    Ok(fingerprint(source.take(copied), io::sink(), &[])? == digest)
}

pub(super) fn recover(
    folder: &Path, file: &str, original: Option<&Path>, path: &Path, expected: &str,
    stage: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<bool> {
    let fields = expected.split(' ').collect::<Vec<_>>();
    let ["copy", digest, created, volume, token, size] = fields.as_slice() else { return Ok(false) };
    let (Ok(volume), Ok(token), Ok(size)) =
        (u128::from_str_radix(volume, 16), u128::from_str_radix(token, 16), size.parse::<u64>())
    else { return Ok(false) };
    if card(folder)? != volume || digest.len() != 64 || created.len() != 32 || token == 0 {
        return Ok(false);
    }
    let mut out = open(path)?;
    let meta = out.metadata()?;
    if !same_file(&out, path)? || meta.len() > size.max(16) {
        return Ok(false);
    }
    let mut header = [0; 16];
    if meta.len() >= 16 {
        out.read_exact(&mut header)?;
    }
    if header == token.to_le_bytes() {
        let copied = meta.len() - 16;
        let hash = fingerprint(&out, io::sink(), &[])?;
        let mut owned = false;
        if let Some(source) = original {
            owned = prefix(source, size, copied, &hash)?;
        } else {
            for entry in fs::read_dir(folder)? {
                let entry = entry?;
                let Ok(name) = entry.file_name().into_string() else { continue };
                if (crate::store::part_of(file, &name) || name == format!(".move-{file}")) && prefix(&entry.path(), size, copied, &hash)? {
                    owned = true;
                    break;
                }
            }
        }
        if owned && card(folder)? == volume && same_file(&out, path)? && identity(volume, &out.metadata()?)? == identity(volume, &meta)? {
            fs::remove_file(path)?;
        }
        return Ok(false);
    }
    // A kill between header replacement and record promotion leaves a
    // complete track. Require the digest recorded before that replacement.
    out.rewind()?;
    if meta.len() != size || u128::from_str_radix(created, 16) != Ok(birth(&meta)) || fingerprint(&out, io::sink(), &[])? != *digest {
        return Ok(false);
    }
    out.sync_all()?;
    let stamp = identity(volume, &meta)?;
    stage(&format!("{stamp} {digest}"))?;
    Ok(same_file(&out, path)? && card(folder)? == volume && identity(volume, &out.metadata()?)? == stamp)
}

// A crash after staging the record can leave the private source intact.
// Only touch this key's staging files, and only if every byte survived.
pub(super) fn release_staging(folder: &Path, file: &str, path: &Path, size: u64) -> io::Result<()> {
    let staged_move = format!(".move-{file}");
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        if name != staged_move && !crate::store::part_of(file, &name) {
            continue;
        }
        let staging = entry.path();
        let meta = fs::symlink_metadata(&staging)?;
        if meta.is_file() && meta.len() == size {
            match verify_copy(&staging, path) {
                Ok(()) => fs::remove_file(staging)?,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::prepare_download_folder;

    const TRACK: &str = "Band\nAlbum\nTrack.flac";

    #[test]
    fn concurrent_first_writers_repair_short_markers_without_following_links() {
        let d = nori_testdir::TempDir::new("exfat-marker");
        let records = d.join("private");
        fs::create_dir(&records).unwrap();
        let marker = d.join(".volume");
        for length in [None, Some(0), Some(7)] {
            if let Some(length) = length {
                fs::write(&marker, vec![1; length]).unwrap();
            }
            let start = std::sync::Barrier::new(4);
            std::thread::scope(|scope| {
                let writers = (0..4).map(|_| scope.spawn(|| {
                    start.wait();
                    ensure_card(&d, &records).unwrap()
                })).collect::<Vec<_>>();
                for writer in writers {
                    assert_eq!(writer.join().unwrap(), card(&d).unwrap());
                }
            });
        }
        fs::remove_file(&marker).unwrap();
        let mine = d.join("mine");
        fs::write(&mine, b"mine").unwrap();
        std::os::unix::fs::symlink(&mine, &marker).unwrap();
        assert!(ensure_card(&d, &records).is_err());
        assert_eq!(fs::read(mine).unwrap(), b"mine");
        assert!(marker.is_symlink());
    }

    #[test]
    fn interrupted_copy_requires_token_card_and_matching_bytes_before_retry_or_removal() {
        let d = nori_testdir::TempDir::new("exfat-partial");
        let dir = d.join("music");
        let folder = prepare_download_folder(&dir, &d).unwrap();
        let records = index(&dir, &folder);
        let pending = records.join(".song");
        let part = folder.join("song.high-64.part");
        let path = d.join("Band/Album/Track.flac");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let volume = ensure_card(&folder, &records).unwrap();
        let bytes = [37; 64];
        fs::write(&part, bytes).unwrap();
        let token = [42; 16];
        journal(&pending, TRACK, volume, u128::from_le_bytes(token), 64).unwrap();
        let retry = || assert!(!recover_pending(&dir, &folder, "song", None).unwrap());
        // Creation alone is no proof of ownership, even after a crash.
        File::create_new(&path).unwrap();
        retry();
        assert_eq!(path.metadata().unwrap().len(), 0);
        fs::write(&path, &bytes[..41]).unwrap();
        retry();
        assert_eq!(fs::read(&path).unwrap(), &bytes[..41]);
        let partial = [&token[..], &bytes[16..41]].concat();
        fs::write(&path, &partial).unwrap();
        fs::write(folder.join(".volume"), (!volume).to_le_bytes()).unwrap();
        retry();
        assert_eq!(fs::read(&path).unwrap(), partial);
        fs::write(folder.join(".volume"), volume.to_le_bytes()).unwrap();
        fs::write(&part, [38; 64]).unwrap();
        retry();
        assert_eq!(fs::read(&path).unwrap(), partial);
        fs::write(&part, bytes).unwrap();
        let original = dir.join("original");
        fs::rename(&part, &original).unwrap();
        assert!(!recover_pending(&dir, &folder, "song", Some(&original)).unwrap());
        assert!(!path.exists());
        fs::rename(&original, &part).unwrap();
        fs::write(&path, &partial).unwrap();
        retry();
        assert!(!path.exists());
        fs::write(&path, &partial).unwrap();
        remove(&dir, &folder, "song").unwrap();
        assert!(!path.exists());
        assert!(publish(&File::open(&part).unwrap(), &folder, &path, &pending, TRACK, |stamp| stage(&pending, stamp, TRACK)).unwrap());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        // macOS may add AppleDouble metadata on an exFAT volume.
        let tracks = fs::read_dir(path.parent().unwrap()).unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| !name.as_encoded_bytes().starts_with(b"._"))
            .collect::<Vec<_>>();
        assert_eq!(tracks, ["Track.flac"]);
    }

    #[test]
    fn completed_copy_before_record_replacement_recovers_without_a_second_track() {
        let d = nori_testdir::TempDir::new("exfat-complete");
        let dir = d.join("music");
        let folder = prepare_download_folder(&dir, &d).unwrap();
        let pending = index(&dir, &folder).join(".song");
        let original = dir.join("original");
        let path = d.join("Band/Album/Track.flac");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes = vec![37; 256 * 1024];
        fs::write(&original, &bytes).unwrap();
        assert!(publish(&File::open(&original).unwrap(), &folder, &path, &pending, TRACK, |_| Ok(())).unwrap());
        fs::write(&path, vec![39; bytes.len()]).unwrap();
        assert!(!recover_pending(&dir, &folder, "song", Some(&original)).unwrap());
        fs::write(&path, &bytes).unwrap();
        assert!(recover_pending(&dir, &folder, "song", Some(&original)).unwrap());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        remove(&dir, &folder, "song").unwrap();
        assert!(!path.exists());
        assert!(original.exists());
    }

    #[test]
    fn exclusive_copy_preserves_collisions_and_replacements_on_failure() {
        let d = nori_testdir::TempDir::new("exfat-exclusive");
        let part = d.join("song.part");
        let path = d.join("song.flac");
        fs::write(&part, b"fLaC").unwrap();
        let source = File::open(&part).unwrap();
        fs::write(&path, b"mine").unwrap();
        assert!(!publish(&source, &d, &path, &d.join(".song"), "Band\nAlbum\nsong.flac", |_| panic!()).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"mine");
        fs::remove_file(&path).unwrap();
        assert!(publish(&source, &d, &path, &d.join(".song"), "Band\nAlbum\nsong.flac", |_| Err(io::ErrorKind::StorageFull.into())).is_err());
        assert!(!path.exists());
        assert!(publish(&source, &d, &path, &d.join(".song"), "Band\nAlbum\nsong.flac", |_| {
            fs::remove_file(&path)?;
            fs::write(&path, b"mine")
        }).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"mine");
        assert_eq!(fs::read(&part).unwrap(), b"fLaC");
    }

    #[test]
    fn recovery_and_removal_require_the_same_card_and_all_the_bytes() {
        let d = nori_testdir::TempDir::new("exfat-ownership");
        let dir = d.join("music");
        let folder = prepare_download_folder(&dir, &d).unwrap();
        let pending = index(&dir, &folder).join(".song");
        let part = folder.join("song.part");
        let path = d.join("Band/Album/Track.flac");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut bytes = vec![37; 512 * 1024];
        fs::write(&part, &bytes).unwrap();
        let source = File::open(&part).unwrap();
        assert!(publish(&source, &folder, &path, &pending, TRACK, |stamp| {
            fs::write(&pending, format!("{stamp}\nBand\nAlbum\nTrack.flac"))
        }).unwrap());
        let staging = folder.join(".move-song");
        fs::write(&staging, vec![1; bytes.len()]).unwrap();
        assert!(recover_pending(&dir, &folder, "song", None).unwrap());
        assert!(!part.exists());
        assert!(staging.exists());
        fs::rename(index(&dir, &folder).join("song"), &pending).unwrap();
        let marker = folder.join(".volume");
        let original = fs::read(&marker).unwrap();
        fs::write(&marker, [0; 16]).unwrap();
        assert!(!recover_pending(&dir, &folder, "song", None).unwrap());
        fs::write(&marker, original).unwrap();
        let modified = path.metadata().unwrap().modified().unwrap();
        bytes[256 * 1024] ^= 1;
        fs::write(&path, &bytes).unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        assert!(resolve(&folder, &pending).is_ok());
        assert!(!recover_pending(&dir, &folder, "song", None).unwrap());
        remove(&dir, &folder, "song").unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(!pending.exists());
    }
}
