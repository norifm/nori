# Crate map

Each name matches a directory under `crates/`. See [Architecture](../docs/developers/architecture.md)
for how the crates work together and [where to change things](../docs/developers/architecture.md#where-to-change-things).

| crate | Responsibility |
|---|---|
| player | Decoding, effects, transitions, AutoMix including the optional beat model, queue order and audio policy without I/O |
| beat-model | The weights of Nori's networks, apart from the player so its edits don't copy them |
| engine | Playback thread, sources, demux, timed receiver audio, output ring, offload and stream cache |
| core | Per-profile Core, Subsonic and Jellyfin clients and other providers |
| jellyfin | Jellyfin device sessions and API responses for sign-in, library reads and playlist edits |
| host | Shared sessions, provider receiver sockets, queue persistence, remote control, index sync, media controls and plugins' Bluetooth and USB on computers |
| model | Records, CoreError and logging |
| db | SQLite, FTS5 and background writes |
| net | Request signing, transport and stream cache keys |
| library | Browsing, search, mixes, playlists, layouts, menus and car tree |
| automix | Analysis store and transition planner |
| local | File discovery, tags, fingerprints and identity across moves |
| stretch | Signalsmith time stretch and pitch shift |
| cert, backup | Client certificates and encrypted backups |
| settings, settings-derive | StoredPrefs, codecs, storage and settings pages |
| lyrics | Services, formats, scoring, sync and lyrics clock |
| queue | Playback controls, autofill, offline bridge and scrobbling |
| transfers | Downloads and stream cache order |
| devices | Outputs, per-device profiles, AutoEQ and the equalizers devices store themselves |
| covers, look | Artwork cache and decoding, colors, themes and lyric pacing |
| perf | Performance recorder and reports |
| plugins | Wasmtime host, isolated receiver workers, stores, settings overrides, sound stages, plugin pages and what plugins may send to USB devices; the LAN cast host and nori's own DLNA and Chromecast casters |
| plugin-index, plugin-sdk | Repository metadata, package checks and Rust bindings for plugin authors |
| sink-protocol | Frames exchanged with deep cast speakers |
| remote | LAN protocol, device rules and jam membership |
| sync | Encrypted pairing, profile sync, remote control and jam rooms |
| tasks, time | Executors and the shared clock |
| android | UniFFI, JNI and AudioTrack for the Kotlin client in `android/` |
| uniffi-jni-runtime, uniffi-bindgen | JNI runtime and Kotlin binding generator |
| http, output-cpal, mpris | Desktop transport, audio output, media controls and tray |
| cli | Terminal app and ratatui screens |
| desktop, desktop-ui | Desktop app, [local API](../docs/developers/local-api.md) and Slint interface |
| sign-in-window, sign-in-page | Provider sign-in in a separate desktop web view: the client's side, and the page |
| gtk | `nori-gtk`, the Linux program with the sign-in page and the file pickers |
| web | Worker and AudioWorklet for the Svelte client in `web/src/` |
| web-codecs | Vorbis, ALAC and Opus decoders for the web player, in a module of their own |
| web-rhythm | Nori's rhythm model as the web's own module, read in a worker of its own |
| web-letters | The words of a song's lyrics found in the song, as another module and worker of the web's |
| ios | C interface for the Swift iPhone app in `iphone/` |
| testdir | Temporary directories and checkout tests |
| windows-res | Windows icons and version information |
