fn main() {
    // Nothing loads the app as a library. Left alone, the Mac linker lists every function that thin LTO keeps
    // global (10 MB of names), and keeps those that nothing calls.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-no_exported_symbols");
        // The unoptimized binary exceeds compact unwind's 16 MiB limit. Keep the DWARF fallback
        // and warn about its cost in release builds. Older Apple linkers lack this option.
        let flag = "-no_warn_eh_frame_too_large";
        if cfg!(target_os = "macos") && std::env::var("PROFILE").as_deref() == Ok("debug")
            && std::env::var_os("RUSTC_LINKER").is_none()
            && std::process::Command::new("ld").args([flag, "-v"]).output().is_ok_and(|out| out.status.success()) {
            println!("cargo:rustc-link-arg-bins=-Wl,{flag}");
        }
    }
    let about = nori_windows_res::About { binary: "nori-cli", description: "nori in the terminal", version: env!("CARGO_PKG_VERSION") };
    nori_windows_res::embed(&about, std::path::Path::new("../../docs/brand/nori.ico"));
}
