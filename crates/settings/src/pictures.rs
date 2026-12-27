//! The pictures the user picked for profiles' circles ([`ProfileIcon::Picture`]): PNG files under the data
//! directory, each named by its profile and a fresh suffix, so a new picture is a new address and no
//! cache shows the old one. nori-covers makes them from the file picked (`profile_picture_kept`).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;

use crate::settings::{new_server_id, ProfileIcon, SavedServer};

/// Where the pictures are read and kept, for profile sync to take along: the data directory, and beside it
/// those a browser handed, whose files this process can't open.
#[derive(Debug, Clone, Default)]
pub struct Pictures {
    data_dir: Option<PathBuf>,
    handed: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

/// It says where pictures are, not which.
impl PartialEq for Pictures {
    fn eq(&self, _: &Pictures) -> bool {
        true
    }
}

impl Pictures {
    pub(crate) fn at(&self, data_dir: Option<PathBuf>) -> Pictures {
        Pictures { data_dir, handed: self.handed.clone() }
    }

    /// Picture `name`; None for one that isn't here or can't be read. One handed is given once.
    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        self.handed.lock().remove(name).or_else(|| std::fs::read(picture_path(self.data_dir.as_ref()?, name)?).ok())
    }

    /// Takes picture `name` from a browser, which keeps its files itself.
    pub fn hand(&self, name: String, png: Vec<u8>) {
        self.handed.lock().insert(name, png);
    }

    /// Keeps picture `name`, come from another device, unless it is here already; whether it is new here.
    pub fn keep(&self, name: &str, png: &[u8]) -> bool {
        let Some(dir) = &self.data_dir else { return false };
        if picture_path(dir, name).is_none_or(|p| p.exists()) {
            return false;
        }
        let kept = keep_picture_file(dir, name, png);
        if let Err(e) = &kept {
            nori_model::alog::info(&format!("pictures: one from another device was not kept: {e}"));
        }
        kept.is_ok()
    }
}

/// The directory under the data directory the pictures are kept in.
fn pictures(data_dir: &Path) -> PathBuf {
    data_dir.join("pictures")
}

/// A new name for profile `id`'s picture.
pub fn picture_name(id: &str) -> String {
    format!("{id}-{}.png", new_server_id())
}

/// Whether `name` can name a picture: a plain file name, which stays in the pictures directory on every
/// platform.
pub fn plain_picture_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', ':', '\0'])
}

/// Where picture `name` is kept under `data_dir`; None for a name that is no plain file name.
pub fn picture_path(data_dir: &Path, name: &str) -> Option<PathBuf> {
    plain_picture_name(name).then(|| pictures(data_dir).join(name))
}

/// Where `profile`'s circle reads its picture under `data_dir`: None unless it shows one.
pub fn profile_picture_path(data_dir: &Path, profile: &SavedServer) -> Option<PathBuf> {
    profile.own_picture.as_deref().filter(|_| profile.icon == ProfileIcon::Picture).and_then(|name| picture_path(data_dir, name))
}

/// Keeps picture file `name` with `png` under `data_dir`. A name that is no plain file name is refused.
pub fn keep_picture_file(data_dir: &Path, name: &str, png: &[u8]) -> io::Result<()> {
    let path = picture_path(data_dir, name).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no plain file name"))?;
    std::fs::create_dir_all(pictures(data_dir)).and_then(|()| std::fs::write(path, png))
}

/// The picture files `servers` show, kept under `data_dir`, each by its name; one that can't be read is
/// left out.
pub fn picture_files(data_dir: &Path, servers: &[SavedServer]) -> Vec<(String, Vec<u8>)> {
    let names = servers.iter().filter_map(|s| s.own_picture.as_ref());
    names.filter_map(|name| Some((name.clone(), std::fs::read(picture_path(data_dir, name)?).ok()?))).collect()
}

/// The pictures `before` names that `after` doesn't: those of profiles removed or given another icon or
/// picture.
pub fn pictures_dropped(before: &[SavedServer], after: &[SavedServer]) -> Vec<String> {
    let named = |list: &[SavedServer]| list.iter().filter_map(|s| s.own_picture.clone()).collect::<Vec<_>>();
    let kept = named(after);
    named(before).into_iter().filter(|name| !kept.contains(name)).collect()
}

