//! Desktop release packages share the download, verification and confirmation flow.
#[cfg(unix)]
mod unix;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(all(target_os = "linux", not(feature = "test-control")))]
pub use unix::restart_image;

use nori_core::{
    client::Client,
    update::{AppUpdate, DesktopPackage},
};
use nori_engine::{ByteSource, Cancel};
use ring::{digest, signature};

use crate::i18n_gen::tr;
use crate::session::{Msg, Tx};
use crate::AppWindow;

fn public_key(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(key)
}

#[derive(Clone)]
struct Installed {
    path: PathBuf,
    key: [u8; 32],
    package: DesktopPackage,
}

impl Installed {
    fn here() -> Option<Self> {
        if nori_host::store_build() || std::env::args_os().any(|arg| arg == "--data") {
            return None;
        }
        let key = public_key(option_env!("NORI_DESKTOP_UPDATE_PUBLIC_KEY")?)?;
        let exe = std::env::current_exe().ok()?;
        #[cfg(windows)]
        let (path, package) = {
            let dir = exe.parent()?;
            if !cfg!(target_arch = "x86_64") || !dir.join("nori-install.ini").is_file() {
                return None;
            }
            // The portable ZIP has the same binary, without the installer's marker.
            let _ = fs::remove_file(dir.join("nori-update/setup.exe"));
            (dir.to_owned(), DesktopPackage::Windows)
        };
        #[cfg(unix)]
        let (path, package) = unix::installed(&exe)?;
        Some(Self { path, key, package })
    }

    fn prepare(&self, http: &dyn ByteSource, update: &AppUpdate, job: &Cancel, report: impl FnMut(u64)) -> io::Result<Prepared> {
        #[cfg(windows)]
        {
            download(http, &self.path, &self.key, update, job, report)
        }
        #[cfg(unix)]
        {
            let stage = unix::stage(&self.path)?;
            let setup = download(http, stage.path(), &self.key, update, job, report)?;
            if job.cancelled() {
                return Err(io::Error::other("cancelled"));
            }
            unix::prepare(stage, &setup.path)
        }
    }
}

#[cfg(windows)]
type Prepared = Setup;
#[cfg(unix)]
use unix::Prepared;

#[derive(Default)]
pub struct Updates {
    installed: Option<Installed>,
    #[cfg(unix)]
    restart: Option<PathBuf>,
    offer: Option<AppUpdate>,
    job: Option<Arc<Cancel>>,
}

pub enum Progress {
    Percent(u64),
    Finished(io::Result<Prepared>),
}

impl Updates {
    pub fn package(&self) -> Option<DesktopPackage> {
        self.installed.as_ref().map(|i| i.package)
    }

    #[cfg(unix)]
    pub fn restart(&mut self) {
        if let Some(path) = self.restart.take() {
            unix::restart(&path);
        }
    }

    pub fn opened(&mut self, ui: &AppWindow, client: &Client) {
        self.installed = Installed::here();
        if self.installed.is_some() {
            let version = env!("CARGO_PKG_VERSION");
            if let Some(notes) = client.update_changelog(version.into()) {
                ui.set_update_title(crate::words::android_form(tr("Updated to %1$s"), version).into());
                ui.set_update_notes(notes.into());
                ui.set_update_progress("".into());
                ui.set_update_installed(true);
                ui.set_update_open(true);
            }
        }
    }

    pub fn offer(&mut self, ui: &AppWindow, update: AppUpdate) {
        if self.job.is_some() || ui.get_update_open() {
            return;
        }
        ui.set_update_title(crate::words::update_to(&update.version).into());
        ui.set_update_notes(update.notes.as_str().into());
        ui.set_update_installed(false);
        ui.set_update_progress("".into());
        ui.set_update_open(true);
        self.offer = Some(update);
    }

    pub fn cancel(&mut self) {
        if let Some(job) = self.job.take() {
            job.close();
        }
        self.offer = None;
    }

    pub fn answer(&mut self, ui: &AppWindow, yes: bool, client: &Client, root: &Arc<nori_host::desktop::Root>, tx: &Tx) {
        let Some(update) = self.offer.clone() else { return };
        if !yes {
            if self.job.is_none() {
                client.update_skip(update.version);
            }
            self.cancel();
            return;
        }
        let Some(installed) = &self.installed else { return };
        if self.job.is_some() {
            return;
        }
        let job = Arc::new(Cancel::new());
        self.job = Some(job.clone());
        ui.set_update_progress(tr("Downloading…").into());
        let (root, tx, installed) = (root.clone(), tx.clone(), installed.clone());
        nori_host::spawn("nori-update", move || {
            let send = |p| tx.send(Msg::UpdateProgress(job.clone(), p));
            let result = installed.prepare(&*root.http(), &update, &job, |p| send(Progress::Percent(p)));
            if !job.cancelled() {
                send(Progress::Finished(result));
            }
        });
    }

    // Only the window can commit to quitting. Cancel wins even when the installer is already in its inbox.
    pub fn progress(&mut self, ui: &AppWindow, job: Arc<Cancel>, progress: Progress, client: &Client) -> Option<&'static str> {
        if !Arc::ptr_eq(self.job.as_ref()?, &job) {
            return None;
        }
        let result = match progress {
            Progress::Percent(percent) => {
                ui.set_update_progress(tr("Downloading, {value}%").replace("{value}", &percent.to_string()).into());
                return None;
            }
            Progress::Finished(result) => result,
        };
        self.job = None;
        let update = self.offer.take()?;
        ui.set_update_open(false);
        match result {
            Ok(setup) => match setup.launch(&self.installed.as_ref()?.path) {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        self.restart = Some(self.installed.as_ref()?.path.clone());
                    }
                    client.update_installing(update);
                    let _ = slint::quit_event_loop();
                    None
                }
                Err(e) => {
                    nori_core::alog::info(&format!("starting setup: {e}"));
                    Some(tr("Couldn’t install it. Nothing changed."))
                }
            },
            Err(e) => {
                nori_core::alog::info(&format!("update download: {e}"));
                Some(if e.kind() == io::ErrorKind::InvalidData {
                    tr("Its signature doesn’t match its author’s key. Nothing changed.")
                } else {
                    tr("Download failed")
                })
            }
        }
    }
}

