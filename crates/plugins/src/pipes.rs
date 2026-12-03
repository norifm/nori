//! Pipes for plugins: an app on this computer, by a name the manifest's `pipes` takes in and the user
//! allowed. On Windows a named pipe, `\\.\pipe\<name>`. On Linux and macOS a Unix stream socket of that
//! name in the folders other programs put theirs ([`folders`]), or in a Flatpak app's (`app/<id>/`) or a
//! Snap's (`snap.<name>/`) own folder there, where a sandboxed program (Discord's Flatpak) keeps it: only a
//! socket of this user's, in folders no other user can change, served by a program of this user's. None
//! on Android, where another app's socket is out of reach. Blocking, on the plugin's own thread; each wait
//! is bounded, and a plugin's pipes close at once when it stops ([`Open::close`]).
//!
//! What a pipe may reach is read at every connect, read and write from the record of the package in the
//! plugin's folder (`package::Record`), the one place a grant is kept: it holds only for the code of that
//! very package, and only while the plugin runs and hasn't stopped since its worker was made.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use wasmtime::component::Resource;

use crate::runtime::nori::plugin::pipes;
use crate::runtime::{types, Host};
use crate::sockets::{error, table, wait};

/// Whether a pipe opens on this platform.
pub(crate) const OPEN_HERE: bool = cfg!(not(target_os = "android"));

/// The most bytes one read returns, and one write takes.
const MOST_BYTES: u32 = 64 << 10;
/// The longest a connect or a read waits, whatever the plugin asks.
const MOST_WAIT: Duration = Duration::from_secs(30);
/// How long a write waits for the program to take its bytes.
const WRITE_WAIT: Duration = Duration::from_secs(10);
/// The most pipes one plugin holds open at once, over all its instances, those being opened among them.
const MOST_OPEN: usize = 8;

/// The pipes the plugins' instances hold open, and when each plugin last stopped.
#[derive(Default)]
pub(crate) struct Open {
    held: Mutex<Held>,
    /// Told whenever a place is let go or done closing: a stop waits on it for the opens it ended.
    settled: Condvar,
}

#[derive(Default)]
struct Held {
    /// The stops so far, of every plugin.
    stops: u64,
    /// Each plugin's last stop, as `stops` counted it: an instance whose worker was made before opens nothing.
    stopped: HashMap<String, u64>,
    /// Each pipe's place: counted against [`MOST_OPEN`] until its pipe is let go.
    open: Vec<Placed>,
    next: u64,
}

struct Placed {
    key: u64,
    /// Its plugin.
    id: String,
    /// The stops counted before the worker that opened it was made.
    made: u64,
    place: Place,
}

/// Where a pipe is in its life.
enum Place {
    Opening,
    Open(platform::Closer),
    /// Its plugin stopped while it was opening, or it is being closed: a stop waits until it is not.
    Ending,
    /// Closed; its pipe not let go yet, and no I/O on it goes on.
    Closed,
}

impl Open {
    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().expect("not poisoned")
    }

    /// The stops so far: a worker made from what is read after this opens nothing once its plugin stops.
    pub(crate) fn now(&self) -> u64 {
        self.held().stops
    }

    /// Plugin `id` stops: no instance of a worker made before opens a pipe again. The stop as counted, for
    /// [`Open::close`]; counted before another worker of the plugin can be made, which then opens pipes.
    pub(crate) fn stop(&self, id: &str) -> u64 {
        let mut held = self.held();
        held.stops += 1;
        let at = held.stops;
        held.stopped.insert(id.to_string(), at);
        at
    }

    /// The pipes that instances of plugin `id`'s workers made before stop `at` hold or are opening close,
    /// under any read or write waiting on one: every I/O on them, every open under way and every close
    /// another stop or a refusal began is over before this returns.
    pub(crate) fn close(&self, id: &str, at: u64) {
        let before = |p: &Placed| p.id == id && p.made < at;
        let mut held = self.held();
        let mut closing = Vec::new();
        for p in held.open.iter_mut().filter(|p| before(p)) {
            match std::mem::replace(&mut p.place, Place::Ending) {
                Place::Open(closer) => closing.push((p.key, closer)),
                Place::Closed => p.place = Place::Closed,
                Place::Opening | Place::Ending => {}
            }
        }
        drop(held);
        let keys: Vec<u64> = closing.iter().map(|(k, _)| *k).collect();
        closing.into_iter().for_each(|(_, closer)| closer.close());
        let mut held = self.held();
        for p in held.open.iter_mut().filter(|p| keys.contains(&p.key)) {
            p.place = Place::Closed;
        }
        self.settled.notify_all();
        while held.open.iter().any(|p| before(p) && matches!(p.place, Place::Ending)) {
            held = self.settled.wait(held).expect("not poisoned");
        }
    }

    /// The pipe of `key` closes, unless a stop is closing it already; it stays counted until let go.
    fn end(&self, key: u64) {
        let mut held = self.held();
        let Some(p) = held.open.iter_mut().find(|p| p.key == key) else { return };
        let Place::Open(closer) = std::mem::replace(&mut p.place, Place::Ending) else {
            if !matches!(p.place, Place::Ending) {
                p.place = Place::Closed;
            }
            return;
        };
        drop(held);
        closer.close();
        if let Some(p) = self.held().open.iter_mut().find(|p| p.key == key) {
            p.place = Place::Closed;
        }
        self.settled.notify_all();
    }

    /// The place of `key` given up, the pipe in it let go.
    fn let_go(&self, key: u64) {
        self.held().open.retain(|p| p.key != key);
        self.settled.notify_all();
    }

    /// Whether the pipe of `key` is open, or opening: no stop ended it.
    fn live(&self, key: u64) -> bool {
        self.held().open.iter().any(|p| p.key == key && matches!(p.place, Place::Opening | Place::Open(_)))
    }

    /// Whether a read or a write is on its way on one of plugin `id`'s pipes.
    #[cfg(feature = "testing")]
    pub(crate) fn busy(&self, id: &str) -> bool {
        self.held().open.iter().any(|p| p.id == id && matches!(&p.place, Place::Open(c) if c.busy()))
    }
}

/// What an instance's pipes may reach: its plugin's, while the plugin runs and hasn't stopped since the
/// instance's worker was made, each one a pipe the record of the package in its folder lets the code the
/// instance runs open.
#[derive(Clone)]
pub(crate) struct Reach {
    open: Arc<Open>,
    id: String,
    folder: PathBuf,
    /// [`Open::now`] before what its worker was made from was read.
    made: u64,
    /// The install whose code the instance runs, once compiled.
    pub(crate) code: Option<crate::package::Code>,
}

