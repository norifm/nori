//! The system's file pickers and its error box, each waited for by the thread that opens it. On Linux they are
//! GTK's, in `nori-gtk`, a process of their own ([`nori_sign_in_window::program`]).

use std::path::{Path, PathBuf};

/// The files a picker offers: the name of the kind, and its extensions.
pub type Only<'a> = (&'a str, &'a [&'a str]);

/// No picker opened: on Linux `nori-gtk` is missing, or could not start.
#[derive(Debug)]
pub struct NoPicker;

/// What the user chose; None when they closed the picker.
pub type Picked = Result<Option<PathBuf>, NoPicker>;

/// A folder the user chooses, starting in `start`, under `title` or the system's own.
pub fn folder(title: Option<&str>, start: Option<&Path>) -> Picked {
    system::pick(system::Ask::Folder, title, start, None, None)
}

/// A file the user chooses, under `title` or the system's own.
pub fn file(title: Option<&str>, only: Option<Only>) -> Picked {
    system::pick(system::Ask::File, title, None, None, only)
}

/// Where the user wants a file saved, offered as `name`.
pub fn save(name: &str, only: Only) -> Picked {
    system::pick(system::Ask::Save, None, None, Some(name), Some(only))
}

/// Says `text` in an error box, until it is closed.
pub fn error(text: &str) {
    system::error(text);
}

#[cfg(target_os = "linux")]
mod system {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::process::{Command, Stdio};

    use super::*;

    pub enum Ask { Folder, File, Save }

    pub fn pick(ask: Ask, title: Option<&str>, start: Option<&Path>, name: Option<&str>, only: Option<Only>) -> Picked {
        let mut window = Command::new(nori_sign_in_window::program().ok_or(NoPicker)?);
        window.arg(match ask { Ask::Folder => "--folder", Ask::File => "--file", Ask::Save => "--save" });
        if let Some(title) = title {
            window.args(["--title", title]);
        }
        if let Some(start) = start {
            window.arg("--in").arg(start);
        }
        if let Some(name) = name {
            window.args(["--name", name]);
        }
        if let Some((name, kinds)) = only {
            window.args(["--only", name, &kinds.join(",")]);
        }
        let path = run(window).ok_or(NoPicker)?;
        Ok((!path.is_empty()).then(|| OsString::from_vec(path).into()))
    }

    pub fn error(text: &str) {
        if let Some(program) = nori_sign_in_window::program() {
            let mut window = Command::new(program);
            window.args(["--error", "--text", text]);
            run(window);
        }
    }

    /// What `window` wrote, once it is closed.
    fn run(mut window: Command) -> Option<Vec<u8>> {
        match window.stdin(Stdio::null()).stderr(Stdio::null()).output() {
            Ok(out) if out.status.success() => Some(out.stdout),
            Ok(out) => {
                nori_core::alog::info(&format!("a system window ended with {}", out.status));
                None
            }
            Err(e) => {
                nori_core::alog::info(&format!("no system window: {e}"));
                None
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod system {
    use super::*;

    pub enum Ask { Folder, File, Save }

    pub fn pick(ask: Ask, title: Option<&str>, start: Option<&Path>, name: Option<&str>, only: Option<Only>) -> Picked {
        let mut dialog = rfd::AsyncFileDialog::new();
        if let Some(title) = title {
            dialog = dialog.set_title(title);
        }
        if let Some(start) = start {
            dialog = dialog.set_directory(start);
        }
        if let Some(name) = name {
            dialog = dialog.set_file_name(name);
        }
        if let Some((name, kinds)) = only {
            dialog = dialog.add_filter(name, kinds);
        }
        let picked = pollster::block_on(async {
            match ask {
                Ask::Folder => dialog.pick_folder().await,
                Ask::File => dialog.pick_file().await,
                Ask::Save => dialog.save_file().await,
            }
        });
        Ok(picked.map(|picked| picked.path().to_path_buf()))
    }

    pub fn error(text: &str) {
        rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("nori").set_description(text).show();
    }
}
