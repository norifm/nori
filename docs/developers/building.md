# Building

This page shows how to build each nori client from source, and the release, nightly and perf builds.
Run every command from the repository's root. To run the tests, see [Testing](testing.md).

## Prerequisites

Every build needs these tools:

- Rust stable, installed with rustup.
- sccache: `cargo install --locked sccache`. `.cargo/config.toml` sends every compile through it, so
  Cargo fails without it. To build without it, set `RUSTC_WRAPPER=` (empty), as CI does.
- FFmpeg 8 or newer on the `PATH`, for the Rust tests and the local server.

Each client needs more. Install only what you build:

| Client | You also need |
| --- | --- |
| Android | Android SDK Platform 37.2, the NDK, a JDK 17 or newer, `cargo-ndk`, the Rust Android targets |
| Desktop and terminal, macOS | Xcode's command line tools |
| Desktop and terminal, Windows | The MSVC build tools (Visual Studio's C++ workload) |
| Desktop and terminal, Linux | The packages below |
| Web client | The tools in [Build the web client](#build-the-web-client) |
| iPod app, Linux release packages | Docker |

For Android, add the targets and `cargo-ndk`:

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
cargo install cargo-ndk
```

On Ubuntu or Debian, the desktop and terminal apps need these packages, the ones that
`tools/host-release/Dockerfile` installs:

```sh
sudo apt install build-essential pkg-config clang libasound2-dev libfontconfig1-dev libfreetype6-dev \
  libegl1-mesa-dev libgl1-mesa-dev libwayland-dev libxkbcommon-dev libx11-dev \
  libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev
```

Optional tools: `cargo-nextest` for `tools/check.sh rust`, and `bazelisk` for the Bazel backend. On a
Mac, `brew install cargo-nextest bazelisk` installs both.

### Parallel jobs

Cargo and Bazel use every core of a developer's machine. CI caps Cargo with `CARGO_BUILD_JOBS` in each
workflow, to fit its runners' memory. To cap a machine of your own, set `CARGO_BUILD_JOBS` in your
environment. `gradle.properties` keeps four Gradle workers everywhere.

## Build and test the Rust workspace

```sh
cargo build --workspace
cargo test --workspace            # every Rust test, doctests included
cargo test -p nori-player         # one crate
```

The plugin host's tests build a plugin to WebAssembly. Add its target once:
`rustup target add wasm32-wasip2`. Without it, a test fails with "the fixture builds (rustup target add
wasm32-wasip2)".

### Cargo profiles

The workspace defines these profiles in `Cargo.toml`:

| Profile | Used by | What it is |
| --- | --- | --- |
| `dev` | `cargo build`, `cargo test`, `cargo clippy` | Workspace incremental builds, debug info off, and targeted `-O2`/`-O3` |
| `android-dev` | Debug APKs | Inherits `dev` with `nori-android` at `-O0` so debug APKs compile and link quickly while audio and codecs stay optimized |
| `release` | `cargo run --release` | Optimized and incremental, so an edit rebuilds in seconds |
| `profiling` | `tools/flame.py` | `release` with line tables, so stacks have names |
| `dist` | Release, perf and nightly APKs, desktop packages, the iPod app | Fat LTO, one codegen unit, stripped |
| `web` | `web/build.sh` | `dist` with `opt-level = "z"` and `panic = "abort"` |

For a fresh build where compile time matters more than runtime, try
`CARGO_PROFILE_DEV_LTO=off cargo build -j4 -p nori-player`. This disables link-time optimization
within each crate. Keep the same setting across edits to reuse the compiled dependencies.
The default runs the playback tests faster.

`dist` takes minutes to link. It keeps `panic = "unwind"`, so a panic in the core comes out in Kotlin as
an exception. To get backtrace lines or a debugger's variables, set `CARGO_PROFILE_DEV_DEBUG=line-tables-only`
or `CARGO_PROFILE_DEV_DEBUG=true` for that session.

## Build the Android app

### Build the debug APK and install it on the emulator

You need the Android prerequisites and an Android Virtual Device (AVD). `tools/test-avd.sh` makes
`nori-test`: the plain AOSP image with no Play services, a 720 × 1280 screen, 2 GB and 2 cores.

1. Start the emulator headless: `tools/emulator.sh nori-test 5554`.

   The script prints `emulator-5554 ready` when the emulator booted. If it says the emulator did not
   boot, read `build/emulators/emulator-5554.log`.

2. Build the debug APK: `./gradlew :app:assembleDebug`.

   If Gradle says "SDK location not found", set `ANDROID_HOME`, or `sdk.dir` in `local.properties`.
   If it says "NDK not found", set `ANDROID_NDK_HOME` to the NDK's folder.

3. Install it: `adb install -r android/app/build/outputs/apk/debug/app-debug.apk`.

   If adb says `INSTALL_FAILED_UPDATE_INCOMPATIBLE`, a copy signed with another key is installed. Remove
   it with `adb uninstall dev.nori.music`, then install again.

4. Open the app: `tools/app.sh launch`.

5. Sign in. For a local server, start `tools/dev-server.sh` and sign in to `http://10.0.2.2:4533` as
   `admin` with the password `admin`.

A debug build compiles the Rust core for the host's emulator ABI (`arm64-v8a` on arm64 hosts, `x86_64`
elsewhere), with the `android-dev` Cargo profile. To build through the shared queue instead, run
`tools/check.sh android`. To check only that the Kotlin compiles, run
`./gradlew :app:compileDebugKotlin -PrustTargets=arm64-v8a`.

### Start several emulators

Give each emulator its own AVD and its own even port. An AVD runs only once at a time, and
`emulator -list-avds` lists them.

```sh
tools/test-avd.sh nori-test-2
tools/emulator.sh nori-test 5554
tools/emulator.sh nori-test-2 5556
```

[Testing](testing.md) shows how the device checks share these emulators.

### Gradle properties

These properties change what the Android build makes:

| Property | Default | Effect |
| --- | --- | --- |
| `-PrustTargets=arm64-v8a` | Depends on the build type | The ABIs the Rust core is built for, comma-separated |
| `-PrustProfile=dist` | Depends on the build type | The Cargo profile of the native library |
| `-PrustFeatures=` | `neural-beats` | The core's Cargo features. An empty value leaves out the [bundled beat model](../../crates/player/models/README.md) and keeps classical beat detection. |
| `-PrustJniLibs=<dir>` | None | Uses a core already built, one folder per ABI, and skips Cargo |
| `-PpretendVersion=0.3.9` | None | Builds the app as an older version, to test the updater |

A debug build defaults to the host's emulator ABI and the `android-dev` profile, and leaves `BuildConfig.GIT_SHA` empty so moving `HEAD` does not invalidate Gradle's Kotlin compile or configuration caches. Release, perf and nightly builds default to `arm64-v8a`, the `dist` profile, and the current commit SHA.

Local debug builds reuse Rust's incremental compilation data after edits. For `android-dev`,
Gradle strips its copy of `libnorimusic.so` before merging native libraries. Use the original
in `target/<rust-target>/android-dev/` when you need symbols. The Checks workflow
disables incremental compilation with `CARGO_INCREMENTAL=0`. Use `tools/check.sh android --profile`
to see which Gradle tasks run after an edit.

Gradle caches the native library and Kotlin bindings separately. Editing a hand-written JNI module
such as `crates/android/src/player.rs` rebuilds the library and reuses the bindings. Keep UniFFI
exports in the domain crates. The Android crate supplies the namespace. Both generators use
[nori's copy of uniffi_bindgen](../../vendor/uniffi_bindgen/NORI.md) to share type IDs
between methods. Changing the generator invalidates both Gradle tasks.

Add new native dependencies to `nativeCrates` in `android/core/build.gradle.kts`.
The `android_native_crates_cover_all_android_dependencies` test checks that list.
For a crate with UniFFI exports, also update `bindingCrates` and the source list in
`crates/android/build.rs` so Kotlin and Rust regenerate together.

### Release APK

`tools/apk.sh` builds a release APK into `build/nori-music-<version>-<abis>.apk`:

```sh
tools/apk.sh                     # arm64-v8a, for phones
tools/apk.sh x86_64              # for an x86_64 emulator
tools/apk.sh arm64-v8a,x86_64    # both ABIs in one, bigger, APK
tools/apk.sh --install           # arm64-v8a, then install it on the connected device
```

The APK uses the release key from `keystore.properties`, or from the environment variables
`KEYSTORE_FILE`, `KEYSTORE_PASSWORD`, `KEY_ALIAS` and `KEY_PASSWORD`. Without a release key, Gradle signs
it with the debug key. That APK cannot update a copy signed with the release key.

### Nightly build

The nightly build is a release build named "nori nightly" (`dev.nori.music.nightly`). It installs beside
the real app, with its own sign-in, settings and downloads. CI publishes one each night.

```sh
./gradlew :app:assembleNightly -PrustTargets=arm64-v8a
```

### F-Droid build

The F-Droid build is the release itself (`dev.nori.music`), with nothing non-free in it. It leaves out
Stripe's payment sheet, so Support pays on Stripe's checkout page in the browser. It also leaves out the
updater: it checks for no updates and asks for no right to install them. The Stripe code lives in
`src/stripe`, which every other build type gets; `src/fdroid` holds its stand-ins and the manifest change.

```sh
./gradlew :app:assembleFdroid -PrustTargets=arm64-v8a
```

F-Droid builds each release tag once per ABI and signs the APKs with its own key. An install from
F-Droid and one from GitHub can't update each other. Each APK has its own versionCode, the release's
times ten plus the ABI's place (armeabi-v7a 1, arm64-v8a 2, x86_64 3). Gradle sets it for the `fdroid`
build type when `rustTargets` names one ABI.

`packaging/fdroid/dev.nori.music.yml` is the recipe kept in F-Droid's
[fdroiddata](https://gitlab.com/fdroid/fdroiddata) as `metadata/dev.nori.music.yml`. F-Droid's bot adds
each new release tag to it there. Change it here first, then send the change to fdroiddata. Check it with
`fdroid lint` and `fdroid rewritemeta` from fdroidserver in an fdroiddata checkout.

The store listing is `fastlane/metadata/android/en-US/`: the title, both descriptions, the icon and the
screenshots, written by hand. `tools/fdroid.py` makes its `changelogs/<versionCode>.txt` from
`CHANGELOG.md`: one per ABI for the last three releases, each under F-Droid's 500-byte limit.
`tools/changelog.py --release` and `tools/check.sh changed` write them. A release checks they match.

F-Droid's policy forbids downloading executable code without the user's consent, so the `fdroid` build
type sets the `store_build` resource (`src/fdroid/res`), and plugin updates wait for the user there
(docs/developers/plugins.md).

The desktop and terminal clients find a store install on their own (`nori_host::store_build`: `FLATPAK_ID`
set, or the binary under `/nix/store`). There they check for no updates of their own, and plugin updates
wait for the user too.

## The perf build

The perf build is a release build with a recorder in it. It measures what the app costs on a real phone
in real use, with no computer attached. It installs beside the normal app as "nori dev"
(`dev.nori.music.perf`), with its own sign-in, settings and downloads. Gradle signs it with the debug key.

```sh
./gradlew :app:assemblePerf -PrustTargets=arm64-v8a    # for a phone
./gradlew :app:assemblePerf -PrustTargets=x86_64       # for an x86_64 emulator
adb install -r android/app/build/outputs/apk/perf/app-perf.apk
```

The recorder starts with the app, and its page is **Settings › Performance**. [Performance](perf.md)
explains how to read its figures and run a fair battery test. Keep debug APKs out of performance
comparisons.

## Build the desktop app

```sh
cargo run --release -p nori-desktop
```

This covers Windows, macOS and Linux. On Linux, install the packages in [Prerequisites](#prerequisites)
first.

To use the nori extension in Raycast on macOS, quit any other copy of nori using the same
profile and run the desktop app with the optional bridge.

```sh
tools/with-resource.py build cargo build -j4 -p nori-desktop --features raycast
target/debug/nori-desktop
```

Open your music profile and enable **Remote control and jams**. In Raycast, run **Search Music**
and search for a song from your library. The extension uses the desktop session. Other programs
running as your user can also control that session through `~/.nori-raycast/active`. Turn off
**Remote control and jams** or quit nori to disconnect them.

For layout and styling edits, build a live preview and run it with a separate data folder.

```sh
SLINT_LIVE_PREVIEW=1 tools/with-resource.py build cargo build -j4 -p nori-desktop \
  --features slint/live-preview --config profile.dev.package.i-slint-compiler.opt-level=2
target/debug/nori-desktop --data build/desktop-preview
```

Save `crates/desktop-ui/ui/app.slint` and the open windows reload. The compiler runs inside the
preview, so optimizing it speeds up each edit. Rebuild for Rust edits or changes to the properties
and callbacks Rust uses. Check the result in the regular build before submitting a UI change.

Every app with a disk keeps the core's log in `logs/nori.log` under its data folder (Android's under
its own files), with local timestamps. It rotates at 1 MB into `nori.log.1`, so it never takes more
than 2 MB. Android's problem report attaches only its newest 32 KB (`alog_journal`). Beside it, the
desktop and terminal apps write `logs/nori-crash.log`: predefined events, Rust panic locations and
stack addresses, and UTC timestamps, which their crash reports quote. Its previous file is
`nori-crash.log.1`. Run the terminal app with `--debug` to save its more detailed messages too, in
`nori.log` at the top of its data folder.

A crash does not stop the desktop or terminal app for good. On Windows and Linux, and for the
terminal everywhere, the app runs under a watcher, a second process of the same binary, which starts
it again after a crash; the terminal's watcher first puts the terminal's settings back. On macOS the
desktop app starts itself again in its own process, from the crash's signal (`execve`), so Launch
Services keeps handing it its events. Three crashes within two minutes end the watch. Set
`NORI_WATCHED=0` to run an app unwatched; a `test-control` build always is. A panic in a window event,
in a handler the system calls (media keys) or a command the GPU refuses is logged, and the app goes on.
Steps that can take the process down mark the data folder's `recovery` file while they run
(`nori_model::recovery`): opening the saved queue (on Android too), the system's media controls and
their cover, drawing on a GPU with wgpu and with OpenGL (until the first frame), a moving cover's
decoder. The run after a crash inside one skips it: the saved queue once (it is set aside), the others
once and, after a second crash in the same version, until the version changes. wgpu draws on the
lowest-power GPU, then on the other one (a laptop's discrete GPU). Past both, Windows draws with
OpenGL, then on the CPU (WARP), and macOS on the first GPU again, as it has nothing else; Linux without
OpenGL on a GPU draws with Mesa's software OpenGL. A GPU wgpu loses (a driver reset, the GPU removed)
ends the app as a crash in its step, since nothing drawn on it shows again.

The run started again after a crash offers its report: the note's Report, the terminal's `B`. It opens
a new issue from the repository's bug report form in the browser, filled in by
`nori_core::report::crash_issue_link`: the version, the platform, what the profile plays from
(`Core::source_report`, read when the report opens, once the server has answered) and the crashed
run's lines in the crash journal, its last panic or fault first (`alog::last_run_crash`). Android offers
it for the process before when Android's exit reasons (API 30+) say it crashed, crashed natively or
stopped answering, with the trace its uncaught-exception handler kept; each crash once
(`crash_first_offer`). The web offers it when a worker crashed and another took over, with the panic
the worker posted before its module aborted. The iPod offers none: iOS 12 tells an app nothing of how
its last run ended.

For Windows crash reports, see
[Troubleshooting](https://norifm.com/docs/reference/troubleshooting/#the-desktop-app-crashes-on-windows).

## Build the terminal app

```sh
cargo run --release -p nori-cli
```

On a machine without a desktop, build it with `--no-default-features`. That leaves out the
`sign-in-window` feature, so signing in to a provider takes pasted cookies.

The terminal app keeps its data in `nori-terminal`, beside the desktop app's `nori`: under
`$XDG_DATA_HOME` if it is set, on Windows too; else `~/.local/share`, or `%LOCALAPPDATA%` on Windows.
`--data DIR` names another folder, `--script` runs included. One app runs on a folder at a time. Up to
1.3.0 the terminal used `nori` too; it now starts in its own folder, empty.

## Build the web client

The web client is `crates/web` (nori-web, built for `wasm32-unknown-unknown` with wasm-bindgen) and
`web/` (Svelte 5, TypeScript and Vite). Built natively, nori-web is an empty library, so workspace tests
and clippy skip it.

### Install the web tools

`nix develop` has them all. Otherwise:

- The target: `rustup target add wasm32-unknown-unknown`.
- wasm-bindgen-cli at the version in `Cargo.lock`: `cargo install wasm-bindgen-cli --version 0.2.130`.
- `wasm-opt` (from binaryen) and `brotli`.
- Node 20 or newer with npm.
- A clang that targets wasm32, for SQLite's C code, with `llvm-ar` beside it. `tools/wasm-clang.sh` takes
  the first it finds: Homebrew LLVM's (`brew install llvm`), the newest Android NDK's in the SDK that
  Gradle uses (`ANDROID_HOME`, `ANDROID_SDK_ROOT`, `sdk.dir` in `local.properties`, else
  `~/Library/Android/sdk` or `~/Android/Sdk`), then the `clang` on the PATH. Apple's own clang has no
  wasm32 backend. To use another clang, set `CC_wasm32_unknown_unknown` and `AR_wasm32_unknown_unknown`.

### Build and serve it

```sh
web/build.sh                       # everything into web/dist, then a size table
web/build.sh --shell               # only the Svelte shell, over the wasm modules already built
web/build.sh --check               # the same compilation and type checks as CI
tools/dev-server.sh                # the local Navidrome, admin/admin
python3 web/serve.py               # http://localhost:8080, with /rest/ passed to localhost:4533
```

If `web/build.sh` says "no clang with a wasm32 target", install Homebrew LLVM or the Android NDK, or set
`CC_wasm32_unknown_unknown`.

Use `--check` when editing the Rust modules. It skips release link-time optimization, runs
`wasm-opt` at `-O0` and leaves the files uncompressed. For a Svelte edit, `--shell` reuses
the modules already in `web/dist/pkg`. All builds regenerate the Svelte components for type
checking, keep TypeScript's cache in `web/.svelte-check` and reuse matching font subsets.

Run `web/build.sh` without flags to measure download sizes. It starts with the largest module
so the optimizer and compressors can run while Cargo builds the others. A local rebuild
reuses an optimized module when the input, output, optimizer and flags match the last build.
CI and `--check` always run the optimizer. Both full and shell builds keep a Brotli or gzip
file only if it decodes to the current bytes.

`web/serve.py` is for development only. It also takes `--port`, `--server URL` (the Subsonic server for
`/rest/`), `--log`, and `--kbps N` and `--files-kbps N` to slow the API or the client's own files.

`web/build.sh` builds three wasm modules. `core.wasm` holds sign-in and the library. `player.wasm` holds
the session and the engine, decoding with WebCodecs. `player-codecs.wasm` is the same with Vorbis, ALAC
and Opus decoded in Rust, for browsers without them. The page loads a player module at the first Play.

The glyphs are nori's Iconoir set, in the sprite in `web/index.html`. After you use a new glyph in
`web/src`, run `python3 tools/glyphs.py <iconoir>/icons` again.

To check that the web crate compiles, without a full build:

```sh
tools/check.sh web                 # CI's wasm clippy of both modules
cargo check --target wasm32-unknown-unknown -p nori-web                        # the player module
cargo check --target wasm32-unknown-unknown -p nori-web --no-default-features  # the core module
```

### Deploy it

`web/dist` is static. Serve it over HTTPS or on localhost. A page served over HTTPS cannot contact a
server over plain HTTP. For a server on another origin, allow CORS preflights from the web app.

Serve `.wasm` as `application/wasm` and use the `.br` and `.gz` copies that the build writes beside
each file. In nginx, enable `gzip_static on;` and, with the Brotli module, `brotli_static on;`.
Without compression, a first load costs about three times the bytes.

A service worker keeps the shell and modules of one build. A new build takes over at the next load,
which reloads the page once.

### Web image

`.github/workflows/web.yml` publishes `ghcr.io/norifm/nori-web` for `linux/amd64` and `linux/arm64`
with the tags `latest` and the commit SHA. To copy only the static files into another image, build
`web/Dockerfile` with `--target files`.

The default image runs Caddy as a non-root user on port `8080` (`PORT`). It serves the compressed
files and answers health checks at `/healthz`. See [Web app](https://norifm.com/docs/clients/web/)
for Docker and Compose examples.

At startup, `web/docker/entrypoint.sh` reads the environment and configures Caddy to serve
`/nori-config.json`. The client reads the JSON in `web/src/state/hostConfig.svelte.ts`. Static hosts
can omit it.

- `NORI_NAVIDROME_URL=http://navidrome:4533` forwards `/rest/*` and `/nori/*` from Caddy to Navidrome.
  For playlist covers it also forwards `/auth/login` and `/api/playlist/*/image`.
- `NORI_NAVIDROME_PROXY_ALL=true` requires `NORI_NAVIDROME_URL`. It also forwards `/app`, `/app/*`,
  `/auth/*`, `/api/*`, `/share/*` and `/ping`. It redirects `/navi` to `/app/` and enables the Navidrome
  button. Neither mode forwards `/metrics`.
- `NORI_SERVER_URL=https://music.example.com` tells the browser which Subsonic server to contact
  directly. It takes precedence over the proxy for sign-in.

Use an HTTP or HTTPS origin without a path for each URL. Without `NORI_SERVER_URL`, the client checks
`/rest/ping?f=json` on its own origin. A JSON response with a `subsonic-response` key selects that
origin, even if the request lacks credentials. If neither source supplies an address, the form asks for one.

### Web setup on the first visit

`web/src/ui/App.svelte` resumes the active profile first. The following options apply only when the
browser has no saved profiles. Signing out keeps the profiles.

1. `NORI_SETTINGS` sets initial values before sign-in. Use comma-separated pairs such as
   `autoMix=DJ,theme=DARK,season=FOLLOW,autoFill=SONGS`. Users can change them later in **Settings**.
2. `NORI_DANGEROUS_AUTO_LOGIN=true` tries automatic sign-in. Success skips the welcome and setup
   questions. A failed attempt opens the sign-in form.
3. For manual sign-in, `NORI_SKIP_WELCOME=true` selects **OpenSubsonic** and opens its form.
   Users still supply their own credentials.
4. After the first profile connects, `NORI_SKIP_SETUP=true` skips all questions and keeps any presets.
   Other settings keep their defaults.

Without `NORI_SKIP_SETUP`, `setup_unset` in `crates/settings/src/setup.rs` skips each question whose
setting names all appear in `NORI_SETTINGS`. **Between songs** uses `autoMix`, **Online extras** uses
`lyricsOnline` and `similarListenBrainz`, and **Make it yours** uses `theme` and `season`.

The entrypoint rejects malformed lists. The browser logs a warning if the core rejects a name or
value. A rejected value can still hide a question because the filter checks names alone.

### Automatic sign-in

Anyone who can reach `/nori-config.json` can read `NORI_DANGEROUS_USER` and `NORI_DANGEROUS_PASSWORD`
when automatic sign-in is on. Caddy sends `Cache-Control: no-store`. Restrict access to a private
network, a VPN or an authenticating proxy.

The container requires both credentials and at least one server URL. `NORI_DANGEROUS_SERVER_URL`
overrides the address for automatic sign-in only. Otherwise the client uses `NORI_SERVER_URL` or
detects the server that `NORI_NAVIDROME_URL` proxies on the page's origin.

## Build the iPod app

`tools/ipod.sh build` builds the iPod app in Docker, the only thing the machine needs. With an iPod on
USB, `tools/ipod.sh` also installs and runs it. [iPod internals](ipod-internals.md) covers the setup.

## Check the crates without `std`

nori-player, nori-model and nori-remote also build with their `std` feature off, for firmware on a
microcontroller. nori-sink-protocol has no `std` feature at all. This check needs the nightly toolchain
with the `riscv32imafc-unknown-none-elf` target:

```sh
cargo +nightly check -p nori-player -p nori-model -p nori-remote -p nori-sink-protocol --no-default-features --target riscv32imafc-unknown-none-elf
```

Without `std`, each crate keeps only part of itself:

| Crate | What builds without `std` |
| --- | --- |
| nori-player | The sound chain's DSP and the records that set it, with float math from libm |
| nori-model | The library records and their JSON |
| nori-remote | The frames (`wire`), what a device admits (`device`) and the LAN's proof |
| nori-sink-protocol | All of it |

## Share the machine with other worktrees

Heavy commands go through one machine-wide queue, so worktrees and agents take turns:

| Command | Runs |
| --- | --- |
| `tools/check.sh changed` | Tests and Clippy for the crates that changed and their dependents |
| `tools/check.sh rust --workspace` | `cargo nextest run` with four test threads |
| `tools/check.sh rust -p <crate>` | The same, for one crate |
| `tools/check.sh rust-doc --workspace` | The doctests, which nextest skips |
| `tools/check.sh web` | CI's wasm clippy of both web modules |
| `tools/check.sh ipod` | Clippy of nori-ios alone, without the desktop parts |
| `tools/check.sh android [GRADLE OPTIONS]` | `./gradlew :app:assembleDebug` |
| `tools/check.sh bazel <command> [...]` | A Bazel command |
| `python3 tools/with-resource.py build <command>` | Any other command |

`tools/check.sh web` and `tools/check.sh ipod` catch what a workspace build misses. Natively, nori-web is
empty, and a workspace build turns on the desktop parts of nori-host that the iPod app leaves out.

### Worktrees and disk space

Each worktree has its own `target/` and Gradle `build/`, so builds in two worktrees neither overwrite
each other's binaries nor wait on one Cargo lock.

The worktrees share these caches:

- sccache keeps compiled libraries, including incremental builds of workspace crates, up to 30 GB
  (`SCCACHE_CACHE_SIZE` in `.cargo/config.toml`). Queued builds register worktree roots with sccache
  0.20.1 or later so the same crate can reuse cached output across worktrees. For a direct Cargo
  command in a fresh worktree, run `python3 tools/sccache_roots.py` first. Code that reads its
  manifest directory at compile time keeps a separate cache entry for each worktree.
- Gradle's build cache (`~/.gradle/caches`) keeps the native library, the bindings and the Kotlin
  classes. A changed `Cargo.toml` or `Cargo.lock` misses it.
- Bazel's disk cache is `~/.cache/nori/bazel`.

`tools/check.sh changed` keeps passing test results in `build/changed-tests.json` in each worktree.
See [Testing](testing.md#which-tests-to-run) to rerun tests on the same inputs.

After a queued build, the wrapper prunes incremental sessions unless `CARGO_INCREMENTAL=0`. It
removes superseded sessions, drops entries over 14 days old, and evicts the oldest entries above 8 GiB. Busy
profiles wait for a later cleanup. Removing the worktree removes its incremental data with it.
The generated Slint UI keeps about 3 GB of incremental data per profile, so a one-line `.slint` edit
rebuilds the debug desktop app in about 35 seconds.

`cargo clean` or `cargo sweep --time 14` (from `cargo install cargo-sweep`) frees more space.

To time a development command on macOS, run it through `tools/measure-dev.py`. It writes the wall time
and the CPU and memory of the command, the compiler, the JVM and the emulator to
`build/development-timings/<name>/`:

```sh
python3 tools/measure-dev.py --name rust-edit tools/check.sh android
```

## Native builds with Bazel (optional)

Bazel is an optional backend for cached native builds and tests across worktrees. Cargo manifests and
`Cargo.lock` stay the source of truth. APKs, the iPod app, release packages, doctests and device checks
keep their own tools.

```sh
python3 tools/rust.py test --workspace
python3 tools/rust.py test -p nori-player -- pipeline     # arguments after -- go to the test binaries
python3 tools/rust.py build -p nori-desktop
python3 tools/rust.py run -p nori-cli
```

`tools/rust.py` writes the BUILD files from the Cargo metadata, then runs Bazel through the shared queue.
After you change a manifest, regenerate and check them. Never edit the generated BUILD files.

```sh
python3 tools/bazel/generate.py
python3 tools/bazel/generate.py --check
tools/check.sh bazel test //crates/...
```

- Tests build with the workspace's default and development features. `-p` narrows the targets, not the
  features. Other feature selections and cross-compiling do not work.
- Bazel builds are optimized and are for development. Releases use Cargo.
- Bazel caches a passing test and does not run it again. To run it anyway, add `--nocache_test_results`.

## Make a release

Run `tools/release.sh` with GitHub CLI signed in. Choose a stable version or beta, review the
notes, then choose draft, live or stop. The preview runs in a temporary worktree at
`origin/master`. Local edits and unpublished commits stay out of the release.

You can also run **Actions → Prepare release** on `master`. Enter a version such as `1.4.0`
or `1.4.0-beta.1` and leave **Draft** checked to review the release before publication.
The release app records the version files in one commit on `master`. No release PR is needed.
If `master` moves before the commit, start again to review the new changes.

**Full release** builds and tags that exact commit. If the build fails after the version commit,
rerun Full release with the commit SHA shown in the Prepare release summary and **Publish**
enabled. Reuse the same version. A default draft still creates a Git tag and a public version
commit. Only the release page and attached downloads stay in draft.

### Set up the release app once

1. [Register a private GitHub App](https://docs.github.com/en/apps/creating-github-apps/registering-a-github-app/registering-a-github-app)
   for the repository owner. Use the repository URL as its homepage, disable webhooks and grant
   **Contents → Read and write**. Install it only on this repository.
2. In **Settings → Environments**, create `release-bot`. Restrict deployments to the branch
   `master`. Add the app’s **Client ID** as the environment variable `RELEASE_APP_CLIENT_ID`.
   Generate a private key in the app settings. Store the complete PEM file contents as the
   environment secret `RELEASE_APP_PRIVATE_KEY`.
3. In the ruleset requiring PRs and CI on `master`, add the installed app under **Bypass list**
   with **Always allow**. Keep force-push and deletion blocks in a separate active ruleset with
   no bypass so they apply to the app too.

Only the job that records the version uses the app token. It receives generated files without
checking out or running the project. The build jobs use the existing signing setup. GitHub Actions
publishes the tag and assets with its own token.

### Build or publish locally

A local build produces signed APKs, the iPod app and the macOS and Linux desktop and terminal packages.
Use Full release for Windows. To publish locally, check out the release app’s commit with a clean tree
and the release signing key.

```sh
tools/with-resource.py build tools/release.sh --build    # build and check without publishing
tools/with-resource.py build tools/release.sh --publish  # publish a draft from this revision
```

| Option | Effect |
| --- | --- |
| `--build` | Builds into `build/release-<version>/`, and publishes nothing |
| `--publish` | Builds and publishes without questions, as a draft unless `--live` |
| `--live` | With `--publish`, publishes the release instead of a draft |
| `--beta` | Selects a beta in the guided release. A beta version publishes as a prerelease |
| `--from DIR` | Verifies and publishes artifacts that release workers built |
| `--abi arm64-v8a` | Builds the APK for one ABI only |
| `--jni-libs DIR` | Builds the APK around a core already built, in `DIR/<abi>/` |
| `--no-test` | Skips the tests |
| `--no-hosts` | Skips the desktop and terminal packages |
| `--no-ipod` | Skips the iPod app |
| `--check-notes` | Only checks that `CHANGELOG.md` has this version's section |
| `--docker-macos` | Builds the Mac packages in Docker, even on a Mac |
| `--allow-untested-macos` | On Linux, accepts that the Mac packages cannot run there |

- By default it makes one APK per ABI: `arm64-v8a`, `armeabi-v7a` and `x86_64`.
- A second run for the same commit keeps what it built and tested, and does only the rest. A desktop
  platform that failed is added then.
- Each step logs to `build/release-<version>/logs/<step>.log`.
- A beta's notes list the changes since the previous beta (`tools/changelog.py`). `CHANGELOG.md` stays
  unchanged.

### Keep the signing key

Gradle signs the APK with `nori-release.jks` through `keystore.properties`. Git ignores both files. If
you lose the key, every user must remove the app before the next release installs.

### What each platform gets

- macOS: ad-hoc signed packages, not notarized. The desktop app is a DMG and the terminal app an archive.
- Linux: Debian packages, AppImages and a Flatpak, built in Ubuntu 22.04 Docker images. The other
  architecture is cross-compiled and checked under emulation.
- Windows (x86-64): a zip per client. Only CI's release and nightly runs build it. A published release's
  executables are signed through SignPath once it is set up (below); nightlies stay unsigned. Each zip
  carries the Visual C++ runtime DLLs its executable imports, from the worker's Visual Studio: a fresh
  Windows has none, and the check fails a zip without them (`tools/host-release/pe.py`).

On Linux, install Docker's binfmt handlers once:
`docker run --privileged --rm tonistiigi/binfmt --install arm64,amd64`. A Linux host builds the Mac
packages in Docker but cannot run them, so it checks only their signatures and the DMG's contents.

### Sign the Windows executables

Windows scans an unsigned download it has not seen before in full before Explorer shows its icon, and
SmartScreen warns of an unknown publisher. A published release's `nori-desktop.exe` and `nori-cli.exe`
are signed by SignPath Foundation's free certificate for open-source projects:

1. `release.yml` asks `host-release.yml` to sign (`sign`). The Windows worker compiles with
   `--compile-into build/unsigned` and uploads both executables as the `unsigned-windows-x86_64`
   artifact.
2. `signpath/github-action-submit-signing-request` sends it to SignPath. An approver approves the signing
   request on signpath.io while the job waits, for up to 40 minutes.
3. The signed executables come back to `build/signed`, and `--package-only --binaries build/signed`
   zips and checks them.

Signing runs only while the repository has the `SIGNPATH_ORGANIZATION_ID` variable and the
`SIGNPATH_API_TOKEN` secret; without them the release ships unsigned, as before. The SignPath project
is `nori`, its signing policy `release-signing`, and its default artifact configuration:

```xml
<artifact-configuration xmlns="http://signpath.io/artifact-configuration/v1">
  <zip-file>
    <pe-file path="nori-desktop.exe" product-name="nori">
      <authenticode-sign />
    </pe-file>
    <pe-file path="nori-cli.exe" product-name="nori">
      <authenticode-sign />
    </pe-file>
  </zip-file>
</artifact-configuration>
```

`crates/windows-res` gives both executables the version record this checks (product name `nori`, the
release's version) and the icon. SignPath Foundation's terms ask for two-factor sign-in on GitHub and
SignPath for everyone on the team, and a "Code signing policy" page on the website that names who
approves.

### Build only the desktop and terminal packages

```sh
tools/with-resource.py build tools/host-release.sh                                   # all platforms but Windows
tools/with-resource.py build tools/host-release.sh --source v0.7.0                   # a committed revision
tools/with-resource.py build tools/host-release.sh --platform linux-x86_64           # one platform, in Docker
tools/with-resource.py build tools/host-release.sh --native --platform linux-x86_64  # on this machine, no Docker
```

The platforms are `macos-aarch64`, `macos-x86_64`, `linux-aarch64`, `linux-x86_64` and
`windows-x86_64`. The output goes to `build/host-release`, and `--help` lists the other options. The
script needs `uv` or `python3` 3.10 or newer. A `--native` Linux build needs appimagetool first:
`sudo tools/host-release/appimagetool.sh`.

### Publish what release workers built

Put the APKs, the IPA and every desktop package with its checksum manifest in one folder, and keep the
host subfolders. Then, from the matching source checkout, run:

```sh
tools/release.sh --build --from build/workflow-release           # verify; no compiler or signing key needed
tools/release.sh --publish --from build/workflow-release --live  # publish without rebuilding
```

The publisher checks every checksum, and requires every selected platform before it tags.

### Flathub Flatpak

Linux desktop metadata lives in `packaging/linux/` (`com.norifm.nori.desktop`, `com.norifm.nori.metainfo.xml`,
and `com.norifm.nori.png`) and is shared by the `.deb`, AppImage, and Flatpak packages. The Flathub
offline source-build manifest lives in `packaging/flatpak/`:

- `packaging/flatpak/com.norifm.nori.yml`: builds `nori-desktop` and `nori-cli` offline against
  `org.gnome.Platform//51` (`org.gnome.Sdk//51` + `org.freedesktop.Sdk.Extension.rust-stable`) with
  `skia-binaries` tarballs for `x86_64` and `aarch64` supplied through `SKIA_BINARIES_URL`, the public
  `NORI_SUPPORT_URL` and `NORI_STRIPE_KEY` variables for the Support page, and `--system-talk-name=org.bluez`
  for Bluetooth headphone plugins.
- `packaging/flatpak/cargo-sources.json`: generated from `Cargo.lock` for offline Cargo builds.
- `packaging/flatpak/flathub.json`: restricts Flathub builds to `x86_64` and `aarch64`.

```sh
python3 tools/flatpak.py --sync-metainfo                  # update metainfo <releases> from CHANGELOG.md
python3 tools/flatpak.py --generate-sources               # regenerate cargo-sources.json from Cargo.lock
python3 tools/flatpak.py --stamp v1.2.2 <40-char-commit>  # pin a release tag in the manifest and metainfo
python3 tools/flatpak.py --lint                           # run desktop-file-validate and flatpak-builder-lint
python3 tools/flatpak.py --lint --offline                 # same, without fetching unreleased screenshot URLs
```

Nothing needs running by hand: `tools/changelog.py --release` and `--retitle` sync the metainfo, and
`tools/check.sh changed` regenerates both files when a change touches `CHANGELOG.md` or `Cargo.lock`
(commit what it names). The release workflow builds the commit it is given and can't change it, so its first job
(`tools/release.sh --check-notes`) stops a stable release whose Flatpak files don't match
`CHANGELOG.md` and `Cargo.lock`. The release app sets the source tag and screenshot URLs. The release commit
cannot contain its own hash, so the publisher adds the exact commit to a copy of the manifest
in `nori-flatpak-source-<version>.zip`. The archive includes `cargo-sources.json` and `flathub.json`
from that same revision. Verify it against `SHA256SUMS` and extract it for a pinned source build.
To install the application directly, use the `.flatpak` file for your architecture.

To build and verify locally with `flatpak-builder`:

```sh
flatpak-builder --force-clean --user --install-deps-from=flathub --repo=build/flatpak-repo build/flatpak-dir packaging/flatpak/com.norifm.nori.yml
flatpak run --command=flatpak-builder-lint org.flatpak.Builder repo build/flatpak-repo
```

For Flathub domain verification of `com.norifm.nori`, publish the Flathub verification token on
`norifm.com` via DNS TXT (`_flathub.norifm.com`) or `https://norifm.com/.well-known/org.flathub.VerifiedApps.txt`.

### Nix flake

The repository exposes a Nix flake at `flake.nix` backed by derivations in `packaging/nix/`:

- `packages.<system>.nori-desktop` (also `nori` and `default`): builds `nori-desktop` from source, installs the
  shared Linux desktop metadata from `packaging/linux/`, and wraps it with `wrapGAppsHook3` (WebKitGTK TLS via
  `glib-networking`), GPU/windowing libraries, `libpulseaudio`, and `xdg-utils`.
- `packages.<system>.nori-cli`: builds `nori-cli` from source; supports `.override { withSignInWindow = false; }`
  for headless installs without WebKitGTK/GTK, and `.override { withNeuralBeats = true; }` for the beat model.
- `overlays.default`: adds `nori-desktop`, `nori-cli`, and `nori` to `pkgs`.
- `devShells.<system>.default`: provides the Rust toolchain and Linux desktop libraries for local builds. Its
  sccache is 0.21, since nixpkgs' 0.19 can't cache the workspace crates, and on Linux it links with lld, as
  rustup's Rust does, instead of nixpkgs' GNU ld.

```sh
nix run github:norifm/nori                       # run the desktop app
nix run github:norifm/nori#nori-cli              # run the terminal app
nix build .#nori-desktop .#nori-cli              # build both packages locally
nix develop                                      # enter the development shell
nix flake check                                  # build and run install checks
```

Both packages read the workspace version directly from `Cargo.toml` and crates.io dependencies from `Cargo.lock`.
Each includes the workspace crates its client can use, including optional dependencies. Cargo also
needs the manifests and crate roots of the other members to resolve the workspace.

`packaging/nix/sources.json` pins the two inputs Nix cannot infer from `Cargo.lock` alone: the NAR hash of git
dependencies in `Cargo.lock` (`uniffi-rs`) and the prebuilt `rust-skia/skia-binaries` tarballs supplied through
`SKIA_BINARIES_URL`.

```sh
python3 tools/nix.py --check                     # verify sources.json matches Cargo.lock and Flatpak pins
python3 tools/nix.py --update                    # refresh hashes after bumping uniffi-rs or skia-safe
```

## CI workflows

The workflows are in `.github/workflows/`:

| Workflow | When it runs | What it does |
| --- | --- | --- |
| Checks (`checks.yml`) | PRs into `master`, pushes to `master` and `candidate/*`, or by hand | [Checks for the affected clients](testing.md#what-ci-runs) |
| Prepare release (`prepare-release.yml`) | By hand or from `tools/release.sh` | Records the version and starts Full release |
| Full release (`release.yml`) | By hand or from Prepare release | Every platform from a chosen revision, published or as an artifact |
| Nightly (`nightly.yml`) | 02:00 UTC, when master moved | Replaces the `nightly` prerelease with new builds |
| Desktop and CLI release (`host-release.yml`) | By hand, or from another workflow | The desktop and terminal packages |
| macOS rendering checks (`macos-render.yml`) | By hand | The desktop's Metal pixel tests, on a Mac runner |
| Web image (`web.yml`) | Changes to web build inputs on master, or a manual run | The [web image](#web-image) |
| Nix (`nix.yml`) | From Checks for flake or Nix packaging changes, or by hand | Evaluates the flake and builds the desktop and CLI packages in parallel |
| Caches (`caches.yml`) | After builds, when a PR closes, and daily | Removes superseded and unused caches |
| Backfill Linux bundles, Backfill macOS disk images | By hand | Adds bundles or DMGs to an older release |

Full release can build any `source` revision for testing. With `publish` on, the source must
already be on `master`. Turn off `draft` to make the release public. Signing needs the secrets `NORI_RELEASE_KEYSTORE_BASE64` and
`NORI_KEYSTORE_PROPERTIES`.

The nightly's version is `<x.y.z>-nightly.<commit time>`, and nori nightly's updater reads it from the
release title. Stable and beta builds never see it. When a release is published after it, the workflow
makes the nightly again so it stays first in the list.

### Mac builds

The Mac builds run on Apple Silicon, on the `macos-26` runner, and CI checks the Intel package under
Rosetta. Only an app linked against the macOS 26 SDK or newer gets the Liquid Glass window chrome. So a release
never builds on an older runner. The `macos_on_linux` input builds them on Linux instead, with an
older SDK and look.

### Caches

The Checks jobs use `.github/actions/cargo-cache` to restore `target/` and Cargo's downloads. Each
job takes the latest available cache for its platform and Rust version. When the job compiles anything,
`cargo-cache-save` saves the result under the commit SHA. The release test job reads the same cache.

`tools/ci-mtime.py` records Git blob and tree IDs alongside the cache. It restores timestamps for
unchanged files and directories so Cargo can reuse build scripts that watch a whole directory.
Linux and Windows jobs pack the target directory with a 2 GiB zstd window, so copies of Rust metadata and
code shared by test executables compress together.

The Cargo and FFmpeg caches are written on master and `candidate/*`. Other branches can read
the caches from master. The iPod job keys its cache on the build image inputs and `Cargo.lock`.
`caches.yml` keeps the newest cache for each job or package separately on master, candidate
branches and each open PR. Caches expire after a week of inactivity on master and a day
elsewhere. Gradle and npm manage their own caches. When a PR closes, cleanup verifies it
is still closed and removes all caches under its merge ref, including Gradle and npm.

The `desktop` job covers `nori-desktop` and `nori-desktop-ui`. The `rust` job tests affected crates
in the rest of the workspace. Its runners split [test targets](testing.md#what-ci-runs) within
that workspace so Cargo resolves dependencies with the same features. The runner that publishes
the cache builds every test binary.

The integration test runners share one cache of FFmpeg samples. The library runner skips FFmpeg
and reuses Clippy's system packages. Only a full run can populate the fixture caches.
Each runner can save its small plugin archive on a PR. If the workspace lockfile changes,
the same runner can reuse the archive when the Rust version, plugin inputs and plugin
lockfile still match. The test host checks Wasmtime compatibility for each compiled copy.

The Rust, desktop and Windows jobs select tests by workspace package, binary and test name.
`cargo metadata --no-deps` lists those targets for nextest without unpacking other clients'
dependencies. Cargo still resolves and builds the dependencies of the selected crates.

Android and web share the Navidrome library generated by `tools/dev-server.sh`. A change to
that script invalidates the library. Only a cache miss requires FFmpeg to generate the songs.

The Android job installs Rust targets alongside the SDK and Gradle. It starts the emulator while
restoring caches, building the debug APK and running unit tests. Use a perf or release build for
playback measurements.

After boot, CI installs the APK. The search check keeps one accessibility connection
open and clears the node cache before each action or screen read.
