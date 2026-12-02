//! A damaged database file's rows read straight from its pages, as SQLite's file format lays them out
//! (sqlite.org/fileformat2.html), with the newest committed pages of its write-ahead log over them. A
//! page that doesn't read as a b-tree page is skipped with the rows on it; every other page still gives
//! its rows.

use std::collections::{HashMap, HashSet};

use rusqlite::types::Value;

use crate::repair::Files;

/// The pages of a database file and its write-ahead log.
struct Pages<'a> {
    files: &'a dyn Files,
    db: String,
    wal: String,
    size: usize,
    /// The page size less the bytes each page keeps at its end for extensions.
    usable: usize,
    /// By page number: where the newest committed image of it starts in the log.
    logged: HashMap<u32, u64>,
}

const MAGIC: &[u8; 16] = b"SQLite format 3\0";
const PAGE_SIZE: usize = 4096;
/// Every page size SQLite writes, smallest first.
const SIZES: [usize; 8] = [512, 1024, 2048, 4096, 8192, 16384, 32768, 65536];

impl<'a> Pages<'a> {
    fn open(files: &'a dyn Files, db: &str) -> Pages<'a> {
        let mut head = [0u8; 100];
        let read = files.read_at(db, 0, &mut head).unwrap_or(0);
        let headed = read == head.len() && &head[..16] == MAGIC;
        let wal = format!("{db}-wal");
        let (wal_size, logged) = log(files, &wal);
        let known = headed.then(|| page_size(u16::from_be_bytes([head[16], head[17]]) as u32)).flatten().or(wal_size);
        let logged = if wal_size.is_none_or(|w| Some(w) == known) { logged } else { HashMap::new() };
        let reserved = if headed { head[20] as usize } else { 0 };
        let mut pages = Pages { files, db: db.into(), wal, size: 0, usable: 0, logged };
        let size = known.unwrap_or_else(|| {
            // Neither the header nor a log says it: the size the schema reads whole in and finds the most
            // tables at, the smallest of those (a larger one still reads a schema that fits on page 1).
            let mut best = (PAGE_SIZE, (false, 0));
            for size in SIZES {
                pages.sized(size, 0);
                let read = pages.roots();
                if read > best.1 {
                    best = (size, read);
                }
            }
            best.0
        });
        pages.sized(size, reserved);
        pages
    }

    /// Whether the schema reads whole, and how many of its tables and indexes have a b-tree page at
    /// their root.
    fn roots(&self) -> (bool, usize) {
        let schema = walk(self, 1);
        let found = schema
            .rows
            .iter()
            .filter(|r| match (r.values.first(), r.values.get(3)) {
                (Some(Value::Text(kind)), Some(&Value::Integer(root))) if kind == "table" || kind == "index" => {
                    u32::try_from(root).ok().filter(|&n| n > 1).and_then(|n| self.page(n)).is_some_and(|p| matches!(p[0], 2 | 5 | 10 | 13))
                }
                _ => false,
            })
            .count();
        (!schema.damaged, found)
    }

    /// Pages of `size` bytes, `reserved` of them kept at each page's end.
    fn sized(&mut self, size: usize, reserved: usize) {
        self.size = size;
        self.usable = size.saturating_sub(reserved).max(480);
    }

    /// Page `n` (from 1), whole; None past the end of the file or where it can't be read.
    fn page(&self, n: u32) -> Option<Vec<u8>> {
        let (name, at) = match self.logged.get(&n) {
            Some(&at) => (&self.wal, at),
            None => (&self.db, (n.checked_sub(1)? as u64) * self.size as u64),
        };
        let mut page = vec![0u8; self.size];
        (self.files.read_at(name, at, &mut page).ok()? == self.size).then_some(page)
    }
}

/// Whether the file at `db` is cut off: shorter than its header says, with pages past its end that the
/// log beside it doesn't hold. A checkpoint the app died in leaves a short file whose log holds them all.
pub(crate) fn truncated(files: &dyn Files, db: &str) -> bool {
    let mut head = [0u8; 100];
    if files.read_at(db, 0, &mut head).ok() != Some(100) || &head[..16] != MAGIC {
        return false;
    }
    let word = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    // The page count holds while the change counter matches the one it was written with.
    let (Some(size), pages) = (page_size(u16::from_be_bytes([head[16], head[17]]) as u32), word(28)) else { return false };
    let holds = |page: u32| files.read_at(db, page as u64 * size as u64 - 1, &mut [0]).ok() == Some(1);
    if pages == 0 || word(24) != word(92) || holds(pages) {
        return false;
    }
    // The first page past the file's end: page 1 is there, the last is not.
    let (mut held, mut missing) = (1, pages);
    while missing - held > 1 {
        let middle = held + (missing - held) / 2;
        if holds(middle) {
            held = middle;
        } else {
            missing = middle;
        }
    }
    let (_, logged) = log(files, &format!("{db}-wal"));
    (missing..=pages).any(|page| !logged.contains_key(&page))
}

/// Whether the file at `db` begins with a database's header.
pub(crate) fn headed(files: &dyn Files, db: &str) -> bool {
    let mut head = [0u8; 16];
    files.read_at(db, 0, &mut head).ok() == Some(16) && &head == MAGIC
}

fn page_size(raw: u32) -> Option<usize> {
    match raw {
        1 => Some(65536),
        n if (512..=32768).contains(&n) && n.is_power_of_two() => Some(n as usize),
        _ => None,
    }
}

/// The write-ahead log `name`'s page size and, by page, where the newest committed image of it starts;
/// frames after the last commit, or past the first that doesn't check, are not the database's.
fn log(files: &dyn Files, name: &str) -> (Option<usize>, HashMap<u32, u64>) {
    let mut logged = HashMap::new();
    let mut head = [0u8; 32];
    if files.read_at(name, 0, &mut head).ok() != Some(32) {
        return (None, logged);
    }
    let word = |b: &[u8], at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let magic = word(&head, 0);
    let Some(size) = page_size(word(&head, 8)).filter(|_| magic & !1 == 0x377f_0682) else { return (None, logged) };
    let big = magic & 1 == 1;
    let mut sum = checksum(big, &head[..24], (0, 0));
    if sum != (word(&head, 24), word(&head, 28)) {
        return (None, logged);
    }
    let (salt1, salt2) = (word(&head, 16), word(&head, 20));
    let mut frame = vec![0u8; 24 + size];
    let mut pending = Vec::new();
    let mut at = 32u64;
    while files.read_at(name, at, &mut frame).ok() == Some(frame.len()) {
        if (word(&frame, 8), word(&frame, 12)) != (salt1, salt2) {
            break;
        }
        sum = checksum(big, &frame[24..], checksum(big, &frame[..8], sum));
        if sum != (word(&frame, 16), word(&frame, 20)) {
            break;
        }
        pending.push((word(&frame, 0), at + 24));
        if word(&frame, 4) != 0 {
            logged.extend(pending.drain(..));
        }
        at += frame.len() as u64;
    }
    (Some(size), logged)
}

/// The log's running checksum over `data`, its words in the order the log's magic number says.
fn checksum(big: bool, data: &[u8], (mut s0, mut s1): (u32, u32)) -> (u32, u32) {
    let word = |b: [u8; 4]| if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) };
    for w in data.as_chunks::<8>().0 {
        s0 = s0.wrapping_add(word([w[0], w[1], w[2], w[3]])).wrapping_add(s1);
        s1 = s1.wrapping_add(word([w[4], w[5], w[6], w[7]])).wrapping_add(s0);
    }
    (s0, s1)
}