impl Reach {
    pub(crate) fn new(open: &Arc<Open>, id: &str, folder: PathBuf, made: u64) -> Reach {
        Reach { open: open.clone(), id: id.to_string(), folder, made, code: None }
    }

    /// Why the code it runs may not open pipe `name`, or go on with it: the record in its folder, read now,
    /// doesn't let that install open it, or another nori sharing the folder turned the plugin off.
    fn refused(&self, name: &str) -> Option<types::Error> {
        let record = crate::package::record(&self.folder);
        let allowed = self.code.as_ref().is_some_and(|code| record.is_some_and(|r| r.opens(code, name)));
        if !allowed {
            return Some(error(types::ErrorKind::Refused, format!("{name:?} is not among the pipes allowed the package it runs")));
        }
        let root = self.folder.parent().unwrap_or(&self.folder);
        (!crate::on_in_index(root, &self.id)).then(stopped)
    }

    /// A place among its plugin's pipes for one about to open, while it runs (`runs`, asked under the lock a
    /// stop takes), hasn't stopped since its worker was made, and holds fewer than the most; its key.
    fn reserve(&self, runs: impl FnOnce() -> bool) -> Result<u64, types::Error> {
        let mut held = self.open.held();
        if held.stopped.get(&self.id).is_some_and(|at| *at > self.made) || !runs() {
            return Err(stopped());
        }
        if held.open.iter().filter(|p| p.id == self.id).count() >= MOST_OPEN {
            return Err(error(types::ErrorKind::Refused, format!("{MOST_OPEN} pipes open already")));
        }
        held.next += 1;
        let key = held.next;
        held.open.push(Placed { key, id: self.id.clone(), made: self.made, place: Place::Opening });
        Ok(key)
    }

    /// Holds the pipe opened in the place of `key`, with what closes it, unless its plugin stopped meanwhile:
    /// then it closes, and its place goes, before the stop waiting on it returns.
    fn hold(&self, key: u64, closer: platform::Closer) -> Result<(), types::Error> {
        let mut held = self.open.held();
        if let Some(p) = held.open.iter_mut().find(|p| p.key == key && matches!(p.place, Place::Opening)) {
            p.place = Place::Open(closer);
            return Ok(());
        }
        drop(held);
        closer.close();
        self.open.let_go(key);
        Err(stopped())
    }
}

fn stopped() -> types::Error {
    error(types::ErrorKind::Refused, "the plugin stopped")
}

pub struct Pipe {
    stream: platform::Stream,
    /// The name it was opened by.
    name: String,
    key: u64,
    open: Arc<Open>,
}

impl Drop for Pipe {
    fn drop(&mut self) {
        self.open.let_go(self.key);
    }
}

/// Where other programs put their sockets, in the order they look: `$XDG_RUNTIME_DIR`, `$TMPDIR`,
/// `$TMP`, `$TEMP`, then `/tmp`. A relative one names no place and is left out.
pub(crate) fn folders() -> Vec<PathBuf> {
    let set = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"].iter().filter_map(std::env::var_os).map(PathBuf::from).filter(|v| v.is_absolute());
    let mut out: Vec<PathBuf> = Vec::new();
    for folder in set.chain([PathBuf::from("/tmp")]) {
        if !out.contains(&folder) {
            out.push(folder);
        }
    }
    out
}

fn failed(e: std::io::Error) -> types::Error {
    match e.kind() {
        ErrorKind::NotFound => error(types::ErrorKind::NotFound, "no such pipe"),
        ErrorKind::PermissionDenied => error(types::ErrorKind::Refused, "not this user's own pipe"),
        ErrorKind::Unsupported => error(types::ErrorKind::Unsupported, "no pipes on this platform"),
        _ => crate::sockets::failed(e),
    }
}

impl pipes::Host for Host {}

impl Host {
    /// Pipe `p`, while the code this instance runs may still use it: once the record says otherwise
    /// (another nori sharing the plugins folder replaced the package), it closes.
    fn pipe(&mut self, p: &Resource<Pipe>) -> Result<&mut Pipe, types::Error> {
        let pipe = self.table.get_mut(p).map_err(table)?;
        if !pipe.open.live(pipe.key) {
            return Err(stopped());
        }
        if let Some(refused) = self.pipes.refused(&pipe.name) {
            pipe.open.end(pipe.key);
            return Err(refused);
        }
        Ok(pipe)
    }
}

impl pipes::HostPipe for Host {
    fn connect(&mut self, name: String, timeout_ms: u32) -> Result<Resource<Pipe>, types::Error> {
        if let Some(refused) = self.pipes.refused(&name) {
            return Err(refused);
        }
        let (plugins, id) = (self.plugins.clone(), self.id.clone());
        let key = self.pipes.reserve(|| plugins.upgrade().is_some_and(|p| p.runs(&id)))?;
        let folders = self.side.pipe_folders();
        let reach = &self.pipes;
        let (stream, closer) = match self.mark.waiting(|| platform::connect(&name, &folders, wait(timeout_ms).min(MOST_WAIT), &|| !reach.open.live(key))) {
            Ok(opened) => opened,
            Err(e) => {
                self.pipes.open.let_go(key);
                return Err(failed(e));
            }
        };
        self.pipes.hold(key, closer)?;
        self.table.push(Pipe { stream, name, key, open: self.pipes.open.clone() }).map_err(table)
    }

    fn read(&mut self, p: Resource<Pipe>, max: u32, timeout_ms: u32) -> Result<Vec<u8>, types::Error> {
        if max == 0 {
            return Err(error(types::ErrorKind::Other, "a read takes at least one byte"));
        }
        let mark = self.mark.clone();
        let pipe = self.pipe(&p)?;
        let mut got = vec![0; max.min(MOST_BYTES) as usize];
        let read = mark.waiting(|| pipe.stream.read(&mut got, wait(timeout_ms).min(MOST_WAIT)));
        // What came in after a stop (still queued in the socket) is never the plugin's.
        if !pipe.open.live(pipe.key) {
            return Err(stopped());
        }
        let n = read.map_err(failed)?;
        got.truncate(n);
        Ok(got)
    }

    fn write(&mut self, p: Resource<Pipe>, bytes: Vec<u8>) -> Result<(), types::Error> {
        if bytes.len() > MOST_BYTES as usize {
            return Err(error(types::ErrorKind::Other, format!("a write takes at most {MOST_BYTES} bytes")));
        }
        let mark = self.mark.clone();
        let pipe = self.pipe(&p)?;
        let wrote = mark.waiting(|| pipe.stream.write(&bytes));
        if !pipe.open.live(pipe.key) {
            return Err(stopped());
        }
        wrote.map_err(failed)
    }

