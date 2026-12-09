# Plugin reference

This page lists the manifest, rows, strings, the package, the extension points, the host interfaces,
permissions, limits and repos of plugin API 8. For what a plugin is, see [Plugins](plugins.md).

The API is the WIT in `wit/`. `types.wit`, `host.wit` and `net.wit` hold what a plugin calls.
`plugin.wit` holds what it exports, and two worlds. The `plugin` world is what every plugin of the API
has. The `current` world adds the extension points added since, and the SDK builds it. The SDK,
`crates/plugin-sdk`, is that WIT as Rust. WIT names become snake case, and a Rust keyword gets a trailing `_`: `settings::override_`,
`session::move_`.

## Manifest

The manifest is a `nori_plugin_sdk::Manifest` constant, passed to `plugin!`. Start from
`Manifest::new(id)`:

```rust
const MANIFEST: Manifest = Manifest {
    net: &["api.example.com", "*.cdn.example.com"],
    rows: &[Row::switch("enabled", true)],
    ..Manifest::new("com.example.plugin")
};
nori_plugin_sdk::plugin!(MyPlugin, MANIFEST, lifecycle, hooks);
```

| Field | Type | Default | What it declares |
|---|---|---|---|
| `id` | `&str` | Required | The plugin's id, in reverse DNS: two or more parts of lowercase letters, digits, `-` and `_`, the first not a Windows device name such as `con` |
| `stage` | `Option<Slot>` | `None` | A sound stage's slot: `Slot::Master` or `Slot::Song` |
| `net` | `&[&str]` | Empty | Hosts it may reach over HTTP and sockets, with `*.` and `lan` |
| `signin` | `&[&str]` | Empty | Hosts whose cookies a provider's sign-in page hands back |
| `overrides` | `&[&str]` | Empty | nori's values it may override, by key |
| `rows` | `&[Row]` | Empty | Its page's rows, in order |
| `menu` | `&[MenuAction]` | Empty | Actions in the menus of songs, albums, artists or playlists |
| `places` | `&[Place]` | Empty | Places in nori's screens it fills |
| `devices` | `&[DeviceFilter]` | Empty | Bluetooth devices it reaches and may control |
| `permissions` | `&[Permission]` | Empty | What it may do with the session beyond its own data |
| `hooks` | `&[Hook]` | Empty | The events its `hooks` export hears |
| `wake` | `&[Wake]` | Empty | What may start nori for it while nori is closed |
| `commands` | `&[&str]` | Empty | Commands other apps may run, each reaching `lifecycle.action` |
| `cache_mb` | `u32` | 0 | Its cache's quota, in MB |
| `assets` | `&[Asset]` | Empty | Large files nori downloads for it |
| `category` | `Category` | `Other` | The page of Get plugins it is listed on |
| `cover_sizes` | `&[u32]` | Empty | The sizes, in pixels, at which its covers' image server keeps pictures ready |
| `pipes` | `&[&str]` | Empty | Discord's pipes on the computer it may open: `discord-ipc-*`, or one, such as `discord-ipc-0` |
| `song_link` | `Option<SongLink>` | `None` | A provider's songs' public address, which a song's Share gives |
| `sign_in_copy` | `SignInCopy` | `EachDevice` | Whether a provider's sign-in goes to the person's other devices |
| `guest_streams` | `GuestStreams` | `SameNetwork` | How a jam's guest gets a provider's songs |

`category` is `Category::Service` for a music service to play from, `Device` for headphones, speakers and
other devices, `Playback` for how music plays and sounds, and `Other` for the rest. Get plugins shows a
page per category, from the `category` its repo's index repeats. A plugin built before categories is
`Other`.

In `net`, a leading `*.` takes in a host's subdomains, and `lan` opens private addresses.

