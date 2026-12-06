fn main() {
    let about = nori_windows_res::About { binary: "nori-cli", description: "nori in the terminal", version: env!("CARGO_PKG_VERSION") };
    nori_windows_res::embed(&about, std::path::Path::new("../../docs/brand/nori.ico"));
}
