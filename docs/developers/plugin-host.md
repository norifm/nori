# The plugin host

`nori-plugins` installs and runs WebAssembly components on Android, desktop, terminal and iPhone. iOS runs
no code compiled on the device, so the iPhone builds it with the `interpreted` feature: the same
components, in Wasmtime's Pulley interpreter.
The client provides the active profile's network transport, settings and a platform `Client`.
The [web host](#the-web-host) has its own implementation. The iPhone app runs plugins in
Wasmtime's Pulley interpreter (`nori-plugins`'s `interpreted` feature).

For an installation failure, follow the [validation and recovery steps](#how-a-plugin-is-installed).
For a runtime failure, check the [worker's execution budget](#how-a-call-runs) and
[audio stage behavior](#sound-stages-on-the-audio-path). Plugin authors can start with the
[tutorial](plugin-tutorial.md) or [API reference](plugin-reference.md).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/plugin-install-dark.svg">
  <img alt="How a plugin is installed and run" src="diagrams/plugin-install.svg">
</picture>

## The parts

| Part | Where | What it owns |
|---|---|---|
| The API | `wit/` | The `nori:plugin` package: host interfaces, extension points, the `plugin` and `current` worlds |
| The SDK | `crates/plugin-sdk` | The WIT as Rust, the manifest's encoding, `plugin!`, the signing example |
| The index rules | `crates/plugin-index` | `index.json`, the manifest section, package checks, `web_blocks`, README blocks |
| The host | `crates/plugins` | Installing, compiling, workers, host interfaces, safe mode, repos |
| Sound stages in the chain | `crates/player/src/stage.rs` | The master and song slots, inputs, the tap for preparation |
| A device's own equalizer | `crates/devices/src/onboard_eq` | Where the equalizer runs, the fit, the steps of a save and what every client shows |
| Overrides | `crates/settings/src/overrides.rs` | Temporary overrides and tunable settings |
| Providers | `crates/core/src/providers/plugin.rs` | A plugin's `provider` export as a `Provider`, through `Kinds` |
| Desktop and terminal glue | `crates/host/src/plugged.rs` | The `Client` for the desktop and terminal apps, BlueZ and macOS Bluetooth, USB over hidapi |
| Android glue | `android/core/src/main/kotlin/dev/nori/music/plugins/` | `PluginHost.kt`, Bluetooth, receivers, the LAN |
| Casts in the engine | `crates/engine/src/cast.rs`, `cast/deep.rs` | The cast output card, the deep sink pump |
| The web host | `web/src/plugins/` | Plugins in a browser, as JavaScript |

## What is on disk

Look in `plugins/` under the [client's data directory](writing-a-client.md#data-folders-and-single-instances).
Start with these files when diagnosing an installation.

| File | What to check |
| --- | --- |
| `index.json` | Installed plugins in user order, enabled state, repositories, version pins and signing keys |
| `safe` | Incomplete startup or a crash during a call. See [safe mode](#safe-mode-and-the-switch-over-every-plugin). |
| `<id>/package.json` | Package digest, signer, installation ID, repository and pipe permissions |
| `<id>/manifest.bin` | Extracted manifest. The host can list plugins at startup without loading WebAssembly. |
| `<id>/plugin.wasm` | Original component. Translations, icon and README live alongside it. |
| `<id>/compiled-*.cwasm` | Locally compiled code for this package and engine |

For user data, see [store, cache and assets](#the-store-cache-and-assets).

## How a plugin is installed

`Plugins::install_as` accepts a file, folder or repository package. For repository downloads,
`nori_plugin_index::package::checked` verifies the SHA-256 digest and signature first.

1. `package::install` reads the files and the `nori:plugin` section. `package::portable` rejects
   paths that could escape staging or resolve differently across platforms. Reject names
   that differ only by case.
2. Validate the API version, lowercase ID, override keys (`nori_settings::overrides::overridable`),
   assets and sound stage slot. The installation preview stops here. `install_preview` checks
   `PluginPreview::digest` against `package::digest` so the installed files match the preview.
3. Acquire `.install.lock` and run `package::recover`. `Plugins::admits` checks the pinned key
   against the installation record, falling back to the local index for legacy installs.
   Updates also require an existing installation. Write the package and `manifest.bin` to
   `.<id>.staged/`. Hold the lock through the final index update to serialize concurrent installs.
4. Compile the component with `runtime::component`. Imports missing from `runtime::LINKED`
   produce `Refusal::Needs`.
5. Under the store lock, rename the old folder to `.<id>.old/` and move the staged folder into
   place. This rename commits the install. Move `store/`, `cache/` and `assets/` across.

If interrupted before the final rename, recovery restores the previous version. After the rename,
recovery finishes moving data into the new version. It removes abandoned staging folders and
preserves conflicting files in the old folder. Never overwrite the new version's data.

Both hosts use `nori_plugin_index::standing::installed_over` to preserve order, enabled state
and version pins on update. New plugins start enabled at the end of the list. A startup failure
leaves the package installed and records the error in the log.

### Compiling

`runtime::engine` creates a single Wasmtime engine on demand. Cranelift compiles locally
with fuel accounting enabled. In `dist` builds it optimizes for size.

[`runtime::compiled`](../../crates/plugins/src/runtime.rs) derives the filename from the
package digest and Wasmtime compatibility hash. A new package or incompatible engine
requires recompilation. Replace files by rename because another instance can still have
the old file mapped. The old `compiled.cwasm` and `compiled.key` files are obsolete.

## How a call runs

Each plugin has a `Worker` thread named `plugin <id>`. Lifecycle plugins start when enabled.
Other workers start on the first call. Load or compile the component on the worker before
processing its first job. Blocking HTTP stays on that thread, off the core's executors.

| Condition | Behavior |
|---|---|
| Trap or exhausted `runtime::CALL_FUEL` | Fail the call. Recreate the instance on the next job, rerun `lifecycle.start` and replay provider initialization through `Worker::opens`. |
| Decision deadline | Use `worker::DECIDE_FUEL` and `Plugins::within`. `Tasks::block_within` limits the caller's wait. After the deadline, use the built-in decision and discard late results. |
| Canceled request | Skip queued jobs whose caller has gone away. For active jobs, `host::Caller` cancels pending HTTP and rejects further requests. |
| Memory pressure | Each store permits up to 256 MB and 16 instances. |
| WASI imports | `runtime::wasi` provides randomness, clocks and an empty environment. Other WASI imports trap. |

For a provider, cache the sign-in and form metadata in `Worker::provider_info`.
Wait up to `INFO_WAIT` for that first response and retry missing metadata on the next lookup.
Synchronous readiness and profile rules use `ANSWER_WAIT`. On timeout, treat the form as ready
and use the default rules until `Client::rules_settled` delivers `Said::Rules`.

The host owns song preparation workers. Settings reference them weakly to avoid a cycle.
Dropping `Host` releases discovery, LAN endpoints, audio and casts via `Lan::forget`.
This happens on disable, uninstall, update or a failed call.

### The store, cache and assets

| Directory | Contents | Limit and eviction |
| --- | --- | --- |
| `store/` | One file per key. The host reserves `nori/row/` and `nori/override/`. | 1 MB total (`store::STORE_CAP`). Reject writes over the limit. |
| `cache/` | Reusable data keyed by the plugin | Evict least recently used keys to meet the manifest quota. |
| `assets/` | Downloads addressed by SHA-256 | Hash each 4 MB range as it arrives. On metered networks wait for `Plugins::allow_mobile_assets`. |

Updates preserve all three directories. Uninstall removes them. Serialize both operations
with the install lock so a pending update can't bring back a removed plugin.

**Prevent stale writes.** A provider handle can outlive an update. On each access,
`Store::of_install` checks the installation ID under the store lock. A stale worker loses
access even if the replacement has the same plugin ID. Keep the lock outside the plugin
directory so the installer can move the directory without losing synchronization.

**Recover an interrupted restore.** [`store.rs`](../../crates/plugins/src/store.rs) uses
that lock for writes, snapshots and restores. Stage a restore in `.store.new/` before
renaming the current store to `.store.old/`. If staging fails, the original stays intact.
If the process stops between renames, the next lock holder restores the old directory
before reading or moving it.

## HTTP, sockets, pipes and the proxy

Choose the transport by what the plugin needs to reach.

| Transport | Routing | Access check |
| --- | --- | --- |
| `http.fetch`, `http.start` | Active profile's pooled `Transport` | Manifest `net` entries and the resolved addresses |
| Sockets | Direct connection, including UDP | Host and LAN permissions. TLS uses rustls with webpki roots or a pinned certificate. Only private endpoints can skip verification. |
| Application pipes | Local Discord IPC | Manifest name, user permission, current installation and peer identity |

For HTTP, `server` covers the active profile's server hosts (`Library::server_urls`).
`*` requires user approval (`any_host`) and all resolved addresses must be public.
Private addresses require the corresponding LAN permission. See the [manifest](plugin-reference.md#manifest).

The plugin worker starts each `http.start` request immediately through the platform transport.
Up to 16 requests can be in flight at once. Collect responses with `wait` and `take` before
returning. The host cancels unclaimed requests at the end of the call.

The [profile proxy](writing-a-client.md#the-profiles-proxy) applies to nonlocal HTTP requests.
Without a profile proxy, Android uses the system proxy. Desktop and terminal use
`ALL_PROXY`, `HTTPS_PROXY` or `HTTP_PROXY` with `NO_PROXY` exclusions. `nori-http` supports
HTTP CONNECT and SOCKS5.

### Allowing pipes

Only Discord IPC names are valid (`manifest::app_pipe`). Discord can identify the account
and let the plugin set activity. Discord handles any further consent.

1. The installer records the manifest's pipe names, granted subset and `PackageId` in
   `package.json`. `install_preview` verifies the digest against the preview before granting
   the displayed names.
2. An update signed by the same key retains only previously allowed names still declared.
   Other installs without a prompt, including unsigned updates, start with no grants.
3. Display `pipes_asked` on the plugin card. Pass the displayed names and `package_id`
   to `allow_pipes`. Under the install lock, `package::allow` rejects a stale digest or signer.
   Restart the running plugin to pick up the change.
4. On connect, compare `package::Code` with the record, including the installation ID.
   Reinstalling identical bytes still creates a new installation. Compile under the plugins
   folder lock and verify the manifest so new code can't inherit an earlier manifest's access.

[`pipes.rs`](../../crates/plugins/src/pipes.rs) checks access on connect, read and write.
A plugin can hold eight connections across all instances, including pending connects.
Each read or write transfers at most 64 KiB. Connect and read timeouts are capped at 30 s.
The entire write has a 10 s deadline, including partial writes.

| Platform | Requirements |
| --- | --- |
| Windows | Open `\\.\pipe\<name>` with overlapped I/O and identification-only access. Check the server process token against the current user and its start time against the open time to detect PID reuse. Retry busy instances at 100 ms intervals within the original deadline. |
| Linux and macOS | Search absolute paths in `Side::pipe_folders`, including Flatpak and Snap subdirectories. Check ownership and write access along the path, reject symlinks, and verify socket and peer ownership (`SO_PEERCRED` or `getpeereid`). Sticky `/tmp` is allowed. |
| Android | Return `unsupported` and leave `pipes_asked` empty. |

### Stopping a plugin during I/O

Call `Plugins::stop` before replacing or removing a package, disabling it, restoring it
or changing grants. Disabling all plugins also stops each worker.

- Under the workers lock, `Open::stop` advances the generation. A worker captures its
  generation before reading the plugin. After a stop it can't open another pipe, even if
  it recreates its Wasm instance.
- Register a pending connect while holding the same lock used by stop. Check `Plugins::runs`
  and the generation on each attempt. All candidate paths share one deadline.
- `Open::close` cancels pending Windows I/O or shuts down Unix sockets to wake `poll`.
  Wait for connects, reads, writes and closes to finish before returning. Concurrent stops
  must both wait. An interrupted read returns `refused` even if the socket buffered data.
  Leave connections from newer workers alone.

### The trust model

Use one process per data folder, including in script mode. The locks serialize operations
inside that process. The host assumes other programs running under the same account are trusted.

- Peer checks establish ownership. They can't distinguish Discord from another program
  running as the same user.
- Wasmtime loads locally compiled native code. The cache filename identifies the package
  and engine but can't authenticate bytes written by another process. Keep the plugin
  directory private. nori only downloads WebAssembly packages.

For Flatpak, choose the override matching your Discord installation. With native Discord,
start Discord first so the socket exists when Flatpak starts nori.

```sh
# Discord installed through Flatpak
flatpak override --user --filesystem=xdg-run/app/com.discordapp.Discord:create fm.nori.nori

# Native Discord
flatpak override --user --filesystem=xdg-run/discord-ipc-0 fm.nori.nori
```

## Sound stages on the audio path

`Plugins::stages` makes a `stage::Maker` for each enabled plugin with a stage, compiled at first need.
Each chain gets its own `Stage` on the engine thread. All host imports trap so audio processing
can't block on an external call.

- Pass one `list<f32>` per block and require the same length back. The SDK exports `process` and
  `save` directly (`stage_abi`). The host reads plugin memory without allocating per block.
- A trap or exhausted `BLOCK_FUEL` bypasses the stage until the next seek or track change.
  Reset creates a fresh instance.
- Copy `nori_player::stage::Inputs` only when a value changes. Treat row, volume and route
  updates as sound changes.
- After a splice the stage is reset and run over at least a second of the music before it is heard
  again. nori doesn't call `save` and `restore`. A stage that swings on its own, such as a tremolo,
  goes on from another phase.

### Song preparation and AutoMix analysis

`nori_player::stage::Tap` copies decoded audio into a nonblocking feed for `preparation` and
`automix` plugins. Drop excess samples if the feed is full. Stop copying once no plugin needs
the track.

The `nori-prepare` thread (`prepare.rs`) runs an instance of each interested plugin.
It wakes when the feed is half full or the song ends. Cache results for the last four songs
and pass them to the corresponding stage as song metadata.

## Hooks, timers and wakes

Check `Plugins::hears(hook)` or `Plugins::follows()` before constructing an event.
The host rebuilds the subscription bitset when plugins change. `hooks.rs` derives playback,
song, queue and route changes from client `Moment` values.

| Subscription | When the host does work |
| --- | --- |
| Synced lyrics | Wake at each line, even with the screen off. Cancel pending wakes on pause, seek or track change. The installer discloses this battery cost. |
| Output picker | Report open and close transitions through `Plugins::output_picker`. Limit discovery to the open picker. |
| Timers | Ineligible timers wait on `Gate` without scheduling a wake. `Client::watch_screen` runs only for an `always` timer. |
| Commands and system events | Use `Client::commands` and `Client::wake` to register only the receivers enabled plugins need. |

Android leaves `PluginBootReceiver`, `PluginBluetoothReceiver` and `PluginCommandReceiver`
disabled by default. Sending `dev.nori.music.RUN_COMMAND` requires
`<applicationId>.permission.RUN_COMMAND`. Linux clients own `fm.nori.Commands` on the
session bus only while a plugin supplies commands.

## Overrides

Use `Settings::effective` for runtime behavior. Use stored settings when displaying or saving
the user's preferences. `nori_settings::overrides::Layer` applies enabled plugins in list order.

Rebuild the layer when an override or row changes, or a plugin moves, changes state or disappears.
If the effective values change, `layer_changed` tells the client to recompute
`nori_engine::core::settings(stored, layer)`. Never read the layer on each audio buffer.

## The LAN and casts

`lan` covers private IPv4 and IPv6 ranges, link-local, loopback and LAN multicast.
Every address for a private hostname must qualify.

- `discovery.browse` shares an mDNS search per service type. Use Android NSD or desktop
  `mdns-sd` and stop when the last subscriber leaves.
- `lan-serve` listens on a system-assigned port while a plugin serves HTTP or audio.
  `/p/<id>/...` invokes the plugin's `served` hook. Keep this listener separate from the
  signed remote-control endpoint.
- `cast.offer` adds devices to the output picker and remote device state. Selecting one
  calls `action("cast:<id>")`. Only one plugin can cast at a time.
- `audio-out` supplies a `Sink` to `Plugins::set_cards`. By default a dedicated thread sends
  audio about half a second ahead through the plugin socket or HTTP `/a/<encoding>`.

nori's own DLNA and Chromecast casters (`crates/plugins/src/casters`) use the same host as a
plugin under the ids `nori.dlna` and `nori.chromecast`. Each runs native code on its own thread. It
hears the output picker only while `castDevices` is on. It hears the player only while it casts.
The `community.dlna` plugin, which the DLNA caster replaced, is turned off when nori starts: while it is
on the caster stands aside, so a renderer is offered once.

A renderer may take seconds to start a song, and until it says PLAYING it may refuse a seek or stop when
told of the next song. The DLNA caster waits for PLAYING before it sends either, and takes a STOPPED
before that as the renderer still starting for the first seconds.

Their sound mode serves `/a/wav` as LMS-uPnP serves its continuous stream: chunked, with what was
sent kept so a renderer that reopens it at an offset reads the same bytes. Renderers built on
Android's player wait for 2 MiB (12 s of 44.1 kHz WAV) before they play and stop to rebuffer at 2 s,
so the sink asks the engine's pump for a `Lead`: 12.5 s at once whenever a renderer starts the
stream, then 4 s kept once it has played down to that. A skip or seek is heard 4 s later. The
original-file mode relays each song through `/f/<n>` in ranged pieces, as servers such as
Navidrome refuse the HEAD that renderers send first.

With `Card::Elsewhere` the local output goes silent while the queue tracks the remote device.
Resume locally at the remote position when casting ends. A sink disables phone offload.
Android shows the target in its media session and holds a Wi-Fi lock during streaming.
For a deep sink, hold the lock only during bursts.

### Deep sinks

Use `pace.deep` for receivers that can buffer tens of seconds of audio. The plugin discovers
the device, opens the socket, calls `audio-out.to-socket` and starts casting. The engine
handles subsequent transfers so the CPU and radio can sleep between bursts.

Firmware and host share [`nori-sink-protocol`](../../crates/sink-protocol/src/lib.rs)
(`no_std` with `alloc`). The following tables describe version 3.

Every frame is a `u32` length of the bytes after it, a kind byte, then its fields, all little-endian.
Strings are a `u16` length and UTF-8. An option is a byte (0 none, 1 some) and the value. Byte payloads
run to the frame's end. A frame is at most 1 MiB.

The host sends `Hello` and waits 3 s for `Caps`. Nothing else comes first. Then it sends `Depth`, and a
`Format` before the first audio. These are the host's frames:

| Frame | Kind | Fields | Meaning |
|---|---|---|---|
| `Hello` | 0x01 | `version: u16` | The first frame, which `Caps` answers |
| `Depth` | 0x02 | `ms: u32` | How much to hold, asking for more when under half of it |
| `Format` | 0x03 | `rate: u32, channels: u8, bits: u8, codec: u8` | The format of the audio after it |
| `Audio` | 0x04 | Samples | PCM in whole frames, interleaved |
| `Encoded` | 0x05 | Bytes | One whole FLAC or MP3 frame of the file |
| `Gain` | 0x06 | `db: f32` | The gain of the encoded song that follows |
| `Flush` | 0x07 | `seq: u32, keep: option<u64>` | Drop what is held past stream frame `keep`, or all of it |
| `Pause` | 0x08 | None | Stop at once, keeping what is held |
| `Resume` | 0x09 | None | Go on playing |
| `Ramp` | 0x0a | `target: f32, ms: u32` | Fade linearly to `target`, 0 to 1, over `ms` |
| `Volume` | 0x0b | `gain: f32` | The user's volume, 0 to 1, heard at once |
| `Cover` | 0x0c | `id: u32`, JPEG | A cover at the size `Caps` asked |
| `Now` | 0x0d | `id, title, artist, album, duration_ms, cover, at_ms` | The song that follows, and where in it the audio starts |

In `Format`, codec 0 is PCM, 1 is FLAC and 2 is MP3. `bits` is PCM's width (16 or 24), or 0 for an
encoded codec. 24-bit PCM is packed in 3 bytes. A FLAC song's first `Encoded` frame is `fLaC` and its
STREAMINFO block. `Gain` comes only before encoded songs: in PCM, nori applied the gain to the samples.
The device answers `Flush` with `Flushed` and `Status`, and `Pause` and `Resume` with `Status`. A
`Cover` comes once, before the first `Now` that names it. The host fits `Depth` to 90 % of
`buffer_bytes` at the format, and asks for 250 ms while a sound page is being tuned.

These are the device's frames:

| Frame | Kind | Fields | Meaning |
|---|---|---|---|
| `Caps` | 0x81 | `version: u16, buffer_bytes: u32, max_rate: u32, bits: u8, decodes: u8, cover: option<u32>` | What the device can do |
| `Want` | 0x82 | `frames: u32` | Send this many frames more, in place of any credit left |
| `Status` | 0x83 | `played: u64, held: u32, delay_us: u32` | Frames played since `Hello`, frames held, the delay after the buffer |
| `Flushed` | 0x84 | `seq: u32, played: u64` | Flush `seq` is done |
| `Press` | 0x85 | `button: u8` | A button: 0 play-pause, 1 next, 2 previous |
| `Volume` | 0x86 | `gain: f32` | Its own knob, which sets the cast's volume |
| `Seek` | 0x87 | `ms: u32` | Go to `ms` in the song playing |

In `Caps.bits`, bits 0 and 1 advertise 16-bit and 24-bit PCM. In `Caps.decodes`, bits 1
and 2 advertise FLAC and MP3. `cover` requests a square image with that side length in pixels.

#### Implement a receiver

1. Keep reading the socket even when the audio buffer is full. Reply to `Hello` with `Caps`.
   Keep audio, `Format`, `Gain` and `Now` in a FIFO indexed by stream frame. Apply changes
   when playback reaches their position.
2. Below half the target depth, send one `Want` and a `Status`. Each request replaces any
   remaining credit. The host may exceed credit by less than one encoded packet to preserve
   packet boundaries. It then sleeps until the device, engine or socket wakes it.
3. Prioritize control messages. The host limits its send buffer to 64 KB. Pause and resume
   immediately. Report `Status` on `Pause`, `Resume`, `Depth` and `Flush` and with every
   `Want`. Between reports the host estimates position from its clock.
4. On `Flush` truncate audio and metadata at `keep`, or clear both if absent. Discard frames
   already played. A seek drops the entire buffer. A sound change retains audio up to the
   regeneration point. Expect fresh format and applicable metadata before the next audio.
5. Apply fade × volume × song gain. Send `Press` and `Volume` for physical controls.
   The host routes button presses through media button deciders and doesn't echo the knob
   value. Only send `Seek` to a host advertising version 3 or later.

When no rate is requested, preserve each track's channel count and sample rate up to
`max_rate`. Change formats between songs, never during a mix. If the receiver supports the
codec and `nori_player::policy` permits offload, send encoded packets, ReplayGain via `Gain`
and fades via `Ramp`. Seek by file index or bitrate. Gapless MP3 playback uses PCM because
the protocol doesn't transmit encoder padding.

`Now` includes the starting offset. Send a cached JPEG once before its first reference.
If the image is missing, fetch it in the background for the next track on the album.

## Device control

A plugin reaches only the Bluetooth devices its manifest's filters match. Each client gives the host
its platform's Bluetooth as a `Bluetooth` (`bluetooth.rs`), with `Plugins::use_bluetooth`:

- Android uses `BluetoothSocket` and `BluetoothGatt` (`PluginBluetooth.kt`).
- Linux uses BlueZ over the system bus (`crates/host/src/bluez.rs`).
- macOS uses IOBluetooth and CoreBluetooth (`crates/host/src/macbt/`). IOBluetooth reports on the main
  thread's run loop, so the terminal app runs itself on another thread
  (`nori_host::beside_main_run_loop`).

Start monitoring Bluetooth connections only while an enabled plugin has device access.
Android requests `BLUETOOTH_CONNECT` on installation. With no subscribers, release the
receiver, bus connection and thread.

On connection, call `handles` in plugin order for matching `device-control` plugins.
The first match owns the connection. Request `state` on connect, on notifications and
after `set-noise`. Render the batteries, noise controls and plugin card from `Plugins::controlled`.

Retry unclaimed devices and broken channels over the next 30 seconds and on foregrounding.
Limit consecutive channel recoveries to three.

## USB HID

A plugin sends HID reports only to the USB models its manifest's `usb` filters name. Each client hands
the host its platform's USB as a `UsbHid` ([`usb.rs`](../../crates/plugins/src/usb.rs)), with
`Plugins::use_usb`:

- Direct Android builds use `UsbManager` in [PluginUsb.kt](../../android/app/src/usb/kotlin/dev/nori/music/plugins/PluginUsb.kt).
  Only **Allow USB access** on the plugin or Equalizer screen requests permission for a device.
  F-Droid builds omit this backend.
- Desktop and terminal use hidapi (`crates/host/src/usb.rs`), which needs no prompt.

nori doesn't watch for USB devices. It lists them when a plugin calls `connected` or `open`, and when a
plugin's page opens on Android. With no plugin declaring a filter, the platform's USB is never asked.

A wrong report can reset or hang a device, and a plugin is someone else's code. This is what the host
enforces, whatever the plugin does:

| Rule | Where |
| --- | --- |
| Only an attached device of a model in the manifest, on the HID interface it names | `Bus::open` |
| Never a keyboard, mouse or security key. On Android and Linux, only a device with an audio interface. macOS and Windows don't say. | `UsbHid::open` |
| Outside a save or settings action, only reports matching `reads` or `queries` | `Bus::send` |
| A report that changes the device, its filter's `writes` and `stores`, only in its step of [a save the listener confirmed](#a-devices-own-equalizer) | `Bus::send`, `Session::step` |
| At most four `controls` reports to one device per tap of the `usb_apply` action. External commands never receive this grant. | `Plugins::act`, `Bus::send` |
| Control replies with the ID of the last report sent and the requested size | `Bus::get_report` |
| One device open at a time over every plugin, closed when the call that opened it ends | `Bus::let_go`, from `worker::attempt` |
| At least 5 ms between reports, at most 1,024 bytes each and at most 1 s waiting for a reply | `Bus::send`, `Bus::receive` |
| Turning off, updating or removing the plugin closes its device before the switch returns | `Plugins::stop` |

Installation fails when reads (including `queries`) overlap any write, store or control, or when
writes overlap stores. A control may share a command with an EQ save, such as a preset selection.
The host trusts the manifest that a report listed under `reads` or `queries`
changes nothing, so review those against the device's protocol. A device can also misbehave on a harmless
report.

### Let a Linux user open a DAC

Linux gives `/dev/hidraw*` to root. Add a udev rule for the DAC, with the DAC's vendor ID in place of `1209`, then plug it in again.

```sh
echo 'KERNEL=="hidraw*", SUBSYSTEM=="hidraw", ATTRS{idVendor}=="1209", TAG+="uaccess"' |
  sudo tee /etc/udev/rules.d/70-nori-dac.rules
sudo udevadm control --reload
```

The rule works once `getfacl /dev/hidraw*` lists your user for the DAC's node. Flatpak builds omit
the `usb-hid` feature and request no access to HID devices.

### Try a plugin without the device

Build the desktop or terminal app with `--features fake-usb`. It then speaks to a program that simulates the
device instead of the computer's USB, and takes the output you name for the one playing:

```sh
NORI_FAKE_USB=127.0.0.1:7070 NORI_FAKE_OUTPUT="USB: Example DAC" cargo run -p nori-cli --features fake-usb
```

`nori_plugins::testing::SocketUsb` documents the lines the program answers. The feature is off in releases.

## A device's own equalizer

A DAC or headphones can store an equalizer that plays whatever the source. A plugin extending `onboard-eq`
speaks for such a device. It says which outputs it is, what it can hold and how its curve is read and stored.
[`onboard_eq`](../../crates/devices/src/onboard_eq.rs) does the rest for every client:

- `Plugins::onboard_eq` makes the one controller. The client tells it the playing output (`route`), draws the
  `OnboardView` it hands back and passes on taps.
- A plugin is known to speak for an output by the `equalizers` in its manifest. Its code starts once such an
  output plays. With no such plugin, nothing shows and no device is asked.
- While the equalizer runs on the device, `Layer::onboard_eq` leaves nori's own out of the engine's settings.
  Other effects stay. A cast has nori's equalizer, as the device isn't playing.
- The choice is kept per output with the plugin it was made with. It comes back with that plugin alone.
- The device is read when it starts playing and when the equalizer opens. Nothing polls it.

A save runs these steps in one session, which holds the device open:

| Step | What nori does |
| --- | --- |
| Preview | Fits nori's curve within the device's limits, has the plugin round it (`rounded`) and shows the error. Nothing is sent. |
| Confirm | Only the listener's confirmation starts a save. |
| `read` | Stops if the device, its curve or its slot is another than the one previewed. |
| `write` | Lets through the filter's `writes`, at most 64 reports. |
| `read` | Stops unless every value and the slot read back as previewed. |
| `store` | Lets through one report of the filter's `stores`. |
| `read` | Says **Saved** only when the plugin reported success and the curve reads back the same. |

Leaving the output, turning the plugin off or removing it ends the session before its next report. nori's own
equalizer is back at once. A device whose `saving` says `restarts` may leave the bus as it stores. nori waits up
to 15 s for it, plays on with its own equalizer meanwhile, and sends it nothing but reads afterwards.

### What a plugin can still get wrong

- **The read back is the plugin's.** nori compares what the plugin says before and after. A plugin that decodes
  a reply wrongly in the same way both times passes the check.
- **A listed write is a write.** A filter's `writes` can name a report that resets the device. nori limits when
  and how many are sent, not what they do. Name the narrowest start the protocol allows.
- **An update can add writes.** nori lists them on the plugin's page, and still asks before each save.
- **Stored or only played.** A read can't tell the device's memory from its flash. nori takes the plugin's word
  that the device acknowledged the store.
- **Bluetooth isn't gated.** Over RFCOMM and GATT nori orders and checks the same steps, but it can't hold back
  what the plugin sends.
- **Other programs.** Another app or a button on the device can change it between two steps. The reads before and
  after a store narrow that window without closing it.

<a id="safe-mode-and-the-switch-over-every-plugin"></a>

## Diagnose a disabled plugin

[`safe.rs`](../../crates/plugins/src/safe.rs) memory-maps and locks `plugins/safe`.
It marks active calls, including compiled code loading. Clear the mark while waiting for
HTTP, a socket or a channel so termination during a wait doesn't implicate the plugin.
A second process can't read or update these marks.

| Previous run | What happens on startup |
| --- | --- |
| Stopped in a marked call | Disable that plugin, log the failure and show `Stopped::Crashed`. `take_safe_start()` returns `SafeStart::Crashed` once. |
| Never reached `started()` and no plugin was marked | `SafeStart::AllOff` pauses all plugins for one launch. Individual switches stay unchanged. |
| `Client::last_exit` reports `LastExit::Killed` (Android API 30+) | Disable a plugin only for a panic during its call. |

To isolate a problem manually, turn off **All plugins** (`pluginsOff`). `Plugins::running()`
becomes empty and overrides stop applying. `Plugins::report()` lists active plugins and
overrides for Android reports and the performance build's self-test.

## Backups

[`kept.rs`](../../crates/plugins/src/kept.rs) snapshots each store with its package identity
under the plugins folder lock. Save order, version, repository, switches and store.
Exclude the cache, downloaded assets and pipe grants. Users must approve pipes again.

1. If the restored settings disable plugins globally, stop them before restoring packages.
2. Read `Plugins::identity` before fetching. Skip a conflicting author entirely, preserving
   the installed plugin and its data. A signed package must match the backup's key.
   Unsigned packages must match the digest or originate from the same repository.
   Legacy installations use the files' digest and on-disk index.
3. Request the saved version, falling back to the newest compatible repository version.
   Keep the same signing status. Users reinstall file-based plugins manually.
4. Under the install lock, `admits` rechecks author, manifest ID and the existing installation.
   Disable the plugin before swapping the package or restoring its store. Recheck the
   installation even when no download was necessary.
5. Restore order, version pins and switches only for installations that still match the
   restored stores. A concurrent replacement must never receive another plugin's data.

## The web host

The web client (`web/src/plugins/`) runs a plugin as JavaScript. When you open a package,
`install.ts` loads `@bytecodealliance/jco-transpile` (4 MB) and converts the component once.
After you confirm the install, the browser saves the code in IndexedDB with the plugin's store.
At startup, `nori-plugins` in `localStorage` tells the client whether it has plugins to load.

- `nori_plugin_index::web_blocks` checks both the repo listing and the package. Lifecycle, hooks,
  sound stages, slots and overrides run. The browser grays out unsupported plugins and explains why.
  A plugin can import the repeat type alone from the session. When the index lists the session,
  the browser checks the generated bindings before asking you to confirm the install.
  A plugin that calls a session function still needs a native client.
- Run blocking host calls in a dedicated worker (`runner.ts`). `wasi.ts` supplies clocks
  and stderr. `settings.stored` and `effective` return no value because the worker can't
  synchronously query the core.
- The core, in a worker of its own, asks the page for shelves and search groups
  (`crates/web/src/companions.rs`): `pluginAsk` goes to the plugin's worker, and its answer comes back
  through `plugin_items`. A plugin's titles are its `en.toml` ones.
- Run sound stages in the AudioWorklet (`stage.ts` and `web/src/worklet.ts`) after volume.
  The route is always `speaker`. The worklet doesn't compensate for `latency`.

### When a web plugin can't reach a service

Browsers restrict cross-origin requests and headers such as `Origin` and `User-Agent`.
[`web/serve.py`](../../web/serve.py) proxies HTTPS requests to public addresses via
`/plugin-http`. Check that `/plugin-http?ping` and proxied responses include
`X-Plugin-Http: 1`. The core also checks this header when retrying blocked requests
(`crates/web/src/fetch.rs`), including Spotify imports and NetEase lyrics.

Without that route, plugins requiring remote hosts report `OtherSites`, installation
requires a local file and Playlists hides Spotify import. The worker uses
`nori_plugin_index::package` for the same digest and signature checks as native clients.

## Rules that hold

- With plugins disabled, skip engine creation, compilation, worker threads and event delivery.
- Keep blocking calls off core executors and the audio path. Check for per-block allocations
  and unnecessary copies when changing sound stages.
- Preserve stored user settings across overrides.
- Keep package validation, update behavior and browser compatibility rules in
  `crates/plugin-index` so native and web hosts agree.

## Where to change things

- **A new host interface or call.** Add it to `wit/host.wit` or `wit/net.wit` and to the `plugin` and
  `current` worlds. Link it in `runtime::linker` and `runtime::LINKED`, and implement it on `Host`. Add it to
  `WEB_IMPORTS` in `crates/plugin-index` if the web host answers it. Update the fingerprint in
  `tests/api.rs`. The API version stays.
- **A new extension point.** Add its interface to `wit/plugin.wit` and to the end of the `current`
  world's exports, not to `plugin`. Add it at the end of `POINTS`, whose order is the manifest's bits,
  and of `POINTS` in nori-plugins' `tools/pack.py`. Look it up in `runtime::Exports`. The API and the
  package version stay. The WASI stubs match imports by exact name, so a new package version would
  stop every plugin built before.
- **A changed record, function or export.** This is a new API. Raise `API` in
  `crates/plugin-index/src/section.rs` and in the SDK's `manifest.rs`. Raise the package version in
  `wit/` and in the export names in the SDK's `build.rs` and the host's `stage.rs` and `runtime.rs`.
  Then release every plugin for the new API.
- **A new row kind.** Add it at the end of `RowKind` in the SDK, in `crates/plugins/src/manifest.rs`
  and in `ROW_KINDS`, then draw it in every client that runs plugins.
- **A host call an older nori lacks.** `section::runs` accepts only the current API, so every plugin
  is built for it and may use every call it has. A call added later without a new API reaches only
  newer hosts: `runtime::missing` names the interfaces a plugin calls that this host doesn't link.
- **A new manifest field.** Write it after the last group in the SDK's `manifest::write`, so a manifest
  written before it reads as declaring none. Read it in `crates/plugin-index/src/section.rs` and
  `crates/plugins/src/manifest.rs`.

## Tests

Run the host's tests with `cargo test -p nori-plugins`. They build the test plugin in
`crates/plugins/fixture/` to wasm, so they need `rustup target add wasm32-wasip2`. `tests/lan.rs` also
needs an IPv6 interface with multicast.

- `tests/api.rs` pins the WIT's fingerprint to the API version. It fails on any WIT change until the
  fingerprint, or the API, follows.
- `tests/host.rs` runs the fixture through the host: install checks, stages, overrides, HTTP and safe
  mode. The other files in `tests/` each cover one area: the LAN, devices, the session and each
  extension point.

Run the relevant integration test when a change affects another crate.

```sh
cargo test -p nori-player --test pipeline stage       # stages in the chain, on the virtual clock
cargo test -p nori-automix mixing                     # what nori checks of a plan and a refinement
cargo test -p nori-settings overrides                 # values overridden without being written
cargo test -p nori-engine --test engine another_card  # a card swapped mid-song plays on
cargo test -p nori-backup                             # a backup's round trip with plugins
```

For the test tiers and the local server, see [Testing](testing.md).