In `pipes`, each entry names one of Discord's pipes, never a path: `discord-ipc-*` (any of
`discord-ipc-0`, `discord-ipc-12` and so on), or one of them. Any other entry keeps the plugin from
installing, so a plugin never reaches a system service's socket, nor a program that runs what it is told.
The install sheet names each pipe and asks. An update signed by the author's pinned key keeps the pipes
allowed that it still names; any other version installed without its sheet installs, and its pipes wait
until the user allows them on the plugin's page. A manifest that names pipes makes the package API 8.

`cover_sizes` is for a provider whose cover URLs hold `{size}`. Some image servers keep a few sizes ready
and make every other size when it is asked for, which is slower. nori fills `{size}` with the smallest
listed size at least the size it wants, so no picture is softer. Past the largest, it takes the largest.
With an empty list, it takes the size it wants. YouTube Music lists `&[226, 544, 1200]`.

`song_link` is `SongLink { ids, url }`. A song whose id starts with `ids` is shared as `url`, with the
rest of its id in place of `{id}`. YouTube Music gives
`SongLink { ids: "yt-", url: "https://music.youtube.com/watch?v={id}" }`. Without it, a provider's songs
have no link to share.

### A provider on other devices

Two fields say what happens to a provider's profile away from the device that added it. A plugin that
names neither gets the defaults, which are always safe.

`sign_in_copy` is for profile sync, which gives a person's paired devices the same profiles:

| Value | Use it when | What syncs |
|---|---|---|
| `SignInCopy::EachDevice` | The service replaces the session, or ends one that two devices use | The profile alone |
| `SignInCopy::Copied` | The same sign-in works on every device at once | The profile with its password and API key |

With `EachDevice`, each device signs in itself. `Copied` sends only the profile's own fields. What the plugin keeps in its store stays on its device.
With `EachDevice`, nori accepts a sign-in on another device only for the same account, which the
`account` extension point names.

`guest_streams` is for a jam with a guest who is not on the host's network:

| Value | Use it when | How the guest gets a song |
|---|---|---|
| `GuestStreams::SameNetwork` | Neither of the others holds | Only through the host's device, on its network |
| `GuestStreams::HostAddress` | The address `provider.source` gives works on any device for hours | The address the host sends |
| `GuestStreams::GuestLookup` | The address works only for the device that asked, or only for minutes | Its own lookup by the song's id |

With `HostAddress`, a guest who has the plugin looks the song up itself when the address fails. A
lookup runs signed out. A guest who cannot get a song sees the queue and asks for songs.

`plugin!` writes the manifest into the wasm's `nori:plugin` custom section. It adds the version from the
crate's `Cargo.toml`, the API version, and the extension points named after the manifest. nori calls
only those points. nori reads which host interfaces a plugin calls from the component's imports, so the
manifest does not list them.

### Menu actions, places and device filters

- `MenuAction::new(id, glyph, kinds)` adds an action to the menus of the item kinds in `kinds`
  (`ItemKind::Song`, `Album`, `Artist`, `Playlist`). `id` is its label's key in the strings. Running it
  calls `slots.menu`. `MenuAction::scale(id, glyph, kinds, steps)` draws an inline `1..=steps` scale
  (up to 5) on the row instead, calling `slots.menu` with `"<id>:<n>"` (or `"<id>:0"` when the active
  step is picked again). Actions of a plugin with `Permission::Subsonic` are shown only on a Subsonic
  account's own items.
- `Place::Artwork` fills the player's sleeve, `Place::SongInfo` adds lines to a song's info, and
  `Place::PlayerStatus` adds a line under the player's output row. Each calls its `slots` function.
- `Place::Devices` shows the plugin's rows on the devices sheet (**Playing on**) too. It calls nothing.
- `DeviceFilter::ANY.name("WH-1000XM*").service(uuid).vendor(id)` matches a device when every part it
  gives matches. In a name, `*` stands for any run of characters, and case does not count.

### Assets

`Asset { name, url, size, sha256 }` names a large file. `name` holds letters, digits, `-`, `_` and `.`,
and does not start with `.`. `sha256` is 64 lowercase hex digits. nori downloads the file on an
unmetered network, or on mobile data once the user allows it on the plugin's page. The plugin reads it
with `assets.read` once its `asset-ready` event comes.

