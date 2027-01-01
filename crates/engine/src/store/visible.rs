//! Finished files in a user-selected music folder. Keep the association with
//! a profile's storage key in app data, never in the user-editable music tree.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) mod exfat;

fn root(folder: &Path) -> io::Result<&Path> {
    folder.parent().and_then(Path::parent).ok_or(io::ErrorKind::InvalidInput.into())
}

/// Encode the drive path without relying on process-specific hashes or the
/// case sensitivity of the local filesystem. Bound each directory component.
pub(super) fn index(dir: &Path, folder: &Path) -> PathBuf {
    use std::fmt::Write;
    let mut path = dir.join("download-paths");
    for chunk in folder.as_os_str().as_encoded_bytes().chunks(100) {
        let mut part = String::with_capacity(chunk.len() * 2);
        for byte in chunk {
            write!(part, "{byte:02x}").unwrap();
        }
        path.push(part);
    }
    path.join("files")
}

// MetadataExt::file_index is still nightly-only. FileIdInfo returns both
// the volume serial number and the file ID, including on ReFS.
#[cfg(windows)]
fn windows_identity(path: &Path) -> io::Result<String> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(handle: *mut c_void, class: i32, info: *mut c_void, size: u32) -> i32;
    }
    const FILE_ID_INFO: i32 = 18;
    let file = File::open(path)?;
    // FILE_ID_INFO contains an eight-byte volume serial and a 16-byte ID.
    let mut info = [0u64; 3];
    // SAFETY: The handle stays open and the aligned buffer holds all 24 bytes.
    let ok = unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), FILE_ID_INFO, info.as_mut_ptr().cast(), std::mem::size_of_val(&info) as u32) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(format!("{info:x?}"))
}

fn stamp(meta: &fs::Metadata, _path: &Path) -> io::Result<String> {
    let time = meta.modified()?.duration_since(std::time::UNIX_EPOCH).map_err(io::Error::other)?;
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        // Device numbers can change across remounts. Keep the inode to
        // distinguish replacements even when size and mtime are preserved.
        let birth = meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |t| t.as_nanos());
        format!("{} {birth}", meta.ino())
    };
    #[cfg(windows)]
    let identity = windows_identity(_path)?;
    #[cfg(not(any(unix, windows)))]
    let identity = "";
    Ok(format!("{} {} {identity}", meta.len(), time.as_nanos()))
}

