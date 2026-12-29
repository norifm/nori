<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/nori-wordmark-dark.svg">
    <img src="docs/brand/nori-wordmark-light.svg" alt="nori" width="260">
  </picture>
</p>

<p align="center">
  nori plays music from your files, Jellyfin, Navidrome, other Subsonic servers, and plugins such as
  YouTube Music and SoundCloud. Use it on Android, Android TV, iPhone, Windows, macOS, Linux,
  the web or the terminal.
</p>

<p align="center">
  <a href="https://github.com/norifm/nori/releases/latest"><img alt="latest release" src="https://img.shields.io/github/v/release/norifm/nori?style=flat-square&label=release&color=b64d1d"></a>
  <img alt="Android · Android TV · iPhone · Windows · macOS · Linux · terminal" src="https://img.shields.io/badge/Android%20%C2%B7%20Android%20TV%20%C2%B7%20iPhone%20%C2%B7%20Windows%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20terminal-555?style=flat-square">
  <a href="LICENSE"><img alt="AGPL-3.0-or-later" src="https://img.shields.io/badge/license-AGPL--3.0--or--later-555?style=flat-square"></a>
</p>

<p align="center">
  <img src="docs/screenshots/rainbow-goblins-album-page.png" width="260" alt="Track list for The Rainbow Goblins on Android">&nbsp;
  <img src="docs/screenshots/rainbow-goblins-full-player.png" width="260" alt="Android player showing Seven Goblins and the Favorite button">
</p>

## What it does

[Open a folder of music](https://nori.fm/docs/start/local-files/) or
[connect your server](https://nori.fm/docs/start/connect-a-server/). You don't need a nori
account. nori is free and has no analytics.

- Play an album gaplessly or let AutoMix match the beats between songs.
- Save equalizer settings for each output, or start with an AutoEQ preset for your headphones.
- Follow along with lyrics from your server or online sources, word by word. Nori listens to the song for the times a source leaves out.
- Download music for offline listening. On Android, compatible tracks can play through the phone's
  audio chip while the CPU sleeps.
- Control playback from another device or invite friends to a jam with a link or QR code.
- Add music services and headphone controls with [plugins](https://nori.fm/docs/plugins/).
  Each profile can scrobble to ListenBrainz, Libre.fm or Last.fm.

## Install

The [download page](https://nori.fm/#download) suggests a package for your device.
You can also [open the web player](https://app.nori.fm/) in your browser.
For other builds, see the [latest release](https://github.com/norifm/nori/releases/latest).

| Platform | Requires | File |
|---|---|---|
| Android phones and Android TV | Android 8.0 or later | `nori-music-<version>-arm64-v8a.apk` |
| Windows | x86-64 | `nori-desktop-<version>-windows-x86_64-setup.exe` installs nori for your account and adds it to Start. Choose the desktop ZIP for a portable copy or the CLI ZIP for the terminal. |
| macOS and Linux | x86-64 or ARM64 | `.dmg`, `.deb`, AppImage, Flatpak or an archive |
| iPhone | iOS 18.0 or later (AltStore / SideStore) | `nori-iphone-<version>.ipa` |
| Web (Docker) | Docker, modern browser | `ghcr.io/norifm/nori-web:latest` |

On Android, take `armeabi-v7a` for 32-bit phones and TV boxes, and `x86_64` for emulators and
Chromebooks. The [install guide](https://nori.fm/docs/start/install/#windows-macos-and-linux) covers
the desktop and terminal packages, [the iPhone guide](https://nori.fm/docs/clients/iphone/) covers sideloading
with AltStore, and the [web guide](https://nori.fm/docs/clients/web/) covers self-hosting the web
client with Docker. The legacy iPod touch app stopped at [v1.3.7](https://github.com/norifm/nori/releases/tag/v1.3.7),
where its last `.ipa` remains available.

### Moving from the old Linux Flatpak

If you installed `com.norifm.nori`, quit both the desktop and terminal players, including the tray
icon. Install `fm.nori.nori` and **before opening it** save [migrate-flatpak.py](tools/migrate-flatpak.py)
and run `python3 migrate-flatpak.py` from its folder as your regular user. It copies both profiles,
including offline music, so allow room for a second copy. It leaves the old files intact and refuses
to overwrite existing data. The other Linux packages keep using their usual folders.

Open the new player with `flatpak run fm.nori.nori`. Check your profiles and downloads before
uninstalling the old app. Use only the new copy from now on, as both copies share a device identity.
Grant access to external folders again if prompted and reapply any Flatpak overrides to the new ID.

## Build

The apps share a Rust core. Install the [prerequisites for your platform](docs/developers/building.md#prerequisites),
then run the command for your client from the repository root.

```sh
cargo run --release -p nori-desktop               # desktop
cargo run --release -p nori-cli                   # terminal
tools/check.sh android -PrustTargets=arm64-v8a    # debug Android APK
```

### Try the Android app

`nix develop .#android` has the SDK, the NDK, the emulator and the rest; without Nix, install the
[Android prerequisites](docs/developers/building.md#prerequisites). This runs the app on a test emulator:

```sh
nix develop .#android
tools/test-avd.sh nori-test          # once: makes the test emulator, replacing one of that name
tools/emulator.sh nori-test 5554     # boots it, without a window
export ANDROID_SERIAL=emulator-5554
tools/check.sh android               # builds the debug APK for the emulator
adb install -r android/app/build/outputs/apk/debug/app-debug.apk
tools/app.sh launch
scrcpy                               # shows the emulator in a window
```

On a phone, turn on USB debugging, find it with `adb devices`, set `ANDROID_SERIAL` to it and build
with `tools/check.sh android -PrustTargets=arm64-v8a`. To browse a test library, run
`tools/dev-server.sh` and sign in to `http://10.0.2.2:4533` (from a phone, your computer's address)
as `admin` with password `admin`.

### Try the web client

```sh
nix develop
web/build.sh                         # later builds: --shell after a Svelte edit, --check for Rust
tools/dev-server.sh                  # the test library, on port 4533
python3 web/serve.py                 # leave it running and open http://localhost:8080
```

Choose **OpenSubsonic**: the page's own address is filled in, and the development server passes it on to
the test library. Sign in as `admin` with password `admin`.

See [Building](docs/developers/building.md) for the iPhone build and the details of each client, and
[Testing](docs/developers/testing.md) for the checks to run before submitting a change.

## Docs

- [User docs](https://nori.fm/docs/), at nori.fm
- [Developer docs](docs/developers/README.md), in this repository
- [Contributing](CONTRIBUTING.md) and [Security](SECURITY.md)
- [Changelog](CHANGELOG.md) and [Issues](https://github.com/norifm/nori/issues)

## License

nori is AGPL-3.0-or-later. You may use, change and sell nori. Whoever ships it, or serves it over a
network, must publish their source under the same license. See [LICENSE](LICENSE). Third-party licenses
are in [NOTICE](NOTICE) and in the app, under **Settings › About › Licenses**.
