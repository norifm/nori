# Architecture

nori is one Rust core with a thin client for each platform. Every decision lives once, in Rust, and is
tested there. A client draws, holds the words, and wires the operating system: its audio output, HTTP
client, media controls and permissions. This page covers every client.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/layers-dark.svg">
  <img alt="nori's layers: the clients, nori-host, nori-core, nori-engine and the platform output" src="diagrams/layers.svg">
</picture>

Android calls the core and the engine directly from Kotlin. The desktop app, the terminal app, the iPod
app and the web client share `nori-host`, which holds the core and the engine for them. Android is
moving onto `nori-host` too.

## The parts

The crates fall into five groups. [AGENTS.md](../../AGENTS.md) lists every crate with one line each.

### The clients

| Client | Language | Where |
|---|---|---|
| Android | Kotlin, Compose | `android/app/` (UI), `android/core/` (service, no UI), `crates/android` |
| The desktop app | Rust, Slint | `crates/desktop`, `crates/desktop-ui` |
| The terminal app | Rust, ratatui | `crates/cli` |
| The iPod app | Swift, UIKit | `ios/`, `crates/ios` |
| The web client (in development) | Svelte, TypeScript | `web/`, `crates/web` |

On Android, `android/app/` is UI only: `vm/` holds the ViewModels and `ui/` the Compose screens.
`android/core/` is the library under it, with the media3 service (`playback/PlaybackService.kt`), the
engine's Kotlin side (`playback/RustPlayer.kt`), downloads, and the object graph (`Nori.kt`). It never
knows that a UI exists. `crates/android` builds the `norimusic` library: the uniffi scaffolding, the JNI
doors, and the AudioTrack writer (`track.rs`).

### The session: nori-host

`nori-host` (`crates/host`) is the session that every client but Android shares. One `Session` is one
open profile, and it owns that profile's `Core` and `Engine`. It saves the queue, runs remote control
and jams, syncs the offline index, and drives the system's media controls. Its `Handle` is what the client
calls. Its `Said` reports are what the client words. [Writing a client](writing-a-client.md) describes
it in full.

### The core: nori-core and the domain crates

