// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

fn main() {
    // The unit tests compile `slint!` sources that read properties back through the
    // debug-info channel and declare them `@testable` (experimental).
    println!("cargo:rustc-env=SLINT_EMIT_DEBUG_INFO=1");
    println!("cargo:rustc-env=SLINT_ENABLE_EXPERIMENTAL_FEATURES=testable");

    cfg_aliases::cfg_aliases! {
        supports_headless: { any(feature = "renderer-software", feature = "renderer-skia") },
        // Skia's software rasterizer is not built on Android.
        skia_headless: { all(feature = "renderer-skia", not(target_os = "android")) },
    }
}