## Rows

Rows are what nori draws on the plugin's page. A row's `id` is its label's key in the strings, and the
key nori keeps its value under. nori keeps the values, so the page draws while the plugin is not running.

| Kind | SDK constructor | Its value | A sound stage reads |
|---|---|---|---|
| Switch | `Row::switch(id, default)` | `Value::Switch` | 0 or 1 |
| Choice | `Row::choice(id, options, default)` | `Value::Choice`, the option's index | The index |
| Segments | `Row::segments(id, options, default)` | `Value::Choice`, two to four options side by side | The index |
| Flags | `Row::flags(id, options, default)` | `Value::Flags`, one bit per option that is on | Nothing |
| Level | `Row::level(id, min, max, step, default)` | `Value::Level`, a slider's number | The number |
| Text | `Row::new(id, RowKind::Text)` | `Value::Text` | Nothing |
| Secret | `Row::new(id, RowKind::Secret)` | `Value::Text`, masked and kept out of logs | Nothing |
| Action | `Row::new(id, RowKind::Action)` | None: a tap calls `lifecycle.action(id)` | Nothing |
| Status | `Row::new(id, RowKind::Status)` | A line the plugin sets with `rows.set-status` | Nothing |
| Meter | `Row::meter(id, min, max)` | A bar the plugin sets with `rows.set` | Nothing |
| Section | `Row::new(id, RowKind::Section)` | None: a heading | Nothing |
| Note | `Row::new(id, RowKind::Note)` | None: plain words | Nothing |
| Link | `Row::link(id, url)` | None: opens `url` | Nothing |
| Page | `Row::page(id)` | None: opens the rows placed on it | Nothing |

A sound stage reads its rows' numbers in manifest order, in `Inputs::rows`. Only switches, choices,
segments and levels take a place in that list.

These modifiers change a row:

- `.hint(key)` puts a quiet line under the label.
- `.unit(key)` puts a unit after a level's or a meter's value.
- `.on(page)` puts the row on the page that page row `page` opens. Every client opens that page over the
  page it is on, under the page row's label and hint, with a way back. A page row can sit on a page too.
- `.glyph(glyph)` puts one of nori's glyphs before the label.

A level shows as many decimals as its `step` has.

The glyphs are `Sparkle`, `Info`, `Share`, `Link`, `Search`, `Heart`, `Download`, `Add`, `Play`, `Tune`,
`Headphones`, `Speaker`, `Battery`, `Touch`, `Timer`, `Gauge`, `Wave`, `Bluetooth`, `Gear`, `Globe`,
`Key` and `Person`. Each client draws them in its own style.

## Strings

A plugin's words live in `strings/<lang>.toml`, one file per language, such as `strings/de.toml`. Each
line is `key = "text"`, a TOML basic string. Other lines are skipped.

| Key | Holds |
|---|---|
| `name` | The plugin's name in lists and on its page |
| `about` | One line about the plugin |
| A row's `id` | The row's label |
| A choice's, segments' or flags' option | That option's label |
| A `hint`, `unit` or menu action's key | That text |
| Any other key | Words for `notices.show` and `rows.set-status`, with `{0}`, `{1}` for their arguments |

nori reads the user's language over English, so a key missing in `de.toml` comes from `en.toml`. A key
missing in both shows as the key itself. The web client reads only `en.toml`. nori-plugins' release
tool reads `name` and `about` from `en.toml` for the repo's index.

## Package

A package is a `.noriplugin` file, which is a zip, or a folder with the same files:

| File | Required | What it is |
|---|---|---|
| `plugin.wasm` | Yes | The component, built for `wasm32-wasip2` |
| `strings/<lang>.toml` | No | The plugin's words, one file per language; `<lang>` is ASCII letters, digits, `-` and `_` |
| `icon.png` | No | A PNG, 256 px square, one color on transparent, at most 256 KiB |
| `README.md` | No | What its page shows listeners |

