//! During the first sync both providers already have decoded songs. Keep just
//! the fields needed to prove an exact mirror until the second source finishes.
//! Incomplete imports and ambiguous files use the database matcher instead.

use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rusqlite::types::ValueRef;

use super::{db, Client, CopyMember, Core, Song, SourceKind};

pub(crate) struct Capture<'a>([&'a Core; 2]);

impl Drop for Capture<'_> {
    fn drop(&mut self) {
        for core in self.0 {
            core.import_files.lock().take();
        }
    }
}

pub(crate) fn capture(others: &[(String, Arc<Client>)]) -> Option<Capture<'_>> {
    let [(_, a), (_, b)] = others else { return None };
    let cores = [&*a.core, &*b.core];
    use SourceKind::{Device, Library};
    if !matches!((cores[0].holds(), cores[1].holds()), (Device, Library) | (Library, Device)) {
        return None;
    }
    for core in cores {
        if !core.has_indexed_song().unwrap_or(true) {
            *core.import_files.lock() = Some(ImportFiles::default());
        }
    }
    Some(Capture(cores))
}

impl Core {
    pub(crate) fn index_page(&self, c: &mut rusqlite::Connection, artists: &[crate::Artist], albums: &[crate::Album], songs: &[Song]) -> rusqlite::Result<Vec<i64>> {
        self.index_write(c, |c| self.import_page(c, artists, albums, songs))
    }

    fn import_page(&self, c: &mut rusqlite::Connection, artists: &[crate::Artist], albums: &[crate::Album], songs: &[Song]) -> rusqlite::Result<Vec<i64>> {
        if songs.is_empty() {
            return db::index(c, artists, albums, songs);
        }
        // Collect from the provider's page before SQLite writes it. Keep the
        // result only when the commit extends exactly the preceding page.
        let mut slot = self.import_files.lock();
        let Some(mut files) = slot.take() else {
            drop(slot);
            return db::index(c, artists, albums, songs);
        };
        #[cfg(test)]
        let begin = std::time::Instant::now();
        if !files.push_songs(songs) {
            drop(slot);
            return db::index(c, artists, albums, songs);
        }
        #[cfg(test)]
        {
            files.elapsed += begin.elapsed();
        }
        db::index_batch(c, artists, albums, songs, |before, revision| {
            if files.revision == before {
                files.revision = Some(revision);
                *slot = Some(files);
            }
        })
    }
}

// Maximum live key data per source, whether copied from the provider or read from SQLite.
const MAX_BYTES: usize = 12 * 1024 * 1024;
const BUCKETS: usize = 16;
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_THRESHOLD: u32 = 2048;
const EMPTY: u32 = u32::MAX;
const MATCHED: u32 = 1 << 31;

#[derive(Clone, Copy)]
struct Key {
    size: u64,
    hash: u32,
    suffix: [u8; 4],
    start: u32,
    file_len: u16,
    id_len: u16,
}

#[derive(Default)]
pub(crate) struct ImportFiles {
    #[cfg(test)]
    pub(super) elapsed: std::time::Duration,
    revision: Option<db::SongRevision>,
    // A paged import appends to one part. A large local scan can build
    // independent parts in parallel and match them without joining buffers.
    parts: Vec<Buckets>,
    count: usize,
    bytes: usize,
}

// One append-only buffer keeps filename writes sequential even when
// consecutive songs are assigned to different hash buckets.
#[derive(Default)]
struct Buckets {
    keys: [Vec<Key>; BUCKETS],
    text: Vec<u8>,
}

/// Fast non-cryptographic 64-bit hash used only for bucket/table indexing;
/// every match still verifies exact size, filename, suffix and recording ID.
/// Returns `None` if `suffix` contains an embedded NUL byte.
#[inline]
fn hash_parts(size: u64, name: &[u8], suffix: &[u8]) -> Option<u64> {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut h = size.wrapping_mul(K).rotate_left(27);
    let (chunks, rem) = name.as_chunks::<8>();
    for &chunk in chunks {
        h = (h.rotate_left(5) ^ u64::from_le_bytes(chunk)).wrapping_mul(K);
    }
    if !rem.is_empty() {
        let mut tail = 0u64;
        for &b in rem {
            tail = (tail << 8) | u64::from(b);
        }
        h = (h.rotate_left(5) ^ tail).wrapping_mul(K);
    }
    if suffix.contains(&0) {
        return None;
    }
    h ^= ((name.len() as u64) << 32) ^ (suffix.len() as u64);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    Some(h ^ (h >> 33))
}

