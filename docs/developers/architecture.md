# Architecture

Start with [where to change things](#where-to-change-things) if you know which feature you're
working on. For a playback bug, follow the [desktop](#on-the-desktop-app) or
[Android](#on-android) path from the UI to the audio output.

The clients share playback, library and session logic in Rust. Each client renders the interface,
translates messages and integrates with the platform's audio, networking and media controls.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/layers-dark.svg">
  <img alt="nori's layers: the clients, nori-host, nori-core, nori-engine and the platform output" src="diagrams/layers.svg">
</picture>

Android calls the core and engine directly from Kotlin. Desktop, terminal, iPhone and web
use `nori-host` to manage both.

## The parts

The crates fall into five groups. The [crate map](../../crates/README.md) lists what each crate does.

### The clients

| Client | Language | Where |
|---|---|---|
| Android | Kotlin, Compose | `android/app/` (UI), `android/core/` (service, no UI), `crates/android` |
| The desktop app | Rust, Slint | `crates/desktop`, `crates/desktop-ui` |
| The terminal app | Rust, ratatui | `crates/cli` |
| The iPhone app | Swift, SwiftUI | `iphone/`, `crates/ios` |
| Web | Svelte, TypeScript | `web/`, `crates/web` |

Android splits the client into three parts.

- `android/app/` contains ViewModels in `vm/` and Compose screens in `ui/`.
- `android/core/` runs without a UI. It contains the media3 service
  (`playback/PlaybackService.kt`), the Kotlin engine adapter (`playback/RustPlayer.kt`),
  downloads and dependency wiring (`Nori.kt`).
- `crates/android` builds `norimusic`, including the UniFFI bindings, JNI methods and
  AudioTrack writer (`track.rs`).

### The session: nori-host

`nori-host` (`crates/host`) manages a session for one open profile. The `Session` owns its
`Core` and `Engine`, persists the queue, synchronizes the offline index, handles remote control
and jams, and updates system media controls. Clients send commands through `Handle` and translate
`Said` events into UI updates. See [Writing a client](writing-a-client.md).

### The core: nori-core and the domain crates

`nori-core` (`crates/core`) pairs each profile's `Core` with a `Client` that accesses its
[provider](providers.md). A provider might read local files, call a Jellyfin or Subsonic server,
or use a plugin. A [profile group](providers.md#a-group-of-profiles) combines several sources into one
library while retaining the source of each item.

`nori-core` re-exports the domain crates, so a client can depend on it alone:

- data: `nori-model` (records, `CoreError`, the log), `nori-db` (SQLite with FTS5), `nori-settings`
- network: `nori-net` (request signing, the `Transport` trait, stream cache keys)
- music: `nori-library` (browse, search, mixes, page layouts, menus), `nori-queue` (the played queue,
  autofill, scrobbling), `nori-transfers` (downloads), `nori-lyrics`, `nori-local` (the music files on
  the device)
- sound and look: `nori-devices` (outputs, AutoEQ), `nori-automix`, `nori-covers`, `nori-look` (colors
  from covers, themes)
- the rest: `nori-remote` (remote control and jams), `nori-sync` (pairing and profile sync, see
  [Pairing and profile sync](sync.md)), `nori-plugins` (the plugin host), `nori-backup`, `nori-perf`

`nori-tasks` says where async work runs: one thread per executor natively, the event loop in a
browser. `nori-time` is the one clock every crate reads, and tests move it by hand.

### A playlist import

`nori_library::m3u` parses a URL or file into an `ImportList` and matches each entry against
the library. A similar title alone is insufficient. A recording by a different artist could have
the same title and duration. The matcher splits artist credits on separators such as `&` and
`feat.`. It accepts a matching artist name, or a close spelling when the duration also matches.

File imports are snapshots. For a URL, `imported_playlists` records the link and the positions of
the entries the import added. See `nori_library::imported` and `crates/core/src/imported.rs`.

- **Manual sync** appends new songs and removes only entries the importer can still identify.
  It preserves manually added songs and the playlist order. A partial response never triggers
  removals. Editable imported playlists expose **Sync** through `PageAction::Update`.
- **Automatic sync** runs on foreground entry (`in_sight(true)`) when `updateImports` is enabled
  and at least a day has passed since the last sync. `Handle::imports_update` adds matches and
  defers unresolved entries to the next manual sync. It looks for songs missed before in the offline
  index each time, and searches the source for them once a week. Before applying an answer from
  `ImportUpdated::Done::ask`, check that the entry at that index hasn't changed.

### Radios and autofill

Instant mixes and autoplay use the same recommendation code. `Client::near` in
`crates/core/src/similar.rs` queries music sources. `mixes/radio.rs` in `nori-library`
selects tracks using the local index.

1. **Choose seeds.** An instant mix starts with a song or artist. Autoplay uses the last three
   tracks the listener chose. Reusing automatically selected tracks would cause recommendations
   to drift with each refill.
2. **Find related music.** Subsonic supplies up to 100 similar artists through `getArtistInfo2`
   and tracks through `getSimilarSongs`. gonic's `getSimilarSongs2` expects an artist ID.
   When a source supplies similar artists, filter out track suggestions outside that set.
3. **Supplement the results.** With online lookups and `similarListenBrainz` enabled, query
   ListenBrainz Labs by artist and title. Match artists by name and recordings by MusicBrainz ID
   or artist and title. Results expire after four weeks. Requests time out after three seconds.
   After a failure, reuse cached results regardless of age and wait an hour before retrying.
4. **Build the queue.** Prefer nearby artists and avoid consecutive tracks by the same artist.
   Artist radio returns to the selected artist every third track. Recent plays or skips within
   eight hours and appearances in the last ten queue entries reduce an artist's weight, except
   for the seed artist on song radio. Prefer suggested tracks, then favorites and tracks the
   listener hasn't heard recently. Fill gaps from the seed's genre, artist and decade.

Use `nori-cli --script ... --data DIR --radio QUERY` to inspect recommendations for the first
search result in an isolated copy of a library.

### Internet radio stations

A server's radio station plays as an ordinary queue entry (`RadioStation::song`): its ID starts with
`radio:` and its `path` is the stream's address. Clients check `is_radio` where a live stream differs
from a song: it shows Live instead of a seek bar and can't be starred, downloaded or scrobbled. A jam
drops the address a guest sends, because the host would open anything its network reaches.

The engine reads what the stream announces, and `Core::on_air` turns it into a title, an artist and a
cover for every client. Covers come from the stream, then the listener's own library, then the station's
logo, then a drawn tile. nori fetches logos from the server or the station's home page. It never sends
what is playing to a lookup service.

### The app database

Each app stores settings, profile data and the searchable library index in `nori.db`.
Multiple profiles can have connections to that same SQLite database. This matters when
[repairing corruption](#recovering-a-damaged-database) or switching profiles.

Search joins FTS5 results to `items` by row ID. New databases use a contentless FTS5
index with delete support. Read the original text from `items` because `fts.text` returns
NULL for those indexes. Existing databases keep their stored search text. Both layouts
support prefix search and update the index in the same transaction as the item.

#### Storing records

Use SQLite columns for data that nori searches or updates in place. Queue songs and mixed
playlists share the library's song columns. For records read as a whole, use the named
MessagePack fields in [`nori-db`](../../crates/db/src/lib.rs). Positional records such as timed
lyrics must keep their field order. Keep the original bytes of external API responses when
they serve as a response cache.

Back up the database before upgrading if you might return to an earlier build. The
[database upgrade](../../crates/db/src/upgrade.rs) converts existing rows in a transaction.
It can retry after an interruption. Caches and device settings that migrate on first read
replace the old record only after decoding succeeds. A cached page keeps its original age.
Older builds cannot read the new records or encrypted backups.

#### Startup checks and checkpoints

`Settings::open` calls `nori_db::repair::first` before a profile opens, often on the main thread. The fast check reads
the schema and runs `PRAGMA quick_check` on `settings`, `app_kv`, `profiles`, `favorites_here`,
`kv` and `downloads`. It also compares the file length with the page count in the header.
A shorter file can be valid after an interrupted checkpoint if the write-ahead log (WAL)
contains every missing page. Otherwise nori must repair the file before SQLite reads past
the end and returns zeros. See `open_check_perf` in `crates/db/tests/perf.rs`.

SQLite normally checkpoints after 1,000 WAL pages. New databases use 8 KiB pages. When
committing a large page of new songs, nori temporarily raises the default checkpoint
threshold to 32 MiB to avoid repeatedly writing the same sort indexes. It restores the
previous threshold after the commit. This threshold does not cap the file size.

Small writes can stay in `nori.db-wal` for
hours. To limit potential loss if that log is damaged, `Settings::checkpoint` schedules a passive
checkpoint on the writer thread when the app goes into the background (`Session::in_sight(false)`
or Android `onStop`) and at desktop or terminal shutdown (`Root::closed`).

The caller returns immediately. Readers can keep pages in the WAL, and subsequent background
writes may stay there until the next checkpoint. There is no checkpoint timer. With changes
to flush, the cost is two syncs plus the changed pages.

#### Recovering a damaged database

A SQLite error during normal use marks the file with `nori.db-check`. At the next launch the first
profile's core checks every page, off the main thread and beside the open settings
(`Settings::check_marked`), and repairs the file only when it is damaged. Damage during profile startup can trigger immediate recovery through
`Settings::repair_now`. See `crates/db/src/repair.rs`.

1. **Read recoverable rows.** `salvage.rs` reads database pages directly and overlays the latest
   committed WAL pages. If neither header gives a usable page size, choose the smallest size
   that recovers the most schema tables. The browser uses 8,192-byte pages and native clients
   use 4,096. A corrupt page affects only its own rows.
2. **Rebuild user data.** Write `nori.db-repair` in a single transaction using the original
   schemas. Normal migrations run when the replacement opens. Report unreadable rows and rows
   that violate constraints as lost. Rebuild disposable data such as the index, full-text search,
   cached responses, analysis results, server history and AutoEQ list later. Preserve local tags
   so a rescan can rebuild the index without rereading audio. For 1.2.1 databases, migrate local
   favorites from the index to `local_sealed` before discarding the index.
3. **Replace the files.** Record the recovery result and backup name in the replacement database.
   Move the WAL, shared memory file and damaged database aside under `nori.db.damaged-<ms>`,
   then install the replacement. If interrupted, the next startup completes those moves first.
   Avoid checkpointing the damaged database on close. Opening a headerless database next to
   its WAL can cause SQLite to delete that WAL.
4. **Notify the user.** Read `Repair` from `app_kv`, including the affected `UserData` and
   whether recovery was persistent. Show the translated result once and call `Settings::repair_said`.
   Native apps keep damaged copies until the user removes them. Web removes older recovery
   copies because its private file pool is bounded.

A row can have the wrong type even if SQLite's checks succeed. `nori_db::decoded` logs and
skips these rows for ordinary reads. A local scan must stop instead. Skipping a file record
could assign a new song ID and orphan its play history and favorite status.

#### Concurrent access and read-only storage

Never replace a database while another connection can write to the old file or remove the WAL
by name. `nori-db` tracks connections in-process. Each process also holds a shared lock on
`nori.db-lease` while connected. Repair needs an exclusive lock on the same lease, even if the
database has moved or is a symlink.

- If another connection is active, defer repair. A profile switching away from a damaged database
  can use a temporary in-memory copy. A second settings connection, such as the iPhone Profiles
  screen, opens the existing file.
- If another process is repairing the file, retry opening for up to two seconds on a worker.
  Report a busy database on timeout. An empty fallback would make the user's profiles appear
  to have vanished.
- If the filesystem lacks locking, log the limitation and proceed without cross-process coordination.
  Close repair connections before releasing the exclusive lease. Reopen under a shared lease.
- If the disk is full or read-only, use the recoverable rows in memory for this session.
  `Settings::database` identifies that temporary database. Changes won't survive a restart.

Web uses origin-private storage (`crates/web/src/opfs.rs`). One tab owns the file pool at a
time. Reserve recovery slots at startup. Browser SQLite initializes before nori can register
its error log, so corruption detection there depends on the opening checks.

### The engine and the player

`nori-engine` manages I/O, demuxing, the stream cache, offload and the output ring buffer.
The `core` feature connects it to the queue through `CoreQueue`, `CoreLibrary` and `CoreApp`
in `crates/engine/src/core.rs`.

`nori-player` drives the playback pipeline without I/O. It takes packets from the engine,
decodes them with `nori-decode` and applies the sound chain from `nori-audio`. The library
and settings can use the same playback records and queue rules without building the pipeline.
`nori-mix` plans and renders transitions. It shares FFTs with `nori-stretch`, which handles
time stretching and pitch shifting.

Clients driving the player can use all of these through `nori-player`. The pipeline tests
use simulated output from `sim.rs`.

### AutoMix

`nori-automix` keeps the measurements for each recording. It remembers the previous
transition by the two queue entries that played together. The same song can appear
twice in a queue.

With **Keep albums gapless** on, tracks in album order play straight through.
With it off, AutoMix can still recognize a continuous recording across two files.
It compares the level, frequency bands and notes in the last 200 ms of one file
and the first 200 ms of the next.

With **Sync lyrics automatically** on, `nori-lyrics` checks the timing against
the voice. A manual adjustment takes precedence. Changing or resetting the
adjustment updates the planner too. **Prefer highlighting** controls the display and the
lookup. **Syllables** and **Words** keep looking for word timestamps and fall back
to lines. **Words** joins syllables in the display copy so switching back restores
their individual times. **Lines** uses the best timed source and highlights whole
lines. All three use only the source timestamps when automatic timing is off.

While automatic timing is on and a lyrics view is open, `nori-core` (`words.rs`)
lists the songs it waits for. Once a whole song is on the device, the measurer
hears it on a thread of the lowest priority and stops when the view closes.
[A small network](../../crates/beat-model/README.md#the-words-of-a-songs-lyrics) writes down
the letters it hears, and `nori-lyrics` (`place.rs`) looks for the lyrics in them.
For plain text it checks word starts, endings and syllable boundaries against
the recording. Once the song and text match, it estimates any remaining word
starts in order between the confirmed neighbors. These estimates cannot
confirm a match or establish the timing of a repeated phrase.
For word-timed lyrics it can correct an isolated start when nearby word times
agree and a much stronger word boundary coincides with a syllable onset.
The cache keeps both corrections and decisions to leave the source alone.
Change the model version in `words.rs` when either decision can change. In the browser,
the player's worker decodes the song from memory between the audio's turns and
a second worker does the rest.

`nori-automix` keeps the lead phrases as pairs of times alongside the audio
measurements. The planner can use the rests between words. For lyrics with
only line starts, it estimates how long the words take to sing. The recording
can still reveal an earlier pickup or a held ending. Older entries with
two times give the first and last word.

`nori-mix` tries sections of the two recordings against each other. It can start
both decks early to keep a pickup on the incoming song. It checks where the voices
meet after a loop or tempo change. A key change needs enough time to return to the
recorded pitch before the first line and the next transition. If the next cue
arrives earlier than expected, the engine shortens the return.

A bar can hide a short rest. During the same analysis pass, the player measures
stereo power every 200 ms at each end of the song. The planner follows both decks
through the fade to find a rest. With effects enabled, it can let the last chord
ring until the next phrase. The mixer listens for the actual drop and turns
the reverb down when the music returns. Older measurements still work without
these levels.

The same levels help the player decide when to change the title and seek bar.
Both faders can stay open for several bars. The planner follows the two songs
through the bass swap and picks one handoff for the whole blend. Without level
measurements, the faders decide. The player keeps each handoff until the output
plays it, even if the decoder has already started another transition.

The [word timing checks](../research/automix-vocals.md)
measure how well the app aligns lyrics and how often two voices compete.

### Download locations

`DownloadFolders` keeps the destination for new downloads and the earlier locations on this device.
The app also checks its original folder. Backups omit these paths. The stream cache stays in its own folder.

When you change locations, Move includes started and completed downloads across all profiles.
An interrupted transfer resumes in `downloads.partial_folder`. The app commits the new setting
and each requested `move_folder` together. Only finished files move. The request stays on the row
until the destination is durable, so restarting can retry it without another server request.
Keep in place cancels outstanding moves. Songs still waiting to start use the new location.

Android keeps private downloads in a Media3 cache per volume. On Android 11 and later, a local
folder under Music or Download can instead hold regular audio files. The picker identifies the
volume and path. `PublicDownloads` writes to an app-owned pending MediaStore entry and publishes
it after syncing the bytes. Its private index maps each download key to a URI and file identity.
The app checks for external changes when it returns to the foreground. A missing volume preserves
the association. Removing a public download also removes the managed audio file.

Desktop and terminal normally stage partial downloads under `.nori-downloads`. A new folder
selection enables visible audio files in that folder. Existing selections keep the previous
layout until reselected. The store keeps private files for unknown formats and filesystems
where it cannot publish safely. A private record identifies each visible file so removal can
skip files the user replaced. On macOS and Linux, exFAT file IDs can change after a remount.
The store checks a card marker and file metadata for playback, and verifies a SHA-256 digest
before removal. Fresh exFAT downloads write directly to an exclusively created track. Its
name can appear in the folder while downloading. The player sees it only after the store
restores the audio header and commits the record. A stopped transfer returns to staging.
Finishing a staged part or replacing an existing track can temporarily require space for
another copy. Moves copy directly from the old location.
For private downloads, `Settings` records removals from absent drives in `app_kv`.
Android checks for removals when the card mounts. The desktop and terminal apps check when they open,
measure storage or start a download.

### Platform pieces in Rust

Some crates exist only for one platform:

- `nori-http`, `nori-output-cpal` and `nori-mpris` are the desktop's HTTP (ureq), sound card (cpal)
  and media controls, with its tray icon.
- `nori-sign-in-window` starts a provider's sign-in page (`nori-sign-in-page`) in the desktop's system
  web view, as a process of its own.
- `nori-gtk` is that process on Linux, and shows the file pickers. The clients there link neither GTK nor
  WebKitGTK: loading them at every start took 7 MB of memory in each. Packages ship it beside the client or in
  `lib/<client>/`. Without it signing in takes pasted cookies, and no picker opens.
- `nori-ios` puts `nori-host` behind a C ABI for the [iPhone app](iphone.md), with plugins,
  backups, hosted jams and the shared settings pages.
- `nori-web` runs the core in a browser's Dedicated Worker, over `fetch`, played through an
  AudioWorklet.
- `nori-sink-protocol` is the frames between nori and a deep cast sink. It is `no_std`, for the sink's
  firmware.

## How playing a song moves through it

Trace a song selection from an album page to the audio output. Desktop routes it through
`nori-host`. Android uses its media session and JNI. Both feed the same Rust engine.

### On the desktop app

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/play-desktop-dark.svg">
  <img alt="A click on a song row on the desktop app, from the UI thread to the cpal callback" src="diagrams/play-desktop.svg">
</picture>

1. A click on a row in `crates/desktop-ui/ui/app.slint` reaches `App::song`
   (`crates/desktop/src/app.rs`). It calls `Handle::play` with the page's songs and its `PageOrigin`.
2. `Handle` (`crates/host/src/session.rs`) forwards guest requests to the jam host and
   remote playback commands to the active device.
3. For local playback, `queue::Session::register` and `set` return a `QueueChange`.
   The handle schedules a queue save and sends `Command::QueueChanged` and `Command::PlayAt`.
   Each command wakes the `nori-engine` thread.
4. The engine reads `CoreQueue` and calls `CoreLibrary::locate`. It opens a download
   directly or reads through the stream cache.
5. On a cache miss, `nori-load` resolves the provider URL (`nori_engine::core::resolving`)
   and fetches through the session’s `Audio` implementation and `nori-http`. Offline
   sessions reject the request. At the high watermark, the loader disconnects and sleeps.
   While the song is being written to a file, only a window around each reader stays in memory
   (`crates/engine/src/span.rs`). `nori-back` reads the rest back, so the engine never waits on that file.
6. The engine demuxes with symphonia (`crates/engine/src/demux.rs`) and decodes with
   `nori_player::decode`. `nori_player::pipeline::Player` runs the transitions and the sound chain into
   a lock-free ring (`RingTrack`), filled about 4 s ahead (`AudioOutput::ahead_us`).
7. cpal's callback thread pulls from the ring's `Feed`. The pull that drops the ring below its low mark
   wakes the engine for its next burst.
8. The engine's `Event::Song` and `Event::State` reach the client as `Said::Engine`. `App::follow` reads
   `Session::now` to draw the player.

**If the file length changes during playback**, discard the old stream and reopen at the
same playback position. For example, octo-fiesta may initially stream an in-progress
download and later serve a tagged file. Combining byte ranges from both versions corrupts
the decoder input.

### On Android

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/play-android-queue-dark.svg">
  <img alt="A tap on a song row on Android: the tap becomes a queue" src="diagrams/play-android-queue.svg">
</picture>

1. `ActionsViewModel.tap` calls `tapPlan` to resolve the listener's tap preference.
   If the action is play, `PlayerConnection.play` sends the list through a media3
   `MediaController` to `PlaybackService`.
2. The service’s `Controls` player calls `playlistSet` to update the core queue and
   receives a `QueueChange`. It forwards the items to `EnginePlayer` in `RustPlayer.kt`.
   Treat the media3 queue as a mirror of the core queue.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/play-android-engine-dark.svg">
  <img alt="A tap on a song row on Android: the engine plays the song" src="diagrams/play-android-engine.svg">
</picture>

3. `EnginePlayer` calls the engine through the JNI methods `queueChanged`, `goTo` and `play`. Each one sends
   a command and wakes the `nori-engine` thread.
4. The engine locates the song through `AndroidLibrary::locate` (`crates/android/src/player.rs`). A
   download, or a fully cached song, opens as a file. Any other song opens
   through `JavaBytes`.
5. `JavaBytes` calls up into Kotlin (`RustBridge.open`), which opens the song through media3's
   `CacheDataSource` over OkHttp. A `nori-load` thread reads the body in bursts. On Android, media3's
   cache is the stream cache, and the engine's own `Store` is not used.
6. The engine demuxes and decodes as on the desktop. HE-AAC decodes through MediaCodec
   (`crates/android/src/mediacodec.rs`).
7. The engine writes the AudioTrack itself (`crates/android/src/track.rs`, `nori_engine::Direct`): 12 s,
   the only buffer of finished music. It sleeps until 2 s are left, about ten seconds each time.
   What the track holds cannot be changed. When the sound or what follows changes, the music is made
   again from about 0.1 s past the ear into a second, silent AudioTrack. Once the two play heads are
   known to be in step they swap volumes within one mix, so the change has no dip or gap. A skip or
   seek crosses over the same way, with nothing to be in step with: the old music plays on until the
   new is at the mixer, for 0.3 s at most. If the phone refuses a second track, a change waits for
   what the first holds, and a skip fades it before it is emptied. A paused or bit-perfect track is
   emptied at once.
8. The engine's events go back through the `signal` up-call. `EnginePlayer` drains them on the main
   thread, and the media session, the notification and `PlayerConnection`'s `PlayerState` follow.

When offload is allowed, the engine skips decoding. It hands compressed packets to an offload
AudioTrack (`JavaOffload`) and can sleep for minutes. `nori_player::policy` allows offload only when
nothing touches the samples and no USB output is attached.

A skip or seek away from the offloaded track, and a sound setting that needs the samples, go to the CPU
in an ordinary track beside it, which takes over once its music is at the ear: in step where it is the
same music. The rest of that song stays on the CPU: offload takes the next one from its start, or this one
as it plays on after a pause. A phone that refuses a track beside the offloaded one stops that first, with
a short gap.

## Rules that hold

- **Share decisions in Rust.** Clients render data and translate enums. Keep display strings in
  client resources and [translation catalogs](translations.md). Android uses `ui/Say.kt`,
  iPhone `iphone/App/Core/Say.swift` and `Words.swift`, and web `web/src/words.ts`.
  Desktop and terminal share `crates/words`. Each keeps its own controls and shortcuts
  in `crates/desktop/src/words.rs` and `crates/cli/src/text.rs`.
- **Keep the UI responsive.** Fetch a page at a time across bindings. Run network and blocking
  FFI calls off the UI thread. Pass direct audio buffers through JNI.
- **Keep playback allocation-free.** The output callback must never allocate. Steady playback
  must avoid per-buffer allocations on the engine thread. See the `no_alloc` tests in
  `engine`, `player`, `look` and `stretch`.
- **Wait for the output.** Decode in bursts: about ten seconds ahead where the device sleeps between
  them, about four where its own callback keeps waking. Wake when the output needs more data. Run
  seek timers only while visible. Hidden desktop windows suspend download progress updates while
  transfers continue. Drive media controls from events.
- **Avoid background work for disabled features.** Start threads, listeners, sockets and audio
  processors only when enabled. Sample processing and USB output disable offload.
- **Limit prefetch.** Opening an octo-fiesta `ext-` stream triggers a server download. Only the
  next queued track may be prefetched from a provider. Never index provider tracks.
- **Identify queue entries by index or sequence.** The same song ID can appear twice.

## Where to change things

| Change | Where |
|---|---|
| Streaming and playback | `crates/engine`, `crates/player` |
| Decoders and the sound chain | `crates/decode`, `crates/audio` |
| AutoMix measurements and transitions | `crates/mix`, `crates/automix` |
| What a session does: queue saving, autofill, remote control and jam rules | `crates/core`, `crates/host` |
| A setting | `StoredPrefs` in `crates/settings/src/settings.rs`, then each client's settings page |
| A page's layout or a menu | `nori-library`: `pages`, `rows`, `menus` |
| A provider | `crates/core/src/providers/` ([Providers](providers.md)) |
| A plugin extension point | `wit/plugin.wit` and `crates/plugins` ([The plugin host](plugin-host.md)) |
| A sound stage from a plugin | `crates/audio/src/stage.rs` |
| A JNI method | `crates/android/src/lib.rs` and the Kotlin `external fun` ([Calling the core cheaply](writing-a-client.md#calling-the-core-cheaply)) |
| UI labels and translations | [Translations](translations.md) and the [client resources](#rules-that-hold) |
| A new crate | Its row in the [crate map](../../crates/README.md), checked by `crates/testdir/tests/agents_map.rs` |

A new setting is one `StoredPrefs` field with its `#[setting(...)]` line. `settings_pages`
(`crates/settings/src/settings_pages.rs`) places it on a page for every client. Add the localized
label to each client, including Android in `vm/SettingsPages.kt` and `strings.xml`. Desktop and
terminal share the labels in `crates/words/src/settings.rs`.
`crates/settings/tests/stored_format.rs` guards the stored format.

A new core crate also goes into the list in `crates/android/build.rs`, the dependencies of
`nori-android`, and the `ffi` feature of `nori-core`. If it exports an interface, it also goes into the
binding inputs in `android/core/build.gradle.kts`.

## Tests

Behavior that Rust owns is tested in Rust, on the virtual clock where time matters. Device checks
cover only the Android glue: AudioTrack, MediaCodec, media3, the session, focus, routing and JNI.
`cargo test -p nori-player --test pipeline` runs the player end to end on a virtual clock.
[Testing](testing.md) has the test tiers and the commands.