/// Keep a read-only handle denying replacement between verification and CreateProcess.
pub struct Setup {
    path: PathBuf,
    locked: Option<File>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.locked.take();
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(windows)]
impl Setup {
    fn launch(self, dir: &Path) -> io::Result<()> {
        let watcher = std::env::var("NORI_WATCHER_PID").ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or_else(std::process::id);
        let mut dest = std::ffi::OsString::from("/DIR=");
        dest.push(dir);
        std::process::Command::new(&self.path)
            .current_dir(dir)
            .env_remove("NORI_WATCHED")
            .env_remove("NORI_WATCHER_PID")
            .args(["/SILENT", "/NORESTART", "/NOCLOSEAPPLICATIONS"])
            .arg(dest)
            .arg(format!("/NORIUPDATE={watcher}"))
            .spawn()?;
        Ok(())
    }
}

fn download(http: &dyn ByteSource, dir: &Path, key: &[u8; 32], update: &AppUpdate, job: &Cancel, mut report: impl FnMut(u64)) -> io::Result<Setup> {
    let get = |url: &str| http.open_cancellable(url, None, 0, job).map(|b| b.reader).map_err(|e| io::Error::other(format!("{e:?}")));
    let mut sig = Vec::new();
    get(&format!("{}.sig", update.apk_url))?.take(65).read_to_end(&mut sig)?;
    if sig.len() != 64 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid signature size"));
    }
    let mut body = get(&update.apk_url)?;
    let folder = dir.join("nori-update");
    fs::create_dir_all(&folder)?;
    let path = folder.join("setup.exe");
    let mut file = File::create_new(&path)?;
    let mut setup = Setup { path, locked: None };
    let mut buf = [0; 65536];
    let (mut bytes, mut last) = (0, 0);
    let result = (|| {
        loop {
            if job.cancelled() {
                return Err(io::Error::other("cancelled"));
            }
            let n = body.read(&mut buf)?;
            if n == 0 {
                break;
            }
            bytes += n as u64;
            if bytes > update.apk_bytes {
                return Err(io::Error::other("installer too large"));
            }
            file.write_all(&buf[..n])?;
            let percent = bytes * 100 / update.apk_bytes;
            if percent != last {
                report(percent);
                last = percent;
            }
        }
        file.flush()
    })();
    drop(file);
    result?;
    if bytes != update.apk_bytes {
        return Err(io::Error::other("incomplete installer"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ
    }
    let mut locked = options.open(&setup.path)?;
    let mut hash = digest::Context::new(&digest::SHA256);
    loop {
        let n = locked.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    // Sign sha256sum's single line including the versioned filename, so an older setup cannot be replayed.
    let hex: String = hash.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let line = format!("{hex}  {}\n", update.apk_name);
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(line.as_bytes(), &sig)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid installer signature"))?;
    setup.locked = Some(locked);
    Ok(setup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_engine::{Body, OpenError};

    struct Release(&'static [u8]);

    impl ByteSource for Release {
        fn open(&self, url: &str, _: u64) -> Result<Body, OpenError> {
            // Generated by tools/host-release/sign-update.sh with a disposable key.
            let bytes = if url.ends_with(".sig") {
                let sig = "e163be253eb90cc3b29d7125ad68edc6f6eb5696f1d77f2d6d4e7585fef62ec9f8a948054450cd18c6bc15b236ce171d126d9d3b789e2c4ad9fed8e97d167e04";
                (0..sig.len()).step_by(2).map(|i| u8::from_str_radix(&sig[i..i + 2], 16).unwrap()).collect()
            } else {
                self.0.to_vec()
            };
            Ok(Body { start: 0, len: Some(bytes.len() as u64), reader: Box::new(io::Cursor::new(bytes)) })
        }
    }

    #[test]
    fn only_a_complete_signed_update_for_this_version_can_launch() {
        let dir = nori_testdir::TempDir::new("windows-update");
        let key = public_key("4d0864b493bea7c1de4429566790994a3a1cd7790b0edc37966c11b1d72566ba").unwrap();
        let mut update = AppUpdate {
            version: "1.2.3".into(),
            notes: String::new(),
            page: String::new(),
            apk_name: "nori-desktop-1.2.3-windows-x86_64-setup.exe".into(),
            apk_url: "setup.exe".into(),
            apk_bytes: 14,
        };
        let job = Cancel::new();
        let release = Release(b"test installer");
        let mut seen = Vec::new();
        let setup = download(&release, &dir, &key, &update, &job, |p| seen.push(p)).unwrap();
        assert_eq!(seen, [100]);
        assert_eq!(fs::read(&setup.path).unwrap(), release.0);
        drop(setup);
        for bad in [Release(b"test"), Release(b"test installer!"), Release(b"fake installer")] {
            assert!(download(&bad, &dir, &key, &update, &job, |_| {}).is_err());
            assert!(!dir.join("nori-update/setup.exe").exists());
        }
        let cancel = Cancel::new();
        assert!(download(&release, &dir, &key, &update, &cancel, |_| cancel.close()).is_err());
        assert!(!dir.join("nori-update/setup.exe").exists());
        update.apk_name = update.apk_name.replace("1.2.3", "1.2.4");
        assert!(download(&release, &dir, &key, &update, &job, |_| {}).is_err());
    }
}
