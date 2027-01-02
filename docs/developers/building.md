# Building

Install the [prerequisites](#prerequisites) for your platform. Run the commands from the
repository root.

- Build a client for [Android](#build-the-android-app), [iPhone](#build-the-iphone-app), [desktop](#build-the-desktop-app),
  [terminal](#build-the-terminal-app) or [web](#build-the-web-client).
- [Build the Rust workspace](#build-and-test-the-rust-workspace) or [choose a test](testing.md).
  If you have other builds running, [queue the work](#share-the-machine-with-other-worktrees).
- [Make a release](#make-a-release) or [check what CI builds](#ci-workflows).

## Prerequisites

Every build needs these tools:

- Rust stable, installed with rustup.
- sccache: `cargo install --locked sccache`. `.cargo/config.toml` sends every compile through it where it is
  installed (`tools/sccache.sh`). Windows can't run that script: set `RUSTC_WRAPPER=sccache` there, or leave
  it empty to build without.
- FFmpeg 8 or newer on the `PATH`, for the Rust tests and the local server.

Each client needs more. Install only what you build:

| Client | You also need |
| --- | --- |
| Android | Android SDK Platform 37.2, the NDK, a JDK 17 or newer, `cargo-ndk`, the Rust Android targets |
| Desktop and terminal, macOS | Xcode's command line tools |
| Desktop and terminal, Windows | The MSVC build tools (Visual Studio's C++ workload) |
| Desktop and terminal, Linux | The packages below |
| Web client | The tools in [Build the web client](#build-the-web-client) |
| iPhone app | macOS, Xcode and XcodeGen (`brew install xcodegen`), or Docker on Linux |
| Linux release packages | Docker |

For Android, add the targets and `cargo-ndk`:

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
cargo install cargo-ndk
```

On Ubuntu or Debian, install the desktop and terminal dependencies from
[the release Dockerfile](../../tools/host-release/Dockerfile).

```sh
sudo apt install build-essential pkg-config clang libasound2-dev libfontconfig1-dev libfreetype6-dev \
  libegl1-mesa-dev libgl1-mesa-dev libwayland-dev libxkbcommon-dev libx11-dev \
  libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev
```

Optional tools: `cargo-nextest` for `tools/check.sh rust`, and `bazelisk` for the Bazel backend. On a
Mac, `brew install cargo-nextest bazelisk` installs both.

### Parallel jobs

Cargo and Bazel use every core of a developer's machine. A build that goes through
[the queue](#share-the-machine-with-other-worktrees) shares them with other worktrees and ignores `-j`. To cap a
machine of your own, set `CARGO_BUILD_JOBS` in your environment. `gradle.properties` keeps four Gradle
workers everywhere.

## Build and test the Rust workspace

To test a change in one crate, run `tools/check.sh rust -p nori-player` with that crate's name. Plain `cargo test -p`
[compiles the dependencies a second time](#share-the-machine-with-other-worktrees).
For the full suite, install the WebAssembly target first. The plugin host tests compile a
test plugin and fail at “the fixture builds” if the target is missing.

```sh
rustup target add wasm32-wasip2
cargo build --workspace
cargo test --workspace            # includes doctests
```

### Cargo profiles

The workspace defines these profiles in `Cargo.toml`:

| Profile | Used by | What it is |
| --- | --- | --- |
| `dev` | `cargo build`, `cargo test`, `cargo clippy` | Incremental builds for frequently edited crates, debug info off, and targeted `-O2`/`-O3` |
| `android-dev` | Debug APKs | Inherits `dev` with `nori-android` at `-O0` so debug APKs compile and link quickly while audio and codecs stay optimized |
| `release` | `cargo run --release` | Optimized and incremental, so an edit rebuilds in seconds |
| `profiling` | `tools/flame.py` | `release` with line tables, so stacks have names |
| `dist` | Release, perf and nightly APKs, desktop packages, the iPhone app | Optimized for size except in the hot crates. Phones use ThinLTO. Desktop packages share compiled dependencies across the two executables. |
| `web` | `web/build.sh` | `dist` with fat LTO, `opt-level = "z"` and `panic = "abort"` |

The development profile turns off link-time optimization. Keep the same profile across
edits to reuse dependencies. To test AutoMix on its own, run `tools/check.sh rust -p nori-mix`.
Use `tools/check.sh rust -p nori-player --test pipeline` for end-to-end playback.

`dist` takes minutes to link. It keeps `panic = "unwind"`, so a panic in the core comes out in Kotlin as
an exception. To get backtrace lines or a debugger's variables, set `CARGO_PROFILE_DEV_DEBUG=line-tables-only`
or `CARGO_PROFILE_DEV_DEBUG=true` for that session.

## Build the Android app

### Build the debug APK and install it on the emulator

Use a test emulator. Run `emulator -list-avds` first. If `nori-test` doesn't exist,
create it with `tools/test-avd.sh nori-test`. The script **replaces an existing AVD
with the same name**. It uses an AOSP image with the volume panel and output picker
needed by the device tests.

```sh
export ANDROID_SERIAL=emulator-5554
tools/emulator.sh nori-test 5554
tools/check.sh android
adb install -r android/app/build/outputs/apk/debug/app-debug.apk
tools/app.sh launch
```

Wait for `emulator-5554 ready` and check that nori opens. To browse a test library,
run `tools/dev-server.sh` and sign in to `http://10.0.2.2:4533` as `admin` with password
`admin`. See [the local server](testing.md#the-local-server) for fixture details.

| Symptom | Next step |
| --- | --- |
| Emulator fails to boot | Check `build/emulators/emulator-5554.log`. |
| SDK location not found | Set `ANDROID_HOME` or `sdk.dir` in `local.properties`. |
| NDK not found | Point `ANDROID_NDK_HOME` at the NDK directory. |
| `INSTALL_FAILED_UPDATE_INCOMPATIBLE` | The installed app uses a different signing key. Use a fresh test AVD or rebuild with the same key. Uninstalling erases the app's local data. |

`tools/check.sh android` queues `./gradlew :app:assembleDebug`. For a Kotlin compile
check only, run `./gradlew :app:compileDebugKotlin -PrustTargets=arm64-v8a`.

### Start several emulators

Give each emulator its own AVD and its own even port. An AVD runs only once at a time, and
`emulator -list-avds` lists them.

```sh
tools/test-avd.sh nori-test-2
tools/emulator.sh nori-test 5554
tools/emulator.sh nori-test-2 5556
```

An emulator that gets no input, opens no screen and runs no device check for two hours is stopped, since each one
holds several gigabytes of memory. Set `NORI_EMULATOR_IDLE_MINUTES` to change that, or to `0` to keep it running,
for example while music plays untouched.

[Testing](testing.md) shows how the device checks share these emulators.

### Gradle properties

These properties change what the Android build makes:

| Property | Default | Effect |
| --- | --- | --- |
| `-PrustTargets=arm64-v8a` | Depends on the build type | The ABIs the Rust core is built for, comma-separated |
| `-PrustProfile=dist` | Depends on the build type | The Cargo profile of the native library |
| `-PrustFeatures=` | `neural-beats` | The core's Cargo features. An empty value keeps the analysis of the sound and omits the [rhythm model](../../crates/beat-model/README.md), the [singer held back in a mix](../../crates/beat-model/README.md#the-singer-told-from-the-band-in-a-mix) and the [words heard for lyrics](../../crates/beat-model/README.md#the-words-of-a-songs-lyrics). |
| `-PrustJniLibs=<dir>` | None | Uses a core already built, one folder per ABI, and skips Cargo |
| `-PpretendVersion=0.3.9` | None | Builds the app as an older version, to test the updater |

Debug builds target the host's emulator ABI (`arm64-v8a` on ARM64, `x86_64` elsewhere)
and use `android-dev`. An empty `BuildConfig.GIT_SHA` keeps Kotlin and Gradle caches
valid across commits. Release, perf and nightly builds use `arm64-v8a`, `dist` and the
current commit SHA by default.

The core, player, engine and host keep incremental state for local edits. For `android-dev`,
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

The nightly APK (`dev.nori.music.nightly`) installs alongside the stable app. It has
separate sign-in credentials, settings and downloads. To build it locally, run the
following Gradle task.

```sh
./gradlew :app:assembleNightly -PrustTargets=arm64-v8a
```

### F-Droid build

F-Droid's app has its own ID, `fm.nori.nori`, on our domain. Its `src/fdroid` sources
replace `src/usb` (plugins' USB devices) and adjust the manifest. Support opens [the website](https://support.nori.fm/) in a browser.
The app omits update checks and the permission to install APKs.

```sh
./gradlew :app:assembleFdroid -PrustTargets=arm64-v8a
```

F-Droid signs each APK with a different key from the GitHub release, so neither could update
the other. With separate IDs they install side by side, each with its own data. For each
single-ABI build, Gradle computes `versionCode` as the release code times ten plus 1 for
`armeabi-v7a`, 2 for `arm64-v8a` or 3 for `x86_64`.

`packaging/fdroid/fm.nori.nori.yml` is a template. After tagging the first stable release with this ID,
run `python3 tools/fdroid.py --recipe v1.4.0` with that tag. Submit the output to
[fdroiddata](https://gitlab.com/fdroid/fdroiddata) as `metadata/fm.nori.nori.yml`. After acceptance,
F-Droid's bot adds new stable releases there. Change the template here first, then send the change
to fdroiddata. Check it with `fdroid lint` and
`fdroid rewritemeta` from fdroidserver in an fdroiddata checkout.

The store listing is `fastlane/metadata/android/en-US/`: the title, both descriptions, the icon and the
screenshots, written by hand. `tools/fdroid.py` makes its `changelogs/<versionCode>.txt` from
`CHANGELOG.md`: one per ABI for the last three releases, each under F-Droid's 500-byte limit.
`tools/changelog.py --release` and `tools/check.sh changed` write them. A release checks they match.

F-Droid requires consent before downloading executable code. The app asks before fetching plugins,
including previews and updates. Restoring plugins from a backup is opt-in. The `store_build` resource
also keeps background update checks from installing plugins.

The desktop and terminal clients find a Flatpak or Nix install on their own (`nori_host::store_build`:
`FLATPAK_ID` set, or the binary under `/nix/store`). Other packages set `NORI_STORE_BUILD=1` when they
build. There the clients check for no updates of their own, and plugin updates wait for the user too.

## The perf build

Use **nori dev** (`dev.nori.music.perf`) to record playback on an unplugged phone.
It uses release optimizations and the debug signing key. It installs alongside nori
with separate profiles, settings and downloads. Choose the build command for your device.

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
Then `cargo build --release -p nori-gtk` puts the sign-in window and the file pickers beside it.

For layout and styling edits, build a live preview and run it with a separate data folder.

```sh
SLINT_LIVE_PREVIEW=1 tools/with-resource.py build cargo build -p nori-desktop \
  --features slint/live-preview --config profile.dev.package.i-slint-compiler.opt-level=2
target/debug/nori-desktop --data build/desktop-preview
```

Save `crates/desktop-ui/ui/app.slint` and the open windows reload. The compiler runs inside the
preview, so optimizing it speeds up each edit. Rebuild for Rust edits or changes to the properties
and callbacks Rust uses. Check the result in the regular build before submitting a UI change.

### Logs and crash reports

Look in the app's data folder. On Android, the logs are in the app's private files.

| File | What to look for |
| --- | --- |
| `logs/nori.log` | Core events in local time. At 1 MB the log rotates to `nori.log.1`. Android attaches the latest 32 KB to problem reports (`alog_journal`). |
| `logs/nori-crash.log` | Desktop and terminal crash events in UTC, with panic locations and stack addresses. The previous file ends in `.1`. |
| `nori.log` | Extra terminal output when you start the terminal app with `--debug`. |

### Reproduce a crash

Set `NORI_WATCHED=0` to keep a desktop or terminal app from restarting under your debugger.
Builds with `test-control` already run this way. Some failures only produce a log entry, including
panics in window or media key handlers and rejected GPU commands.

Normally a second process restarts the app after a crash. It restores terminal settings first
for the terminal client. The macOS desktop app uses `execve` in its signal handler so Launch
Services can keep delivering events to the same process. Restarts stop after three crashes in
two minutes.

Check the `recovery` file in the data folder if you can't reproduce a crash on the next launch.
`nori_model::recovery` records which operation was in progress.

- If restoring the queue crashed the app, nori sets the saved queue aside and skips the restore
  once. Android also uses this recovery step.
- For system media controls, cover art, animated cover decoding and drawing the first frame
  with wgpu or OpenGL, nori skips the failed step once. A second crash in that step disables
  it for the rest of that version.
- Losing the active wgpu device counts as a crash because the app can no longer display frames.
  nori tries the low-power GPU first, then the other GPU if available. Windows can fall back to
  OpenGL and then WARP. Linux can use Mesa's software OpenGL. macOS retries the first GPU.

### Inspect a report

After a restart, choose **Report** on desktop or press **B** in the terminal.
`nori_core::report::crash_issue_link` opens the bug report form in a browser. It includes the
version, platform, music source (`Core::source_report`, read when the form opens after the
server responds) and the crashed run's journal entries. `alog::last_run_crash` puts the last
panic or fault first.

Android 11 and later use the previous process's exit reason. For a crash, native crash or
unresponsive app, `crash_first_offer` offers the report once and includes any trace saved by the
uncaught exception handler. On web, a replacement worker can report the panic the previous
worker sent before aborting.

For Windows crash reports, see
[Troubleshooting](https://nori.fm/docs/reference/troubleshooting/#the-desktop-app-crashes-on-windows).

## Build the terminal app

```sh
cargo run --release -p nori-cli
```

On Linux, `cargo build --release -p nori-gtk` puts the sign-in window beside it.

On a machine without a desktop, build it with `--no-default-features`. That leaves out the
`sign-in-window` feature, so signing in to a provider takes pasted cookies.

Desktop uses `nori` and terminal uses `nori-terminal` under `$XDG_DATA_HOME`.
If unset, the base directory is `~/.local/share` or `%LOCALAPPDATA%` on Windows.
Older terminal versions shared the desktop folder, so a first launch after upgrading
can open an empty profile.

Only one process can open a data directory at a time. Use `--data DIR` for an isolated
profile, including with `--script`.

### Play through Snapcast

On Unix, give nori read and write access to the named pipe and Snapserver read access.
When both run as the same user, create the pipe in a private directory and start nori.

```sh
mkfifo -m 600 nori.pcm
nori-cli --sync --data ./player --name Kitchen --fifo "$PWD/nori.pcm"
```

Set the source in Snapserver's `[stream]` section using the absolute path to that pipe.

```ini
source = pipe:///absolute/path/nori.pcm?name=Nori&mode=read&sampleformat=48000:16:2
```

With a profile already configured in `./player`, type `open` on stdin. For a first local
test, type `files Music /path/to/music` before `open`, then `play` followed by a song title.
The Nori stream should become active in Snapcast. Keep stdin open for commands and use
`quit` to exit. Commands and replies stay on stdin and stdout.

The pipe carries raw signed little-endian 16-bit stereo at 48 kHz. Playback continues
when the reader disconnects or falls behind, dropping audio until it can write again.
Restart nori if you replace the pipe. Without `--fifo`, sync playback stays silent.

## Build the web client

The web client is `crates/web` (nori-web, built for `wasm32-unknown-unknown` with wasm-bindgen) and
`web/` (Svelte 5, TypeScript and Vite). Built natively, nori-web is an empty library, so workspace tests
and clippy skip it.

### Install the web tools

`nix develop` has them all. Otherwise:

- The target: `rustup target add wasm32-unknown-unknown`.
- wasm-bindgen-cli at the version in `Cargo.lock`: `cargo install wasm-bindgen-cli --version 0.2.132`.
- `wasm-opt` (from binaryen) and `brotli`.
- Node 22.12 or newer with npm.
- A clang that targets wasm32, for SQLite's C code, with `llvm-ar` beside it. `tools/wasm-clang.sh` takes
  the first it finds: Homebrew LLVM's (`brew install llvm`), the newest Android NDK's in the SDK that
  Gradle uses (`ANDROID_HOME`, `ANDROID_SDK_ROOT`, `sdk.dir` in `local.properties`, else
  `~/Library/Android/sdk` or `~/Android/Sdk`), then the `clang` on the PATH. Apple's own clang has no
  wasm32 backend. To use another clang, set `CC_wasm32_unknown_unknown` and `AR_wasm32_unknown_unknown`.

### Build and serve it

For a first build, run these commands from the repository root. Leave the last command
running and open `http://localhost:8080`. The development server forwards `/rest/` to
the [test library](testing.md#the-local-server) on port 4533.

```sh
web/build.sh
tools/dev-server.sh
python3 web/serve.py
```

For later builds, use `web/build.sh --shell` after a Svelte edit or
`web/build.sh --check` to check Rust and TypeScript changes with CI's build settings.

If `web/build.sh` says "no clang with a wasm32 target", install Homebrew LLVM or the Android NDK, or set
`CC_wasm32_unknown_unknown`.

Use `--check` when editing the Rust modules. It skips release link-time optimization, runs
`wasm-opt` at `-O0` and leaves the files uncompressed. For a Svelte edit, `--shell` reuses
the modules in `web/dist/pkg` and the TypeScript declarations in `web/src/pkg` that check
worker calls. Run `web/build.sh --check` first if either is missing. All builds regenerate
the Svelte components for type checking, keep TypeScript's cache in `web/.svelte-check` and
reuse matching font subsets.

Run `web/build.sh` without flags to measure download sizes. It starts with the largest module
so the optimizer and compressors can run while Cargo builds the others. A local rebuild
reuses an optimized module when the input, output, optimizer and flags match the last build.
CI and `--check` always run the optimizer. Both full and shell builds keep a Brotli or gzip
file only if it decodes to the current bytes.

The development server accepts `--port`, `--server URL` and `--log`. Use `--kbps N`
to throttle API traffic or `--files-kbps N` to simulate slow app downloads.

The initial page loads `core.wasm` for sign-in and library access. On first playback it
loads `player.wasm`, which decodes with the browser's WebCodecs. Beside it
comes `codecs.wasm` (`crates/web-codecs`): Vorbis, ALAC and Opus decoded in Rust, to play what the browser
can't and to measure those songs for volume leveling and AutoMix. With AutoMix on, the first song it measures
fetches `rhythm.wasm`, Nori's rhythm model, into a worker of its own, and the first mix that
could use it fetches `solo.weights`, the network that takes a singer out of a song. The first
lyrics whose words have no times fetch `letters.wasm`, which finds them in the song, into another
worker.

If a new Iconoir glyph is missing, regenerate the sprite in `web/index.html` with
`python3 tools/glyphs.py <iconoir>/icons`.

To check that the web crate compiles, without a full build:

```sh
tools/check.sh web                 # CI's wasm clippy of every module
cargo check --target wasm32-unknown-unknown -p nori-web                        # the player module
cargo check --target wasm32-unknown-unknown -p nori-web --no-default-features  # the core module
```

### Deploy it

`web/dist` is static. Use `http://localhost:8080` on the host computer. On another device, use
[HTTPS even on a LAN](https://nori.fm/docs/clients/web/#open-nori-on-another-device).
Browsers require a secure context for Web Locks at startup and AudioWorklet during playback.
Use HTTPS for servers the browser contacts directly. For a server on another origin, allow CORS
preflights from the web app.

Serve `.wasm` as `application/wasm` and use the `.br` and `.gz` copies that the build writes beside
each file. In nginx, enable `gzip_static on;` and, with the Brotli module, `brotli_static on;`.
Without compression, a first load costs about three times the bytes.

A service worker keeps the shell and modules of one build. A new build takes over at the next load,
which reloads the page once.

### Web image

`.github/workflows/web.yml` publishes `ghcr.io/norifm/nori-web` for `linux/amd64` and `linux/arm64`
with the tags `latest` and the commit SHA. The player deploys without waiting for the image. To copy
only the static files into another image, build `web/Dockerfile` with `--target files`.

The default image runs Caddy as a non-root user on port `8080` (`PORT`). It serves the compressed
files and answers health checks at `/healthz`. See [Web app](https://nori.fm/docs/clients/web/)
for Docker and Compose examples.

At startup, `web/docker/entrypoint.sh` reads the environment and configures Caddy to serve
`/nori-config.json`. The client reads the JSON in `web/src/state/hostConfig.svelte.ts`. Static hosts
can omit it.

- `NORI_NAVIDROME_URL=http://navidrome:4533` forwards `/rest/*` and `/nori/*` from Caddy to Navidrome.
  For playlist covers it also forwards `/auth/login` and `/api/playlist/*/image`.
- `NORI_NAVIDROME_PROXY_ALL=true` requires `NORI_NAVIDROME_URL`. It also forwards `/app`, `/app/*`,
  `/auth/*`, `/api/*`, `/share/*` and `/ping`. It redirects `/navi` to `/app/` and enables the Navidrome
  button. Neither mode forwards `/metrics`.
- `NORI_SERVER_URL=https://music.example.com` tells the browser which music server to contact
  directly. It takes precedence over the proxy for sign-in.
- Set `NORI_SERVER_KIND=jellyfin` for Jellyfin. The default is `subsonic`. The browser must be
  able to reach the server and make requests from the player's origin.

Use an HTTP or HTTPS origin without a path for each URL. For Subsonic without `NORI_SERVER_URL`, the client checks
`/rest/ping?f=json` on its own origin. A JSON response with a `subsonic-response` key selects that
origin, even if the request lacks credentials. If neither source supplies an address, the form asks for one.

### Host sync and Jams on the web address

Set `NORI_SYNC=true` to run the bundled relay on the web port. Give it a volume for encrypted
copies and opt-out records. For a build from this checkout, run `web/build.sh`, then run

```sh
docker build -t nori-web web
docker run --rm -p 127.0.0.1:8080:8080 -e NORI_SYNC=true \
  -v nori-sync:/var/lib/nori-sync nori-web
```

Open `http://localhost:8080`. Under Your devices the sync server should match the page address.
A fresh browser can pair here without a Navidrome proxy. Paired browsers and manually selected
servers keep their settings. A device joining its first group inherits that group's server if it
hasn't selected one.

To restrict pairing to devices with an auth key, run
`docker run --rm --entrypoint nori-sync-server nori-web auth-key`. Save the key for your devices
and pass the printed `NORI_SYNC_AUTH_HASH` setting to the web container alongside `NORI_SYNC=true`.

For friends outside your network, serve the site at the root of a reachable HTTPS domain and
forward WebSocket upgrades for `/room/*`. Set `NORI_SYNC_PUBLIC_URL=https://music.example.com`
if you also open it by a private address. Share the Jam link from the player. It opens
`/jam` directly in a guest's browser without setup. Anyone with the full link can ask to join.
A localhost link only works on the host computer.

To relay audio when listeners cannot reach the music server, run the web container with
`NORI_SYNC=true`, your `NORI_SYNC_AUTH_HASH` and `NORI_SYNC_JAM_AUDIO=true`. Enter the auth key
on the hosting device. Guests just open the invite. Forward `/jam-audio` through your HTTPS proxy
with the Authorization header intact. Check that `curl -fsS https://music.example.com/jam-audio`
prints `nori-jam-audio-v1`. See [Relay Jam audio](https://github.com/norifm/nori-sync#relay-jam-audio)
for bandwidth, cache limits and proxy settings. The public sync server has no audio route.

To have the relay read audio itself, add the following settings to the web service. This example
uses the built-in Navidrome proxy. Replace the public address with the one in the host’s profile.

```yaml
environment:
  NORI_SYNC: "true"
  NORI_SYNC_PUBLIC_URL: "https://music.example.com"
  NORI_SYNC_AUTH_HASH: "${SYNC_AUTH_HASH:?set SYNC_AUTH_HASH}"
  NORI_SYNC_JAM_AUDIO: "true"
  NORI_NAVIDROME_URL: "http://navidrome:4533"
  NORI_SYNC_MUSIC_USER: "${MUSIC_USER:?set MUSIC_USER}"
  NORI_SYNC_MUSIC_PASSWORD: "${MUSIC_PASSWORD:?set MUSIC_PASSWORD}"
```

The relay uses `NORI_SERVER_URL` first, then `NORI_NAVIDROME_URL`. With the proxy it also
matches `NORI_SYNC_PUBLIC_URL` as the browser’s music address. For Jellyfin, set
`NORI_SERVER_URL` and `NORI_SERVER_KIND=jellyfin`. To override these defaults, use the
[standalone relay settings](https://github.com/norifm/nori-sync#fetch-from-your-music-server).
Check for `X-Nori-Jam-Source: fetch-v1` with `curl -si https://music.example.com/jam-audio`.

The relay login stays on the server. You can reuse a music account, but anyone with the sync
key can request tracks that account can read. Prefer a restricted account. A browser’s saved
profile works only for that browser. Inviting a listener gives them neither login. To keep a
personal auto-login site, run it privately and host the Jam player separately.

When proxying Navidrome, open the player at the public address so the shared songs are reachable
there too. With sync on, the proxy also passes the shared playlist, song and image routes without
requiring the full Navidrome UI. Keep automatic sign-in off. The container rejects
`NORI_DANGEROUS_AUTO_LOGIN` with sync because visitors could read those credentials.
For a bind mount, give uid 1000 write access to `/var/lib/nori-sync`.

### Publish the public web player

Merge a web change into `master`. Once the **Web image** workflow has built the player, it checks
that the public relay supports it and deploys it to `app.nori.fm`, whether or not the image was
published. To retry, run the workflow on `master`. Keep `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN` in the
`web-production` GitHub environment and restrict deployments to the `master` branch.
To check a production build of a PR, run **Web image** on its branch with `player_only` selected.
Download the `web-player` artifact within a day. That run skips both publication steps.

The Cloudflare build hook stages the static client and the Android app associations.
The hosted player at `https://app.nori.fm` and its legacy address `https://app.norifm.com` offer server
sign-in, device pairing, Jam invites and local files without probing the host for a music server.
The two addresses have separate browser storage. Follow the [browser migration and retirement checklist](domains.md)
before redirecting an existing user. Other origins keep their own setup. Check that `/jam` opens a guest
queue with a real invite, that the link contains no key before the fragment and that an invite
for another relay is rejected.

The [relay](https://github.com/norifm/nori-sync) deploys separately from its `main` branch.
Before removing a protocol version there, verify that the deployed web player can join a jam
using the new version.

### Web setup on the first visit

`web/src/ui/App.svelte` resumes the active profile first. The following options apply only when the
browser has no saved profiles. Signing out keeps the profiles.

1. `NORI_SETTINGS` sets initial values before sign-in. Use comma-separated pairs such as
   `autoMix=DJ,theme=DARK,season=FOLLOW,autoFill=SONGS`. Users can change them later in **Settings**.
2. `NORI_DANGEROUS_AUTO_LOGIN=true` tries automatic sign-in. Success skips the welcome and setup
   questions. A failed attempt opens the sign-in form.
3. For manual sign-in, `NORI_SKIP_WELCOME=true` opens the form for `NORI_SERVER_KIND`.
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

## Build the iPhone app

On Linux, `tools/iphone.sh ipa` needs only Docker. On a Mac you need Xcode, [XcodeGen](https://github.com/yonaskolb/XcodeGen) (`brew install xcodegen`) and
the Rust targets `aarch64-apple-ios` and `aarch64-apple-ios-sim`.

```sh
tools/iphone.sh sim      # nori.app for a simulator
tools/iphone.sh ipa      # build/iphone/nori-iphone-<version>.ipa
tools/iphone.sh source   # build/iphone/altstore.json, the AltStore source for that .ipa
```

The `.ipa` carries no Apple ID. Open it in AltStore on an iPhone, and AltStore signs it with yours.
[The iPhone client](iphone.md) covers what the app needs from that signature.

## Check the crates without `std`

nori-audio, nori-player, nori-model and nori-remote also build with their `std` feature off
for firmware on a microcontroller. nori-sink-protocol has no `std` feature at all. This check needs the nightly toolchain
with the `riscv32imafc-unknown-none-elf` target:

```sh
cargo +nightly check -p nori-player -p nori-model -p nori-remote -p nori-sink-protocol --no-default-features --target riscv32imafc-unknown-none-elf
```

Use this table to check which APIs firmware can depend on.

| Crate | What builds without `std` |
| --- | --- |
| nori-audio | DSP and playback records, with float math from libm |
| nori-player | Re-exports those sound controls and records |
| nori-model | The library records and their serialization |
| nori-remote | Wire frames, device authorization and LAN authentication |
| nori-sink-protocol | All of it |

## Share the machine with other worktrees

Heavy commands go through one machine-wide queue, which worktrees and agents share:

| Command | Runs |
| --- | --- |
| `tools/check.sh changed` | Tests, and Clippy beside them, for the crates that changed and their dependents |
| `tools/check.sh rust --workspace` | `cargo nextest run` on all but four cores |
| `tools/check.sh rust -p <crate>` | The same, for one crate |
| `tools/check.sh rust-doc --workspace` | The doctests, which nextest skips |
| `tools/check.sh web` | CI's wasm clippy of the web modules |
| `tools/check.sh iphone` | Clippy of nori-ios alone, without the desktop parts |
| `tools/check.sh android [GRADLE OPTIONS]` | `./gradlew :app:assembleDebug` |
| `tools/check.sh bazel <command> [...]` | A Bazel command |
| `python3 tools/with-resource.py build <command>` | Any other command |

Cargo and rustc share one job server across worktrees. On a machine with at least ten cores and 8 GB of
free memory, a second worktree can build at a lower priority. Either build can use the cores the other
leaves idle. Nextest runs test programs separately, so it still reserves four threads for the second
worktree. Every other build waits its turn.
On a nightly toolchain, the `rust`, `changed`, `clippy` and `rust-doc` commands resolve features for the
whole workspace, whatever crates you name. Plain `cargo test -p <crate>` resolves that crate's features
alone, so switching between the two compiles the dependencies twice: 172 of them for nori-core, 206 for nori-cli.

The queue protects memory as much as cores. Send anything that starts several processes or needs more than
2 GB through `python3 tools/with-resource.py build <command>` too, such as an analysis over many songs.

`tools/check.sh web` and `tools/check.sh iphone` catch what a workspace build misses. Natively, nori-web is
empty, and a workspace build turns on the desktop parts of nori-host that the iPhone app leaves out.

### Worktrees and disk space

Each worktree has its own `target/` and Gradle `build/`, so builds in two worktrees neither overwrite
each other's binaries nor wait on one Cargo lock.

The first queued Cargo build in an empty worktree can reuse another worktree's output
(`tools/warm_target.py`). It clones just the requested host and target profiles. For example,
`tools/check.sh rust -p nori-player` starts with only `target/debug`. On APFS, Btrfs and XFS the
two builds share unchanged files through copy-on-write. Cargo rebuilds what differs.
For a queued Linux desktop build, such as `tools/with-resource.py build cargo build -p nori-desktop`,
the wrapper can also copy up to 3 GiB on disks without copy-on-write if at least 4 GiB will remain free, the dependencies match and the
other checkout has already built the desktop app. A release version bump can reuse those dependencies.
The wrapper gives rustc stable paths for incremental builds in the repository's own
`target/` so an edit can reuse the previous checkout's compiled functions. Code that
embeds the checkout path or another binary's path must rebuild. A locked profile or
unrecognized layout skips the clone. Set `NORI_COLD_BUILD=1` to skip it explicitly.

The worktrees share these caches:

- sccache keeps up to 12 GiB of compiled libraries across profiles and worktrees. To change
  the limit, export `SCCACHE_CACHE_SIZE` before the server starts. An idle server exits after
  ten minutes. Queued builds register worktree roots with sccache
  0.20.1 or later so the same crate can reuse cached output across worktrees. Registration can
  restart the server, so a build running alongside another leaves it to the next solo build. For a direct Cargo
  command in a fresh worktree, run `python3 tools/sccache_roots.py` first. Code that reads its
  manifest directory at compile time keeps a separate cache entry for each worktree.
  A workspace library's first local debug build for each feature set can use sccache.
  Later edits go directly to rustc, which reuses its incremental session where enabled.
  If that session was cleared, the next build can use sccache again. The generated desktop UI
  always uses sccache when available because literal edits can leave its Rust code unchanged.
  Debug builds without symbols
  and stripped distribution builds use stable paths for the version macro and model weights.
  Distribution builds do the same for the settings macro. A change to any of those files
  would otherwise recompile their dependents in every checkout.
  The wrapper skips the shared cache for `nori-beat-model`. Cargo reuses the weights in
  `target/` and compiling them costs less than putting another copy in the shared cache.
- Gradle's build cache (`~/.gradle/caches`) keeps the native library, the bindings and the Kotlin
  classes. A changed `Cargo.toml` or `Cargo.lock` misses it.
- Bazel's disk cache is `~/.cache/nori/bazel`.

`tools/check.sh changed` keeps passing test results in `build/changed-tests.json` in each worktree, and the test
programs that passed in `~/.cache/nori-tests/passed.json` for all of them.
When every result is already there, it returns without joining the queue.
See [Testing](testing.md#which-tests-to-run) to rerun tests on the same inputs.

After a queued build, the wrapper prunes incremental sessions unless `CARGO_INCREMENTAL=0`. It
removes superseded sessions, drops entries over 14 days old, and evicts the oldest entries above 8 GiB. Once
an hour it also removes compiled units that newer ones replaced: Cargo keeps every version of a crate it
has built, and the wrapper keeps the newest, what those were built with, and anything from the past four hours.
sccache may have a library if an older one is needed again. Worktrees that have not built for four hours get
the same cleanup from builds elsewhere. Once all units have passed the four-hour window, only incremental
sessions need further age checks until the next queued build there. Busy profiles wait for a later cleanup.
Removing the worktree removes its data with it.

The Slint UI generates hundreds of thousands of lines of Rust. An edit can renumber its elements,
so it keeps no incremental data. In local Cargo debug builds on macOS and Linux,
[the build script](../../crates/desktop-ui/literals.rs) puts lengths, colors, text and
other values in a separate Rust archive. With sccache installed, changing a value can
reuse the compiled UI and link the new values into the app. A structural edit still
compiles the UI. Release, live preview and CI builds keep the values in Slint's code.
The compiler can use over 10 GiB, so two worktrees take turns
compiling it. In local development builds without debug information, `tools/sccache.sh`
shortens symbol names in the generated UI and unoptimized third-party libraries to hashes. Nori's
handwritten code keeps its names. For full backtraces, build with
`CARGO_PROFILE_DEV_DEBUG=line-tables-only`. CI keeps the full names because their repeated
prefixes compress well in its shared archive.

The wrapper enables parallel type checking for the UI and selected large development builds.
It sets `RUSTC_BOOTSTRAP` only for compiler calls that need unstable flags. To investigate a
compiler error without the wrapper, build with `RUSTC_WRAPPER=` (empty).

`cargo clean` or `cargo sweep --time 14` (from `cargo install cargo-sweep`) frees more space.

To time a development command on macOS, run it through `tools/measure-dev.py`. It writes the wall time
and the CPU and memory of the command, the compiler, the JVM and the emulator to
`build/development-timings/<name>/`:

```sh
python3 tools/measure-dev.py --name rust-edit tools/check.sh android
```

## Native builds with Bazel (optional)

Bazel is an optional backend for cached native builds and tests across worktrees. Cargo manifests and
`Cargo.lock` stay the source of truth. APKs, the iPhone app, release packages, doctests and device checks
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

### Short release notes

To enable automatic highlights, add an `OPENAI_API_KEY` repository secret under
**Settings → Secrets and variables → Actions**. For each generation attempt, the workflow
sends numbered commit titles and up to 800 characters from each matching merged PR description
to GPT-6.1 Terra. If GitHub cannot supply the descriptions, the titles alone go to OpenAI.
The script reserves space for every title within 24,000 bytes and allows 700 output tokens.
Builds, PR checks and the rolling nightly skip generation.

Each highlight has a short label and a sentence. The model identifies the entries it used.
The script counts the remaining **Fixed** and **Performance** entries for the footer.
The updater displays the labels and footer as plain text.

For stable releases, **Prepare release** saves up to five highlights above the full list
in `CHANGELOG.md`. GitHub and the in-app updater show the highlights with a link to the
version’s full log. Flatpak and F-Droid use the same short list. For a beta, **Full release**
summarizes changes since the previous tag and links to the comparison. The stable log stays untouched.

Review the draft before publishing. To supply exact stable notes, edit the guided preview
or fill in **Notes** in **Prepare release**. This skips the model. A missing key, failed
request, rejected response or **Breaking** section keeps the original notes.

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

A local build produces signed APKs, the iPhone app (on macOS) and the macOS and Linux desktop and terminal packages.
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
| `--no-iphone` | Skips the iPhone app |
| `--check-notes` | Only checks that `CHANGELOG.md` has this version's section |
| `--docker-macos` | Builds the Mac packages in Docker, even on a Mac |
| `--allow-untested-macos` | On Linux, accepts that the Mac packages cannot run there |

The default build creates separate APKs for `arm64-v8a`, `armeabi-v7a` and `x86_64`.
If a platform fails, inspect `build/release-<version>/logs/<step>.log` and retry at the
same commit. Completed builds and tests are reused. For a beta, `tools/changelog.py`
generates notes since the previous beta without editing `CHANGELOG.md`.

### Keep the signing key

Gradle signs the APK with `nori-release.jks` through `keystore.properties`. Git ignores both files. If
you lose the key, every user must remove the app before the next release installs.

### What each platform gets

- macOS: ad-hoc signed packages, not notarized. The desktop app is a DMG and the terminal app an archive.
- Linux: Debian packages, AppImages and a Flatpak, built in Ubuntu 22.04 Docker images. The other
  architecture is cross-compiled and checked under emulation.
- Windows (x86-64): a portable ZIP per client and a per-user desktop installer built with Inno Setup 6.
  The installer adds a Start menu shortcut and keeps the app separate from its data so uninstalling
  leaves the library and settings in place. The installer has no Authenticode signature. A published release's
  executables are signed through SignPath once it is set up (below). Nightlies stay unsigned. Both
  formats include the Visual C++ runtime DLLs the executable imports. The package check rejects
  ZIPs missing any of them (`tools/host-release/pe.py`).

On Linux, install Docker's binfmt handlers once:
`docker run --privileged --rm tonistiigi/binfmt --install arm64,amd64`. A Linux host builds the Mac
packages in Docker but cannot run them, so it checks only their signatures and the DMG's contents.

### Enable desktop updates

Generate an Ed25519 key once on a trusted machine with OpenSSL 3 or newer. Keep the private key
outside the checkout. Back it up so installed clients can verify future releases.

```sh
umask 077
openssl genpkey -algorithm ED25519 -out desktop-update.pem
openssl pkey -in desktop-update.pem -pubout -outform DER | tail -c 32 | xxd -p -c 64
```

Set the repository variable `NORI_DESKTOP_UPDATE_PUBLIC_KEY` to the 64 hex digits and the Actions
secret `NORI_DESKTOP_UPDATE_PRIVATE_KEY` to the entire PEM file. Publish through Full release on
`master`. Desktop builds embed the public key. The release job signs each package's SHA-256
checksum line, including its versioned filename, and publishes the detached `.sig` beside it.
A missing or mismatched private key stops signing when the variable is set.

Install the first enabled release manually. On the next signed release, choose **Update and restart**.
The app verifies the signature before running the Windows installer, mounting the Mac disk image
or replacing the Linux AppImage. On macOS, copy nori out of the disk image first. On macOS and
Linux, the folder containing the app must be writable. Both Intel and Arm builds stay on their
current architecture.

Store builds continue to use their package manager. Windows ZIPs, Linux archives and Debian
packages, sessions with `--data`, builds without the public key and releases without a signature
keep the GitHub download link. The update key is independent of SignPath and Apple code signing.

### Sign the Windows executables

Windows scans an unsigned download it has not seen before in full before Explorer shows its icon, and
SmartScreen warns of an unknown publisher. A published release's `nori-desktop.exe` and `nori-cli.exe`
are signed by SignPath Foundation's free certificate for open-source projects:

1. `release.yml` asks `host-release.yml` to sign (`sign`). Its `windows-compile` job uploads both executables
   as the `unsigned-windows-x86_64` artifact.
2. `signpath/github-action-submit-signing-request` sends it to SignPath. An approver approves the signing
   request on signpath.io while the job waits, for up to 40 minutes.
3. The signed executables come back to `build/binaries`, and `--package-only --binaries build/binaries`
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

### Flatpak from source

Linux desktop metadata lives in `packaging/linux/` (`fm.nori.nori.desktop`, `fm.nori.nori.metainfo.xml`,
and `fm.nori.nori.png`) and is shared by the `.deb`, AppImage, and Flatpak packages. The offline
source-build manifest lives in `packaging/flatpak/`. It serves our releases and CI. The Flathub submission
needs its own manifest, written by a person: Flathub
[forbids AI-assisted ones](https://docs.flathub.org/docs/for-app-authors/requirements#generative-ai-policy).

- `packaging/flatpak/fm.nori.nori.yml`: builds `nori-desktop` and `nori-cli` offline against
  `org.gnome.Platform//51` (`org.gnome.Sdk//51` with the `rust-stable` and `llvm22` extensions). Skia is
  compiled too: `SKIA_SOURCE_DIR` points `skia-bindings` at the source, where it would otherwise download a
  build. After a `skia-bindings` update, take the tag from `[package.metadata]` in its `Cargo.toml` and the
  two libraries' commits from that tag's `DEPS`; `--lint` stops on the wrong milestone. The public
  `NORI_SUPPORT_URL` variable for the Support page, and `--system-talk-name=org.bluez`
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

To build this checkout, rather than the tag the manifest names, and check the result:

```sh
tools/flatpak-source-build.sh ~/nori-flatpak   # keep the folder and the next build reuses its downloads
```

The **Flatpak source build** workflow builds from scratch every week. Pull requests that change
the packaging can reuse compiled Rust and C++ outputs when the manifest and installed SDKs match.
The archive lives in Actions artifacts. As with release builds, the cache holds only its location.
On a miss, the PR builds from source and can reuse its own archive on later pushes.

### Nix flake

The repository exposes a Nix flake at `flake.nix` backed by derivations in `packaging/nix/`:

- `packages.<system>.nori-desktop` (also `nori` and `default`): builds `nori-desktop` from source, installs the
  shared Linux desktop metadata from `packaging/linux/`, and wraps it with `wrapGAppsHook3` (WebKitGTK TLS via
  `glib-networking`), GPU/windowing libraries, `libpulseaudio`, and `xdg-utils`.
- `packages.<system>.nori-cli`: builds `nori-cli` from source; supports `.override { withSignInWindow = false; }`
  for headless installs without WebKitGTK/GTK.
- `overlays.default`: adds `nori-desktop`, `nori-cli`, and `nori` to `pkgs`.
- `devShells.<system>.default`: provides the Rust toolchain and Linux desktop libraries for local builds. Its
  sccache is 0.21, since nixpkgs' 0.19 can't cache the workspace crates, and on Linux it links with lld, as
  rustup's Rust does, instead of nixpkgs' GNU ld.
- `devShells.<system>.android` (not on Linux arm64, which has no NDK): the default shell plus what builds,
  tests and runs the Android app: the SDK and NDK as CI pins them, the emulator with the image
  `tools/test-avd.sh` uses, JDK 21, `cargo-ndk`, `scrcpy`, and nixpkgs' Rust release from rust-overlay with
  the Android targets. It accepts the Android SDK license. Gradle uses the SDK's `aapt2`, since the one it
  downloads doesn't run on NixOS. The [README](../../README.md#try-the-android-app) shows the app on the
  emulator.

```sh
nix run github:norifm/nori                       # run the desktop app
nix run github:norifm/nori#nori-cli              # run the terminal app
nix build .#nori-desktop .#nori-cli              # build both packages locally
nix develop                                      # enter the development shell
nix develop .#android -c ./gradlew :app:assembleDebug :app:testDebugUnitTest -PrustTargets=x86_64
nix flake check                                  # build and run install checks
```

Both packages read the workspace version directly from `Cargo.toml` and crates.io dependencies from `Cargo.lock`.
Each includes the workspace crates its client can use, including optional dependencies. Cargo also
needs the manifests and crate roots of the other members to resolve the workspace.

On Linux, `nix build .#nori-desktop.skia` builds Skia and its bindings separately. The
[Skia derivation](../../packaging/nix/skia.nix) uses the published `skia-bindings` crate's own
`Cargo.lock` and the same Skia, VulkanMemoryAllocator and Wuffs commits as the Flatpak.
The desktop build reads the resulting local archive through `SKIA_BINARIES_URL`. Changes to Nori's
source, version or unrelated dependencies leave that archive reusable. The Linux desktop CI job
caches the archive by its Nix store path. Darwin still uses upstream binary archives.

After changing `skia-bindings`, update the [Flatpak pins](../../packaging/flatpak/)
first, then regenerate `packaging/nix/sources.json`. This also refreshes the hashes for Cargo Git
dependencies. If the Linux renderer features change, update the Skia derivation's Cargo features
and archive key together.

```sh
python3 tools/nix.py --check                     # verify sources.json matches Cargo.lock and Flatpak pins
python3 tools/nix.py --update                    # refresh hashes after bumping uniffi-rs or skia-safe
```

### Linux distribution packages

A distribution that builds nori from source needs these beyond the
[Flatpak recipe](../../packaging/flatpak/fm.nori.nori.yml), which shows the build and the files to install:

- Build with `--profile dist --config tools/host-release/desktop.toml`. nori recovers from panics by unwinding, and a distribution's defaults for
  `--release` can turn that off (Alpine's `abuild` sets `CARGO_PROFILE_RELEASE_PANIC=abort`).
- Set `NORI_STORE_BUILD=1`, so nori leaves updates to the package manager, and `RUSTC_WRAPPER=` to build
  without sccache.
- Set `NORI_SUPPORT_URL` to the Flatpak recipe's value. It is public, and a build
  without it has no Support page.
- Depend on the libraries nori loads while it runs, which a scan of the binary misses: EGL and OpenGL,
  `libwayland-client`, `libwayland-cursor`, `libwayland-egl`, `libxkbcommon`, `libxkbcommon-x11` (without it
  the desktop client can't start on X11), `libX11`, `libXcursor`, `libXi` and `libXrandr`. `libpulse` finds
  the output device, and `xdg-open` opens links.

There is no prebuilt Skia for musl, so on Alpine `skia-bindings` compiles it, and the `gn` it downloads
needs glibc. Install clang, `gn`, `ninja` (samurai) and Python, and the `-dev` packages of expat, fontconfig,
freetype, harfbuzz, ICU, libjpeg-turbo, libpng and zlib, then set:

```sh
export FORCE_SKIA_BUILD=1 SKIA_USE_SYSTEM_LIBRARIES=1 SKIA_GN_COMMAND=gn SKIA_NINJA_COMMAND=ninja
export CLANGCC=clang CLANGCXX=clang++
# Skia builds for x86_64-linux-musl, and Alpine names its C++ headers x86_64-alpine-linux-musl.
v=$(gcc -dumpversion)
export CPLUS_INCLUDE_PATH="/usr/include/c++/$v/$(uname -m)-alpine-linux-musl:/usr/include/c++/$v"
```

## CI workflows

The workflows are in `.github/workflows/`:

| Workflow | When it runs | What it does |
| --- | --- | --- |
| Checks (`checks.yml`) | PRs into `master`, pushes to `master` and `candidate/*`, or by hand | [Checks for the affected clients](testing.md#what-ci-runs) |
| Android app tests (`android-tests.yml`) | Called by Checks | Runs the Android checks for the selected revision |
| Crash reports (`crash-reports.yml`) | New issues with titles starting with `Crash:` | Applies bug and platform labels |
| Prepare release (`prepare-release.yml`) | By hand or from `tools/release.sh` | Records the version and starts Full release |
| Full release (`release.yml`) | By hand or from Prepare release | Every platform from a chosen revision, published or as an artifact |
| Nightly (`nightly.yml`) | 02:00 UTC, when master moved | Replaces the `nightly` prerelease with new builds |
| Desktop and CLI release (`host-release.yml`) | By hand, or from another workflow | The desktop and terminal packages |
| Web image (`web.yml`) | Changes to web build inputs on master, or a manual run | The [web image](#web-image) and, on master, the [public player](#publish-the-public-web-player) |
| Nix (`nix.yml`) | From Checks for flake or Nix packaging changes, or by hand | Evaluates the flake and builds the desktop (without optimizations) and CLI packages in parallel |
| Caches (`caches.yml`) | After builds of master and `candidate/*`, and every six hours | Removes superseded and unused caches, and prepares the system packages for Checks |
| Retry (`retry.yml`) | After Checks and Nightly | Runs the jobs again that GitHub had no runner for, up to twice |
| Backfill Linux bundles, Backfill macOS disk images | By hand | Adds bundles or DMGs to an older release |

Full release can build any `source` revision for testing. With `publish` on, the source must
already be on `master`. Turn off `draft` to make the release public. Signing needs the secrets `NORI_RELEASE_KEYSTORE_BASE64` and
`NORI_KEYSTORE_PROPERTIES`.

The nightly updater reads `<x.y.z>-nightly.<commit time>` from the release title. Stable
and beta builds ignore it. After a release, the workflow refreshes the nightly listing
so it stays first.

### Mac builds

GitHub often has no free Mac, so Linux runners build and package the Mac apps, their widgets and the iPhone app.
Releases compile the Rust code on the runner with the tools and SDKs `tools/host-release/apple-tools.sh` installs,
and the Swift code in Swift's own image at the same time. Checks and local builds use one image with all of it
(`tools/host-release/Dockerfile.macos`). A new SDK or tool version goes into both files. The macOS 26 SDK enables Liquid Glass window controls. The build checks each app's files, architecture and signature, but Linux
can't start the apps or draw with Metal. Before a release, try them on a Mac and in a simulator, and run the
[Metal tests](testing.md#test-the-desktop-app).
To make the Linux builds on a Mac, use `--docker-macos` for the Mac apps and
`NORI_IPHONE_DOCKER=1 tools/iphone.sh ipa` for the iPhone app.

Only Xcode compiles the asset catalog and describes the app's intents to Shortcuts and widgets, so
`iphone/Compiled` and `macos/Widgets/Metadata.appintents` hold its output. After changing `Assets.xcassets` or an
intent's name, title or parameters, run `tools/iphone.sh compiled` on a Mac and commit the result. The Linux build
stops when the intents are out of date.
SwiftUI's own macros, such as `@Entry` and `#Preview`, also come only with Xcode. Don't use them.

### Windows builds

`windows-compile` in `host-release.yml` compiles the Windows apps on Linux with
[cargo-xwin](https://github.com/rust-cross/cargo-xwin), in about half the time a Windows runner takes. It uses
Microsoft's SDK, with clang and lld in place of Microsoft's compiler and linker. A Windows runner then makes the
installer, checks the packages and starts both apps.

### Linux builds

GitHub's ARM runners compile faster than its x86_64 ones, so `linux-x86_64-compile` cross-compiles there against
Ubuntu 22.04's amd64 libraries. It stops if an app needs a newer glibc than 22.04's. An x86_64 runner then makes
the packages and runs them.

### Caches

The Checks jobs use `.github/actions/cargo-cache` to restore `target/` and Cargo's downloads. Each
job takes the latest available cache for its platform and Rust version. When the job compiles anything,
`cargo-cache-save` saves the result under the commit SHA. The release test jobs read the same caches.

Release and nightly jobs reuse compiled dependencies from the same platform, target and Rust version.
Only the workflow's own master commit can refresh them. When a new revision rebuilds dependencies,
it uploads a three-day artifact. This lets a release reuse the preflight build even if the nightly
ran earlier that day. A relink alone skips the upload. The branch-scoped cache holds just the run
and artifact IDs, leaving room for Checks. A missing or corrupt archive triggers a clean build
and can be replaced on the same revision.

Leave the package version out of a private library's Cargo manifest. Inheriting the
workspace version makes Cargo rebuild that crate and its dependents on every release.
The desktop, terminal and web clients embed the version. Android and iPhone pass the
version from the app package to Rust at startup, so a change to the version alone
can reuse even the linked mobile libraries. Cargo still checks their fingerprints.

On master, releases reuse the compiled Mac widget helpers when their Swift sources, resources
and build tools match. A version bump updates the extension and host plists and signs both again.

`tools/ci-mtime.py` records Git blob and tree IDs alongside the cache. It restores timestamps for
unchanged files and directories so Cargo can reuse build scripts that watch a whole directory.
Before a job that builds everything in its cache saves it, `tools/ci-sweep.py` deletes what that build didn't use:
each change to a manifest or `Cargo.lock` would otherwise leave another copy of the crates above it.
Linux and Windows jobs pack the target directory at zstd level 7 with a 2 GiB window, so copies of Rust metadata and
code shared by test executables compress together.

The `iphone` and `macos-widgets` jobs each leave a record named after the contents of their inputs
(`tools/ci_checks.py`). Pushes and pull requests with the same files skip that job for a week, so a merge
doesn't repeat what its pull request built. Start Checks by hand to run every job and package the full IPA.

The Cargo and FFmpeg caches are written on master and `candidate/*`. Other branches can read
the caches from master.
`caches.yml` keeps the newest cache for each job or package per ref. Gradle keeps two
copies per job and three dependency archives for the core, debug APK and release. Cleanup
removes caches for closed pull requests and deleted candidates. It also removes caches unused
for six hours on a candidate branch, a week on master or a day elsewhere. A push briefly holds
old and new copies together, so leave room under the repository's 10 GB limit for both.

The Linux jobs unpack one archive with every file that installing the system packages leaves behind
(`.github/actions/apt`). `caches.yml` makes it for each runner image. Until it has, the jobs install
the same packages from cached `.deb` files. A mirror that takes over a minute makes way for the next.

A pull request's `rust` runners skip the [test programs](testing.md#which-tests-to-run) that are the same as when
master's checks, or its own last ones, passed. Pushes to master run every test.

The `desktop` job covers `nori-desktop` and `nori-desktop-ui`. The `rust` job tests affected crates
in the rest of the workspace. Its runners split [test targets](testing.md#what-ci-runs) within
that workspace. The engine and library jobs each save their own compiled dependencies because
Cargo can resolve different features for different targets. Both can start from the integration
job's archive if their own is missing. Focused runs also use that archive.

The engine integration tests restore the FFmpeg samples. Only a full run can populate the fixture caches.
Each runner can save its small plugin archive on a PR. If the workspace lockfile changes,
the same runner can reuse the archive when the Rust version, plugin inputs and plugin
lockfile still match. The test host checks Wasmtime compatibility for each compiled copy.

The Rust, desktop and Windows jobs select tests by workspace package, binary and test name.
`cargo metadata --no-deps` lists those targets for nextest without unpacking other clients'
dependencies. Cargo still resolves and builds the dependencies of the selected crates.

Android and web share the Navidrome library generated by `tools/dev-server.sh`. A change to
that script invalidates the library. Only a cache miss requires FFmpeg to generate the songs.

The Android check has two jobs. `core` uploads the Kotlin bindings before compiling the native
library. `apk` prepares the Android image, compiles Kotlin and merges dex files while it waits for
the library. Once the APK is built, the emulator boots alongside the unit tests and APK upload.
Full release also overlaps Kotlin and Rust compilation. Use a perf or release build for playback
measurements.

After boot, CI installs the APK. The search check keeps one accessibility connection
open and clears the node cache before each action or screen read.