#[inline]
fn leaf_name(path: &[u8]) -> Option<&[u8]> {
    let mut end = path.len();
    while end > 0 && matches!(path[end - 1], b'/' | b'\\') {
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    let mut start = end;
    while start > 0 {
        let b = path[start - 1];
        if b == b'/' || b == b'\\' {
            break;
        }
        if b == 0 {
            return None;
        }
        start -= 1;
    }
    Some(&path[start..end])
}

#[inline]
fn trim_recording(recording: Option<&[u8]>) -> Option<&[u8]> {
    match recording {
        None | Some([]) => Some(&[]),
        Some(b) => std::str::from_utf8(b).ok().map(|s| s.trim().as_bytes()),
    }
}

#[inline]
fn bucket_of(hash: u64) -> usize {
    (hash as usize) >> (usize::BITS - BUCKETS.trailing_zeros())
}

impl Buckets {
    fn new(n: usize) -> Self {
        let per_bucket = if n == 0 { 0 } else { n / BUCKETS + 32 };
        Self {
            keys: std::array::from_fn(|_| Vec::with_capacity(per_bucket)),
            text: Vec::with_capacity(n.saturating_mul(20).min(MAX_BYTES / 2)),
        }
    }

    #[inline]
    fn push_hashed(&mut self, size: u64, hash: u64, name: &[u8], suffix: &[u8], id: &[u8]) {
        // Most extensions fit in the key itself. Longer ones follow a NUL
        // separator in the filename buffer. Neither field may contain NUL.
        let mut inline = [0; 4];
        let long = suffix.len() > inline.len();
        let file_len = name.len() + if long { 1 + suffix.len() } else { 0 };
        let start = self.text.len();
        self.text.reserve(file_len + id.len());
        self.text.extend_from_slice(name);
        if long {
            self.text.push(0);
            let suf_at = self.text.len();
            self.text.extend_from_slice(suffix);
            self.text[suf_at..].make_ascii_lowercase();
        } else {
            inline[..suffix.len()].copy_from_slice(suffix);
            inline.make_ascii_lowercase();
        }
        if !id.is_empty() {
            self.text.extend_from_slice(id);
        }
        self.keys[bucket_of(hash)].push(Key {
            size,
            hash: hash as u32,
            suffix: inline,
            start: start as u32,
            file_len: file_len as u16,
            id_len: id.len() as u16,
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn workers_for(rows: usize) -> usize {
    // At most eight parts fit in the table entry's three-bit part index.
    let available = std::thread::available_parallelism().map(usize::from).unwrap_or(1);
    (rows / 16_384).clamp(1, 8).min(available)
}

impl ImportFiles {
    fn push_songs(&mut self, songs: &[Song]) -> bool {
        if self.count + songs.len() > MAX_BYTES / std::mem::size_of::<Key>() {
            return false;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.parts.is_empty() && songs.len() >= 32_768 {
            let workers = workers_for(songs.len());
            let chunk = songs.len().div_ceil(workers);
            let Some(parts) = run_workers(workers, |w| {
                let slice = &songs[w * chunk..((w + 1) * chunk).min(songs.len())];
                let mut part = Buckets::new(slice.len());
                let mut bytes = 0;
                for song in slice {
                    if !push_song(&mut part, &mut bytes, song) || bytes > MAX_BYTES / workers {
                        return None;
                    }
                }
                Some((part, bytes))
            }) else { return false };
            for part in parts {
                let Some((part, bytes)) = part else { return false };
                self.parts.push(part);
                self.bytes += bytes;
            }
            self.count += songs.len();
            return true;
        }
        if self.parts.is_empty() {
            self.parts.push(Buckets::new(songs.len()));
        }
        self.count += songs.len();
        songs.iter().all(|song| push_song(&mut self.parts[0], &mut self.bytes, song))
    }

    #[cfg(test)]
    fn add(&mut self, size: u64, path: Option<&str>, suffix: &str, recording: Option<&str>) -> bool {
        if self.parts.is_empty() {
            self.parts.push(Buckets::new(0));
        }
        self.count += 1;
        push_bytes(&mut self.parts[0], &mut self.bytes,
            size,
            path.map(str::as_bytes),
            suffix.as_bytes(),
            recording.map(str::as_bytes),
        )
    }

    fn load(c: &rusqlite::Connection, source: &str, (n, lo, hi): (u32, i64, i64)) -> rusqlite::Result<Option<Self>> {
        if n as usize > MAX_BYTES / std::mem::size_of::<Key>() {
            return Ok(None);
        }
        let mut files = Self { parts: vec![Buckets::new(n as usize)], ..Self::default() };
        let n64 = i64::from(n);
        let pure = lo > 0 && lo <= hi && hi.saturating_sub(lo).saturating_add(1) == n64;
        if pure {
            let mut st = c.prepare_cached(
                "SELECT size,path,suffix,music_brainz_id FROM items NOT INDEXED WHERE rowid BETWEEN ?1 AND ?2",
            )?;
            let mut rows = st.query(rusqlite::params![lo, hi])?;
            while let Some(row) = rows.next()? {
                if !push_row(&mut files, row)? {
                    return Ok(None);
                }
            }
        } else {
            let sql = if hi.saturating_sub(lo) < n64 * 2 {
                "SELECT size,path,suffix,music_brainz_id FROM items NOT INDEXED WHERE server=?1 AND kind=2 AND rowid BETWEEN ?2 AND ?3"
            } else {
                "SELECT size,path,suffix,music_brainz_id FROM items WHERE server=?1 AND kind=2 AND size>0 AND rowid BETWEEN ?2 AND ?3 ORDER BY size"
            };
            let mut st = c.prepare_cached(sql)?;
            let mut rows = st.query(rusqlite::params![source, lo, hi])?;
            while let Some(row) = rows.next()? {
                if !push_row(&mut files, row)? {
                    return Ok(None);
                }
            }
        }
        Ok((files.count == n as usize).then_some(files))
    }

    fn pairs(&self, other: &Self) -> Option<u32> {
        if self.count == 0 || self.count != other.count {
            return None;
        }
        let left: Vec<_> = self.parts.iter().collect();
        let right: Vec<_> = other.parts.iter().collect();
        #[cfg(not(target_arch = "wasm32"))]
        let workers = workers_for(self.count * 2);
        #[cfg(target_arch = "wasm32")]
        let workers = 1;
        match_parts(&left, &right, workers).then_some(self.count as u32)
    }
}

fn push_song(part: &mut Buckets, bytes: &mut usize, song: &Song) -> bool {
    push_bytes(part, bytes, song.size, song.path.as_deref().map(str::as_bytes), song.suffix.as_bytes(), song.music_brainz_id.as_deref().map(str::as_bytes))
}

#[inline]
fn push_bytes(part: &mut Buckets, bytes: &mut usize, size: u64, path: Option<&[u8]>, suffix: &[u8], recording: Option<&[u8]>) -> bool {
    if size == 0 || size > i64::MAX as u64 {
        return false;
    }
    let Some(name) = path.and_then(leaf_name) else { return false };
    let Some(id) = trim_recording(recording) else { return false };
    let file_len = name.len() + 1 + suffix.len();
    if file_len > u16::MAX as usize || id.len() > u16::MAX as usize {
        return false;
    }
    *bytes += file_len + id.len() + std::mem::size_of::<Key>();
    if *bytes > MAX_BYTES {
        return false;
    }
    let Some(hash) = hash_parts(size, name, suffix) else { return false };
    part.push_hashed(size, hash, name, suffix, id);
    true
}

impl Key {
    #[inline]
    fn file<'a>(&self, text: &'a [u8]) -> &'a [u8] {
        &text[self.start as usize..self.start as usize + self.file_len as usize]
    }

    #[inline]
    fn id<'a>(&self, text: &'a [u8]) -> &'a [u8] {
        let at = self.start as usize + self.file_len as usize;
        &text[at..at + self.id_len as usize]
    }
}

struct RowFields<'a> {
    size: u64,
    path: &'a [u8],
    suffix: &'a [u8],
    recording: Option<&'a [u8]>,
}

#[inline]
fn read_row_fields<'a>(row: &'a rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<Option<RowFields<'a>>> {
    let size = match row.get_ref(offset)? {
        ValueRef::Integer(v) if v > 0 => v as u64,
        _ => return Ok(None),
    };
    let path = match row.get_ref(offset + 1)? {
        ValueRef::Text(b) => b,
        _ => return Ok(None),
    };
    let suffix = match row.get_ref(offset + 2)? {
        ValueRef::Text(b) => b,
        ValueRef::Null => &[],
        _ => return Ok(None),
    };
    let recording = match row.get_ref(offset + 3)? {
        ValueRef::Text(b) => Some(b),
        ValueRef::Null => None,
        _ => return Ok(None),
    };
    Ok(Some(RowFields { size, path, suffix, recording }))
}

