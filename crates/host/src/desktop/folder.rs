//! Each client's own data folder: the desktop app's `nori`, the terminal's `nori-terminal`, side by side,
//! each with one app running on it ([`instance::claim`]). Up to 1.3.0 both kept their data in `nori`; the
//! terminal now starts in its own, empty.

use std::io;
use std::path::{Path, PathBuf};

use super::instance::{self, Claim, Held};

/// A client that keeps a data folder of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    Desktop,
    Terminal,
}

impl Client {
    /// A new bug report about `crash` ([`crate::keep_log`]'s) in this client, the profile playing from
    /// `source` ([`nori_core::Core::source_report`]; empty without one).
    pub fn crash_issue_link(self, source: String, crash: String) -> String {
        let version = format!("{} ({})", env!("CARGO_PKG_VERSION"), if cfg!(debug_assertions) { "debug" } else { "release" });
        let platform = format!("{self:?} on {} {}", std::env::consts::OS, std::env::consts::ARCH);
        nori_core::report::crash_issue_link(version, platform, source, crash)
    }

    fn folder(self) -> &'static str {
        match self {
            Client::Desktop => "nori",
            Client::Terminal => "nori-terminal",
        }
    }
}

/// Why a client has no folder to run on.
#[derive(Debug)]
pub enum FolderError {
    /// This client runs on the folder.
    Running(Client),
    Io(io::Error),
}

impl std::fmt::Display for FolderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FolderError::Running(client) => write!(f, "the {client:?} client runs on the folder"),
            FolderError::Io(e) => e.fmt(f),
        }
    }
}

/// `e`, naming `path`.
fn named(path: &Path) -> impl FnOnce(io::Error) -> FolderError + '_ {
    move |e| FolderError::Io(io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

/// Where the clients' folders are: $XDG_DATA_HOME, on every system, else ~/.local/share, or on Windows
/// %LOCALAPPDATA%.
fn data_home(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    let set = |name| var(name).filter(|d| !d.is_empty()).map(PathBuf::from);
    if let Some(d) = set("XDG_DATA_HOME") {
        return d;
    }
    let home = if cfg!(windows) { set("LOCALAPPDATA") } else { set("HOME").map(|h| h.join(".local/share")) };
    home.unwrap_or_else(std::env::temp_dir)
}

fn env_home() -> PathBuf {
    data_home(|name| std::env::var_os(name))
}

/// The desktop app's own data folder, made if missing.
pub fn desktop() -> io::Result<PathBuf> {
    let to = env_home().join(Client::Desktop.folder());
    std::fs::create_dir_all(&to)?;
    Ok(to)
}

/// A client's data folder, held for it as long as this lives.
pub struct Opened {
    pub data: PathBuf,
    pub held: Option<Held>,
    /// Why the folder could not be held: its file system locks nothing. Another app may open on it.
    pub unlocked: Option<io::Error>,
}

/// Folder `data`, made if missing, held for `client` ([`instance::claim`]); a terminal's start, or a
/// desktop app's that asks no running app for its window.
pub fn claimed(data: &Path, client: Client) -> Result<Opened, FolderError> {
    std::fs::create_dir_all(data).map_err(named(data))?;
    let (held, unlocked) = match instance::claim(data, client, &instance::Given::default()).map_err(named(data))? {
        Claim::Held(held) => (Some(held), None),
        Claim::Unlocked(e) => (None, Some(e)),
        Claim::Running(running) => return Err(FolderError::Running(running)),
        // Said to a desktop launch only.
        Claim::Shown | Claim::Unanswered | Claim::Stuck => return Err(FolderError::Running(Client::Desktop)),
    };
    Ok(Opened { data: data.to_path_buf(), held, unlocked })
}

/// The terminal's data folder, held for it: `data`, or its own.
pub fn terminal(data: Option<PathBuf>) -> Result<Opened, FolderError> {
    claimed(&data.unwrap_or_else(|| env_home().join(Client::Terminal.folder())), Client::Terminal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn each_client_has_a_folder_of_its_own() {
        let home = |pairs: &'static [(&str, &str)]| data_home(move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| OsString::from(v)));
        let xdg = home(&[("XDG_DATA_HOME", "/x"), ("HOME", "/h"), ("LOCALAPPDATA", "/l")]);
        let plain = home(&[("XDG_DATA_HOME", ""), ("HOME", "/h"), ("LOCALAPPDATA", "/l")]);
        assert_eq!(xdg, PathBuf::from("/x"));
        assert_eq!(plain, if cfg!(windows) { PathBuf::from("/l") } else { PathBuf::from("/h/.local/share") });
        let folders = [Client::Desktop, Client::Terminal].map(|c| plain.join(c.folder()));
        assert_eq!(folders[0], plain.join("nori"), "the desktop's is the one both had");
        assert_ne!(folders[0], folders[1]);
    }

    /// A folder one client holds ends the other's start on it.
    #[test]
    fn a_folder_runs_one_app() {
        let data = nori_testdir::TempDir::new("folder-one-app");
        let _desktop = claimed(data.path(), Client::Desktop).unwrap();
        assert!(matches!(claimed(data.path(), Client::Terminal), Err(FolderError::Running(Client::Desktop))));
    }
}
