use cranelift_assembler_x64_meta as meta;
use std::env;
use std::fs::File;
use std::io::Write;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = env::var("OUT_DIR").expect("The OUT_DIR environment variable must be set");
    let out_dir = Path::new(&out_dir);
    // Cranelift always uses AsReg, but Nori only compiles plugins for the running device.
    // Avoid generating the x64 instruction set on ARM. Use Cargo's target, not the build host.
    println!("cargo:rustc-check-cfg=cfg(registers_only)");
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64")
        && !cfg!(any(feature = "full", feature = "fuzz"))
    {
        println!("cargo:rustc-cfg=registers_only");
        std::fs::write(out_dir.join("generated-files.rs"), "vec![]").unwrap();
        return;
    }
    let built_files = [meta::generate_rust_assembler(out_dir, "assembler.rs")];
    // The library includes the generated source. Only the file-listing binary
    // embeds the build path and needs recompiling in another checkout.
    println!("cargo:rustc-env=NORI_GENERATED_SOURCE_DIR={}", out_dir.display());

    // Generating this additional bit of Rust is necessary for listing the
    // generated files.
    let mut vec_of_built_files = File::create(out_dir.join("generated-files.rs")).unwrap();
    writeln!(vec_of_built_files, "vec![").unwrap();
    for file in &built_files {
        writeln!(vec_of_built_files, "  {:?}.into(),", file.display()).unwrap();
    }
    writeln!(vec_of_built_files, "]").unwrap();
}