/// A row as its record keeps it: a rowid table's rowid, and the values in the record's order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub rowid: Option<i64>,
    pub values: Vec<Value>,
}

/// The rows of one b-tree that still read.
#[derive(Debug, Default)]
pub(crate) struct Tree {
    pub rows: Vec<Row>,
    /// Some page or cell of it didn't read: rows are missing.
    pub damaged: bool,
    /// Its pages are an index's: a table WITHOUT ROWID, its key's columns first in each record.
    pub keyed: bool,
}

/// One table of the schema as the file keeps it.
#[derive(Debug)]
pub(crate) struct Table {
    pub name: String,
    pub sql: String,
    pub tree: Tree,
}

/// What reads of a database file.
#[derive(Debug, Default)]
pub(crate) struct Salvage {
    pub tables: Vec<Table>,
    /// Each index's table and `CREATE INDEX`, for the tables kept.
    pub indexes: Vec<(String, String)>,
    /// The schema itself is missing rows: tables may be missing whole.
    pub schema_damaged: bool,
}

/// Reads the tables of the database `db` that `keep` names, told every table the schema names, with
/// their rows.
pub(crate) fn read(files: &dyn Files, db: &str, keep: impl Fn(&str, &[String]) -> bool) -> Salvage {
    let pages = Pages::open(files, db);
    let schema = walk(&pages, 1);
    let mut out = Salvage { schema_damaged: schema.damaged, ..Salvage::default() };
    let named: Vec<String> = schema.rows.iter().filter_map(|r| match (r.values.first(), r.values.get(1)) {
        (Some(Value::Text(kind)), Some(Value::Text(name))) if kind == "table" => Some(name.clone()),
        _ => None,
    }).collect();
    for row in schema.rows {
        let text = |i: usize| match row.values.get(i) {
            Some(Value::Text(t)) => Some(t.clone()),
            _ => None,
        };
        let (Some(kind), Some(name), Some(table)) = (text(0), text(1), text(2)) else {
            out.schema_damaged = true;
            continue;
        };
        if !keep(&table, &named) {
            continue;
        }
        match (kind.as_str(), row.values.get(3), text(4)) {
            ("table", Some(&Value::Integer(root)), Some(sql)) if root > 0 => {
                let tree = u32::try_from(root).map_or_else(|_| Tree { damaged: true, ..Tree::default() }, |root| walk(&pages, root));
                out.tables.push(Table { name, sql, tree });
            }
            ("index", _, Some(sql)) => out.indexes.push((table, sql)),
            _ => {}
        }
    }
    out
}

