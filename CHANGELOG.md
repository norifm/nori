# Changelog

For recent releases, start with **Highlights**. The full list follows, grouped by the kind
of change. [How release notes are prepared](docs/developers/building.md#short-release-notes)

## [Unreleased]

## [1.3.7] - 2026-12-20

### Highlights

- **Reorder long playlists.** On desktop, drag a song to either edge and hold it there to scroll through the playlist.
- **Move songs farther.** Drag past the visible queue in one motion on Android, desktop and web.
- **Listen offline.** Turn on offline mode below your profiles to browse downloads on Home.
- **Cast directly.** Play music on Chromecast, Android TV and DLNA devices without installing a plugin.
- **Edit local playlists.** Rearrange your local music and export playlists as M3U files.

**Plus 10 more bug fixes.**

### Added

- Underline selected tabs and show search counts across clients (#386)
- Compact continue card and single mix shelf across clients (#387)
- Flatten queue controls and add return arrow across clients (#388)
- Refine album metadata, artist framing and mobile web artwork (#389)
- Show a genre's or decade's albums, artists and songs (#383)
- **local:** Edit playlists in local files mode and export m3u (#391)
- Cast to DLNA and Chromecast devices without a plugin (#395)
- Sort a playlist's songs across clients (#396)
- Page search songs and albums and show the server being asked (#401)
- Add an offline mode that fills Home from downloads (#403)
- **settings:** Reorganize controls across clients and put offline mode below profiles (#407)
- **desktop:** Drag songs to reorder long playlists (#416)
- **queue:** Scroll while dragging a song near either edge (#413)

### Fixed

- Open genre and decade pages quickly and in their own layout (#392)
- **android:** Fit the player's sleeve to wider screens such as foldables (#394)
- **ui:** Match Android sort controls and selection underlines (#397)
- **desktop:** Keep the folder tree's scroll when an opened folder is read (#398)
- Save ratings from a profile group on the song's own server (#402)
- Cast to Android TVs and start casts in about a second (#400)
- **search:** Omit misleading zero album counts from octo-fiesta results (#404)
- **covers:** Route non-interleaved sequential JPEGs through jpeg-decoder (#409)
- **desktop:** Request the virtual keyboard and offer text editing menus (#411)
- **desktop:** Preserve search history and fit Library navigation in narrow windows (#405)
- **desktop:** Fit Now Playing, steady queue controls and follow active lyrics (#406)

## [1.3.6] - 2026-12-16

### Highlights

- **Browse folders.** Find Folders in Library for supported profiles, including local files and Subsonic servers.
- **Filter Home recommendations.** Choose a mood or activity under Listen now when a provider offers filters; All restores the usual feed.
- **Auto-accept song requests.** Hosts can enable Auto-accept song requests for each Jam; requests already waiting still need approval.
- **Stream higher-quality audio.** When allowed by network settings, a higher-quality server version can play instead of a lower-quality download.
- **Manage long queues.** Opening or editing large queues no longer freezes desktop, Android or web.

**Plus 15 more bug fixes and performance improvements.**

### Added

- Unify downloads queue panel and allow cancelling from pages (#334)
- Unify desktop and web navigation around Library hub (#336)
- **android:** Align Decades list with Genres and Folders (#341)
- Add Folders section to Library (#337)
- Add Songs and Name sort options to Genres (#342)
- Add a per-user Windows desktop installer alongside the ZIP (#355)
- Stream higher-quality server version over lower-quality downloads (#349)
- Keyboard navigation on the desktop and the web (#350)
- Align desktop Listening and page headers with Android (#360)
- Let listeners filter Home recommendations by mood or activity (#366)
- Show what each folder holds before it is opened (#364)
- Let jam hosts auto-accept song requests (#367)
- Swipe back and forward on desktop without interrupting scrolling (#370)
- Fit the desktop app in narrow windows (#379)
- Show the Library's All page as a shelf per section (#372)

### Fixed

- **desktop:** Enter macOS widget extension through _NSExtensionMain (#333)
- Protect audio playback under load on Windows, macOS and iPod (#344)
- Keep Android playback in sync across track changes and Opus seeks (#347)
- Retry queued listens when a connection returns (#354)
- Keep the playing song visible on idle Android TVs (#351)
- Make listening stats readable on Android (#352)
- Deliver macOS widget actions on ad hoc builds (#356)
- Keep Windows audio buffered when the device period is unknown (#363)
- Stop long queues from freezing desktop, Android and the web (#373)
- Remember the desktop window size, position and mode on relaunch (#375)
- Keep search visible in narrow desktop windows (#376)
- Keep desktop controls in reach with the queue open (#377)
- Handle touchscreen taps and scrolling in the desktop client (#380)

### Performance

- Speed up multi-source library merges and search (#359)
- Fill the Library's Genres, Artists and Albums pages sooner (#357)
- Reuse local mirrors and speed up large library imports (#361)

## [1.3.5] - 2026-12-14

### Highlights

- **Reorder shuffled queue.** Hold and drag an upcoming song; turning shuffle off restores the original order.
- **Add albums to playlists.** Choose Add to playlist from an album's menu to add missing tracks or create a playlist.
- **Search playlist choices.** Filter the picker and find recently edited playlists first; a new playlist can use your search as its name.
- **Play local copies.** In a group with a server and Local profile, matching server songs play from local files instead of streaming.
- **Browse server playlists offline.** Syncing refreshes saved playlist pages, so they can open when the server is unreachable.

**Plus 24 more bug fixes and performance improvements.**

### Added

- Search plugin choices and refresh home when they change
- Edit playlist covers and scroll volume and seek bars (fixes #273) (#274)
- Buttons, cards and rows show when they are pressed (#276)
- Search playlists and show recent edits first (#294)
- Hold and move queued songs even with shuffle on (#295)
- Add an album to a playlist from its menu (#296)
- **desktop:** Add a local api for launchers and scripts (#302)
- **i18n:** Natural Polish and Spanish near English length, plus Chinese (#314)
- Save others' playlists from their heart and leave an unknown song count unsaid (#320)
- An unreachable server's albums and artists open from the index (#305)
- A group plays its server's songs from its local profile's files (#308)
- A server's playlists open offline from the index (#306)
- A phone on the server profile controls a computer playing a group (#310)
- Settings show how far the library's sync is (#307)
- **desktop:** Add macOS WidgetKit widgets for now playing, queue and stats (#328)

### Changed

- Keep the favorite songs mix on home

### Fixed

- Make selected controls easier to see across seasons
- Simplify the follow the seasons switch and remove its date
- Center desktop settings content within each row
- Restore sorting in all and keep controls readable and stable
- Open queue pickers on every tap and keep shuffle in place
- Smooth desktop playing bars and lyric transitions
- Keep cloud icons and remove the library switch from search
- Keep desktop controls in place as pages and panels change (#272)
- Group desktop favorites with downloads and history
- Reverse album sorting when the same order is picked again
- Center icons in compact desktop search and toolbar pills
- Touchpad flings on the linux desktop glide again (#277)
- Keep audio continuous when shuffling just before a mix (#282)
- Use origin for GitHub release commands (#297)
- Keep queue rows in place after a drop and preserve history on shuffle (#298)
- Smooth the automix marker and keep playback controls in sync (#309)
- Prevent plugin install deadlocks and test crossplay seeks (#311)
- Keep player controls readable over scrolling artwork (#316)
- Align card icons with the title or subtitle (#318)
- Keep the playing album row marked after a provider download (#317)
- Keep plugin library lists in step with favorites and say player waits once (#315)
- Update a plugin installed from a file when it was built for an older API (#321)

### Performance

- Make automix beat detection faster and available offline (#287)
- Speed up resampling while preserving output samples (#304)

## [1.3.4] - 2026-12-12

### Added

- Choose where to save downloads on Android, in the desktop app and in the terminal app. Songs you already downloaded stay where they are. (#220) (#271)
- Stop one download or clear the pending queue. Completed downloads stay on your device. (#261)
- Share an album or playlist with a link. Choose when it expires and whether listeners can download the songs. (#262)
- Find songs, albums, artists and playlists as you type. Search shows early matches while slower sources respond.
- In the library, **All** lists playlists, albums and artists by when you last listened. (#252)
- Change AutoMix and autoplay from the queue. Open the queue, lyrics or devices beside the page on wide screens. (#249) (#250)
- The desktop app can keep playing when you close the window. You can also use the system title bar. (#258) (#266)
- During setup, choose whether to look up lyrics and similar music online. Similar music from ListenBrainz is on by default. It sends the artist and song title to ListenBrainz.
- Plugins can ask to connect to your server or a site you allow. (#263)
- If you host the web app, you can name the server and open its sign-in page directly. (#254)

### Changed

- Autoplay and instant mixes pick songs closer to the music you chose and spread the picks across artists. (#255)
- Artist radio plays the artist every third song. Song radio includes the artist even if you played one of their songs earlier that day. (#267)

### Fixed

- On Android TV, use the remote to answer setup questions, adjust sliders and resume playback. Back keeps your place. Moving up to the tabs leaves the page in place, and the keyboard waits for Select. (#253)
- Opening an artist or a list with repeated items could crash the Android app. (#264)
- On Android, the seek bar keeps time while the phone sleeps. Closing the media card or leaving the app idle lets the playback service sleep.
- The desktop player keeps the seek marker intact when nearby controls change. The app responds to clicks after a touchpad gesture. Player buttons stay visible in narrow windows, and you can drag the window from the top of the sidebar. (#260) (#265)
- The offline index updates when the server library changes. Albums with missing or unknown release types appear under albums. (#256) (#257)
- Local files tagged with MusicBrainz Picard use the correct recording ID. (#268)
- Some Opus songs could skip or fail to play. If the server replaces a song during playback, nori opens the updated copy.
- The web app shows the album color across the full window and loads plugins that use shared types without playback controls. (#270)
- The iPod app uses the song artist when you share a track.

### Performance

- Search checks sources in parallel. Slow pages fade in when ready.
- Fragmented M4A streams start sooner. The web player uses less memory when you seek in a long queue.
- Hidden players stop updating progress timers.

## [1.3.3] - 2026-12-10

### Added

- Android TV gets tabs along the top and a player made for the remote (#251)
- Import playlists from Spotify or a file, reviewed before they are made (#235)
- An All list of everything kept, with pins and favorites in the filter (#239)
- After a crash nori offers a bug report filled in on GitHub (#241)
- Builds from a store ask before they update plugins

### Fixed

- The Windows desktop no longer hangs or freezes Explorer (#243)
- The Windows apps start on a fresh Windows, without the Visual C++ runtime installed
- Plugins update and uninstall on Windows while they run
- The Windows cover cache remembers which covers were used across restarts
- Smoother, faster touchpad scrolling on the Linux desktop (#245)
- Android Auto opens on now playing and keeps it while paused (#242)
- Add to playlist offers gonic's playlists (#240)
- A cast's volume slider sets the volume, not one step toward it
- Renaming a playlist or a plugin repo opens centered, not under the clock
- The web shows the nori logo centered while it starts (#244)
- The web links to Navidrome only for the server's own items

## [1.3.2] - 2026-12-08

### Added

- 256 and 320 kbps Opus stream and download qualities (#230)
- Seasons take traditional Japanese palettes
- Search finds playlists across the library and sources
- Downloads filter by albums, artists, songs and playlists
- Artists, playlists and the library sort by last listened (#227)
- The desktop draws its own title bar on Windows and Linux (#224)
- The apps start again after a crash, skip what crashed them and fall back to slower drawing
- Home has tighter spacing; song lists have new columns and row order
- The storage bar takes the season's colors
- A plugin can put a scale on a menu row, such as a song's rating
- Instant mix starts from an artist's page, and is a line of the song menu (#198)

### Fixed

- Add to playlist offers every playlist the server lets you change (#231)
- Your playlists stay yours when signed in with an API key
- A genre lists every song tagged with it, not only its first genre (#233)
- Smoother desktop scrolling on Linux: full frame rate on 120 Hz screens, fingers on the touchpad stop a glide (#234)
- Windows plays a song at the device's own rate, not too fast (#222)
- Downloads and transcodes show their actual quality (#226)
- A provider song whose stream never starts skips to the next song
- A song queued twice in a row crossfades into the song after it
- The desktop survives a panic, a refused GPU command and re-entered media controls
- Desktop crash logs are safe to share, rotate, and name a Windows fault outside Rust
- Android sets aside a queue that crashed it
- The mini player's cover lines up with the page and closes faster from the full player
- Small covers share one corner radius; tile corners are concentric
- The web's Spanish and Polish words are up to date
- A plugin's server actions show only on your server's own items, not a provider's

## [1.3.1] - 2026-12-07

### Added

- The terminal keeps its own data folder apart from the desktop's
- Profile groups hold their members, take drops and own pictures
- Plugins can talk to Discord and other apps on the same computer, once you allow it (#211)
- A plugin names its songs' public address, which share copies
- Desktop, web and terminal choose Home's rows on their own page
- Android's Home shows songs as rows and recent albums as tiles
- Profile groups are folders on the profiles page (#216)
- Profile forms in labeled parts, New group under Add profile
- The iPod's Advanced settings come in labeled parts
- The web shows a long playlist's first songs while the rest comes

### Fixed

- The seek bar's mix area runs to the song's end
- The full player's cover no longer jumps up once it has opened
- Plugin packages need plain file names and lowercase ids
- An update no longer brings back a plugin removed meanwhile
- A restore leaves another author's plugin of the same id alone
- A paused song keeps its notification however long it waits
- A woken or joining phone is listed only while it can hear Play
- An uninstalled plugin's allowed pipes don't come back with a reinstall
- A merged artist page joins the service's channel of the same name
- Shelves keep their height while long names or bare cards scroll in
- The AutoMix mark stays on the seek bar after a replan
- The full player keeps its controls in place; a song without an album says single
- Choices that don't fit on one line line up in even columns
- Support opens beside settings' categories on desktop and web
- The player cover stays lifted through rapid skips
- The seek bar's mix mark waits for analysis and moves smoothly
- Home shows placeholders until a provider's shelves come
- A mix filling in counts all its songs, not those loaded
- Paste works in the desktop app on Wayland (fixes #217)
- The pointer changes over buttons in the desktop app
- A playlist page holds its description's line until it comes
- A playlist's count holds as it fills and fades in as it comes
- Search's top result and filters match letters with or without accents
- The desktop app follows a display's scale change
- The AutoMix mark shows once the mix is final and never jumps
- Filters and the web's playlist picker match letters with or without accents
- The desktop's AutoMix mark fades in on every new song
- Home's rows keep their places as a group's shelves come
- The desktop's library pages share one head that pages scroll under
- A plugin profile's sign-in check never waits behind its reads
- Signing out of a plugin account never freezes the app
- The desktop window first opens at a size that fits the screen
- The web says more songs are on the way in Polish and Spanish too
- nori goes back to the server's main address once the network changes
- Downloaded songs keep their covers when the cache fills or clears (fixes #218)
- On Android 11 and older, a song you resume plays instead of staying silent until you seek (#219)
- A profile's picture is picked and removed in its icon grid
- The desktop stays smooth on Windows PCs Direct3D 12 can't draw on
- Music a call paused plays again after it even if a sound ducked it
- Play/pause while a song waits for the network pauses it
- A seek after the sleep timer stopped an offloaded song stays paused
- Music comes back up after a faded pause when play and a seek land together
- A jam guest paused during a call stays paused after it
- Offloaded music plays on when the phone misses asking for more
- Taking out the song read ahead plays the one after it, not it
- A seek after the stream quality changed plays the new quality
- A web seek the server refuses fails at once instead of staying silent
- Windows shows playback stopped when its audio stream dies
- Linux plays on devices whose own format is 32-bit integer
- Desktop and iPod audio never waits on the player's locks
- Linux media controls never seek a song from a replaced queue
- A remote command resent after a lost reply is carried out once
- A jam admin's play/pause rejoins the jam instead of pausing it
- The web player ends after the queue's last moments instead of hanging
- Music moved to a browser plays at the right speed on a 44.1 kHz card
- The iPod reopens its audio when a route change leaves it stopped
- A song queued as the last one ends plays on without gaps
- A track reopened after the sound server died skips no music
- Resuming right after a seek plays no audio from before it
- The last moments of the queue play, and pause, on every Android
- The equalizer's low-latency playback survives a route change
- Playback stays smooth after a day of unbroken music
- A skip or seek that starts the music waits for the audio focus
- Play pressed right after a pause during a call shows as playing
- The headset button plays a stopped queue while a plugin decides
- Unplugging headphones during a pause's fade cuts it short
- The lock screen and car playhead keep pace at other speeds
- A headset play with nothing saved no longer crashes Android 11 and older

### Performance

- Faster DSP, AutoMix, cover colors, indexing and stretch (#212)
- MP3 and FLAC playback allocates less
- Faster speed change and silence skipping
- Playing a YouTube Music artist starts its top songs at once

## [1.3.0] - 2026-12-03

### Added

- Profiles join into groups with their own name and icon; a 1.2 merged profile becomes a group and keeps its queue, pins, playlists and downloads
- Radio from a song is called Instant mix, and plays the server's similar songs first
- Playlists split into mine and shared, and filter values can be searched (#204)
- The AutoMix transition shows on the seek bar
- Sign-in accepts a whole request copied as cURL from the browser, with steps showing how to copy it
- A damaged database repairs itself, keeps what still reads and says what it lost
- A profile that can't open says why and offers Try Again and the other profiles
- The terminal removes profiles and groups and picks their icons
- The mini and full player share one cover as the player opens (#205)

### Fixed

- Groups play, sign in and jam as the right member, and a group's Home fills like a single profile's
- Saving a profile or adding a member to a group keeps the profile in use playing
- The terminal's History shows what played since it was last opened
- Android downloads stay with the profile that saved them, never use another profile's proxy, and go when their profile is removed
- Upgrading keeps a local profile's favorites, plays and saved queue; one damaged stored entry no longer breaks a page, a list or the upgrade
- Backups carry the client certificate
- Spanish and Polish show on every screen, and about 85 wrong Spanish translations say what they mean
- Covers no longer stay blank after scrolling away and back, and a network timeout no longer hides lyrics for half an hour
- Playback holds through damaged songs, a queue changed while playing and a full cache
- Offloaded playback gives a song the server refused once more at its turn, and keeps its place
- Every player says when it waits for the server, and song menus act on the song they were opened on
- Plugin installs, decisions and calls hold when something goes wrong
- The desktop never opens beside an app still holding its data, and remote control holds through sleep and busy moments
- Playing here what another device played no longer flashes the old song (#90)
- Album pages keep their colors (#155)
- The web no longer stalls, and iPod and web profiles open, switch and fail with a reason
- Search no longer crashes when a newer answer comes in (#200)
- Closing the Android app while another device plays ends its media card and its control of that device (#208)
- Windows media controls show the song's cover (#209)
- Starting nori again on a computer shows the running window instead of opening a second one (#210)
- A jam guest is told who ended the jam
- The queue no longer crashes when it shrinks while shown
- The Android player turned on its side shows its cover again and keeps clear of the navigation buttons
- Shuffle on an artist starts playing instead of staying on loading
- A queue of songs that cannot play stops and says why, instead of loading forever
- A server refusing every stream stops within seconds and says why, instead of loading each song in turn
- Android says why playback stopped, as the other clients do
- Playback recovers after a server error was cached as a song
- Android keeps each profile's queue across a profile switch, and never starts the next one by itself
- Requests and downloads after a network change no longer wait on a dead connection
- Downloads start on networks that reach only the server; with no network, Download no longer asks about mobile data
- The seal shows a song's favorite as it is now: in restored queues, after being offline, and when marked on another device
- Items of a merged profile keep their source everywhere: covers, downloads, Android Auto, widgets, artist links, card menus, pins, undo and seals
- A saved proxy the form would refuse no longer stops a profile opening
- A server that stalls mid-answer fails the request instead of hanging
- A panic in a plugin, a task, the media keys or a JNI door no longer ends the app
- The app's writes reach the database file when it is left or quit
- Two web tabs opening at once never both start
- Home's Show all opens its own row and shelves keep their order
- A song picked in the desktop search preview is the one that plays
- Linux sign-in says when the system can't open secure pages
- iPod search results play when tapped, and a tap plays the song on screen
- Terminal settings changes show at once, without a restart
- The first screen no longer waits for the plugins to open at start
- The web's start page headings no longer overlap on two lines

## [1.2.1] - 2026-12-01

### Added

- Spanish and Polish translations across Android, desktop, terminal, web, and iPod (`Settings › Appearance › Language`, defaulting to System)
- Copy sign-in links on every client when signing in with a code, scrobbler, or browser page (#194)

### Fixed

- Android crash on startup and in Profiles settings when launching activity result pickers (#199)
- Browser sign-in links failing to open on Windows (#194)
- Read-only and smart playlists from servers no longer appear in Add to playlist or offer edit actions (#196)
- Clearer, structured error messages across playback, downloads, sign-in, jams, backups, and certificates on all clients
- Plugin store serialization, LAN pairing race, and plugin worker shutdown deadlocks

## [1.2.0] - 2026-11-29

### Added

- Search opens on a top result with kind chips on every client
- Every item opens its menu on right-click or a long press
- Desktop gets Genres, History, Downloads, song sort and filter
- The terminal lists genres and opens a genre's songs
- Web gets song sort, History, Genres and a playlist filter
- The terminal filters lists with / and shows listening stats
- The iPod lists a genre's songs, History and listening stats
- Listening stats on the desktop and the web, from History
- Every client shows an artist's biography and similar artists
- The queue says which album what plays next comes from
- The web's queue rows show artist, album and the playing bars
- The web shows the profile avatar in the top bar
- The web's settings have Downloads and storage
- The web's equalizer has AutoEQ headphones and sound profiles
- The web's Albums page finds albums as you type
- Show all keeps going past the shelf on the desktop and the web
- A profile can go through a SOCKS5 proxy (#181)
- The web's settings have an about page; the terminal's says AGPL
- The desktop's about page lists its version and licenses
- The terminal's about lists its libraries and the data it uses
- Provider pages open from a saved copy and fill in as they load
- Clients move a provider page's items as its newer answer comes
- The core sketches what a page shows while it loads
- Android pages show placeholders while they load
- Web pages show placeholders while they load
- Desktop pages show placeholders while they load
- Terminal pages show placeholders while they load
- Ipod pages show placeholders while they load
- Local files as a profile (#184)
- A profile can merge several sources (#183)
- Merge profiles from their menu instead of every edit page
- Support Windows media controls and taskbar shortcuts
- Filter library albums and songs by metadata
- Make web docker image runnable with navidrome proxy

### Changed

- The core picks Android's and the iPod's cover stand-in
- The core picks what the library's Shuffle plays
- The core picks the listening stats' periods and numbers

### Fixed

- Dialogs act on what they were opened for and close on a new page
- The desktop's Artists pane shows the artist, not the last page
- A page lights the tab it was opened from on desktop and web
- A missing mix says it is gone on Android, naming no id
- Back goes back one page, from the mouse too
- A song found by search plays alone on the desktop and the iPod
- Desktop and terminal keep a search only once it is sent or used
- An artist's top songs are asked by its id where a provider needs it
- The player no longer shows the last song after it ends
- See all opens on the albums home shows, newest first (fixes #177)
- Android auto reaches every artist and album initial (fixes #178)
- Setting sliders show a knob and their value at the row's end
- Equalizer presets read as buttons and Auto pre-amp says less
- The Plugins tab names its button and no longer repeats its name
- The output device is in Sound and About is a settings tab
- Dialogs stand in the middle with buttons of one type size
- Settings, the equalizer and sign-in share the pages' frame
- Home's mixes, Continue card and shelf arrows keep to the grid
- Now Playing names the song in large Literata
- Album, playlist and artist heads fit a wide window
- Android's library names its Favorites, Downloads and History
- Search opens at once and browses genres and decades as on Android
- Pages center their content on a wide window
- Song lists sit on the page, not on a plate
- The web's rows show whole cards, as the desktop's do
- The web's spacing and sizes match the desktop's (#180)
- A selected artist row is raised, not filled
- Home's For you band hugs its cards
- Android auto shows every song of a long playlist or favorites
- The full player keeps its controls on screen on short phones
- About no longer repeats support nori
- Each client credits exactly what it ships
- The desktop's copies stay on the clipboard on linux
- The player's controls keep their width in a small window
- Parse subsonic albums that repeat name as title and album (#188)
- Enhanced lrc lines that overlap are shown together (fixes #187)
- No stale second media card after a long pause
- Measure fallback lyric glyphs and embed the Windows app icon
- Start a fresh shuffled queue on page shuffle and mix shuffle seeds

### Performance

- A search typed over stops its plugin's requests at once
- Covers show at once from the copy already kept
- Provider covers come at the sizes their image server keeps ready
- Desktop, web and terminal pages open on what their tile knew
- A provider plugin's info never waits behind its reads
- A plugin's long playlist shows its first page while the rest load

## [1.1.1] - 2026-11-26

### Fixed

- Music library toggles save and work on every client (fixes #176)
- On the desktop, a plugin device's settings (like Sony headphones') open in a window over the page
- Plugin sub-pages open as pages with back on every client
- A plugin setting with several options switches in place as chips on the terminal and web
- The web dims a turned-off setting or plugin row as Android does

## [1.1.0] - 2026-11-24

### Added

- The desktop's headphone noise control is a card of chips
- The desktop's Home is a centered column with more room
- The web manages every saved profile and recolors as one
- The desktop's Home shows recents as tiles and songs as rows
- Desktop library pages take Home's frame; Favorites gets shelves

### Fixed

- The desktop's full player and mix cards follow a theme switch
- The iPod player wears the new theme's colors after a theme change
- Desktop profile Edit opens, with scrobbling; long text grows rows
- Signing in again keeps a profile's picture and scrobbling switch

## [1.0.0] - 2026-11-23

nori 1.0 is the first major release of nori.

nori plays from your Navidrome, Subsonic, OpenSubsonic, or octo-fiesta server, and from YouTube Music and SoundCloud through plugins. It runs on Android phones and Android TV, Windows, macOS, Linux, the terminal, and the iPod touch, all over one Rust core and the same Nori Seasons design.

What 1.0 ships with:

- Battery-first playback with hardware offload on Android and nothing polling while the screen is off
- Gapless albums, beat-matched AutoMix (Smooth and DJ), an equalizer with AutoEQ curves, and per-output sound profiles
- Synced lyrics from your server and online services, timed against the singing
- Remote control between your devices, shared jams via link or QR code, offline downloads, and scrobbling to ListenBrainz, Libre.fm, and Last.fm
- Plugins for music sources, headphone controls, extra sounds, and AutoMix tuning, with no account and no analytics

### New since 0.9.5

- First-run setup walks you through picking your music sources (or restoring a backup), AutoMix behavior, mobile data quality, and appearance and season (#171)
- Support nori voluntarily with a one-time or monthly payment in **Settings › Support nori** or at [support.norifm.com](https://support.norifm.com), collecting a seal in your stamp book for each payment. Monthly support can be stopped or resumed in the app or on the site (#166, #168, #169, #172)
- **Get plugins** groups plugins into category pages (**Services**, **Devices**, **Playback**, **More**) (#170)
- Plugin repos can be added by GitHub `user/repo` and renamed (#173)
- Safe mode explains why plugins were stopped and offers a restart, and force-stopping nori no longer trips safe mode

### Performance and size

- Android release APKs ship a stripped core, cutting APK size by 11 MB
- **Home** renders whole on its first frame with cached covers and colors
- The full player opens smoothly on the first frame, including on battery saver, and Back waits for the transition to settle
- Startup no longer waits two seconds when a Bluetooth plugin is enabled

### Fixed

- Restored queues keep shuffle, repeat, and **Play next** songs (#167)
- **Play when Bluetooth connects** starts playback reliably (#167)
- Seeking near an AutoMix transition keeps the mix instead of skipping
- Async calls no longer crash under hardened memory allocators (#165)
- A sheet from a page underneath no longer freezes touches and Back
- The full player opens without a bounce after a slow drag, snaps its cover and colors on resume, and recenters on takeover
- Bluetooth device retries no longer overlap
- Installing a plugin shows **Installing** while it downloads and asks once
- Restoring a backup during first-run setup opens straight into its profiles, and source rows stay in place while their plugins install
- The desktop app keeps its search bar wide while the preview is open and shows when the next season begins

## [0.9.5] - 2026-11-19

### Added

- The notification and lock screen show shuffle again
- A downloaded playlist keeps its provider songs and follows edits
- Plugins can add, hide and change the notification's buttons
- Each profile can scrobble to ListenBrainz, Libre.fm and Last.fm (#164)

### Fixed

- An album page's cover fades into it and scrolls with its title, as the player's does
- Plugins reach headphones from the terminal client on macOS
- A plugin of rows alone shows them on the devices sheet
- Headphones the phone renamed show their battery and controls

## [0.9.4] - 2026-11-16

### Added

- Plugins' overrides reach everything nori does, remote control too
- Plugins can tune AutoMix's longest transition, tempo and mix parts
- Your playlists can be renamed and their songs moved or removed everywhere
- The desktop and terminal can play when Bluetooth connects
- A downloaded playlist stays downloaded as it changes

### Fixed

- A paused phone on mobile data stays listed and answers at once
- Lyrics follow the music through a pause instead of jumping back

### Performance

- A song started part way no longer reads its cover first

## [0.9.3] - 2026-11-16

### Added

- A service takes a profile for each account
- A profile whose plugin can't run shows as unavailable
- YouTube Music and SoundCloud playlists can be made and changed (#158)
- The queue can be added to a playlist
- A setting plays the queue when a Bluetooth device connects
- nori runs on Android TV: a remote's D-pad moves through it, and the player and tabs sit in a dock below the page (refs #160)
- The desktop and terminal clients come for Windows (refs #160)
- An APK for 32-bit ARM phones and TV boxes (refs #160)

### Fixed

- A plugin's profile stays signed in after one of its calls fails
- A favorite the account has nowhere for is kept on this device
- An album page keeps its colors when its own cover arrives (fixes #155)
- The play pill stays centered on a page without a seal
- A track under 15 seconds plays whole instead of being mixed
- Picking this device again keeps the queue on its way from the other one (fixes #159)
- A command a nearby device's door misses goes through the server (refs #159)
- A phone playing on mobile data hears another device at once (refs #159)
- Switching profiles on the desktop no longer stalls the window
- A profile with a picture names that icon Picture, not Letter

### Performance

- A paused phone on mobile data with its screen off leaves the server's device list

## [0.9.2] - 2026-11-15

Plugins move to plugin API 6: nori fetches their new versions (YouTube Music 0.7.0, SoundCloud 0.6.0
and the rest) the first time it opens, and a plugin's profile waits for its update.

### Added

- YouTube Music and SoundCloud songs, albums and artists take a favorite kept on this device while
  signed out (#156)

### Fixed

- An artist's releases go newest first by their release date, and YouTube Music and SoundCloud
  singles and EPs sit on their own shelves (#153)

## [0.9.1] - 2026-11-14

### Added

- Desktop, terminal and iPod get channels, renames and progress
- Desktop and terminal say when a newer nori is out (refs #150)
- Turning AutoMix on offers to analyze downloads, beats included
- Desktop profiles drag by the row and remove from their … menu

### Fixed

- The web client builds again
- The player's cover fades lower and shows a little under the title
- Shuffle plays the playlist's songs before what autoplay added
- The Mac window drags from the top bar's empty space (fixes #151)
- Linux media controls name nori and show its icon, as KDE needs
- A play press works after a call outlasts a long pause (fixes #149)
- A search the server finds nothing for keeps the songs found here
- The sign-in window shows its page on Linux, NVIDIA and AppImage too
- Editing another profile's account no longer opens it or shows nothing

## [0.9.0] - 2026-11-13

### Added

- A profile shows its account's picture, and its Edit page switches the YouTube channel
- A profile's Edit page is tidier: Rename is in its menu, advanced settings fold away
- Measuring again re-measures the downloads in the background, with a progress notification
- The download notification shows the song, its cover and its stages
- Plugin settings are tidier: pages of their own, choices side by side, meters and icons

### Changed

- Plugins move to plugin API 5: update them from Settings › Plugins

### Fixed

- A session the provider takes up again is signed in at once
- A provider's search no longer offers genres that play nothing
- A playlist of unknown length no longer says 0 songs

### Performance

- A mix's gliding tempo no longer wakes the player every second

## [0.8.4] - 2026-11-12

### Fixed

- Starring a song no longer flashes the Favorites card's color
- Add to queue goes after what you played, ahead of autofill
- DJ mixes never cut and come in on the instruments (#148)
- Beat-matched mixes fade in rather than skip the intro (#148)
- Fades let a song finish its last line before it falls (#148)
- A provider's next song is fetched ahead, so it mixes in (#148)
- The volume keys move another device a whole step per press

## [0.8.3] - 2026-11-12

### Added

- AutoMix is Off, Smooth or DJ, with loops and drop cuts (#145)
- SoundCloud and YouTube Music fill Library: albums, artists, songs, playlists and likes; their plugins update themselves for this version
- Another device playing shows in Android's media controls again, and the volume keys move its volume

### Fixed

- Pulling the player leaves no strip above its cover
- A setting's few choices sit on one line
- Library shows only a profile's own sections, or says to search
- Devices on two networks pair and are found on each of them
- Clicking a paired device plays on it instead of forgetting it
- A song menu's seal and Details sit at its end, centered on its head
- The lyrics stay in focus under the desktop's menus and dialogs
- The desktop's profile button stays in the top bar while searching
- Music handed back at once from a device plays on where it was
- A repeat press told late no longer undoes a newer one

## [0.8.2] - 2026-11-11

### Added

- A song's details can be selected and copied on the desktop
- The queue fades out at its top as well as at its bottom
- Profiles keep their order and move by drag in settings
- The queue can be cleared and undone on every client (fixes #146)
- Paired devices are listed and forgotten one by one; devices paired before need pairing again once (#147)
- Compressor and autofill pick Off or a kind, no separate switch

### Fixed

- The desktop profiles menu switches to the profile picked
- The desktop lyrics blur no longer covers a dialog or menu over it
- The lyrics blur stays off under a menu on Linux too
- A song menu's seal stamps and stays open instead of closing it
- The desktop search preview shows results as they arrive
- Lyrics the singing can't place read as unsure, not on time
- Home shows one shelf of each title and each item in it once
- The full player's cover fades into its page with no line where it ends
- A cover's blurred page no longer breaks into bands and speckles
- Lyrics show and move the same on every device in cross-device play
- Rap over a melodic beat has its lyrics timed by the voice's loudness
- Lyrics on time beat lyrics the timing check has to move
- The phone's volume keys move the other device's volume again

### Performance

- A search typed over stops, so the next one isn't queued behind it

## [0.8.1] - 2026-11-10

### Fixed

- A jam's guest profile goes when another profile opens
- Every client shows the device playing once its own music stops
- A jam guest left saved goes when the app next opens
- A plugin that can't start says why, not an empty form (fixes #143)

## [0.8.0] - 2026-11-09

### Added

- Recent searches keep the newest six and swipe away one at a time
- A genre's page shows the cover of its tile in search
- A fully downloaded page marks it once at its head, not on every song
- Desktop and iPod song rows show their download mark and seal
- Genres and decades in search open the library page
- A provider's stream may be an HLS playlist (#132)
- One motion system, pages fade in and shift back (#134)
- Plugins reach every extension point the plan lists (#133)
- A cast from Android sends the song's cover to the speaker
- Speakers a plugin finds are devices to pick, and a lost cast comes back here
- Web's settings start with the servers, as the desktop's
- Web's settings list nori's plugins and what stops each in a browser
- Speakers another device reaches are devices to pick on every client (#135)
- A speaker, headphones or TV a cast reaches shows its own icon
- Web search answers from the offline index at once, as the desktop
- Moving covers play in the desktop's sleeve (#136)
- The web installs and runs plugins (#137)
- Speed and pitch run in the web, plugins' overrides reach its engine
- Album rows drop the time and every song's ⋯ ends at the margin
- A song's download mark takes the seal's place when it has none
- No song list shows each song's length, as album pages already
- The pre-amp switch is called Auto pre-amp, its level beside it
- The log says when a stream was slow to answer
- Desktop and terminal keep their log on disk, panics included
- A plugin turns on when it is installed
- The web's plugin pages are the desktop's and Android's
- A speaker is told where in the song its audio starts
- A speaker shows the song when picked while paused, and can seek
- The playing device gets its own card above the others
- The song menu gets glyphs, name links and an undoable Exclude
- Radio and instant mix become one Radio that blends both
- Song menus list the sleep timer, lyrics timing and mix switch
- Dialogs match the app; the playlist picker marks songs it has
- The terminal's playlist picker marks the playlists that have it
- A provider's Home shows its last feed at once while the new one loads
- Shelves move their covers into place when a page updates
- Profiles with a switcher, and older screens on Nori Seasons (#141)
- A profile's icon can be its letter, its provider's mark or a face
- The desktop, web and iPod pick a profile's icon too
- Plugin providers sign in with a code allowed in any browser (#142)
- The iPod opens again and follows Android's pages and menus
- The desktop, terminal and web pin playlists with the seal
- Every iPod page names itself as on Android, without a top bar
- The iPod's lyrics and queue open inside the player, as on Android
- The iPod's Appearance settings arrange Home's rows
- Mobile data can prepare 10 songs ahead too, under a clearer name
- New installs get a fresh Home order, without favorite playlists
- The mini player no longer shows the speaker
- Headphones' noise control is in the player and mini player
- The iPod's mini player no longer shows the speaker
- Row separators stop short of both edges
- The notification and lock screen no longer show shuffle

### Fixed

- Midnight's soft band blurs the cover grey instead of black
- A genre's page lists all its songs, not the first 200
- Volume keys move a cast from its own volume on desktop and terminal
- Recent searches start as close to their title as a shelf's cards
- Plugins reach headphones connected before nori starts, once each, on macOS
- Desktop and terminal offer AutoEQ for Bluetooth and USB headphones
- The terminal's devices list follows a cast starting and ending
- A speaker plays on through a song change and tuning sound, no dropouts
- The player names the speaker a cast plays on, not the phone
- Web's search field and preview are as wide as the desktop's
- Midnight's player cover eases into black with no line where it ends
- The web's top bar is the desktop's, no wordmark and Favorites last
- The web takes up a new build by itself at the next load
- Speakers show on the desktop, and picking a device ends a cast
- The web's gear menu is the desktop's, its choices on one line
- Web/build.sh installs packages when the lockfile changes
- A dragged queue row's plate keeps its round corners and whole cover
- A song row's ⋯ stands as near the seal as the seal does the download mark
- Nori keeps playing when nothing reads its stderr, as from a launcher
- Search's filters stand clear of the search field
- Picking a speaker another device reaches sends the song playing here
- Dragging a speaker's volume no longer freezes the app
- Nori-android builds, the speaker pick is out of its exported calls
- The desktop's moving covers play every frame of Apple's loops
- Moving covers play in the web, for a song's real album
- A plugin's install keeps out of Android's exported calls, tests start it off
- Playing bars go under an album's title and fade with the queue
- Tapping a pinned title's gaps no longer opens what's under it
- A speaker takes a version 1 host's now playing as from the start
- A speaker no longer blips the old song when skipping
- Volume leveling and crossfade stay as set when a device connects
- Sound changes made on a device are kept in its profile
- Desktop lyrics and pages no longer scroll sideways (fixes #139)
- A YouTube Music profile from 0.7 becomes the plugin's, not lost
- The app can no longer crash at start while downloads load
- A long Continue card title ends in an ellipsis on the desktop
- The Mac desktop's window buttons take macOS 26's Liquid Glass look
- The desktop lays out right on a screen of another scale
- Radio on the web and the iPod carries on with the playing song
- Status bar icons stay right after a theme change on a page
- A one-song album says 1 song, not 1 songs
- Status bar icons read better over pale covers
- A one-song playlist, mix or download says 1 song on every client
- The song menu's Details glyph is ink, like the seal beside it
- The song menu's glyph row lines up with the glyphs by the title
- Explicit states end dozens of player and client bugs (#140)
- The playing bars move in the player's queue
- The queue keeps its place when the next song starts
- Song menus drop their trailing ellipses on every client
- Song menus line up with their groups and sheets take less room
- The queue no longer jumps when scrolled after the song changes
- Resuming another device's queue starts at its place in one step
- Removing downloads asks first, and an album's page stays open
- Signing in with Apple or Google opens its own window and finishes
- Adding a profile from a plugin to install no longer jumps
- A plugin's profile opens once a safe start's plugins are on
- Play and pause stay put while another device mirrors this one
- Android's media controls show nothing of another device playing
- Day stays light on dark covers, with white status icons over them
- The iPod's For You cards wear the colors of the page they open
- The iPod's pages use more of its narrow screen
- The iPod's Play on panel is a sheet like the song menu
- The iPod's song lists lose the alphabet, as on Android
- The iPod's Library keeps its title and filters on top
- The iPod's margins come in a little more
- The iPod's Library head is solid, with the rows fading under it
- A device with nothing playing says Idle on every client
- The iPod's panels fade cleanly and lists soften where they end
- The iPod names its output before the first song plays
- The iPod's covers load without seams, flashes or restarts
- The iPod player's panel edge fades in with its panel
- The iPod player changes panels in one smooth fade
- The iPod's player drops its down arrow
- The iPod shows the system volume popup again
- A sheet no longer jumps as it closes or at its bottom
- The output shown no longer sticks to a closed track's
- Headphones are found, and recover when another app takes them
- A plugin's rows in the desktop's devices panel are one group

### Performance

- The web's first load sends a quarter of the bytes
- A data-oriented pass over the core (#138)
- The mini player's title holds still until its song plays
- Pages fade in without hashing their data each frame
- The input kept for sound changes is freed when playback lets go
- A page several screens ask for at once is fetched once

## [0.7.1] - 2026-10-27

### Added

- Favorites in albums filter any order, as they do in songs
- Drop the Previous goes back a song setting
- Drop the Speed setting
- Drop the Pitch setting
- Drop the Skip silence setting
- Play and pause always fade over 150 ms
- Drop moving covers
- Desktop menus on a right press of the pill's song and any artist (fixes #119)
- Desktop backing vocals fill word by word as they are sung (fixes #120)
- Artist menus on android and the terminal, card menus on the web
- An equalizer curve you drag, with free parametric bands (#123)
- The desktop equalizer curve you drag, bands added on it
- The equalizer curve on the web, terminal and iPod (#125)
- Lyrics are marked with a speech bubble on every client
- Nightly nori builds that update themselves, and checks on every push
- Equalizer bands take typed values and pick their kind from a list (#128)
- The web as the desktop, playlist management, deletes ask first (#126)
- Right-click menus on the desktop's queue, search preview and artists list
- The web queue takes a song out by its row's button, its menu the song's own

### Changed

- Home rows read and page as the core says on every client

### Fixed

- Moving playback between devices no longer crashes the app
- A deeply nested lrclib lyrics file no longer crashes the app
- A refused favorite no longer freezes a device serving remotes
- A song with no audio on repeat no longer hangs playback
- The remote-control door no longer spins the cpu
- Changing the streamed music space can no longer freeze playback
- A request made while the player reconnects runs once
- A download that keeps restarting from zero now fails
- Fetching ahead no longer refetches songs that overflow the cache
- An empty beat model answer no longer repeats the request forever
- A server that ignores paging no longer makes lists load forever
- A radio station that keeps dropping is no longer redialed nonstop
- A truncated ogg file on android is fetched again once, not forever
- The terminal client no longer spins when a jam ends signed out
- Desktop lyrics memory, menus, back navigation and smoother redraws (#109)
- The playing song in the queue opens the player; title says Queue
- A song playing during a profile switch stays in its own profile
- Lyrics move from line to line on an e-ink screen (fixes #110)
- The random albums widget refreshes with the refresh glyph
- Text in desktop menus follows the day or night theme (fixes #118)
- The desktop queue scrolls to each new song unless scrolled away (fixes #115)
- A pause fades out fully before the desktop's sound stops (fixes #116)
- The random albums row keeps its draw until a refresh (fixes #113)
- A lyric line is left once its last word is sung (fixes #121)
- The landscape cover reaches the edges as burn-in protection moves it (fixes #112)
- The mini player's title walks again after a motion change (fixes #117)
- Automix holds one level through a mix and ends at the new song's
- A pause says where the music stopped, not a burst before (fixes #114)
- The sideways player pill keeps clear of the gesture bar
- Desktop seal in full ink, bundled icon left to macOS (fixes #122)
- Device lists show a song only where it plays now
- A like on the device playing shows on every page (fixes #124)
- Desktop player buttons stay quiet until switched on
- Music playing on another device shows in ink, not the accent
- The mini player's quiet glyphs share one gray
- The seek bar has one track and an accent playhead everywhere
- The terminal's full player seal is in ink beside the title
- Desktop lyrics keep their rows once sung, so nothing shifts
- A like on the web shows at once on the device playing the song
- The desktop's full player always shows one panel, in its own sheet
- The web calls its devices panel Devices, as the desktop does
- The web's top bar shows the nori wordmark on the page's edge
- The sideways player pill stays put again, off the gesture bar's sides only
- The desktop's full player panel is borderless again, the side sheet closes
- The desktop's full player lists devices as they appear
- The seek bar holds still while a song loads
- Switching devices shows the handed song and place, no old cover
- The seek bar moves a quarter pixel at a time again, as smoothly as before
- A download's files reach the disk before it counts as downloaded
- Moving music to another device mid-mix carries the mix on there
- An MP3 started mid-song streams from there instead of loading up to it
- A song streamed at a low bitrate no longer stalls when it opens partway
- A download media3 lost track of can still be removed
- A device played on stays controlled when its network announcement drops
- Handing playback to another device never shows its old song first
- Lyrics stay blurred round the next line before the first is sung
- Taking playback back shows the other device until its queue is here
- Nori nightly installs the next nightly instead of calling it not newer
- Nori nightly no longer shows the beta updates switch

### Performance

- The seek bar redraws once per pixel, a quarter as often
- Small moving things repaint only themselves, not the whole screen (#127)
- The lyrics list draws in an island of its own while nothing round it moves (#129)

## [0.7.0] - 2026-10-23

**nori has a new look.** It's called Nori Seasons, and every app wears it: Android, the desktop, the
terminal and the iPod. It's the biggest change to how nori looks so far, so we'd really like to hear
what you think. If something looks off, is harder to use than before, is broken, or you just don't like
it, please [open an issue](https://github.com/norifm/nori/issues/new) and tell us. A screenshot helps a
lot.

**Many settings were removed or merged.** Most were rarely changed, so where one well-tuned behavior
serves everyone, nori now just uses it. Your old choices carry over to the new options where they
exist. The list is under "Removed" below. If you relied on one that's gone, open an issue and tell us
how you used it.

### New

- **Nori Seasons, the new look.** Pages are paper in a season (Spring 春, Summer 夏, Autumn 秋,
  Winter 冬) that follows the calendar or one you pick, in System, Day, Night or Midnight (true black).
  New icons, and a favorite is now the seal 好 instead of a heart. On Android, home, the library, album
  and artist pages, menus and the player are reworked. The desktop, terminal and iPod keep their own
  layouts in the new style, and the terminal was redesigned to feel like a terminal app.
- **Lyrics from eleven services**, asked at once and checked against the singing, so the timing lines up
  with the voice. You can nudge a song's timing in 50 ms steps.
- **YouTube Music works like a server.** Sign in with Google, search, browse artists with every album
  and single, play, download, radio and live streams, Android Auto, widgets and jams. Works in the
  terminal too.
- **The server can go away mid-song.** An unreachable server no longer pauses playback: the song waits
  and goes on, and the offline queue hands back to yours as soon as the server is back.
- Albums, playlists and mixes offer Play next and Add to queue.
- Search leads with the top song's artist and album, then what you play most.
- Albums can be sorted into a row of covers per artist.
- Burn-in protection: shifts the screen, dims it and hides the bars while nori keeps the screen on.
- E-ink motion: the seek bar fills in blocks and counts whole minutes, nothing else moves.
- Storage shows downloads for every profile, and each profile's download size is its own.
- The desktop's song and player menus have everything Android's do (sleep timer, lyrics timing and
  more), and its artist pages shelve singles, EPs and live albums apart.
- Linux media controls show the cover and follow seeks.

### Better

- Songs start sooner, especially on a slow connection, and seeks land faster.
- Less work while playing, less memory and fewer requests.
- Settings that depend on another switch stay in place, grayed out, instead of jumping around.
- Download notifications show a progress bar and a steadier time left.

### Removed

These settings are gone. Where something replaces them, it's named here.

- **Pure black and Cover colors.** Pick the Midnight appearance for true black (it turns cover colors
  off). In every other appearance cover colors are always on.
- **Volume leveling's preamp, gain boost and untagged gain.** Leveling is now Off, Song, Album or Auto
  (album in order, song in shuffle), at a Quiet, Normal or Loud level. Untagged songs are measured and
  clipping is always prevented. Volume boost stays.
- **Loudness compensation and the noise gate.** Removed. **Bass boost** is now an equalizer preset.
- **The compressor's knobs.** It's a switch with Light, Car and Night presets.
- **Crossfeed presets and the virtualizer slider.** Now one choice, Headphone sound: Off, Natural or
  Wide.
- **AutoMix's sub-switches and the crossfade curve.** AutoMix is one switch (plus better beat
  detection), and crossfade is Off or 1 to 12 seconds on a fixed curve.
- **Reduce motion, E-ink screen and Animate anyway.** Now one choice, Motion: Full, Reduced or E-ink.
  nori's choice wins over Android's animation setting.
- **UI scale.** nori follows Android's display size.
- **The favorite notice.** Removed.
- **Lyrics prefetch and skip on error.** Always on now.
- **Playlist descriptions and hide import notes.** Merged into one switch.
- **Search delay, scrobble point, downloads at once and covers ahead.** Fixed at tuned values.
- **Lyrics from Genius, Megalobiz, Portato, SimpMusic and YouTube captions.** Dropped after measuring
  them on hundreds of songs; the other services find more, with better timing.
- **The separate Keys section.** BetterLyrics takes its key on its own row.

### Fixed

- Dozens of fixes, mostly playback that stuck on loading, remote control and jams, scrobbles a proxy
  refused, lyrics after quick skips or a lost network, and the Linux desktop app.

## [0.6.2] - 2026-10-17

### Added

- Pick several music folders per server (#64)
- Play, pause and skip buttons have softly rounded corners
- Home offers to continue the queue another device left on the server
- Shuffle lives in library and home's corner rearranges its rows
- A server's libraries are picked under it in the servers list
- Home rows are set in settings, appearance
- Library lists its sections as pages, with history in its corner
- Library's corner keeps downloads and history as outline buttons
- Going back follows the finger and leaves at its speed, swiped anywhere on a page

### Fixed

- The player keeps its colours when the server's address changes
- Audio output and start a jam look like the other rows of play on

## [0.6.1] - 2026-10-16

### Added

- A cover's page colours follow the cover, not the theme

### Fixed

- A headset play with nothing saved no longer crashes the app
- A cover has the same colours at every size
- A jam host shows to its guests once it can hear their commands
- A device just started no longer drops off the device lists
- A guest listening along gets the host's playback in order
- A serving device the relay lost says its state again
- A device that stops serving leaves after its last poll
- The speaker is filled only while another device plays
- The speaker is lit only for a device the devices list shows
- Pale and tinted covers get a light paper page
- A pastel cover's dark page keeps its soft colour
- Accents read as text and keep a black cover's own colour
- A page takes the colour that touches the artwork's bottom, never a mix
- A page takes the colour the cover visibly dissolves from, not a hidden line
- A cover's fine texture gives its page the colour the blur shows
- A page takes the cover colour it dissolves into most softly

## [0.6.0] - 2026-10-15

### New

- **Play on your other devices.** Control and mirror the phone, desktop, terminal and iPod from each other's player.
- **Jams.** Host from any device and invite people with a QR code or link. Guests ask for songs and can listen along in sync.
- **Sing.** Turns the vocals down in any song, processed on your device.
- **Listening stats from all your devices**, using your Navidrome play history.
- **Desktop app for macOS and Linux** (disk image, AppImage, Flatpak), plus a terminal client.
- Favorites sync between nearby devices. Updates install on their own, and you can opt into beta updates.

### Better

- Equalizer, compressor, limiter and crossfades use much less CPU.
- Android Auto: every album, faster search, steadier covers, and the phone wakes far less often.
- The desktop uses less memory and draws nothing while hidden.

### Fixed

- Over 150 fixes, mostly remote control, jams, lyrics timing, covers and the desktop app.

## [0.5.1] - 2026-10-04

### Added

- IPod touch client for iOS 12
- A white accent colour makes the app monochrome
- The iPod app keeps its log in nori.log

### Changed

- Nori-host takes the client's output, volume and memory budget

### Fixed

- Offload takes the next song again after a pause and a CPU song
- Albums in order stay gapless however they were queued
- Star notes on desktop and in the terminal follow Confirm favorites
- IPod songs play at their own speed when the hardware rate moves
- A song of another rate keeps its speed when tapped again
- A song of another rate starts at once on the iPod and desktop
- The iPod's playing mark follows the song in every list
- Tapping the song that plays opens the iPod's player
- The iPod's For you tiles show their covers without a refresh
- A heart set anywhere on the iPod shows at once everywhere
- IPod albums and songs can remove their downloads

### Performance

- Covers come at the core's two renditions, scaled to each view

## [0.5.0] - 2026-10-03

### Added

- A mix's page shows its covers as one picture, blurred into the page like an album's, upright and on its side
- With a black background mix pages follow the albums and playlists choice, as the playlists they are
- On its side a cover is a wider band that reaches in under the words and controls beside it, going soft over a wider edge
- Home-screen widgets: a resizable player, the cover, for you, random albums and lyrics
- The app icon follows android's themed icons
- Android auto gets tabs, mixes, artists, genres, voice by name and covers
- In a car the controls and tabs sit on the driver's side, the cover on the other
- A car's controls can be set to the driver's side, the left or the right
- The lyrics' source and timing setting hides where they came from too

### Changed

- The rust cleanup, seamless sound changes and the bugs it found (#20)
- Server hosts and network cost are the platform's, not globals
- Each client keeps its own AutoEQ fetch flag
- The stream cache's evictor holds its key order as a handle
- A lyrics clock is made from the lyrics, with no global store
- The cover loader owns its net and transport, not globals
- Download doors take the core's downloads as a handle
- Player and measurer get the client and analyses as handles
- An engine owns its fetches' stall watch and memory figures
- Drop player helpers nothing calls
- One stream cache order for the engine's store and media3's
- Drop unused exports and the forwarding engine host
- Drop an ignored output event and a dead track parameter
- Queue session and settings are held by the platform
- The queue says if a song is starred or explicit, not bits
- One day length in the library
- Drop offload's unused fallback parameter
- A transition note's kind is an enum, not a string
- The download notice says what changed with an enum
- Android's memory door sits before the tests
- A cover warm-up is its own kind of flight, not a size
- Lyrics search hits are ranked by one rule for every service
- Home rows reach the library as the settings' enum
- A built-in smart playlist is known by its kind, not its id
- An autofill's picks travel with its songs, not in a stash
- The track writer alone runs its clock and counts flushed room
- A handover says which way it goes instead of a flag
- A flush the device was not told of is one state, not three
- The offloaded stream's end is one state, not two flags
- The sink's start time and queue end are states, not flag pairs
- A called off request says why with one state
- Each measuring shelf asks its own bridge, not a global
- An album list read names its order with the enum
- No limit and no engine word yet are options, not sentinels
- Radio ids and the planner's view of a song have one home
- One biquad response and one gain-kind test for the equalizer
- Which offload count is read and believed are states, not flags

### Fixed

- On its side the library's album cards are large again, filling the row
- On its side shelves run to the screen edges under the camera and the tab rail, fading out smoothly on both sides
- On its side the player's controls stand in the middle of the screen's height
- On its side the page leaves the tab rail its strip from the first frame, so shelves never show unfaded as the app opens
- On its side a cover reaches less far under the words and controls beside it, so they read clearly over its soft edge
- On its side a page whose cover did not load keeps the same layout, with the plain plate standing in for the picture
- The lyrics widget opens the player on its lyrics when the app was closed
- Any window wider than tall lays out across, so a car or tablet shows the controls
- A car's media app opens nori, and shows its now playing cover, icons and buttons
- The words on a cover-coloured play button read on it, dark on a pale one
- A car keeps nori on screen while driving, so music can be played and controlled
- A car's dock and media card open nori's own screens, not the car's plain media player
- A cache write racing a measurer's stop no longer uses freed memory
- Mobile data is known as metered before the player has ever started
- On the desktop a song let go hangs up its request at once
- Downloading a whole album says how many songs were queued
- A request failing in the stall watch no longer keeps its timer
- The offline bridge no longer ends on the network that just failed
- An app hidden while connecting to the player lets it go
- A closed offload track's late event no longer hits the new track
- AutoMix no longer measures a provider playlist's songs
- Download speed holds between songs instead of dropping to zero
- Playback no longer crashes when the queue changes under it
- Engine callbacks reach the player that started the engine
- Replaygain follows the song the player holds during a queue edit
- Crossfeed and limiter set by name stay in their range

## [0.4.8] - 2026-09-29

### Added

- A mix's page shows its covers as one picture, blurred into the page like an album's, upright and on its side
- With a black background mix pages follow the albums and playlists choice, as the playlists they are
- On its side a cover is a wider band that reaches in under the words and controls beside it, going soft over a wider edge
- Home-screen widgets: a resizable player, the cover, for you, random albums and lyrics
- The app icon follows android's themed icons

### Fixed

- On its side the library's album cards are large again, filling the row
- On its side shelves run to the screen edges under the camera and the tab rail, fading out smoothly on both sides
- On its side the player's controls stand in the middle of the screen's height
- On its side the page leaves the tab rail its strip from the first frame, so shelves never show unfaded as the app opens
- On its side a cover reaches less far under the words and controls beside it, so they read clearly over its soft edge
- On its side a page whose cover did not load keeps the same layout, with the plain plate standing in for the picture
- The lyrics widget opens the player on its lyrics when the app was closed

## [0.4.7] - 2026-09-29

### Added

- The app keeps a day of its log and a report of a problem shares it, with drop-outs logged (#17)
- Sideways polish, status bar and keep awake settings, original quality on mobile data (#18)

### Changed

- State handed through globals, magic numbers and strings made explicit across the core, the player and the clients

### Fixed

- Downloads and their analysis keep the CPU awake with the screen off (closes #12)
- The keyboard no longer comes up over the player opened from search (closes #16)
- The album autoplay carries on with stays gapless with keep albums gapless on
- A song waiting only for its beats no longer crashes the downloads screen, the phase is one enum
- The desktop app keeps one downloader and an album added to the queue whole stays gapless
- A heart pressed on one server no longer shows on another, the marks are the core's
- A nameless DAC or Bluetooth device is no longer searched in AutoEQ by its placeholder name
- An Android player going no longer stops the fetching ahead of the one that replaced it
- The music is no longer left silent while it plays, the chip follows every fade and a fade left down is brought back

## [0.4.6] - 2026-09-28

### Added

- **desktop:** A native Slint desktop player over the core and nori-engine, laid out as the terminal client
- **desktop:** The window looks and behaves like Apple Music on macOS: Skia on Metal, the system's sidebar blur, SF Pro, a floating player, Now Playing, the native menu bar
- **desktop:** The sidebar runs the window's full height over the system's sidebar material, its rows and the page where they were
- **desktop:** Settings, synced lyrics, long lists that open at once, a smooth seek bar and Apple's animations
- **desktop:** The player floats on the system's Liquid Glass, artist pages open on their picture, the sidebar takes the page's colour
- **desktop:** Music's own colours measured from the Mac, album headers and buttons as Music has them, the player at its size
- **desktop:** Our own Liquid Glass: the window is drawn by our compositor, the page seen through glass shaders under the sidebar and the player
- **desktop:** The sidebar's glass is lit by what lies beside it on the page, softly and well into the pane
- **desktop:** Settings centred in four tabs as the Mac's own, the sidebar's edge soft
- **desktop:** Lyrics and the queue docked on the right as Music's; Now Playing rebuilt, its lyrics sharp only on the line sung; bigger icons
- **desktop:** Every setting the Android app has that a Mac can use, in its words: an equalizer page, lyrics sources in order, accounts
- **desktop:** A Find field in the toolbar, Artists in two columns, the playlist as a table, an account row
- **desktop:** Lyrics fill word by word and a click on a line seeks to it, the queue's rows fold and open, the traffic lights level with the toolbar as Music's
- **desktop:** The line sung as the Android app draws it: a soft-edged fill, each word and syllable rising as it is sung, a held note swelling
- On its side the app puts the tabs on a floating rail at the left, Search on its own below them
- On its side the player puts the cover, lyrics or queue on the left and the controls on the right
- On its side an album, artist or playlist page shows the cover and buttons on the left and the songs on the right
- On its side the tab rail stands at the right edge and pages keep clear of the camera's punch hole
- On its side the player's cover goes soft at its right edge into a wash under the controls, and lyrics and queue keep clear of the punch hole
- Album, artist, playlist and mix pages drop the back button over the cover, the back gesture leaves them
- On its side an album, artist or playlist page shows its cover as the player does, soft to the page from the screen's edge, with the name and buttons beside it
- On its side the tab bar keeps its size and order and only its glyphs turn, and a tinted page leaves the screen's edges with it

### Fixed

- **desktop:** The player's glass shows over a plain page, as a faint lit pane with a rim
- **desktop:** The sidebar's light from the page is faint and fades within a few dozen points of its edge
- **desktop:** The sidebar's light is a soft glow, gathered from the page blurred until no edge is left
- **desktop:** The player's glass is nearly invisible, as Music's: a neutral veil, no colour of its own, a faint rim
- **desktop:** The player's glass is clear as Music's: a light blur, the page's own colours, a thin quiet rim
- **desktop:** Covers on screen are never let go, so they stop flashing, and the ones on screen load first
- **desktop:** A word-timed line fades from white as the next one is sung, rather than dimming at once
- **desktop:** American spelling, as the app and the terminal client have it
- Shuffle albums keeps each album gapless instead of mixing between its songs
- Turning the phone keeps the player, its lyrics and the text size as they were
- On its side a page's cover fits beside the buttons, Play fits Pause, and the library grid keeps its upright card size
- On its side the player's status bar shade fades with the cover's soft edge instead of ending on a line
- On its side a page's cover is a card level with the first song, clear of the back button, and the artist page no longer crashes
- On its side the player keeps its title and controls in place for the lyrics, and clear of a punch hole on the right
- On its side the now playing bar has no wash under it, which ran over the cover and stopped at the camera
- On its side the now playing bar sits level with the foot of the tab rail

## [0.4.5] - 2026-09-27

### Fixed

- A song tapped again in its album no longer leaves the app paused over the music
- Shuffle albums and shuffle songs keep going after the queue ends, autoplay on or off

## [0.4.4] - 2026-09-27

### Fixed

- The app stays upright until it has a landscape layout
- Songs that left the queue no longer stay drawn over it
- Shuffle albums plays at once and never a provider's songs
- Tapping the song playing in its album keeps it going and opens the player
- Closing the queue dissolves and the title row moves with the controls

## [0.4.3] - 2026-09-27

### Added

- **cli:** TUI rewritten as a desktop music player: sidebar, pages, panel, player bar, equalizer console, card covers; late terminal replies over ssh no longer taken as keys
- Playlist descriptions can be turned off, and the server's auto-import notes are hidden
- Album and playlist pages share one keep-the-cover's-colours choice with a black background
- Home's menu shuffles songs or whole albums instead of one shuffle everything
- The app icon's shortcuts open Search or shuffle songs or albums

### Fixed

- The app and the terminal client use American spelling (color, favorite, license, analyze)
- A shuffle keeps going the way it started, random songs or whole albums, whatever autoplay adds

## [0.4.2] - 2026-09-27

### Added

- Every download is analysed after it is saved, and the beat model can read downloads with consent

### Fixed

- An artist's biography opens in full on a tap instead of stopping at four lines
- A stop the engine made before a play already sent no longer leaves the app paused over music
- **build:** Tools/bump-version.sh leaves nori-uniffi-jni-runtime at upstream's version in Cargo.lock
- Remote (octo-fiesta) songs: autoplay after them, library only, album cloud clears

## [0.4.1] - 2026-09-27

### Breaking

- To update from 0.3.x, install 0.4.0 first; later versions no longer bring over its servers, settings and downloads

### Added

- Remote items show only the cloud, not the provider's name
- Nori tells you when a newer release is out, and updates itself from inside the app
- The queue opens on the song playing, with the songs already played dimmed above it
- Lyrics sync listens to the centre of the stereo image, so panned guitars no longer read as singing
- Headphones taken off pause at once, and can resume fading in when put back on
- A graphic equalizer beside the parametric one, and a compressor, virtualizer, bass boost and volume boost
- ReplayGain turns quiet songs up, levels to a loudness target and measures untagged songs
- Crossfeed presets, no processing per output, crossfade curves, a noise gate, a 5-band EQ and loudness compensation
- High quality output keeps the effects in float, 16-bit output is dithered, and a real resampler with a highest rate per output
- The tab bar takes the cover's colours, and black background can keep them per page

### Fixed

- Undo after taking a song out of the queue puts it back again
- Downloads say when they are still finding lyrics or analysing, and the time left counts down steadily
- **build:** The Rust tests build and pass on macOS
- The last lyric line dims once it is sung, and better-timed lyrics arriving mid-song no longer step back a line
- A new album started on its first song shows that song as playing
- **build:** The dev server keeps its database in a docker volume, as SQLite on a mac's shared folder corrupts it
- Songs of one album played one after another never mix with AutoMix, whatever their tags say, each next song from its start
- **build:** Tools/app.sh launches the app on emulators without hardware keys, where monkey refuses to run
- Headphone play and pause keys follow the fade setting, no resume switch
- A long beat-matched AutoMix no longer shows the next song early and replays its first lyric line
- Keep albums gapless only for an album played or added whole, other songs of one album mix
- A page started from a song row reads Pause at once, its origin is republished when the service sets the queue

## [0.4.0] - 2026-09-26

The player is rewritten: playback, the queue, the library, lyrics and downloads now run in a Rust core
shared with a new terminal client, and the Android app draws the screens.

### Added

- A new player engine in Rust replaces ExoPlayer's playback, with offload to the audio chip that lets the CPU sleep
- Better beat detection (the Beat This! model, downloaded from its authors on first use) for AutoMix
- A terminal client (nori-cli) that plays through the same core
- Swipe a song out of the queue, with undo
- Every lyrics service is on by default, word-timed lyrics are sought first, and synced lyrics are checked against the song's voice and shifted when early or late
- Downloaded songs keep their lyrics offline, and a finished download shows while its lyrics and analysis are found
- Updating from 0.3.4 keeps your servers, settings, downloads and queue

### Fixed

- Playback no longer goes silent after fast skipping, a hung remote song or an engine error, and a song never ends stuck at its last second
- Transcoded songs play whole and start at once on mobile data
- Albums stay gapless with AutoMix on, across discs too
- The seek bar stays right after the app comes back and through tempo-matched mixes
- The first equalizer change plays on with no gap, and dialogs, sheets and the selection bar animate even with system animations off
- Covers never show the previous song's picture, playlist covers show offline, and a cover that cannot load settles on a placeholder

### Performance

- Far fewer wakeups while playing, and offload tops up only when the chip asks
- Less memory: songs already cached are read from disk, covers ahead wait on disk, and the beat model hands its memory back
- Long playlists open smoothly

## [0.3.4] - 2026-09-22

### Added

- Favourite messages replace each other at once and can be switched off
- Automix beat-matches band-played songs on their intro and outro grids
- About page with build details and third-party licences

### Fixed

- No dropout at the end of an AutoMix, and the bar moves to the next song as soon as it is heard
- Light and dark covers keep their own colour, and a big light strip at the bottom gets a light page
- The page moves to the next song when its mix is heard and never flips back
- Light pages keep the cover's own lightness instead of fading to white
- A song skipped to at another sample rate is converted instead of stuttering
- Taps on the full-screen player no longer reach the page underneath

## [0.3.3] - 2026-09-22

### Added

- Album and playlist pages pause their own queue, and Shuffle shows when it is on
- The player's cover blurs as it melts into the page
- Settings pages are split into short named sections, with plainer descriptions

### Fixed

- Page colours follow what the cover really is: a big field of colour beats a black or white border, and a dark strip at the bottom no longer leaves a band
- White covers keep a white page
- Controls stay readable on white pages, and the colours change smoothly between songs
- The player's controls follow the cover's colour while you swipe, with no jump halfway

### Performance

- Snappier page push and pop, and a quicker finish to the back gesture