pub(super) fn directory(path: &Path, create: bool) -> io::Result<bool> {
    if create {
        match fs::create_dir(path) {
            Ok(()) => return Ok(true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(false)
}

/// Library scans and playback check the path and metadata only. Operations
/// that could discard data also verify the contents on exFAT.
pub(super) fn resolve(folder: &Path, record: &Path) -> io::Result<(PathBuf, fs::Metadata)> {
    resolve_record(folder, record, false, None).map(|(path, meta, _, _)| (path, meta))
}

fn read_record(record: &Path) -> io::Result<String> {
    let mut data = String::new();
    File::open(record)?.take(2048).read_to_string(&mut data)?;
    if data.len() == 2048 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}

fn record_path(folder: &Path, data: &str) -> io::Result<(PathBuf, Option<String>)> {
    let fields = data.split('\n').collect::<Vec<_>>();
    let (artist, album, title, request) = match fields.as_slice() {
        [_, artist, album, title] => (artist, album, title, None),
        [_, artist, album, title, request] => (artist, album, title, Some(request.to_string())),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    for part in [artist, album, title] {
        if Path::new(part).file_name() != Some(std::ffi::OsStr::new(part)) || part.contains(['/', '\\', ':']) {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    let mut path = root(folder)?.join(artist);
    directory(&path, false)?;
    path.push(album);
    directory(&path, false)?;
    path.push(title);
    Ok((path, request))
}

fn resolve_record(folder: &Path, record: &Path, verify: bool, original: Option<&Path>) -> io::Result<(PathBuf, fs::Metadata, bool, Option<String>)> {
    let data = read_record(record)?;
    let (expected, _) = data.split_once('\n').ok_or(io::ErrorKind::InvalidData)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if verify {
        exfat::check_volume(folder, expected)?;
    }
    let (path, request) = record_path(folder, &data)?;
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if verify && expected.starts_with("copy ") {
        let file = record.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix('.')).ok_or(io::ErrorKind::InvalidData)?;
        let relative = &data[expected.len() + 1..];
        if exfat::recover(folder, file, original, &path, expected, |stamp| exfat::stage(record, stamp, relative))? {
            return Ok((path, meta, true, request));
        }
        return Err(io::ErrorKind::NotFound.into());
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = original;
    let exfat = expected.starts_with("exfat ");
    let matches = if exfat {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            exfat::matches(folder, &path, &meta, expected, verify)?
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = verify;
            false
        }
    } else {
        stamp(&meta, &path)? == expected
    };
    if !matches {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok((path, meta, exfat, request))
}

pub(super) fn remove(dir: &Path, folder: &Path, file: &str) -> io::Result<()> {
    let records = index(dir, folder);
    remove_record(folder, &records.join(file))?;
    let pending = records.join(format!(".{file}"));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    exfat::stream::recover(folder, &pending, None)?;
    match remove_record(folder, &pending) {
        // Interrupted writes can leave a partial record with no published file.
        Err(e) if e.kind() == io::ErrorKind::InvalidData => fs::remove_file(pending),
        result => result,
    }
}

fn remove_record(folder: &Path, record: &Path) -> io::Result<()> {
    match resolve_record(folder, record, true, None) {
        Ok((path, _, _, _)) => fs::remove_file(path)?,
        // The card may have disappeared after the caller checked it. Keep
        // the private record so a deferred removal can locate the file.
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) && folder.is_dir() => {}
        Err(e) => return Err(e),
    }
    match fs::remove_file(record) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// A plain rename can overwrite a user's file. Ask the filesystem to reject
/// collisions atomically, including on removable drives without hard links.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: Both NUL-terminated paths live through the synchronous call.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE)
    };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn rename_exclusive(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

// FAT drivers synthesize inode numbers that can change after a remount.
#[cfg(any(target_os = "linux", target_os = "macos"))]
enum Publication {
    Private,
    Exclusive,
    Exfat,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn publication(source: &File) -> Publication {
    use std::mem::MaybeUninit;
    use std::os::fd::AsRawFd;
    let mut info = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: fstatfs initializes the supplied buffer on success.
    let info = unsafe {
        if libc::fstatfs(source.as_raw_fd(), info.as_mut_ptr()) != 0 {
            return Publication::Private;
        }
        info.assume_init()
    };
    #[cfg(target_os = "linux")]
    {
        const MSDOS_SUPER_MAGIC: u32 = 0x4d44;
        const EXFAT_SUPER_MAGIC: u32 = 0x2011_bab0;
        match info.f_type as u32 {
            MSDOS_SUPER_MAGIC => Publication::Private,
            EXFAT_SUPER_MAGIC => Publication::Exfat,
            _ => Publication::Exclusive,
        }
    }
    #[cfg(target_os = "macos")]
    {
        let name = info.f_fstypename.map(|c| c as u8);
        if name.starts_with(b"msdos\0") {
            Publication::Private
        } else if name.starts_with(b"exfat\0") {
            Publication::Exfat
        } else {
            Publication::Exclusive
        }
    }
}

// F_BARRIERFSYNC orders earlier writes ahead of later writes on this
// volume without draining the drive. Moves still do a full sync before
// removing the source. Never treat a real I/O error as lack of support.
#[cfg(target_os = "macos")]
pub(super) fn order_write(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: the file stays open and F_BARRIERFSYNC takes no argument.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOTSUP | libc::EINVAL | libc::EOPNOTSUPP) => file.sync_all(),
        _ => Err(error),
    }
}

// A crash can happen on either side of the index rename. A previous
// download or another encoding can own the same path without satisfying this request.
pub(super) fn recover_download(dir: &Path, folder: &Path, file: &str, request: &str) -> io::Result<bool> {
    let records = index(dir, folder);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    exfat::stream::recover(folder, &records.join(format!(".{file}")), Some(request))?;
    let promoted = promote_pending(folder, &records, file, None)?;
    #[cfg(not(unix))]
    let _ = promoted;
    match resolve_record(folder, &records.join(file), true, None) {
        Ok((_, _, _, key)) if key == Some(super::file_name(request)) => {
            #[cfg(unix)]
            if !promoted {
                File::open(records)?.sync_all()?;
            }
            Ok(true)
        }
        Ok(_) => Ok(false),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn recover_pending(dir: &Path, folder: &Path, file: &str, original: Option<&Path>) -> io::Result<bool> {
    if folder.parent() == Some(dir) {
        return Ok(false);
    }
    match promote_pending(folder, &index(dir, folder), file, original) {
        Err(e) if e.kind() == io::ErrorKind::NotConnected && original.is_none() => Ok(false),
        result => result,
    }
}

fn promote_pending(folder: &Path, records: &Path, file: &str, original: Option<&Path>) -> io::Result<bool> {
    let temp = records.join(format!(".{file}"));
    match resolve_record(folder, &temp, true, original) {
        Ok((path, meta, exfat, _)) => {
            // The original may have changed since an interrupted move. Only
            // this recovery path needs to compare bytes before deleting it.
            if let Some(original) = original {
                verify_copy(original, &path)?;
            }
            #[cfg(unix)]
            File::open(path.parent().unwrap())?.sync_all()?;
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if exfat {
                exfat::release_staging(folder, file, &path, meta.len())?;
            }
            // A crash between hard-link publication and index promotion
            // can leave a second name for the same bytes in staging.
            let staging = folder.join(format!(".move-{file}"));
            match fs::symlink_metadata(&staging) {
                Ok(other) if !exfat && other.is_file() && stamp(&other, &staging)? == stamp(&meta, &path)? => fs::remove_file(staging)?,
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            fs::rename(&temp, records.join(file))?;
            #[cfg(unix)]
            File::open(records)?.sync_all()?;
            Ok(true)
        }
        // Interrupted record writes and unclaimed filenames can be retried.

        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::InvalidData) => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn verify_copy(original: &Path, copy: &Path) -> io::Result<()> {
    let mut source = File::open(original)?;
    let mut destination = File::open(copy)?;
    let mut a = vec![0; 64 * 1024];
    let mut b = vec![0; a.len()];
    loop {
        let n = source.read(&mut a)?;
        if n == 0 && destination.read(&mut b[..1])? == 0 {
            return Ok(());
        }
        destination.read_exact(&mut b[..n])?;
        if n == 0 || a[..n] != b[..n] {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "download changed during move"));
        }
    }
}

pub(super) fn finish(dir: &Path, part: &Path, file: &str, layout: impl FnOnce(Vec<u8>) -> Option<Vec<String>>) -> io::Result<()> {
    publish(dir, part, file, None, None, layout)
}

pub(super) fn finish_move(dir: &Path, part: &Path, file: &str, from: File, layout: impl FnOnce(Vec<u8>) -> Option<Vec<String>>) -> io::Result<()> {
    // A move already has a durable original. On exFAT copy straight from it
    // into the exclusively created file, without another full copy on the card.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let folder = part.parent().ok_or(io::ErrorKind::InvalidInput)?;
        if folder.parent() != Some(dir) && matches!(publication(&File::open(folder)?), Publication::Exfat) && index(dir, folder).try_exists()? {
            return publish(dir, part, file, Some(from), None, layout);
        }
    }
    super::stage_move(from, part)?;
    finish(dir, part, file, layout)
}

fn music_directory(parent: &Path, name: &str, _sync_step: &impl Fn(&File) -> io::Result<()>) -> io::Result<(PathBuf, String)> {
    for n in 1..=9999 {
        let candidate = if n == 1 { name.to_owned() } else { format!("{name} ({n})") };
        let path = parent.join(&candidate);
        match directory(&path, true) {
            #[cfg(unix)]
            Ok(true) => _sync_step(&File::open(parent)?)?,
            Ok(_) => {}
            // Only step around regular files. Keep rejecting linked folders.
            Err(e) if e.kind() == io::ErrorKind::NotADirectory && fs::symlink_metadata(&path)?.is_file() => continue,
            Err(e) => return Err(e),
        }
        return Ok((path, candidate));
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn candidates<'a>(folder: &Path, parts: &'a [String], request: Option<&str>, sync_step: impl Fn(&File) -> io::Result<()>) -> io::Result<impl Iterator<Item = (PathBuf, String)> + 'a> {
    let [artist, album, title] = parts else { return Err(io::ErrorKind::InvalidInput.into()) };
    let (stem, ext) = title.rsplit_once('.').ok_or(io::ErrorKind::InvalidInput)?;
    let (artist_dir, artist) = music_directory(root(folder)?, artist, &sync_step)?;
    let (album_dir, album) = music_directory(&artist_dir, album, &sync_step)?;
    let prefix = format!("{artist}\n{album}\n");
    let suffix = request.map_or_else(String::new, |key| format!("\n{}", super::file_name(key)));
    Ok((1..=9999).map(move |n| {
        let name = if n == 1 { title.clone() } else { format!("{stem} ({n}).{ext}") };
        (album_dir.join(&name), format!("{prefix}{name}{suffix}"))
    }))
}

pub(super) fn publish(dir: &Path, part: &Path, file: &str, original: Option<File>, request: Option<&str>, layout: impl FnOnce(Vec<u8>) -> Option<Vec<String>>) -> io::Result<()> {
    let folder = part.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if folder.parent() == Some(dir) {
        return fs::rename(part, folder.join(file));
    }
    let records = index(dir, folder);
    if original.is_none() && !records.try_exists()? {
        return fs::rename(part, folder.join(file));
    }
    let record = records.join(file);
    let temp = records.join(format!(".{file}"));
    // A crash may leave a published track before the download row settles.
    let published = match resolve_record(folder, &record, true, None) {
        Ok((_, _, _, key)) if request.is_some() && key != request.map(super::file_name) => {
            // The new bytes have arrived. Revalidate ownership before retiring the old copy.
            remove_record(folder, &record)?;
            false
        }
        Ok(_) => {
            #[cfg(unix)]
            File::open(&records)?.sync_all()?;
            true
        }
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => promote_pending(folder, &records, file, None)?,
        Err(e) => return Err(e),
    };
    if published {
        if original.is_some() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        return match fs::remove_file(part) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    let mut bytes = Vec::with_capacity(4096);
    let direct = original.is_some();
    let mut source = match original {
        Some(file) => file,
        None => File::open(part)?,
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let publication = if direct { Publication::Exfat } else { publication(&source) };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if matches!(publication, Publication::Private) {
        return fs::rename(part, folder.join(file));
    }
    (&source).take(4096).read_to_end(&mut bytes)?;
    let Some(parts) = layout(bytes) else {
        // Keep unknown formats playable in the original private store.
        if direct {
            use std::io::Seek;
            source.rewind()?;
            super::stage_move(source, part)?;
        }
        return fs::rename(part, folder.join(file));
    };
    let metadata = source.metadata()?;
    // The ordering guarantee ends at the volume boundary. Keep full
    // syncs when the private index and the chosen folder are on different drives.
    #[cfg(target_os = "macos")]
    let same_volume = {
        use std::os::unix::fs::MetadataExt;
        !direct && metadata.dev() == records.metadata()?.dev()
    };
    let sync_step = |file: &File| {
        #[cfg(target_os = "macos")]
        if same_volume {
            return order_write(file);
        }
        file.sync_all()
    };
    let names = candidates(folder, &parts, request, sync_step)?;
    // Only the renamed file needs flushing here. exFAT syncs its new copy.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if matches!(publication, Publication::Exclusive) {
        sync_step(&source)?;
    }
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
    sync_step(&source)?;
    let before = match stamp(&metadata, part) {
        Ok(identity) => identity,
        // A filesystem without usable file IDs cannot safely own visible files.
        #[cfg(windows)]
        Err(_) => return fs::rename(part, folder.join(file)),
        #[cfg(not(windows))]
        Err(e) => return Err(e),
    };
    for (path, relative) in names {
        if path.try_exists()? {
            continue;
        }
        #[cfg(unix)]
        let album_dir = path.parent().unwrap();
        let stage = |identity: &str| -> io::Result<()> {
            let mut out = File::create(&temp)?;
            out.write_all(format!("{identity}\n{relative}").as_bytes())?;
            sync_step(&out)?;
            // Recovery needs the pending directory entry as well as its contents.
            #[cfg(unix)]
            sync_step(&File::open(&records)?)?;
            Ok(())
        };
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if matches!(publication, Publication::Exfat) {
            if !exfat::publish(&source, folder, &path, &temp, &relative, |stamp| exfat::stage(&temp, stamp, &relative))? {
                continue;
            }
            File::open(album_dir)?.sync_all()?;
            // After this point recovery can finish using the pending record
            // alone. Do not leave a second copy behind a committed record.
            if !direct {
                fs::remove_file(part)?;
            }
            fs::rename(&temp, &record)?;
            return File::open(&records)?.sync_all();
        }
        stage(&before)?;
        let linked = match rename_exclusive(part, &path) {
            Ok(()) => false,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => match fs::hard_link(part, &path) {
                Ok(()) => true,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                // Neither exclusive operation is available. Keep the private layout.
                Err(_) => {
                    fs::remove_file(&temp)?;
                    return fs::rename(part, folder.join(file));
                }
            },
        };
        let save = || -> io::Result<()> {
            // Some filesystems derive the inode from the directory entry.
            let after = stamp(&source.metadata()?, &path)?;
            if after != before {
                stage(&after)?;
            }
            #[cfg(unix)]
            sync_step(&File::open(album_dir)?)?;
            fs::rename(&temp, &record)
        };
        if let Err(e) = save() {
            // Keep the pending record for recovery if rollback is unsafe or fails.
            if resolve(folder, &temp).is_ok() {
                if linked {
                    fs::remove_file(path)?;
                } else {
                    rename_exclusive(&path, part)?;
                }
                let _ = fs::remove_file(temp);
            }
            return Err(e);
        }
        #[cfg(unix)]
        sync_step(&File::open(&records)?)?;
        if linked {
            fs::remove_file(part)?;
        }
        return Ok(());
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{download_folder, prepare_download_folder};

    fn track(_: Vec<u8>) -> Option<Vec<String>> {
        Some(vec!["Band".into(), "Album".into(), "Track.flac".into()])
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn publishing_a_download_exclusively_keeps_both_files_on_collision() {
        let d = nori_testdir::TempDir::new("download-collision");
        let from = d.join("song.part");
        let to = d.join("song.flac");
        fs::write(&from, b"fLaC").unwrap();
        fs::write(&to, b"mine").unwrap();
        assert_eq!(rename_exclusive(&from, &to).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&to).unwrap(), b"mine");
        assert_eq!(fs::read(&from).unwrap(), b"fLaC");
        fs::remove_file(&to).unwrap();
        rename_exclusive(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(fs::read(&to).unwrap(), b"fLaC");
    }

    #[test]
    fn files_named_after_the_artist_and_album_survive_download_and_removal() {
        let d = nori_testdir::TempDir::new("download-directory-collision");
        let dir = d.join("music");
        let folder = prepare_download_folder(&dir, &d).unwrap();
        fs::write(d.join("Band"), b"artist").unwrap();
        fs::create_dir(d.join("Band (2)")).unwrap();
        fs::write(d.join("Band (2)/Album"), b"album").unwrap();
        let part = folder.join("song.part");
        fs::write(&part, b"fLaC").unwrap();
        finish(&dir, &part, "song", track).unwrap();
        let path = d.join("Band (2)/Album (2)/Track.flac");
        assert_eq!(resolve(&folder, &index(&dir, &folder).join("song")).unwrap().0, path);
        assert_eq!(fs::read(&path).unwrap(), b"fLaC");
        remove(&dir, &folder, "song").unwrap();
        assert!(!path.exists());
        assert_eq!(fs::read(d.join("Band")).unwrap(), b"artist");
        assert_eq!(fs::read(d.join("Band (2)/Album")).unwrap(), b"album");
    }

    #[test]
    fn old_download_folders_stay_private_until_selected_again() {
        let d = nori_testdir::TempDir::new("download-upgrade");
        let dir = d.join("music");
        let folder = download_folder(&dir, &d);
        fs::create_dir_all(&folder).unwrap();
        crate::store::prepare_download_staging(&dir, &d).unwrap();
        let part = folder.join("song.part");
        fs::write(&part, b"fLaC").unwrap();
        finish(&dir, &part, "old", track).unwrap();
        assert_eq!(fs::read(folder.join("old")).unwrap(), b"fLaC");
        assert!(!d.join("Band").exists());
        prepare_download_folder(&dir, &d).unwrap();
        fs::write(&part, b"fLaC").unwrap();
        finish(&dir, &part, "new", track).unwrap();
        assert!(d.join("Band/Album/Track.flac").is_file());
    }

    #[test]
    fn unplug_during_removal_keeps_the_record_for_the_returning_drive() {
        let d = nori_testdir::TempDir::new("download-unplug");
        let dir = d.join("music");
        let card = d.join("card");
        fs::create_dir(&card).unwrap();
        let folder = prepare_download_folder(&dir, &card).unwrap();
        let part = folder.join("song.part");
        fs::write(&part, b"fLaC").unwrap();
        finish(&dir, &part, "song", track).unwrap();
        fs::rename(&card, d.join("away")).unwrap();
        assert!(remove(&dir, &folder, "song").is_err());
        assert!(index(&dir, &folder).join("song").exists());
        fs::rename(d.join("away"), &card).unwrap();
        remove(&dir, &folder, "song").unwrap();
        assert!(!card.join("Band/Album/Track.flac").exists());
    }

    #[test]
    fn recovering_a_linked_move_releases_only_the_staging_link() {
        let d = nori_testdir::TempDir::new("download-link-recovery");
        let dir = d.join("music");
        let folder = prepare_download_folder(&dir, &d).unwrap();
        let original = dir.join("original");
        fs::write(&original, b"fLaC").unwrap();
        let part = folder.join("song.part");
        let staging = folder.join(".move-song");
        let records = index(&dir, &folder);
        for linked in [true, false] {
            fs::copy(&original, &part).unwrap();
            finish(&dir, &part, "song", track).unwrap();
            let path = d.join("Band/Album/Track.flac");
            if linked {
                fs::hard_link(&path, &staging).unwrap();
            } else {
                fs::write(&staging, b"mine").unwrap();
            }
            fs::rename(records.join("song"), records.join(".song")).unwrap();
            assert!(recover_pending(&dir, &folder, "song", Some(&original)).unwrap());
            assert_eq!(fs::read(&path).unwrap(), b"fLaC");
            remove(&dir, &folder, "song").unwrap();
            assert_eq!(staging.exists(), !linked);
            if !linked {
                assert_eq!(fs::read(&staging).unwrap(), b"mine");
            }
        }
    }

    #[test]
    fn retry_after_publication_keeps_one_managed_download() {
        let d = nori_testdir::TempDir::new("download-retry");
        let dir = d.join("music");
        let folder = prepare_download_folder(&dir, &d).unwrap();
        let part = folder.join("song.part");
        for _ in 0..2 {
            fs::write(&part, b"fLaC").unwrap();
            finish(&dir, &part, "song", track).unwrap();
            assert!(!part.exists());
        }
        let records = index(&dir, &folder);
        fs::rename(records.join("song"), records.join(".song")).unwrap();
        finish(&dir, &part, "song", track).unwrap();
        assert!(records.join("song").is_file());
        remove(&dir, &folder, "song").unwrap();
        assert_eq!(fs::read_dir(d.join("Band/Album")).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn removing_a_download_detaches_replaced_files_and_directories() {
        let d = nori_testdir::TempDir::new("download-replaced");
        let dir = d.join("music");
        let folder = prepare_download_folder(&dir, &d).unwrap();
        let part = folder.join("song.part");
        let path = d.join("Band/Album/Track.flac");
        fs::write(&part, b"fLaC").unwrap();
        finish(&dir, &part, "song", track).unwrap();
        let original = fs::metadata(&path).unwrap();
        fs::write(&part, b"mine").unwrap();
        File::options().write(true).open(&part).unwrap().set_modified(original.modified().unwrap()).unwrap();
        fs::rename(&part, &path).unwrap();
        remove(&dir, &folder, "song").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"mine");

        fs::write(&part, b"fLaC").unwrap();
        finish(&dir, &part, "song", track).unwrap();
        fs::rename(d.join("Band"), d.join("Original")).unwrap();
        std::os::unix::fs::symlink(d.join("Original"), d.join("Band")).unwrap();
        remove(&dir, &folder, "song").unwrap();
        assert!(!index(&dir, &folder).join("song").exists());
        assert!(d.join("Original/Album/Track (2).flac").is_file());
    }
}
