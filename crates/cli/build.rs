fn main() {
    // Nothing loads the app as a library. Left alone, the Mac linker lists every function that thin LTO keeps
    // global (10 MB of names), and keeps those that nothing calls.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-no_exported_symbols");
    }
    let about = nori_windows_res::About { binary: "nori-cli", description: "nori in the terminal", version: env!("CARGO_PKG_VERSION") };
    nori_windows_res::embed(&about, std::path::Path::new("../../docs/brand/nori.ico"));
}
