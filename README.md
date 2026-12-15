<p align="center">
  <img src="docs/brand/nori-wordmark.svg" alt="nori" width="280">
</p>

<p align="center">
  nori plays music from your files, a Navidrome or Subsonic server, and plugins such as
  YouTube Music and SoundCloud. Use it on Android, Android TV, Windows, macOS, Linux,
  the web, the terminal or an iPod touch.
</p>

<p align="center">
  <a href="https://github.com/norifm/nori/releases/latest"><img alt="latest release" src="https://img.shields.io/github/v/release/norifm/nori?style=flat-square&label=release&color=b64d1d"></a>
  <img alt="Android · Android TV · Windows · macOS · Linux · terminal · iPod" src="https://img.shields.io/badge/Android%20%C2%B7%20Android%20TV%20%C2%B7%20Windows%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20terminal%20%C2%B7%20iPod-555?style=flat-square">
  <a href="LICENSE"><img alt="AGPL-3.0-or-later" src="https://img.shields.io/badge/license-AGPL--3.0--or--later-555?style=flat-square"></a>
</p>

<p align="center">
  <img src="docs/screenshots/rainbow-goblins-album-page.png" width="260" alt="Track list for The Rainbow Goblins on Android">&nbsp;
  <img src="docs/screenshots/rainbow-goblins-full-player.png" width="260" alt="Android player showing Seven Goblins and the Favorite button">
</p>

## What it does

[Open a folder of music](https://norifm.com/docs/start/local-files/) or
[connect your server](https://norifm.com/docs/start/connect-a-server/). You don't need a nori
account. nori is free and has no analytics.

- Play an album gaplessly or let AutoMix match the beats between songs.
- Save equalizer settings for each output, or start with an AutoEQ preset for your headphones.
- Follow along with lyrics from your server or online sources. Some include timing for each word.
- Download music for offline listening. On Android, compatible tracks can play through the phone's
  audio chip while the CPU sleeps.
- Control playback from another device or invite friends to a jam with a link or QR code.
- Add music services and headphone controls with [plugins](https://norifm.com/docs/plugins/).
  Each profile can scrobble to ListenBrainz, Libre.fm or Last.fm.

## Install

The [download page](https://norifm.com/#download) suggests a package for your device.
For other builds, see the [latest release](https://github.com/norifm/nori/releases/latest).

| Platform | Requires | File |
|---|---|---|
| Android phones and Android TV | Android 8.0 or later | `nori-music-<version>-arm64-v8a.apk` |
| Windows | x86-64 | `nori-desktop-<version>-windows-x86_64-setup.exe` installs nori for your account and adds it to Start. Choose the desktop ZIP for a portable copy or the CLI ZIP for the terminal. |
| macOS and Linux | x86-64 or ARM64 | `.dmg`, `.deb`, AppImage, Flatpak or an archive |
| iPod touch, 6th generation | iOS 12.2 or later, jailbroken | `nori-ipod-<version>.ipa` |
| Web (Docker) | Docker, modern browser | `ghcr.io/norifm/nori-web:latest` |

On Android, take `armeabi-v7a` for 32-bit phones and TV boxes, and `x86_64` for emulators and
Chromebooks. The [install guide](https://norifm.com/docs/start/install/#windows-macos-and-linux) covers
the desktop and terminal packages. The [iPod guide](https://norifm.com/docs/clients/ipod/) covers the
iPod, and the [web guide](https://norifm.com/docs/clients/web/) covers self-hosting the web client with
Docker.

## Build

The apps share a Rust core. Install the [prerequisites for your platform](docs/developers/building.md#prerequisites),
then run the command for your client from the repository root.

```sh
cargo run --release -p nori-desktop               # desktop
cargo run --release -p nori-cli                   # terminal
tools/check.sh android -PrustTargets=arm64-v8a    # debug Android APK
```

See [Building](docs/developers/building.md) for web and iPod builds and
[Testing](docs/developers/testing.md) for the checks to run before submitting a change.

## Docs

- [User docs](https://norifm.com/docs/), at norifm.com
- [Developer docs](docs/developers/README.md), in this repository
- [Contributing](CONTRIBUTING.md) and [Security](SECURITY.md)
- [Changelog](CHANGELOG.md) and [Issues](https://github.com/norifm/nori/issues)

## License

nori is AGPL-3.0-or-later. You may use, change and sell nori. Whoever ships it, or serves it over a
network, must publish their source under the same license. See [LICENSE](LICENSE). Third-party licenses
are in [NOTICE](NOTICE) and in the app, under **Settings › About › Licenses**.