    fn drop(&mut self, p: Resource<Pipe>) -> wasmtime::Result<()> {
        self.table.delete(p)?;
        Ok(())
    }
}

#[cfg(all(unix, not(target_os = "android")))]
mod platform {
    use std::io::{self, ErrorKind, Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    /// A connected socket, which a [`Closer`] ends under the read or write waiting on it.
    pub struct Stream(Arc<Shared>);

    /// Ends the stream: what waits on it returns, none starts again, and the socket closes.
    pub struct Closer(Arc<Shared>);

    /// What the stream and its [`Closer`] share.
    struct Shared {
        slot: Mutex<Slot>,
        /// Told when an I/O on its way is over.
        idle: Condvar,
    }

    struct Slot {
        /// None once closed; shared only with the I/O on its way.
        socket: Option<Arc<UnixStream>>,
        stopped: bool,
        busy: bool,
    }

    impl Shared {
        fn new(socket: UnixStream) -> Arc<Shared> {
            Arc::new(Shared { slot: Mutex::new(Slot { socket: Some(Arc::new(socket)), stopped: false, busy: false }), idle: Condvar::new() })
        }

        fn slot(&self) -> MutexGuard<'_, Slot> {
            self.slot.lock().expect("not poisoned")
        }
    }

    impl Closer {
        /// Returns once the I/O on its way has returned and the socket is closed: no byte moves after.
        pub fn close(self) {
            let mut slot = self.0.slot();
            slot.stopped = true;
            // Ends a read or a poll waiting on it.
            if let Some(socket) = &slot.socket {
                let _ = socket.shutdown(std::net::Shutdown::Both);
            }
            let mut slot = self.0.idle.wait_while(slot, |s| s.busy).expect("not poisoned");
            slot.socket = None;
        }

        #[cfg(feature = "testing")]
        pub fn busy(&self) -> bool {
            self.0.slot().busy
        }
    }

    fn me() -> u32 {
        // SAFETY: takes nothing, and can't fail.
        unsafe { libc::geteuid() }
    }

