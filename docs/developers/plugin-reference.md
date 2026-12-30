# Plugin reference

Use the [manifest](#manifest) to declare capabilities, [extension points](#extension-points)
to implement them, and [host interfaces](#host-interfaces) to call nori. Before distributing
a plugin, check its [package layout](#package), [permissions](#permissions),
[limits](#limits) and [API version](#api-version).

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
| `id` | `&str` | Required | Reverse DNS identifier with at least two components. Use lowercase letters, digits, `-` and `_`. Avoid Windows device names such as `con` in the first component. |
| `stage` | `Option<Slot>` | `None` | Audio processing position, `Slot::Master` or `Slot::Song` |
| `net` | `&[&str]` | Empty | Allowed HTTP and socket destinations |
| `signin` | `&[&str]` | Empty | Hosts whose cookies the sign-in page can return |
| `overrides` | `&[&str]` | Empty | Setting keys the plugin can override |
| `rows` | `&[Row]` | Empty | Controls on the plugin page, in display order |
| `menu` | `&[MenuAction]` | Empty | Actions for songs, albums, artists or playlists |
| `places` | `&[Place]` | Empty | UI locations where the plugin can insert content |
| `shelves` | `&[&str]` | Empty | IDs of the plugin's shelves on Home, in order |
| `devices` | `&[DeviceFilter]` | Empty | Bluetooth devices the plugin can control |
| `permissions` | `&[Permission]` | Empty | Session access and scheduling permissions |
| `hooks` | `&[Hook]` | Empty | Events delivered to the `hooks` export |
| `wake` | `&[Wake]` | Empty | Events that can launch nori when closed |
| `commands` | `&[&str]` | Empty | External commands routed to `lifecycle.action` |
| `cache_mb` | `u32` | 0 | Disk cache quota in MB |
| `assets` | `&[Asset]` | Empty | Large files nori downloads for the plugin |
| `category` | `Category` | `Other` | Section in **Get plugins** |
| `cover_sizes` | `&[u32]` | Empty | Precomputed cover sizes available from the image server, in pixels |
| `pipes` | `&[&str]` | Empty | Local Discord pipe names, such as `discord-ipc-0` or `discord-ipc-*` |
| `song_link` | `Option<SongLink>` | `None` | Public track URL for the **Share** action |
| `usb` | `&[UsbFilter]` | Empty | USB audio devices the plugin speaks HID to, and the reports it may send them |
| `sign_in_copy` | `SignInCopy` | `EachDevice` | Whether a provider's sign-in goes to the person's other devices |
| `guest_streams` | `GuestStreams` | `SameNetwork` | How a jam's guest gets a provider's songs |
| `equalizers` | `&[Equalizer]` | Empty | Devices whose own equalizer the plugin speaks for (`onboard-eq`) |

Set `Category::Service` for music sources, `Device` for hardware integrations or
`Playback` for playback and sound controls. Copy the category into the repository index
so **Get plugins** can group results before installation. Missing categories default to `Other`.

Use `net` to declare the hosts the plugin needs.

- A leading `*.` matches subdomains. Use `lan` for private addresses.
- `server` includes the servers in the active profile. This lets a plugin reach the user's
  Navidrome or octo-fiesta instance without knowing its hostname at build time.
- `*` permits hosts whose addresses are all public. The installer asks for permission.
  Updates preserve the previous decision. Adding `*` in an update grants no extra access
  automatically. The plugin can still reach explicitly named hosts.

In `pipes`, use a specific Discord pipe such as `discord-ipc-0` or allow all of them with
`discord-ipc-*`. Other names and paths fail installation. The installer asks about each
pipe. Updates signed by the pinned key retain permissions for pipes still listed. For other
installs that skip the prompt, the user must approve pipes on the plugin page.

If your provider uses `{size}` in cover URLs, list the image sizes the server keeps ready
in `cover_sizes`. For example, YouTube Music lists `&[226, 544, 1200]`. A request for 320 px
uses the 544 px image, avoiding a resize on the server. Requests above the largest size
use the largest image. An empty list passes the requested size through unchanged.

Set `song_link` to enable sharing. For example,
`SongLink { ids: "yt-", url: "https://music.youtube.com/watch?v={id}" }` turns the ID
`yt-abc` into `https://music.youtube.com/watch?v=abc`. Only matching IDs get a link.

`plugin!` embeds the manifest, Cargo package version, API version and declared extension
points in the `nori:plugin` custom section. nori discovers host interfaces from imports.

In `usb`, name each device by vendor and product ID with the number of its HID interface. List in `reads`
how every report that only asks starts, in hex from the report ID on:

```rust
usb: &[UsbFilter::new(0x1209, 0x0001, 3, &["07 bb 0b"])],
```

`??` stands for any byte. Each start names the report ID and one more byte at least. Installation fails
for a filter without `reads`, or for two filters of the same device.

For a device nori may save to, add `.saved(writes, stores)`: how each report that changes what it plays
starts, and the one that has it store that. No report may start as two of the three lists.

```rust
UsbFilter::new(0x1209, 0x0001, 3, &["07 bb 0b"]).saved(&["07 aa 0a 00 ?? 15"], &["07 aa 0a 00 ?? 19"])
```

Leave `stores` empty if the device persists each write itself. Otherwise the host permits a single
matching store command. For hardware requiring several commands in order, set `sequence` and list two
to four distinct starts. A failed transfer consumes its place in the sequence.

List extra settings reads in `queries` and settings writes in `controls`. Let the listener stage a value,
then use an action row named `usb_apply` to send up to four control reports to one device. The plugin
should confirm that the same device still has the original value before writing and read it back afterward.

In `equalizers`, name each device by the output the system lists for it, with a key of your own:

```rust
equalizers: &[Equalizer { id: "example", name: "Example DAC", port: EqualizerPort::Usb, outputs: &["Example DAC", "EXAMPLE*"] }],
```

Find the output's name in nori's **Playing on** list. `*` matches any run of characters and case is ignored.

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

### Menu actions, places and device filters

Use `MenuAction::new(id, glyph, kinds)` for a command. Choose `Song`, `Album`, `Artist`
or `Playlist` from `ItemKind`. The ID selects a translated label and identifies the action
in `slots.menu`. With `Permission::Subsonic`, the action appears only for items owned by
the Subsonic account.

For ratings, use `MenuAction::scale(id, glyph, kinds, steps)` with up to five steps.
Choosing step 3 calls `slots.menu` with `"<id>:3"`. Selecting it again sends `"<id>:0"`.

| Placement | Result |
| --- | --- |
| `Place::Artwork` | Supply artwork in the player |
| `Place::SongInfo` | Add lines to song details |
| `Place::PlayerStatus` | Add a line below the output selector |
| `Place::Devices` | Repeat the plugin's rows in **Playing on** without a callback |
| `Place::Search` | Add a group of results to Search |

List shelves in `shelves` instead of `places`. Each ID is unique within the plugin, is the
translation key of the shelf's title and is what `slots.shelf` receives. A plugin that lists
none is never asked for one. nori releases from before shelves and Search run the plugin without them.

Combine device filters to narrow the match. For example,
`DeviceFilter::ANY.name("WH-1000XM*").service(uuid).vendor(id)` requires all three conditions.
Names ignore case and `*` matches any sequence of characters.

### Assets

Declare large files as `Asset { name, url, size, sha256 }`. Use letters, digits, hyphens,
underscores and periods in the name. The first character can't be a period. Encode the
SHA-256 digest as 64 lowercase hex digits.

Wait for `asset-ready` before calling `assets.read`. Downloads wait for an unmetered
connection unless the user allows mobile data for this plugin.

## Rows

Give each control a stable `id`. nori uses it as both the translation key and the storage
key. Changing the ID breaks the link to the saved value. The host can display saved
values while the plugin is stopped.

| Kind | SDK constructor | Stored value or action | Stage input |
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
| Note | `Row::new(id, RowKind::Note)` | Explanatory text | Nothing |
| Link | `Row::link(id, url)` | None: opens `url` | Nothing |
| Page | `Row::page(id)` | None: opens the rows placed on it | Nothing |

For a provider, start a choice row's ID with `home_` when its value changes the Home feed.
For example, YouTube Music reads `home_country` once for all pages of a feed. When the choice
changes, nori replaces the [cached feed](providers.md#what-the-core-does-for-every-provider) for each profile that uses the provider.

`Inputs::rows` contains only switches, choices, segments and levels, in manifest order.
For example, a section heading followed by a switch and a slider puts the switch at
index 0 and the slider at index 1. The slider's `step` determines its decimal places.

Use `.hint(key)` for help text, `.unit(key)` for a level or meter unit and `.glyph(glyph)`
for an icon. Use `.on(page)` to put a row under `Row::page(page)`. Pages can nest.
The page row supplies the title and hint.

The glyphs are `Sparkle`, `Info`, `Share`, `Link`, `Search`, `Heart`, `Download`, `Add`, `Play`, `Tune`,
`Headphones`, `Speaker`, `Battery`, `Touch`, `Timer`, `Gauge`, `Wave`, `Bluetooth`, `Gear`, `Globe`,
`Key` and `Person`. Each client draws them in its own style.

## Strings

Create one file per language in `strings/`, for example `strings/de.toml`.
Use one TOML basic string per line (`key = "text"`). The parser skips other lines.

| Key | Displayed text |
|---|---|
| `name` | The plugin's name in lists and on its page |
| `about` | One line about the plugin |
| A row's `id` | The row's label |
| Option in a choice, segment or flag row | That option's label |
| A `hint`, `unit` or menu action's key | That text |
| Any other key | Words for `notices.show` and `rows.set-status`, with `{0}`, `{1}` for their arguments |

Native clients look up each key in the selected language, then in `en.toml`. If both are
missing, the UI displays the key. The web client uses only `en.toml`. The repository release
tool also reads `name` and `about` from that file.

## Package

A package is a `.noriplugin` file, which is a zip, or a folder with the same files:

| File | Required | What it is |
|---|---|---|
| `plugin.wasm` | Yes | The component, built for `wasm32-wasip2` |
| `strings/<lang>.toml` | No | Translations, one file per language. `<lang>` is ASCII letters, digits, `-` and `_` |
| `icon.png` | No | A PNG, 256 px square, one color on transparent, at most 256 KiB |
| `README.md` | No | What its page shows listeners |

Build the `cdylib` with `cargo build --release --target wasm32-wasip2`. You can run
unit tests on the host. See [the packaging example](plugin-tutorial.md#5-put-the-plugin-in-a-folder).

Use relative paths with `/` separators. Reject `\`, `:`, `.` and `..` components, Windows
device names and trailing periods or spaces. Names must be unique even on case-insensitive
filesystems. The loader ignores extra files but validates all paths.

Design the icon for a single color. The app tints it to match the text. nori omits the
README's first heading and displays paragraphs, lists, headings and code blocks. Link text
remains visible. Inline formatting and tables aren't supported.

## Install checks

A failed installation leaves the existing version intact. Check the refusal code first.

| Refusal | When |
|---|---|
| `Unreadable` | The package, its `plugin.wasm` or its `nori:plugin` section can't be read |
| `Unreadable` | A sound stage has no slot, or an asset has a bad name or sha256 |
| `Unreadable` | A file's name is not a plain relative path, or two differ only in case |
| `Api` | The host does not support the declared [API version](#api-version) |
| `Needs` | It calls host interfaces that this nori does not link |
| `Id` | Its id is not lowercase reverse DNS |
| `UnknownKey` | It overrides a key that nori does not have |
| `Signature` | Its repo's key and signature do not match the package |
| `OtherKey` | It is not signed by the key the installed plugin pinned |

## Extension points

Implement the SDK trait and list its snake-case name in `plugin!`. Unimplemented methods
use the SDK default for that call, such as `None`, an empty result, `unsupported` or the
original input.

| Point | Trait | Methods |
|---|---|---|
| `lifecycle` | `Lifecycle` | `start`, `changed`, `action` |
| `hooks` | `Hooks` | `on`, `served` |
| `provider` | `Provider` | The add form, reads, writes, streams, sign-in and account (see [Providers](providers.md)) |
| `sound-stage` | `SoundStage` | `configure`, `process`, `latency`, `reset`, `save`, `restore` |
| `preparation` | `Preparation` | `begin`, `feed`, `finish` |
| `automix` | `Automix` | `begin-analysis`, `feed-analysis`, `finish-analysis`, `refine`, `plan` |
| `deciders` | `Deciders` | One call for each decider below |
| `slots` | `Slots` | `artwork`, `artwork-failed`, `menu`, `shelf`, `song-info`, `search`, `player-status` |
| `device-control` | `DeviceControl` | `handles`, `state`, `set-noise`, `gone` |
| `lyrics` | `Lyrics` | `lookup` |
| `scrobbler` | `Scrobbler` | `now-playing`, `scrobble` |
| `notification` | `Notification` | `buttons` |
| `account` | `Account` | `id` |
| `onboard-eq` | `OnboardEq` | `read`, `rounded`, `write`, `store` |
| `listening` | `Listening` | `recent-plays` for a provider's **All devices** stats |
| `library-index` | `LibraryIndex` | [Index the account's library](#index-the-accounts-library) for offline search |
| `receiver` | `Receiver` | Control a server queue and play its timestamped audio on this device |

A provider can declare `receiver` to play a server's queue on this device. It needs `server` in
`net` and both `PlaybackRead` and `PlaybackControl`. Native clients start a separate instance
for the active online profile. It has no access to the provider instance's state or nori imports.
An older host ignores this extension, so keep a useful fallback in `source`.

Implement [`receiver.receive`](../../wit/plugin.wit) as an event handler. Open either of two
WebSockets with a path starting with `/` relative to the profile's server address, including
any reverse proxy prefix. The host rejects other origins and redirects. Use a publicly trusted
certificate for HTTPS. Profile proxies, custom headers and client certificates are unsupported.
Return a one-shot wake
for the next deadline. Stop scheduling wakes while idle. A disconnect discards both channels.
On an intentional close, return a single `send` first if the server needs a goodbye.
The host gives it up to 250 ms to flush. Delivery is best effort. Revoking the plugin or
blocking the network closes the sockets immediately.

Send the complete queue and its current position together when the order changes. Use queue
indexes to distinguish repeated songs. The server owns the order even when shuffled.
For timestamped S16LE stereo PCM at 48 kHz, return the channel, packet tag and clock offset.
The host sends matching packets straight to the engine. Clear the old timeline at stream
start and after a seek. End stops accepting packets until the next clear.

A provider that offers recent history without precise dates can implement `Listening` and
declare `listening` alongside `provider`. Return one song per entry, newest first, including
repeats. nori estimates listening time from known durations and leaves out date filters,
activity charts and skips. The snapshot stays out of the library and device history.

`slots` also declares `page`. nori does not call it.

nori shows the items of `shelf` and `search` in the order given. An empty list means there is
nothing to show. A call that traps counts as no answer. Typing on gives up the search before it: its
requests fail with `refused`, so return as soon as one does.

nori reads only the kind and `id` of each item from `shelf` and `search`. It shows its own record of
the item and drops any that is not in the open profile's offline index or cached playlists, so return
the IDs the user's server uses. Provider tracks (`ext-`) are dropped too. In a group, the first member
that has the ID supplies the item.

| | `shelf` | `search` |
|---|---|---|
| Items shown | The first 50 found in the library, among the first 200 different ones | The same |
| Time limit | 15 seconds for all shelves on Home together | 10 seconds for all plugins |
| No answer | The last shelf stays | The last group for the same query stays |
| Asked | When Home opens, at most every two minutes. Sooner after a pull to refresh, a failed call, an answer with nothing from the library, or a change to one of the plugin's rows | When typing pauses |

nori calls one plugin's shelves one after another, so a slow one uses up the time of the next.
It keeps the shelves between starts and shows them before asking again. A device without a network
shows the last shelves and calls no `shelf`. Neither export is called in offline mode or for a jam
guest. With the `Subsonic` permission, neither is called on a profile without a Subsonic server.

`account.id` names the provider's signed-in account. Its value is the same on every device and does not
change while the account lives, such as the service's user id. It is never a display name or a handle.
It answers `None` while signed out.

`lifecycle.start` runs when the plugin is turned on, before any other call. `lifecycle.action` runs for
an action row, a command, a cast target picked (`cast:<id>`), and a notification button of the
plugin's own.

### Index the account's library

Implement [`LibraryIndex`](../../wit/plugin.wit) and declare
`nori_plugin_sdk::plugin!(MyPlugin, MANIFEST, provider, library_index);` when the service
can enumerate every saved artist, album and song with stable IDs. Leave it out for
a public catalog, a search API, recommendations or a list that may silently truncate.
The [working example](../../crates/plugins/fixture/src/library.rs) returns one item per
page and also demonstrates how the host handles a failed or inconsistent walk.

1. Return a nonempty `scope` locally, including offline. It must distinguish servers,
   accounts and selected identities, even when two have the same display name.
   Use stable IDs. Never include a password, token or other secret. Return `None`
   while signed out or when this profile cannot offer a complete library. Changing
   or removing this key retires the previous index.
2. In `state`, report exact counts and a nonempty, single-line revision that changes
   with membership **and** metadata. nori checks it on refresh and before and after
   the walk. Return an error if the service cannot confirm this state. Zero counts
   and an empty final page confirm a genuinely empty library.
3. In `page`, read the requested revision, starting with no cursor. Return at most
   `limit` records in total, each ID once per kind, using the same IDs as ordinary
   reads. A short page may have more. Supply a new nonempty cursor while more remain
   and `None` only at the end. Profiles share one plugin instance, so keep enough
   information in the cursor to resume after another profile's `open`.
4. Return only library metadata. Omit external items, including `ext-` IDs, from
   pages and counts. Never request media or start downloads. Return an error on a
   lost page, expired cursor or changed revision. nori keeps the previous snapshot
   until the complete replacement passes validation.

Ordinary searches can still return catalog hits. They never add rows to this index.
Playlists continue to use the provider's existing reads. Indexing grants no download
permission and makes no audio available offline by itself.

Run `tools/check.sh rust -p nori-core --lib providers::plugin::index::tests` to build
the example for `wasm32-wasip2` and check fresh and reopened profiles, offline search,
account changes and interrupted refreshes.

### Sound stages

Use `Slot::Song` to process individual tracks before a transition. During a mix, each
track has its own instance. Use `Slot::Master` to process the combined signal after the
equalizer and before the soft limiter.

- `process` receives up to 8,192 frames arranged by channel. Return exactly as many samples
  as you received.
- `save` must capture all state that affects subsequent output. The engine restores a checkpoint
  when it renders audio again after a settings change. For a padding-free `Copy` type, use
  `state::save` and `state::restore`.
- `latency` reports processing delay and the output tail after input ends, both in frames.
- `configure` runs when `Inputs` change. Inputs include numeric row values, volume in dB,
  the output route and any available song gain, loudness and preparation data.

Enabling a stage disables offload. Bit-perfect output bypasses stages.

### Deciders

nori computes the default result, then calls enabled `deciders` in the order the user chose.
Each plugin receives the inputs and the latest valid result. It can return a replacement or
`None`. If a replacement fails validation, the call fails or the plugin exceeds its budget,
nori passes the previous result to the next plugin.

| Decider | When nori asks | Budget | What nori checks |
|---|---:|---:|---|
| `shuffle` | Shuffle turned on, or a queue set shuffled | 50 ms | Every index once, starting with the song playing. AutoMix leaves your order as it is. |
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

Each call to `plan` or `refine` has a 100 ms deadline. The first plugin to supply a plan
gets priority. If validation fails, nori falls back to its own plan or analysis.

- Keep transition positions within both tracks and duration between 20 ms and 60 s.
- Match beats when changing tempo and respect the listener's tempo limit.
- Apply echo only where the original plan included it.
- A refined analysis may omit tempo or report 40–250 BPM. Keep cues in order and within
  the track.

### A device's own equalizer

Extend `onboard-eq` for a device that stores an equalizer. nori shows it first in the Equalizer while the
device plays, and lets the listener run the equalizer on it. Each call names a device by its key in `equalizers`.

| Method | What to do |
| --- | --- |
| `read` | Return the curve the device plays now. Fail when a reply is missing or doesn't add up. Never return a flat curve instead. |
| `rounded` | Return the curve exactly as `read` would after saving it, with as many bands as the device holds. nori compares the two value by value. |
| `write` | Have the device play the curve, checking each acknowledgment. |
| `store` | Have the device store what it plays. Succeed only when it said so. |

- In `State`, name the `slot` as the device's maker does. Leave `saving` empty for a model or a slot you
  haven't proven on hardware. nori then shows it as read-only.
- In `Limits`, give the ranges the device plays. nori refuses a curve outside of them and says why.
- Over USB, `write` and `store` can send only what the device's filter lists for them. See
  [the steps of a save and what they check](plugin-host.md#a-devices-own-equalizer).
- To run the whole flow without the device, see
  [Try a plugin without the device](plugin-host.md#try-a-plugin-without-the-device).

### Notification buttons

On Android, `buttons` receives the default buttons and current playback state. Return
`None` to keep the defaults, or return the complete list in display order. Give custom
buttons a glyph and a translated label. A tap calls `lifecycle.action(id)`.

## Host interfaces

Import only the interfaces you need. A missing permission or declaration returns `refused`.
Check the plugin log for the reason.

| Interface | Purpose | Requirement |
|---|---|---|
| `log` | Lines in nori's log, as `plugin <id>: <line>` | Nothing |
| `store` | Small values by key, backed up with the settings | Nothing |
| `cache` | Disposable data with least recently used eviction | `cache_mb` |
| `assets` | Download status and contents of declared files | `assets` |
| `http` | Sequential or concurrent requests with custom methods, headers and bodies | `net` |
| `notices` | Short, localized messages | Nothing |
| `settings` | Saved values, effective values and overrides | `overrides`, to override |
| `rows` | Read values, show status, hide or disable controls | Nothing |
| `session` | Current track, queue, library and playback controls | A permission for each part |
| `subsonic` | The open profile's Subsonic API, signed by nori | `Permission::Subsonic` |
| `timers` | One-shot or repeating callbacks | `Permission::Schedule`, outside an active session |
| `sign-in` | The client's sign-in page for its provider's profile | `signin` |
| `home-filters` | Temporary choices for the provider's Home feed | A `provider.read(home-feed)` running |
| `parts` | Early search matches or the first songs of a long playlist | A `provider.read` running |
| `wake` | Enable or disable wake receivers | `wake` |
| `sockets` | TCP with optional TLS, and UDP | `net`, and `lan` for private addresses and multicast |
| `pipes` | Named IPC stream to Discord | `pipes` |
| `discovery` | mDNS service discovery with results delivered to `hooks` | `lan` |
| `lan-serve` | HTTP endpoints at `/p/<id>/` on nori's LAN address | `lan` |
| `audio-out` | nori's audio into a socket, or served at a LAN URL | A socket it opened, or `lan` to serve |
| `media` | A song's stream and cover URLs for another device | Nothing |
| `cast` | Devices offered in nori's output pickers, and the cast's state | Nothing |
| `bluetooth` | RFCOMM and GATT links to matching devices | `devices` |
| `usb-reports` | HID control replies, pacing and EQ readback state | An open `usb-hid` connection |
| `usb-hid` | HID reports to matching USB devices | `usb`, and the user's permission on Android |

The Rust standard library also imports WASI. The native host supplies randomness, clocks
and an empty environment. Direct WASI access to files, sockets or standard I/O traps.

### Read a Discord message

Pass a declared pipe name to `pipes.pipe.connect`. The host resolves the platform path.
See [pipe permissions and platform checks](plugin-host.md#allowing-pipes).

- Handle `refused` for missing permission or failed ownership checks and `not-found` when
  no program is listening. Android returns `unsupported`. Web rejects packages importing `pipes`.
- Choose a read limit from 1 byte to 64 KiB. Accumulate partial reads until you have a
  complete message. An empty read means end of stream. Split writes larger than 64 KiB.
- Each connect or read waits up to `timeout-ms`, capped at 30 s. A write has 10 s total.
  All instances share an eight-pipe limit. Disabling, removing or updating the plugin
  closes the pipes and interrupts pending I/O.

### Ask a USB device

Call `usb_hid::connected`, open one with `Connection::open` and pair each `send` with a `receive`.

```rust
let device = usb_hid::connected().into_iter().next().ok_or("not attached")?;
let dac = Connection::open(&device.id)?;
dac.send(&report)?;
let reply = dac.receive(500)?;
```

- Put the report ID in the first byte, or 0 for a device without report IDs. A reply comes as the device
  sent it, with its report ID if it has one.
- Handle `refused` from `open` when the user hasn't allowed the device yet, or another plugin has one open.
- Open the device again in each call. nori closes it when the call ends.
- An empty answer from `connected` can also mean the system hides the device or the build omits USB support
  (Flatpak and F-Droid). Web rejects packages importing
  `usb-hid`.

For a device that answers on the control pipe, use `usb_reports::get_report(&dac, feature, id, size)`
after sending. Set `feature` for feature reports and clear it for input reports. The ID must match the
last report sent. The size includes that ID and must be 2 to 1,024 bytes. Windows supports feature
reports only on this path. Use `usb_reports::wait(&dac, ms)` for pauses of up to one second and
`usb_reports::verifying(&dac)` to recognize a readback after writing an EQ, even after a restart.

See [what the host enforces](plugin-host.md#usb-hid).

### Offer filters on Home

For a provider with `feed: true`, call `home_filters::selected()` in `Request::HomeFeed`.
On `None`, return the regular shelves and call `home_filters::offer` with the available
`(id, label)` pairs in display order. Use a unique opaque ID and a display-ready label
for each option. Skip the call when there are no choices. nori supplies **All**.

On `Some(id)`, return the shelves for that choice alone. In a group only the source
that offered the choice receives the request. **All** restores the regular Home,
including other sources and mixes. IDs stay in memory for the session. Use a
`home_` settings row instead for a lasting preference such as country.

### Return results while loading

Use `fetching::send` to create request futures and `fetching::run` to drive them. Poll
independent requests together with `join_all` to run them concurrently.

| Request | What to send early | What happens when `provider.read` returns |
| --- | --- | --- |
| Search | Call `parts.show-search` with playable or navigable matches, including IDs. | The full result replaces early matches. Changing the query discards them. |
| Artist | Call `parts.show-search` with the artist alone in `artists`, their releases and the first of their songs. Older versions of nori ignore it. | The full page replaces the preview. The songs already shown must keep their places. |
| Playlist | Call `parts.show-playlist` before each subsequent request. Include **all** tracks loaded so far, in order. | The full playlist replaces the preview and completes any queue started from it. |

nori shows an artist or playlist preview only when there's no cached page. It never caches partial
results. Always return the complete result, including items you already sent.

## Permissions

A permission lets a plugin use part of the `session` or `timers` interface. The last column shows
the permission label in the Android installer.

| Permission | Allows | Android permission label |
|---|---|---|
| `PlaybackRead` | `now`, `queue`, `queue-length`, `current-profile` | See what plays and the queue |
| `PlaybackControl` | Play, pause, skip, seek, shuffle, repeat, and queue edits | Control playback and the queue |
| `LibraryRead` | `search`, `lookup`, `songs-of` | Search your library |
| `LibraryWrite` | `star`, `add-to-playlist` | Change favorites and playlists |
| `Subsonic` | `subsonic.call` | Use your server's API as you |
| `Schedule` | Timers without an active session | Wake now and then, never while music plays with the screen off |

In a group, `subsonic.call` from a menu action goes to the member the item in `id` came from. Any other
call goes to the group's only member with a Subsonic server. With several it fails with `unsupported`.

`session.add` rejects provider tracks unless the listener allows them in autofill.
`session.clear` removes upcoming tracks and preserves the current track.

## Hooks

Declare each hook in the manifest and include `hooks` in `plugin!`. The host skips event
construction when there are no subscribers.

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

Subscribe to `LyricLine` only if you need line-by-line timing. Each synchronized line
wakes the device during playback. The installer explains this battery cost.

Timers, assets, mDNS, Bluetooth and wake receivers deliver `timer`, `asset-ready`,
`discovered`, `notified` and `woke` respectively without a hook declaration.

Media buttons send `play-pause`, `play`, `pause`, `next`, `previous` or `stop`.
Casting also enables `volume-up`, `volume-down` and `cast-stop`. Choose the volume step
in the plugin. Report a volume to enable the slider and receive `volume:<percent>`.

## Overrides

Declare every override key in the manifest. `settings.override` rejects undeclared keys
and clamps values to the allowed range. A key can name a setting (`crossfadeSec`) or a
tunable parameter without a visible control.

When plugins override the same key, the last enabled plugin in the user's list wins.
Disabling it reveals the previous override or the stored value.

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
| USB devices open at once, over every plugin | 1 |
| USB reports sent, at most one per | 5 ms |
| Frames in a sound stage's block | 8192 |
| Songs in one `session.queue` call | 500 |
| A repeating timer, at most once per | 20 ms |
| Timers without an active session, at most once per | 15 minutes |
| An icon | 256 KiB |

Wasmtime counts fuel separately from elapsed time. Ordinary calls receive 20 billion
units, deciders 2 billion and sound stages 400 million per block. Exhausting fuel fails
the call. The next call starts a new instance. A failed stage stays bypassed until a
seek or track change.

## API version

nori runs plugins built for API 10, the WIT package `nori:plugin@10.0.0` in `wit/`. API 10 changed
the playlist record (a song count that may be unknown, and whether it is saved), so a plugin built
for an older API can't start. Older hosts skip updates built for a newer API.

Host interfaces and extension points can be added under the same API. An older nori refuses a plugin that
imports an interface it lacks, and never calls an extension point it doesn't know.

Changing an existing record, function or export requires a new API. An older host can ignore new
manifest fields such as `cover_sizes`.

An incompatible plugin stays installed with its data, but its profile can't open. nori checks
for a compatible update immediately, even for pinned versions. Repository entries list builds
by API version so the host can select the newest compatible release.

## Repos

A repo is a static `index.json` with its packages, on any host. nori's own repo is nori-plugins' index.

```json
{"name": "Example plugins", "plugins": [{"id": "com.example.balance", "name": "Balance", "about": "…",
  "source": "https://…", "readme": "balance/README.md", "icon": "balance/icon.png",
  "points": ["sound-stage"], "imports": ["types"], "net": [], "category": "playback",
  "versions": [{"version": "0.2.0", "api": 10, "released": "2026-11-02", "url": "balance-0.2.0.noriplugin",
    "sha256": "<hex>", "key": "<hex, 32 bytes>", "signature": "<hex, 64 bytes>"}]}]}
```

| Field | Required | Description |
|---|---|---|
| Top-level `name` | No | The repo's name in the clients' lists, until the user renames it |
| `id`, `name` | Yes | The plugin's id and name |
| `about`, `source` | No | Short description and source URL |
| `readme`, `icon` | No | URLs of its README and icon, absolute or relative to the index |
| `points` | No | Its extension points. nori offers a `provider` on the first screen |
| `imports`, `net` | No | Its host interfaces and hosts, which tell the web client whether it runs there |
| `category` | No | `service`, `device`, `playback` or `other`, its manifest's `category`. Another or none is `other` |
| `versions` | Yes | All published versions, in any order |
| `version`, `api`, `url`, `sha256` | Yes | The version, its API, its package and the package's sha256 |
| `released` | No | The release day, `YYYY-MM-DD` |
| `key`, `signature` | No | Author’s Ed25519 public key and signature over the SHA-256 digest |

nori shows only the versions built for its own API. It checks a package's sha256 before anything else.

### Where nori looks for a repo

For each address entered in **Add repo**, nori uses the first candidate that returns an index.

| The user types | nori tries |
|---|---|
| `user/repo`, or its `github.com` URL | `raw.githubusercontent.com/user/repo/main/index.json`, then the same on `master`, then `user.github.io/repo/index.json` |
| A URL that ends in `.json` | That URL |
| Any other URL, with or without `https://` | That URL, then `index.json` under it |

If `name` is missing, nori uses the GitHub repository name or the hostname.
See `nori_plugin_index::address` for resolution and `Plugins::add_repo` for errors.
Distinguish a network failure from a missing URL or an invalid index.

### Signatures

Sign the **32 raw bytes** of the SHA-256 digest with Ed25519. Include both `key` and
`signature` in the version entry or leave both out. The first signed installation pins
the public key. All updates must use that key. To replace a pinned plugin with a local
file, uninstall it first. Uninstalling removes its local data.

Generate the key once. For subsequent releases run only the second command.

```sh
cargo run -p nori-plugin-sdk --example sign -- new KEYFILE
cargo run -p nori-plugin-sdk --example sign -- KEYFILE PACKAGE
```

The first command makes a key and prints its public half. The second prints the version's `sha256`,
`key` and `signature` fields. Keep the key file safe: every update must be signed with it.

## Installing a package by hand

A local `.noriplugin` file installs as **Unsigned**. Desktop and terminal also accept an unpacked directory.

| Client | Where | What it takes |
|---|---|---|
| Android | **Settings › Plugins › Get plugins**, then **Install from file** | A `.noriplugin` file on the device |
| The desktop app | **Settings › Plugins › Get plugins › Install from file** | Choose a `.noriplugin` file. For an unpacked plugin, use **More (⋯) › Install from folder**. |
| The terminal app | **Settings › Plugins › Get plugins**, then **Install from a file** | The path of a `.noriplugin` file or a plugin folder |
| The web client | **Settings › Plugins › Get plugins**, then **Install from file** | A `.noriplugin` file |

The terminal app also installs one at start: `nori-cli --install-plugin PATH` installs or updates the
package or folder at `PATH` and turns it on. To put a file on an Android emulator, run
`adb push balance.noriplugin /sdcard/Download/`.