/// The rows of the b-tree whose root is page `root`.
fn walk(pages: &Pages, root: u32) -> Tree {
    let mut tree = Tree::default();
    let mut seen = HashSet::new();
    let mut next = vec![root];
    let mut family = None;
    while let Some(n) = next.pop() {
        if !seen.insert(n) {
            tree.damaged = true;
            continue;
        }
        let Some(page) = pages.page(n) else {
            tree.damaged = true;
            continue;
        };
        let at = if n == 1 { 100 } else { 0 };
        let kind = page[at];
        // Table pages (5, 13) and index pages (2, 10) never mix in one tree.
        let keyed = matches!(kind, 2 | 10);
        if !matches!(kind, 2 | 5 | 10 | 13) || *family.get_or_insert(keyed) != keyed {
            tree.damaged = true;
            continue;
        }
        tree.keyed = keyed;
        if !cells(pages, &page, at, &mut tree, &mut next) {
            tree.damaged = true;
        }
    }
    tree
}

/// Reads the cells of b-tree page `page` (its header at `at`) into `tree`, and the children it points
/// to into `next`; false if some of it didn't read.
fn cells(pages: &Pages, page: &[u8], at: usize, tree: &mut Tree, next: &mut Vec<u32>) -> bool {
    let kind = page[at];
    let interior = matches!(kind, 2 | 5);
    let header = if interior { 12 } else { 8 };
    let u16_at = |i: usize| page.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize);
    let u32_at = |i: usize| page.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let Some(count) = u16_at(at + 3) else { return false };
    let pointers = at + header;
    if pointers + 2 * count > pages.usable {
        return false;
    }
    let mut whole = true;
    if interior {
        match u32_at(at + 8) {
            Some(right) if right > 0 => next.push(right),
            _ => whole = false,
        }
    }
    for i in 0..count {
        let Some(cell) = u16_at(pointers + 2 * i).filter(|&c| c >= pointers + 2 * count && c < pages.usable) else {
            whole = false;
            continue;
        };
        let read = match kind {
            5 => u32_at(cell).filter(|&c| c > 0).map(|child| next.push(child)),
            13 => table_row(pages, page, cell).map(|row| tree.rows.push(row)),
            _ => {
                let (child, cell) = if interior { (u32_at(cell).filter(|&c| c > 0), cell + 4) } else { (None, cell) };
                if interior {
                    match child {
                        Some(c) => next.push(c),
                        None => whole = false,
                    }
                }
                index_row(pages, page, cell).map(|row| tree.rows.push(row))
            }
        };
        whole &= read.is_some();
    }
    whole
}

fn table_row(pages: &Pages, page: &[u8], cell: usize) -> Option<Row> {
    let (size, a) = varint(page.get(cell..)?)?;
    let (rowid, b) = varint(page.get(cell + a..)?)?;
    let payload = payload(pages, page, cell + a + b, size, true)?;
    Some(Row { rowid: Some(rowid as i64), values: record(&payload)? })
}

fn index_row(pages: &Pages, page: &[u8], cell: usize) -> Option<Row> {
    let (size, a) = varint(page.get(cell..)?)?;
    let payload = payload(pages, page, cell + a, size, false)?;
    Some(Row { rowid: None, values: record(&payload)? })
}

