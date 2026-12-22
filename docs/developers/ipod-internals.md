# The iPod client

The iPod touch app runs on a jailbroken sixth-generation device with iOS 12.2 or later.
See [iPod touch](https://norifm.com/docs/clients/ipod/) for installation and playback.

Change screens, translations and iOS integration in Swift and UIKit (`ios/`).
The app calls a Rust static library (`crates/ios`) through a C interface. It shares the
`nori-host` session with desktop and terminal. On this hardware, prioritize uninterrupted
audio, then UI responsiveness, then battery life.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/ipod-layers-dark.svg">
  <img alt="The iPod client's layers" src="diagrams/ipod-layers.svg">
</picture>

## The device

The client is built for one model, and its limits shape most choices on this page.

- The model is `iPod7,1` (`N102AP`). iOS 12.5.8 is its last system. It is jailbroken with checkra1n,
  which is semi-tethered.
- The SoC is an Apple A8 with two cores at 1.1 GHz. The system holds most of its 1 GB of memory.
- The screen is 4 inches, 320 × 568 points at @2x. There are no haptics, Touch ID, cellular radio or GPS.
- Sound goes to a 3.5 mm jack, one mono speaker, or Bluetooth 4.1 (A2DP).
- From iOS 12.2, the Swift runtime is part of the system, so the app ships none.
- The jailbreak supplies AppSync Unified (it installs fake-signed apps), `uicache`, `uiopen` and dropbear
  SSH. The device has no `awk` or `pgrep`.

iOS 12 has UIKit with large titles, `UIViewPropertyAnimator`, `UIFontMetrics`, drag and drop and
`AVRoutePickerView`. It has no SwiftUI, SF Symbols, diffable data sources, context menus, system dark
mode or sheet presentation controller.

## The parts

Swift imports the C ABI, `ios/Sources/nori_ios.h`, as its bridging header. `crates/ios` implements it over
`nori-host`, which runs the engine and the core. Beside the library, `ios/Sound/NoriAudio.m` runs the
audio session and the audio unit, and it hands iOS's notifications to Rust.

### The Rust library

Use this map to find the relevant module in [`crates/ios/src/`](../../crates/ios/src).

| Task | Files and entry points |
| --- | --- |
| Read the version or release a string | `lib.rs` exports `nori_ios_version` and `nori_ios_free`. |
| Handle app lifecycle and memory warnings | `session.rs` owns the current `nori_host::Session`, playback controls and reports. |
| Render audio | `output.rs` implements `IosOutput`, the `Sink` interface and the render callback. |
| Load a page or fetch more rows | `pages.rs` handles `nori_ios_read`, covers, lyrics, settings, setup and EQ. `paging.rs` uses `paged::Paged` for `nori_ios_read_more`. |
| Edit playlists or start a sleep timer | `menu.rs` uses `menus::song_menu`. `import.rs` tracks file and Spotify matches with `m3u::ImportReview`. |
| Configure audio and lyrics | `sound.rs` uses `device_*` for output settings and AutoEQ. `lyrics.rs` exposes a `LyricClock` handle. |
| Choose colors | `theme.rs` resolves the theme and season in the local time zone and applies cover or mix colors. |
| Manage profiles | `account.rs` handles `WelcomeFlow`, sign-in, scrobbling, profile pictures (`nori_ios_profile_picture`) and group membership (`nori_ios_place_profile`, `nori_ios_profile_slot`). |
| Resume a queue, control a device or join a jam | `offer.rs` handles `offer::Offered` on Home, `remote.rs` coordinates discovery with Swift, and `jam.rs` manages guest sessions. |
| Show payment history | `support.rs` connects to the [support service](support.md). |
| Manage pairing, profile sync and nearby devices | `app.rs`, `sync.rs` and `Sync.swift` |

### The Swift app

These are the files of `ios/Sources/`:

- `AppDelegate.swift` opens the session off the main thread. It passes on background, foreground,
  memory warnings and `nori://jam` and `nori://share` links.
- `Bridge.swift` holds `Core`. It turns the library's reports into notifications on the main thread and
  sends page and cover requests.
- `Shell.swift` holds the tabs, the bottom chrome and the mini player. The pages each have their own
  file, such as `Home.swift`, `Pages.swift`, `Player.swift`, `Queue.swift` and `Settings.swift`.
- `Welcome.swift` holds the first run: the welcome while no profile is saved, then the questions over the
  app once the first one opens.
- `Devices.swift` holds the output picker, the devices sheet, joining a jam, Bonjour and the system
  volume.
- `Covers.swift` holds `CoverCache` and `CoverView`.
- `Design.swift`, `Theme.swift`, `Glyphs.swift` and `Iconoir.swift` hold the shapes, colors, fonts and
  drawn icons.
- `Say.swift` handles translations. `Fmt` formats times and sizes.

## How a page crosses the C ABI

Swift calls `extern "C"` functions in `crates/ios`. The project's UniFFI generator targets
Kotlin, and the audio unit needs a direct render callback. The C functions take no session
handle. Instead, `session.rs` stores the current session in a process-wide slot.

Follow an album request from the screen to the library, then back to the player.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/ipod-album-dark.svg">
  <img alt="Opening an album page and playing a song on the iPod" src="diagrams/ipod-album.svg">
</picture>

The library delivers the album on a background thread. `Bridge.swift` dispatches the result
to the main thread. Rust keeps the songs under the request token. To play, enqueue or
download a track, Swift passes that token and the track index back to Rust. This avoids
sending the whole song list across the interface again.

## Rules that hold

- Return each page as JSON in one callback. Only `nori_ios_render` handles individual audio
  buffers. It pulls samples and records timing without locks or allocations. A test counts
  allocations on this path.
- Release returned strings with `nori_ios_free`. Cover pixels remain valid until Swift calls
  `nori_ios_cover_release` on their owner.
- Register a report callback with `nori_ios_on_report`. It runs on `nori-ios-out`. See the
  `REPORT_` constants in `session.rs` for the report types.
- Call blocking network functions off the main thread. The header marks these functions.
  Avoid holding a session lock across network I/O. Tests keep a server request pending and
  check that `nori_ios_now` still responds.
- Keep the C header in sync with Rust by hand. Check that `NoriGrant` in `ios/Sound/NoriAudio.h`
  matches `AudioGrant` in `output.rs`.
- Return a failure on panic. `nori_core::door::door` returns zero or NULL. If that would signal
  success, use `door_or` to specify an error value, as in `nori_ios_login` and `nori_ios_open`.
- Serialize session changes with `Turns` in `session.rs`. Close the old session and open the
  next in one turn so they can't share the same database and output simultaneously.

## Where to change things

Implement shared behavior in the core or `nori-host`. Expose it through an `extern "C"`
function in the relevant `crates/ios` module, declare the same signature in
`ios/Sources/nori_ios.h` and call it from Swift.

Add labels in `Say.swift`. For icons, regenerate `Iconoir.swift` with `tools/glyphs.py`.

## Sound

iOS wakes an app thread for every audio buffer. To minimize wakeups, `IosOutput`
([output.rs](../../crates/ios/src/output.rs)) requests the longest practical buffer and
drives AURemoteIO through [NoriAudio.m](../../ios/Sound/NoriAudio.m).

### How the output is set up

- Use the `playback` session category and request the song’s sample rate. AURemoteIO
  converts from the Rust input rate to the hardware rate when they differ.
- Request 93 ms buffers (`DEEP_IO_MS`), about 11 callbacks per second. While the sound
  controls are visible, `nori_ios_sound_page` selects `shallow` mode. Its 10 ms request
  (`SHALLOW_IO_MS`) makes equalizer adjustments audible sooner.
- iOS can apply a rate change after startup. Rebuild the unit when its output format
  changes, keeping the input rate fixed.
- The unit accepts Float32 (`takes_float`). High quality output keeps samples in floating
  point from the decoder through the output and skips dithering.

### Timing and fades

For `latency_us`, add the route’s `outputLatency` to the render timestamp’s host time.
On Bluetooth, `mixed_us` measures the route latency.

The callback reads from the ring on every render. The ring applies fades per sample and
wakes the engine when a read crosses the low watermark.

### Routes, interruptions and failures

The Objective-C shim forwards events to Rust.

| Event | Expected behavior |
|---|---|
| Output changes | Classify the port as Speaker, Wired, Bluetooth (with name) or Other. Update the sound profile and AutoEQ offer. |
| Headphones disconnect | Pause playback. |
| iOS interrupts playback | `session::audio_changed` calls `Engine::focus`. Resume only if the interruption paused playback and iOS allows it. |
| Media services reset | Rebuild the unit once. Report a second failure to the engine through `failed`. |

Pausing stops the unit immediately. After five minutes paused, the engine releases the
output and deactivates the session so iOS can suspend the app.

### Volume and the lock screen

iOS keeps the volume, and nori does not scale samples for it. Swift observes the system volume
(`outputVolume`) and passes it to `nori_ios_volume`, so other devices see it. A volume set from another
device moves the system volume through a hidden `MPVolumeView` (`SystemVolume` in `Devices.swift`).

`NowPlaying` in `Player.swift` registers `MPRemoteCommandCenter`, whose commands come from the EarPods
remote, the lock screen, Control Center and Bluetooth. Each one goes to `nori_ios_media_key`, which calls
the session's `media_key`. `MPNowPlayingInfoCenter` updates on each change, never on a timer.

## The interface

Follow [Nori Seasons](design.md) for shared controls. The iPod layout and update schedule
reflect the device’s screen size and battery constraints.

- `ShellController` gives Home, Library, Settings and Search separate navigation stacks.
  Hide Settings when the active profile has no settings groups.
- Draw the mini player and tabs inside one outlined pill without blur. Omit the mini
  player progress bar to avoid periodic updates.
- Update elapsed time twice a second only while the player card is visible, the app is
  active and music is playing. Clearing the queue must stop the timer.
- Drive lyrics with `LyricClock`. Use a display link during word fills and a one-shot timer
  between lines. Stop both while paused, buffering or hidden.
- `SettingsGroup` selects rows from `nori_ios_settings` and writes changes with `nori_ios_set`.
  Omit metered network, offload, bit-perfect and USB controls.
- `Theme.swift` uses `nori_ios_look`. Rebuild views on theme or season changes and when the
  app returns to the foreground on a different day.
- Scale Inter and Literata page titles with `UIFontMetrics`. Label icon buttons, rows and
  custom-drawn lyric lines for VoiceOver. Animate layer properties with Core Animation
  and skip fades and slides when Reduce Motion is on.

**First launch.** Until a profile exists, Swift holds a `WelcomeFlow` handle
(`nori_ios_welcome_*`). Offer the core's supported profile types, excluding plugins and
backup restore. **Continue** opens the selected form.

After sign-in, `nori_ios_setup` shows transition, appearance and season choices. The
transition preview slides two fixed covers together and crossfades them through a gradient
mask. Rust decodes the WebP images (`nori_ios_setup_cover`). Reuse the Settings controls
and preserve the current setup step when a theme change rebuilds the interface.

### Covers

Swift asks for a cover at the view's pixel size. The library hands it over as RGBA, which becomes a
`CGImage` without a copy. `CoverCache` holds up to 16 MB of decoded covers. While a size loads, it
shows the sharpest picture already decoded. When a song starts, the library warms the covers of its
neighbors in the queue into the disk cache.

## Remote control and jams

Remote control runs only while the `remoteControl` setting is on. The session's remote reaches the
devices paired with the iPod through their group's room on the sync server (see `sync.md`). It also
serves the LAN door, as on the desktop. Swift does the Bonjour part: `Devices.swift` announces the door, and it
looks for the group's other devices while the core asks (`nori_ios_on_bonjour`). When the app is paused
in the background, iOS suspends it, and its door stops with it.

Pairing and profile sync have their own pages in `Sync.swift`: Your devices and Pair a device. They read
`nori_ios_sync_state` again on each `NORI_REPORT_SYNC`.

The iPod joins a jam only as a guest, from a pasted invite link or a `nori://jam` link. A guest profile
opens in place of your own (`nori_host::jam_joined`), and it follows `ProfileRules` (`nori_ios_rules`).

A link to a song, album or playlist reaches the app only as `nori://share`. The app claims no web
addresses, so an `https://.../share` link opens its page in Safari, and **Open in nori** there
hands it over. Safari reports an unknown address when no app takes a `nori://` link, so the page never
tries by itself on iOS.

## Memory, storage and network

- `MEMORY_MB` in `session.rs` is 96, so `load_control` lets the engine hold 24 MB of audio ahead.
- A memory warning empties `CoverCache` and the core's decoded covers (`nori_ios_memory_warning`). Swift
  keeps no pages: it reads, draws and drops them.
- The data lives in `Library/Application Support/nori/`, excluded from backups. It holds `nori.db`, the
  stream cache and downloads, `covers/` and `nori.log`.
- The app runs from `/Applications` as `mobile`, so the full data path is
  `/var/mobile/Library/Application Support/nori`.
- The `cache_mb` setting caps the stream cache. Downloads have no cap. Both use the core's eviction order.
- The iPod has no cellular radio, so the network is always unmetered.
- When the app enters the background, `nori_ios_background` saves the queue (`QueueMoment::Closing`).
  Downloads and AutoMix measuring run only while the app is open or playing. The Downloads page says so.

## What the iPod client does not have

- **Plugins.** The library builds `nori-core` and `nori-host` without default features, so it has no
  plugin host. It plays local files and Subsonic streams. YouTube Music and SoundCloud require plugins.
- **Better beat detection.** The `neural-beats` feature is not built for this device.
- **Hosting a jam.** The iPod can only join one.
- **Background downloads.** Nothing downloads while the app is suspended. There is no `NSURLSession`
  background session.
- **Offload.** The library has no `OffloadOutput`, so nori decodes every song itself.
- **nori's Motion setting.** The iPod follows the system's Reduce Motion, not the `motion` setting.
- **The core's settings pages.** Swift picks its own rows (`SettingsGroup`, `Say.settings`) instead of
  reading `settings_pages`. `SettingsClient` has no iPod variant, so mirror a change to the shared sections,
  their order or which rows dim there by hand.
- **The perf recorder.** iOS gives no per-thread count of context switches. The bench reads the app's CPU
  and memory from outside.
- **Formatting tests.** `Fmt` has no shared test vectors with Android's `Fmt.kt`. For localized
  strings, see [Translations](translations.md).

## Build and install the app

Everything builds in Docker (`tools/ios-build/Dockerfile`), on Linux or a Mac, with no Xcode. The image
has swift.org's Swift and clang, lld's Mach-O linker, Rust with the `aarch64-apple-ios` target, sccache
and Procursus' `ldid`.

You need:

- Docker. On a Mac, use Docker Desktop, or `brew install colima docker`.
- For installing and running: `sshpass`, `nc`, and libimobiledevice (`iproxy`, `idevice_id`).
- The iPod on USB, with checkra1n's dropbear running.

Run the script with the steps you want:

```sh
tools/ipod.sh                 # build; with an iPod on USB, also install and run
tools/ipod.sh build           # build/ios/nori.app and build/ios/nori-ipod-<version>.ipa
tools/ipod.sh install run     # only those steps
```

`install` copies the app to `/Applications/nori.app` over SSH and runs `uicache --path … --respring`.
`run` opens it with `uiopen -b dev.nori.music`, then prints the process and the data directory.

The script reaches the iPod over USB. `iproxy` forwards port 2244 (`NORI_IPOD_PORT`) to dropbear's port
44. It uses password authentication (`NORI_IPOD_PASSWORD`, default `alpine`), because this dropbear
stalls after it accepts a key.

When `NORI_SUPPORT_URL` and `NORI_STRIPE_KEY` are set, they go into the build, and it has a Support page.
A release carries the `.ipa`: the release workflow's `ipod` job runs `tools/ipod.sh build`.
`tools/release.sh` also builds it beside the APK, unless you pass `--no-ipod`.

### What the build does

`tools/ios-build/build.sh` runs inside the container. There is no Xcode project. It downloads theos'
iPhoneOS 16.5 SDK and parts of swift.org's macOS toolchain once, and checks the SDK's SHA-256. It builds
`libnori_ios.a` with Cargo (`--profile dist --target aarch64-apple-ios`, deployment target 12.2). It
compiles `NoriAudio.m` with one `clang` call. One `swiftc` call (`-O -wmo`) compiles the app and links
it through lld. It signs the executable with `ldid -S` and `ios/entitlements.plist`, then zips
`Payload/nori.app` as the `.ipa`.

The downloads, Cargo's home and Cargo's target directory stay in the Docker volume `nori-ios-cache`. They
cannot live in a folder that Docker shares from a Mac. The SDK is an archive of symlinks that cannot be
unpacked there, and rustc dies with SIGBUS on mapped files there.

The launch screen is a plain image (`UILaunchImages`), so the build needs no Interface Builder tools.
Linux's Swift resource directory has its own `Dispatch` module, which clashes with the SDK's. So the build
assembles a resource directory from Linux's `shims` and `clang` and the iOS parts.

### Toolchain problems the build works around

- **The linker.** Binaries from Xcode 26's linker crash on iOS 12.5. lld writes the classic load commands:
  dyld info, no chained fixups.
- **The Swift optimizer.** swift.org's compiler moves the release of the empty array's storage above its
  retains. Only immortal storage survives that, and iOS 12's runtime has none, so the app aborts in malloc
  after launch. The build turns off the `retain-sinking` and `release-hoisting` passes
  (`-sil-disable-pass`). To check another toolchain, run `otool -tV -p '_$s4nori4CoreCACycfc'`. No
  `swift_release` may follow the `dictionaryLiteral` calls.
- **System-app entitlements.** launchd never starts an app in `/Applications` without
  `platform-application` and `com.apple.private.security.no-container`. It writes no crash report, and
  `uiopen` returns 0 all the same. `ios/entitlements.plist` carries both, as Zebra and Filza do, plus
  `skip-library-validation` and `get-task-allow`.
- **macOS tar.** It adds AppleDouble `._` files unless `COPYFILE_DISABLE=1` is set. `install` sets it.

### Debugging on the device

No Xcode debugger attaches to iOS 12. Read the core's log, `nori.log` in the data directory, over SSH.
Crash reports are in `/var/mobile/Library/Logs/CrashReporter/`. Symbolicate them with `atos` against the
unstripped executable.

## Testing and measuring

`cargo test -p nori-ios` tests the output on a simulated sink and the session on `WavOutput`. It also
tests the C functions that return screen data. `tools/check.sh ipod` runs Clippy on the crate alone, without the desktop parts that a
workspace build gives `nori-host`. [Testing](testing.md) lists what only the device can show.

`tools/ipod-bench.sh nori|music` measures battery and CPU while a playlist plays with the screen off.
Run it once for nori and once for Apple's Music app, on the same downloaded songs.

1. Set `NORI_IPOD_HOST` to the iPod's Wi-Fi address. The bench uses Wi-Fi, because USB charges the
   battery.
2. Unplug the iPod.
3. Start the playlist in the app you measure, then lock the screen.
4. Run `tools/ipod-bench.sh nori` or `tools/ipod-bench.sh music`.

   The script samples the battery and the app's memory every 30 seconds for 30 minutes. It writes a CSV
   to `build/` and prints the mean current, the app's CPU share and its memory.

   If the app restarts during the run, the script stops. Start it again.

Change the length with `--minutes N` and the interval with `--every S`. `--plugged` samples on external
power, which checks the script but measures nothing.
