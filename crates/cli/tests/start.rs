//! The terminal's start as a process, when it can't have its data folder: it says why, and ends before it
//! opens anything there.

use std::process::{Command, Output};

use nori_host::desktop::folder::{claimed, Client};

/// The terminal run with `args`, its data under `home`, in the system language `locale`.
fn terminal(home: &std::path::Path, locale: &str, args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nori-cli")).args(args).env("XDG_DATA_HOME", home).env("LC_ALL", locale).output().unwrap()
}

fn said(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

/// A script on a folder another app holds ends, and writes nothing there.
#[test]
fn a_script_on_a_folder_another_app_holds_ends() {
    let data = nori_testdir::TempDir::new("cli-script-held");
    let _running = claimed(data.path(), Client::Terminal).unwrap();
    let out = terminal(data.path(), "en_US.UTF-8", &["--script".as_ref(), "--data".as_ref(), data.path().as_os_str()]);
    assert_eq!((out.status.code(), said(&out).as_str()), (Some(1), "nori is already running in another terminal"));
    assert!(!data.join("nori.db").exists());
}
