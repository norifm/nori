plugins {
    alias(libs.plugins.android.application) apply false
    alias(libs.plugins.android.library) apply false
    alias(libs.plugins.compose.compiler) apply false
}

// The ABIs of the build: the Rust core is built for them (:core) and the APK holds only them (:app), so no ABI
// installs without the core. The order: -PrustTargets (comma-separated); the ABI Android Studio sends when it deploys
// to a device (`android.injected.build.abi`, its first entry); arm64-v8a for a shipping build (release, perf, nightly,
// fdroid, bundle); the host's emulator ABI. A debug build is for one ABI only: building both every time doubled each
// build for a chip nobody was going to run it on. A phone takes a debug build with -PrustTargets=arm64-v8a.
val shipping = gradle.startParameter.taskNames.any { t ->
    listOf("release", "perf", "nightly", "fdroid", "bundle").any { t.contains(it, ignoreCase = true) }
}
val emulatorAbi = if (System.getProperty("os.arch") in listOf("aarch64", "arm64")) "arm64-v8a" else "x86_64"
val deviceAbi = (findProperty("android.injected.build.abi") as String?)?.substringBefore(',')?.takeIf { it.isNotBlank() }
extra["shipping"] = shipping
extra["rustTargets"] = ((findProperty("rustTargets") as String?)
    ?: deviceAbi
    ?: if (shipping) "arm64-v8a" else emulatorAbi).split(",")