`nori-core` (`crates/core`) holds a `Core` per server profile and the `Client` that talks to the
profile's source. The source is a provider: a Subsonic server, or a plugin's provider (see
[Providers](providers.md)). A group plays from several saved profiles, its members, browsed as one library
([A group of profiles](providers.md#a-group-of-profiles)). `crates/core/src/` keeps one file per domain, each with its `impl Core`
blocks.

`nori-core` re-exports the domain crates, so a client can depend on it alone:

- data: `nori-model` (records, `CoreError`, the log), `nori-db` (SQLite with FTS5), `nori-settings`
- network: `nori-net` (request signing, the `Transport` trait, stream cache keys)
- music: `nori-library` (browse, search, mixes, page layouts, menus), `nori-queue` (the played queue,
  autofill, scrobbling), `nori-transfers` (downloads), `nori-lyrics`, `nori-local` (the music files on
  the device)
- sound and look: `nori-devices` (outputs, AutoEQ), `nori-automix`, `nori-covers`, `nori-look` (colors
  from covers, themes)
- the rest: `nori-remote` (remote control and jams), `nori-plugins` (the plugin host), `nori-backup`,
  `nori-perf`

`nori-tasks` says where async work runs: one thread per executor natively, the event loop in a
browser. `nori-time` is the one clock every crate reads, and tests move it by hand.

### A playlist import

An import reads a list (a link's page, or a file) into an `m3u::ImportList` and matches each entry
against the library (`nori_library::m3u`). A song matches only when its title is alike and one of its
artists is the entry's: the artist line is split on `,`, `&`, `feat.`, `with`, `x` and the like, and a
name counts when it equals one of those, or when the song's length agrees and the name is spelled alike
(`alike`: most words shared, or `spelled_alike`, edit distance). A cover
by another band never matches, however close its title and length.

A playlist made from a link remembers the link and the songs the import put in, by index, in
`imported_playlists` (`nori_library::imported`, `crates/core/src/imported.rs`). A file's import is a
snapshot and remembers nothing. Syncing reads the link again: new songs go at the end, and a song gone
from the list is removed only where the import put it, so songs added by hand and the playlist's
order stay. A list read only in part removes nothing. The page offers Sync (`PageAction::Update`)
for an imported playlist the user can edit.

With `updateImports` on, coming to the front (`Handle::imports_update`, on `in_sight(true)`) syncs
each imported playlist not synced for a day; nothing syncs while the app is out of sight. That sync
adds only songs it finds. The songs it can't find are asked about at the next Sync from the page
(`ImportUpdated::Done::ask`), each once: an answer is applied by its index only if the entry there is
still the one asked about.

### Radios and autofill

A radio (from a song or an artist) and autofill's similar songs are drawn the same way: `Client::near`
(`crates/core/src/similar.rs`) asks the sources, and `nori-library`'s `mixes/radio.rs` draws from the
index.

- Seeds: the radio's song or artist. Autofill takes the queue's last three songs the user chose, never
  its own, so the queue stays near them instead of drifting from refill to refill.
- What is near a seed: the source's similar artists in the library (`getArtistInfo2`, up to 100) and
  its similar songs (`getSimilarSongs` by the song's id; gonic's `getSimilarSongs2` takes only an
  artist's). Where the source names similar artists, its songs by other artists are dropped: a source
  that knows no better names songs alike only in genre. With the `similarListenBrainz` switch (on by
  default, under the lookups switch) ListenBrainz Labs is asked too, by the seed's artist and title:
  its similar artists are found in the library by name, its recordings by MusicBrainz id or artist and
  title. Its answers are kept for four weeks. Each request may take three seconds; after a failure (Labs
  down, or its answers changed) Labs rests for an hour, and the answers kept last stand in, however old.
- The draw: one song per artist while there are artists enough, the nearer first. An artist's radio
  plays that artist every third song, its songs drawn as below. An artist heard in
  the last eight hours, skipped then, or among the queue's last ten songs weighs less, unless it is the
  artist of a song's radio. A song the source
  named is its artist's pick, else one from the index, the better liked and the longer unheard the
  sooner. Too few artists: the seed's genre, artist and decade in the index fill up. No artist plays
  twice in a row.

`nori-cli --script ... --data DIR --radio QUERY` prints the radio of the first song a search finds,
drawn from the index and settings in DIR, to see what a change to the draw does on a real library.

### The app database

Every client keeps its data in one SQLite file, `nori.db` (`nori-db`): the settings, every profile's
rows, and the library index with its search. Each profile's `Core` opens it for its own rows, and so
do the sources of a merged profile.

The settings open the file first (`Settings::open`), and `nori_db::repair::ready` checks it as they
do. The check reads the schema, runs `PRAGMA quick_check` on the tables read at open (`settings`,
`app_kv`, `profiles`, `favorites_here`, `kv` and `downloads`), and looks for a file shorter than its
header says. A short file whose `-wal` holds every page past its end is whole: a checkpoint the app
died in leaves one. Any other short file is repaired before SQLite opens it, which would read zeroes
where the file ends. It adds about 0.4 ms to opening a 56 MB database on a Mac (`open_check_perf` in
`crates/db/tests/perf.rs`). Damage that a later read meets reaches SQLite's error log. The log marks
the file (`nori.db-check`), and the next start checks every page.

Writes go to the file's log (`nori.db-wal`) first, and SQLite moves them into the file only once
the log holds 1000 pages, which can take hours of small writes. A log lost or damaged before that
takes those writes with it, so nori moves it itself (`Settings::checkpoint`, a passive checkpoint
on the write thread) when the app leaves sight (`Session::in_sight(false)`, Android's `onStop`) and
when a desktop or terminal client quits (`Root::closed`). Nothing does it on a timer. It costs two
syncs and the changed pages, once per leaving, and nothing when the log holds nothing new. What
is written while music plays out of sight stays in the log until the app is next left. Asking
waits for nothing, as Android asks on its main thread: the write thread finds the database. Pages a
reader still holds stay in the log, and the log says how many.

A damaged file is repaired before anything else opens it (`crates/db/src/repair.rs`):

1. `salvage.rs` reads the file's pages itself, as SQLite's file format lays them out, with the newest
   committed pages of its `-wal` over them. A page that doesn't read loses only its own rows. When
   neither the header nor the `-wal` gives the page size, the salvage uses the smallest size at which
   the schema reads and finds the most tables. The browser's SQLite writes 8192-byte pages; the
   others write 4096-byte pages.
2. The rows of the user's tables go into a new file, in the tables' own schema. The app's migrations
   bring it up to date as it opens. The tables that refill start empty: the library index and its
   search, cached reads, song analysis, the server's play history, the AutoEQ list and what a server's
   local copy matched ([A server's local copy](providers.md#a-servers-local-copy)). A local
   profile's next sync makes its index again from the tags it kept of each file, reading none. A file
   from 1.2.1 kept a local profile's favorites in that index alone: they are moved to `local_sealed`
   before the index goes. A row that reads but its table refuses (a NULL where none is allowed) is
   left out and its data said lost.
3. The damaged file, with its `-wal` and `-shm`, is set aside as `nori.db.damaged-<ms>`, the log as
   it was: the connection that checks the file doesn't checkpoint it as it closes, and a file without
   a header beside a log isn't opened at all (SQLite would delete the log). The new file
   takes its place. Natively the copy is never deleted; the user can reach it and remove it. On the
   web nobody can reach it, so a repair deletes the copies set aside before it.

The new file is written as `nori.db-repair`, in one transaction that ends with what the repair did.
An app that dies while the files move leaves that file whole, and the next open finishes the moves
before it checks anything: the log, the damaged file, then the new file into place. The name they
are set aside under is kept in that file, so a log moved before the app died stays beside its file.

Damage the file's own checks don't catch can leave a row whose value isn't of its column's kind. A
page or list that reads such a row leaves it out and shows the rest (`nori_db::decoded`), and the log
says how many rows it left out. A local scan stops at such a row instead. Leaving the row out would
give its file a new song id, and the song would lose its plays and its seal.

A profile's `Core` that meets damage as it opens (its migrations, its saved mix board) has it repaired
then (`Settings::repair_now`, `nori_db::repair::now`). The settings close their connection, the whole
file is checked and rebuilt, and the settings open again on the new file with this run's values. A
file is checked and moved only while no connection holds it, whichever of `ready` and `now` asks: a
connection keeps writing to the file it opened, and the last one to close deletes the `-wal` by its
name. `nori-db` counts each file's connections in the process for this, and across processes (1.3.0's
terminal, which held no lock on its folder) the first connection takes a shared lock on the file's
lease, `nori.db-lease`, which a repair takes exclusively before it reads a page. The lease is named
by the file's folder and name, the same whether the file is there, set aside or a link. Its locks are
only ever tried, never waited for:

- A repair that finds the lease held leaves the file: it opens as it is, and a later start repairs it.
- A connection that finds it held exclusively, another process repairing, waits two seconds at most
  for the repair to end, on a thread of its own, then is refused: busy, a repair under way. That is a
  failure for the moment, never damage: `ready` passes it on and the client says it can't open yet,
  instead of running on a copy in memory, which would say the user has no profiles.
- Where the file system can't lock it at all, a connection opens without it, and a repair goes ahead
  without knowing of other processes, which the log says: running on a damaged file is sure harm, a
  second nori process on such a file system rare.
- A repair closes its own connections before it lets go of the lease, then opens the file again under
  the shared lock.

A browser's tabs are kept apart by its file pool, which one tab holds at a time. While another connection holds it, as an
older profile's core can during a switch, the core opens an in-memory copy of what reads, and the
next start repairs the file. Settings opened a second time over a held file, as the iPod's Profiles
screen opens them while music plays, get the file as it is. A read that meets damage later fails as
any database error does, and the next start repairs the file.

Where no file can be written, on a full disk or in a read-only folder, what reads is kept in an
in-memory database for the run. `Settings::database` gives the cores its name. Nothing lasts past the
run.

What happened waits in `app_kv` as a `Repair`: the user's data that couldn't all be read back
(`UserData`), and whether it was saved. Each client says it once in its own words, then calls
`Settings::repair_said`. The web keeps its files in the origin's private file system
(`crates/web/src/opfs.rs`). That storage holds a fixed number of files, so the web reserves room for
a repair's files when it opens. Its SQLite starts before nori can take its error log, so there damage
is found only as the file opens.

### The engine and the player

`nori-engine` (`crates/engine`) is the whole player on its own thread. It opens sources, fetches bytes,
demuxes, keeps the stream cache (`Store`), offloads, and fills the output ring. Its `core` feature plays
the core's queue (`CoreQueue`, `CoreLibrary`, `CoreApp` in `crates/engine/src/core.rs`).

`nori-player` (`crates/player`) is what the engine runs. It decodes, runs the sound chain, plans and
mixes AutoMix transitions, and keeps the queue's list and order. It does no I/O, so `pipeline.rs` and
`sim.rs` run it end to end on a simulated output. `nori-stretch` is its time stretch and pitch shift.

### Download locations

`DownloadFolders` keeps the destination for new downloads and the earlier locations on this device.
The app also checks its original folder. Backups omit these paths. The stream cache stays in its own folder.

When the location changes, you can leave completed downloads in place or move them across all profiles.
The core records the folder of an unfinished transfer in `downloads.partial_folder` so it can resume
on the same drive. The app saves both locations before it moves any files.
It checks each copy before it deletes the original, so a failed move leaves the songs playable.

On Android, `MediaSources` opens a Media3 cache in the app folder on each volume you choose.
The desktop and terminal apps keep separate caches under `.nori-downloads` in the chosen folder.
When you remove a download while a drive is away, `Settings` records the removal for that drive in `app_kv`.
Android checks for removals when the card mounts. The desktop and terminal apps check when they open,
measure storage or start a download.

### Platform pieces in Rust

Some crates exist only for one platform:

- `nori-http`, `nori-output-cpal` and `nori-mpris` are the desktop's HTTP (ureq), sound card (cpal)
  and media controls, with its tray icon.
- `nori-sign-in-window` shows a provider's sign-in page in the desktop's system web view.
- `nori-ios` puts `nori-host` behind a C ABI for the iPod app ([iPod internals](ipod-internals.md)).
- `nori-web` runs the core in a browser's Dedicated Worker, over `fetch`, played through an
  AudioWorklet.
- `nori-sink-protocol` is the frames between nori and a deep cast sink. It is `no_std`, for the sink's
  firmware.

## How playing a song moves through it

Playing a song takes two paths: one on Android, and one on every client over `nori-host`. Both end in
the same engine. The examples below play a song from an album page.

### On the desktop app

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/play-desktop-dark.svg">
  <img alt="A double-click on a song row on the desktop app, from the UI thread to the cpal callback" src="diagrams/play-desktop.svg">
</picture>

1. A double-click on a row in `crates/desktop-ui/ui/app.slint` reaches `App::song`
   (`crates/desktop/src/app.rs`). It calls `Handle::play` with the page's songs and its `PageOrigin`.
2. The handle (`crates/host/src/session.rs`) routes the pick first. A jam guest sends it to the host.
   While another device plays, it goes to that device.
3. Otherwise, the handle sets the core's queue (`queue::Session::register`, then `set`), which answers
   a `QueueChange`. It sends the engine `Command::QueueChanged` and `Command::PlayAt`, and schedules the
   queue save. Each command wakes the `nori-engine` thread.
4. The engine reads the queue through `CoreQueue` and locates the song through `CoreLibrary::locate`. A
   download opens as a file. Any other song opens through the stream cache.
5. If the cache does not hold the whole song, a `nori-load` thread fetches it. The bytes go through
   the provider's resolver (`nori_engine::core::resolving`), the session's `Audio` (which refuses when
   offline), and `nori-http`. The loader fills the cache up to its high mark, closes the connection, and
   sleeps. If a later answer gives the song another length, the server's copy changed (octo-fiesta
   streams a download, then serves the tagged copy in its library). The loader stops taking its bytes,
   and the engine opens the song again from scratch at the same place.
6. The engine demuxes with symphonia (`crates/engine/src/demux.rs`) and decodes with
   `nori_player::decode`. `nori_player::pipeline::Player` runs the transitions and the sound chain into
   a lock-free ring (`RingTrack`) that holds 10 s.
7. cpal's callback thread pulls from the ring's `Feed`. The pull that drops the ring below its low mark
   wakes the engine for its next burst.
8. The engine's `Event::Song` and `Event::State` reach the client as `Said::Engine`. `App::follow` reads
   `Session::now` to draw the player.

### On Android

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/play-android-queue-dark.svg">
  <img alt="A tap on a song row on Android: the tap becomes a queue" src="diagrams/play-android-queue.svg">
</picture>

1. Tapping a row calls `ActionsViewModel.tap`, which asks the core what a tap does (`tapPlan`). To
   play the list, it calls `PlayerConnection.play`, a media3 `MediaController` on `PlaybackService`.
2. In `PlaybackService`, the `Controls` player edits the core's queue first (`playlistSet`), and the
   core answers a `QueueChange`. Then `Controls` passes the items on to `EnginePlayer` in
   `RustPlayer.kt`. That media3 player only mirrors the core's queue for the session.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/play-android-engine-dark.svg">
  <img alt="A tap on a song row on Android: the engine plays the song" src="diagrams/play-android-engine.svg">
</picture>

3. `EnginePlayer` calls the engine through JNI doors: `queueChanged`, `goTo` and `play`. Each one sends
   a command and wakes the `nori-engine` thread.
4. The engine locates the song through `AndroidLibrary::locate` (`crates/android/src/player.rs`). A
   download, or a song already whole in the stream cache, opens as a file. Any other song opens
   through `JavaBytes`.
5. `JavaBytes` calls up into Kotlin (`RustBridge.open`), which opens the song through media3's
   `CacheDataSource` over OkHttp. A `nori-load` thread reads the body in bursts. On Android, media3's
   cache is the stream cache, and the engine's own `Store` is not used.
6. The engine demuxes and decodes as on the desktop. HE-AAC decodes through MediaCodec
   (`crates/android/src/mediacodec.rs`).
7. The `nori-track` writer thread (`crates/android/src/track.rs`) holds an AudioTrack with room for a
   10 s burst and margin. It sleeps until 1 s is left, then moves the whole ring into the AudioTrack.
   That wakes the engine for its next burst, about once every ten seconds.
8. The engine's events go back through the `signal` up-call. `EnginePlayer` drains them on the main
   thread, and the media session, the notification and `PlayerConnection`'s `PlayerState` follow.

When offload is allowed, the engine skips decoding. It hands compressed packets to an offload
AudioTrack (`JavaOffload`) and can sleep for minutes. `nori_player::policy` allows offload only when
nothing touches the samples and no USB output is attached.

## Rules that hold

These rules hold everywhere. Some of them are absences, which code cannot show you.

- **Every decision lives once, in Rust.** A rule written in two languages is a bug. The clients are
  shells: Kotlin only decodes, outputs and asks.
- **The core returns no user-facing text.** It returns data and enums. Every word lives in a client:
  Android's `strings.xml` and `strings_ui.xml` (read through `ui/Say.kt`), `crates/desktop/src/words.rs`,
  `crates/cli/src/text.rs`, `ios/Sources/Say.swift` and `web/src/words.ts`. Logs, the perf report and
  the self test are English.
- **Calls across the boundary are coarse.** One call answers one response or one page. Per-buffer work
  uses raw JNI doors on direct buffers.
- **Nothing on the audio path allocates.** Steady playback makes no allocation on the engine's thread
  per buffer, or ever on the device's thread. The `no_alloc` tests count allocations in
  `crates/engine`, `crates/player`, `crates/look` and `crates/stretch`.
- **Playback runs in bursts.** The engine decodes about 10 s ahead and sleeps until the output wakes it.
  Nothing on the audio path wakes between bursts.
- **Nothing polls while music plays with the screen off.** The seek bar's timer runs only while the
  player screen shows. The desktop app pauses its download card's timer while the
  window is hidden and refreshes the card when it returns. Downloads keep running.
  Media controls update on events, never on a timer.
- **An optional feature that is off costs nothing.** Every optional feature sits behind a setting. Off,
  it starts no thread, listener, socket or audio processor.
- **Anything that touches samples disables offload.** Offload never reaches a USB output.
- **The UI thread never waits for the core.** No FFI or network call runs in a constructor or while a
  screen draws.
- **The engine never fetches ahead a provider song the user did not ask for.** The next song is fetched
  whatever it is, because it plays anyway. Songs further ahead are never a provider's, because a stream
  request makes the server download them.
- **Entries are identified by index or sequence**, not by content ids.

## Where to change things

| Change | Where |
|---|---|
| How music plays or sounds | `crates/player`, `crates/engine` |
| What a session does: queue saving, autofill, remote control and jam rules | `crates/core`, `crates/host` |
| A setting | `StoredPrefs` in `crates/settings/src/settings.rs`, then each client's settings page |
| A page's layout or a menu | `nori-library`: `pages`, `rows`, `menus` |
| A provider | `crates/core/src/providers/` ([Providers](providers.md)) |
| A plugin extension point | `wit/plugin.wit` and `crates/plugins` ([The plugin host](plugin-host.md)) |
| A sound stage from a plugin | `crates/player/src/stage.rs` |
| A JNI door | `crates/android/src/lib.rs` and the Kotlin `external fun` ([Calling the core cheaply](writing-a-client.md#calling-the-core-cheaply)) |
| Words | Each client's words file, listed under [Rules that hold](#rules-that-hold) |
| A new crate | Its row in `AGENTS.md`, checked by `crates/testdir/tests/agents_map.rs` |

A new setting is one `StoredPrefs` field with its `#[setting(...)]` line. `settings_pages`
(`crates/settings/src/settings_pages.rs`) places it on a page for every client. Then each client words
it: Android in `vm/SettingsPages.kt` and `strings.xml`, the terminal app in
`crates/cli/src/settings_view.rs`, the desktop app in `crates/desktop/src/settings.rs`.
`crates/settings/tests/stored_format.rs` guards the stored format.

A new core crate also goes into the list in `crates/android/build.rs`, the dependencies of
`nori-android`, and the `ffi` feature of `nori-core`. If it exports an interface, it also goes into the
binding inputs in `android/core/build.gradle.kts`.

## Tests

Behavior that Rust owns is tested in Rust, on the virtual clock where time matters. Device checks
cover only the Android glue: AudioTrack, MediaCodec, media3, the session, focus, routing and JNI.
`cargo test -p nori-player --test pipeline` runs the player end to end on a virtual clock.
[Testing](testing.md) has the test tiers and the commands.
