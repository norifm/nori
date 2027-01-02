//! Music files on this device as a profile: the platform lists them ([`Files`]), a scan reads what
//! changed into the offline index (scan.rs), and every read answers from that index (reads.rs). There is
//! no account and nothing is streamed: a song plays from its file ([`Provider::file`]). Its favorites
//! are the index's, so they follow a song that moved; playlist edits stay in the profile database.

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod favorites;
mod playlists;
pub(crate) use playlists::edit_row;
pub(crate) mod reads;
mod scan;

use std::io;
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

pub use nori_local::{DevicePlaylist, Files, FoundFile, MediaSource, MusicPlace};

use super::{nowhere, Answer, FieldSpec, FormField, Provider, ProviderInfo, SignInCopy, Stream};
use crate::browse::{LibrarySection, ProfileRules, SettingsPart};
use crate::cache_policy::Read;
use crate::client::{Client, NetResult, Starrable, Write};
use crate::settings::{SavedServer, ServerKind};
use crate::stream::StreamQuality;
use crate::transport::Transport;
use crate::{Core, IngestStats};

/// A device's media library as its platform lists it, behind the platform's permission to read it:
/// Android's MediaStore. Rust reads the files at the paths it lists.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait DeviceMusic: Send + Sync {
    /// Every music file the library lists, with its size and time; None while it may not be read.
    fn list(&self) -> Result<Option<Vec<FoundFile>>, DeviceMusicFailure>;

    /// The album picture the library has for the music file at `path` (its own, or its folder's, which
    /// the library reads where the app may not), kept as a picture file the app reads; None without one.
    fn album_art(&self, path: String) -> Result<Option<String>, DeviceMusicFailure>;

    /// The playlists the library lists (the `.m3u` files in its folders), their songs by path.
    fn playlists(&self) -> Result<Vec<DevicePlaylist>, DeviceMusicFailure>;
}

/// Why the platform could not answer a [`DeviceMusic`] call (a permission taken back, a full disk).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error))]
pub enum DeviceMusicFailure {
    Failed { detail: String },
}

impl std::fmt::Display for DeviceMusicFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let DeviceMusicFailure::Failed { detail } = self;
        f.write_str(detail)
    }
}

impl std::error::Error for DeviceMusicFailure {}

#[cfg(feature = "ffi")]
impl From<uniffi::UnexpectedUniFFICallbackError> for DeviceMusicFailure {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        DeviceMusicFailure::Failed { detail: e.reason }
    }
}

/// The device's music a [`DeviceMusic`] lists, opened from disk.
pub(crate) struct Listed(pub(crate) Arc<dyn DeviceMusic>);

impl Files for Listed {
    fn place(&self) -> MusicPlace {
        MusicPlace::Device
    }

    /// A listing that failed tells nothing of what is there, as one not allowed.
    fn list(&self, _folders: &[String]) -> Option<Vec<FoundFile>> {
        self.0.list().unwrap_or_else(|e| {
            crate::alog::info(&format!("local: the device's music could not be listed: {e}"));
            None
        })
    }

    fn album_art(&self, music: &str) -> io::Result<Option<String>> {
        self.0.album_art(music.to_string()).map_err(io::Error::other)
    }

    fn playlists(&self) -> io::Result<Vec<DevicePlaylist>> {
        self.0.playlists().map_err(io::Error::other)
    }
}

/// A song's file on this device, which it plays from: read through its platform's [`Files`].
#[derive(Clone)]
pub struct SongFile {
    pub path: String,
    files: Arc<dyn Files>,
}

impl SongFile {
    pub(crate) fn paired(path: String, files: Arc<dyn Files>) -> Self {
        Self { path, files }
    }

    pub(crate) fn available(&self) -> bool {
        self.files.is_file(&self.path)
    }

    pub fn open(&self) -> io::Result<Box<dyn MediaSource>> {
        self.files.open(&self.path)
    }

    /// Its extension, which says what it holds.
    pub fn extension(&self) -> String {
        nori_local::extension(&self.path)
    }
}

/// How far a library's sync is: what it read of what there is to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SyncProgress {
    pub read: u32,
    /// None where how much there is to read is not known: a server reading only some of its music
    /// folders says no count for them.
    pub of: Option<u32>,
    pub unit: SyncUnit,
}

/// What a sync counts as it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SyncUnit {
    /// A library of files: the files it reads.
    Files,
    /// A server's library: the songs it lists, of those the server says it has.
    Songs,
}

impl SyncProgress {
    /// The share read, in whole percent: 0 only before one is read, 100 only once all are. None without
    /// a count of what there is to read.
    pub fn percent(&self) -> Option<u32> {
        let of = self.of?;
        Some(if of == 0 || self.read == 0 {
            0
        } else if self.read >= of {
            100
        } else {
            ((u64::from(self.read) * 100 + u64::from(of) / 2) / u64::from(of)).clamp(1, 99) as u32
        })
    }
}

/// The rules of a local profile.
fn rules() -> ProfileRules {
    use LibrarySection::*;
    use SettingsPart::*;
    ProfileRules {
        asks: false,
        account: false,
        subsonic: false,
        playlists: true,
        downloads: false,
        library_download: crate::settings_pages::LibraryDownload::Unsupported,
        radio: false,
        indexed: true,
        rescans: true,
        sections: vec![Albums, Favourites, Artists, Songs, Playlists, Smart, History, Genres, Decades, Folders],
        settings: vec![Profiles, ServerOptions, Look, Playback, Sound, Lyrics, Library, Devices, Storage, About],
        remote: true,
        measures: true,
        stars: true,
        stars_here: false,
        scrobbles: false,
        feed: false,
        mixes: true,
        shares: false,
        share_pages: false,
        signed_out: Vec::new(),
        needs_account: Vec::new(),
    }
}

/// A local profile open.
pub(crate) struct Local {
    /// The platform's files, every local profile's.
    files: Arc<dyn Files>,
    /// The files this profile reads ([`Files::of_profile`]): the platform's, or its own folder's alone.
    own: RwLock<Arc<dyn Files>>,
    /// The open profile's folders, where the user picks them.
    folders: RwLock<Vec<String>>,
    /// The sync running, if one is; a second waits for it.
    progress: Mutex<Option<SyncProgress>>,
    syncing: futures_util::lock::Mutex<()>,
}

impl Local {
    pub(crate) fn new(files: Arc<dyn Files>) -> Local {
        Local { own: RwLock::new(files.clone()), files, folders: RwLock::default(), progress: Mutex::default(), syncing: futures_util::lock::Mutex::new(()) }
    }
}

#[async_trait::async_trait]
impl Provider for Local {
    fn info(&self) -> ProviderInfo {
        let field = |what, advanced| FieldSpec { what, advanced };
        let fields = match self.files.place() {
            MusicPlace::Folders => vec![field(FormField::Name, false), field(FormField::Folders, false)],
            MusicPlace::Device => vec![field(FormField::Name, false)],
        };
        ProviderInfo { kind: ServerKind::Local, fields, sign_in: Vec::new(), identities: None, sign_in_copy: SignInCopy::Copied }
    }

    /// Nothing to fill: a profile that names no folders reads the platform's own.
    fn ready(&self, _: &SavedServer) -> bool {
        true
    }

    async fn check(&self, _: Arc<dyn Transport>, profile: SavedServer) -> NetResult<SavedServer> {
        if matches!(self.files.place(), MusicPlace::Folders) && profile.folders.is_empty() {
            return Ok(SavedServer { folders: self.files.default_folders(), ..profile });
        }
        Ok(profile)
    }

    fn rules(&self, _: &SavedServer, _: bool) -> ProfileRules {
        rules()
    }

    /// Its favorites are this device's own.
    fn lists_all_favorites(&self) -> bool {
        true
    }

    fn configure(&self, core: &Core, profile: &SavedServer) -> nori_model::Result<()> {
        core.serves(ServerKind::Local.id())?;
        *core.server.write() = crate::api::Server::default();
        *core.account.write() = None;
        *self.folders.write() = profile.folders.clone();
        *self.own.write() = self.files.of_profile(&profile.id).unwrap_or_else(|| self.files.clone());
        core.set_rules(rules());
        Ok(())
    }

    async fn read(&self, client: &Client, read: Read) -> NetResult<Option<Answer>> {
        let folders = if matches!(read, Read::FolderIndex) { self.folders.read().clone() } else { Vec::new() };
        Ok(reads::page(&client.core, read, &folders)?.map(|p| Answer::Page(Box::new(p))))
    }

    async fn write(&self, client: &Client, w: Write) -> NetResult<()> {
        match w {
            Write::Star { kind: Starrable::Playlist, .. } => Err(nowhere("place for a saved playlist")),
            Write::Star { kind, id, on } => Ok(reads::star(&client.core, kind, &id, on)?),
            change => playlists::write(&client.core, change),
        }
    }

    /// Its file; a song plays from it ([`Provider::file`]), never through a stream.
    fn stream(&self, client: &Client, id: String, _: StreamQuality) -> Stream {
        let url = reads::path(&client.core, &id).unwrap_or_default();
        Stream { url, quality: "0".into() }
    }

