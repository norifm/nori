//! tools/sccache.sh for Windows, which cannot run a shell script as Cargo's rustc wrapper: compiles the generated
//! desktop interface on every core.
use std::ffi::OsString;
use std::process::{exit, Command};

fn main() {
    let mut args = std::env::args_os().skip(1);
    let mut rustc = Command::new(args.next().expect("Cargo names the compiler first"));
    let args: Vec<OsString> = args.collect();
    rustc.args(&args);
    if args.windows(2).any(|pair| pair[0] == "--crate-name" && pair[1] == "nori_desktop_ui") {
        rustc.env("RUSTC_BOOTSTRAP", "1").arg("-Zthreads=0");
    }
    exit(rustc.status().expect("the compiler starts").code().unwrap_or(1));
}