nori ignores other files, but each name in a `.noriplugin` must be a plain relative path that every
system writes in place: `/` between its parts, no `\` or `:` in it, no `.` or `..` part, no Windows
device name, and no part that ends in a dot or a space. No two files may differ only in case.

Build with `cargo build --release --target wasm32-wasip2` and the crate type `cdylib`. A plugin's tests
can run on the computer's own target, but the `cdylib` does not link there.

Each client draws the icon in the page's ink, so its own color does not show. The plugin's page shows
the README as headings, paragraphs, list items and code blocks. It leaves out the first heading,
because the page already shows the name. It drops bold, italics and inline code marks, and keeps only a
link's words. Tables are not supported.

## Install checks

nori refuses a package, and changes nothing, when one of these holds:

| Refusal | When |
|---|---|
| `Unreadable` | The package, its `plugin.wasm` or its `nori:plugin` section can't be read |
| `Unreadable` | A sound stage has no slot, or an asset has a bad name or sha256 |
| `Unreadable` | A file's name is not a plain relative path, or two differ only in case |
| `Api` | It was built for another plugin API |
| `Needs` | It calls host interfaces that this nori does not link |
| `Id` | Its id is not lowercase reverse DNS |
| `UnknownKey` | It overrides a key that nori does not have |
| `Signature` | Its repo's key and signature do not match the package |
| `OtherKey` | It is not signed by the key the installed plugin pinned |

## Extension points

Each point is a trait of the SDK, named in `plugin!` by its snake-case name. A method the plugin does not
write gives nori's own answer: `None`, "unsupported", empty, or what it was handed.

| Point | Trait | Its calls |
|---|---|---|
| `lifecycle` | `Lifecycle` | `start`, `changed`, `action` |
| `hooks` | `Hooks` | `on`, `served` |
| `provider` | `Provider` | The add form, reads, writes, streams, sign-in and account (see [Providers](providers.md)) |
| `sound-stage` | `SoundStage` | `configure`, `process`, `latency`, `reset`, `save`, `restore` |
| `preparation` | `Preparation` | `begin`, `feed`, `finish` |
| `automix` | `Automix` | `begin-analysis`, `feed-analysis`, `finish-analysis`, `refine`, `plan` |
| `deciders` | `Deciders` | One call for each decider below |
| `slots` | `Slots` | `artwork`, `artwork-failed`, `menu`, `song-info`, `player-status` |
| `device-control` | `DeviceControl` | `handles`, `state`, `set-noise`, `gone` |
| `lyrics` | `Lyrics` | `lookup` |
| `scrobbler` | `Scrobbler` | `now-playing`, `scrobble` |
| `notification` | `Notification` | `buttons` |
| `account` | `Account` | `id` |

`slots` also declares `shelf`, `page` and `search`. nori does not call them.

`account.id` names the provider's signed-in account. Its value is the same on every device and does not
change while the account lives, such as the service's user id. It is never a display name or a handle.
It answers `None` while signed out.

`lifecycle.start` runs when the plugin is turned on, before any other call. `lifecycle.action` runs for
an action row, a command, a cast target picked (`cast:<id>`), and a notification button of the
plugin's own.

### Sound stages

A stage runs in one of two slots. `Slot::Master` is after the equalizer and before nori's ceiling, a soft
limit that keeps a boost from clipping. `Slot::Song` runs on each song as the player reads it, before
transitions, so each side of a mix has its own.

- A block holds at most 8192 frames, channel after channel. `process` must hand back the same number of
  samples.
- `save` returns everything that changes what the stage makes next. nori saves it at marks and restores
  it when it makes music again, such as after a sound change. The SDK's `state::save` and
  `state::restore` do this for a plain `Copy` struct with no padding.
- `latency` returns the frames the stage delays the sound by, and the frames of tail it makes after its
  input ends.
- `Inputs` holds the rows' numbers, the volume in dB, the route, and the song's gain, loudness and
  prepared data when nori knows them. A change calls `configure` again.
- A stage touches the samples, so songs stay off offload while it is on. Bit-perfect output leaves it
  out.

### Deciders

nori works out its own answer first. Then each enabled plugin with `deciders` gets the inputs and the
answer so far, in the user's order, and returns another answer or `None`. nori checks each answer before
it uses it or hands it on. A refused answer, a failed call or one past its budget keeps the answer so far.

| Decider | When nori asks | Budget | What nori checks |
|---|---:|---:|---|
| `shuffle` | Shuffle turned on, or a queue set shuffled | 50 ms | Every index once, starting with the song playing |
| `autofill` | After nori's own refill | Work only | Each id is a song, not queued, and a provider song only where allowed |
| `queue-ended` | The queue played out | Work only | As for `autofill` |
| `leveling` | Once per song and gain, while volume leveling is on | 250 ms | A finite gain from -60 dB to nori's boost ceiling |
| `sound-profile` | An output arrives | 250 ms | A saved sound profile, or none |
| `now-playing` | Once per song, for the notification and the media controls | 250 ms | A title |
| `media-button` | A media button press | 50 ms | One of the enum's acts |
| `audio-focus` | An audio focus change | 50 ms | An act that fits the focus state |
| `look` | The season's palette, with no cover | 250 ms | Readable contrast |
| `mixes` | Whether two songs mix, given nori's same-album rule | 100 ms | None: false plays them gapless |

"Work only" means the call has its fuel and no time limit.

### AutoMix

`plan` and `refine` each have 100 ms. The first plugin with a plan gives it. nori keeps a plan only when
all of these hold:

- Its positions are inside both songs.
- Its length is 20 ms to 60 s.
- A tempo change is beat-matched and within the user's limit.
- An echo is where nori planned one.

nori keeps a refined analysis only when its tempo is 40 to 250 BPM or none. Its cues must be inside the
song and in order. Otherwise nori's own plan or analysis stands.

### Notification buttons

`buttons` gets nori's own buttons and what plays, and returns its own list, or `None` for nori's. It may
keep, reorder or leave out nori's buttons, and add its own, each with a glyph and a label from its
strings. A press of its own button calls `lifecycle.action(id)`. Only Android has these buttons.

## Host interfaces

A plugin may call each interface its component imports. A call that lacks what the table names fails
with `refused`, and nori logs why.

| Interface | What it gives | What it needs |
|---|---|---|
| `log` | Lines in nori's log, as `plugin <id>: <line>` | Nothing |
| `store` | Small values by key, backed up with the settings | Nothing |
| `cache` | Bytes it can fetch again, the least recently used going first | `cache_mb` |
| `assets` | The state and bytes of its manifest's assets | `assets` |
| `http` | Requests with any method, headers and body, one at a time or side by side | `net` |
| `notices` | A short line shown to the user, from its strings | Nothing |
| `settings` | nori's settings as stored and in effect, and its overrides | `overrides`, to override |
| `rows` | Its rows' values, live status lines, rows hidden or greyed | Nothing |
| `session` | What plays, the queue, the library, and playback controls | A permission for each part |
| `subsonic` | The open profile's Subsonic API, signed by nori | `Permission::Subsonic` |
| `timers` | Wakes after a time, once or repeating | `Permission::Schedule`, outside an active session |
| `sign-in` | The client's sign-in page for its provider's profile | `signin` |
| `parts` | A page shown before its read ends: a long playlist as far as it came | A `provider.read` running |
| `wake` | Its wake receivers on or off | `wake` |
| `sockets` | TCP with optional TLS, and UDP | `net`, and `lan` for private addresses and multicast |
| `pipes` | A stream to another program on the computer, by its pipe's name | `pipes` |
| `discovery` | mDNS browsing, found services coming to `hooks` | `lan` |
| `lan-serve` | HTTP endpoints at `/p/<id>/` on nori's LAN address | `lan` |
| `audio-out` | nori's audio into a socket, or served at a LAN URL | A socket it opened, or `lan` to serve |
| `media` | A song's stream and cover URLs for another device | Nothing |
| `cast` | Devices offered in nori's output pickers, and the cast's state | Nothing |
| `bluetooth` | RFCOMM and GATT links to matching devices | `devices` |

A Rust plugin's standard library also imports WASI. nori answers randomness, the clocks and an empty
environment. Files, sockets and standard input and output trap.

`pipes.pipe.connect` takes a name its manifest's `pipes` lists, never a path. On Windows it opens the
named pipe `\\.\pipe\<name>`, served by a program that runs as the user. On Linux and macOS it opens
the Unix stream socket `<name>` in the first of these folders where a program listens on one:
`$XDG_RUNTIME_DIR`, `$TMPDIR`, `$TMP`, `$TEMP` and `/tmp`. In each folder it looks in the folder itself,
then in each Flatpak app's folder `app/<id>/`, then in each Snap's `snap.<name>/`. A sandboxed program
keeps its socket there, as Discord's Flatpak and Snap do. It takes only a socket of the user's, in
folders no other user can change, served by a program that runs as the user. A name the user hasn't
allowed, or a socket that fails those checks, fails as `refused`. A name no program serves fails as
`not-found`. On Android every connect fails as `unsupported`, and the web client doesn't install a
plugin that imports `pipes`.

Every wait is bounded. A connect and a read wait at most their `timeout-ms`, and never more than 30 s; a
write waits at most 10 s in all for the app to take its bytes. A read returns what has come, at least 1 and at
most `max` bytes, and `max` may be at most 64 KiB: a message can come in parts, so a plugin frames its
own messages and reads until one is whole. A `max` of 0 fails. A write takes at most 64 KiB. An empty
read is the end of the stream. A plugin holds at most 8 pipes open at once, over all its instances, and
every one of them closes when the plugin is turned off, removed or updated, or every plugin is turned
off, ending any read or write waiting on it.

The SDK's `fetching` module runs `http.start` requests from async code: `fetching::send` makes a request
future, and `fetching::run` waits for it. Requests polled together, as by a `join_all`, are on their way
at once.

A provider whose read takes many requests one after another calls `parts.show-playlist` before each
next request. It passes what it has so far, and the page shows it while the rest come. Each part holds the
songs of the part before it, then more. nori shows a part only while it has no kept copy of the page to
show, and never keeps a part. The whole answer of the read follows it. A queue started from a part takes
the rest of the songs from that answer.

`settings.override` refuses a key that the manifest does not list. A value outside a key's range is
held to the range.

## Permissions

A permission lets a plugin use part of the `session` or `timers` interface. The install sheet lists each
one, in the words this table shows for Android:

| Permission | Allows | The install sheet says |
|---|---|---|
| `PlaybackRead` | `now`, `queue`, `queue-length`, `current-profile` | See what plays and the queue |
| `PlaybackControl` | Play, pause, skip, seek, shuffle, repeat, and queue edits | Control playback and the queue |
| `LibraryRead` | `search`, `lookup`, `songs-of` | Search your library |
| `LibraryWrite` | `star`, `add-to-playlist` | Change favorites and playlists |
| `Subsonic` | `subsonic.call` | Use your server's API as you |
| `Schedule` | Timers without an active session | Wake now and then, never while music plays with the screen off |

`session.add` refuses a provider song unless the user's switch lets autofill add provider songs.
`session.clear` removes the songs after the one playing.

## Hooks

A plugin hears an event only when its manifest names the hook and `plugin!` names `hooks`. nori builds
no event that no enabled plugin hears.

| Hook | The event it brings |
|---|---|
| `PlaybackStarted` | `playback-started` |
| `PlaybackPaused` | `playback-paused` |
| `SongChanged` | `song-changed`, with the song or none |
| `QueueChanged` | `queue-changed` |
| `FavoriteChanged` | `favorite-changed`, with the id and whether it is a favorite now |
| `ProfileOpened` | `profile-opened`, with the profile's id |
| `RouteChanged` | `route-changed`, with the route |
| `DeviceConnected` | `device-connected` and `device-disconnected` |
| `SettingChanged` | `setting-changed`, with the setting's key and value |
| `MediaButton` | `media-button`, with the button's name |
| `LyricLine` | `lyric-line`, with the line's index and text |
| `OutputPicker` | `output-picker`, true when a client's output picker opens and false when it closes |

`LyricLine` costs a wake at each lyric line while music plays, and the install sheet says so.

These events need no hook:

- `timer`, for the plugin's timers.
- `asset-ready`, for its assets.
- `discovered`, for the mDNS services it browses.
- `notified`, for data from its Bluetooth links.
- `woke`, for a wake event that started nori.

The media buttons are `play-pause`, `play`, `pause`, `next`, `previous` and `stop`. During a cast,
`volume-up`, `volume-down` and `cast-stop` come too, and once the cast reports a volume,
`volume:<percent>` for a slider set to it. The plugin picks the step of `volume-up` and `volume-down`.

## Overrides

An override key is the name of one of nori's settings, such as `crossfadeSec`, or a tunable: a value
with no setting. A setting's override goes through that setting's own checks. Turning the plugin off
removes its overrides. When two plugins override one key, the later one in the user's order wins.

| Tunable | Range | What it sets |
|---|---|---|
| `playback.speed` | 0.5 to 2 | Playback speed |
| `playback.pitch` | 0.5 to 2 | Pitch |
| `silence.skip` | Switch | Skipping silence |
| `queue.previousAlwaysSkips` | Switch | Previous goes back a song, never to the song's start |
| `autoMix.longestSec` | 1 to 40 | AutoMix's longest mix, in seconds |
| `autoMix.tempoPct` | 0 to 12 | AutoMix's largest tempo change, in percent |
| `autoMix.beatMatch` | Switch | Beat matching in mixes |
| `autoMix.bassSwap` | Switch | Bass swaps in mixes |
| `autoMix.filters` | Switch | Filter effects in mixes |
| `autoMix.keepPitch` | Switch | Keeping the pitch when the tempo changes |

The AutoMix tunables replace what the user's AutoMix style sets.

## Limits

| Limit | Value |
|---|---:|
| A plugin's store | 1 MB |
| A plugin instance's memory | 256 MB |
| Requests on their way at once | 16 |
| Frames in a sound stage's block | 8192 |
| Songs in one `session.queue` call | 500 |
| Timers without an active session, at most once per | 15 minutes |
| An icon | 256 KiB |

Each call also has a fuel budget, which wasmtime counts as the call runs. It is 20,000,000,000 for a
plugin's own call, 2,000,000,000 for a decider's and 400,000,000 for a sound stage's block. A call that runs out
fails, and the next call starts a fresh instance. A sound stage that fails is bypassed until the next
seek or song.

## API version

A plugin runs only on a nori with the same plugin API version. The API is 8: `API` in the SDK. The WIT
is the `nori:plugin@7.0.0` package in `wit/`. A changed record, function or export makes a new API. A
new host interface does not, since a plugin built before it still runs; an older nori refuses a plugin
that calls it, as `Needs`. `pipes` is the exception: a package that names pipes is API 8, which a nori
before 1.3.1 doesn't list, and one that doesn't is still API 7 (`API_WITHOUT_PIPES`), which this nori
runs too. A new manifest field, such as `cover_sizes` or `sign_in_copy`, does not make a new API either.
An older nori reads the manifest up to the fields it knows and ignores the rest. Nor does a new extension
point in the `current` world: nori looks it up by name and does not call it where a plugin lacks it.

A plugin built for an older API stays installed with its store, but it runs nothing. Its profile waits,
and nori looks for its update at once, even when the user keeps its version. A repo lists the versions
built for each API, so each nori installs the newest version it runs.

## Repos

A repo is a static `index.json` with its packages, on any host. nori's own repo is nori-plugins' index.

```json
{"name": "Example plugins", "plugins": [{"id": "com.example.balance", "name": "Balance", "about": "…",
  "source": "https://…", "readme": "balance/README.md", "icon": "balance/icon.png",
  "points": ["sound-stage"], "imports": ["types"], "net": [], "category": "playback",
  "versions": [{"version": "0.2.0", "api": 7, "released": "2026-11-02", "url": "balance-0.2.0.noriplugin",
    "sha256": "<hex>", "key": "<hex, 32 bytes>", "signature": "<hex, 64 bytes>"}]}]}