/// A cell's payload of `size` bytes from `start`: what fits on the page, the rest along its overflow
/// pages.
fn payload(pages: &Pages, page: &[u8], start: usize, size: u64, table: bool) -> Option<Vec<u8>> {
    let u = pages.usable;
    let size = usize::try_from(size).ok()?;
    let most = if table { u - 35 } else { (u - 12) * 64 / 255 - 23 };
    if size <= most {
        return page.get(start..start + size).map(<[u8]>::to_vec);
    }
    let least = (u - 12) * 32 / 255 - 23;
    let k = least + (size - least) % (u - 4);
    let local = if k <= most { k } else { least };
    let mut out = page.get(start..start + local)?.to_vec();
    let mut over = u32::from_be_bytes(page.get(start + local..start + local + 4)?.try_into().ok()?);
    // A page met twice is a chain that loops: its bytes would fill whatever size the record says. Without
    // one, the payload grows by pages the file has, however large it says it is.
    let mut chain = HashSet::new();
    while out.len() < size {
        let next = pages.page(over).filter(|_| over > 0 && chain.insert(over))?;
        let take = (u - 4).min(size - out.len());
        out.extend_from_slice(next.get(4..4 + take)?);
        over = u32::from_be_bytes(next[..4].try_into().ok()?);
    }
    Some(out)
}

/// A record's values; None unless its header and body fill it exactly.
fn record(payload: &[u8]) -> Option<Vec<Value>> {
    let (header, mut at) = varint(payload)?;
    let header = usize::try_from(header).ok().filter(|&h| h >= at && h <= payload.len())?;
    let mut types = Vec::new();
    while at < header {
        let (t, n) = varint(payload.get(at..header)?)?;
        types.push(t);
        at += n;
    }
    let mut body = header;
    let mut values = Vec::with_capacity(types.len());
    for t in types {
        let int = |n: usize| -> Option<Value> {
            let b = payload.get(body..body + n)?;
            let v = b.iter().fold(if b[0] & 0x80 != 0 { -1i64 } else { 0 }, |v, &x| (v << 8) | x as i64);
            Some(Value::Integer(v))
        };
        let (value, len) = match t {
            0 => (Value::Null, 0),
            1..=4 => (int(t as usize)?, t as usize),
            5 => (int(6)?, 6),
            6 => (int(8)?, 8),
            7 => (Value::Real(f64::from_be_bytes(payload.get(body..body + 8)?.try_into().ok()?)), 8),
            8 => (Value::Integer(0), 0),
            9 => (Value::Integer(1), 0),
            10 | 11 => return None,
            n => {
                let len = usize::try_from((n - 12) / 2).ok()?;
                let bytes = payload.get(body..body.checked_add(len)?)?;
                let v = if n % 2 == 0 { Value::Blob(bytes.to_vec()) } else { Value::Text(String::from_utf8_lossy(bytes).into_owned()) };
                (v, len)
            }
        };
        values.push(value);
        body += len;
    }
    (body == payload.len()).then_some(values)
}

/// A varint: big-endian groups of seven bits, the ninth byte whole; and its length.
fn varint(b: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for i in 0..9 {
        let byte = *b.get(i)?;
        if i == 8 {
            return Some(((v << 8) | byte as u64, 9));
        }
        v = (v << 7) | (byte & 0x7f) as u64;
        if byte & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_read_as_sqlite_writes_them() {
        assert_eq!(varint(&[0x05]), Some((5, 1)));
        assert_eq!(varint(&[0x81, 0x00]), Some((128, 2)));
        assert_eq!(varint(&[0xff; 9]), Some((u64::MAX, 9)));
        assert_eq!(varint(&[0x81]), None);
    }

    #[test]
    fn a_record_reads_every_kind_of_value() {
        // header 6: types 1 (one byte), 7 (float), 9 (one), 0 (null), 19 (text of 3)
        let mut p = vec![6, 1, 7, 9, 0, 19, 0xfe];
        p.extend(1.5f64.to_be_bytes());
        p.extend(b"abc");
        assert_eq!(record(&p), Some(vec![Value::Integer(-2), Value::Real(1.5), Value::Integer(1), Value::Null, Value::Text("abc".into())]));
        p.push(0);
        assert_eq!(record(&p), None, "a body longer than its header says");
    }
}