#[inline]
fn push_row(dst: &mut ImportFiles, row: &rusqlite::Row<'_>) -> rusqlite::Result<bool> {
    let Some(f) = read_row_fields(row, 0)? else {
        return Ok(false);
    };
    dst.count += 1;
    Ok(push_bytes(&mut dst.parts[0], &mut dst.bytes, f.size, Some(f.path), f.suffix, f.recording))
}

fn match_bucket_parts(left: &[&Buckets], right: &[&Buckets], bucket: usize, table: &mut Vec<u32>) -> bool {
    let m: usize = left.iter().map(|p| p.keys[bucket].len()).sum();
    let rm: usize = right.iter().map(|p| p.keys[bucket].len()).sum();
    if m != rm {
        return false;
    }
    if m == 0 {
        return true;
    }
    let cap = (m * 2).next_power_of_two().max(8);
    let mask = cap - 1;
    table.clear();
    table.resize(cap, EMPTY);

    // Pack (part_idx: 3 bits, key_idx: 28 bits) with top bit MATCHED.
    debug_assert!(left.len() <= 8);
    for (p, part) in left.iter().enumerate() {
        for (i, k) in part.keys[bucket].iter().enumerate() {
            let mut slot = (k.hash as usize) & mask;
            let file = k.file(&part.text);
            let encoded = ((p as u32) << 28) | (i as u32);
            loop {
                let entry = table[slot];
                if entry == EMPTY {
                    table[slot] = encoded;
                    break;
                }
                let ep = (entry >> 28) as usize;
                let ei = (entry & 0x0fff_ffff) as usize;
                let prev = &left[ep].keys[bucket][ei];
                if prev.hash == k.hash && prev.size == k.size && prev.suffix == k.suffix && prev.file(&left[ep].text) == file {
                    return false;
                }
                slot = (slot + 1) & mask;
            }
        }
    }

    for part in right {
        for b in &part.keys[bucket] {
            let mut slot = (b.hash as usize) & mask;
            let b_file = b.file(&part.text);
            loop {
                let entry = table[slot];
                if entry == EMPTY {
                    return false;
                }
                let raw = entry & !MATCHED;
                let ep = (raw >> 28) as usize;
                let ei = (raw & 0x0fff_ffff) as usize;
                let a = &left[ep].keys[bucket][ei];
                if a.hash == b.hash && a.size == b.size && a.suffix == b.suffix && a.file(&left[ep].text) == b_file {
                    if entry & MATCHED != 0 {
                        return false;
                    }
                    if a.id_len != 0 && b.id_len != 0 && !a.id(&left[ep].text).eq_ignore_ascii_case(b.id(&part.text)) {
                        return false;
                    }
                    table[slot] = entry | MATCHED;
                    break;
                }
                slot = (slot + 1) & mask;
            }
        }
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanKind {
    PureSide { side: usize, lo: i64, hi: i64 },
    FilteredSide { side: usize, lo: i64, hi: i64 },
    PureBoth { lo: i64, hi: i64 },
    FilteredBoth { lo: i64, hi: i64 },
}

impl ScanKind {
    fn range(self) -> (i64, i64) {
        match self {
            Self::PureSide { lo, hi, .. }
            | Self::FilteredSide { lo, hi, .. }
            | Self::PureBoth { lo, hi }
            | Self::FilteredBoth { lo, hi } => (lo, hi),
        }
    }

    fn len(self) -> i64 {
        let (lo, hi) = self.range();
        hi.saturating_sub(lo).saturating_add(1).max(0)
    }

    #[cfg(any(not(target_arch = "wasm32"), test))]
    fn slice(self, lo: i64, hi: i64) -> Self {
        match self {
            Self::PureSide { side, .. } => Self::PureSide { side, lo, hi },
            Self::FilteredSide { side, .. } => Self::FilteredSide { side, lo, hi },
            Self::PureBoth { .. } => Self::PureBoth { lo, hi },
            Self::FilteredBoth { .. } => Self::FilteredBoth { lo, hi },
        }
    }
}

struct ShardBuckets {
    sides: [Buckets; 2],
    counts: [usize; 2],
}

impl ShardBuckets {
    fn new(scans: &[ScanKind]) -> Self {
        let mut expected = [0usize; 2];
        for &scan in scans {
            let len = scan.len() as usize;
            match scan {
                ScanKind::PureSide { side, .. } | ScanKind::FilteredSide { side, .. } => expected[side] += len,
                ScanKind::PureBoth { .. } | ScanKind::FilteredBoth { .. } => {
                    expected[0] += len / 2;
                    expected[1] += len / 2;
                }
            }
        }
        Self {
            sides: expected.map(Buckets::new),
            counts: [0, 0],
        }
    }

    #[inline]
    fn add_row(&mut self, side: usize, row: &rusqlite::Row<'_>, offset: usize, bytes_used: &mut usize) -> rusqlite::Result<bool> {
        let Some(f) = read_row_fields(row, offset)? else {
            return Ok(false);
        };
        if !push_bytes(&mut self.sides[side], bytes_used, f.size, Some(f.path), f.suffix, f.recording) {
            return Ok(false);
        }
        self.counts[side] += 1;
        Ok(true)
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[inline]
fn flush_budget(
    local_bytes: &[usize; 2],
    reported_bytes: &mut [usize; 2],
    abort: &AtomicBool,
    shared_bytes: &[AtomicUsize; 2],
) -> bool {
    if abort.load(Ordering::Relaxed) {
        return false;
    }
    for ((&local, reported), shared) in local_bytes.iter().zip(reported_bytes).zip(shared_bytes) {
        let delta = local - *reported;
        if delta > 0 {
            *reported = local;
            if shared.fetch_add(delta, Ordering::Relaxed) + delta > MAX_BYTES {
                abort.store(true, Ordering::Relaxed);
                return false;
            }
        }
    }
    true
}

fn run_scans(
    c: &rusqlite::Connection,
    scans: &[ScanKind],
    sources: [&str; 2],
    #[cfg(not(target_arch = "wasm32"))] abort: &AtomicBool,
    #[cfg(not(target_arch = "wasm32"))] shared_bytes: &[AtomicUsize; 2],
) -> rusqlite::Result<Option<ShardBuckets>> {
    let mut out = ShardBuckets::new(scans);
    let mut local_bytes = [0usize; 2];
    #[cfg(not(target_arch = "wasm32"))]
    let mut reported_bytes = [0usize; 2];
    #[cfg(not(target_arch = "wasm32"))]
    let mut iter = 0u32;
    let src_bytes = [sources[0].as_bytes(), sources[1].as_bytes()];

    macro_rules! tick_budget {
        () => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                iter = iter.wrapping_add(1);
                if iter & 255 == 0 && !flush_budget(&local_bytes, &mut reported_bytes, abort, shared_bytes) {
                    return Ok(None);
                }
            }
        };
    }
    macro_rules! fail_scan {
        () => {{
            #[cfg(not(target_arch = "wasm32"))]
            abort.store(true, Ordering::Relaxed);
            return Ok(None);
        }};
    }

    for &scan in scans {
        match scan {
            ScanKind::PureSide { side, lo, hi } => {
                let mut st = c.prepare_cached(
                    "SELECT size,path,suffix,music_brainz_id FROM items NOT INDEXED WHERE rowid BETWEEN ?1 AND ?2",
                )?;
                let mut rows = st.query(rusqlite::params![lo, hi])?;
                while let Some(row) = rows.next()? {
                    tick_budget!();
                    if !out.add_row(side, row, 0, &mut local_bytes[side])? {
                        fail_scan!();
                    }
                }
            }
            ScanKind::FilteredSide { side, lo, hi } => {
                let mut st = c.prepare_cached(
                    "SELECT size,path,suffix,music_brainz_id FROM items NOT INDEXED WHERE server=?1 AND kind=2 AND rowid BETWEEN ?2 AND ?3",
                )?;
                let mut rows = st.query(rusqlite::params![sources[side], lo, hi])?;
                while let Some(row) = rows.next()? {
                    tick_budget!();
                    if !out.add_row(side, row, 0, &mut local_bytes[side])? {
                        fail_scan!();
                    }
                }
            }
            ScanKind::PureBoth { lo, hi } => {
                let mut st = c.prepare_cached(
                    "SELECT server,size,path,suffix,music_brainz_id FROM items NOT INDEXED WHERE rowid BETWEEN ?1 AND ?2",
                )?;
                let mut rows = st.query(rusqlite::params![lo, hi])?;
                while let Some(row) = rows.next()? {
                    let side = match row.get_ref(0)? {
                        ValueRef::Text(s) if s == src_bytes[0] => 0,
                        ValueRef::Text(s) if s == src_bytes[1] => 1,
                        _ => fail_scan!(),
                    };
                    tick_budget!();
                    if !out.add_row(side, row, 1, &mut local_bytes[side])? {
                        fail_scan!();
                    }
                }
            }
            ScanKind::FilteredBoth { lo, hi } => {
                let mut st = c.prepare_cached(
                    "SELECT server,size,path,suffix,music_brainz_id FROM items NOT INDEXED WHERE rowid BETWEEN ?1 AND ?2 AND kind=2 AND server IN (?3,?4)",
                )?;
                let mut rows = st.query(rusqlite::params![lo, hi, sources[0], sources[1]])?;
                while let Some(row) = rows.next()? {
                    let side = match row.get_ref(0)? {
                        ValueRef::Text(s) if s == src_bytes[0] => 0,
                        ValueRef::Text(s) if s == src_bytes[1] => 1,
                        _ => continue,
                    };
                    tick_budget!();
                    if !out.add_row(side, row, 1, &mut local_bytes[side])? {
                        fail_scan!();
                    }
                }
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !flush_budget(&local_bytes, &mut reported_bytes, abort, shared_bytes) {
        return Ok(None);
    }
    Ok(Some(out))
}

/// Existing readers already have the schema and file mapped. Give each
/// newly opened reader a smaller slice to account for initialization.
#[cfg(any(not(target_arch = "wasm32"), test))]
fn split_scans(segments: &[ScanKind], workers: usize, warm: usize) -> Vec<Vec<ScanKind>> {
    let total: i64 = segments.iter().map(|s| s.len()).sum();
    if workers <= 1 || total <= 0 {
        return vec![segments.to_vec()];
    }
    let mut result = vec![Vec::new(); workers];
    let mut seg_idx = 0;
    let mut seg_pos = segments[0].range().0;
    let weight = (2 * workers + warm.min(workers)) as i64;
    let mut assigned = 0;
    for (w, slot) in result.iter_mut().enumerate() {
        let share = (2 * (w + 1) + warm.min(w + 1)) as i64;
        let end = (total * share + weight - 1) / weight;
        let mut need = end - assigned;
        assigned = end;
        while need > 0 && seg_idx < segments.len() {
            let seg = segments[seg_idx];
            let (_, seg_hi) = seg.range();
            let avail = seg_hi - seg_pos + 1;
            let take = avail.min(need);
            slot.push(seg.slice(seg_pos, seg_pos + (take - 1)));
            need -= take;
            if take == avail {
                seg_idx += 1;
                if seg_idx < segments.len() {
                    seg_pos = segments[seg_idx].range().0;
                }
            } else {
                seg_pos += take;
            }
        }
    }
    result
}

fn plan_both_dense(n: u32, a: (u32, i64, i64), b: (u32, i64, i64)) -> Option<Vec<ScanKind>> {
    let n64 = i64::from(n);
    let (_, lo_a, hi_a) = a;
    let (_, lo_b, hi_b) = b;
    if lo_a <= 0 || lo_b <= 0 || lo_a > hi_a || lo_b > hi_b {
        return None;
    }
    let pure_a = hi_a.saturating_sub(lo_a).saturating_add(1) == n64;
    let pure_b = hi_b.saturating_sub(lo_b).saturating_add(1) == n64;
    // Disjoint dense ranges: each side can be scanned directly without reading `server`.
    if hi_a < lo_b || hi_b < lo_a {
        let dense_a = hi_a.saturating_sub(lo_a) < n64 * 2;
        let dense_b = hi_b.saturating_sub(lo_b) < n64 * 2;
        if dense_a && dense_b {
            let seg_a = if pure_a {
                ScanKind::PureSide { side: 0, lo: lo_a, hi: hi_a }
            } else {
                ScanKind::FilteredSide { side: 0, lo: lo_a, hi: hi_a }
            };
            let seg_b = if pure_b {
                ScanKind::PureSide { side: 1, lo: lo_b, hi: hi_b }
            } else {
                ScanKind::FilteredSide { side: 1, lo: lo_b, hi: hi_b }
            };
            return Some(if lo_a < lo_b { vec![seg_a, seg_b] } else { vec![seg_b, seg_a] });
        }
        return None;
    }
    // Overlapping ranges: a single combined pass avoids scanning shared pages twice.
    let union_lo = lo_a.min(lo_b);
    let union_hi = hi_a.max(hi_b);
    let union_span = union_hi.saturating_sub(union_lo).saturating_add(1);
    if union_span <= n64 * 4 {
        if union_span == n64 * 2 {
            // Every rowid in [union_lo, union_hi] belongs to `a` or `b` (kind=2);
            // non-overlapping prefix/suffix slices belong strictly to one side.
            let mut segs = Vec::with_capacity(3);
            let mid_lo = lo_a.max(lo_b);
            let mid_hi = hi_a.min(hi_b);
            if lo_a < lo_b {
                segs.push(ScanKind::PureSide { side: 0, lo: lo_a, hi: lo_b - 1 });
            } else if lo_b < lo_a {
                segs.push(ScanKind::PureSide { side: 1, lo: lo_b, hi: lo_a - 1 });
            }
            segs.push(ScanKind::PureBoth { lo: mid_lo, hi: mid_hi });
            if hi_a > hi_b {
                segs.push(ScanKind::PureSide { side: 0, lo: hi_b + 1, hi: hi_a });
            } else if hi_b > hi_a {
                segs.push(ScanKind::PureSide { side: 1, lo: hi_a + 1, hi: hi_b });
            }
            return Some(segs);
        }
        return Some(vec![ScanKind::FilteredBoth { lo: union_lo, hi: union_hi }]);
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
struct ReaderPool {
    dbs: Vec<Arc<parking_lot::Mutex<rusqlite::Connection>>>,
    wal_path: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
fn reader_pool(core: &Core, left: &str, right: &str) -> ReaderPool {
    let mut dbs = vec![core.db.clone()];
    let wal_path = {
        let c = core.db.lock();
        let wal = c
            .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .map(|m| m.eq_ignore_ascii_case("wal"))
            .unwrap_or(false);
        wal.then(|| c.path().filter(|p| !p.is_empty()).map(str::to_string)).flatten()
    };
    if let Some(main_path) = wal_path.as_deref() {
        for source in [left, right] {
            if let Some(client) = core.source(source) {
                let db = client.core.db.clone();
                if !dbs.iter().any(|d| Arc::ptr_eq(d, &db)) && db.lock().path() == Some(main_path) {
                    dbs.push(db);
                }
            }
        }
    }
    ReaderPool { dbs, wal_path }
}

#[cfg(not(target_arch = "wasm32"))]
fn open_wal_reader(path: &str) -> rusqlite::Result<rusqlite::Connection> {
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let c = rusqlite::Connection::open_with_flags(path, flags)?;
    c.execute_batch("PRAGMA mmap_size=268435456; PRAGMA query_only=ON;")?;
    Ok(c)
}

fn query_bounds(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<(u32, i64, i64)> {
    c.query_row(
        "SELECT count(*), coalesce(min(rowid),0), coalesce(max(rowid),0) FROM items WHERE server=?1 AND kind=2",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
}

// Keep the caller busy as one worker. If a thread cannot start or any
// partition fails, never publish an unverified match.
#[cfg(not(target_arch = "wasm32"))]
fn run_workers<T: Send>(workers: usize, work: impl Fn(usize) -> T + Sync) -> Option<Vec<T>> {
    std::thread::scope(|scope| {
        let work = &work;
        let handles: Vec<_> = (1..workers).map(|w| std::thread::Builder::new().spawn_scoped(scope, move || work(w))).collect();
        let mut results = Vec::with_capacity(workers);
        results.push(work(0));
        for handle in handles {
            if let Some(result) = handle.ok().and_then(|h| h.join().ok()) {
                results.push(result);
            }
        }
        (results.len() == workers).then_some(results)
    })
}

fn check_buckets(workers: usize, check: impl Fn(std::ops::Range<usize>) -> bool + Sync) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if workers > 1 {
        let chunk = BUCKETS.div_ceil(workers);
        return run_workers(workers, |w| check(w * chunk..((w + 1) * chunk).min(BUCKETS)))
            .is_some_and(|results| results.into_iter().all(|ok| ok));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = workers;
    check(0..BUCKETS)
}

fn match_parts(left: &[&Buckets], right: &[&Buckets], workers: usize) -> bool {
    check_buckets(workers, |range| {
        let mut table = Vec::new();
        range.into_iter().all(|b| match_bucket_parts(left, right, b, &mut table))
    })
}

fn match_shards(shards: &[ShardBuckets], expected: Option<u32>) -> Option<u32> {
    let count: usize = shards.iter().map(|s| s.counts[0]).sum();
    if count == 0 || expected.is_some_and(|n| n as usize != count) || count != shards.iter().map(|s| s.counts[1]).sum::<usize>() {
        return None;
    }
    let left: Vec<_> = shards.iter().map(|s| &s.sides[0]).collect();
    let right: Vec<_> = shards.iter().map(|s| &s.sides[1]).collect();
    match_parts(&left, &right, shards.len()).then_some(count as u32)
}

#[cfg(not(target_arch = "wasm32"))]
fn scan_and_match_segments(
    pool: &ReaderPool,
    segments: &[ScanKind],
    sources: [&str; 2],
    expected: Option<u32>,
) -> rusqlite::Result<Option<u32>> {
    let total_rows: i64 = segments.iter().map(|s| s.len()).sum();
    let warm = pool.dbs.len();
    let workers = if pool.wal_path.is_none() || total_rows < i64::from(PARALLEL_THRESHOLD) * 2 {
        1
    } else {
        // Reuse existing connections first. Limit concurrent schema loading
        // when a large library warrants extra read-only connections.
        let available = std::thread::available_parallelism().map(usize::from).unwrap_or(1);
        (total_rows as usize / 16_384).max(warm).min(6).min(available)
    };
    let slices = split_scans(segments, workers, warm);
    let abort = AtomicBool::new(false);
    let shared_bytes = [AtomicUsize::new(0), AtomicUsize::new(0)];
    let Some(results) = run_workers(workers, |w| {
        if w < warm {
            let c = pool.dbs[w].lock();
            run_scans(&c, &slices[w], sources, &abort, &shared_bytes)
        } else {
            // Extra readers are optional. If the OS cannot open another
            // handle, finish this slice on an existing connection.
            if let Some(c) = pool.wal_path.as_deref().and_then(|path| open_wal_reader(path).ok()) {
                return run_scans(&c, &slices[w], sources, &abort, &shared_bytes);
            }
            run_scans(&pool.dbs[w % warm].lock(), &slices[w], sources, &abort, &shared_bytes)
        }
    }) else {
        return Ok(None);
    };
    let mut shards = Vec::with_capacity(results.len());
    for res in results {
        let Some(shard) = res? else { return Ok(None) };
        shards.push(shard);
    }
    Ok(match_shards(&shards, expected))
}

/// Compare outside SQLite's write transaction. The caller must recheck both
/// revisions inside the transaction before publishing the result.
pub(super) fn matched(core: &Core, members: &[CopyMember]) -> rusqlite::Result<Option<u32>> {
    let [a, b] = members else { return Ok(None) };
    let (Some(left), Some(right)) = (&a.source, &b.source) else { return Ok(None) };
    let take = |source: &str, member: &CopyMember| {
        let client = core.source(source)?;
        let files = client.core.import_files.lock().take()?;
        (files.revision.is_some() && files.revision == member.revision).then_some(files)
    };
    let mut first = take(left, a);
    let mut second = take(right, b);
    if first.is_some() && second.is_some() {
        return Ok(first.zip(second).and_then(|(l, r)| l.pairs(&r)));
    }

    let known = |member: &CopyMember, cached: &Option<ImportFiles>| match cached {
        Some(files) => Some((files.count as u32, 0, 0)),
        None => member.revision.as_ref().and_then(db::SongRevision::bounds),
    };
    let mut ba = known(a, &first);
    let mut bb = known(b, &second);

    #[cfg(not(target_arch = "wasm32"))]
    let pool = reader_pool(core, left, right);

    // Legacy indexes without SONG_REVISION: avoid scanning two full secondary indexes
    // just to compute counts when the items table's rowid span is compact enough for one pass.
    if first.is_none() && second.is_none() && ba.is_none() && bb.is_none() {
        let (lo, hi): (i64, i64) = core.db.lock().query_row(
            "SELECT coalesce((SELECT min(rowid) FROM items),0), coalesce((SELECT max(rowid) FROM items),0)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if lo > 0 && hi >= lo && hi - lo < 500_000 {
            let segments = [ScanKind::FilteredBoth { lo, hi }];
            let sources = [left.as_str(), right.as_str()];
            #[cfg(not(target_arch = "wasm32"))]
            return scan_and_match_segments(&pool, &segments, sources, None);
            #[cfg(target_arch = "wasm32")]
            {
                let c = core.db.lock();
                let Some(shard) = run_scans(&c, &segments, sources)? else { return Ok(None) };
                return Ok(match_shards(&[shard], None));
            }
        }
    }

    if ba.is_none() || bb.is_none() {
        #[cfg(not(target_arch = "wasm32"))]
        if ba.is_none() && bb.is_none() && pool.dbs.len() >= 2 {
            let sources = [left, right];
            let Some(results) = run_workers(2, |w| query_bounds(&pool.dbs[w].lock(), sources[w])) else { return Ok(None) };
            let mut results = results.into_iter();
            let (Some(ra), Some(rb)) = (results.next(), results.next()) else { return Ok(None) };
            ba = Some(ra?);
            bb = Some(rb?);
        }
        if ba.is_none() || bb.is_none() {
            let c = core.db.lock();
            if ba.is_none() {
                ba = Some(query_bounds(&c, left)?);
            }
            if bb.is_none() {
                bb = Some(query_bounds(&c, right)?);
            }
        }
    }

    let (ba, bb) = (ba.unwrap(), bb.unwrap());
    if ba.0 == 0 || ba.0 != bb.0 || ba.0 as usize > MAX_BYTES / std::mem::size_of::<Key>() {
        return Ok(None);
    }

    // Fast path when both sides must be read from SQLite and their rowids are dense.
    if first.is_none() && second.is_none() {
        if let Some(segments) = plan_both_dense(ba.0, ba, bb) {
            let sources = [left.as_str(), right.as_str()];
            #[cfg(not(target_arch = "wasm32"))]
            return scan_and_match_segments(&pool, &segments, sources, Some(ba.0));
            #[cfg(target_arch = "wasm32")]
            {
                let c = core.db.lock();
                let Some(shard) = run_scans(&c, &segments, sources)? else { return Ok(None) };
                return Ok(match_shards(&[shard], Some(ba.0)));
            }
        }
        // Sparse fallback: read both sides concurrently when two connections are available.
        #[cfg(not(target_arch = "wasm32"))]
        if ba.0 >= PARALLEL_THRESHOLD && pool.dbs.len() >= 2 {
            let sources = [left, right];
            let bounds = [ba, bb];
            let Some(results) = run_workers(2, |w| ImportFiles::load(&pool.dbs[w].lock(), sources[w], bounds[w])) else { return Ok(None) };
            let mut results = results.into_iter();
            let (Some(ra), Some(rb)) = (results.next(), results.next()) else { return Ok(None) };
            first = ra?;
            second = rb?;
            return Ok(first.zip(second).and_then(|(l, r)| l.pairs(&r)));
        }
    }

    let c = core.db.lock();
    if first.is_none() {
        first = ImportFiles::load(&c, left, ba)?;
    }
    if first.is_some() && second.is_none() {
        second = ImportFiles::load(&c, right, bb)?;
    }
    drop(c);
    Ok(first.zip(second).and_then(|(l, r)| l.pairs(&r)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_unique_file_on_both_sides_can_skip_scoring() {
        let mut songs = ImportFiles::default();
        let mut files = ImportFiles::default();
        assert!(songs.add(100, Some("A/01.flac"), "flac", Some(" ABC ")));
        assert!(songs.add(100, Some("B/愛.flac"), "flac", None));
        assert!(files.add(100, Some("/mnt/B/愛.flac"), "FLAC", Some("unknown")));
        assert!(files.add(100, Some(r"C:\Music\A\01.flac"), "flac", Some("abc")));
        assert_eq!(songs.pairs(&files), Some(2));

        let mut conflicting = ImportFiles::default();
        assert!(conflicting.add(100, Some("01.flac"), "flac", Some("different")));
        assert!(conflicting.add(100, Some("愛.flac"), "flac", None));
        assert_eq!(songs.pairs(&conflicting), None);

        assert!(songs.add(100, Some("C/01.flac"), "flac", None));
        assert!(files.add(100, Some("backup/01.flac"), "flac", None));
        assert_eq!(songs.pairs(&files), None);
        assert!(!files.add(0, Some("01.flac"), "flac", None));
        assert!(!files.add(42, Some("/"), "flac", None));
        assert!(!files.add(42, None, "flac", None));
    }

    #[test]
    fn bucketed_pairs_checks_exact_equality_on_shuffled_sets() {
        let n = 5_000usize;
        let mut a = ImportFiles::default();
        let mut b = ImportFiles::default();
        for pos in 0..n {
            let i = (pos * 7919) % n;
            let j = (pos * 997) % n;
            assert!(a.add(1_000 + (i / 2) as u64, Some(&format!("Music/{i}.flac")), "flac", i.is_multiple_of(7).then_some(" ID-1 ")));
            assert!(b.add(1_000 + (j / 2) as u64, Some(&format!("/disk/lib/{j}.flac")), "FLAC", j.is_multiple_of(7).then_some("id-1")));
        }
        assert_eq!(a.pairs(&b), Some(n as u32));

        // Flip one recording ID on the matching entry: must reject even when size & name match.
        let mut bad_id = ImportFiles::default();
        for pos in 0..n {
            let j = (pos * 997) % n;
            let mbid = if j == 0 { Some("id-2") } else { j.is_multiple_of(7).then_some("id-1") };
            assert!(bad_id.add(1_000 + (j / 2) as u64, Some(&format!("/disk/lib/{j}.flac")), "FLAC", mbid));
        }
        assert_eq!(a.pairs(&bad_id), None);
    }

    #[test]
    fn hash_collisions_still_require_exact_file_and_size_match() {
        // A collision must still compare the complete file key and reject
        // repeated keys even when they came from separate worker buffers.
        let key = |size, name: &[u8]| {
            let mut out = Buckets::default();
            out.push_hashed(size, 42, name, b"flac", b"");
            out
        };
        let a = key(100, b"01.flac");
        let b = key(100, b"02.flac");
        let mut table = Vec::new();
        let mut matches = |left: &[&Buckets], right: &[&Buckets]| match_bucket_parts(left, right, bucket_of(42), &mut table);
        assert!(matches(&[&a, &b], &[&b, &a]));
        assert!(!matches(&[&a, &b], &[&a, &key(100, b"03.flac")]));
        assert!(!matches(&[&a, &b], &[&a, &key(101, b"02.flac")]));
        assert!(!matches(&[&a, &a], &[&a, &a]));
        assert!(!matches(&[&a, &b], &[&b, &b]));
    }

    #[test]
    fn suffixes_match_case_insensitively_across_sides() {
        let long = "x".repeat(255);
        let mut a = ImportFiles::default();
        let mut b = ImportFiles::default();
        assert!(a.add(100, Some("A/01.dsf"), "dsf", None));
        assert!(a.add(200, Some("A/02.wv"), "WV", None));
        assert!(b.add(200, Some("/mnt/02.wv"), "wv", None));
        assert!(b.add(100, Some("/mnt/01.dsf"), "DSF", None));
        assert_eq!(a.pairs(&b), Some(2));

        let mut wrong = ImportFiles::default();
        assert!(wrong.add(100, Some("/mnt/01.dsf"), "ape", None));
        assert!(wrong.add(200, Some("/mnt/02.wv"), "wv", None));
        assert_eq!(a.pairs(&wrong), None);
        let mut long_files = ImportFiles::default();
        assert!(long_files.add(1, Some("A/music"), &long, None));
        assert!(long_files.add(2, Some("A/file"), "FLAC", None));
        let mut other = ImportFiles::default();
        assert!(other.add(1, Some("B/music"), &long.to_uppercase(), None));
        assert!(other.add(2, Some("B/file"), "flac", None));
        assert_eq!(long_files.pairs(&other), Some(2));
        let mut wrong = ImportFiles::default();
        assert!(wrong.add(1, Some("B/music"), &"y".repeat(255), None));
        assert!(wrong.add(2, Some("B/file"), "flac", None));
        assert_eq!(long_files.pairs(&wrong), None);
        assert!(!long_files.add(2, Some("A/file"), "bad\0suffix", None));
    }

    #[test]
    fn dense_plan_and_split_cover_all_rowids_without_overlap() {
        let disjoint = plan_both_dense(10, (10, 1, 10), (10, 11, 20)).unwrap();
        assert_eq!(
            disjoint,
            vec![
                ScanKind::PureSide { side: 0, lo: 1, hi: 10 },
                ScanKind::PureSide { side: 1, lo: 11, hi: 20 },
            ]
        );
        for (workers, warm) in [(1, 3), (2, 3), (3, 3), (6, 3), (8, 1)] {
            let parts = split_scans(&disjoint, workers, warm);
            assert_eq!(parts.len(), workers);
            let covered: Vec<i64> = parts.into_iter().flatten().flat_map(|s| {
                let (lo, hi) = s.range();
                lo..=hi
            }).collect();
            assert_eq!(covered, (1..=20).collect::<Vec<_>>());
        }

        let overlap = plan_both_dense(10, (10, 1, 19), (10, 11, 20)).unwrap();
        assert_eq!(
            overlap,
            vec![
                ScanKind::PureSide { side: 0, lo: 1, hi: 10 },
                ScanKind::PureBoth { lo: 11, hi: 19 },
                ScanKind::PureSide { side: 1, lo: 20, hi: 20 },
            ]
        );

        let mixed = plan_both_dense(10, (10, 1, 25), (10, 5, 30)).unwrap();
        assert_eq!(mixed, vec![ScanKind::FilteredBoth { lo: 1, hi: 30 }]);
        assert!(plan_both_dense(10, (10, 1, 100), (10, 2, 101)).is_none());
    }

    #[test]
    fn matched_handles_interleaved_mixed_kinds_and_legacy_revisions() {
        use nori_testdir::TempDir;
        use crate::client::tests::Fake;
        use crate::settings::{SavedServer, ServerKind};
        use crate::{Album, Artist};

        let dir = TempDir::new("import-matched-mixed");
        let db_path = dir.join("nori.db").to_string_lossy().into_owned();
        let wire = Arc::new(Fake::default());
        let core = Core::new(db_path.clone(), "g".into(), Arc::default()).unwrap();
        let kinds = crate::providers::Kinds::builtin();
        kinds.set_files(Arc::new(nori_local::Disk::folders()));
        core.use_kinds(kinds);
        core.configure_profile(SavedServer { id: "g".into(), kind: ServerKind::Group, members: vec!["nd".into(), "local".into()], ..Default::default() }).unwrap();
        let nd = core.clone().open_source(db_path.clone(), SavedServer { id: "nd".into(), url: "http://nd".into(), user: "u".into(), password: "p".into(), ..Default::default() }, wire.clone(), crate::covers::CoverNet::new()).unwrap();
        let local = core.clone().open_source(db_path.clone(), SavedServer { id: "local".into(), kind: ServerKind::Local, ..Default::default() }, wire.clone(), crate::covers::CoverNet::new()).unwrap();
        let mut other = db::open(&db_path, "other").unwrap();

        let n = 2_500usize;
        let mk = |src: &str, i: usize, root: &str| Song {
            id: format!("{src}-{i}"),
            title: format!("T{i}"),
            artist: "Ann".into(),
            album: "Al".into(),
            suffix: if src == "nd" { "flac".into() } else { "FLAC".into() },
            size: 50_000 + (i / 2) as u64,
            path: Some(format!("{root}/{i}.flac")),
            duration: 10,
            ..Default::default()
        };
        // Interleave nd, local, non-song rows, and a third server to exercise FilteredBoth.
        let artist = Artist { id: "ar1".into(), name: "Ann".into(), ..Default::default() };
        let album = Album { id: "al1".into(), name: "Al".into(), artist: "Ann".into(), ..Default::default() };
        for chunk in 0..5 {
            let from = chunk * 500;
            let to = from + 500;
            let nd_songs: Vec<_> = (from..to).map(|i| mk("nd", i, "Music/A")).collect();
            let loc_songs: Vec<_> = (from..to).map(|pos| mk("local", (pos * 997) % n, "/mnt/A")).collect();
            db::index(&mut nd.core.db.lock(), std::slice::from_ref(&artist), std::slice::from_ref(&album), &nd_songs).unwrap();
            db::index(&mut other, &[], &[], &[mk("other", chunk, "Other")]).unwrap();
            db::index(&mut local.core.db.lock(), &[], &[], &loc_songs).unwrap();
        }

        let load_members = || {
            let mut m = vec![
                CopyMember { source: Some("nd".into()), device: false, revision: None },
                CopyMember { source: Some("local".into()), device: true, revision: None },
            ];
            db::items::copy_revisions(&core.db.lock(), &mut m).unwrap();
            m
        };
        // With known song bounds.
        assert_eq!(matched(&core, &load_members()).unwrap(), Some(n as u32));

        // Legacy fallback without SONG_REVISION.
        db::kv_delete(&nd.core.db.lock(), db::SONG_REVISION).unwrap();
        db::kv_delete(&local.core.db.lock(), db::SONG_REVISION).unwrap();
        assert_eq!(matched(&core, &load_members()).unwrap(), Some(n as u32));

        // A single size=0 row must reject the fast path.
        core.db.lock().execute("UPDATE items SET size=0 WHERE server='local' AND id='local-0'", []).unwrap();
        assert_eq!(matched(&core, &load_members()).unwrap(), None);
    }
}