    /// The socket `name` at the first of its places in `folders` that is this user's own, served by a
    /// program of this user's, tried until `wait` is over in all, and while its plugin runs (`stopped`).
    pub fn connect(name: &str, folders: &[PathBuf], wait: Duration, stopped: &dyn Fn() -> bool) -> io::Result<(Stream, Closer)> {
        let until = Instant::now() + wait;
        let me = me();
        let mut last = io::Error::from(ErrorKind::NotFound);
        for path in folders.iter().filter_map(|f| kept_root(f, me)).flat_map(|f| places(&f, name, me)) {
            if stopped() {
                return Err(ErrorKind::ConnectionAborted.into());
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ErrorKind::TimedOut.into());
            }
            match open(&path, left, me) {
                Ok(s) => {
                    let shared = Shared::new(s);
                    return Ok((Stream(shared.clone()), Closer(shared)));
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Whether `meta` is a folder only this user (or root, owning it) can change, or a shared one where
    /// only an entry's owner can rename or remove it (`/tmp`'s sticky bit).
    fn kept(meta: &std::fs::Metadata, me: u32) -> bool {
        let shared = meta.mode() & 0o022 != 0;
        meta.file_type().is_dir() && (meta.uid() == me || meta.uid() == 0) && (!shared || meta.mode() & 0o1000 != 0)
    }

    /// `folder` without links, when it and every folder above it are [`kept`]; None for a relative one.
    fn kept_root(folder: &Path, me: u32) -> Option<PathBuf> {
        if !folder.is_absolute() {
            return None;
        }
        let real = std::fs::canonicalize(folder).ok()?;
        real.ancestors().all(|a| std::fs::symlink_metadata(a).is_ok_and(|m| kept(&m, me))).then_some(real)
    }

    /// Where `name` may be in kept folder `folder`: in it, then in each Flatpak app's folder, then each
    /// Snap's, those being folders of their own (never links) that are [`kept`].
    fn places(folder: &Path, name: &str, me: u32) -> Vec<PathBuf> {
        let kept_dir = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| kept(&m, me));
        let within = |dir: &Path, take: fn(&str) -> bool| {
            if !kept_dir(dir) {
                return Vec::new();
            }
            let mut found: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| take(&e.file_name().to_string_lossy())).map(|e| e.path()).filter(|p| kept_dir(p)).map(|p| p.join(name)).collect();
            found.sort();
            found
        };
        let mut out = vec![folder.join(name)];
        out.extend(within(&folder.join("app"), |_| true));
        out.extend(within(folder, |n| n.starts_with("snap.")));
        out.retain(|p| std::fs::symlink_metadata(p).is_ok());
        out
    }

    /// The socket at `path`, when it is one of this user's (no link to another) and the program on its
    /// other end runs as this user.
    fn open(path: &Path, wait: Duration, me: u32) -> io::Result<UnixStream> {
        use socket2::{Domain, SockAddr, Socket, Type};
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.file_type().is_socket() || meta.uid() != me {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
        socket.connect_timeout(&SockAddr::unix(path)?, wait)?;
        let stream = UnixStream::from(std::os::fd::OwnedFd::from(socket));
        if peer(&stream)? != me {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(stream)
    }

    /// The user the program on `s`'s other end runs as.
    #[cfg(target_os = "linux")]
    fn peer(s: &UnixStream) -> io::Result<u32> {
        let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `cred` and `len` are a ucred and its size, as SO_PEERCRED fills them.
        let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut len) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(cred.uid)
    }

    /// The user the program on `s`'s other end runs as.
    #[cfg(not(target_os = "linux"))]
    fn peer(s: &UnixStream) -> io::Result<u32> {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: a connected socket, and two ids to fill.
        if unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(uid)
    }

    impl Stream {
        /// `io` on the socket, unless its plugin stopped: begun under the lock, so a stop comes first or
        /// waits for it to return. What it moved, unless its plugin stopped meanwhile.
        fn io<T>(&self, io: impl FnOnce(&UnixStream) -> io::Result<T>) -> io::Result<T> {
            let socket = {
                let mut slot = self.0.slot();
                match (&slot.socket, slot.stopped) {
                    (Some(socket), false) => {
                        let socket = socket.clone();
                        slot.busy = true;
                        socket
                    }
                    _ => return Err(ErrorKind::ConnectionAborted.into()),
                }
            };
            let moved = io(&socket);
            drop(socket);
            let mut slot = self.0.slot();
            slot.busy = false;
            self.0.idle.notify_all();
            if slot.stopped {
                return Err(ErrorKind::ConnectionAborted.into());
            }
            moved
        }

        /// Up to `buf`'s length, as much as has come within `wait`; 0 at the end of the stream.
        pub fn read(&mut self, buf: &mut [u8], wait: Duration) -> io::Result<usize> {
            self.io(|s| {
                let until = Instant::now() + wait;
                while !ready(s, libc::POLLIN, until)? {}
                (&mut &*s).read(buf)
            })
        }

        pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.write_within(bytes, super::WRITE_WAIT)
        }

        /// All of `bytes`, as long as the program takes them within `wait` in all. A blocking write would
        /// wait again at each part the program takes, so it moves what fits whenever there is room.
        fn write_within(&mut self, bytes: &[u8], wait: Duration) -> io::Result<()> {
            self.io(|s| write_within(s, bytes, wait))
        }
    }

    /// Whether `s` is ready for `events` (a shutdown makes it so), waiting until `until`; false when the wait
    /// was cut short and goes on.
    fn ready(s: &UnixStream, events: libc::c_short, until: Instant) -> io::Result<bool> {
        let left = until.saturating_duration_since(Instant::now());
        let mut wanted = libc::pollfd { fd: s.as_raw_fd(), events, revents: 0 };
        // SAFETY: one pollfd, alive over the call.
        match unsafe { libc::poll(&mut wanted, 1, left.as_millis().min(i32::MAX as u128) as i32) } {
            0 => Err(ErrorKind::TimedOut.into()),
            r if r < 0 => match io::Error::last_os_error() {
                e if e.kind() == ErrorKind::Interrupted => Ok(false),
                e => Err(e),
            },
            _ => Ok(true),
        }
    }

    fn write_within(s: &UnixStream, mut bytes: &[u8], wait: Duration) -> io::Result<()> {
        let until = Instant::now() + wait;
        s.set_nonblocking(true)?;
        let wrote = (|| {
            while !bytes.is_empty() {
                if !ready(s, libc::POLLOUT, until)? {
                    continue;
                }
                match (&mut &*s).write(bytes) {
                    Ok(0) => return Err(ErrorKind::WriteZero.into()),
                    Ok(n) => bytes = &bytes[n..],
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })();
        s.set_nonblocking(false)?;
        wrote
    }

    #[cfg(test)]
    pub(super) mod tests {
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        /// Only an absolute folder that no other user can change, nor any above it, is looked in.
        #[test]
        fn a_relative_or_shared_folder_is_never_looked_in() {
            let me = me();
            let dir = nori_testdir::TempDir::new("pk");
            let real = std::fs::canonicalize(&dir).unwrap();
            assert_eq!(kept_root(&dir, me), Some(real.clone()));
            assert_eq!(kept_root(Path::new("."), me), None, "relative");
            let shared = dir.join("shared");
            std::fs::create_dir(&shared).unwrap();
            std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
            std::fs::create_dir(shared.join("inner")).unwrap();
            assert_eq!((kept_root(&shared, me), kept_root(&shared.join("inner"), me)), (None, None), "anyone may replace what is in it");
            std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o1777)).unwrap();
            assert_eq!(kept_root(&shared, me), Some(real.join("shared")), "sticky, as /tmp");
            std::os::unix::fs::symlink(&shared, dir.join("link")).unwrap();
            assert_eq!(kept_root(&dir.join("link"), me), Some(real.join("shared")), "a link is followed to the folder it names, which is what is checked");
        }

        /// The stream of a pair's first end, and what closes it; the other end.
        pub(in super::super) fn paired() -> (Stream, Closer, UnixStream) {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let shared = Shared::new(ours);
            (Stream(shared.clone()), Closer(shared), theirs)
        }

        /// Waits, as long as a stuck test does, until a read or write is on its way on `closer`'s stream.
        pub(in super::super) fn in_flight(closer: &Closer) {
            let until = Instant::now() + nori_testdir::STUCK;
            while !closer.0.slot().busy {
                assert!(Instant::now() < until, "the I/O never started");
                std::thread::yield_now();
            }
        }

        /// A stop returns once the read on its way has returned and the plugin's own socket is closed.
        #[test]
        fn a_stop_closes_the_socket_once_the_read_on_its_way_is_over() {
            let (mut stream, closer, _theirs) = paired();
            let shared = closer.0.clone();
            let reading = std::thread::spawn(move || stream.read(&mut [0; 16], nori_testdir::STUCK).map_err(|e| e.kind()));
            in_flight(&closer);
            closer.close();
            let slot = shared.slot();
            assert!(!slot.busy && slot.socket.is_none(), "closed with an I/O on its way, or left open");
            drop(slot);
            assert_eq!(reading.join().unwrap(), Err(ErrorKind::ConnectionAborted));
        }

        /// Bytes the program sent before a stop, still queued, are never read after it.
        #[test]
        fn bytes_queued_before_a_stop_are_never_read() {
            let (mut stream, closer, mut theirs) = paired();
            theirs.write_all(b"queued").unwrap();
            closer.close();
            assert_eq!(stream.read(&mut [0; 16], nori_testdir::STUCK).map_err(|e| e.kind()), Err(ErrorKind::ConnectionAborted));
            assert_eq!(stream.write(b"more").map_err(|e| e.kind()), Err(ErrorKind::ConnectionAborted));
        }

        /// A socket at `path` no program serves any more: a connect to it is refused.
        fn served_by_none(path: &Path) {
            drop(std::os::unix::net::UnixListener::bind(path).unwrap());
        }

        /// A stop ends a connect between the places it looks in: the next is never tried.
        #[test]
        fn a_connect_stopped_between_places_tries_no_more() {
            let dir = nori_testdir::TempDir::new("pn");
            let (first, second) = (dir.join("a"), dir.join("b"));
            std::fs::create_dir_all(&first).unwrap();
            std::fs::create_dir_all(&second).unwrap();
            served_by_none(&first.join("p"));
            let live = std::os::unix::net::UnixListener::bind(second.join("p")).unwrap();
            live.set_nonblocking(true).unwrap();
            let asked = std::cell::Cell::new(0);
            let stopped = || {
                asked.set(asked.get() + 1);
                asked.get() > 1
            };
            assert_eq!(connect("p", &[first, second], nori_testdir::STUCK, &stopped).map(|_| ()).map_err(|e| e.kind()), Err(ErrorKind::ConnectionAborted));
            assert_eq!(asked.get(), 2, "asked before each place");
            assert_eq!(live.accept().map(|_| ()).map_err(|e| e.kind()), Err(ErrorKind::WouldBlock), "the second place never tried");
        }

        /// A connect's wait is for all the places it tries: past it, none more is tried.
        #[test]
        fn a_connect_past_its_wait_tries_no_place() {
            let dir = nori_testdir::TempDir::new("pd");
            let live = std::os::unix::net::UnixListener::bind(dir.join("p")).unwrap();
            live.set_nonblocking(true).unwrap();
            assert_eq!(connect("p", &[dir.to_path_buf()], Duration::ZERO, &|| false).map(|_| ()).map_err(|e| e.kind()), Err(ErrorKind::TimedOut));
            assert_eq!(live.accept().map(|_| ()).map_err(|e| e.kind()), Err(ErrorKind::WouldBlock));
        }

        /// A write's wait is for all its bytes: a program taking a little at a time, often, doesn't
        /// stretch it.
        #[test]
        fn a_write_waits_its_time_in_all_however_the_program_takes_its_bytes() {
            use std::sync::mpsc::{self, RecvTimeoutError};
            let (ours, mut theirs) = UnixStream::pair().unwrap();
            socket2::SockRef::from(&ours).set_send_buffer_size(4096).unwrap();
            let (stop, stopped) = mpsc::channel::<()>();
            // Takes 4 KiB every 20 ms, far within the wait, until told to stop.
            let program = std::thread::spawn(move || {
                let mut part = [0; 4096];
                while stopped.recv_timeout(Duration::from_millis(20)) == Err(RecvTimeoutError::Timeout) {
                    if theirs.read(&mut part).unwrap_or(0) == 0 {
                        break;
                    }
                }
            });
            let (done, wrote) = mpsc::channel();
            let writer = std::thread::spawn(move || {
                let mut stream = Stream(Shared::new(ours));
                done.send(stream.write_within(&vec![0; 64 << 20], Duration::from_millis(300)).map_err(|e| e.kind())).unwrap();
            });
            assert_eq!(wrote.recv_timeout(nori_testdir::STUCK).expect("the write ended"), Err(ErrorKind::TimedOut));
            writer.join().unwrap();
            drop(stop);
            program.join().unwrap();
        }
    }
}

/// How a stop and a connect, a refusal or another stop meet, over Unix sockets.
#[cfg(all(test, unix, not(target_os = "android")))]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;