/// Removes pictures `names` kept under `data_dir`.
pub fn forget_pictures(data_dir: &Path, names: &[String]) {
    for path in names.iter().filter_map(|name| picture_path(data_dir, name)) {
        let _ = std::fs::remove_file(path);
    }
}

/// The picture files of `names` none of `servers` shows: those of profiles removed or given another icon,
/// and those picked and left unsaved.
pub fn unused_pictures(names: Vec<String>, servers: &[SavedServer]) -> Vec<String> {
    names.into_iter().filter(|name| !servers.iter().any(|s| s.own_picture.as_ref() == Some(name))).collect()
}

/// Removes the pictures kept under `data_dir` that none of `servers` shows ([`unused_pictures`]). Called as
/// a client starts, for those a change left that never reached the database; the settings remove the
/// others as they write the change ([`pictures_dropped`]).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn forget_unused_pictures(data_dir: String, servers: Vec<SavedServer>) {
    let Ok(kept) = std::fs::read_dir(pictures(Path::new(&data_dir))) else { return };
    let names = kept.flatten().map(|file| file.file_name().to_string_lossy().into_owned()).collect();
    forget_pictures(Path::new(&data_dir), &unused_pictures(names, &servers));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::profile_with_picture;

    /// One from another device is kept once, and no name leaves the directory.
    #[test]
    fn a_picture_from_another_device_is_kept_beside_the_own() {
        let dir = nori_testdir::TempDir::new("settings-pictures-synced");
        let pictures = Pictures::default().at(Some(dir.path().into()));
        pictures.keep("a-1.png", b"one");
        pictures.keep("a-1.png", b"two");
        assert_eq!(pictures.read("a-1.png").as_deref(), Some(&b"one"[..]));
        pictures.keep("../a-1.png", b"out");
        assert!(!dir.join("a-1.png").exists());
        pictures.hand("b-1.png".into(), b"handed".to_vec());
        assert_eq!(pictures.read("b-1.png").as_deref(), Some(&b"handed"[..]));
        assert_eq!(pictures.read("b-1.png"), None);
    }

    /// A picture is kept under its profile's name; the files in use are listed, the others forgotten, and
    /// a name that would leave the directory is refused.
    #[test]
    fn pictures_are_kept_listed_and_forgotten() {
        let dir = nori_testdir::TempDir::new("settings-pictures");
        let (a, b) = (picture_name("a"), picture_name("b"));
        assert!(a.starts_with("a-") && a.ends_with(".png") && a != picture_name("a"), "a new name each time");
        keep_picture_file(dir.path(), &a, b"png a").unwrap();
        keep_picture_file(dir.path(), &b, b"png b").unwrap();
        for bad in ["../x.png", ".hidden", "sub/x.png", "sub\\x.png", "c:x.png", "/etc/x.png", ""] {
            assert!(keep_picture_file(dir.path(), bad, b"x").is_err(), "{bad}");
            let shown = profile_with_picture(SavedServer::default(), bad.into());
            assert_eq!((profile_picture_path(dir.path(), &shown), picture_files(dir.path(), &[shown])), (None, Vec::new()), "{bad}");
        }
        let shown = profile_with_picture(SavedServer { id: "a".into(), ..SavedServer::default() }, a.clone());
        assert_eq!(profile_picture_path(dir.path(), &shown), Some(dir.path().join("pictures").join(&a)));
        assert_eq!(profile_picture_path(dir.path(), &SavedServer::default()), None);
        assert_eq!(picture_files(dir.path(), std::slice::from_ref(&shown)), [(a.clone(), b"png a".to_vec())]);
        assert_eq!(unused_pictures(vec![a.clone(), b.clone()], std::slice::from_ref(&shown)), vec![b.clone()]);
        forget_unused_pictures(dir.path().to_string_lossy().into(), vec![shown]);
        assert!(dir.path().join("pictures").join(&a).exists());
        assert!(!dir.path().join("pictures").join(&b).exists(), "no profile shows it");
    }
}
