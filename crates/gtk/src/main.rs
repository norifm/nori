//! nori's GTK windows, a program of their own that ends with its window: a client linking GTK and WebKitGTK
//! loads all of their libraries at every start. `nori-sign-in-window` starts the sign-in page, the desktop's
//! `picker` the rest. A picker writes the path chosen to stdout, nothing when cancelled.

#[cfg(target_os = "linux")]
fn main() {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;

    // Its client gone, nobody hears what is chosen.
    // SAFETY: plain integers.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
    }
    nori_sign_in_window::serve_if_asked(nori_sign_in_page::run);
    let mut args = std::env::args_os().skip(1);
    let what = args.next().unwrap_or_default();
    let mut dialog = rfd::FileDialog::new();
    let mut error = String::new();
    let text = |args: &mut dyn Iterator<Item = std::ffi::OsString>| args.next().unwrap_or_default().to_string_lossy().into_owned();
    while let Some(option) = args.next() {
        match option.to_str() {
            Some("--title") => dialog = dialog.set_title(text(&mut args)),
            Some("--in") => dialog = dialog.set_directory(args.next().unwrap_or_default()),
            Some("--name") => dialog = dialog.set_file_name(text(&mut args)),
            Some("--only") => {
                let (name, kinds) = (text(&mut args), text(&mut args));
                dialog = dialog.add_filter(name, &kinds.split(',').collect::<Vec<_>>());
            }
            Some("--text") => error = text(&mut args),
            _ => usage(),
        }
    }
    let picked = match what.to_str() {
        Some("--folder") => dialog.pick_folder(),
        Some("--file") => dialog.pick_file(),
        Some("--save") => dialog.save_file(),
        Some("--error") => {
            rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("nori").set_description(error).show();
            return;
        }
        _ => usage(),
    };
    if let Some(path) = picked {
        let mut out = std::io::stdout().lock();
        if out.write_all(path.as_os_str().as_bytes()).and_then(|()| out.flush()).is_err() {
            std::process::exit(1);
        }
    }
}

#[cfg(target_os = "linux")]
fn usage() -> ! {
    eprintln!("nori's own windows, started by nori: --sign-in TITLE ADDRESS [PROXY] | --folder|--file|--save [--title TITLE] [--in FOLDER] [--name NAME] [--only NAME KIND,KIND] | --error --text TEXT");
    std::process::exit(2)
}

#[cfg(not(target_os = "linux"))]
fn main() {}