```

| Field | Required | What it holds |
|---|---|---|
| The top `name` | No | The repo's name in the clients' lists, until the user renames it |
| `id`, `name` | Yes | The plugin's id and name |
| `about`, `source` | No | One line about it, and where its code is |
| `readme`, `icon` | No | URLs of its README and icon, absolute or relative to the index |
| `points` | No | Its extension points. nori offers a `provider` on the first screen |
| `imports`, `net` | No | Its host interfaces and hosts, which tell the web client whether it runs there |
| `category` | No | `service`, `device`, `playback` or `other`, its manifest's `category`. Another or none is `other` |
| `versions` | Yes | Every version it published, in any order |
| `version`, `api`, `url`, `sha256` | Yes | The version, its API, its package and the package's sha256 |
| `released` | No | The release day, `YYYY-MM-DD` |
| `key`, `signature` | No | The author's ed25519 public key and its signature over the package's sha256 |

nori shows only the versions built for its own API. It checks a package's sha256 before anything else.

### Where nori looks for a repo

The user types a repo's address in **Add repo**. nori tries each place it can be, in order, and adds the
first that answers with an index:

| The user types | nori tries |
|---|---|
| `user/repo`, or its `github.com` URL | `raw.githubusercontent.com/user/repo/main/index.json`, then the same on `master`, then `user.github.io/repo/index.json` |
| A URL that ends in `.json` | That URL |
| Any other URL, with or without `https://` | That URL, then `index.json` under it |

