//! The databases' files in the origin's private file system, as the repair of a damaged one reaches
//! them (`nori_db::repair`). The pool keeps whole files: one is read whole, once, and kept until
//! released. The user can't reach them: only the newest damaged copy is kept.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;

use nori_core::db::repair::Files;
use sqlite_wasm_vfs::sahpool::OpfsSAHPoolUtil;

pub(crate) struct Opfs {
    pool: OpfsSAHPoolUtil,
    read: RefCell<HashMap<String, Vec<u8>>>,
}

// SAFETY: the web's worker runs on one thread.
unsafe impl Send for Opfs {}
unsafe impl Sync for Opfs {}

impl Opfs {
    pub(crate) fn new(pool: OpfsSAHPoolUtil) -> Opfs {
        Opfs { pool, read: RefCell::default() }
    }
}

impl Files for Opfs {
    fn read_at(&self, name: &str, at: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut read = self.read.borrow_mut();
        if !read.contains_key(name) {
            let bytes = if self.exists(name) { self.pool.export_db(name).map_err(io::Error::other)? } else { Vec::new() };
            read.insert(name.into(), bytes);
        }
        let bytes = &read[name];
        let from = usize::try_from(at).map_or(bytes.len(), |a| a.min(bytes.len()));
        let n = buf.len().min(bytes.len() - from);
        buf[..n].copy_from_slice(&bytes[from..from + n]);
        Ok(n)
    }

    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.read.borrow_mut().clear();
        let bytes = self.pool.export_db(from).map_err(io::Error::other)?;
        self.pool.import_db_unchecked(to, &bytes).map_err(io::Error::other)?;
        self.pool.delete_db(from).map(drop).map_err(io::Error::other)
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        self.read.borrow_mut().remove(name);
        match self.exists(name) {
            true => self.pool.delete_db(name).map(drop).map_err(io::Error::other),
            false => Ok(()),
        }
    }

    fn exists(&self, name: &str) -> bool {
        self.pool.exists(name).unwrap_or(false)
    }

    fn beside(&self, _: &str) -> io::Result<Vec<String>> {
        Ok(self.pool.list())
    }

    fn reachable(&self) -> bool {
        false
    }

    fn release(&self) {
        self.read.borrow_mut().clear();
    }
}