    use super::*;

    const ID: &str = "fm.nori.test";

    fn reach(open: &Arc<Open>) -> Reach {
        Reach::new(open, ID, PathBuf::from("unused"), open.now())
    }

    use super::platform::tests::paired as pipe;

    /// Whether `theirs` reads the end of the stream now: its other end was shut down.
    fn ended(theirs: &UnixStream) -> bool {
        use std::io::Read;
        theirs.set_nonblocking(true).unwrap();
        matches!((&mut &*theirs).read(&mut [0; 1]), Ok(0))
    }

    /// Runs `f` on a thread of its own; its answer comes once it returns.
    fn returns<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || drop(tx.send(f())));
        rx
    }

    /// A stop while a connect is under way waits until it has returned, and closes what it opened.
    #[test]
    fn a_stop_waits_for_a_connect_under_way_and_closes_what_it_opened() {
        let open = Arc::new(Open::default());
        let r = reach(&open);
        let key = r.reserve(|| true).unwrap();
        let at = open.stop(ID);
        let stopping = {
            let open = open.clone();
            returns(move || open.close(ID, at))
        };
        let deadline = std::time::Instant::now() + nori_testdir::STUCK;
        while !matches!(open.held().open[0].place, Place::Ending) {
            assert!(std::time::Instant::now() < deadline, "the stop never marked the connect");
            std::thread::yield_now();
        }
        assert!(stopping.try_recv().is_err(), "returned before the connect did");
        let (_stream, closer, theirs) = pipe();
        assert!(r.hold(key, closer).is_err(), "its plugin stopped");
        stopping.recv_timeout(nori_testdir::STUCK).expect("the stop returns once the connect has");
        assert!(ended(&theirs), "what it opened is closed");
        assert!(open.held().open.is_empty(), "its place given up");
    }

    /// Two stops at once both return only once every pipe either closes is closed, and a refusal closing
    /// one meanwhile is waited for too.
    #[test]
    fn overlapping_stops_each_wait_for_every_close() {
        let open = Arc::new(Open::default());
        let r = reach(&open);
        let (mut stream, closer, theirs) = pipe();
        let key = r.reserve(|| true).unwrap();
        r.hold(key, closer).unwrap();
        let reading = std::thread::spawn(move || stream.read(&mut [0; 16], nori_testdir::STUCK).map_err(|e| e.kind()));
        match &open.held().open[0].place {
            Place::Open(closer) => platform::tests::in_flight(closer),
            _ => unreachable!("held"),
        }
        let at = open.stop(ID);
        let stops: Vec<_> = (0..2)
            .map(|_| {
                let open = open.clone();
                returns(move || open.close(ID, at))
            })
            .collect();
        open.end(key);
        for stopped in stops {
            stopped.recv_timeout(nori_testdir::STUCK).expect("the stop returns");
            assert!(ended(&theirs), "returned before the close");
        }
        assert_eq!(reading.join().unwrap(), Err(std::io::ErrorKind::ConnectionAborted));
    }

    /// A pipe a worker made after a stop opened stays open through that stop's close.
    #[test]
    fn a_stop_closes_only_the_pipes_of_workers_made_before_it() {
        let open = Arc::new(Open::default());
        let at = open.stop(ID);
        let r = reach(&open);
        let (_stream, closer, theirs) = pipe();
        let key = r.reserve(|| true).unwrap();
        r.hold(key, closer).unwrap();
        open.close(ID, at);
        assert!(open.live(key) && !ended(&theirs));
    }
}

#[cfg(target_os = "android")]
mod platform {
    use std::io;
    use std::path::PathBuf;
    use std::time::Duration;

    /// None opens: another app's socket is out of reach on Android.
    pub enum Stream {}
    pub enum Closer {}

    impl Closer {
        pub fn close(self) {
            match self {}
        }

        #[cfg(feature = "testing")]
        pub fn busy(&self) -> bool {
            match *self {}
        }
    }

    pub fn connect(_: &str, _: &[PathBuf], _: Duration, _: &dyn Fn() -> bool) -> io::Result<(Stream, Closer)> {
        Err(io::ErrorKind::Unsupported.into())
    }

