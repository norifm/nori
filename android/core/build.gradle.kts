import org.gradle.api.DefaultTask
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.ConfigurableFileCollection
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.provider.ListProperty
import org.gradle.api.provider.Property
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputFile
import org.gradle.api.tasks.InputFiles
import org.gradle.api.tasks.CacheableTask
import org.gradle.api.tasks.Internal
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction
import org.gradle.process.ExecOperations
import javax.inject.Inject

plugins {
    alias(libs.plugins.android.library)
}

// Which ABIs the Rust core is built for. Asked explicitly with -PrustTargets; otherwise a debug build is for the
// host's emulator architecture and a perf or release build for phones (arm64-v8a): building both every time doubled
// each build for a chip nobody was going to run it on.
val shipping = gradle.startParameter.taskNames.any { t -> listOf("release", "perf", "nightly", "fdroid", "bundle").any { t.contains(it, ignoreCase = true) } }
val emulatorAbi = if (System.getProperty("os.arch") in listOf("aarch64", "arm64")) "arm64-v8a" else "x86_64"
val rustTargets = (project.findProperty("rustTargets") as String? ?: if (shipping) "arm64-v8a" else emulatorAbi).split(",")
val rustProfile = project.findProperty("rustProfile") as String? ?: if (shipping) "dist" else "android-dev"
// AutoMix analyzes beats offline. Use -PrustFeatures= for classical beat grids only.
val rustFeatures = project.findProperty("rustFeatures") as String? ?: "neural-beats"
// `-PrustJniLibs=<dir>`: the core already built, one directory per ABI (the release workflow builds each ABI on its
// own runner); cargo is not run.
val prebuiltJniLibs = project.findProperty("rustJniLibs") as String?
val cargoRoot = rootProject.projectDir
val ndkDirPath: String = System.getenv("ANDROID_NDK_HOME")
    ?: file("${System.getenv("ANDROID_HOME") ?: System.getenv("ANDROID_SDK_ROOT") ?: "${System.getProperty("user.home")}/Android/Sdk"}/ndk").listFiles()
        ?.filter { it.isDirectory }?.maxByOrNull { it.name }?.absolutePath
    ?: error("NDK not found; set ANDROID_NDK_HOME")

// nori ignores a result on purpose wherever a failure is not worth telling; Kotlin 2.5 warns about each.
kotlin { compilerOptions { freeCompilerArgs.add("-Xreturn-value-checker=disable") } }

android {
    namespace = "dev.nori.music.core"
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }

    defaultConfig {
        minSdk = 26
        ndk { abiFilters += rustTargets }
        consumerProguardFiles("consumer-rules.pro")
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    // NoriLog writes to logcat, which a JVM test has only as stubs.
    testOptions { unitTests.isReturnDefaultValues = true }
}

// InitOrderTest reads the declaration order from source, which can change without changing the bytecode.
tasks.withType<Test>().configureEach {
    inputs.files(fileTree("src/main/kotlin/dev/nori/music") {
        include("Nori.kt", "playback/RustPlayer.kt", "playback/PlayerConnection.kt")
    }).withPathSensitivity(PathSensitivity.RELATIVE)
}

// ---- Rust core -------------------------------------------------------------

@CacheableTask
abstract class CargoNdkTask @Inject constructor(private val exec: ExecOperations) : DefaultTask() {
    @get:InputFiles @get:PathSensitive(PathSensitivity.RELATIVE) abstract val sources: ConfigurableFileCollection
    @get:Input abstract val toolchain: Property<String>
    @get:Input abstract val buildEnvironment: Property<String>
    @get:InputFile @get:PathSensitive(PathSensitivity.NONE) abstract val ndkVersion: RegularFileProperty
    @get:Input abstract val targets: ListProperty<String>
    @get:Input abstract val profile: Property<String>
    @get:Input abstract val features: Property<String>
    @get:Internal abstract val ndkDir: Property<String>
    @get:Internal abstract val workDir: DirectoryProperty
    @get:OutputDirectory abstract val outputDir: DirectoryProperty

