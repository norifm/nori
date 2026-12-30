# Plugins

Use `nori-plugin-sdk` to write a Rust plugin that adds a music source, processes audio or
controls a device. Follow [Build your first plugin](plugin-tutorial.md) for a working stereo
balance control. If you're adding to an existing plugin, check the
[API reference](plugin-reference.md) and [platform support](#which-clients-run-plugins).

## How a plugin fits into nori

A plugin is a WebAssembly component (`plugin.wasm`) packaged with translations and optionally an
icon and README. The `nori:plugin` package in `wit/` defines two directions of communication.

- **Extension points** are functions nori calls in your plugin. Implement their Rust traits.
- **Host interfaces** are functions your plugin calls in nori. The SDK exposes them as Rust modules.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/plugin-reach-dark.svg">
  <img alt="What a plugin can reach through the plugin host" src="diagrams/plugin-reach.svg">
</picture>

Declare the plugin ID, network hosts, setting overrides, UI rows and permissions in a Rust
`Manifest` constant. The `plugin!` macro embeds it in the component. nori reads the manifest
and displays permissions before any plugin code runs.

## What a plugin can add

Implement only the methods you need. The SDK supplies defaults for the rest.

| Extension point | What it adds | Example plugin |
|---|---|---|
| `lifecycle` | Calls when it starts, when a row changes and when an action runs | `playback`, `remote-switch` |
| `hooks` | nori's events: playback, songs, the queue, favorites, outputs, lyric lines, the output picker, timers | `speaker` |
| `provider` | A music source with a library, search, streaming and sign-in | `youtube-music`, `soundcloud` |
| `sound-stage` | A step in the sound chain, on the master or on each song | `orbit` |
| `preparation` | Precomputed audio data for a sound stage | None |
| `automix` | Custom track analysis and transition planning | None |
| `deciders` | Custom shuffle order, autofill, track gain or palette selection | None |
| `slots` | Menu actions, lines in a song's info, the player's artwork, a line under the player's output | `moving-covers`, `showcase` |
| `device-control` | Battery, noise control and settings for Bluetooth headphones | `sony`, `soundcore` |
| `onboard-eq` | The equalizer a DAC or headphones store themselves, in nori's Equalizer | None |
| `lyrics` | An additional lyrics source | None |
| `scrobbler` | An additional service that receives listening history | None |
| `notification` | The buttons on Android's media notification and lock screen | None |
| `account` | The stable id of a provider's signed-in account, for profile sync | `youtube-music`, `soundcloud` |

If your plugin supplies music, see [Implementing a provider](providers.md).

## What a plugin can use

Declare the host permissions you need in the manifest. Users see them before installation.

| Task | Host support |
|---|---|
| Collect settings | Declare rows in the manifest. Each client renders the controls and saves the values. |
| Change playback | Override supported settings, speed, pitch or AutoMix limits until the plugin stops. |
| Read or control a session | Request separate permissions for playback state, queue, library and transport controls. |
| Call a service | HTTP uses the profile’s connection pool and proxy. Request server API access separately for authenticated Subsonic calls. |
| Store data | Use the 1 MB store for data that belongs in backups, the quota-limited cache for disposable data and declared assets for large downloads. Assets download over Wi-Fi by default. |
| Sign in | Open the provider's sign-in page in the client. |
| Schedule work | A plugin casting or controlling a device can request frequent callbacks. Other timers require permission, run at most once every 15 minutes and pause during screen-off playback. |
| Respond to system events | Register for boot, Bluetooth connections or commands from other apps. |
| Find and control devices | Use TCP, UDP, mDNS or a LAN HTTP endpoint. For Bluetooth, declare filters for RFCOMM or GATT. For USB audio devices, declare filters for HID. |
| Cast music | Send audio to the receiver or ask the receiver to fetch tracks directly. |
| Set Discord activity | Request access to a local Discord pipe. |
| Report a problem | Show a short notice to the user or write diagnostic details to the log. |

## What a plugin cannot do

The sandbox limits how plugins interact with the app and operating system.

- **Storage.** Use the plugin store, cache and declared assets. Direct filesystem access and
  standard streams trap. Use the `log` interface for diagnostics. Clocks and randomness work.
- **Networking.** Declare allowed hosts. `server` covers the active profile's servers.
  `*` permits public hosts with user approval. Private addresses require `lan`. nori signs
  Subsonic requests without exposing the user's password or token.
- **Local processes.** Only named Discord pipes are available. Each package needs approval.
  You can open up to eight, and the host closes them when the plugin stops.
- **UI and settings.** nori renders the rows and slots you declare. Overrides apply only
  to listed keys and leave saved preferences intact.
- **Runtime.** Each instance has a 256 MB memory limit. A trap or exhausted execution budget
  fails the call and forces a fresh instance for the next one. Time-sensitive decisions also
  have a deadline. Host calls from a sound stage trap.
- **Playback.** nori transfers cast audio directly. Respect the user's autoplay settings
  before adding remote tracks. Opening an octo-fiesta stream can trigger a server download.

The native host compiles WebAssembly locally at installation.

## Which clients run plugins

Check platform support before choosing an extension point.

| Client | Restrictions |
|---|---|
| Android | No local application pipes. F-Droid builds omit USB HID. |
| Desktop and terminal | No notification buttons or wake events. External commands require Linux. Bluetooth is unavailable on Windows. Linux needs a [udev rule](plugin-host.md#let-a-linux-user-open-a-dac) for USB. Flatpak builds omit USB HID. |
| Web | Only `lifecycle`, `hooks`, `sound-stage` and `slots` |
| iPhone | The same as desktop, interpreted. Nothing over USB or classic Bluetooth ([why](iphone.md#what-an-iphone-cant-do-here)) |

Web plugins can use settings rows, overrides, storage, cache, HTTP, timers, notices and logs.
For cross-origin HTTP, check the [web proxy](plugin-host.md#when-a-web-plugin-cant-reach-a-service).

## How plugins reach listeners

To list a plugin in nori's built-in **Get plugins** catalog, fork
[nori-plugins](https://github.com/norifm/nori-plugins), add your MIT-licensed plugin to the workspace, and
open a pull request (see its [submission guide](https://github.com/norifm/nori-plugins#submit-a-plugin)).
Maintainers review and publish releases from there, and may update plugins in the repository to keep them
compatible across plugin API changes.

If you prefer to host a plugin yourself (or under another license), distribute a `.noriplugin` file
directly or publish packages alongside a static `index.json`. Users can add a repository by URL or enter
`user/repo` if the index is at the root of the default GitHub branch. **Get plugins** uses the manifest's
`category` to group listings.

The first signed installation pins the author's Ed25519 key. Future updates must use the
same key. nori checks the original repository at most once a day. Users can pin a version.
F-Droid, Flathub and Nix builds ask before updating (`Side::asks_before_updates`).

The SDK builds for the [plugin API](plugin-reference.md#api-version) this nori runs.

## Next steps

- [Build your first plugin](plugin-tutorial.md): a sound effect, from an empty folder to music you hear.
- [Plugin reference](plugin-reference.md): the manifest, rows, strings, packages, permissions, limits
  and repos.
- [The plugin host](plugin-host.md): how nori installs, checks, compiles and runs plugins.
- nori's plugins are working examples: in [nori-plugins](https://github.com/norifm/nori-plugins),
  `youtube-music` for a provider and `sony` for device control; in
  [nori-dev-plugins](https://github.com/norifm/nori-dev-plugins), the plugins for developers, `orbit` for
  a sound stage, `speaker` for a cast and `showcase` for every slot and kind of row.