    /// The next song opens from its file: nothing is fetched ahead.
    fn ahead(&self) -> Option<usize> {
        Some(0)
    }

    fn holds(&self) -> nori_library::merged::SourceKind {
        nori_library::merged::SourceKind::Device
    }

    fn cover_address(&self, _core: &Core, cover: &str, _: u32) -> String {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = super::hosted::picture_path(_core, cover) {
            return self.own.read().cover_address(&path);
        }
        self.own.read().cover_address(cover)
    }

    fn file(&self, client: &Client, id: &str) -> Option<SongFile> {
        Some(SongFile { path: reads::path(&client.core, id)?, files: self.own.read().clone() })
    }

    async fn sync(&self, client: &Client) -> NetResult<IngestStats> {
        let _one = self.syncing.lock().await;
        let folders = self.folders.read().clone();
        let files = self.own.read().clone();
        let total = scan::scan(&client.core, &*files, &folders, |p| *self.progress.lock() = p).await;
        *self.progress.lock() = None;
        total
    }

    fn sync_progress(&self) -> Option<SyncProgress> {
        *self.progress.lock()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nori_local::testing::flac;
    use nori_testdir::TempDir;

    use super::*;
    use crate::browse::AlbumSort;
    use crate::cache_policy::Page;
    use crate::client::tests::{block, Fake};
    use crate::client::Starrable;
    use crate::providers::Kinds;

    /// The folder's files, music opened counted.
    struct Counted(nori_local::Disk, AtomicUsize);

    impl Files for Counted {
        fn place(&self) -> MusicPlace {
            self.0.place()
        }

        fn list(&self, folders: &[String]) -> Option<Vec<FoundFile>> {
            self.0.list(folders)
        }

        fn moved(&self, path: &str) -> Option<String> {
            self.0.moved(path)
        }

        fn root(&self) -> &str {
            self.0.root()
        }

        fn open(&self, path: &str) -> std::io::Result<Box<dyn nori_local::MediaSource>> {
            if nori_local::kind_of(path) == Some(nori_local::FileKind::Music) {
                self.1.fetch_add(1, Ordering::Relaxed);
            }
            self.0.open(path)
        }
    }

    fn put(dir: &Path, rel: &str, bytes: &[u8]) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    /// Two albums, one a compilation, a broken file, a cover and a playlist.
    fn library(dir: &Path) {
        let ann = |title: &str, n: &str| vec![format!("TITLE={title}"), "ARTIST=Ann".into(), "ALBUMARTIST=Ann".into(), "ALBUM=First".into(), format!("TRACKNUMBER={n}"), "GENRE=Jazz".into(), "DATE=1997".into()];
        fn tags(t: &[String]) -> Vec<&str> {
            t.iter().map(String::as_str).collect()
        }
        put(dir, "Ann/First/02.flac", &flac(550.0, &tags(&ann("Closing", "2")), None));
        put(dir, "Ann/First/01.flac", &flac(440.0, &tags(&ann("Opening", "1")), None));
        put(dir, "Ann/First/cover.jpg", b"jpeg");
        put(dir, "Hits/01.flac", &flac(660.0, &["TITLE=Up", "ARTIST=Cy", "ALBUM=Hits"], Some(b"png")));
        put(dir, "Hits/02.flac", &flac(770.0, &["TITLE=Down", "ARTIST=Di", "ALBUM=Hits"], None));
        put(dir, "Hits/broken.mp3", &b"no music here".repeat(64));
        put(dir, "lists/mix.m3u", b"#EXTM3U\n../Hits/02.flac\n../Ann/First/01.flac\n");
    }

    /// A client over a local profile reading `dir` through `files`.
    fn opened(dir: &Path, files: Arc<dyn Files>) -> Arc<Client> {
        opened_at("", dir, files)
    }

    /// [`opened`], its database kept at `db` (empty: in memory).
    fn opened_at(db: &str, dir: &Path, files: Arc<dyn Files>) -> Arc<Client> {
        let core = Core::new(db.into(), "l".into(), Arc::default()).unwrap();
        let kinds = Kinds::builtin();
        kinds.set_files(files);
        core.use_kinds(kinds);
        core.configure_profile(SavedServer { id: "l".into(), kind: ServerKind::Local, folders: vec![dir.to_string_lossy().into()], ..Default::default() }).unwrap();
        Client::new(core, Arc::new(Fake::default()), Default::default())
    }

    fn read(c: &Client, r: Read) -> Page {
        block(c.read_now(r)).unwrap()
    }

    fn titles(songs: &[crate::Song]) -> Vec<&str> {
        songs.iter().map(|s| s.title.as_str()).collect()
    }

    fn check_picked_playlist(c: &Arc<Client>, path: &Path, scanned: Vec<crate::Song>) {
        let list = crate::m3u::playlist_file_at(path, std::fs::read(path).unwrap()).remove(0);
        let matched = block(c.clone().playlist_link_match(list.songs, 0)).unwrap();
        assert_eq!(matched.found, scanned.into_iter().map(Some).collect::<Vec<_>>(), "picking the file finds the same songs as scanning it");
    }

    fn song(c: &Client, title: &str) -> crate::Song {
        let Page::Found { v } = read(c, Read::Search { query: title.into(), songs: 5, albums: 0, artists: 0 }) else { panic!() };
        v.songs.into_iter().find(|s| s.title == title).unwrap_or_else(|| panic!("{title} is found"))
    }

    #[test]
    fn a_scans_share_is_whole_and_never_rounds_to_none_or_all() {
        let share = |read, of| SyncProgress { read, of: Some(of), unit: SyncUnit::Files }.percent().unwrap();
        assert_eq!([share(0, 10), share(1, 1000), share(500, 1000), share(999, 1000), share(1000, 1000), share(0, 0)], [0, 1, 50, 99, 100, 0]);
        assert_eq!(SyncProgress { read: 5, of: None, unit: SyncUnit::Songs }.percent(), None, "nothing to share of");
    }

    #[test]
    fn local_playlist_edits_survive_scans_and_reopening() {
        use crate::sources::PlaylistChange;
        let dir = TempDir::new("local-edits");
        library(&dir);
        let db = dir.join("profile.db");
        let open = || opened_at(db.to_str().unwrap(), &dir, Arc::new(nori_local::Disk::folders()));
        let c = open();
        block(c.sync_library()).unwrap();
        let lists = |c: &Client| {
            let Page::Playlists { v } = read(c, Read::PlaylistList) else { panic!() };
            v
        };
        let detail = |c: &Client, p: &crate::Playlist| {
            let Page::PlaylistPage { v } = read(c, Read::PlaylistById { id: p.id.clone() }) else { panic!() };
            v
        };
        let file = lists(&c).remove(0);
        assert!(c.playlist_editable_in(&file, ""));
        let up = song(&c, "Up");
        let down = song(&c, "Down");
        block(c.clone().playlist_create("Trip".into(), vec![up.clone(), down.clone()])).unwrap();
        let p = lists(&c).into_iter().find(|p| p.name == "Trip").unwrap();
        let choices = block(c.clone().playlist_choices(vec![up.clone()])).unwrap();
        assert_eq!(choices.iter().find(|item| item.playlist.id == p.id).unwrap().holds, 1);
        assert!(block(c.write(Write::AddToPlaylist { id: p.id.clone(), song_ids: vec![up.id.clone(), "ext-missing".into()] })).is_err());
        assert_eq!(titles(&detail(&c, &p).songs), ["Up", "Down"]);
        // A legacy reader still gets the entire playlist. A cursor may only continue
        // through the original version, even if the offset is valid after an edit.
        use nori_remote::wire::{CatalogSelection, HostPage, HostRead};
        let page = |selection| block(super::super::hosted::answer_catalog(&c, HostRead::Playlist { id: p.id.clone() }, selection, 1));
        let HostPage::Playlist { songs, next: None, .. } = page(None).unwrap() else { panic!("expected the whole list") };
        assert_eq!(titles(&songs), ["Up", "Down"]);
        let HostPage::Playlist { songs, next: Some(cursor), .. } = page(Some(CatalogSelection::Playlist { after: None })).unwrap() else { panic!("expected a cursor") };
        assert_eq!(titles(&songs), ["Up"]);
        let change = |p: &crate::Playlist, change| block(c.clone().playlist_change(p.clone(), change)).unwrap();
        change(&p, PlaylistChange::Add { songs: vec![up.clone()] });
        assert!(page(Some(CatalogSelection::Playlist { after: Some(cursor) })).is_err());
        change(&p, PlaylistChange::Move { songs: vec![up.id.clone(), down.id.clone(), up.id.clone()], from: 0, to: 1 });
        assert_eq!(titles(&detail(&c, &p).songs), ["Down", "Up", "Up"]);
        change(&p, PlaylistChange::Edit { songs: vec![down.id.clone(), up.id.clone(), up.id.clone()], index: 1, edit: crate::menus::PlaylistEdit::Remove });
        change(&file, PlaylistChange::Details { name: "Road".into(), cover: None });
        let d = detail(&c, &p);
        let text = crate::m3u::export(&d.playlist, &d.songs).unwrap();
        let mut entries = crate::m3u::m3u_parse(text.clone());
        entries[0].title = "obsolete title".into();
        assert_eq!(titles(&block(c.clone().playlist_link_match(entries, 0)).unwrap().found.into_iter().flatten().collect::<Vec<_>>()), ["Down", "Up"]);
        put(&dir, "lists/export.m3u8", text.as_bytes());
        drop(c);
        let c = open();
        block(c.sync_library()).unwrap();
        assert_eq!(lists(&c).len(), 3);
        assert_eq!(detail(&c, &file).playlist.name, "Road");
        assert_eq!(titles(&detail(&c, &p).songs), ["Down", "Up"]);
        let exported = lists(&c).into_iter().find(|item| item.id != p.id && item.id != file.id).unwrap();
        assert_eq!(titles(&detail(&c, &exported).songs), ["Down", "Up"]);
        for list in [file, p] {
            block(c.clone().playlist_change(list, PlaylistChange::Delete)).unwrap();
        }
        put(&dir, "lists/mix.m3u", b"../Hits/01.flac\n");
        block(c.sync_library()).unwrap();
        assert_eq!(lists(&c).len(), 1);
        assert_eq!(std::fs::read(dir.join("lists/mix.m3u")).unwrap(), b"../Hits/01.flac\n");
    }

    #[test]
    fn a_damaged_local_playlist_leaves_the_others_searchable() {
        let dir = TempDir::new("local-playlist-damage");
        library(&dir);
        let db = dir.join("profile.db");
        let open = || opened_at(db.to_str().unwrap(), &dir, Arc::new(nori_local::Disk::folders()));
        let c = open();
        block(c.sync_library()).unwrap();
        let Page::Playlists { mut v } = read(&c, Read::PlaylistList) else { panic!() };
        let file = v.remove(0);
        block(c.write(Write::RenamePlaylist { id: file.id.clone(), name: "Road".into() })).unwrap();
        block(c.clone().playlist_create("Trip".into(), vec![song(&c, "Up")])).unwrap();
        let key = format!("local_list/{}", file.id);
        let edit: Vec<u8> = c.core.db.lock().query_row("SELECT value FROM kv WHERE server=sid() AND key=?1", [&key], |r| r.get(0)).unwrap();
        let damage = |c: &Client, key: &str| {
            assert_eq!(c.core.db.lock().execute("UPDATE kv SET value=x'ff' WHERE server=sid() AND key=?1", [key]).unwrap(), 1);
        };
        damage(&c, &key);
        drop(c);

        let c = open();
        let Page::Playlists { v } = read(&c, Read::PlaylistList) else { panic!() };
        assert_eq!(v.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Trip"], "the damaged edit still hides the original file");
        assert!(block(c.write(Write::RenamePlaylist { id: file.id, name: "New".into() })).is_err());
        let Page::Found { v } = read(&c, Read::Search { query: "Trip".into(), songs: 5, albums: 0, artists: 0 }) else { panic!() };
        assert_eq!(v.playlists[0].name, "Trip");

        crate::db::kv_put(&c.core.db.lock(), &key, &edit).unwrap();
        damage(&c, scan::PLAYLISTS);
        let Page::Playlists { v } = read(&c, Read::PlaylistList) else { panic!() };
        let mut names: Vec<_> = v.iter().map(|p| p.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["Road", "Trip"], "saved playlists are independent of the scanned listing");
    }

    #[test]
    fn first_edit_of_a_scanned_playlist_keeps_songs_on_a_missing_drive() {
        use crate::sources::PlaylistChange;
        let dir = TempDir::new("local-playlist-drive");
        let music = dir.join("music");
        library(&music);
        put(&music, "lists/mix.m3u", b"../Hits/02.flac\n../Ann/First/01.flac\n../Hits/02.flac\n");
        put(&music, "lists/hits.m3u", b"../Hits/01.flac\n");
        let c = opened(&music, Arc::new(nori_local::Disk::folders()));
        block(c.sync_library()).unwrap();

        let drive = music.join("Hits");
        std::fs::rename(&drive, dir.join("away")).unwrap();
        std::fs::create_dir(&drive).unwrap();
        block(c.sync_library()).unwrap();
        let Page::Playlists { v } = read(&c, Read::PlaylistList) else { panic!() };
        assert_eq!(v.iter().map(|p| (p.name.as_str(), p.song_count)).collect::<Vec<_>>(), [("mix", Some(1))]);
        let mix = v[0].clone();
        block(c.clone().playlist_change(mix.clone(), PlaylistChange::Details { name: "Road".into(), cover: None })).unwrap();

        std::fs::remove_dir(&drive).unwrap();
        std::fs::rename(dir.join("away"), &drive).unwrap();
        block(c.sync_library()).unwrap();
        let Page::PlaylistPage { v } = read(&c, Read::PlaylistById { id: mix.id }) else { panic!() };
        assert_eq!(v.playlist.name, "Road");
        assert_eq!(titles(&v.songs), ["Down", "Opening", "Down"]);
    }

    #[test]
    fn editing_visible_rows_preserves_missing_files_and_rejects_an_older_order() {
        use crate::menus::PlaylistEdit;
        use crate::sources::PlaylistChange;
        let dir = TempDir::new("playlist-rows");
        library(&dir);
        let c = opened(&dir, Arc::new(nori_local::Disk::folders()));
        block(c.sync_library()).unwrap();
        let up = song(&c, "Up");
        let down = song(&c, "Down");
        let missing = song(&c, "Opening");
        let original = vec![up.id.clone(), missing.id.clone(), down.id.clone()];
        block(c.clone().playlist_create("Trip".into(), vec![up.clone(), missing.clone(), down.clone()])).unwrap();
        let Page::Playlists { v } = read(&c, Read::PlaylistList) else { panic!() };
        let p = v.into_iter().find(|p| p.name == "Trip").unwrap();
        let stored = || playlists::get(&c.core.db.lock(), &p.id).unwrap().unwrap().songs;
        let change = |edit| block(c.clone().playlist_change(p.clone(), edit));

        std::fs::remove_file(dir.join("Ann/First/01.flac")).unwrap();
        block(c.sync_library()).unwrap();
        let stale = change(PlaylistChange::Edit { songs: original.clone(), index: 1, edit: PlaylistEdit::Remove });
        assert!(matches!(stale, Err(crate::transport::NetError::PlaylistChanged)));
        assert_eq!(stored(), original);
        let Page::PlaylistPage { v } = read(&c, Read::PlaylistById { id: p.id.clone() }) else { panic!() };
        assert_eq!(titles(&v.songs), ["Up", "Down"]);
        change(PlaylistChange::Move { songs: vec![up.id.clone(), down.id.clone()], from: 0, to: 1 }).unwrap();
        assert_eq!(stored(), [missing.id.clone(), down.id.clone(), up.id.clone()]);
        change(PlaylistChange::Edit { songs: vec![down.id.clone(), up.id], index: 1, edit: PlaylistEdit::Remove }).unwrap();
        assert_eq!(stored(), [missing.id, down.id]);
    }

    #[test]
    fn a_local_genre_lists_albums_tagged_by_their_songs() {
        let dir = TempDir::new("local-genre-albums");
        put(&dir, "Hits/01.flac", &flac(660.0, &["TITLE=Up", "ARTIST=Cy", "ALBUM=Hits", "GENRE=Jazz; Fusion"], None));
        put(&dir, "Hits/02.flac", &flac(770.0, &["TITLE=Down", "ARTIST=Di", "ALBUM=Hits", "GENRE=Jazz; fusion"], None));
        put(&dir, "First/01.flac", &flac(440.0, &["TITLE=Opening", "ARTIST=Ann", "ALBUM=First", "GENRE=Jazz"], None));
        let c = opened(&dir, Arc::new(nori_local::Disk::folders()));
        block(c.sync_library()).unwrap();

        let genres = block(c.browse_children("genres".into(), 0, 100));
        let fusion = genres.folders.into_iter().find(|f| f.title.eq_ignore_ascii_case("Fusion")).unwrap();
        assert_eq!(fusion.songs, Some(2));
        let albums = |id: String| block(c.browse_children(id, 0, 100)).folders.into_iter().map(|f| f.title).collect::<Vec<_>>();
        assert_eq!(albums(fusion.id), ["Hits"]);
        assert_eq!(albums("genre:Jazz".into()), ["First", "Hits"]);
    }

    #[test]
    fn a_folder_reads_as_a_library() {
        let dir = TempDir::new("local-library");
        library(&dir);
        let c = opened(&dir, Arc::new(nori_local::Disk::folders()));
        let n = block(c.sync_library()).unwrap();
        assert_eq!((n.artists, n.albums, n.songs), (3, 2, 4), "the broken file is left out");
        assert_eq!(c.sync_progress(), None);
        let Page::Albums { v } = read(&c, Read::AlbumList { kind: AlbumSort::ByName, size: 10, offset: 0, genre: None }) else { panic!() };
        assert_eq!(v.iter().map(|a| (a.name.as_str(), a.artist.as_str(), a.is_compilation)).collect::<Vec<_>>(), [("First", "Ann", false), ("Hits", "Cy, Di", true)]);
        let Page::AlbumPage { v: first } = read(&c, Read::AlbumById { id: v[0].id.clone() }) else { panic!() };
        assert_eq!(titles(&first.songs), ["Opening", "Closing"]);
        let cover = dir.join("Ann/First/cover.jpg").to_string_lossy().into_owned();
        assert_eq!(first.album.cover_art.as_deref(), Some(cover.as_str()));
        assert_eq!(c.core.cover_address(cover.clone(), 300).as_deref(), Some(format!("file://{cover}").as_str()));
        assert_eq!(nori_local::cover_bytes(&cover).unwrap(), b"jpeg");
        let up = song(&c, "Up");
        assert_eq!(nori_local::cover_bytes(up.cover_art.as_deref().unwrap()).unwrap(), b"png", "the picture the file holds");
        assert_eq!(c.file_of(&crate::ItemKey::own(&up.id)).map(|f| f.path), Some(dir.join("Hits/01.flac").to_string_lossy().into_owned()));

        let Page::Artists { v: artists } = read(&c, Read::ArtistIndex) else { panic!() };
        assert_eq!(artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Ann", "Cy", "Di"]);
        let Page::ArtistPage { v: cy } = read(&c, Read::ArtistById { id: artists[1].id.clone() }) else { panic!() };
        assert!(cy.albums.is_empty() && titles(&cy.songs) == ["Up"], "a compilation's artist shows its songs");
        let Page::Genres { v } = read(&c, Read::GenreList) else { panic!() };
        assert_eq!(v.iter().map(|g| (g.name.as_str(), g.song_count, g.album_count)).collect::<Vec<_>>(), [("Jazz", 2, 1)]);

        let Page::Playlists { v } = read(&c, Read::PlaylistList) else { panic!() };
        assert_eq!(v.iter().map(|p| (p.name.as_str(), p.song_count)).collect::<Vec<_>>(), [("mix", Some(2))]);
        let Page::Found { v: found_mix } = read(&c, Read::Search { query: "mix".into(), songs: 5, albums: 5, artists: 5 }) else { panic!() };
        assert_eq!(found_mix.playlists, v, "summed up as the list shows it");
        let Page::Found { v: none } = read(&c, Read::Search { query: "opening".into(), songs: 5, albums: 5, artists: 5 }) else { panic!() };
        assert!(none.playlists.is_empty() && titles(&none.songs) == ["Opening"]);
        assert_eq!(c.core.local_search("mix".into(), 5).unwrap().playlists.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["mix"]);
        let Page::PlaylistPage { v } = read(&c, Read::PlaylistById { id: v[0].id.clone() }) else { panic!() };
        assert_eq!(titles(&v.songs), ["Down", "Opening"]);
        check_picked_playlist(&c, &dir.join("lists/mix.m3u"), v.songs);

        let Page::Artists { v: roots } = read(&c, Read::FolderIndex) else { panic!() };
        assert_eq!(roots.iter().map(crate::Artist::holds_folders).collect::<Vec<_>>(), [Some(true)], "a root says it holds folders");
        let Page::DirectoryPage { v: top } = read(&c, Read::FolderById { id: roots[0].id.clone() }) else { panic!() };
        assert_eq!((top.folders.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), top.songs.len()), (vec!["Ann", "Hits"], 0), "folders without music are left out");
        assert_eq!(top.folders[1].holds_folders(), Some(false), "a folder of songs only says so before it is read");
        let Page::DirectoryPage { v: hits } = read(&c, Read::FolderById { id: top.folders[1].id.clone() }) else { panic!() };
        assert_eq!(titles(&hits.songs), ["Up", "Down"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_picked_playlist_matches_a_folder_with_a_colon() {
        let dir = TempDir::new("local-colon");
        put(&dir, "Bach: Cello Suites/01.flac", &flac(440.0, &["TITLE=Prelude", "ARTIST=Bach"], None));
        put(&dir, "mix.m3u", b"Bach: Cello Suites/01.flac\n");
        let c = opened(&dir, Arc::new(nori_local::Disk::folders()));
        block(c.sync_library()).unwrap();
        let Page::Playlists { v } = read(&c, Read::PlaylistList) else { panic!() };
        let Page::PlaylistPage { v } = read(&c, Read::PlaylistById { id: v[0].id.clone() }) else { panic!() };
        assert_eq!(titles(&v.songs), ["Prelude"]);
        check_picked_playlist(&c, &dir.join("mix.m3u"), v.songs);
    }

    #[test]
    fn file_uris_keep_their_places_in_scanned_and_picked_playlists() {
        let dir = TempDir::new("local-uri");
        let first = "東京/01 #1+100%.flac";
        put(&dir, first, &flac(440.0, &["TITLE=Opening"], None));
        put(&dir, "02%20.flac", &flac(550.0, &["TITLE=Closing"], None));
        put(&dir, "mix.m3u8", b"02%20.flac\n");
        let files = Arc::new(nori_local::Disk::folders());
        let c = opened(&dir, files.clone());
        block(c.sync_library()).unwrap();

        // The previous scanner saw this file but kept only the plain path.
        let uri = url::Url::from_file_path(dir.join(first)).unwrap();
        put(&dir, "mix.m3u8", format!("{uri}\n02%20.flac\n{uri}\n").as_bytes());
        let folders = [dir.to_string_lossy().into_owned()];
        let list = files.list(&folders).unwrap().into_iter().find(|f| f.path.ends_with("mix.m3u8")).unwrap();
        c.core.kv_put("local_others", &format!("{}\u{1f}{}\u{1f}{}", list.path, list.size, list.modified_ms));
        block(c.sync_library()).unwrap();
        let Page::Playlists { v } = read(&c, Read::PlaylistList) else { panic!() };
        let Page::PlaylistPage { v } = read(&c, Read::PlaylistById { id: v[0].id.clone() }) else { panic!() };
        assert_eq!(titles(&v.songs), ["Opening", "Closing", "Opening"]);
        let export = crate::m3u::export(&v.playlist, &v.songs).unwrap();
        let paths: Vec<_> = v.songs.iter().map(|s| s.path.as_deref().unwrap()).collect();
        assert_eq!(nori_local::playlist::parse(&list.path, &export).paths, paths);
        check_picked_playlist(&c, Path::new(&list.path), v.songs);
        block(scan::scan(&c.core, &*files, &folders, |_| panic!("already indexed"))).unwrap();
    }

    /// A file moved to another folder, renamed and tagged anew is the same song: its plays and seal stay.
    #[test]
    fn a_moved_renamed_file_keeps_its_plays_and_seal() {
        let dir = TempDir::new("local-moved");
        library(&dir);
        let c = opened(&dir, Arc::new(nori_local::Disk::folders()));
        block(c.sync_library()).unwrap();
        let opening = song(&c, "Opening");
        block(c.write(Write::Star { kind: Starrable::Song, id: opening.id.clone(), on: true })).unwrap();
        // The test's files last a second; a listen is a song's whole length.
        crate::history::tests::listen(&c.core, &crate::Song { duration: 200, ..opening.clone() }, crate::history::tests::NOW - 1000);
        std::fs::remove_file(dir.join("Ann/First/01.flac")).unwrap();
        put(&dir, "Moved/opening (remaster).flac", &flac(440.0, &["TITLE=Opening (Remaster)", "ARTIST=Ann", "ALBUM=First"], None));
        std::fs::remove_file(dir.join("Hits/02.flac")).unwrap();
        block(c.sync_library()).unwrap();
        let moved = song(&c, "Opening (Remaster)");
        assert_eq!((moved.id.as_str(), moved.starred), (opening.id.as_str(), true));
        let Page::StarredPage { v } = read(&c, Read::StarredItems) else { panic!() };
        assert_eq!(titles(&v.songs), ["Opening (Remaster)"]);
        let (plays, _) = c.core.history_recent(10, None, false).unwrap();
        assert_eq!(plays.iter().map(|p| p.song.id.as_str()).collect::<Vec<_>>(), [opening.id.as_str()]);
        let Page::Found { v } = read(&c, Read::Search { query: "down".into(), songs: 5, albums: 5, artists: 5 }) else { panic!() };
        assert!(v.songs.is_empty(), "a deleted file's song is gone");
    }

    #[test]
    fn a_renamed_copy_keeps_its_id_and_seal_while_another_is_missing() {
        let dir = TempDir::new("local-moved-copy");
        let music = dir.join("music");
        // Without a title tag, the two identical files are searchable by name.
        let track = flac(440.0, &["ARTIST=Ann", "ALBUM=First"], None);
        put(&music, "Archive.flac", &track);
        put(&music, "Library.flac", &track);
        let c = opened(&music, Arc::new(nori_local::Disk::folders()));
        block(c.sync_library()).unwrap();
        let archive_id = song(&c, "Archive").id;
        let library_id = song(&c, "Library").id;
        star(&c, Starrable::Song, &library_id);

        std::fs::rename(music.join("Archive.flac"), dir.join("Archive.flac")).unwrap();
        assert_eq!(block(c.sync_library()).unwrap().songs, 1);
        std::fs::rename(music.join("Library.flac"), music.join("Renamed.flac")).unwrap();
        block(c.sync_library()).unwrap();
        let renamed = song(&c, "Renamed");
        assert_eq!((renamed.id, renamed.starred), (library_id, true));

        std::fs::rename(dir.join("Archive.flac"), music.join("Archive.flac")).unwrap();
        assert_eq!(block(c.sync_library()).unwrap().songs, 2);
        assert_eq!(song(&c, "Archive").id, archive_id);
        assert_eq!(starred(&c), ["Renamed"]);
    }

    /// A deleted file's song id is never given to another file: what names it (its plays, a saved queue,
    /// its AutoMix analysis, a mix exclusion, its lyrics) doesn't take that file for it. A database as
    /// 1.2.1 left it, which kept no record of the ids given, holds them too.
    #[test]
    fn a_deleted_files_id_is_not_given_again() {
        let play: fn(&Client, &crate::Song) = |c, s| crate::history::tests::listen(&c.core, &crate::Song { duration: 200, ..s.clone() }, crate::history::tests::NOW - 1000);
        type Use = fn(&Client, &crate::Song);
        let named: [(bool, &str, Use); 8] = [
            (false, "a play", play),
            (true, "a play", play),
            (true, "a saved queue", |c, s| c.core.save_queue(crate::PlayQueue { songs: vec![s.clone()], ..Default::default() }).unwrap()),
            (true, "a mixed playlist", |c, s| {
                c.core.mixed_playlist_create("Mix".into(), vec![s.clone()]).unwrap();
            }),
            (true, "an analysis", |c, s| crate::automix::store::put(&c.core.db.lock(), &crate::TrackAnalysis { song_id: s.id.clone(), ..Default::default() }).unwrap()),
            (true, "a vocal curve", |c, s| {
                c.core.db.lock().execute("INSERT INTO vocal_curve(server, song_id, curve) VALUES(sid(), ?1, x'00')", [&s.id]).unwrap();
            }),
            (true, "a mix exclusion", |c, s| c.core.mix_excluded_set(crate::ItemKey { source: None, id: s.id.clone() }, true).unwrap()),
            (true, "its lyrics", |c, s| c.core.cache_put(format!("page:lyrics/{}", s.id), b"x".to_vec()).unwrap()),
        ];
        for (as_1_2_1, what, name) in named {
            let dir = TempDir::new("local-ids");
            let music = dir.join("music");
            put(&music, "a.flac", &flac(440.0, &["TITLE=Gone", "ARTIST=Ann", "ALBUM=One"], None));
            let c = opened_at(&dir.join("nori.db").to_string_lossy(), &music, Arc::new(nori_local::Disk::folders()));
            block(c.sync_library()).unwrap();
            let gone = song(&c, "Gone");
            name(&c, &gone);
            std::fs::remove_file(music.join("a.flac")).unwrap();
            block(c.sync_library()).unwrap();
            if as_1_2_1 {
                c.core.db.lock().execute("DELETE FROM kv WHERE key=?1", [scan::ROWS]).unwrap();
            }
            put(&music, "b.flac", &flac(550.0, &["TITLE=Other", "ARTIST=Cy", "ALBUM=Two"], None));
            block(c.sync_library()).unwrap();
            assert_ne!(song(&c, "Other").id, gone.id, "named by {what}, as 1.2.1 left it: {as_1_2_1}");
            assert!(c.core.history_recent(10, None, false).unwrap().0.is_empty(), "the gone song's plays are no other song's");
        }
    }

    /// A sync stopped after it kept the files it read but before it indexed them (the app quit, the power
    /// went) is finished by the next, though no file changed since.
    #[test]
    fn a_sync_stopped_before_indexing_is_finished_by_the_next() {
        let dir = TempDir::new("local-stopped");
        library(&dir);
        let c = opened(&dir, Arc::new(nori_local::Disk::folders()));
        block(c.sync_library()).unwrap();
        put(&dir, "New/01.flac", &flac(880.0, &["TITLE=Fresh", "ARTIST=Ed", "ALBUM=New"], None));
        c.core.db.lock().execute_batch("CREATE TEMP TRIGGER stopped BEFORE INSERT ON items BEGIN SELECT RAISE(ABORT, 'stopped'); END;").unwrap();
        assert!(block(c.sync_library()).is_err());
        c.core.db.lock().execute_batch("DROP TRIGGER stopped").unwrap();
        block(c.sync_library()).unwrap();
        assert_eq!(c.core.index_size().unwrap().songs, 5);
        song(&c, "Fresh");
    }

    /// A folder that can't be read (a drive unplugged, a permission taken back) leaves the library as it
    /// was, seals and all; read again, it is the same library.
    #[test]
    fn an_unreadable_folder_keeps_the_library() {
        let dir = TempDir::new("local-unreadable");
        let music = dir.join("music");
        library(&music);
        let c = opened(&music, Arc::new(nori_local::Disk::folders()));
        block(c.sync_library()).unwrap();
        std::fs::write(music.join("broken.flac"), b"not an audio file").unwrap();
        assert_eq!(block(c.sync_library()).unwrap().skipped_files, 1);
        let up = song(&c, "Up");
        block(c.write(Write::Star { kind: Starrable::Song, id: up.id.clone(), on: true })).unwrap();
        std::fs::rename(&music, dir.join("away")).unwrap();
        assert!(matches!(block(c.sync_library()), Err(crate::transport::NetError::LocalScan { .. })));
        assert_eq!(c.core.index_size().unwrap().songs, 4, "nothing dropped");
        std::fs::rename(dir.join("away"), &music).unwrap();
        block(c.sync_library()).unwrap();
        let back = song(&c, "Up");
        assert_eq!((back.id, back.starred), (up.id, true));
    }

    fn starred(c: &Client) -> Vec<String> {
        let Page::StarredPage { v } = read(c, Read::StarredItems) else { panic!() };
        v.songs.iter().map(|s| s.title.clone()).chain(v.albums.iter().map(|a| a.name.clone())).collect()
    }

    fn star(c: &Client, kind: Starrable, id: &str) {
        block(c.write(Write::Star { kind, id: id.into(), on: true })).unwrap();
    }

    /// A drive not there leaves its mount point empty: the library is empty until it is back, and then it is
    /// the one it was, no file read again.
    #[test]
    fn a_drive_that_comes_back_is_the_library_it_was() {
        let dir = TempDir::new("local-mount");
        let music = dir.join("music");
        library(&music);
        let files = Arc::new(Counted(nori_local::Disk::folders(), AtomicUsize::new(0)));
        let c = opened(&music, files.clone());
        block(c.sync_library()).unwrap();
        let up = song(&c, "Up");
        star(&c, Starrable::Song, &up.id);
        star(&c, Starrable::Album, up.album_id.as_deref().unwrap());
        block(c.clone().playlist_create("Trip".into(), vec![up.clone(), song(&c, "Opening")])).unwrap();
        std::fs::rename(&music, dir.join("away")).unwrap();
        std::fs::create_dir(&music).unwrap();
        assert_eq!(block(c.sync_library()).unwrap().songs, 0);
        assert_eq!(block(c.sync_library()).unwrap().songs, 0, "and again while it is away");
        std::fs::remove_dir(&music).unwrap();
        std::fs::rename(dir.join("away"), &music).unwrap();
        let read_before = files.1.load(Ordering::Relaxed);
        assert_eq!(block(c.sync_library()).unwrap().songs, 4);
        assert_eq!(files.1.load(Ordering::Relaxed), read_before + 1, "only the file that is no music");
        assert_eq!(song(&c, "Up").id, up.id);
        assert_eq!(starred(&c), ["Up", "Hits"]);
        let Page::Playlists { v } = read(&c, Read::PlaylistList) else { panic!() };
        assert_eq!(v.iter().map(|p| (p.name.as_str(), p.song_count)).collect::<Vec<_>>(), [("mix", Some(2)), ("Trip", Some(2))]);
    }

    /// A drive that fails while it is read tells nothing of the files not read: they are read at the next
    /// scan, and a song whose file can't be read for a moment stays.
    #[test]
    fn files_that_could_not_be_read_are_read_again() {
        /// Its files under a folder fail: to open, or part way.
        struct Failing(nori_local::Disk, parking_lot::Mutex<Option<bool>>);
        struct Cut(Box<dyn nori_local::MediaSource>, u64);
        impl std::io::Read for Cut {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(buf)?;
                self.1 += n as u64;
                if self.1 > 100 { Err(std::io::Error::other("the device is gone")) } else { Ok(n) }
            }
        }
        impl std::io::Seek for Cut {
            fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
                self.0.seek(to)
            }
        }
        impl nori_local::MediaSource for Cut {
            fn is_seekable(&self) -> bool {
                true
            }

            fn byte_len(&self) -> Option<u64> {
                self.0.byte_len()
            }
        }
        impl Files for Failing {
            fn place(&self) -> MusicPlace {
                self.0.place()
            }

            fn list(&self, folders: &[String]) -> Option<Vec<FoundFile>> {
                self.0.list(folders)
            }

            fn open(&self, path: &str) -> std::io::Result<Box<dyn nori_local::MediaSource>> {
                match *self.1.lock() {
                    Some(true) if path.contains("Hits") => Err(std::io::Error::other("the device is gone")),
                    Some(false) if path.contains("Hits") => Ok(Box::new(Cut(self.0.open(path)?, 0))),
                    _ => self.0.open(path),
                }
            }
        }
        for opens in [true, false] {
            let dir = TempDir::new("local-dropped");
            library(&dir);
            let files = Arc::new(Failing(nori_local::Disk::folders(), parking_lot::Mutex::new(Some(opens))));
            let c = opened(&dir, files.clone());
            let read = block(c.sync_library()).unwrap();
            assert_eq!((read.songs, read.skipped_files), (2, 3));
            *files.1.lock() = None;
            assert_eq!(block(c.sync_library()).unwrap().songs, 4, "read once the drive is back");
            let up = song(&c, "Up");
            star(&c, Starrable::Song, &up.id);
            put(&dir, "Hits/01.flac", &flac(660.0, &["TITLE=Up Again", "ARTIST=Cy", "ALBUM=Hits"], None));
            *files.1.lock() = Some(opens);
            assert_eq!(block(c.sync_library()).unwrap().songs, 4);
            assert_eq!(starred(&c), ["Up"], "as it was kept");
            *files.1.lock() = None;
            block(c.sync_library()).unwrap();
            assert_eq!((starred(&c), song(&c, "Up Again").id), (vec!["Up Again".to_string()], up.id));
        }
    }

    #[test]
    fn an_unchanged_device_folder_reads_each_kept_row_once() {
        use rusqlite::trace::{TraceEvent, TraceEventCodes};
        static ROWS: AtomicUsize = AtomicUsize::new(0);

        struct Device;
        impl Files for Device {
            fn place(&self) -> MusicPlace {
                MusicPlace::Device
            }

            fn root(&self) -> &str {
                "/app/Documents"
            }

            fn list(&self, _: &[String]) -> Option<Vec<FoundFile>> {
                Some((0..100).map(|i| FoundFile { path: format!("{}/音楽/{i}.flac", self.root()), size: 1, modified_ms: 1 }).collect())
            }
        }

        let c = opened(Path::new(Device.root()), Arc::new(Device));
        let files = Device.list(&[]).unwrap();
        {
            let db = c.core.db.lock();
            let tags = crate::db::pack(&nori_local::tags::Tags::default()).unwrap();
            for f in &files {
                db.execute("INSERT INTO local_files(server, path, size, modified, fingerprint, added, tags) VALUES(sid(), ?1, 1, 1, 1, 1, ?2)", rusqlite::params![f.path, tags]).unwrap();
            }
        }
        // Build the index from saved tags, then trace only the unchanged rescan.
        assert_eq!(block(scan::scan(&c.core, &Device, &[], |_| {})).unwrap().songs as usize, files.len());
        c.core.db.lock().trace_v2(TraceEventCodes::SQLITE_TRACE_ROW, Some(|event: TraceEvent| {
            let TraceEvent::Row(stmt) = event else { return };
            if stmt.sql().contains("FROM local_files") {
                ROWS.fetch_add(1, Ordering::Relaxed);
            }
        })).unwrap();
        let size = block(scan::scan(&c.core, &Device, &[], |_| panic!("nothing changed"))).unwrap();
        c.core.db.lock().trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent)>).unwrap();
        assert_eq!(size.songs as usize, files.len());
        assert_eq!(ROWS.load(Ordering::Relaxed), files.len());
    }

    /// iOS moves the app's folder at each update: no file is read again, and what is known by its folder,
    /// an album without an album artist and a playlist changed in nori, stays what it was. So it does
    /// coming from a version that named them by the whole path.
    #[test]
    fn a_moved_app_folder_keeps_everything() {
        use crate::sources::PlaylistChange;
        for old_ids in [true, false] {
            let dir = TempDir::new("local-app-folder");
            let db = dir.join("nori.db").to_string_lossy().into_owned();
            let at = |install: &str| dir.join(install).join("Documents");
            library(&at("A"));
            let open = |install: &str| {
                let files = Arc::new(Counted(nori_local::Disk::device(at(install).to_string_lossy().into()), AtomicUsize::new(0)));
                (opened_at(&db, &at(install), files.clone()), files)
            };
            let lists = |c: &Client| {
                let Page::Playlists { v } = read(c, Read::PlaylistList) else { panic!() };
                v
            };
            {
                let (c, _) = open("A");
                block(c.sync_library()).unwrap();
                star(&c, Starrable::Album, song(&c, "Up").album_id.as_deref().unwrap());
                let list = lists(&c).remove(0);
                block(c.clone().playlist_change(list.clone(), PlaylistChange::Details { name: "Road".into(), cover: None })).unwrap();
                if old_ids {
                    // As a version that named both by their whole paths left them.
                    let (album, file) = (format!("folder\u{1f}{}\u{1f}hits", at("A").join("Hits").display()), at("A").join("lists/mix.m3u"));
                    let hex = |text: &str| nori_local::playlist::id(text).trim_start_matches("local-pl-").to_string();
                    let c = c.core.db.lock();
                    c.execute("UPDATE local_sealed SET id=?1 WHERE kind=1", [format!("local-al-{}", hex(&album))]).unwrap();
                    c.execute("UPDATE items SET id=?1 WHERE kind=1 AND name='Hits'", [format!("local-al-{}", hex(&album))]).unwrap();
                    c.execute("UPDATE kv SET key='local_list/'||?1 WHERE key='local_list/'||?2", [nori_local::playlist::id(&file.to_string_lossy()), list.id]).unwrap();
                    c.execute("DELETE FROM kv WHERE key='local_rooted'", []).unwrap();
                }
            }
            std::fs::rename(dir.join("A"), dir.join("B")).unwrap();
            let (c, files) = open("B");
            assert!(files.is_file(&at("A").join("Hits/01.flac").to_string_lossy()), "available at its old path before a scan");
            assert_eq!(block(c.sync_library()).unwrap().songs, 4);
            assert_eq!(files.1.load(Ordering::Relaxed), 0, "no file is read again");
            assert_eq!(starred(&c), ["Hits"], "named by whole paths: {old_ids}");
            assert_eq!(lists(&c).iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Road"]);
            assert_eq!(song(&c, "Up").path.as_deref(), at("B").join("Hits/01.flac").to_str());
        }
    }

    /// A repaired database keeps no index: the next sync makes it again from what it kept of the files,
    /// none read again, each song with the id it had and every seal where it was.
    #[test]
    fn a_repaired_database_gets_its_library_back() {
        let dir = TempDir::new("local-repaired");
        let music = dir.join("music");
        library(&music);
        let db = dir.join("nori.db").to_string_lossy().into_owned();
        let files = Arc::new(Counted(nori_local::Disk::folders(), AtomicUsize::new(0)));
        let ids = |c: &Client| ["Opening", "Closing", "Up", "Down"].map(|title| song(c, title).id);
        let sealed = |c: &Client| {
            let Page::StarredPage { v } = read(c, Read::StarredItems) else { panic!() };
            (titles(&v.songs).join(","), v.albums.iter().map(|a| a.name.clone()).collect::<Vec<_>>().join(","))
        };
        let before = {
            let c = opened_at(&db, &music, files.clone());
            block(c.sync_library()).unwrap();
            let up = song(&c, "Up");
            block(c.write(Write::Star { kind: Starrable::Song, id: up.id.clone(), on: true })).unwrap();
            block(c.write(Write::Star { kind: Starrable::Album, id: up.album_id.unwrap(), on: true })).unwrap();
            assert_eq!(sealed(&c), ("Up".to_string(), "Hits".to_string()));
            ids(&c)
        };
        let read = files.1.load(Ordering::Relaxed);
        // A header that no longer reads: every row is read back, and the index is left to fill again.
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().write(true).open(&db).unwrap(), &[7; 100]).unwrap();
        let repaired = crate::db::repair::ready(&db, &crate::db::repair::Disk::default()).unwrap();
        assert_eq!((repaired.path.as_str(), crate::db::count(&crate::db::open(&db, "l").unwrap(), crate::db::ItemKind::Song).unwrap()), (db.as_str(), 0));
        drop(repaired);

        let c = opened_at(&db, &music, files.clone());
        assert_eq!(block(c.sync_library()).unwrap().songs, 4);
        assert_eq!(ids(&c), before);
        assert_eq!(sealed(&c), ("Up".to_string(), "Hits".to_string()));
        assert_eq!(files.1.load(Ordering::Relaxed), read, "no file is read again");
    }

    #[test]
    fn a_disc_cover_yields_to_the_album_cover_until_it_is_removed() {
        let dir = TempDir::new("local-disc-cover");
        put(&dir, "Album/CD 1/01.flac", &flac(440.0, &["TITLE=Opening", "ARTIST=Ann"], None));
        put(&dir, "Album/CD 2/01.flac", &flac(550.0, &["TITLE=Closing", "ARTIST=Ann"], None));
        let disc = "Album/CD 1/cover.jpg";
        let parent = "Album/folder.jpg";
        put(&dir, disc, b"disc");
        let files = Arc::new(Counted(nori_local::Disk::folders(), AtomicUsize::new(0)));
        let c = opened(&dir, files.clone());
        let check = |picture: &str| {
            let stats = block(c.sync_library()).unwrap();
            assert_eq!((stats.albums, stats.songs), (1, 2));
            let path = dir.join(picture).to_string_lossy().into_owned();
            assert_eq!(album_covers(&c), [Some(path.clone())]);
            for title in ["Opening", "Closing"] {
                assert_eq!(song(&c, title).cover_art.as_deref(), Some(path.as_str()));
            }
        };
        check(disc);
        put(&dir, parent, b"album");
        check(parent);
        std::fs::remove_file(dir.join(parent)).unwrap();
        check(disc);
        assert_eq!(files.1.load(Ordering::Relaxed), 2, "changing covers never reopens music");
    }

    #[test]
    fn an_unchanged_import_missing_its_disc_cover_is_regrouped_once() {
        let dir = TempDir::new("local-disc-upgrade");
        put(&dir, "Album/CD 1/01.flac", &flac(440.0, &["TITLE=Opening"], None));
        let files = Arc::new(Counted(nori_local::Disk::folders(), AtomicUsize::new(0)));
        let c = opened(&dir, files.clone());
        block(c.sync_library()).unwrap();
        assert_eq!(album_covers(&c), [None]);

        // The old scanner recorded this picture in the listing but indexed no cover.
        put(&dir, "Album/CD 1/cover.jpg", b"disc");
        let folders = [dir.to_string_lossy().into_owned()];
        let picture = files.list(&folders).unwrap().into_iter().find(|f| f.path.ends_with("cover.jpg")).unwrap();
        c.core.kv_put("local_others", &format!("{}\u{1f}{}\u{1f}{}", picture.path, picture.size, picture.modified_ms));
        block(c.sync_library()).unwrap();
        assert_eq!(album_covers(&c), [Some(picture.path)]);
        block(scan::scan(&c.core, &*files, &folders, |_| panic!("already indexed"))).unwrap();
        assert_eq!(files.1.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn an_unchanged_false_compilation_is_regrouped_once() {
        let dir = TempDir::new("local-artist-case");
        put(&dir, "First/01.flac", &flac(440.0, &["TITLE=Opening", "ARTIST=Zoë"], None));
        put(&dir, "First/02.flac", &flac(550.0, &["TITLE=Closing", "ARTIST=ZOË"], None));
        let files = Arc::new(Counted(nori_local::Disk::folders(), AtomicUsize::new(0)));
        let c = opened(&dir, files.clone());
        block(c.sync_library()).unwrap();
        let id = song(&c, "Opening").artist_id.unwrap();
        let page = || {
            let Page::ArtistPage { v } = read(&c, Read::ArtistById { id: id.clone() }) else { panic!() };
            v
        };

        // The old index kept the same tags and song credits but left the album off the artist's page.
        c.core.db.lock().execute_batch(
            "UPDATE items SET artist='Zoë, ZOË', artist_id=NULL, is_compilation=1 WHERE kind=1;
             UPDATE items SET album_count=0 WHERE kind=0;",
        ).unwrap();
        c.core.kv_put("local_others", "");
        assert!(page().albums.is_empty());
        block(c.sync_library()).unwrap();
        let artist = page();
        assert_eq!((artist.artist.album_count, artist.albums.len()), (Some(1), 1));
        assert_eq!((artist.albums[0].artist.as_str(), artist.albums[0].is_compilation), ("Zoë", false));
        let folders = [dir.to_string_lossy().into_owned()];
        let writes = c.core.db.lock().total_changes();
        block(scan::scan(&c.core, &*files, &folders, |_| panic!("already indexed"))).unwrap();
        assert_eq!(c.core.db.lock().total_changes(), writes);
        assert_eq!(files.1.load(Ordering::Relaxed), 2, "only the first import opens music");
    }

    #[test]
    fn an_unchanged_real_compilation_needs_no_regrouping() {
        let dir = TempDir::new("local-artist-credits");
        put(&dir, "Hits/01.flac", &flac(440.0, &["ARTIST=Ann"], None));
        put(&dir, "Hits/02.flac", &flac(550.0, &["ARTIST=Ann", "ARTIST=Bo"], None));
        let files = Arc::new(Counted(nori_local::Disk::folders(), AtomicUsize::new(0)));
        let c = opened(&dir, files.clone());
        block(c.sync_library()).unwrap();
        c.core.kv_put("local_others", "");
        let folders = [dir.to_string_lossy().into_owned()];
        block(scan::scan(&c.core, &*files, &folders, |_| panic!("credits already correct"))).unwrap();
        assert_eq!(files.1.load(Ordering::Relaxed), 2);
    }

    /// A sync with nothing changed reads no file; a file changed in place is the only one read again.
    #[test]
    fn a_rescan_reads_only_what_changed() {
        let dir = TempDir::new("local-rescan");
        library(&dir);
        let files = Arc::new(Counted(nori_local::Disk::folders(), AtomicUsize::new(0)));
        let c = opened(&dir, files.clone());
        block(c.sync_library()).unwrap();
        assert_eq!(files.1.swap(0, Ordering::Relaxed), 5, "every music file once");
        let version = c.core.index_version();
        block(c.sync_library()).unwrap();
        assert_eq!(c.core.index_version(), version, "no rows changed");
        assert_eq!(files.1.load(Ordering::Relaxed), 0);
        put(&dir, "Hits/01.flac", &flac(660.0, &["TITLE=Up Again", "ARTIST=Cy", "ALBUM=Hits"], None));
        block(c.sync_library()).unwrap();
        assert_eq!(files.1.load(Ordering::Relaxed), 1);
        assert_ne!(c.core.index_version(), version, "an edit without another song");
        assert_eq!(song(&c, "Up Again").cover_art, None, "it holds no picture now");
    }

    /// A folder per profile, as a browser has them: the platform's own files list nothing, each profile's
    /// are its folder's alone.
    struct PerProfile(std::collections::HashMap<String, std::path::PathBuf>);

    impl Files for PerProfile {
        fn place(&self) -> MusicPlace {
            MusicPlace::Device
        }

        fn list(&self, _: &[String]) -> Option<Vec<FoundFile>> {
            None
        }

        fn of_profile(&self, id: &str) -> Option<Arc<dyn Files>> {
            Some(Arc::new(Phone(self.0.get(id)?.clone())))
        }
    }

    /// Two local profiles each read their own folder where the platform keeps one per profile: one's scan
    /// and songs are its folder's, never the other's, at the paths in it.
    #[test]
    fn each_profile_reads_its_own_folder() {
        let (a, b) = (TempDir::new("local-own-a"), TempDir::new("local-own-b"));
        library(&a);
        put(&b, "Zed/01.flac", &flac(880.0, &["TITLE=Other", "ARTIST=Zed", "ALBUM=Z"], None));
        let files: Arc<dyn Files> = Arc::new(PerProfile([("a".to_string(), a.to_path_buf()), ("b".to_string(), b.to_path_buf())].into()));
        let open = |id: &str| {
            let core = Core::new(String::new(), id.into(), Arc::default()).unwrap();
            let kinds = Kinds::builtin();
            kinds.set_files(files.clone());
            core.use_kinds(kinds);
            core.configure_profile(SavedServer { id: id.into(), kind: ServerKind::Local, ..Default::default() }).unwrap();
            Client::new(core, Arc::new(Fake::default()), Default::default())
        };
        let (ca, cb) = (open("a"), open("b"));
        block(ca.sync_library()).unwrap();
        block(cb.sync_library()).unwrap();
        let found = |c: &Client, q: &str| {
            let Page::Found { v } = read(c, Read::Search { query: q.into(), songs: 10, albums: 0, artists: 0 }) else { panic!("found") };
            titles(&v.songs).into_iter().map(String::from).collect::<Vec<_>>()
        };
        assert_eq!((found(&ca, "opening"), found(&ca, "other")), (vec!["Opening".to_string()], Vec::<String>::new()), "a's folder alone");
        assert_eq!((cb.core.index_size().unwrap().songs, found(&cb, "opening")), (1, Vec::<String>::new()), "b's folder alone");
        let other = song(&cb, "Other");
        assert_eq!(other.path.as_deref(), Some(b.join("Zed/01.flac").to_string_lossy().as_ref()), "at its path in b's folder");
        assert!(cb.core.provider().file(&cb, &other.id).unwrap().open().is_ok(), "and plays from it");
    }

    /// A phone's media library over a folder: it lists the music only, finds a folder's picture for an
    /// album whose files hold none, and keeps a playlist.
    struct Phone(std::path::PathBuf);

    impl Files for Phone {
        fn place(&self) -> MusicPlace {
            MusicPlace::Device
        }

        fn list(&self, _: &[String]) -> Option<Vec<FoundFile>> {
            let all = nori_local::Disk::device(self.0.to_string_lossy().into()).list(&[])?;
            Some(all.into_iter().filter(|f| nori_local::kind_of(&f.path) == Some(nori_local::FileKind::Music)).collect())
        }

        fn album_art(&self, music: &str) -> io::Result<Option<String>> {
            let art = Path::new(music).with_file_name("cover.jpg");
            Ok(art.exists().then(|| art.to_string_lossy().into_owned()))
        }

        fn playlists(&self) -> io::Result<Vec<DevicePlaylist>> {
            let at = |rel: &str| self.0.join(rel).to_string_lossy().into_owned();
            Ok(vec![DevicePlaylist { path: at("road.m3u"), name: "Road".into(), songs: vec![at("Hits/02.flac"), at("gone.flac"), at("Ann/First/02.flac")] }])
        }
    }

    /// Where the platform lists only the music, an album without a picture of its own takes the one the
    /// platform finds for it, and its playlists are the platform's.
    #[test]
    fn a_phone_gives_covers_and_playlists_it_lists() {
        let dir = TempDir::new("local-phone");
        library(&dir);
        let c = opened(&dir, Arc::new(Phone(dir.to_path_buf())));
        block(c.sync_library()).unwrap();
        let Page::Albums { v } = read(&c, Read::AlbumList { kind: AlbumSort::ByName, size: 10, offset: 0, genre: None }) else { panic!() };
        let cover = dir.join("Ann/First/cover.jpg").to_string_lossy().into_owned();
        assert_eq!(v[0].cover_art.as_deref(), Some(cover.as_str()), "the platform's picture");
        assert_eq!(v[1].cover_art.as_deref(), Some(dir.join("Hits/01.flac").to_string_lossy().as_ref()), "the file's own");
        assert_eq!(song(&c, "Opening").cover_art.as_deref(), Some(cover.as_str()));
        let Page::Playlists { v } = read(&c, Read::PlaylistList) else { panic!() };
        assert_eq!(v.iter().map(|p| (p.name.as_str(), p.song_count)).collect::<Vec<_>>(), [("Road", Some(2))], "a file it doesn't have is left out");
        let Page::PlaylistPage { v } = read(&c, Read::PlaylistById { id: v[0].id.clone() }) else { panic!() };
        assert_eq!(titles(&v.songs), ["Down", "Closing"]);
    }

    /// A [`Phone`] whose pictures asked are counted, and whose answers fail for the music under `failing`,
    /// as a full disk or a permission taken back fails them; its playlists fail with `lists_fail`.
    struct Failing {
        phone: Phone,
        asked: AtomicUsize,
        failing: Mutex<Option<std::path::PathBuf>>,
        lists_fail: std::sync::atomic::AtomicBool,
    }

    impl Failing {
        fn new(dir: &Path) -> Failing {
            Failing { phone: Phone(dir.to_path_buf()), asked: AtomicUsize::new(0), failing: Mutex::new(None), lists_fail: Default::default() }
        }
    }

    impl Files for Failing {
        fn place(&self) -> MusicPlace {
            self.phone.place()
        }

        fn list(&self, folders: &[String]) -> Option<Vec<FoundFile>> {
            self.phone.list(folders)
        }

        fn album_art(&self, music: &str) -> io::Result<Option<String>> {
            self.asked.fetch_add(1, Ordering::Relaxed);
            match &*self.failing.lock() {
                Some(dir) if Path::new(music).starts_with(dir) => Err(io::Error::other("No space left on device")),
                _ => self.phone.album_art(music),
            }
        }

        fn playlists(&self) -> io::Result<Vec<DevicePlaylist>> {
            match self.lists_fail.load(Ordering::Relaxed) {
                true => Err(io::Error::other("permission taken back")),
                false => self.phone.playlists(),
            }
        }
    }

    fn album_covers(c: &Client) -> Vec<Option<String>> {
        let Page::Albums { v } = read(c, Read::AlbumList { kind: AlbumSort::ByName, size: 10, offset: 0, genre: None }) else { panic!() };
        v.into_iter().map(|a| a.cover_art).collect()
    }

    /// A picture the platform fails to keep leaves only its album without one: every song is indexed,
    /// the failure is counted, and the next sync asks for it again.
    #[test]
    fn a_picture_the_platform_fails_to_keep_leaves_its_album_without_one() {
        let dir = TempDir::new("local-picture-failed");
        library(&dir);
        let files = Arc::new(Failing::new(&dir));
        *files.failing.lock() = Some(dir.join("Ann"));
        let c = opened(&dir, files.clone());
        let stats = block(c.sync_library()).unwrap();
        assert_eq!((stats.songs, stats.albums, stats.pictures_failed), (4, 2, 1));
        let own = dir.join("Hits/01.flac").to_string_lossy().into_owned();
        assert_eq!(album_covers(&c), [None, Some(own.clone())]);
        *files.failing.lock() = None;
        assert_eq!(block(c.sync_library()).unwrap().pictures_failed, 0);
        assert_eq!(album_covers(&c), [Some(dir.join("Ann/First/cover.jpg").to_string_lossy().into_owned()), Some(own)], "asked again, with no file changed");
    }

    /// Playlists the platform fails to list leave the library as it was.
    #[test]
    fn playlists_that_fail_to_list_keep_the_library() {
        let dir = TempDir::new("local-playlists-failed");
        library(&dir);
        let files = Arc::new(Failing::new(&dir));
        let c = opened(&dir, files.clone());
        block(c.sync_library()).unwrap();
        files.lists_fail.store(true, Ordering::Relaxed);
        std::fs::remove_file(dir.join("Hits/02.flac")).unwrap();
        assert!(matches!(block(c.sync_library()), Err(crate::transport::NetError::LocalScan { .. })));
        assert_eq!(c.core.index_size().unwrap().songs, 4, "nothing dropped");
        let Page::Playlists { v } = read(&c, Read::PlaylistList) else { panic!() };
        assert_eq!(v.len(), 1);
    }

    /// The platform is asked for an album's picture once per change of the file it is asked of: a sync
    /// that indexes again for another file's change takes the picture it gave before.
    #[test]
    fn a_picture_is_asked_for_only_when_its_file_changed() {
        let dir = TempDir::new("local-picture-kept");
        library(&dir);
        let files = Arc::new(Failing::new(&dir));
        let c = opened(&dir, files.clone());
        block(c.sync_library()).unwrap();
        assert_eq!(files.asked.swap(0, Ordering::Relaxed), 1, "First's, whose files hold none");
        put(&dir, "Hits/02.flac", &flac(770.0, &["TITLE=Down Again", "ARTIST=Di", "ALBUM=Hits"], None));
        block(c.sync_library()).unwrap();
        assert_eq!(files.asked.load(Ordering::Relaxed), 0);
        let cover = dir.join("Ann/First/cover.jpg").to_string_lossy().into_owned();
        assert_eq!(song(&c, "Opening").cover_art.as_deref(), Some(cover.as_str()), "the picture it gave");
        let ann = ["TITLE=Opening", "ARTIST=Ann", "ALBUMARTIST=Ann", "ALBUM=First", "TRACKNUMBER=1", "GENRE=Jazz", "DATE=1997", "COMMENT=retagged"];
        put(&dir, "Ann/First/01.flac", &flac(440.0, &ann, None));
        block(c.sync_library()).unwrap();
        assert_eq!(files.asked.load(Ordering::Relaxed), 1, "its file changed");
    }

    /// A computer's files, its Music folder `/m/Music`.
    struct Computer;

    impl Files for Computer {
        fn place(&self) -> MusicPlace {
            MusicPlace::Folders
        }

        fn list(&self, _: &[String]) -> Option<Vec<FoundFile>> {
            Some(Vec::new())
        }

        fn default_folders(&self) -> Vec<String> {
            vec!["/m/Music".into()]
        }
    }

    /// A local profile is offered only where the device's files are given, and is added with nothing to
    /// fill: one that names no folders reads the platform's own, and only its saved form shows them.
    #[test]
    fn a_local_profile_is_added_with_nothing_to_fill() {
        use crate::providers::{form_fields, FirstStep, Platform};
        let kinds = Kinds::builtin();
        assert!(!kinds.providers().iter().any(|p| p.kind == ServerKind::Local));
        let new = SavedServer { kind: ServerKind::Local, ..Default::default() };
        assert!(!kinds.server_ready(new.clone()));
        for (files, saved_form) in [(Arc::new(Computer) as Arc<dyn Files>, vec![FormField::Name, FormField::Folders]), (Arc::new(nori_local::Disk::device("/m".into())), vec![FormField::Name])] {
            let kinds = Kinds::builtin();
            kinds.set_files(files);
            let info = kinds.providers().into_iter().find(|p| p.kind == ServerKind::Local).unwrap();
            assert_eq!(info.first_step(), FirstStep::AddNow);
            assert!(kinds.server_ready(new.clone()));
            let shown = |adding| form_fields(&info, Platform::Computer, &new, adding).iter().map(|f| f.what).collect::<Vec<_>>();
            assert_eq!((shown(true), shown(false)), (vec![FormField::Name], saved_form));
        }
        let local = Local::new(Arc::new(Computer));
        let checked = |folders: Vec<String>| block(local.check(Arc::new(Fake::default()), SavedServer { folders, ..new.clone() })).unwrap().folders;
        assert_eq!(checked(Vec::new()), ["/m/Music"], "the Music folder");
        assert_eq!(checked(vec!["/rips".into()]), ["/rips"], "the folders it names");
    }
}