    impl Stream {
        pub fn read(&mut self, _: &mut [u8], _: Duration) -> io::Result<usize> {
            match *self {}
        }

        pub fn write(&mut self, _: &[u8]) -> io::Result<()> {
            match *self {}
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::fs::{File, OpenOptions};
    use std::io::{self, ErrorKind};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::PathBuf;
    use std::sync::{Arc, Condvar, Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{GetLastError, ERROR_BROKEN_PIPE, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_PIPE_BUSY, ERROR_SEM_TIMEOUT, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::Security::{EqualSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, SECURITY_IDENTIFICATION};
    use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
    use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, SetEvent, WaitForMultipleObjects, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

    /// The longest a connect waits for a taken pipe before it looks whether its plugin stopped.
    const BUSY_STEP: Duration = Duration::from_millis(100);

    /// A named pipe opened for overlapped I/O, which a wait can give up on.
    pub struct Stream {
        pipe: Arc<Pipe>,
        /// The event its reads and writes signal.
        done: OwnedHandle,
    }

    /// What the stream and its [`Closer`] share.
    struct Pipe {
        slot: Mutex<Slot>,
        /// Told when an I/O on its way is over.
        idle: Condvar,
        /// Signaled once its plugin stops: what waits on the pipe ends at once.
        stop: OwnedHandle,
    }

    struct Slot {
        /// None once closed.
        file: Option<File>,
        stopped: bool,
        /// An I/O is on its way: the handle stays open until it is over.
        busy: bool,
    }

    impl Pipe {
        fn slot(&self) -> MutexGuard<'_, Slot> {
            self.slot.lock().expect("not poisoned")
        }
    }

    /// Ends the stream: an I/O on its way is cancelled, none starts again, and the handle closes.
    pub struct Closer(Arc<Pipe>);

    impl Closer {
        /// Returns once the I/O on its way has returned and the handle is closed: no byte moves after.
        pub fn close(self) {
            let mut slot = self.0.slot();
            slot.stopped = true;
            // SAFETY: an event this pipe made, alive while `self` holds it.
            unsafe { SetEvent(self.0.stop.as_raw_handle()) };
            if let Some(file) = &slot.file {
                // SAFETY: cancels every I/O on this handle, which its waiter then waits out.
                unsafe { CancelIoEx(file.as_raw_handle(), std::ptr::null()) };
            }
            let mut slot = self.0.idle.wait_while(slot, |s| s.busy).expect("not poisoned");
            slot.file = None;
        }

        #[cfg(feature = "testing")]
        pub fn busy(&self) -> bool {
            self.0.slot().busy
        }
    }

    /// A manual-reset event, unsignaled, as overlapped I/O wants.
    fn event() -> io::Result<OwnedHandle> {
        // SAFETY: no security attributes and no name.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: just made, and owned by nothing else.
        Ok(unsafe { OwnedHandle::from_raw_handle(event) })
    }

    /// `\\.\pipe\<name>`, waiting up to `wait` while each of its instances is taken and its plugin runs
    /// (`stopped`), when a program of this user's serves it.
    pub fn connect(name: &str, _: &[PathBuf], wait: Duration, stopped: &dyn Fn() -> bool) -> io::Result<(Stream, Closer)> {
        let path = format!(r"\\.\pipe\{name}");
        let wide: Vec<u16> = std::ffi::OsStr::new(&path).encode_wide().chain([0]).collect();
        let until = Instant::now() + wait;
        let (file, asked) = loop {
            if stopped() {
                return Err(ErrorKind::ConnectionAborted.into());
            }
            let asked = now();
            // Identification only: the program at the other end can't act as this user.
            match OpenOptions::new().read(true).write(true).custom_flags(FILE_FLAG_OVERLAPPED).security_qos_flags(SECURITY_IDENTIFICATION).open(&path) {
                Ok(file) => break (file, asked),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    // 0 would be the pipe's default wait, and u32::MAX forever.
                    let left = millis(until.saturating_duration_since(Instant::now()).min(BUSY_STEP));
                    if left == 0 {
                        return Err(ErrorKind::TimedOut.into());
                    }
                    // SAFETY: `wide` is a NUL-terminated UTF-16 string.
                    if unsafe { WaitNamedPipeW(wide.as_ptr(), left) } == 0 {
                        // SAFETY: reads this thread's last error.
                        let e = unsafe { GetLastError() };
                        if e != ERROR_SEM_TIMEOUT {
                            return Err(io::Error::from_raw_os_error(e as i32));
                        }
                    }
                }
                Err(e) => return Err(e),
            }
        };
        served_by_me(file.as_raw_handle(), asked)?;
        let pipe = Arc::new(Pipe { slot: Mutex::new(Slot { file: Some(file), stopped: false, busy: false }), idle: Condvar::new(), stop: event()? });
        Ok((Stream { pipe: pipe.clone(), done: event()? }, Closer(pipe)))
    }

    /// The system's time now, in 100 ns since 1601 as FILETIME counts it.
    fn now() -> u64 {
        // SAFETY: plain data, filled by the call.
        let mut t: FILETIME = unsafe { std::mem::zeroed() };
        // SAFETY: a FILETIME to fill.
        unsafe { GetSystemTimeAsFileTime(&mut t) };
        ticks(t)
    }

    fn ticks(t: FILETIME) -> u64 {
        (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
    }

    /// Whether the program serving `pipe`, opened at `asked` ([`now`]), runs as this user: another
    /// account's program may have taken the name first. The process the server's id names now must have
    /// started before `asked`: one started since took the id of a server that ended, and isn't the server.
    fn served_by_me(pipe: HANDLE, asked: u64) -> io::Result<()> {
        let mut pid = 0u32;
        // SAFETY: an open pipe, and a u32 to fill.
        if unsafe { GetNamedPipeServerProcessId(pipe, &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: asks only to read the process's identity and times; held open, its id can't be reused.
        let server = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if server.is_null() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        // SAFETY: just opened, owned by nothing else.
        let server = unsafe { OwnedHandle::from_raw_handle(server) };
        // SAFETY: plain data, filled by the call.
        let (mut created, mut exited, mut kernel, mut user_time): (FILETIME, FILETIME, FILETIME, FILETIME) = unsafe { std::mem::zeroed() };
        // SAFETY: a process handle with query rights, and four FILETIMEs to fill.
        if unsafe { GetProcessTimes(server.as_raw_handle(), &mut created, &mut exited, &mut kernel, &mut user_time) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if ticks(created) >= asked {
            return Err(ErrorKind::PermissionDenied.into());
        }
        // SAFETY: the current process's pseudo handle, which needs no closing.
        let (theirs, ours) = (user(server.as_raw_handle())?, user(unsafe { GetCurrentProcess() })?);
        // SAFETY: two SIDs inside the TOKEN_USER buffers alive here.
        let same = unsafe { EqualSid(sid(&theirs), sid(&ours)) } != 0;
        if !same {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    /// The TOKEN_USER of `process`'s token, in a buffer aligned for it.
    fn user(process: HANDLE) -> io::Result<Vec<u64>> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: a process handle with query rights, and a handle to fill.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(ErrorKind::PermissionDenied.into());
        }
        // SAFETY: just opened, owned by nothing else.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut len = 0u32;
        // SAFETY: asks only for the length, into `len`.
        let sized = unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, std::ptr::null_mut(), 0, &mut len) };
        // SAFETY: reads this thread's last error.
        if sized == 0 && unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: `buf` holds `len` bytes, aligned for TOKEN_USER.
        if unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, buf.as_mut_ptr().cast(), len, &mut len) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(buf)
    }

    /// The SID of a TOKEN_USER [`user`] read.
    fn sid(user: &[u64]) -> windows_sys::Win32::Security::PSID {
        // SAFETY: `user` holds a TOKEN_USER that GetTokenInformation wrote.
        unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn millis(wait: Duration) -> u32 {
        wait.as_millis().min(u32::MAX as u128 - 1) as u32
    }

    impl Stream {
        fn overlapped(&self) -> OVERLAPPED {
            // SAFETY: OVERLAPPED is plain data, all zeros before an I/O starts.
            let mut o: OVERLAPPED = unsafe { std::mem::zeroed() };
            o.hEvent = self.done.as_raw_handle();
            o
        }

        /// Starts an I/O on the pipe with `start`, unless its plugin stopped: under the pipe's lock, so a
        /// stop either comes first or cancels it. The handle it went on, open until [`Stream::end`].
        fn begin(&self, start: impl FnOnce(HANDLE) -> i32) -> io::Result<HANDLE> {
            let mut slot = self.pipe.slot();
            let handle = match (&slot.file, slot.stopped) {
                (Some(file), false) => file.as_raw_handle(),
                _ => return Err(ErrorKind::ConnectionAborted.into()),
            };
            let began = start(handle);
            if began == 0 {
                // SAFETY: reads this thread's last error.
                match unsafe { GetLastError() } {
                    ERROR_IO_PENDING | ERROR_MORE_DATA => {}
                    e => return Err(io::Error::from_raw_os_error(e as i32)),
                }
            }
            slot.busy = true;
            Ok(handle)
        }

        /// The I/O [`Stream::begin`] started is over: what it moved, unless its plugin stopped meanwhile.
        /// A stop waiting for it goes on.
        fn end(&self, moved: io::Result<usize>) -> io::Result<usize> {
            let mut slot = self.pipe.slot();
            slot.busy = false;
            self.pipe.idle.notify_all();
            if slot.stopped {
                return Err(ErrorKind::ConnectionAborted.into());
            }
            moved
        }

        /// The bytes the I/O of `o` on `handle` moved, once it is over.
        fn finished(handle: HANDLE, o: &OVERLAPPED) -> io::Result<usize> {
            let mut n = 0u32;
            // SAFETY: `o` started an I/O on this handle, still open; this waits for its end.
            if unsafe { GetOverlappedResult(handle, o, &mut n, 1) } == 0 {
                // SAFETY: reads this thread's last error.
                let e = unsafe { GetLastError() };
                // A message longer than the buffer (a message-mode pipe): the rest comes with the next read.
                if e != ERROR_MORE_DATA {
                    return Err(io::Error::from_raw_os_error(e as i32));
                }
            }
            Ok(n as usize)
        }

        /// The bytes the I/O of `o` on `handle` moved, waiting up to `wait` for it to end and no longer
        /// than the plugin runs: past either it is cancelled, and waited out.
        fn waited(&self, handle: HANDLE, o: &OVERLAPPED, wait: Duration) -> io::Result<usize> {
            let events: [HANDLE; 2] = [self.done.as_raw_handle(), self.pipe.stop.as_raw_handle()];
            // SAFETY: two events this stream holds, alive over the wait.
            let woke = unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, millis(wait)) };
            if woke == WAIT_OBJECT_0 {
                return Self::finished(handle, o);
            }
            // SAFETY: cancels only this I/O, which `finished` then waits out.
            unsafe { CancelIoEx(handle, o) };
            match Self::finished(handle, o) {
                Err(_) if woke == WAIT_TIMEOUT => Err(ErrorKind::TimedOut.into()),
                // Over before the cancel came; what a stop ended, `end` says.
                other => other,
            }
        }

        /// Up to `buf`'s length, as much as has come; 0 at the end of the stream.
        pub fn read(&mut self, buf: &mut [u8], wait: Duration) -> io::Result<usize> {
            let mut o = self.overlapped();
            let len = buf.len().min(u32::MAX as usize) as u32;
            let ptr = buf.as_mut_ptr();
            // SAFETY: `buf` and `o` outlive the read: it is over, or cancelled and waited for, before this returns.
            let handle = match self.begin(|h| unsafe { ReadFile(h, ptr, len, std::ptr::null_mut(), &mut o) }) {
                Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => return Ok(0),
                other => other?,
            };
            match self.end(self.waited(handle, &o, wait)) {
                Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
                other => other,
            }
        }

        /// All of `bytes`, as long as the program takes them within the write's wait in all.
        pub fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
            let until = Instant::now() + super::WRITE_WAIT;
            while !bytes.is_empty() {
                let mut o = self.overlapped();
                let len = bytes.len().min(u32::MAX as usize) as u32;
                let ptr = bytes.as_ptr();
                // SAFETY: `bytes` and `o` outlive the write: it is over, or cancelled and waited for, before this returns.
                let handle = self.begin(|h| unsafe { WriteFile(h, ptr, len, std::ptr::null_mut(), &mut o) })?;
                match self.end(self.waited(handle, &o, until.saturating_duration_since(Instant::now())))? {
                    0 => return Err(ErrorKind::WriteZero.into()),
                    n => bytes = &bytes[n..],
                }
            }
            Ok(())
        }
    }

