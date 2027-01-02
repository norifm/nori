# Writing a client

Start with `nori-host` if you're adding a client. It handles playback and session state.
Your client supplies the interface, translations and platform services. Check
[Architecture](architecture.md#rules-that-hold) before implementing a rule that other clients
might need.

- To integrate a platform, start with [networking](#network), [audio output](#sound)
  and [storage](#disk).
- For a screen or control, see [the UI contract](#the-interface) and
  [which API to call](#what-the-core-decides-at-each-moment).
- To add a binding, see [FFI and error handling](#calling-the-core-cheaply).
- To compare existing implementations, see [the platform table](#the-clients-today).

## Start from nori-host

Desktop, terminal and iPhone all use `Session` in `crates/host/src/session.rs`.
The web worker calls `Session::open_driven` to drive the engine from its event loop.
Android calls the core and engine directly from Kotlin.

Call `nori_core::set_app_version` once at startup, before opening a profile or starting
crash recovery. Pass the version of the installed app, including its beta or nightly suffix.
Update checks, recovery and Jellyfin requests use this value.

Pass the platform resources to `Session::open` in an `Open` value.

- Provide a data directory for `nori.db`, the stream cache, downloads and covers.
- Construct `Net` with a `Transport` for API requests and covers and a `ByteSource` for audio.
- Supply an `AudioOutput`, initial volume and any platform decoders.
- Register mDNS and media controls where available.
- List supported [profile types](providers.md) in `Kinds`.

Set `memory_mb` to the client’s memory budget. Desktop uses 256, iPhone 192 and web 128.
`nori_player::transport::load_control` reserves a quarter for buffered audio, with a
minimum of 16 MB and a maximum of 48 MB.

### What the session does

Use `Handle` for commands. The session owns queue playback, transitions, per-device audio,
AutoMix analysis, stream caching, downloads and search. It also manages remote control and jams.
A LAN guest can use the host's provider without installing a plugin locally.

For the first frame of Home, read the cached data with `Client::home_kept`. Refresh sections
individually with `Client::read_refreshed`. `HomeKept::feed` holds the shelves of sources with a Home of
their own and those plugins add, so a server's profile can have both rows and a feed. Refresh it
with `Client::home_feed_showing`, which gives it to you again as each plugin answers. When plugins
change, compare `Client::home_rev` with the value Home was built with and build it again if it
differs. A client whose system language isn't in the environment passes it to
`Kinds::set_system_locale`. See `crates/host/src/pages.rs`. The player and
system media controls share `Now`, `QueueShown` and `Playback` from `crates/host/src/player.rs`.

Pass the client’s `Syncing` to `Open::sync` for paired remote control and jams. See [Sync](sync.md).

The session can deliver `Said` events on any thread. Dispatch UI updates to the platform's
UI thread. After `Said::Working`, read `progress` once per second until it returns `None`.
After `Said::Syncing`, a library sync has started or ended: while `syncing` returns true, read
`sync_progress` once per second and show it under Offline search (the files a scan has read, or
the songs a server sync has listed out of the server's total). A server with only some music
folders selected has no total for them (`of` is None): show the count alone. When it ends, read
the index counts again.
Report visibility with `in_sight` so the session knows when to discover devices.
When switching profiles, pass the next profile to `close_for`.

### The desktop feature

The default `desktop` feature of `nori-host` supplies the services shared by the desktop and
terminal apps. Disable it for iPhone and web.

- Use `nori-output-cpal` for audio and `nori-http` for HTTP.
- `nori-mpris` integrates with MPRIS on Linux, Now Playing on macOS and system media
  controls on Windows. The desktop feature also provides mDNS, the plugin host and
  Bluetooth on supported platforms.
- `nori_host::desktop::Root` manages sign-in, profile removal, plugin installation and backups.

### Data folders and single instances

Use `nori_host::desktop::folder` to resolve the data directory. An explicit `--data` path
takes precedence. Otherwise use `$XDG_DATA_HOME` on any system, falling back to
`%LOCALAPPDATA%` on Windows or `~/.local/share` elsewhere.

Desktop uses `nori` and terminal uses `nori-terminal`. Through 1.3.0 both used `nori`.
After upgrading, terminal users may need to sign in again.

Acquire the folder lock through `nori_host::desktop::instance` before opening the data.
Record the client type beside the lock. A second desktop launch asks the existing window
to come forward over a loopback connection, passes `XDG_ACTIVATION_TOKEN` for Wayland
and exits. If a different client owns the lock, tell the user and exit. Abort startup on a
lock error.

## What the core already does

`nori-core` re-exports domain modules. For example, `nori_core::playlist` refers to
`nori_queue::playlist`. Check the [crate map](../../crates/README.md) before duplicating any
of the following logic in a client.

- What each page shows, as data: `nori-library` (`pages`, `rows`, `menus`, `car`).
- Numbers for display: `nori_model::numbers`.
- The settings pages: `nori_settings::settings_pages`.
- Colors from covers, the seasons and the seek bar's pacing: `nori-look`.
- The scrobbling accounts and their add form: `nori_core::scrobblers` (`scrobbler_kinds`,
  `scrobbler_fields`, `scrobbler_sign_in`).

## What every client builds

### Network

Implement `Transport` (`crates/net/src/transport.rs`) for API requests and `ByteSource`
for audio. Native clients can reuse `nori-http`, which uses ureq, rustls and webpki roots.
Preserve third-party headers and bodies in `Transport::send`. Report metered connections
through `Transport::network`.

**Timeouts.** An explicit `timeout_ms` covers the entire request. Otherwise apply
`net_policy().read_timeout_ms` to the initial response and each subsequent read.
Audio streams have no overall deadline. `Waits::stall_ms` detects a stalled transfer.

**Routing.** Check `ServerHosts::policy(url)` before applying a profile's server headers,
TLS exceptions or network restrictions. See [connection options](#the-profiles-connection-options)
and [SOCKS5](#the-profiles-proxy).

**Connection reuse.** Share a pool across API requests, covers and audio. `nori-http` keeps
one pool per profile. Never reuse connections from a previous network. A request might use
the wrong interface or time out after the old interface disappears.

- `nori-http` compares the connection's local address with the current route at check-in and
  checkout. A connected UDP socket provides that address without sending a packet.
- Android observes `registerDefaultNetworkCallback` and rebuilds OkHttp clients with a
  network-specific `Dns`. Connections still in use during the switch no longer match the new
  client's DNS configuration when they return to the pool.

### Provider sign-in

The core supplies the approval URL and code through `SignInEvent::CodeShown`. The client opens or
copies the URL while the core checks the code. A browser launch failure leaves the code active.

The desktop and terminal apps run the embedded sign-in page in a child process
(`crates/sign-in-window`; on Linux the program `nori-gtk`). The child signals when the web view is ready. If it exits before then,
the client offers cookie paste and keeps the original sign-in URL available to copy.

### A login the server stops taking

When a server refuses the saved login (Subsonic errors 40 to 44), the core lists the profile in
`ProfileRules::signed_out` and reports the rules. A group lists the members concerned. The profile leaves the
list when the server takes a login again.

- When an id joins the list, ask once to sign in, naming the server with `server_called`. "Sign in"
  opens that profile's form filled in. Close the question when the id leaves the list.
- Show "Signed out" beside the profile while it is listed.
- Playback stops on the song it cannot load with `PlaybackError::SignIn` instead of skipping on.

Leave retries to the core. It lets one request through every ten seconds and answers the rest
itself, the covers `CoverNet` loads included.

Navidrome locks an account for 20 seconds after a few wrong logins, another device's too, and then refuses
the right password. The core asks Navidrome's own login which it is. A locked account is never listed:
requests, covers and songs wait up to 20 seconds and go on. Signing in waits as well, so keep showing that it is
connecting. A web server in front of Navidrome has to let `/auth/login` through for this.

A client that loads its own covers, as a browser does, asks `Client::cover_failed` about each one that fails
and loads it again when that says so.

### The profile's connection options

Render `form_fields(info, platform, profile, adding)` in order. It reads
`ProviderInfo::fields` and omits fields the user doesn't need.

- Hide Wi-Fi only on `Platform::Computer`. Desktop and terminal treat
  every network as unmetered.
- Hide the user and password while an API key is present.
- Show the name first when editing. In Settings, a row edits its profile or group.
  The profile picker switches libraries. Keep removal separate and ask before deleting.

Open **Advanced** when `advanced_shown` indicates an existing value. On save, use
`form_taken` to update only the visible fields. Preserve values hidden by the form.

Use a text field for credentials and one line per HTTP header. Use switches for legacy
authentication, self-signed certificates and Wi-Fi only. For a client certificate or proxy,
show the current selection in a row and open a sheet to edit it.

| Option | Where it acts |
| --- | --- |
| Second address | `login_check` during sign-in and `Client::choose_address` after failures or network changes |
| API key, legacy authentication | `ServerConfig` selects how the core signs requests |
| Extra headers | The transport attaches them only to requests that match `ServerHosts::policy` |
| Self-signed certificate | The transport skips certificate verification for the configured server |
| Client certificate | Load PKCS#12 from `<data>/certs/<client_cert>`. If the transport cannot load it, the profile opens without it. Include the file in backups. |
| Wi-Fi only | Android blocks server requests on metered networks |

Recheck the destination after **every redirect**. Apply custom headers and TLS exceptions
only to hops that match the server. A redirect to a cover CDN, for example, must never
forward the server’s extra headers.

- `nori-http` (`Http::for_profile(profile, data)`) follows redirects itself. The server's hops go over an
  agent with the profile's TLS config, built once per profile, and every other hop over a plain agent.
- Android's OkHttp adds the headers in a network interceptor, which runs at each hop. Its trust manager
  and key manager ask `ServerHosts` about the host of each TLS handshake.

Groups inherit connection settings from their members. For a cover or stream URL,
`MemberHosts::at` matches the server address. If several profiles use the same address,
match the signed `u` or `apiKey` parameter, falling back to the first match.

Give each member its own transport through `Open::member_net` and `Core::open_source`.
That preserves account-specific headers and TLS settings even on a shared server, and routes
third-party requests through the correct proxy. Native clients use `Http::in_use` and
`Http::member_net`. Android's `Http.kt` uses `transportOf` with a shared pool.

`nori-cert` reads the `.p12` file and checks its MAC first. It reads bags in the clear, PBES2 with AES
(OpenSSL 3), and PKCS#12's 3DES and RC2 with SHA-1 (older exports). Every client calls it:

| Function | What it does |
| --- | --- |
| `import_client_cert` | Validate the file and password or return `CertError`. Name the copy `<profile id>-<hash>.p12` to preserve the original until the user saves the profile. |
| `client_identity` | Return the key and certificate chain for the transport. |
| `forget_unused_client_certs` | Delete files unreferenced by saved profiles. Call at startup before opening an import form. |

### The profile's proxy

`SavedServer::proxy` stores a SOCKS5 proxy with optional RFC 1929 credentials. Let the
proxy resolve hostnames. Resolving names locally before routing can send DNS requests
outside the configured proxy.

**Edit the proxy.** Render `FormField::Proxy` under **Advanced**. Show `proxy_address`
or an empty state. Edit the address, username and masked password in a sheet. On save,
call `proxy_from_form`. Keep the sheet open and translate `ProxyError` on failure.
An empty address and **Remove** both clear the proxy.

**Route connections.** Call `skips_proxy(host)` before connecting. Local devices need
direct access for remote control and jams.

| Destination | Route |
| --- | --- |
| `localhost` or `.local` hostname | Direct |
| Loopback, private, shared (`100.64.0.0/10`), link-local or IPv6 unique-local address | Direct |
| Other IP addresses and hostnames | SOCKS5 proxy, including name resolution |

`Http::for_profile` configures the `nori-http` connector. Its
[SOCKS5 implementation](../../crates/http/src/socks.rs) applies the same bypass rules
to a proxy from the environment. Android uses an OkHttp `ProxySelector` and registers
a process-wide Java `Authenticator` only for configured SOCKS credentials.
Use `Http.transportOf` for a different profile.

**Handle browser sign-in separately.** An embedded sign-in page may lack proxy support
even when the API works.

| Platform | Behavior |
| --- | --- |
| Android | Configure AndroidX WebKit `ProxyController` and `proxy_bypass_rules()`. WebView can't supply proxy credentials. |
| Linux and Windows | wry forwards the proxy to WebKitGTK or WebView2 without a bypass list. Authenticated proxies return `NoWindow::ProxyUnsupported`. |
| macOS | The minimum supported macOS version predates WKWebView proxy support. Return `NoWindow::ProxyUnsupported` for any configured proxy. |
| Web | Browser `fetch` uses browser networking. Omit proxy fields. |

Offer the alternative sign-in method if the window can't open. On Linux, `NoWindow::NoTls`
means GIO couldn't load TLS. Check `glib-networking` and `GIO_MODULE_DIR`.

Use the active profile's transport even outside a session, including for jam joins
(`Root::http` or iPhone's `Client::transport`) and early plugin requests.

Raw plugin sockets, cast connections, the LAN server and mDNS bypass the proxy.
HTTP requests from plugins, remote control polls, provider streams and animated covers use the
profile's transport.

A single plugin instance can serve multiple profiles. `Worker::serving` switches the active
provider account before a call. `Worker::through` routes requests through the corresponding
transport. `check_profile` uses the profile being checked. Other extension points use the
currently open profile.

Translate each proxy `FailureKind` into a message that explains which connection failed.

| Kind | When |
| --- | --- |
| `ProxyUnreachable` | The proxy does not take the connection, or does not answer as SOCKS5 |
| `ProxyLogin` | The proxy refuses the login, or asks for one it was not given |
| `ProxyNoRoute` | The proxy cannot connect to the server |

`nori-http` classifies failures in its connector. On Android, only wrap proxy connection
failures from `EventListener.connectFailed` in `ProxyFailureException`. Java exposes several
SOCKS errors as `SocketException`, so `Http.kt` uses `proxyFailure` to distinguish
authentication failures from routing errors by message.

### Sound

Implement `nori_engine::AudioOutput`, or use `nori-output-cpal` (PipeWire or ALSA, CoreAudio, WASAPI).
The output pulls from the engine's `Feed`, which is lock-free and does not allocate.

| Method | What the output does |
|---|---|
| `open` | Choose the closest supported format to the requested one |
| `start`, `pause`, `resume`, `close` | Start or stop reading `Feed` on the audio thread |
| `latency_us` | Report the delay before a sample read now becomes audible |
| `mixed_us` | Report the portion of that delay already mixed by the device, such as Bluetooth latency |
| `takes_float`, `float` | Negotiate floating-point audio for high quality output |
| `watch` | Report the active output to `DeviceWatch` for per-device settings |
| `shallow` | Reduce buffer depth during live sound adjustments |
| `failed` | Report an output that stopped and failed to reopen |
| `ramp`, `flush`, `holding`, `bursts` | Manage deep buffers |
| `direct` | Have the engine write the device itself, as on Android's AudioTrack (`Direct`) |

Add these capabilities only on supported platforms.

- Implement `OffloadOutput` for hardware decoding. `nori_player::policy` disallows
  offload on USB and when the engine must process samples.
- For bit-perfect output, call `Engine::set_output` with `OutputFacts::bit_perfect`.
- Supply `Platform::aac` for HE-AAC (Android MediaCodec) or `Platform::later` for an
  asynchronous decoder (WebCodecs). The fallback decodes only the AAC-LC core.

### Disk

Open `Settings::open` before any other access to `nori.db` so the
[database recovery checks](architecture.md#the-app-database) run first.
Read `Settings::repair` at startup and after every profile opens. Show any recovery notice
even during onboarding, preserve it across screen recreation, and call `Settings::repair_said`
only after the user dismisses it.

Before removing files or queued work, check `Settings::saved`. A temporary database or partial
recovery can omit profiles that still exist on disk. Use `Settings::saved_servers` for
profile-based cleanup such as client certificates. A `None` result means skip cleanup.

Report background transitions with `Session::in_sight(false)` and shutdown with `Root::closed`.
Without the host, request `Settings::checkpoint` on background entry, as Android does in `onStop`.

Give `nori_engine::Store` a directory for downloads and the stream cache. The core applies
`cache_mb` and decides which cached tracks to evict. The web client sets `keeps_music: false`.
Offline mode and the offline bridge also play songs that are whole in the stream cache. The host does this
for its `Store`. A client with its own cache implements `StreamCache`, passes it to
`Core::stream_cache_opened` and calls `Core::stream_cached` for each song that becomes whole.

Use `Core::download_name` as the storage key. It combines the song ID with the owning profile ID,
so groups see the same file as their members. Preserve legacy filenames from before 1.3.
For a user-visible file, pass the first 4 KiB of downloaded audio to `Core::download_layout`.
It returns the artist, album and filename when it recognizes the container. Store the association
with the key privately and reserve the path exclusively. Different recordings can have identical tags.
`Downloader::new` checks the store on startup. Clients with separate storage, such as Android's
Media3 cache, use `Core::download_names_unsettled` and `Core::download_names_settled`.

### Media controls

The media controls are `nori-mpris` on Linux, macOS and Windows, the media session on Android, and
`MPRemoteCommandCenter` with `MPNowPlayingInfoCenter` on iPhone. Media keys go to
`Handle::media_key`, and a toggle or a skip goes to the core's `media_button`, where a plugin can
decide.

On desktop, **Settings → Appearance → Keep playing when closed** makes the close button hide
the window. Launching nori again, calling MPRIS Raise or clicking the tray icon brings it back.
On macOS, nori hides the app so you can also reopen it from the Dock. Ctrl+Q quits on Linux and
Windows. On macOS, use ⌘Q.

On Wayland, nori detaches the window's buffer immediately. A hidden workspace may never get another
frame callback. When you reopen the window, winit creates a new surface and waits for the compositor
to configure it. The renderer attaches the existing OpenGL context to that surface, keeping the
textures for the interface and covers.

**Show in the tray** adds a StatusNotifierItem on Linux or an icon in the Windows notification area.
On macOS, **Show in the menu bar** adds a status item. The menu lets you show the window, play or
pause, skip tracks and quit.
Changing the language rebuilds the menu. On Linux, turning the icon off closes its session bus
connection, which removes the icon.

When another device plays, hide the local session from MPRIS, Now Playing and the iPhone
lock screen (`Playback::shown_to_system`). Otherwise a Bluetooth headset connected to both
devices may send play or pause to the wrong one.

On Android, report remote playback with Media3's `DeviceInfo.PLAYBACK_TYPE_REMOTE`
(`remote/RemoteDevicePlayer.kt`). Release the local player and audio focus. If the user
dismisses the app while the phone is idle, stop the playback service, end the media session
and call `Remote::serve(false)`. A background device that stops serving also stops following
its peer.

### Audio focus and the system's events

Forward platform events to the shared engine and core.

- **Audio focus.** Call `Engine::focus` on each change. The engine consults the
  `audio-focus` plugin hook, handles pause and resume, then emits `Event::Focus`.
  On platforms that require an explicit request, supply `FocusRequest`.
- **Disconnection or route change.** Apply the returned `pause` or `pause_now` action
  or switch to the new device's sound profile.
- **Going to the background.** Save the queue (`QueueMoment::Closing`).
- **A long pause.** The engine releases the output and sends `Event::LongPause`. Playback
  reopens the output. Keep the media session and notification until the user closes them.
  If the app is in the background, `Remote` stops polling a LAN jam host but keeps the LAN listener
  open. Polling resumes when playback starts or the app returns to the foreground. The client
  reports those changes through `played` and `sight`.

A feature only one platform can have, such as Android Auto, widgets or the iPhone's Live Activity, may live
wholly in its client. What it shows still comes from the core.

### Covers

When opening a page from a tile, show the tile's title, cover, colors and counts while
the page loads. Keep a few recently opened tiles, as Android's `Nav` does.

1. Request the view's pixel size from the `nori-covers` `Loader`. Use `Loader::new` for
   tightly packed RGBA or `Loader::with_paint` with a custom `Paint` for platform images.
   Drop the `Ticket` to cancel a request.
2. Share downloads between views. `cover_rendition` requests only 320 and 800 px.
   For a provider URL, use `Provider::cover_sizes` to find the smallest available image
   large enough for each size.
3. Pass the core's `cover_addresses` to `Loader::request_standing_in`. It returns a smaller
   cached image first, then the larger one. If the client manages its own images, as Android
   does with Bitmaps, choose the temporary image with `nori_covers::stand_in`.
4. Use `nori_look::cover::derive` for page colors. On `nori-host`, `Handle::cover` supplies
   the colors with the image and reuses the first palette if `CoverColours::alike` matches.
   Keep the first tint for an album, artist or playlist even if the page returns a new cover
   ID. Mixes and lists follow the current cover (`nori_look::cover::page_tint`).

Keep the placeholder for HEIF or AVIF images. nori can't decode those formats.

Store artwork for downloads outside the disk cache so clearing it doesn't remove offline
covers. Set `kept_dir` under app data. Pass `download_covers` to `Loader::keep_only` on a
background thread when a profile opens and when downloads are queued or removed.
The `nori-host` session handles this for its clients.

### Editing a playlist

Open the same editor from the playlist menu and the page's edit button. Keep the playlist's source
and its local or server identity with the dialog, even if the user opens another page. Ask
`Client::playlist_editable_in` before offering edits and `Client::playlist_cover_allowed` before
offering a picture. The latter needs an editable server playlist and a password on Navidrome 0.61
or later. OpenSubsonic's `updatePlaylist` takes the name alone.

Read at most `picture_read_most()` bytes from a picked file. Off the UI thread, `playlist_picture`
crops the center square and returns a 1024 px PNG for the preview and the upload. Send the name
and optional PNG together in `PlaylistChange::Details`. The client uploads the picture first through
Navidrome's native API, then sends a changed name. If the second request fails, the server keeps
the picture. Refresh the playlist and its cards after a save.

### The interface

Render the core's page data. Format counts, plurals, times and sizes locally. Map enums
such as `PlaybackError`, `SongAction` and `ReleaseKind` to [translated labels](translations.md).

- **Settings** — Render `settings_pages` for the appropriate `SettingsClient`. Respect the
  visibility and enabled flags. Call `setting_set` with the setting name and apply the returned
  `SettingChange`. `Session::setting` handles both steps on `nori-host`.
- **Backups** — The client picks a file and prompts for a password. Save the encrypted bytes
  from `backup_make`. Apply the `SettingChange` from `backup_restore`. Restoring plugins can download
  executable code. Pass `restore_plugins = false` to leave the device's plugins and repositories
  alone. These APIs require the core's `plugins` feature, unavailable on web.
- **Loading** — Show a cached page immediately. Otherwise wait `Stage::quick_load_ms` before
  drawing `sketch` placeholders in `SKETCH`. With Full motion, animate `SKETCH_SHEEN` every
  `sheen_ms` and fade in the result over `fade_ms`. Reduced and E-ink modes replace static
  placeholders directly. Use nori's motion setting for these transitions.
- **Appearance** — Resolve System using the OS theme, or Night on iOS 12. Use `theme_palette`
  with `ThemeMode`, `ThemeSeason` and the current date. Midnight disables `covers_tint_pages`.
- **Rendering** — Redraw only when visible state changes. A paused player needs no frame loop.
  For profiling, send platform counters to `nori-perf` as in the [perf build](building.md#the-perf-build).

## What the core decides at each moment

Use the host API where available. Android invokes the corresponding core APIs from Kotlin.

| Event or action | Core API | Host API |
|---|---|---|
| A song arrives | `queue::Session::song_arrived` gives `SongSteps`: save, autofill, bridge, measure | The session |
| A queue is shuffled, or `SongSteps::arrange` | Call `queue::Session::arrange` off the main thread. When it returns true, take the play order again: with AutoMix on, the next songs now follow each other in a mix. | The session |
| The sleep timer | `queue::Session::sleep_pick`, `sleep_due`, `sleep_stopped` | `Handle::sleep_pick` |
| Where the music plays | `destination` gives one `Destination` | `Handle::destination` |
| The songs to fetch ahead | `Client::precache_now` | The engine |
| A new output | `Core::device_arrive`, then `Client::device_curve` for AutoEQ | Pass the arrival from `Said::Curve` to `Session::curve_answer` |
| Equalizer visibility changes | `tuning::SoundTuning` gives the buffer depth | `Session::sound_page` |
| The queue to save | `rules::queue_keep(QueueMoment)` | The session |
| Network failure during playback | `Core::bridge_take` gives a `BridgeTake` | The session |
| A song removed or the queue cleared | `undo::UNDO_MS`, `playlist_restore`, `playlist_restore_all` | `Session::put_back`, `put_back_cleared` |
| Something else plays in place of the queue | Before setting the new queue, `Core::queue_replaced`. A player that sets the new queue's shuffle first calls `playlist_replacing` before that, or the old play order is lost. | The session |
| Restore the queue played before | `Core::previous_queue` to show it, `previous_load`, then `previous_swap` in the step that sets it | `QueueShown::previous`, `Handle::restore_previous` |
| The queue's own actions | `menus::queue_actions` | The same |
| Load a page | `Client::read_cached(read, PageShown)` | `crates/host/src/pages.rs` |
| A list read a page at a time | `paged::Paged` | The same |
| An artist page's about part, read after the page | `Read::ArtistAbout`, then `pages::ArtistAbout::of` | `PageAsk::ArtistAbout` |
| An artist page's top songs | `library::artist_top_songs` | Android only |
| A keystroke in search | `SearchSession`, whose `SearchView` holds a `SearchShown`. Drop a view with a lower `turn` than the one shown. | `search_typed` (`search_typed_soon` on the thread that draws), `search_server` |
| A search sent (Enter) or a result of it used | `Core::search_remember_recent` | `Handle::search_used` |
| What an empty search offers | `Core::genre_tiles(search_genres_shown())`, `Core::browse_decades`; a decade's songs, `Core::decade_songs` | `PageAsk::Browse`, `PageAsk::Decades`, `PageAsk::Decade` |
| Search results | `SearchView::layout`, `kinds` and `kind`. A section with `more` opens the full list for that kind. | `search_pick` |
| Cloud results in search | Keep the cloud icon. When `library_only` is true, gray out cloud results and disable their actions. | `search_library_only` |
| Home's queue offer | `Client::queue_offer_kept` at once, then `Client::queue_offer`, kept by `offer::Offered` | `Handle::queue_offer_kept`, `Handle::queue_offer` |
| Offline mode | Keep the switch below the profile actions, including when off. The terminal uses Devices. While `Client::offline_mode` is on, `home_kept` and `home_row_downloaded` read only the downloads and the songs whole in the stream cache, so skip the server refresh and the mixes, and show **Turn off** under Home's title | `Handle::read_home`, `PageAsk::HomeRow` |
| Lyrics for the song heard | `Client::lyrics_for`, `lyrics_follow::LyricsHeard` | `Handle::lyrics_heard`, `Said::Lyrics` |
| Adding a profile, signing in | `providers::flow`: `AddFlow`, `SignInFlow` | `Account::signed_in` |
| The first run | `providers::flow::WelcomeFlow`, then `setup::setup_steps`, `setup_answers`, `setup_settings` and `setup_covers` | The client |
| Change a favorite | `Client::star_in` | `Handle::star`, `Handle::star_song` |
| **Library › All** | `Core::library_overview` makes a shelf per section from the pages `Core::library_overview_reads` names. Pass one seed per opening so Random keeps its shuffle across refreshes. | `PageAsk::LibraryShelves { sort, reversed, seed }` |
| Keep a playlist downloaded | `Core::download_playlist`, `Client::kept_playlists_sync` | `Handle::download_playlist` |
| Keep the favorites downloaded | `Core::download_playlist` with `favorites_kept_id`, then `Client::kept_favorites_written` after each song's heart | `Handle::download_later`; `Handle::star` does the rest |

### Refresh pages and search results

Display cached data immediately. Replace it only if the server response differs. Report an
error when neither source can supply a page. For paginated lists, allow only one outstanding
request. Retry a failed page on the next request so the list doesn't end prematurely.

`SearchSession::ask_each` searches sources and playlists together. Show local matches on each
keystroke, query the server after typing pauses and cancel superseded requests. Replace partial
results with the complete result in profile order. Until a new query has an answer, keep showing the last one. Use the core's layout for **All** and the
individual filters. A new query starts on **All**.

Draw `SearchView::groups` below the results: what each plugin found, under its title. They come
through the observer as each plugin answers. The view `ask_each` returns waits for all of them, so
show the server's answer from the observer too.
When plugins change, call `SearchSession::plugins_changed` (`Handle::search_plugins_changed`) and show
the view it returns: a plugin turned off leaves the results without another search. List a
group in a preview with `search::group_preview`.

Record a recent search only on submission or when the user opens or plays a result. Playing
a song from search queues only that song. Pass `Search` as the origin to `Handle::play`.

For an octo-fiesta profile using the octo-ytmusic bridge, `X-Nori-Search: octo-ytmusic` enables
early matches. The core sends a second `search3` request prefixed with `nori-preview:`.
Only the ordinary response can update the index.

### Keep favorites consistent

Call `Client::star_in` with the item's source. The core updates the UI through `StarsShown::moved`
before sending the change. If the source rejects it, the core restores the previous state and
sends a second notification. Read `Core::starred_in` for one item or `Core::seals` for a list
after each notification. A client-side copy could hide the rollback.

After restoring the queue, call `Client::queue_favourites` unless the host already does it.
Read the current queue record when redrawing the player. A song's favorite status may have
changed on another device. [Providers](providers.md#favorite-marks) explains how partial lists
and multiple accounts affect reconciliation.

### Playback and onboarding

- Offer undo for `UNDO_MS`. After that interval `playlist_restore` rejects the request.
- Only the playing device looks up and synchronizes lyrics. Remote clients display the lyrics it sends.
- When removing a song from a downloaded playlist, delete its offline copy only if playlist sync
  downloaded it and no other downloaded playlist needs it.

- **The first run starts with no profile.** Use [`welcome_choices`](../../crates/core/src/providers/flow.rs)
  to show the library immediately. Clients that support provider plugins reserve the featured rows
  while checking repositories. Enable a row when its source is available. Replace the progress row
  in place with **More plugins** when there are other providers. Expand them inline and keep recovery
  actions visible. The web client shows only the library.
  Users can choose several sources. Install only the plugins they select, keeping the platform’s
  download confirmation or install preview. One source opens its own sign-in page. Several open a list.
  The app opens under that list once the first profile connects.
  The questions follow. Each answer changes settings by name. Only devices with mobile data ask
  about its quality. The AutoMix question plays the same four covers on every client.
  **Online extras** uses the switches from **Settings** for lyrics and similar music. They apply to
  every profile. The main switch stays in **Settings**. **AutoEQ for headphones** in **Sound** controls
  automatic suggestions and list updates together. The equalizer can still fetch presets on request.
  **Make it yours** uses the appearance and season rows. Restoring profiles or adding more skips setup.
  The [web image](building.md#web-setup-on-the-first-visit) can preset settings before sign-in.
  Pass their names to `setup::setup_unset` to keep only questions with a setting left to choose.
- **The profiles keep the user's order** (`StoredPrefs::servers`). Every list and switcher shows them in
  that order, and switching keeps it.

## The clients today

Compare the platform implementations before choosing a backend.

| Client | Session | Sound | HTTP | Media controls | Covers |
|---|---|---|---|---|---|
| Android | The core and `nori-engine`, from Kotlin | AudioTrack, MediaCodec, offload, bit-perfect USB | OkHttp through media3 | media3 session, Android Auto, widget | Bitmaps (`CoverPixels`) |
| The terminal app | `nori-host` | cpal | `nori-http` | MPRIS, macOS Now Playing | RGBA, through ratatui-image |
| The desktop app | `nori-host` | cpal | `nori-http` | MPRIS, macOS Now Playing, Windows SMTC | RGBA, in Slint |
| The iPhone app | `nori-host`, behind a C ABI | AURemoteIO | `nori-http` | `MPRemoteCommandCenter` | RGBA, into `CGImage` |
| The web client | `nori-host`, its engine driven by a worker | AudioWorklet, WebCodecs | `fetch` | The Media Session API | The browser, from addresses |

[The iPhone client](iphone.md) describes the iPhone app, including plugins, widgets and its Live Activity.

### Android around the engine

Android plays only through `nori-engine`, with its AudioTrack writer in `crates/android/src/track.rs`.
media3 stays for the session, the notification, Android Auto, the stream cache and downloads. OkHttp
(`android/core/src/main/kotlin/dev/nori/music/net/Http.kt`) is the one HTTP client, and the engine reads
song bytes through media3's cache over it.

Around the engine, Android keeps these in Kotlin:

| Part | Where |
|---|---|
| Per-device sound | `Outputs.kt`, `DeviceSound.kt` |
| Bit-perfect USB | `BitPerfect.kt` |
| The offline bridge's network watch | `OfflineBridge.kt` |
| A media3 player that mirrors the core's queue for the session | `EnginePlayer` in `RustPlayer.kt` |

Apply queue edits in Rust first, then update the Media3 mirror from the result.

Open the profile off the main thread with `Nori.core` and `Nori.client`. UI code uses
`Nori.coreNow` and `Nori.clientNow`, which return null until the profile opens.
If storage is unreadable, display `Nori.unopened` with **Try Again**. Call `Nori.retryOpen`
on retry and when the app returns to the foreground.

## Calling the core cheaply

Pass a response or page per call. Keep per-frame and per-buffer operations on the fast path.

| Client | Binding |
|---|---|
| Rust | Depend on `nori-core` with `default-features = false`. Enable `plugins` for plugin providers. |
| Android | Generate Kotlin bindings with UniFFI. Use direct JNI methods for per-frame, per-buffer and per-row operations. |
| iPhone | Declare the C ABI in `iphone/App/nori_ios.h` and `nori_iphone.h`. Borrow page data in the page callback and use a render callback for audio. |
| Web | Export through wasm-bindgen. Send each page once as MessagePack and transfer its buffer from the worker. Use [the shared codec](../../web/src/records.ts) for records. |

### Android bindings

`crates/android/build.rs` generates UniFFI scaffolding. Run
`cargo run -p uniffi-bindgen -- bindings src:nori-android <dir>` to generate Kotlin.

Register raw methods with `RegisterNatives` in `crates/android/src/lib.rs`. Match the Kotlin
`external fun` signature and annotations. Use `@CriticalNative` for primitive-only methods
without an environment or class parameter. Use `@FastNative` for short operations on arrays
or direct buffers without callbacks. Validate pointers and lengths before creating Rust slices.
Keep conversion code allocation-free and put business logic in the core.

### Failures across bindings

A Rust panic unwinding across JNI or C can abort the process. Wrap raw entry points with
`nori_core::door::door` or `door_or`. Choose a failure value the caller can distinguish from
success, such as `-1` for a missing slot or `NaN` for unavailable progress. See
`crates/testdir/tests/doors.rs`. UniFFI maps panics to Kotlin's `uniffi.InternalException`.

Handle Kotlin exceptions in the other direction too. Void callbacks log the exception and
return. Fallible callbacks convert `UnexpectedUniFFICallbackError` to an error such as
`BtFailure` or `DeviceMusicFailure`. `crates/android/build.rs` patches the scaffolding and
rejects unhandled callbacks. `KOTLIN_ANSWERS` lists methods that already handle platform
failures. Socket readers, Bluetooth and NSD callbacks must catch exceptions on their own threads.

## What stays in the client

Keep frame-by-frame work local unless a benchmark shows the binding call is fast enough.
The Android debug build's `bench` command compares binding calls with equivalent Kotlin code.

- Handle gestures, spring animations, text layout, glyph caches, bitmaps and lyric rendering
  in the client. Use `LyricClock` for timing.
- Keep optimistic UI state until the player acknowledges the action. On Android,
  `PlayerConnection.ticket` and `data/Pending.kt` track skips, moves and removals.
  A timeout cannot tell whether the command succeeded.
- Integrate media sessions, TLS configuration, network monitoring and notifications with
  platform APIs. Convert platform errors into core error types.

### Twins of Kotlin logic

For performance-sensitive operations that run in Kotlin on Android and Rust elsewhere,
use the same inputs to verify both implementations.

1. When the Kotlin code changes, copy the updated functions to `crates/core/testdata/twins/CoreTwins.kt`.
2. Run `tools/twins.sh` to generate `core_twins.tsv` on the JVM.
3. Run `cargo test -p nori-core --test core twins::`. The Rust output must match every row.
