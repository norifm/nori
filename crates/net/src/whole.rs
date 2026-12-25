//! A song from a server that ignores `Range`, whole in a file of its own: read again and again in parts, it
//! comes once, and none of it is held in memory.

use crate::transport::{Exchange, FailureKind, HttpMethod, Transport, TransportError};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// What its files are called, however a run of nori ended while one came.
const NAMED: &str = ".whole-";
/// A file not written to for this long comes no more.
const LEFT: std::time::Duration = std::time::Duration::from_secs(3600);

pub struct Whole {
    file: File,
    pub len: u64,
    /// As its server says it.
    pub content_type: Option<String>,
}

impl Whole {
    /// `url`'s whole answer in a new file under `dir`; Err with an error's status where it answers with one.
    pub async fn fetch(transport: &dyn Transport, url: String, dir: &Path) -> Result<Result<Whole, u16>, TransportError> {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let at = Unnamed(dir.join(format!("{NAMED}{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed))));
        // No timeout of the whole: a long song takes its time, and one that stops coming ends by itself.
        let asked = Exchange { url, method: Some(HttpMethod::Get), to_file: Some(at.0.to_string_lossy().into_owned()), ..Default::default() };
        let r = transport.send(asked).await?;
        if !(200..300).contains(&r.status) {
            return Ok(Err(r.status));
        }
        let opened = File::open(&at.0).and_then(|file| Ok((file.metadata()?.len(), file)));
        let (len, file) = opened.map_err(|e| TransportError::Failed { kind: FailureKind::Io, detail: Some(e.to_string()) })?;
        let content_type = r.headers.into_iter().find(|h| h.name.eq_ignore_ascii_case("content-type")).map(|h| h.value);
        // Its name goes now, the file with its last reader.
        Ok(Ok(Whole { file, len, content_type }))
    }

    /// Its bytes from `from` to `to` (inclusive), or to its end when sooner.
    pub fn read(&mut self, from: u64, to: u64) -> std::io::Result<Vec<u8>> {
        self.file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        (&mut self.file).take((to + 1).saturating_sub(from)).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

/// Deletes the files a run of nori that was ended left under `dir`: none one still writes to.
pub fn sweep(dir: &Path) {
    let Ok(files) = std::fs::read_dir(dir) else { return };
    let named = files.flatten().filter(|f| f.file_name().to_str().is_some_and(|n| n.starts_with(NAMED)));
    for file in named {
        let written = file.metadata().and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok());
        if written.is_some_and(|ago| ago > LEFT) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// A file whose name is dropped with this: a future dropped halfway leaves none.
struct Unnamed(PathBuf);

impl Drop for Unnamed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