    /// The host's side of a named pipe against a program serving one; tests/pipes.rs runs a plugin over
    /// Unix sockets.
    #[cfg(test)]
    mod tests {
        use std::io::{ErrorKind, Read, Write};
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::FromRawHandle;
        use std::sync::mpsc;
        use std::time::Duration;

        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
        use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_WAIT};

        const WAIT: Duration = nori_testdir::STUCK;

        /// A program serving one instance of pipe `name`: once a client is on, it answers "ping" with
        /// `answer` (or says nothing), then holds the pipe until the sender it hands back is dropped; its
        /// thread, joined once that is.
        fn program(name: &str, answer: Option<&'static [u8]>) -> (mpsc::Sender<()>, std::thread::JoinHandle<()>) {
            let wide: Vec<u16> = std::ffi::OsStr::new(&format!(r"\\.\pipe\{name}")).encode_wide().chain([0]).collect();
            // SAFETY: a NUL-terminated name, no security attributes; one blocking byte-mode instance.
            let handle = unsafe { CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE | PIPE_WAIT, 1, 4096, 4096, 0, std::ptr::null()) };
            assert_ne!(handle, INVALID_HANDLE_VALUE, "{}", std::io::Error::last_os_error());
            // SAFETY: just made, owned by nothing else; opened without overlapped I/O, as File reads.
            let mut pipe = unsafe { std::fs::File::from_raw_handle(handle) };
            let (hold, held) = mpsc::channel();
            let thread = std::thread::spawn(move || {
                use std::os::windows::io::AsRawHandle;
                // SAFETY: waits for a client on this pipe; one already on answers ERROR_PIPE_CONNECTED, which is as good.
                unsafe { ConnectNamedPipe(pipe.as_raw_handle(), std::ptr::null_mut()) };
                if let Some(words) = answer {
                    let mut ping = [0; 4];
                    pipe.read_exact(&mut ping).unwrap();
                    assert_eq!(&ping, b"ping");
                    pipe.write_all(words).unwrap();
                }
                let _ = held.recv();
            });
            (hold, thread)
        }