    @TaskAction
    fun run() {
        val out = outputDir.get().asFile
        out.deleteRecursively()
        out.mkdirs()
        val args = mutableListOf("cargo", "ndk")
        targets.get().forEach { args += listOf("-t", it) }
        args += listOf("-o", out.absolutePath, "build", "-p", "nori-android")
        args += listOf("--profile", profile.get())
        if (features.get().isNotBlank()) args += listOf("--features", features.get())
        exec.exec {
            workingDir = workDir.get().asFile
            environment("ANDROID_NDK_HOME", ndkDir.get())
            commandLine(args)
        }
        // Strip the debug APK's copy before Gradle merges it several times. Cargo keeps the symbols.
        if (profile.get() == "android-dev") {
            val strip = File(ndkDir.get(), "toolchains/llvm/prebuilt").listFiles().orEmpty()
                .flatMap { listOf(it.resolve("bin/llvm-strip"), it.resolve("bin/llvm-strip.exe")) }
                .singleOrNull { it.isFile } ?: return
            out.walkTopDown().filter { it.name == "libnorimusic.so" }.forEach { lib ->
                exec.exec { commandLine(strip, "--strip-unneeded", lib) }
            }
        }
    }
}

@CacheableTask
abstract class UniffiBindgenTask @Inject constructor(private val exec: ExecOperations) : DefaultTask() {
    @get:InputFiles @get:PathSensitive(PathSensitivity.RELATIVE) abstract val sources: ConfigurableFileCollection
    @get:Input abstract val toolchain: Property<String>
    @get:Input abstract val buildEnvironment: Property<String>
    @get:Internal abstract val workDir: DirectoryProperty
    @get:OutputDirectory abstract val outputDir: DirectoryProperty

    @TaskAction
    fun run() {
        // The JNI generator reads the crates' sources (src:), so nothing has to be built for the host first.
        val out = outputDir.get().asFile
        out.deleteRecursively()
        exec.exec {
            workingDir = workDir.get().asFile
            commandLine("cargo", "run", "-q", "-p", "uniffi-bindgen", "--", "bindings", "src:nori-android", out.absolutePath)
        }
    }
}

val rustToolchain = providers.exec { commandLine("rustc", "-vV") }.standardOutput.asText
val cargoNdkVersion = providers.exec { commandLine("cargo", "ndk", "--version") }.standardOutput.asText
// NORI_SUPPORT_URL is read by the core at compile time (its Support page).
val rustEnvironment = listOf("RUSTFLAGS", "RUSTUP_TOOLCHAIN", "CC", "CXX", "CFLAGS", "CXXFLAGS", "CXXSTDLIB", "NORI_SUPPORT_URL")
    .map { name -> providers.environmentVariable(name).orElse("").map { "$name=$it" } }
    .reduce { a, b -> a.zip(b) { x, y -> "$x\n$y" } }
    .zip(providers.environmentVariablesPrefixedBy("CARGO_")) { flags, cargo ->
        "$flags\n${cargo.filterKeys { it !in setOf("CARGO_TARGET_DIR", "CARGO_BUILD_JOBS", "CARGO_MAKEFLAGS", "CARGO_TERM_COLOR") }.toSortedMap()}"
    }
    .zip(providers.environmentVariablesPrefixedBy("CC_")) { flags, cc -> "$flags\n${cc.toSortedMap()}" }
    .zip(providers.environmentVariablesPrefixedBy("CXX_")) { flags, cxx -> "$flags\n${cxx.toSortedMap()}" }
