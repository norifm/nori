//! Installing a plugin: a `.noriplugin` (a zip of `plugin.wasm`, `strings/`, an icon, a README) or a folder
//! holding the same. It is checked before anything is replaced: its manifest (in the wasm), its API
//! version, and that it imports only the host interfaces this nori links.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::manifest::{Manifest, PipeGrant, Refusal};
use crate::runtime;

/// The manifest kept beside an installed plugin.
pub(crate) const MANIFEST: &str = "manifest.bin";
/// The [`Record`] kept beside an installed plugin.
const RECORD: &str = "package.msgpack";

/// A package of a plugin's: its files' [`digest`], and the key that signed it (hex; None: unsigned).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PackageId {
    pub digest: String,
    pub key: Option<String>,
}

/// What an installed plugin's folder says of the package in it (`package.msgpack`): written into the folder
/// an install puts in place, so it goes when the package does, and rewritten only by an approval checked
/// against it ([`allow`]). The one place the pipes a plugin may open are kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Record {
    #[serde(flatten)]
    pub(crate) package: PackageId,
    /// The repo it came from; None: a file.
    #[serde(default)]
    pub(crate) repo: Option<String>,
    /// The pipes its manifest names.
    #[serde(default)]
    pub(crate) pipes: Vec<PipeGrant>,
    /// Those of them the user let this package open.
    #[serde(default)]
    pub(crate) allowed: Vec<PipeGrant>,
    /// The user let this package reach any public host (`*` among its hosts).
    #[serde(default)]
    pub(crate) any_host: bool,
    /// This install's own mark: the same package installed again is another install.
    #[serde(default)]
    pub(crate) installed: String,
}

/// Who an installed package is by, as its folder says: the package, the repo it came from (None: a file),
/// and the install that put it in place ("" for a folder from before records).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Identity {
    pub(crate) package: PackageId,
    pub(crate) repo: Option<String>,
    pub(crate) installed: String,
}

/// The install whose code an instance runs: its package, and the mark of the install that put it in place.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Code {
    pub(crate) package: PackageId,
    pub(crate) installed: String,
}

impl Record {
    pub(crate) fn identity(&self) -> Identity {
        Identity { package: self.package.clone(), repo: self.repo.clone(), installed: self.installed.clone() }
    }

    pub(crate) fn code(&self) -> Code {
        Code { package: self.package.clone(), installed: self.installed.clone() }
    }

    /// Whether code `code` may open pipe `name`: the user allowed it to this very install.
    pub(crate) fn opens(&self, code: &Code, name: &str) -> bool {
        self.code() == *code && crate::manifest::opens(&self.allowed, name)
    }

    /// The pipes it names that wait to be allowed.
    pub(crate) fn asked(&self) -> Vec<PipeGrant> {
        self.pipes.iter().filter(|p| !self.allowed.contains(p)).cloned().collect()
    }
}

/// The record of the plugin installed in `folder`; None for one installed before nori kept it, or none.
pub(crate) fn record(folder: &Path) -> Option<Record> {
    read_record(folder).ok().flatten()
}

