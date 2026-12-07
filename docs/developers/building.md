# Building

This page shows how to build each nori client from source, and the release, nightly and perf builds.
Run every command from the repository's root. To run the tests, see [Testing](testing.md).

## Prerequisites

Every build needs these tools:

- Rust stable, installed with rustup.
- sccache 0.21 or newer: `cargo install --locked sccache` (distro packages may be older, and older
  versions cache nothing across worktrees). `.cargo/config.toml` sends every compile through it by way of
  `tools/sccache.sh`, which runs the compiler directly when sccache is not on the `PATH`. Windows cannot
  run that script: set `RUSTC_WRAPPER=sccache` there, or `RUSTC_WRAPPER=` (empty) to build without
  sccache, as CI does.
- FFmpeg 8 or newer on the `PATH`, for the Rust tests and the local server.

Each client needs more. Install only what you build:

| Client | You also need |
| --- | --- |
| Android | The Android SDK and NDK, a JDK 17 or newer, `cargo-ndk`, the Rust Android targets |
| Desktop and terminal, macOS | Xcode's command line tools |
| Desktop and terminal, Windows | The MSVC build tools (Visual Studio's C++ workload) |
| Desktop and terminal, Linux | The packages below |
| Linux release packages | Docker |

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

Optional tools: `cargo-nextest` for `tools/check.sh`, and `bazelisk` for the Bazel backend. On a
Mac, `brew install cargo-nextest bazelisk` installs both.

### Never use more than four jobs

The build machine runs out of memory above four parallel jobs. `.cargo/config.toml` sets `jobs = 4`, and
`gradle.properties` sets four Gradle workers. When you pass `-j` yourself, pass `-j4` or less.

## Build and test the Rust workspace

```sh
cargo build -j4 --workspace
cargo test -j4 --workspace            # every Rust test
cargo test -j4 -p nori-player         # one crate
```

The plugin host's tests build a plugin to WebAssembly. Add its target once:
`rustup target add wasm32-wasip2`. Without it, a test fails with "the fixture builds (rustup target add
wasm32-wasip2)".

### Cargo profiles

The workspace defines these profiles in `Cargo.toml`:

| Profile | Used by | What it is |
| --- | --- | --- |
| `dev` | `cargo build`, `cargo test`, `cargo clippy` | No debug info or incremental cache, targeted `-O2`/`-O3` on audio, DSP, codecs, image, crypto, and Slint rendering crates |
| `android-dev` | Debug APKs | Inherits `dev` with `nori-android` at `-O0` so debug APKs compile and link quickly while audio and codecs stay optimized |
| `release` | `cargo run --release` | Optimized and incremental, so an edit rebuilds in seconds |
| `profiling` | `tools/flame.py` | `release` with line tables, so stacks have names |
| `dist` | Release, perf and nightly APKs, desktop packages | Fat LTO, one codegen unit, stripped |

`dev` is not incremental, so sccache can keep its crates and `target/` stays small, and an edit recompiles
the whole crate it touches (`nori-core`, `-engine`, `-player`, `-desktop` and `-cli` each have 30,000 or
more lines). For a long edit loop in one checkout, set `CARGO_INCREMENTAL=1` in the shell: Cargo then
rebuilds only what an edit changed in the workspace's own crates, never in dependencies. The cost is that
sccache cannot keep those crates and `target/debug/incremental` grows, so delete it or switch the variable
off before a run that needs the shared cache (a fresh worktree). Changing the variable rebuilds the
workspace crates once.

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
elsewhere), with the `android-dev` Cargo profile, and the APK lists only that ABI: a phone of another
architecture refuses it at install. For a phone, build with `-PrustTargets=arm64-v8a`, or deploy from
Android Studio, which sends the device's ABI. To build through the shared queue instead, run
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
| `-PrustTargets=arm64-v8a` | Depends on the build type | The ABIs the Rust core is built for and the APK holds, comma-separated |
| `-PrustProfile=dist` | Depends on the build type | The Cargo profile of the native library |
| `-PrustFeatures=` | `neural-beats` | The core's Cargo features, empty to leave out the beat model |
| `-PrustJniLibs=<dir>` | None | Uses a core already built, one folder per ABI, and skips Cargo |
| `-PpretendVersion=0.3.9` | None | Builds the app as an older version, to test the updater |