val cargoHome = providers.environmentVariable("CARGO_HOME").orElse("${System.getProperty("user.home")}/.cargo")
val cargoInputs = files(cargoRoot.resolve("Cargo.toml"), cargoRoot.resolve("Cargo.lock"), cargoRoot.resolve(".cargo/config"), cargoRoot.resolve(".cargo/config.toml"), cargoRoot.resolve("rust-toolchain.toml"), cargoRoot.resolve("rust-toolchain"), cargoHome.map { "$it/config" }, cargoHome.map { "$it/config.toml" })
// Crates nori-android transitively depends on (checked by nori-testdir's android_native_inputs test):
// Includes optional path dependencies listed in those manifests, even when their features are off.
val nativeCrates = listOf("android", "audio", "automix", "backup", "beat-model", "cert", "core", "covers", "db", "decode", "devices", "engine", "host", "http", "jellyfin", "library", "local", "look", "lyrics", "lyrics-kernel", "mix", "model", "mpris", "net", "output-cpal", "pack", "peer", "perf", "player", "plugin-bindings", "plugin-index", "plugins", "queue", "remote", "settings", "settings-derive", "sink-protocol", "stretch", "sync", "tasks", "time", "transfers", "uniffi-jni-runtime")
val nativeInputs = fileTree(cargoRoot.resolve("crates")) {
    nativeCrates.forEach { include("$it/**") }
    include("*/Cargo.toml")
    exclude("**/.DS_Store", "**/tests/**", "**/benches/**", "**/examples/**", "plugins/fixture/**")
}
// The plugin bindings read wit/ and the patched codecs live in vendor/. Slint is desktop only.
val sharedNativeInputs = files(cargoRoot.resolve("wit"), fileTree(cargoRoot.resolve("vendor")) { exclude("i-slint-core/**", "i-slint-renderer-skia/**") })
// Match the API crates in crates/android/build.rs. The android modules implement hand-written JNI.
// Keep the crate root and its config for UniFFI's namespace.
val bindingCrates = listOf("core", "model", "db", "net", "library", "settings", "lyrics", "devices", "queue", "transfers", "perf", "remote", "look", "plugins", "backup", "cert", "local", "covers", "sync", "uniffi-bindgen")
val bindingInputs = fileTree(cargoRoot.resolve("crates")) {
    bindingCrates.forEach { include("$it/src/**", "$it/Cargo.toml", "$it/uniffi.toml", "$it/build.rs") }
    include("*/Cargo.toml", "android/src/lib.rs", "android/uniffi.toml", "android/build.rs")
}

val cargoNdkBuild = tasks.register<CargoNdkTask>("cargoNdkBuild") {
    group = "rust"
    description = "Cross-compile the Rust core for Android ABIs"
    sources.from(cargoInputs, nativeInputs, sharedNativeInputs)
    toolchain.set(rustToolchain.zip(cargoNdkVersion) { rust, ndk -> "$rust\n$ndk" })
    buildEnvironment.set(rustEnvironment)
    ndkVersion.set(file("$ndkDirPath/source.properties"))
    targets.set(rustTargets)
    profile.set(rustProfile)
    features.set(rustFeatures)
    ndkDir.set(ndkDirPath)
    workDir.set(cargoRoot)
    outputDir.set(layout.buildDirectory.dir("rust/jniLibs"))
}

val uniffiBindgen = tasks.register<UniffiBindgenTask>("uniffiBindgen") {
    group = "rust"
    description = "Generate the Kotlin bindings with uniffi-bindgen-kotlin-jni"
    sources.from(cargoInputs, bindingInputs, cargoRoot.resolve("vendor/uniffi_bindgen"))
    toolchain.set(rustToolchain)
    buildEnvironment.set(rustEnvironment)
    workDir.set(cargoRoot)
    outputDir.set(layout.buildDirectory.dir("generated/uniffi"))
}

androidComponents {
    onVariants { variant ->
        variant.sources.java?.addGeneratedSourceDirectory(uniffiBindgen, UniffiBindgenTask::outputDir)
        if (prebuiltJniLibs != null) variant.sources.jniLibs?.addStaticSourceDirectory(prebuiltJniLibs)
        else variant.sources.jniLibs?.addGeneratedSourceDirectory(cargoNdkBuild, CargoNdkTask::outputDir)
    }
}

dependencies {
    api(libs.media3.exoplayer)
    api(libs.media3.session)
    implementation(libs.media3.datasource.okhttp)
    // A plugin's looping sleeve may be HLS (MotionPlayer); nothing of it is loaded until one plays.
    implementation(libs.media3.exoplayer.hls)
    api(libs.okhttp)
    api(libs.kotlinx.coroutines.android)
    implementation(libs.kotlinx.coroutines.guava)
    implementation(libs.androidx.core.ktx)
    testImplementation("junit:junit:4.13.2")
}
