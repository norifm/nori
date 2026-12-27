//! A local profile's files in a browser: those of the folder the page had picked, handed to this worker
//! as `File`s (the page walks the folder, from its handle or an `<input webkitdirectory>`), read here
//! through `FileReaderSync`, which a Dedicated Worker may block on. A picture file's cover is a blob address;
//! one inside a music file is only named ([`HELD`]), and read once the page draws it.
//!
//! Each local profile is a folder of its own, kept by the profile's id for the visit: a group may hold
//! several, and switching away and back finds it still handed. Each profile reads through its own folder
//! ([`WebFolder`]), at the paths in that folder its index has always kept.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;

use js_sys::{Reflect, Uint8Array};
use nori_core::local::{FileKind, Files, FoundFile, MediaSource, MusicPlace};
use nori_tasks::OneThread;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Blob, File, FileReaderSync, Url};

/// What the address of a cover inside a music file starts with, the profile's id and the file's path after
/// it: a list names hundreds, and each is a file to open.
const HELD: &str = "nori-file://";

/// A folder as the page handed it: its files by their path in it, and the blob address of each picture file
/// asked for, by its path.
#[derive(Default)]
struct Folder {
    files: HashMap<String, (FoundFile, File)>,
    covers: HashMap<String, String>,
}

impl Folder {
    /// Lets its cover addresses go.
    fn let_go(self) {
        for (_, url) in self.covers {
            let _ = Url::revoke_object_url(&url);
        }
    }
}

/// The folders handed this visit, by the local profile each is.
type Handed = Arc<OneThread<RefCell<HashMap<String, Folder>>>>;

/// The browser's music: the folders picked, as the page handed them, each its profile's alone
/// ([`Files::of_profile`]). Its place is the device's, as a phone's is: there is nothing to type, the
/// folder is picked.
pub struct WebFiles(Handed);

impl Default for WebFiles {
    fn default() -> Self {
        WebFiles(Arc::new(OneThread(RefCell::default())))
    }
}

impl WebFiles {
    /// The files of profile `id`'s folder, `[{ path, size, modified, file }]` (`modified` in Unix ms), in
    /// place of those handed before for it; those a scan leaves out are not kept.
    pub fn hand(&self, id: String, list: &js_sys::Array) -> Result<(), JsValue> {
        let mut files = HashMap::new();
        for item in list.iter() {
            let get = |key: &str| Reflect::get(&item, &JsValue::from_str(key));
            let path = get("path")?.as_string().ok_or("a file without its path")?;
            if nori_core::local::kind_of(&path).is_none() {
                continue;
            }
            let size = get("size")?.as_f64().unwrap_or(0.0) as u64;
            let modified_ms = get("modified")?.as_f64().unwrap_or(0.0) as i64;
            let file: File = get("file")?.dyn_into()?;
            files.insert(path.clone(), (FoundFile { path, size, modified_ms }, file));
        }
        if let Some(was) = self.0.borrow_mut().insert(id, Folder { files, covers: HashMap::new() }) {
            was.let_go();
        }
        Ok(())
    }

    /// The picture the music file at cover address `address` ([`HELD`]) holds; None for another address, a
    /// file no longer there or one without a picture.
    pub fn picture(&self, address: &str) -> Option<Vec<u8>> {
        let (id, path) = address.strip_prefix(HELD)?.split_once('/')?;
        let source = WebFolder { handed: self.0.clone(), id: id.into() }.open(path).ok()?;
        nori_core::local::tags::picture(source, &nori_core::local::extension(path))
    }

    /// Whether profile `id`'s folder's files are handed.
    pub fn handed(&self, id: &str) -> bool {
        self.0.borrow().contains_key(id)
    }
}

impl Files for WebFiles {
    fn place(&self) -> MusicPlace {
        MusicPlace::Device
    }

    /// Nothing but through a profile's own folder ([`WebFolder`]).
    fn list(&self, _: &[String]) -> Option<Vec<FoundFile>> {
        None
    }

    fn open(&self, _: &str) -> io::Result<Box<dyn MediaSource>> {
        Err(unhanded())
    }

    fn cover_address(&self, _: &str) -> String {
        String::new()
    }

    /// Profile `id`'s folder, seen alone.
    fn of_profile(&self, id: &str) -> Option<Arc<dyn Files>> {
        Some(Arc::new(WebFolder { handed: self.0.clone(), id: id.to_string() }))
    }
}

/// One local profile's folder, at the paths in it: what it lists, opens and shows covers of, nothing of
/// another's. Until the page hands it this visit it lists nothing (a scan of it keeps what it has) and
/// opens nothing.
struct WebFolder {
    handed: Handed,
    id: String,
}

impl WebFolder {
    fn file(&self, path: &str) -> io::Result<File> {
        let handed = self.handed.borrow();
        let folder = handed.get(&self.id).ok_or_else(unhanded)?;
        let found = folder.files.get(path).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "This track is missing from the chosen music folder"));
        Ok(found?.1.clone())
    }
}

fn unhanded() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "Allow nori to read your music folder again")
}

impl Files for WebFolder {
    fn place(&self) -> MusicPlace {
        MusicPlace::Device
    }

    fn list(&self, _: &[String]) -> Option<Vec<FoundFile>> {
        Some(self.handed.borrow().get(&self.id)?.files.values().map(|(f, _)| f.clone()).collect())
    }

    fn is_file(&self, path: &str) -> bool {
        self.handed.borrow().get(&self.id).is_some_and(|folder| folder.files.contains_key(path))
    }

    fn open(&self, path: &str) -> io::Result<Box<dyn MediaSource>> {
        let file = self.file(path)?;
        let reader = FileReaderSync::new().map_err(js_error)?;
        Ok(Box::new(BlobSource { len: file.size() as u64, blob: OneThread(file.into()), reader: OneThread(reader), pos: 0 }))
    }

    /// A picture file's own blob address, or the name of the picture a music file holds; empty without one.
    fn cover_address(&self, cover: &str) -> String {
        if nori_core::local::kind_of(cover) != Some(FileKind::Picture) {
            return if self.file(cover).is_ok() { format!("{HELD}{}/{cover}", self.id) } else { String::new() };
        }
        if let Some(url) = self.handed.borrow().get(&self.id).and_then(|f| f.covers.get(cover)) {
            return url.clone();
        }
        let Some(url) = self.file(cover).ok().and_then(|f| Url::create_object_url_with_blob(&f).ok()) else { return String::new() };
        match self.handed.borrow_mut().get_mut(&self.id) {
            Some(folder) => {
                folder.covers.insert(cover.to_string(), url.clone());
            }
            // Its folder went meanwhile: nothing keeps the address.
            None => {
                let _ = Url::revoke_object_url(&url);
                return String::new();
            }
        }
        url
    }
}

fn js_error(_: JsValue) -> io::Error {
    io::Error::other("The browser could not read the local music file")
}

/// A file read a slice at a time.
struct BlobSource {
    blob: OneThread<Blob>,
    reader: OneThread<FileReaderSync>,
    pos: u64,
    len: u64,
}

impl Read for BlobSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let end = (self.pos + buf.len() as u64).min(self.len);
        if end <= self.pos {
            return Ok(0);
        }
        let part = self.blob.slice_with_f64_and_f64(self.pos as f64, end as f64).map_err(js_error)?;
        let bytes = Uint8Array::new(&self.reader.read_as_array_buffer(&part).map_err(js_error)?.into());
        let n = bytes.length() as usize;
        bytes.copy_to(&mut buf[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for BlobSource {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = pos.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "before the start"))?;
        Ok(self.pos)
    }
}

impl MediaSource for BlobSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}
