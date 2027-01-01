# The iPhone client

The iPhone app (`iphone/`) is a SwiftUI client for iOS 18 and later. It calls `crates/ios` through a C
interface (`iphone/App/nori_ios.h` and `iphone/App/nori_iphone.h`) and drives `AURemoteIO` through
`iphone/Sound/NoriAudio.m`. People install it with AltStore, which signs it with their own Apple ID,
usually a free one.

This page holds what the app must do, how it compares with Android, and why it is built this way.

## Install it

Build the `.ipa` ([Building](building.md#build-the-iphone-app)), send it to the iPhone and open it in AltStore. AltStore signs it with your
Apple ID and installs it. With a free Apple ID:

- The app opens for seven days after each signing. AltStore refreshes it in the background while the iPhone can reach AltServer. nori shows
  a notice on Home for the last two days.
- Three sideloaded apps can be active at once, AltStore among them.
- nori takes two of the ten App IDs an account can register in seven days: the app and its extension.

An update keeps your profiles, settings and downloads. iOS moves the app's folder each time, so nothing may store a full path
into it (`Disk::here` in `crates/local` covers paths kept before).

## Requirements

Status: `built` (compiles), `simulator` (seen working on iOS 27.3 in the simulator), `device` (seen working on an iPhone).
Nothing has run on an iPhone yet.

| # | Requirement | Status |
|---|---|---|
| R1 | One command builds an `.ipa` without an Apple ID that AltStore can sign, and a simulator app | `ipa` built, simulator |
| R2 | Welcome, sign-in with every connection option, first-run questions | simulator; client certificates and proxies built |
| R3 | Home, Library, Search and every detail page, drawn from the core's pages | simulator |
| R4 | Full player: seek, repeat, shuffle, favorite, queue with undo, synced lyrics, sleep timer | simulator |
| R5 | Background audio, lock screen, Control Center, headset keys, interruptions, route changes | background audio and lock screen: simulator. The rest needs a phone |
| R6 | Downloads and offline mode | simulator |
| R7 | Every setting the core offers a phone, from `settings_pages`, and none that iOS can't honor | simulator |
| R8 | Equalizer, AutoEQ, per-output sound, AutoMix | simulator, on the one output it has |
| R9 | Profiles, groups, scrobbling accounts, encrypted backups | profiles, groups, making a backup: simulator; restoring one built; scrobbling accounts: simulator, against a stand-in for ListenBrainz |
| R10 | Pairing and sync, remote control, joining and hosting jams | simulator, against the terminal app |
| R11 | Plugins, interpreted: install, permissions, settings, providers | simulator: SoundCloud from the official repo. Signing in with a code: simulator, with the test plugin; no real account was signed in. What plugins add to nori's screens, including looping sleeves: simulator |
| R12 | Playlist editing, smart playlists, imports, radio, stats, history | playlists, smart playlists, stats, history, importing a file: simulator; saving an M3U, importing a Spotify link and playing a station built |
| R13 | Widgets, a Live Activity and Shortcuts in one extension, working after AltStore re-signs | widgets and Live Activity: simulator, the Lyrics widget without timed lyrics; Shortcuts built. The re-signed app group needs a phone |
| R14 | A notice before the 7-day signature runs out | simulator, with a stand-in provisioning profile |
| R15 | An AltStore source generated from the built app, with matching permissions | built and tested; not loaded into AltStore |
| R16 | Nori Seasons: seasons, four appearances, motion setting; VoiceOver and Dynamic Type | simulator; VoiceOver labels only read through the accessibility tree |
| R17 | English, Spanish, Polish, Simplified and Traditional Chinese | simulator |
| R18 | Updates offered from GitHub, a crash or a problem to report | the pages: simulator; an update found, and a crash offered, built |
| R19 | Shared behavior tested in Rust; other clients unchanged | workspace tests pass |
| R20 | A support card on Home after nori is signed again, until it is closed, in place of the queue left to continue (`crates/ios/src/phone/signed.rs`) | simulator, with a stand-in provisioning profile and history |

To check on a phone first: the widgets after AltStore signs them, sound during a call and after it, AirPods and CarPlay controls, a
downloads run with the screen off, and battery use over an hour of playback.

## Decisions

1. **The C interface.** `crates/ios` already covers paging, lyric timing, sync, audio render
   callbacks and sound with tests, while the UniFFI generator in this tree is patched for Kotlin over JNI.
   Pass a fieldless `Ask` by name through `nori_ios_phone_named`. For requests with fields,
   `nori_ios_phone` consumes an owned `NoriValue`. Use `takenValue` to read and release an owned result.
   A page callback borrows its result. Copy what Swift needs with `borrowedValue` before returning.
2. **iOS 18.** It covers iPhones from 2018 and gives interactive widgets and audio intents.
3. **nori's own chrome instead of Liquid Glass.** iOS supplies behavior: swiping back, the share sheet, haptics,
   Dynamic Type and the system volume. Pages change as Android's do (`Turns`), a finger carrying the way back.
   No page draws a back arrow, as on Android. Only steps inside a page or sheet do.
4. **Plugins run in Wasmtime's Pulley interpreter.** iOS refuses to run code compiled on the device.
5. **One extension** holds the widgets and the Live Activity, because each extension takes an App ID.
6. **The app group is looked up at runtime.** AltStore renames it for the account it signs with (`GlanceStore.names`).
   Without a group the app works, and only the widgets stay empty.
7. **The Live Activity is off by default** (`liveActivity`). iOS already shows the song on the Lock Screen and in the
   Dynamic Island.
8. **A widget's play and pause are separate views** (`.id(state.playing)`). iOS kept drawing the running progress bar and
   the old button when they were one.
9. **Android's motion, from the core's numbers.** Colors, timings, curves and gradient stops come from `nori_ios_stage` and
    `nori_ios_dress`, not from Swift. The player is drawn from one number, `PlayerSheet.progress`, which a drag sets and `Mover`
    carries on at the finger's speed. SwiftUI's own animations can't be caught halfway like that.
10. **Lyrics on the Home Screen are a timeline.** The app hands the Lyrics widget every line with its time, once per song,
    and iOS turns them over (`LyricsProvider`). Nothing wakes the app between lines, but iOS may show a line late.
11. **An update is another `.ipa`.** nori looks for a file with `iphone` in its name among a release's (`nori_core::update`)
    and hands it to AltStore or SideStore, or to Safari without them. It can't install one itself.
12. **CI and releases.** All of them build `nori-iphone-<version>.ipa` on Linux ([Mac builds](building.md#mac-builds)).
    `release.yml` also makes `altstore.json`.

## C interface and audio rules

- **Borrow pages for one callback.** Copy the fields into Swift before dispatching to the main thread.
  For an owned `NoriValue` result, use `takenValue` to release it after copying. Never release a child.
- **Audio.** Only `nori_ios_render` runs per audio buffer. It pulls samples and records timing without
  locks or allocations (tested in `crates/ios/src/output.rs`).
- **Memory ownership.** Release returned strings with `nori_ios_free`. Cover pixels stay valid until Swift
  calls `nori_ios_cover_release` on their owner.
- **Reports and blocking calls.** `nori_ios_on_report` runs on `nori-ios-out` (see `REPORT_` constants in
  `crates/ios/src/session.rs`). Call blocking network functions off the main thread; never hold a session
  lock across network I/O.
- **Keep C headers in sync by hand.** Match `NoriGrant` in `iphone/Sound/NoriAudio.h` with `AudioGrant` in
  `crates/ios/src/output.rs`, and keep `iphone/App/nori_ios.h` and `nori_iphone.h` aligned with `crates/ios`.
- **Fail cleanly on panic.** `nori_core::door::door` returns zero or `NULL`; use `door_or` when zero would
  signal success (`nori_ios_login`, `nori_ios_open`). Serialize session switches with `Turns` in `session.rs`.
- **AURemoteIO buffers and routes.** `IosOutput` uses the `playback` session category, requests 93 ms buffers
  (`DEEP_IO_MS`) and drops to 10 ms (`SHALLOW_IO_MS`) only while the equalizer/sound screen is open. It
  sends Float32 directly, pauses on headphone unplug, pauses/resumes through `Engine::focus` on interruptions,
  rebuilds the unit once on media services reset, and deactivates the session after 5 minutes paused.

## What an iPhone can't do here

| Feature | Why |
|---|---|
| CarPlay browsing | Needs an entitlement from Apple. The system's Now Playing screen works |
| Waking a paused phone for remote control | Needs push, which a free account can't sign |
| `https` links opening the app | Needs associated domains. `nori://` links work |
| Finding DLNA speakers | Needs the multicast entitlement |
| Plugins over USB and classic Bluetooth | iOS offers apps neither |
| Resuming when Bluetooth connects | iOS doesn't wake a suspended app for it |
| White clock over a pale cover | iOS picks the clock's color from what is behind it |
| Audio offload and guaranteed bit-perfect USB | iOS has no public interface for them |
