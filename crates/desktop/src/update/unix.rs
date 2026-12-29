//! Prepare a sibling on the same filesystem. Only the UI's final acceptance can swap it into place.
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use nori_core::update::DesktopPackage;
use tempfile::TempDir;

pub struct Prepared {
    _stage: TempDir,
    candidate: PathBuf,
}

pub(super) fn stage(path: &Path) -> io::Result<TempDir> {
    let parent = path.parent().ok_or_else(|| io::Error::other("no package directory"))?;
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new().prefix(".nori-update-").permissions(fs::Permissions::from_mode(0o700)).tempdir_in(parent)
}

pub(super) fn installed(exe: &Path) -> Option<(PathBuf, DesktopPackage)> {
    let (path, package) = package(exe)?;
    let parent = CString::new(path.parent()?.as_os_str().as_bytes()).ok()?;
    // SAFETY: parent is a live NUL-terminated path. Read-only mounts keep the release link.
    (unsafe { libc::access(parent.as_ptr(), libc::W_OK) } == 0).then_some((path, package))
}

#[cfg(target_os = "macos")]
fn package(exe: &Path) -> Option<(PathBuf, DesktopPackage)> {
    let app = exe.ancestors().nth(3)?;
    if app.extension()? != "app" || exe != app.join("Contents/MacOS/nori") {
        return None;
    }
    let package = match std::env::consts::ARCH {
        "aarch64" => DesktopPackage::MacArm,
        "x86_64" => DesktopPackage::MacIntel,
        _ => return None,
    };
    Some((app.to_owned(), package))
}

#[cfg(target_os = "linux")]
fn package(exe: &Path) -> Option<(PathBuf, DesktopPackage)> {
    let mount = PathBuf::from(std::env::var_os("APPDIR")?);
    let image = PathBuf::from(std::env::var_os("APPIMAGE")?).canonicalize().ok()?;
    appimage(exe, &mount, &image)
}

#[cfg(any(test, target_os = "linux"))]
fn appimage(exe: &Path, mount: &Path, image: &Path) -> Option<(PathBuf, DesktopPackage)> {
    // A program opened from another AppImage can inherit both variables.
    let exe = exe.canonicalize().ok()?;
    if exe != mount.join("usr/bin/nori-desktop").canonicalize().ok()? || exe != mount.join("AppRun").canonicalize().ok()? || !image.is_file() {
        return None;
    }
    let package = match std::env::consts::ARCH {
        "aarch64" => DesktopPackage::LinuxArm,
        "x86_64" => DesktopPackage::LinuxX64,
        _ => return None,
    };
    Some((image.to_owned(), package))
}

#[cfg(target_os = "macos")]
pub(super) fn prepare(stage: TempDir, image: &Path) -> io::Result<Prepared> {
    fn run(cmd: &mut Command) -> io::Result<()> {
        let out = cmd.output()?;
        if out.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(String::from_utf8_lossy(&out.stderr).into_owned()))
        }
    }
    let mount = stage.path().join("mounted");
    let candidate = stage.path().join("nori.app");
    fs::create_dir(&mount)?;
    run(Command::new("/usr/bin/hdiutil").args(["attach", "-readonly", "-nobrowse", "-mountpoint"]).arg(&mount).arg(image))?;
    let copied = run(Command::new("/usr/bin/ditto").arg(mount.join("nori.app")).arg(&candidate));
    run(Command::new("/usr/bin/hdiutil").arg("detach").arg(&mount))?;
    copied?;
    run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&candidate))?;
    if !candidate.join("Contents/MacOS/nori").is_file() {
        return Err(io::Error::other("missing nori executable"));
    }
    Ok(Prepared { _stage: stage, candidate })
}

#[cfg(target_os = "linux")]
pub(super) use prepare_image as prepare;

#[cfg(any(test, target_os = "linux"))]
pub(super) fn prepare_image(stage: TempDir, image: &Path) -> io::Result<Prepared> {
    let candidate = stage.path().join("nori.AppImage");
    fs::rename(image, &candidate)?;
    Ok(Prepared { _stage: stage, candidate })
}