        fn name(what: &str) -> String {
            format!("nori-test-{what}-{}", std::process::id())
        }

        #[test]
        fn a_named_pipe_exchanges_bytes_and_ends() {
            let named = name("talk");
            let (hold, program) = program(&named, Some(b"pong"));
            let (mut pipe, _closer) = super::connect(&named, &[], WAIT, &|| false).unwrap();
            pipe.write(b"ping").unwrap();
            let mut got = Vec::new();
            while got.len() < 4 {
                let mut buf = [0; 16];
                let n = pipe.read(&mut buf[..4 - got.len()], WAIT).unwrap();
                assert_ne!(n, 0, "ended before its answer");
                got.extend_from_slice(&buf[..n]);
            }
            assert_eq!(got, b"pong");
            drop(hold);
            program.join().unwrap();
            assert_eq!(pipe.read(&mut [0; 16], WAIT).unwrap(), 0, "the program gone, the stream ends");
        }

        #[test]
        fn a_read_waits_only_as_long_as_asked_and_ends_when_its_plugin_stops() {
            let named = name("quiet");
            let (hold, program) = program(&named, None);
            let (mut pipe, closer) = super::connect(&named, &[], WAIT, &|| false).unwrap();
            assert_eq!(pipe.read(&mut [0; 16], Duration::from_millis(1)).map_err(|e| e.kind()), Err(ErrorKind::TimedOut));
            closer.close();
            assert_eq!(pipe.read(&mut [0; 16], WAIT).map_err(|e| e.kind()), Err(ErrorKind::ConnectionAborted), "stopped, it waits no longer");
            assert_eq!(pipe.write(b"ping").map_err(|e| e.kind()), Err(ErrorKind::ConnectionAborted), "nor writes");
            drop(hold);
            program.join().unwrap();
        }

        /// A stop returns only once the read on its way has returned and the handle is closed: no byte
        /// moves after it.
        #[test]
        fn a_stop_returns_once_the_io_on_its_way_is_over() {
            let named = name("stop");
            let (hold, program) = program(&named, None);
            let (mut pipe, closer) = super::connect(&named, &[], WAIT, &|| false).unwrap();
            let shared = pipe.pipe.clone();
            let reading = std::thread::spawn(move || pipe.read(&mut [0; 16], WAIT).map_err(|e| e.kind()));
            let until = std::time::Instant::now() + WAIT;
            while !shared.slot().busy {
                assert!(std::time::Instant::now() < until, "the read never started");
                std::thread::yield_now();
            }
            closer.close();
            let slot = shared.slot();
            assert!(!slot.busy && slot.file.is_none(), "closed with an I/O on its way");
            drop(slot);
            assert_eq!(reading.join().unwrap(), Err(ErrorKind::ConnectionAborted));
            drop(hold);
            program.join().unwrap();
        }

        /// A connect waiting while every instance of a pipe is taken ends once its plugin stops, though it
        /// began before the stop.
        #[test]
        fn a_connect_waiting_for_a_taken_pipe_ends_when_its_plugin_stops() {
            use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
            use std::sync::Arc;
            let named = name("busy");
            let (hold, program) = program(&named, None);
            let _first = super::connect(&named, &[], WAIT, &|| false).unwrap();
            let (stop, waited) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU32::new(0)));
            let (asked, waiting) = mpsc::channel();
            let connecting = {
                let (stop, waited, named) = (stop.clone(), waited.clone(), named.clone());
                std::thread::spawn(move || {
                    // Asked before each try: from the second on, it has waited on the taken pipe.
                    let stopped = || {
                        if waited.fetch_add(1, Ordering::SeqCst) == 1 {
                            let _ = asked.send(());
                        }
                        stop.load(Ordering::SeqCst)
                    };
                    super::connect(&named, &[], WAIT, &stopped).map(|_| ()).map_err(|e| e.kind())
                })
            };
            waiting.recv_timeout(WAIT).expect("the connect waits on the taken pipe");
            stop.store(true, Ordering::SeqCst);
            assert_eq!(connecting.join().unwrap(), Err(ErrorKind::ConnectionAborted));
            drop(hold);
            program.join().unwrap();
        }

        #[test]
        fn a_pipe_nobody_serves_is_not_found_and_a_taken_one_times_out() {
            assert_eq!(super::connect(&name("none"), &[], WAIT, &|| false).map(|_| ()).map_err(|e| e.kind()), Err(ErrorKind::NotFound));
            let named = name("taken");
            let (hold, program) = program(&named, None);
            let _first = super::connect(&named, &[], WAIT, &|| false).unwrap();
            assert_eq!(super::connect(&named, &[], Duration::from_millis(1), &|| false).map(|_| ()).map_err(|e| e.kind()), Err(ErrorKind::TimedOut), "its one instance is taken");
            drop(hold);
            program.join().unwrap();
        }
    }
}