The ABIs come from one list, decided in the root `build.gradle.kts`: `-PrustTargets`, else the first ABI Android Studio sends when it deploys to a device, else `arm64-v8a` for a release, perf, nightly or F-Droid build, else the host's emulator ABI. The core and the APK both use it, so every ABI in an APK holds the core. A debug build defaults to the host's emulator ABI and the `android-dev` profile, and leaves `BuildConfig.GIT_SHA` empty so moving `HEAD` does not invalidate Gradle's Kotlin compile or configuration caches. Release, perf and nightly builds default to `arm64-v8a`, the `dist` profile, and the current commit SHA.

Gradle caches the native library and the generated bindings. The native inputs are `nativeCrates` and the binding inputs are `bindingCrates` in `android/core/build.gradle.kts` (checked by nori-testdir's `android_native_crates_cover_all_android_dependencies` test): add a crate there when `nori-android` depends on it or exports its FFI interface.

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
./gradlew :app:assembleFdroid -PrustTargets=arm64-v8a,armeabi-v7a,x86_64
```

F-Droid ships the release's own signed APK only if its build from the tag gives the same bytes, so
updates from GitHub and from F-Droid keep one signature. Changing the application id would break updates
for everyone who has the app.

The desktop and terminal clients find a store install on their own (`nori_host::store_build`: `FLATPAK_ID`
set, or the binary under `/nix/store`) and check for no updates there either.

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
cargo run -j4 --release -p nori-desktop
```

This covers Windows, macOS and Linux. On Linux, install the packages in [Prerequisites](#prerequisites)
first.

## Build the terminal app

```sh
cargo run -j4 --release -p nori-cli
```

On a machine without a desktop, build it with `--no-default-features`. That leaves out the
`sign-in-window` feature, so signing in to a provider takes pasted cookies.

The terminal app keeps its data in `nori-terminal`, beside the desktop app's `nori`: under
`$XDG_DATA_HOME` if it is set, on Windows too; else `~/.local/share`, or `%LOCALAPPDATA%` on Windows.
`--data DIR` names another folder, `--script` runs included. One app runs on a folder at a time. Up to
1.3.0 the terminal used `nori` too; it now starts in its own folder, empty.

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

Heavy commands go through one machine-wide queue, so worktrees and agents take turns. It has two build
slots: the second opens only while 12 GB is available (`NORI_BUILD_SECOND_SLOT_GIB` changes that), since
a build at four jobs peaks near 10 GB.

A Cargo command on at most three named packages (`-p` or `--package`, without `--workspace` or
`--all`) that gets neither slot can take a third, small one. It opens only while 6 GB is available
(`NORI_BUILD_SMALL_SLOT_GIB` changes that), and the command builds with at most two jobs, even if it
asks for more.

The queued commands are:

| Command | Runs |
| --- | --- |
| `tools/check.sh` | The checks for each commit: tests of what changed |
| `tools/check.sh land` | The checks for a batch of commits, before it is pushed |
| `tools/check.sh android [GRADLE OPTIONS]` | `./gradlew :app:assembleDebug` |
| `tools/check.sh bazel <command> [...]` | A Bazel command |
| `python3 tools/with-resource.py build <command>` | Any other command |

Both checks look at what differs from where `HEAD` left `origin/master`, untracked files included, and
`tools/affected.py` picks the crates. A crate is touched when a file in it, or one it reads from outside,
changed. A change reaches the touched crates and every crate that depends on them. A change to
`Cargo.*`, `vendor/`, `wit/`, `.cargo/` or `.config/`, or to 300 files or more, takes the whole
workspace. `nori-testdir`'s tests always run. A change to a `tools/*.py` file also runs the tooling's
tests, `tools/test-*.py`, in both checks.

Run `tools/check.sh` with each commit. It runs these:

1. The tests of the touched crates.
2. `./gradlew :app:compileDebugKotlin -PrustTargets=arm64-v8a`, when the change is in `android/`,
   `crates/android/`, `crates/uniffi-bindgen/`, a Kotlin file, the Gradle build, or a Rust file with
   uniffi exports, before or after the change, since the Kotlin bindings are made from those.

Run `tools/check.sh land` once per batch: on master, after the finished branches are rebased onto it,
before you push. It runs these:

1. Clippy, with warnings as errors, on every target of the crates the batch reaches. This compiles
   every dependent without linking it, which is why it runs once per batch and not with each commit.
2. The tests of every crate the batch reaches.
3. When the batch reaches `nori-android`, `android/`, `crates/uniffi-bindgen/` or the Gradle build,
   `./gradlew :app:assembleDebug` for the host's emulator ABI.
4. After that build, the [smoke check](testing.md) against the local server. It installs the APK on an
   attached device from `NORI_E2E_DEVICES` (without it, `ANDROID_SERIAL` or `emulator-5554`). With none
   attached, it prints `SKIPPED the smoke check` and the reason, and the command still succeeds.

The tests compile holding the `build` lock and run holding only the `test` lock, with four build jobs
and four test threads.

### Worktrees and disk space

Each worktree builds in its own `target/` and Gradle `build/`, so builds in two worktrees neither
overwrite each other's binaries nor wait on one Cargo lock. A build and a test run take different
queue locks, so one worktree tests while another compiles.

sccache gets every worktree's root (`git worktree list`) as `SCCACHE_BASEDIRS`. That makes the cache key
independent of the worktree, so another worktree hits on workspace crates as well as dependencies. The
server reads the list when it starts, and any compile can start it: a queued build, rust-analyzer or a
plain `cargo` run. So `tools/sccache.sh`, the rustc wrapper, sets the list for every compile. It reads
it from a file beside the queue's locks, in the temporary directory, which `tools/with-resource.py`
rewrites on each queued build; without the file, the wrapper asks git and writes it. A queued build stops
a server running with another list, as after you add a worktree, and the next compile starts it again.
This needs sccache 0.21; with an older one workspace crates miss. Tests, binaries, build scripts,
proc-macros and links are never cached.

`rust-analyzer.toml` keeps rust-analyzer light, since it runs outside the queue (an editor's, or an
agent tool's): its own build directory, so it never holds the worktree's build lock; two jobs;
no check on save. It keeps sccache, so its first check of a fresh worktree is mostly cache hits.

The worktrees share these caches:

- sccache keeps compiled crates, up to 30 GB (`SCCACHE_CACHE_SIZE` in `.cargo/config.toml`). That
  variable is read when the server starts, and a server started without it (another project's build)
  uses the size in `~/.config/sccache/config` and evicts down to it. Set `size = 32212254720` there too.
  `sccache --show-stats` shows the limit the running server holds.
- Gradle's build cache (`~/.gradle/caches`) keeps the native library, the bindings and the Kotlin
  classes. A changed `Cargo.toml` or `Cargo.lock` misses it.
- Bazel's disk cache is `~/.cache/nori/bazel`.

The main checkout's `target/` only grows. `cargo clean` or `cargo sweep --time 14` (from
`cargo install cargo-sweep`) gives the space back. The largest part is often `target/debug/incremental`,
which you can delete.

To time a development command on macOS, run it through `tools/measure-dev.py`. It writes the wall time
and the CPU and memory of the command, the compiler, the JVM and the emulator to
`build/development-timings/<name>/`:

```sh
python3 tools/measure-dev.py --name rust-edit tools/check.sh android
```

## Native builds with Bazel (optional)

Bazel is an optional backend for cached native builds and tests across worktrees. Cargo manifests and
`Cargo.lock` stay the source of truth. APKs, release packages and device checks keep their
own tools.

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
- Bazel caches a passing test and does not run it again. To run it anyway, add `--nocache_test_results`:
  `tools/check.sh bazel test //crates/... --nocache_test_results`.

## Draw the diagrams

The developer docs' diagrams are `docs/developers/diagrams/*.d2`. After you change one, draw its SVGs
with Node.js and npm, then check that every committed SVG matches its source:

```sh
(cd tools/diagrams && npm ci && npm run draw)
(cd tools/diagrams && npm run check)
```

## Make a release

`tools/release.sh` builds and publishes a release from this machine. It builds the signed APKs, and the
macOS and Linux desktop and terminal packages for both architectures. Publishing needs GitHub CLI
authentication and a clean tree. It does not build Windows.

```sh
tools/release.sh                                                       # guided: asks the version, then does every step
tools/with-resource.py build tools/release.sh --build                  # build and check everything, publish nothing
tools/with-resource.py build tools/release.sh --publish --beta --live  # publish the source's version as a public beta
```

The guided release can also push the release commit and leave the build to the Full release workflow
(`release.yml`), which builds Windows too.

| Option | Effect |
| --- | --- |
| `--build` | Builds into `build/release-<version>/`, and publishes nothing |
| `--publish` | Builds and publishes without questions, as a draft unless `--live` |
| `--live` | With `--publish`, publishes the release instead of a draft |
| `--beta` | Makes a GitHub prerelease, offered only to users with beta updates on |
| `--from DIR` | Verifies and publishes artifacts that release workers built |
| `--abi arm64-v8a` | Builds the APK for one ABI only |
| `--jni-libs DIR` | Builds the APK around a core already built, in `DIR/<abi>/` |
| `--no-test` | Skips the tests |
| `--no-hosts` | Skips the desktop and terminal packages |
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
- Windows (x86-64): a zip per client, unsigned. Only CI's release and nightly runs build it.

On Linux, install Docker's binfmt handlers once:
`docker run --privileged --rm tonistiigi/binfmt --install arm64,amd64`. A Linux host builds the Mac
packages in Docker but cannot run them, so it checks only their signatures and the DMG's contents.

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

Put the APKs and every desktop package with its checksum manifest in one folder, and keep the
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

The guided `tools/release.sh` syncs the metainfo and regenerates `cargo-sources.json` for a stable
release. The release workflow builds the commit it is given and can't change it, so its first job
(`tools/release.sh --check-notes`) stops a stable release whose Flatpak files don't match
`CHANGELOG.md` and `Cargo.lock`.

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
- `devShells.<system>.default`: provides the Rust toolchain and Linux desktop libraries for local builds.

```sh
nix run github:norifm/nori                       # run the desktop app
nix run github:norifm/nori#nori-cli              # run the terminal app
nix build .#nori-desktop .#nori-cli              # build both packages locally
nix develop                                      # enter the development shell
nix flake check                                  # build and run install checks
```

Both packages read the workspace version directly from `Cargo.toml` and crates.io dependencies from `Cargo.lock`.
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
| Checks (`checks.yml`) | Every push, any branch | Clippy, tests, the Kotlin compile |
| Full release (`release.yml`) | By hand | Every platform from a chosen revision, published or as an artifact |
| Nightly (`nightly.yml`) | 02:00 UTC, when master moved | Replaces the `nightly` prerelease with new builds |
| Desktop and CLI release (`host-release.yml`) | By hand, or from another workflow | The desktop and terminal packages |
| macOS rendering checks (`macos-render.yml`) | By hand | The desktop's Metal pixel tests, on a Mac runner |
| Nix (`nix.yml`) | Pushes that touch `flake.nix`, `flake.lock` or `packaging/nix/` | `nix flake check`: builds both flake packages |
| Caches (`caches.yml`) | After the others, and daily | Deletes caches no job restores |
| Backfill Linux bundles, Backfill macOS disk images | By hand | Adds bundles or DMGs to an older release |

Checks runs only the jobs a push can affect. [Testing](testing.md) says how it picks the Rust tests.

The Full release workflow takes a `source` revision. With `publish` on, it creates the GitHub release,
and `draft` off makes it public. Signing needs the secrets `NORI_RELEASE_KEYSTORE_BASE64` and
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

The workflows cache Rust dependencies and workspace crates (`Swatinem/rust-cache` with
`cache-workspace-crates: true`, one key per job and platform), Gradle and npm. `tools/ci-mtime.py`
records tracked file git blob SHAs and mtimes beside each cache so unchanged workspace crates stay
fresh across checkouts while any changed file rebuilds. Only master (and `candidate/*`) saves caches
(including `rust-fixtures`, `plugin-fixture` and `dev-music`), and every branch reads them, so
branch pushes do not evict caches from GitHub's 10 GB. The release link (fat LTO) is never cached.
`caches.yml` deletes a replaced cache, and a branch's caches a day after their last use.

The `rust` job builds and tests every workspace crate except `nori-desktop` and `nori-desktop-ui`,
which build and test in parallel in the `desktop` job whenever a change reaches `nori-desktop`. Both
keep their workspace build set fixed so dependency features match the cache master saved, while `rust`
runs only the affected crates' tests (`tools/affected.py --tests`).