A repo with no `name` in its index is called by its repository's name on GitHub, else by its host. The
address resolution is `nori_plugin_index::address`, and adding is `Plugins::add_repo`. When no place
answers with an index, the client says why: no connection, not found, or not a nori repo.

### Signatures

`signature` is the author's ed25519 signature over the package's SHA-256 digest, its 32 raw bytes, not
the hex. A version has both `key` and `signature`, or neither. The first signed version a user installs
pins its key. Every later version must be signed by that key, and a file installs over it only once the
user removes the plugin. An unsigned version installs while no key is pinned, and the sheet says
"Unsigned".

nori's SDK has a signing tool. From a nori checkout, run:

```sh
cargo run -p nori-plugin-sdk --example sign -- new KEYFILE
cargo run -p nori-plugin-sdk --example sign -- KEYFILE PACKAGE
```

The first command makes a key and prints its public half. The second prints the version's `sha256`,
`key` and `signature` fields. Keep the key file safe: every update must be signed with it.

## Installing a package by hand

Each client installs a `.noriplugin` without a repo. A file is always unsigned.

| Client | Where | What it takes |
|---|---|---|
| Android | **Settings › Plugins › Get plugins**, then **Install from file** | A `.noriplugin` file on the device |
| The desktop app | **Settings**, the **Plugins** tab, **Get plugins**, then **Install from file** | The path of a `.noriplugin` file or a plugin folder |
| The terminal app | **Settings › Plugins › Get plugins**, then **Install from a file** | The path of a `.noriplugin` file or a plugin folder |
| The web client | **Settings › Plugins › Get plugins**, then **Install from file** | A `.noriplugin` file |

The terminal app also installs one at start: `nori-cli --install-plugin PATH` installs or updates the
package or folder at `PATH` and turns it on. To put a file on an Android emulator, run
`adb push balance.noriplugin /sdcard/Download/`.