/// Removes the record of the plugin in `folder` first: a folder that can't all be removed then keeps no
/// pipes allowed for a later install of the same author's package.
pub(crate) fn remove(folder: &Path) -> std::io::Result<()> {
    for name in ["package.json", RECORD] {
        match fs::remove_file(folder.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    fs::remove_dir_all(folder)
}

/// [`record`], a record that can't be read an error.
pub(crate) fn read_record(folder: &Path) -> std::io::Result<Option<Record>> {
    match crate::metadata(&folder.join(RECORD)) {
        Ok(record) => Ok(Some(record)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether install `mark` (`Record::installed`) is the one in plugin folder `folder`; "" stands for a folder
/// from before records.
pub(crate) fn installs(folder: &Path, mark: &str) -> bool {
    match read_record(folder) {
        Ok(Some(r)) => r.installed == mark,
        Ok(None) => mark.is_empty() && folder.join(MANIFEST).exists(),
        Err(_) => false,
    }
}

/// `r` written whole as `folder`'s record: it takes the place of the one there at once.
fn keep_record(folder: &Path, r: &Record) -> std::io::Result<()> {
    crate::save_metadata(&folder.join(RECORD), r)
}

/// Lets plugin `id`, installed under `root`, reach any public host, while its package is `shown`, the
/// one the sheet asking for it showed.
pub(crate) fn allow_any_host(root: &Path, id: &str, shown: &PackageId) -> Result<(), Refusal> {
    let _installing = installing(root).map_err(unwritable)?;
    let folder = root.join(id);
    let mut r = record(&folder).filter(|r| r.package == *shown).ok_or_else(changed)?;
    if !r.any_host {
        r.any_host = true;
        keep_record(&folder, &r).map_err(unwritable)?;
    }
    Ok(())
}

fn changed() -> Refusal {
    Refusal::Unreadable("The plugin package changed after its sheet showed it".into())
}

/// Lets plugin `id`, installed under `root`, open those of `pipes` its manifest names, besides those it
/// may already, while its package is `shown`, the one the sheet asking for them showed (a backup's, for a
/// restore): another, or the same bytes signed by another key, is refused. The plugins folder is held, so
/// no install comes between the look and the write. Whether more are allowed now.
pub(crate) fn allow(root: &Path, id: &str, shown: &PackageId, pipes: &[PipeGrant]) -> Result<bool, Refusal> {
    let _installing = installing(root).map_err(unwritable)?;
    let folder = root.join(id);
    let mut r = record(&folder).filter(|r| r.package == *shown).ok_or_else(changed)?;
    let allowed: Vec<PipeGrant> = r.pipes.iter().filter(|p| r.allowed.contains(p) || pipes.contains(p)).cloned().collect();
    if allowed == r.allowed {
        return Ok(false);
    }
    r.allowed = allowed;
    keep_record(&folder, &r).map_err(unwritable)?;
    Ok(true)
}

/// The files a package may hold: their names are ASCII, so a volume that ignores case folds them as
/// [`str::to_ascii_lowercase`] does.
fn kept(name: &str) -> bool {
    let language = |l: &str| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    matches!(name, "plugin.wasm" | "icon.png" | "README.md") || name.strip_prefix("strings/").and_then(|n| n.strip_suffix(".toml")).is_some_and(language)
}

/// Whether relative path `path` names, on every system, the file it names here: `/` between its parts,
/// each a name Windows keeps as written (no `\`, `:` or other character it reserves, no device name, no
/// trailing dot or space, so no `.` or `..`).
pub(crate) fn portable(path: &str) -> bool {
    path.split('/').all(|part| {
        let device = part.split('.').next().unwrap_or_default().trim_end_matches(' ').to_ascii_uppercase();
        let numbered = |port: &str| device.strip_prefix(port).is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n));
        !part.is_empty()
            && !part.ends_with(['.', ' '])
            && !part.chars().any(|c| c.is_control() || r#"<>:"\|?*"#.contains(c))
            && !matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            && !numbered("COM")
            && !numbered("LPT")
    })
}

/// The largest file a package unpacks to: a few MB of archive can hold many GB of zeros.
const UNPACKED_MOST: u64 = if cfg!(test) { 8 << 20 } else { 64 << 20 };
/// The most all its files unpack to together.
const PACKAGE_MOST: u64 = UNPACKED_MOST * 2;

/// Its files by name, each written where its name says: refused if any entry's name is not
/// [`portable`], or two files would be one where case is ignored.
pub(crate) fn files(from: &Path) -> Result<Vec<(String, Vec<u8>)>, Refusal> {
    let files = listed(from)?;
    let mut seen = std::collections::HashSet::new();
    match files.iter().find(|(name, _)| !portable(name) || !seen.insert(name.to_ascii_lowercase())) {
        Some((name, _)) => Err(misnamed(name)),
        None => Ok(files),
    }
}

fn misnamed(name: &str) -> Refusal {
    Refusal::Unreadable(format!("The plugin package holds a file it can't install: {name:?}"))
}

fn listed(from: &Path) -> Result<Vec<(String, Vec<u8>)>, Refusal> {
    let unreadable = |e: std::io::Error| Refusal::Unreadable(format!("Could not read the plugin package: {e}"));
    if from.is_dir() {
        let mut out = Vec::new();
        for name in ["plugin.wasm", "icon.png", "README.md"] {
            match fs::read(from.join(name)) {
                Ok(b) => out.push((name.to_string(), b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Refusal::Unreadable(format!("Could not read {name} from the plugin folder: {e}"))),
            }
        }
        match fs::read_dir(from.join("strings")) {
            Ok(entries) => {
                for entry in entries {
                    let e = entry.map_err(unreadable)?;
                    let name = format!("strings/{}", e.file_name().to_string_lossy());
                    if kept(&name) {
                        out.push((name, fs::read(e.path()).map_err(unreadable)?));
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Refusal::Unreadable(format!("Could not list plugin translations: {e}"))),
        }
        return Ok(out);
    }
    let mut zip = zip::ZipArchive::new(fs::File::open(from).map_err(unreadable)?).map_err(|e| Refusal::Unreadable(format!("Invalid plugin archive: {e}")))?;
    let mut out = Vec::new();
    let mut left = PACKAGE_MOST;
    for k in 0..zip.len() {
        let mut f = zip.by_index(k).map_err(|e| Refusal::Unreadable(format!("Could not read plugin archive entry {}: {e}", k + 1)))?;
        let name = f.name().map_err(|e| Refusal::Unreadable(format!("Could not read the name of plugin archive entry {}: {e}", k + 1)))?.into_owned();
        if !portable(name.strip_suffix('/').filter(|_| f.is_dir()).unwrap_or(&name)) {
            return Err(misnamed(&name));
        }
        if f.is_file() && kept(&name) {
            let mut b = Vec::new();
            let most = UNPACKED_MOST.min(left);
            (&mut f).take(most + 1).read_to_end(&mut b).map_err(unreadable)?;
            if b.len() as u64 > most {
                return Err(Refusal::Unreadable(format!("{name} is too large")));
            }
            left -= b.len() as u64;
            out.push((name, b));
        }
    }
    Ok(out)
}

/// The sha256 of a package's files ([`files`]), whatever their order, as lowercase hex.
pub(crate) fn digest(files: &[(String, Vec<u8>)]) -> String {
    use sha2::{Digest, Sha256};
    let mut sorted: Vec<&(String, Vec<u8>)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hash = Sha256::new();
    for (name, bytes) in sorted {
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Installs the plugin at `from`, signed by `key` (None: unsigned) and from `repo` (None: a file), into its folder under `root`, replacing
/// an older version but its store, cache and assets, once `admits` lets its manifest in; with `shown`, only
/// when its files' digest is that (the install sheet's). The plugins folder stays held while the result
/// lives, from before `admits` until the caller has published what it installed.
pub(crate) fn install(from: &Path, root: &Path, key: Option<&str>, repo: Option<&str>, shown: Option<&str>, admits: impl FnOnce(&Manifest, &PackageId) -> Result<(), Refusal>) -> Result<Swapped, Refusal> {
    stage(from, root, key, repo, shown, admits)?.promote()
}

/// A plugin put in place, the plugins folder still held.
pub(crate) struct Swapped {
    pub(crate) manifest: Manifest,
    _installing: fs::File,
}

/// What a plugin keeps across its versions.
const KEPT: [&str; 3] = ["store", "cache", "assets"];

/// `then` run with the plugins folder held: no install comes between what it reads and what it does.
pub(crate) fn holding<T>(root: &Path, then: impl FnOnce() -> T) -> Result<T, Refusal> {
    let _installing = installing(root).map_err(unwritable)?;
    Ok(then())
}

/// Held over an install, an uninstall and [`recover`] in plugins folder `root`: while it is free, what an
/// install leaves beside the plugins was left by one that stopped.
pub(crate) fn installing(root: &Path) -> std::io::Result<fs::File> {
    fs::create_dir_all(root)?;
    let file = fs::File::options().read(true).write(true).create(true).truncate(false).open(root.join(".install.lock"))?;
    file.lock()?;
    Ok(file)
}

/// A plugin written and checked beside the installed version (`.<id>.staged`), the plugins folder
/// held until it is in place. Dropped unpromoted, it is removed.
struct Staged {
    manifest: Manifest,
    staging: PathBuf,
    folder: PathBuf,
    /// The installed version set aside while the new one goes in (`.<id>.old`).
    old: PathBuf,
    /// Taken out once the plugin is in place.
    installing: Option<fs::File>,
}

fn unwritable(e: std::io::Error) -> Refusal {
    Refusal::Unreadable(format!("Could not save the plugin files: {e}"))
}

/// Writes the plugin at `from`, signed by `key`, beside the installed version and checks it there, the
/// plugins folder held from before `admits` reads what is installed. Its record lets it open the pipes its
/// install sheet showed (`shown`); without one, an update signed by the key that signed the package it
/// replaces keeps the pipes allowed that one that it still names, and any other install allows none.
fn stage(from: &Path, root: &Path, key: Option<&str>, repo: Option<&str>, shown: Option<&str>, admits: impl FnOnce(&Manifest, &PackageId) -> Result<(), Refusal>) -> Result<Staged, Refusal> {
    let files = files(from)?;
    let package = PackageId { digest: digest(&files), key: key.map(str::to_string) };
    if shown.is_some_and(|d| d != package.digest) {
        return Err(changed());
    }
    let get = |n: &str| files.iter().find(|(name, _)| name == n).map(|(_, b)| b);
    let wasm = get("plugin.wasm").ok_or_else(|| Refusal::Unreadable("The plugin package is missing plugin.wasm".into()))?;
    let section = Manifest::section(wasm)?;
    let manifest = Manifest::of_section(&section)?;
    if manifest.extends("sound-stage") && manifest.stage.is_none() {
        return Err(Refusal::Unreadable("The plugin manifest is missing the sound stage slot".into()));
    }
    let installing = installing(root).map_err(unwritable)?;
    // A version a stopped install set aside goes back first: `admits` reads the key that signed it.
    recovered(root);
    admits(&manifest, &package)?;
    let at = |what: &str| root.join(format!(".{}.{what}", manifest.id));
    let (staging, old, folder) = (at("staged"), at("old"), root.join(&manifest.id));
    let before = record(&folder).filter(|before| before.package.key.is_some() && before.package.key == package.key);
    let allowed = match (shown, &before) {
        (Some(_), _) => manifest.pipes.clone(),
        (None, Some(before)) => manifest.pipes.iter().filter(|p| before.allowed.contains(p)).cloned().collect(),
        (None, None) => Vec::new(),
    };
    // Its install sheet asked for it; an update without one keeps what the user allowed the one it replaces.
    let any_host = manifest.any_host() && (shown.is_some() || before.is_some_and(|b| b.any_host));
    let record = Record { package, repo: repo.map(str::to_string), pipes: manifest.pipes.clone(), allowed, any_host, installed: install_mark() };
    let staged = Staged { manifest, staging, folder, old, installing: Some(installing) };
    fs::create_dir_all(staged.staging.join("strings")).map_err(unwritable)?;
    for (name, bytes) in &files {
        fs::write(staged.staging.join(name), bytes).map_err(unwritable)?;
    }
    // Read at every start in place of the wasm.
    fs::write(staged.staging.join(MANIFEST), &section).map_err(unwritable)?;
    keep_record(&staged.staging, &record).map_err(unwritable)?;
    let missing = runtime::missing(&runtime::component(&staged.staging)?.0);
    if !missing.is_empty() {
        return Err(Refusal::Needs(missing));
    }
    Ok(staged)
}

/// A mark no other install has: the time, this process and a count of the installs it made.
fn install_mark() -> String {
    static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{now:x}-{:x}-{:x}", std::process::id(), MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

/// The steps that put a staged plugin in place, in order. Stopped after any of them, [`recover`] leaves
/// the plugin with its store, cache and assets: the old version before [`Step::PutIn`], the new after.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// The installed folder becomes `.<id>.old`.
    SetAside,
    /// The staged folder becomes the installed one.
    PutIn,
    /// What the old version kept moves into the new one, and the old one goes.
    Restore,
}

const STEPS: [Step; 3] = [Step::SetAside, Step::PutIn, Step::Restore];

impl Staged {
    /// Puts the plugin in the installed version's place with its store, cache and assets. On a failure
    /// before it is in, the installed version is put back; after, it is installed, and what it kept is
    /// moved at the next [`recover`].
    fn promote(mut self) -> Result<Swapped, Refusal> {
        let lock = crate::store::Store::new(&self.folder).lock().map_err(unwritable)?;
        for step in STEPS {
            match self.take(step) {
                Err(e) if matches!(step, Step::Restore) => nori_model::alog::info(&format!("plugin {}: what the old version kept moves in at the next recovery: {e}", self.manifest.id)),
                done => done.map_err(unwritable)?,
            }
        }
        drop(lock);
        let installing = self.installing.take().expect("held until promoted");
        Ok(Swapped { manifest: self.manifest.clone(), _installing: installing })
    }

    fn take(&self, step: Step) -> std::io::Result<()> {
        match step {
            Step::SetAside => match fs::rename(&self.folder, &self.old) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
            Step::PutIn => fs::rename(&self.staging, &self.folder).inspect_err(|_| {
                let _ = fs::rename(&self.old, &self.folder);
            }),
            Step::Restore => match self.old.exists() {
                true => put_back(&self.old, &self.folder),
                false => Ok(()),
            },
        }
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.staging);
    }
}

/// Puts what `holder` keeps of a plugin in `folder`: the whole of it when the folder is missing, else
/// each entry of its store, cache and assets the folder lacks; then removes it, unless it still holds
/// some of them (the folder's own entries of the same names), which it keeps for the next [`recover`].
fn put_back(holder: &Path, folder: &Path) -> std::io::Result<()> {
    if !folder.exists() {
        return fs::rename(holder, folder);
    }
    for kept in KEPT {
        merge(&holder.join(kept), &folder.join(kept))?;
    }
    match KEPT.iter().any(|k| holder.join(k).exists()) {
        true => Ok(()),
        false => fs::remove_dir_all(holder),
    }
}

/// Moves each entry of directory `from` that `to` lacks into it, and `from` goes once it is empty.
fn merge(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.exists() {
        return Ok(());
    }
    if !to.exists() {
        return fs::rename(from, to);
    }
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let into = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            merge(&entry.path(), &into)?;
        } else if !into.exists() {
            fs::rename(entry.path(), into)?;
        }
    }
    match fs::remove_dir(from) {
        Err(e) if e.kind() != std::io::ErrorKind::DirectoryNotEmpty => Err(e),
        _ => Ok(()),
    }
}

/// Finishes or undoes what installs that stopped (nori stopped during one) left under `root`.
pub(crate) fn recover(root: &Path) -> std::io::Result<crate::Index> {
    let path = root.join(crate::INDEX);
    let Ok(_installing) = installing(root) else { return crate::metadata(&path) };
    recovered(root);
    let index = crate::metadata(&path)?;
    // Convert the index last. A stopped conversion retries with the old index.
    if !path.exists() && migrate_records(root).is_ok() && crate::save_metadata(&path, &index).is_ok() {
        let _ = fs::remove_file(root.join("index.json"));
    }
    Ok(index)
}

/// Use the installed folders, including plugins missing from a damaged index. The install lock
/// keeps a conversion from overwriting a newer package's grants.
fn migrate_records(root: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let dir = entry.path();
        if !entry.file_type()?.is_dir() || !dir.join(MANIFEST).is_file() || dir.join(RECORD).exists() {
            continue;
        }
        if let Some(record) = read_record(&dir)? {
            keep_record(&dir, &record)?;
            let _ = fs::remove_file(dir.join("package.json"));
        }
    }
    Ok(())
}

/// [`recover`], the plugins folder held: an installed version set aside goes back or gives the new one
/// its store, cache and assets; a staged one is removed. `.<id>.new`, where nori before 1.3 staged and
/// moved the data into, is put back like a version set aside when it holds data or the plugin's folder
/// is gone.
fn recovered(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else { return };
    let mut left: Vec<(String, String)> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (id, what) = name.strip_prefix('.')?.rsplit_once('.')?;
            matches!(what, "old" | "new" | "staged").then(|| (id.to_string(), what.to_string()))
        })
        .collect();
    // Versions set aside first: a staged one beside it is the install that set it aside.
    left.sort_by_key(|(_, what)| what != "old");
    for (id, what) in left {
        let (holder, folder) = (root.join(format!(".{id}.{what}")), root.join(&id));
        let holds = |p: &Path| KEPT.iter().any(|k| p.join(k).exists());
        let back = what == "old" || (what == "new" && (holds(&holder) || !folder.exists()));
        let _ = if back { put_back(&holder, &folder) } else { fs::remove_dir_all(&holder) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{fixture, FIXTURE};

    /// A plugin installed under `root` with a value in its store.
    fn installed(root: &Path) -> PathBuf {
        install(&fixture(""), root, None, None, None, |_, _| Ok(())).unwrap();
        let folder = root.join(FIXTURE);
        fs::create_dir_all(folder.join("store")).unwrap();
        fs::write(folder.join("store/kept"), b"value").unwrap();
        folder
    }

    fn kept(folder: &Path) {
        assert!(folder.join(MANIFEST).exists() && folder.join("plugin.wasm").exists(), "the plugin is there");
        assert_eq!(fs::read(folder.join("store/kept")).unwrap(), b"value", "with its data");
    }

    /// A store restore stopped with the store set aside keeps it across the next update.
    #[test]
    fn an_update_keeps_a_store_a_stopped_restore_set_aside() {
        let root = nori_testdir::TempDir::new("pkg-aside");
        let folder = installed(root.path());
        fs::rename(folder.join("store"), folder.join(".store.old")).unwrap();
        install(&fixture(""), root.path(), None, None, None, |_, _| Ok(())).unwrap();
        kept(&folder);
    }

    /// The folders under `root`.
    fn left(root: &Path) -> Vec<String> {
        let mut left: Vec<String> = fs::read_dir(root).unwrap().map(|e| e.unwrap()).filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        left
    }

    #[test]
    fn two_installs_of_one_plugin_at_once_keep_it_and_its_data() {
        let root = nori_testdir::TempDir::new("plugins-two-installs");
        let folder = installed(root.path());
        // A local install and a repo update.
        let other = root.path().to_path_buf();
        let second = std::thread::spawn(move || install(&fixture(""), &other, None, None, None, |_, _| Ok(())).map(|_| ()));
        install(&fixture(""), root.path(), None, None, None, |_, _| Ok(())).unwrap();
        assert_eq!(second.join().unwrap(), Ok(()));
        kept(&folder);
        assert_eq!(left(root.path()), [FIXTURE], "nothing staged is left");
    }

    fn open(root: &Path) -> std::sync::Arc<crate::Plugins> {
        crate::open(root.to_path_buf(), nori_settings::settings_store::Settings::new(), std::sync::Arc::new(crate::testing::Quiet))
    }

    #[test]
    fn an_interrupted_conversion_keeps_the_installed_package_and_its_grants() {
        let root = nori_testdir::TempDir::new("plugin-records");
        let folder = installed(root.path());
        let mut old = record(&folder).unwrap();
        old.any_host = true;
        fs::write(folder.join("package.json"), serde_json::to_vec(&old).unwrap()).unwrap();
        fs::remove_file(folder.join(RECORD)).unwrap();
        fs::write(root.path().join("index.json"), b"{}").unwrap();
        let blocked = root.path().join("index.msgpack.part");
        fs::create_dir(&blocked).unwrap();
        recover(root.path()).unwrap();
        assert!(root.path().join("index.json").exists());
        assert!(!folder.join("package.json").exists());
        fs::remove_dir(blocked).unwrap();
        recover(root.path()).unwrap();
        assert!(!root.path().join("index.json").exists());
        assert_eq!(record(&folder), Some(old));
        kept(&folder);
    }

    #[test]
    fn an_install_stopped_after_any_step_leaves_the_plugin_and_its_data() {
        for stop in 0..=STEPS.len() {
            let root = nori_testdir::TempDir::new("plugins-install-stopped");
            let folder = installed(root.path());
            let mut staged = stage(&fixture(""), root.path(), None, None, None, |_, _| Ok(())).unwrap();
            fs::write(folder.join("README.md"), "old").unwrap();
            fs::write(staged.staging.join("README.md"), "new").unwrap();
            for step in &STEPS[..stop] {
                staged.take(*step).unwrap();
            }
            // nori stops here: its lock goes with it, and nothing else runs.
            drop(staged.installing.take());
            std::mem::forget(staged);
            drop(open(root.path()));
            kept(&folder);
            let expected = if STEPS[..stop].iter().any(|s| matches!(s, Step::PutIn)) { "new" } else { "old" };
            assert_eq!(fs::read_to_string(folder.join("README.md")).unwrap(), expected, "stopped after {:?}", STEPS[..stop].last());
            assert_eq!(left(root.path()), [FIXTURE], "stopped after {:?}", STEPS[..stop].last());
        }
    }

    #[test]
    fn an_install_is_admitted_against_the_version_a_stopped_install_set_aside() {
        let root = nori_testdir::TempDir::new("plugins-admit-set-aside");
        let folder = installed(root.path());
        fs::rename(&folder, root.path().join(format!(".{FIXTURE}.old"))).unwrap();
        let mut read = None;
        install(&fixture(""), root.path(), None, None, None, |m, _| {
            read = Some(record(&root.path().join(&m.id)));
            Ok(())
        })
        .unwrap();
        assert!(read.flatten().is_some(), "admitted against the set-aside version's record");
    }

    #[test]
    fn an_install_that_turns_a_plugin_off_does_so_before_its_package_goes_in() {
        let root = nori_testdir::TempDir::new("plugins-off-before-in");
        let plugins = open(root.path());
        plugins.install(&fixture("")).unwrap();
        let folder = root.path().join(FIXTURE);
        // Its data held: the install waits before putting the new package in.
        let held = crate::store::Store::new(&folder).lock().unwrap();
        // A worker refreshing the sound stages is about to wait on that same data.
        // Turning the plugin off must still be able to invalidate the stage cache.
        let (reading, started) = std::sync::mpsc::channel();
        let refreshing = plugins.clone();
        let stages = std::thread::spawn(move || refreshing.stages_with(|id| {
            reading.send(()).unwrap();
            refreshing.rows(id)
        }));
        started.recv_timeout(nori_testdir::STUCK).expect("reading the stage inputs");
        let installing = plugins.clone();
        let install = std::thread::spawn(move || installing.install_as(&fixture(""), None, None, crate::Turned::Off, None, None).map(|_| ()));
        // Staged, the install waits on the data held; one that failed before says why.
        let until = std::time::Instant::now() + nori_testdir::STUCK;
        while !root.path().join(format!(".{FIXTURE}.staged")).join(RECORD).exists() {
            assert!(!install.is_finished(), "the install ended before it was staged: {:?}", install.join());
            assert!(std::time::Instant::now() < until, "never staged");
            std::thread::yield_now();
        }
        let index: serde_json::Value = crate::metadata(&root.path().join(crate::INDEX)).unwrap();
        assert_eq!(index["plugin"][0]["enabled"], false, "listed off before its package goes in");
        drop(held);
        assert_eq!(install.join().unwrap(), Ok(()));
        assert!(stages.join().unwrap().is_empty(), "the disabled stage must not come back");
    }

    #[test]
    fn a_failure_after_the_new_version_is_in_place_still_installs_it() {
        let root = nori_testdir::TempDir::new("plugins-late-failure");
        let folder = installed(root.path());
        let staged = stage(&fixture(""), root.path(), None, None, None, |_, _| Ok(())).unwrap();
        // The old version's store can't move into the new one.
        fs::write(staged.staging.join("store"), b"").unwrap();
        assert!(staged.promote().is_ok(), "the new version is in");
        assert!(folder.join(MANIFEST).exists());
        drop(open(root.path()));
        assert_eq!(left(root.path()), [format!(".{FIXTURE}.old"), FIXTURE.to_string()], "its data waits beside it");
        fs::remove_file(folder.join("store")).unwrap();
        drop(open(root.path()));
        kept(&folder);
        assert_eq!(left(root.path()), [FIXTURE], "recovery finished once the store could move");
    }

    #[test]
    fn data_the_new_version_already_has_keeps_the_old_versions_too() {
        let root = nori_testdir::TempDir::new("plugins-put-back");
        let (holder, folder) = (root.path().join(".p.old"), root.path().join("p"));
        for (dir, name, value) in [(&holder, "old-only", "kept"), (&holder, "both", "old"), (&folder, "both", "new")] {
            fs::create_dir_all(dir.join("store")).unwrap();
            fs::write(dir.join("store").join(name), value).unwrap();
        }
        put_back(&holder, &folder).unwrap();
        assert_eq!(fs::read(folder.join("store/old-only")).unwrap(), b"kept", "moved in");
        assert!(!holder.join("store/old-only").exists());
        assert_eq!(fs::read(folder.join("store/both")).unwrap(), b"new");
        assert_eq!(fs::read(holder.join("store/both")).unwrap(), b"old", "the conflicting value stays recoverable");
    }

    /// A `.noriplugin` of `entries` under `dir`.
    fn zipped(dir: &Path, entries: &[(&str, &[u8])]) -> PathBuf {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(bytes).unwrap();
        }
        let path = dir.join("p.noriplugin");
        fs::write(&path, z.finish().unwrap().into_inner()).unwrap();
        path
    }

    /// A wasm module holding only plugin `id`'s manifest: it reads, and fails only once compiled.
    fn manifest_only(id: &'static str) -> Vec<u8> {
        let m = nori_plugin_sdk::manifest::Manifest::new(id);
        let bytes: [u8; 256] = nori_plugin_sdk::manifest::encode::<256>(&m, "1.0.0", 0);
        let section = &bytes[..nori_plugin_sdk::manifest::encoded_len(&m, "1.0.0")];
        let name = b"nori:plugin";
        let size = 1 + name.len() + section.len();
        assert!(size < 128, "one byte of LEB128");
        [&b"\0asm\x01\0\0\0"[..], &[0, size as u8, name.len() as u8], name, section].concat()
    }

    #[test]
    fn a_package_whose_names_some_system_would_write_elsewhere_is_refused() {
        let dir = nori_testdir::TempDir::new("plugins-names");
        let wasm = manifest_only("fm.nori.names");
        for names in [
            &["strings/..\\..\\evil.toml"][..],
            &["strings/en.toml", "strings/EN.toml"],
            &["strings/con.toml"],
            &["strings/Nul.toml"],
            &["strings/com1.toml"],
            &["../evil.toml"],
            &["/evil.toml"],
            &["C:evil.toml"],
            &["\\\\host\\share\\evil.toml"],
            &["strings/en.toml."],
            &["strings/en.toml "],
            &["strings/./en.toml"],
            &["strings//en.toml"],
            &["strings/en.toml:stream"],
        ] {
            let mut entries: Vec<(&str, &[u8])> = vec![("plugin.wasm", &wasm)];
            entries.extend(names.iter().map(|n| (*n, &b"k = \"v\""[..])));
            let package = zipped(dir.path(), &entries);
            assert!(matches!(files(&package), Err(Refusal::Unreadable(_))), "{names:?}");
        }
        let package = zipped(dir.path(), &[("plugin.wasm", &wasm), ("strings/", b""), ("strings/pt-BR.toml", b""), ("strings/en.toml", b""), ("LICENSE", b"")]);
        let names: Vec<String> = files(&package).unwrap().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["plugin.wasm", "strings/pt-BR.toml", "strings/en.toml"], "what it keeps of a plain one");
    }

    /// A small archive can unpack to many GB of zeros: no more of it is read than a package's file has.
    #[test]
    fn a_package_that_unpacks_without_end_is_refused() {
        let dir = nori_testdir::TempDir::new("plugins-bomb");
        let zeros = vec![0; UNPACKED_MOST as usize + 1];
        let package = zipped(dir.path(), &[("plugin.wasm", &manifest_only("fm.nori.bomb")), ("README.md", &zeros)]);
        assert!(fs::metadata(&package).unwrap().len() < 1 << 20);
        assert!(matches!(files(&package), Err(Refusal::Unreadable(why)) if why.contains("README.md")));
    }

    #[test]
    fn a_refused_package_writes_nothing() {
        let dir = nori_testdir::TempDir::new("plugins-escape");
        let root = dir.path().join("a/b/plugins");
        fs::create_dir_all(&root).unwrap();
        let package = zipped(dir.path(), &[("plugin.wasm", &manifest_only("fm.nori.escape")), ("strings/..\\..\\..\\escaped.toml", b"k = \"v\"")]);
        assert!(install(&package, &root, None, None, None, |_, _| Ok(())).is_err());
        assert!(!dir.path().join("a/escaped.toml").exists() && !dir.path().join("a/b/escaped.toml").exists(), "nothing written beside the plugins");
    }
}