impl Prepared {
    #[cfg(any(test, target_os = "linux"))]
    fn replace_image(self, installed: &Path) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        // Keep the user's execute and read permissions, without inheriting special mode bits.
        let mode = fs::metadata(installed)?.permissions().mode() & 0o777;
        fs::set_permissions(&self.candidate, fs::Permissions::from_mode(mode | 0o700))?;
        fs::rename(&self.candidate, installed)
    }

    pub(super) fn launch(self, installed: &Path) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            let from = CString::new(self.candidate.as_os_str().as_bytes())?;
            let to = CString::new(installed.as_os_str().as_bytes())?;
            // SAFETY: both paths live through the call. A failed exchange leaves the running bundle intact.
            if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(target_os = "linux")]
        {
            self.replace_image(installed)
        }
    }
}

// Let the outer watcher exec the new image. A watcher inside the old mount would recover crashes
// with the old version and keep that mount alive across every update.
#[cfg(target_os = "linux")]
const RESTART_IMAGE: i32 = 73;

#[cfg(all(target_os = "linux", not(feature = "test-control")))]
pub fn restart_image(code: i32) {
    if code == RESTART_IMAGE {
        if let Some((path, _)) = std::env::current_exe().ok().and_then(|exe| package(&exe)) {
            restart(&path);
        }
    }
}

#[cfg(any(test, target_os = "linux"))]
fn image_command(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.env_remove("APPDIR").env_remove("APPIMAGE").env_remove("ARGV0");
    cmd
}

pub(super) fn restart(path: &Path) {
    #[cfg(target_os = "linux")]
    let mut command = {
        if std::env::var_os("NORI_WATCHED").is_some() {
            std::process::exit(RESTART_IMAGE);
        }
        image_command(path)
    };
    #[cfg(target_os = "macos")]
    let mut command = Command::new(path.join("Contents/MacOS/nori"));
    // The session has flushed. exec releases the instance lock before the new client claims it.
    let error = command.exec();
    nori_core::alog::info(&format!("restarting nori after update: {error}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_the_running_appimage_is_replaced_and_cancel_keeps_it() {
        let root = nori_testdir::TempDir::new("appimage-update");
        let binary = root.join("mount/usr/bin/nori-desktop");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, b"mounted").unwrap();
        let image = root.join("my player.AppImage");
        fs::write(&image, b"old").unwrap();
        let mount = root.join("mount");
        std::os::unix::fs::symlink("usr/bin/nori-desktop", mount.join("AppRun")).unwrap();
        assert!(appimage(Path::new("/usr/bin/nori-desktop"), &mount, &image).is_none());
        let (target, _) = appimage(&mount.join("AppRun"), &mount, &image).unwrap();
        let make = || {
            let dir = stage(&target).unwrap();
            let download = dir.path().join("download");
            fs::write(&download, b"#!/bin/sh\ntest -z \"$APPDIR$APPIMAGE$ARGV0\" && echo new\n").unwrap();
            prepare_image(dir, &download).unwrap()
        };
        drop(make());
        assert_eq!(fs::read(&image).unwrap(), b"old");
        make().replace_image(&target).unwrap();
        let launched = image_command(&image).output().unwrap();
        assert_eq!(launched.stdout, b"new\n");
        assert_ne!(fs::metadata(image).unwrap().permissions().mode() & 0o100, 0);
        assert_eq!(fs::read(binary).unwrap(), b"mounted");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn exchange_replaces_the_whole_mac_bundle_or_leaves_it_intact() {
        let root = nori_testdir::TempDir::new("bundle-update");
        let app = root.join("My Music.app");
        let binary = app.join("Contents/MacOS/nori");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, b"old").unwrap();
        fs::write(app.join("obsolete"), b"old resource").unwrap();
        assert!(installed(&root.join("nori")).is_none());
        assert_eq!(installed(&binary).unwrap().0, app);
        let work = stage(&app).unwrap();
        let candidate = work.path().join("nori.app");
        assert!(Prepared { _stage: work, candidate }.launch(&app).is_err());
        assert_eq!(fs::read(&binary).unwrap(), b"old");
        let work = stage(&app).unwrap();
        let candidate = work.path().join("nori.app");
        fs::create_dir_all(candidate.join("Contents/MacOS")).unwrap();
        fs::write(candidate.join("Contents/MacOS/nori"), b"new").unwrap();
        Prepared { _stage: work, candidate }.launch(&app).unwrap();
        assert_eq!(fs::read(binary).unwrap(), b"new");
        assert!(!app.join("obsolete").exists());
    }
}
