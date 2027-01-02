mod literals;

use std::path::{Path, PathBuf};

fn main() {
    // Only a few std widgets are used (text fields, scroll bars); cupertino suits both macOS and Linux. Its
    // light or dark palette follows `Theme.dark`.
    let config = slint_build::CompilerConfiguration::new().with_style("cupertino".into());
    // Slint 1.18's language: edition 1.19 sizes `if` and `for` elements anew, which this layout predates.
    let config = config.with_edition((1, 18));
    // Element names in debug builds, for tests that find elements by their component.
    let debug = std::env::var("PROFILE").as_deref() == Ok("debug");
    let config = config.with_debug_info(debug);
    let package = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo runs this"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo runs this"));
    let generated = out.join("app.rs");
    let preview = std::env::var_os("SLINT_LIVE_PREVIEW").is_some();
    // Only local Cargo debug builds benefit from reusing code across UI edits.
    let ci = std::env::var("CI").as_deref() == Ok("true");
    if ci && debug && !preview {
        literals::check_generator(&out);
    }
    let wrapped = std::env::var_os("RUSTC_WRAPPER").is_some_and(|wrapper| !wrapper.is_empty());
    let supported = matches!(
        std::env::var("CARGO_CFG_TARGET_OS").as_deref(),
        Ok("macos" | "linux")
    );
    let compile = || {
        slint_build::compile_with_output_path(
            package.join("ui/app.slint"),
            &generated,
            config.clone(),
        )
        .expect("the interface compiles")
    };
    let separate_literals = debug && supported && !preview && !ci;
    if separate_literals {
        println!("cargo:rerun-if-env-changed=RUSTC_WRAPPER");
    }
    let read = if separate_literals && wrapped {
        let (read, table) =
            i_slint_compiler::generator::rust::literals::with_literal_table(compile);
        match literals::build(&table, &out, &generated) {
            Ok(()) => read,
            Err(error) => {
                println!("cargo:warning=the interface's literals stay in its code: {error}");
                compile()
            }
        }
    } else {
        compile()
    };
    name_files_from_here(&package, &out, &generated, &read);
    println!("cargo:rerun-if-env-changed=CI");
    // What slint_build::compile_with_config tells Cargo, with the paths from this package.
    // The live preview's code names this checkout's app.slint to reload it, so its build stays this checkout's.
    for file in &read {
        let relative = from(&package, file).filter(|_| !preview);
        println!(
            "cargo:rerun-if-changed={}",
            relative.unwrap_or_else(|| file.clone()).display()
        );
    }
    for name in [
        "STYLE",
        "FONT_SIZES",
        "SCALE_FACTOR",
        "ASSET_SECTION",
        "EMBED_RESOURCES",
        "EMIT_DEBUG_INFO",
        "LIVE_PREVIEW",
        "BUNDLE_TRANSLATIONS",
        "ENABLE_EXPERIMENTAL_FEATURES",
    ] {
        println!("cargo:rerun-if-env-changed=SLINT_{name}");
    }
    println!(
        "cargo:rustc-env=SLINT_INCLUDE_GENERATED={}",
        generated.display()
    );
}

/// Slint includes the fonts by absolute path, so the interface, the slowest crate to compile, was
/// built again in each checkout. Relative to the generated file they are the same in all of them, and a new
/// worktree can use the build of the `target/` it is cloned from.
fn name_files_from_here(package: &Path, out: &Path, generated: &Path, read: &[PathBuf]) {
    // Only in the repository's own `target/`: from elsewhere (CARGO_TARGET_DIR, Bazel) the way there differs or is
    // gone when rustc runs.
    let target = package
        .join("../..")
        .canonicalize()
        .expect("the package is in the repository")
        .join("target");
    if !out.canonicalize().is_ok_and(|out| out.starts_with(&target)) {
        return;
    }
    let mut code = std::fs::read_to_string(generated).expect("the interface was written");
    for file in read {
        if let Some(relative) = from(out, file).filter(|path| out.join(path).exists()) {
            let include = |path: &Path| format!("include_bytes ! ({:?})", path.to_string_lossy());
            code = code.replace(&include(file), &include(&relative));
        }
    }
    std::fs::write(generated, code).expect("the interface is written");
}

/// `file` as seen from `folder`, both absolute.
fn from(folder: &Path, file: &Path) -> Option<PathBuf> {
    let shared = folder
        .components()
        .zip(file.components())
        .take_while(|(a, b)| a == b)
        .count();
    if shared == 0 {
        return None;
    }
    let up = folder.components().skip(shared).map(|_| "..".as_ref());
    Some(
        up.chain(file.components().skip(shared).map(|part| part.as_os_str()))
            .collect(),
    )
}
