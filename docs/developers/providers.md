# Providers

A provider is where a profile's music comes from. It is a Subsonic server (Navidrome, octo-fiesta), the
music files on the device, or a plugin's provider export (YouTube Music and SoundCloud are plugins). Each provider is one
implementation of the `Provider` trait in `crates/core/src/providers/`. Nothing else in the core, the
engine or a client names a provider. They ask the profile's provider, and they draw what it describes.

Every client opens Subsonic profiles. Android, the desktop app, the terminal app and the iPod app open
local files ([Local files](#local-files)). Android, the desktop app and the terminal app also open plugin
providers.

A provider here is not an octo-fiesta provider song (an `ext-` id that a Subsonic server fetches from a
streaming service). Those are songs of a Subsonic profile.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/provider-read-dark.svg">
  <img alt="How a read reaches a provider" src="diagrams/provider-read.svg">
</picture>

## The providers

The core has four providers:

| Provider | Module | Built by |
|---|---|---|
| `Subsonic` | `providers/subsonic/` | Every client |
| `Local` | `providers/local/` | Every client, offered where the client gives the device's files |
| `PluginProvider` | `providers/plugin.rs` | The `plugins` feature of `nori-core`: Android, the desktop app, the terminal app |
| `HostedProvider` | `providers/hosted.rs` | Every native client |

`PluginProvider` answers the trait through the plugin's `provider` export in `wit/plugin.wit`. See
[Plugins](plugins.md) for the plugin side.

`HostedProvider` is the provider of a LAN jam's guest profile. It sends the guest's reads and stream
lookups to the host's door. The host answers them with its own provider. The guest then fetches the
resolved stream URLs itself. So a guest needs neither the host's plugin nor its account.

The reverse direction is `providers/plugged.rs`: it gives plugins the open profile (its queue, its
library and its Subsonic API). Every client hands the profile's client over with `Kinds::open_client`.

## The kinds a client offers

A client makes one `Kinds` and hands it to every `Core` it opens. `Kinds::builtin` has only Subsonic.
`Kinds::with_plugins` adds the providers of the plugins that run, over the plugin host.
`Kinds::set_files` (or `Kinds::set_device_music` from Kotlin) adds local files. A client that cannot read
the device's files never calls it, so the core never offers the kind there.

`Kinds::providers` lists the kinds that can be added, in order. Subsonic comes first. Then comes each
running plugin whose manifest extends `provider`. A plugin kind is named by the plugin's own `name`
word, through `Kinds::plugin_name`.

### A profile whose plugin does not run here

A saved profile of a plugin kind does not open while its plugin does not run on this client.
`Kinds::waits` says what the profile waits for, as a `ProfileWait`:

| `ProfileWait` | The profile opens after |
|---|---|
| `Install` | the plugin is installed |
| `Update` | the plugin is updated to a version this nori runs |
| `TurnOn` | the plugin is turned on |
| `PluginsOn` | the switch over all plugins is turned back on |
| `NoPlugins` | never: this client runs no plugins |

The client shows the wait in place of the profile and opens the profile once its plugin runs.

A LAN jam's guest profile never waits. It keeps the host's kind, because its songs are that provider's,
but it plays through the host. `Core::configure_profile` gives it a `HostedProvider`.

A group's guest keeps the kind `group`, but its core is no group: it has no members, and every item is
its host's. The pages the host gives it name each member's item by an id that carries the member
(`ItemKey::text`), and the guest names the songs of the host's queue the same way. The host takes each
id a guest sends back to that member (`hosted::guest_song`, `hosted::host_song`).

`ServerKind::from_id` reads the stored kind `youtubeMusic` as a profile of the `fm.nori.youtube-music`
plugin, without its user name. The user signs in again through the plugin.

## What a provider answers

`Core::configure_profile` makes one provider instance per profile it opens. The instance can hold that
profile's state, such as a session or streams it resolved. Its methods get the `Client` they work
through. Many methods have defaults, so a provider writes only what it has.

| Method | What it answers |
|---|---|
| `info` | The add form's fields (`FieldSpec`) and the ways the account signs in (`SignIn`) |
| `ready` | Whether the add form can be sent |
| `check` | The checked profile to keep, after asking the server |
| `rules` | The profile's `ProfileRules`, also for a jam guest |
| `configure` | Points the `Core` at the profile: its library key, rules and account |
| `subsonic_api` | Whether a Subsonic server takes the core's account work |
| `favorites_here` | Whether favorites the account cannot keep stay on this device |
| `keeps_favorites` | Whether the account keeps favorites of one item kind |
| `read` | One `Read` asked of the source now, as an `Answer` |
| `read_in_parts` | `read`, sending what the source shows of its answer before the whole (a plugin's `parts`) |
| `parse` | A raw answer (`Answer::Raw`) read as its `Page` |
| `scope` | What else an answer depends on, such as a server's music folders |
| `gone` | Whether an error means the item is gone |
| `write` | Sends one change: a favorite, a playlist edit, the rest of `Write` |
| `stream` | A song's stream address and its cache key (`StreamTarget`) |
| `ahead` | How many songs past the next one may be fetched ahead |
| `cover_address` | A cover's URL at a size |
| `cover_prefix` | The start every cover URL shares, if any |
| `cover_sizes` | The sizes its image server keeps ready, for covers that are URLs already |
| `resolver` | A `ResolveStream` that turns stream addresses into URLs |
| `file` | The file on this device a song plays from, whatever its stream says |
| `sync` | Fills the offline index from the source (`Client::sync_library`) |
| `sync_progress` | How far a sync running is, where it can say |
| `library_state` | What its library is now, read cheaply, to tell whether the index is behind it |
| `sign_in_done` | Whether a sign-in page at an address, with its cookies, is done |
| `sign_in` | Signs the account in with what the page or the user handed over |
| `start_code` | A code that the user allows in a browser (`SignIn::Code`) |
| `check_code` | How the code stands, signing in once allowed |
| `sign_out` | Signs the account out on this device |
| `account` | Where the account stands (`AccountState`) |
| `reminds_to_sign_in` | Whether the client reminds the user to sign in after the session ended |
| `stop_reminding` | Stops the reminder until the next ended session |
| `account_picture` | The signed-in account's picture |
| `identities` | Who the account may act as, such as a Google account's YouTube channels |
| `choose_identity` | Switches the account to one of those identities |

Without `subsonic_api`, the core's account work fails at once. That work is scrobbles, playlists,
queue pushes and remote control.

### Streams that need resolving

A provider whose stream addresses are not URLs gives a `ResolveStream`. The client wraps the engine's
byte source with `nori_engine::core::resolving`. That wrapper asks the resolver for the URL each address
opens at, and resolves the address again after a refusal. A resolver can also do three more things:

- `live` serves a live stream as one body.
- `resolve_rest` gives one URL for the rest of a download.
- `parts` asks a slow server in parts (`StreamParts`).

The byte source reads a URL served as an HLS media playlist as one stream of its segments
(`crates/engine/src/hls.rs`).

## What the core does for every provider

A provider only fetches and sends. The page store in `crates/core/src/cache_policy.rs` does the rest,
the same way for every provider:

- The store keeps each page under nori's own key for its read. Most reads stay fresh for two minutes.
- A raw answer (`Answer::Raw`, a Subsonic server's) is kept on disk and parsed again on every read. A
  `Page` answer is kept in memory for the session. An album, artist, artist about or playlist `Page` is
  also saved on disk for later sessions (see [Saved pages](#saved-pages)).
- `Client::read_stored` returns the kept page at once. `Client::read_fetch` asks the source and returns
  a page only when it changed.
- `Client::read_each` shows the kept page, then the source's. With no kept page, it also shows each part
  the source shows before its whole answer comes (see [A playlist shown in parts](#a-playlist-shown-in-parts)).
  A part is never kept.
- The session's favorite marks are laid over every page as it is read. An item unmarked this session
  leaves the favorites. An item marked this session joins them before the source lists it.
- A write makes the pages of its kind stale (`cache_policy::stale`). Stale pages still show, offline
  too, until the source answers again.
- Home stays as first shown for the whole session. A refresh merges the new feed into it, so nothing
  that shows moves. A change to a provider's `home_` choice starts a separate feed. The core drops
  the previous feed from memory and disk and ignores late replies for the old choice.

### The offline index kept up

A full sync reads the whole library, about a hundred requests for 50,000 songs, so it runs only when
`Client::sync_due` says so. A library of files rescans every time. Otherwise the core asks each indexed
source for its `library_state` and compares it with the one read before the index's last full sync,
kept in the source's `kv` rows. A Subsonic server's is its scan status (`getScanStatus`: gonic counts
its songs, Navidrome also says when it last scanned) and the album added last (`getAlbumList2`,
`newest`). gonic dates an album by its files' creation (their birth time, else their modification
time), not by when it scanned them. Files copied in, or moved from another disk, make a new newest album
where the count stays the same. A folder moved within one disk keeps its dates: gonic gives its songs
new ids, but nothing here changes until something else does. Signals that would catch it, such as the
last song in `search3`'s order, rest on an order no server promises; one that changes between answers
would start a full sync at every check. The core does not ask while a sync runs or on a metered network.
It asks at most once an hour, but at once after a song would not play from its source
(`Session::index_doubted`). A server still scanning is asked again next time, and a sync it runs during
a scan keeps no state, so the next check syncs again.

The clients ask as they come into sight and after a playback error: the host's `in_sight` and engine
error event (desktop, terminal, web, iPod) and Android's `Nori.syncWhenDue`.

### Saved pages

The core saves a `Page` answer of an album, an artist, its about part or a playlist on disk
(`Saved` in `cache_policy.rs`). The `cache` table holds it under `saved:` and its kept key, with the
page's digest. The next session
shows the saved copy at once and asks the source again, once, as the page opens. The same answer shows
nothing more. A changed one replaces the copy, and the clients move its items with the core's
`pages::row_keys` and `pages::newer_places`. Home has its own saved copy (`Home::saved_key`).

- A saved copy is only a page's last answer. It is never indexed, so it never reaches search, the library
  or autofill.
- A profile keeps its 200 latest saved pages, each for 30 days. A write made while the read was on its
  way stops the save, as it stops the memory copy.
- Signing out drops the saved pages and Home's. Removing the profile drops its rows with the rest.

### A playlist shown in parts

A provider that reads a long playlist page by page sends each part to `Provider::read_in_parts`
(a plugin's `parts.show-playlist`). `Client::read_each` shows each part with `PlaylistDetail::filling`
set, and tells the queue how far the page came (`queue::Session::page_listed`).

A queue started from a part follows the page (`nori_queue::follow`): `QueueChange::follows` is set, and
autofill waits. The platform then calls `Client::queue_follow`, as it calls autofill. The core waits for
the page's read on its way (`Client::turn`), or reads it again if that read ended first. The songs after
those the queue had join its end: in order, or shuffled among the songs not played yet. The host and
Android's `PlaybackService` make the same change to the player (`Followed::edit`). A queue started since
takes nothing.

### Favorites kept on this device

Some accounts cannot keep favorites: a plugin's provider while signed out, or one without an account.
For them the core keeps favorites on this device (`ProfileRules::stars_here`,
`crates/core/src/favorites.rs`). `Client::star` then stores enough of the item to draw its row and open
it, in the `favorites_here` table, and sends nothing. The favorites list shows the source's favorites
first, then those kept here, each item once.

Once the account signs in, new seals go to the account. An item kind the account has nowhere for
(`Provider::keeps_favorites` answers false) stays on this device while signed in too. Favorites kept
here are not indexed or synced. They go with the profile when it is removed, and a backup holds them.

## A group of profiles

A group plays from several saved profiles, its members, and browses them as one library. It is a saved
profile of its own kind (`ServerKind::Group`), with a name and an icon picked as any profile's, and
`SavedServer::members` lists its members in order (`settings::group_members`). A profile is in one group
at most. The switchers show the groups and the profiles in no group (`settings::profiles_listed`). The
profiles page shows each group as a folder, its members under it one step in (`settings::profile_rows`),
open until the viewer shuts it with its chevron (the viewer's own state, not saved); a member's row is an
ordinary profile row, with its own menu (its form, sign-in and icon), and it stays a profile that opens on
its own. Wherever a member
stands for its music (the line under a group, the source an item names), it is called among its group's
members by `settings::member_label`: its name, else its account (`admin@host` where another member has
the same account), else its server; a client names one with none of these by its provider. The line
under a group lists the members `settings::group_line` gives, none when they are already its name (a
1.2.1 merged profile without a name becomes a group named by its members), and the line is left out.
A member's row is titled the same way, and `settings::member_under` gives the line under it:
who signs in under a name, the server under an account, the provider's words where no one signs in.

- Settings → Profiles ends with New group (`SettingsAction::NewGroup`): its name is asked, and the group is
  made empty (`settings::group_new`), an open folder after the profiles. Nothing changes which profile is
  in use: the profile in use joins a group and plays on, and a group not in use stays so. Removing a
  profile takes it out of every group (`settings::servers_removed`); removing a group puts its members
  back on their own.
- A profile moves by a drag (a long press on Android, the mouse on the desktop and the web, a hold on
  the iPod, the terminal's `K`/`J`) or its menu's Move to group (`providers::profile_places`: the
  groups it is not in, and No group for a member; the terminal's `a`). Dropped on a group's row it joins
  it; dropped on a profile, both in no group, the two make a new group, its name asked
  (`providers::profile_drop`, `settings::servers_grouped`). Let go between rows, it goes where the rows
  around it say (`providers::profile_slot`, the terminal's `providers::profile_moved_by`): between a
  folder's row and the row after its last member it joins that group there, ordered among its members;
  elsewhere it is listed on its own; under the whole list it leaves the last folder. A group moves among
  the listed only, its members with it. The move is `settings::servers_profile_placed` (nori-host's
  `profile_placed`), and `settings::in_use_after` says what it does to the profile open: nothing, the group
  open takes a member in place, it opens again with other members, or a group removed gives way to the
  profile in use after it. A profile is in at most one group, and a group never goes into a group. A
  move that leaves groups without members (`settings::profile_place_empties`) first asks to remove them:
  yes moves the profile and removes them, no moves nothing. The move happens only when the groups it
  empties then are the ones agreed to; otherwise nothing moves.
- A profile's circle can show a picture the user picks (`ProfileIcon::Picture`): Android's and the iPod's
  photo pickers, a file dialog on the desktop, a file input on the web, a path in the terminal. nori-covers makes it
  (`picture::profile_picture_kept`): a file over 20 MB is refused (`PictureError::TooLarge`, read no
  further than `picture_read_most`), the rest decoded, center-cropped square, scaled to 256 px and kept
  as a PNG under the data directory's `pictures/`, named by the profile and a fresh suffix
  (`settings::pictures`), so a new picture is a new address. `core::covers::profile_picture` gives the
  address a circle draws. The web keeps them in the origin's private files (OPFS), written by the worker.
  Another icon lets the picture go: the settings' writer removes its file once the settings it wrote no
  longer name it (`pictures_dropped`), and each client removes the files no profile shows as it starts
  (`forget_unused_pictures`, the web's `pictures_unused`). A backup carries them. The terminal draws no
  profile circles, so it names the picture.
- A group's core holds no music: its provider (`providers/group.rs`) reads nothing and writes nowhere. Its
  rules are what any member offers (`browse::group_rules`). It keeps what is about listening: the queue
  and saved queue, Home's rows, the mixes, the history view, nori's own playlists and the recent searches.
  Each member keeps its account's things: favorites, playlists, downloads, its offline index, scrobbling.
- A group has no offline index of its own. What reads the index (the songs list, a reversed or filtered
  album list, genres and decades with their pages, the filters' values, Home's song shelves) reads the
  rows of the members that keep one (`Core::indexed_rows`), each item naming its member and showing
  its mark; two members' copies of one song both show there. The index's size is the members' together,
  and the offline search asks each member's index and merges the answers as the server answers merge
  (`Core::members_found`). A session that works offline asks no server, so the index's answer is the
  whole answer (`SearchSession::typed_offline`).
- When a group opens, the client opens each member with `Core::open_source`. A member gets a `Core` and a
  `Client` of its own; its provider, account, kept pages, favorite marks and queued writes stay its own.
  Home hands the mixes its members' favorites (`Client::mix_favourites_stored`, `mix_favourites_refresh`),
  which also lists them in each member: a seal on a record that says otherwise (a restored queue's song)
  shows as its member keeps it. The car's lists read every member too (`Client::cached_or_fetched_merged`).
- A group has no connection options of its own. Each member's requests go out with its own proxy, headers
  and TLS exceptions (see [The profile's connection options](writing-a-client.md#the-profiles-connection-options)).

Each song, album, artist and playlist a group shows carries its member's id in `source`. An item of a
profile opened alone has none. In a group nothing is the default: an item that lost its source reaches the
group's own core, where `Client::in_source` refuses it, so no member is written to in its place.
`crates/core/src/sources.rs` routes on that field:

| What | Where it goes |
|---|---|
| A list read (search, artists, playlists, favorites, genres, songs) | Every source, merged into one page |
| An album list, a page at a time | Every source, each read on from where it stopped (`merged::ListMerge`) |
| An artist's page | Its source, then the same artist in every other source, as one page |
| An item's own page (`read_each_in`, `read_now_in`, `PageAsk`, `Fetch`), a song's share link | The item's source |
| A playlist's page, songs and changes (`PlaylistAt`, `Client::playlist_change`) | Where the playlist is kept |
| A favorite (`star_in`) | The item's source |
| A song's stream, its resolver and how far ahead it is fetched | The song's source |
| A play's scrobble and now playing | The song's source, and the scrobbling accounts of the profile that keeps it |
| What may be done with an item (`Core::rules_of`) | The item's source's rules |

### From 1.2.1

In 1.2.1 a profile merged others in as its sources (a stored `sources` list). Such a profile loads as a
group marked as it was, holding it and then its sources, before it in the list and in use where it was
(`settings::grouped`); the profile stands alone again. The name goes to the group, and the profile is
called by its account; a profile without a name gives the group its members' labels. Every play in the
merged profile went to its scrobbling accounts, so each source takes the accounts it lacks.

The settings store writes this at once, in one transaction with the rows that go to the group's id
(`db::rows_grouped`): the saved queue and its place, nori's own playlists, the smart playlists and the
plays waiting for a scrobbling account are moved; recent searches and lyric timings are the group's
too. Each of the profile's own songs there now names it as its source, and so does the song's cover.
A playlist pinned by its id alone, before pins named their profile, stays pinned in each profile and
in the group, which keeps nori's own playlists.

The rest reaches the group through its members' rows (plays, song stats, mix exclusions, song
analysis, cached lyrics, device-kept favorites, downloads) or is app-wide (sound profiles, quality,
Home's rows). Not carried over: the mix board and the autofill rotation, which are drawn again; the
server's play history, which a group has no account to read; and the profile a jam returns to
(`host.beforeJam`), which stays the profile alone.

### Rows kept per source

A source's rows in the database carry its saved id in `server`, which is the value items carry in
`source`. The profile's connection lists its other sources in a temporary table, and reads that span
them use `db::IN_PROFILE`. A song, album or artist read from the database takes its `source` from its
rows. A row of the profile's own reads as before.

- A play is recorded in the rows of its song's source (`Session::source_opened`). The history and the
  listening statistics read every source's plays.
- A download goes into the rows of its song's source, where that source's rules keep downloads. The
  downloads lists read every source's.
- The mixes draw from the profile's own songs and from the sources whose rules have mixes
  (`db::IN_MIXES`). A song left out of the mixes is kept in its source's rows
  (`Core::mix_excluded_set`).

### Home

A group has one Home. Its rows read every source, and the Homes of the sources that
have their own (`ProfileRules::feed`) come after one another as one feed. `home::home_woven` gives the
order: a row and a feed shelf in turns. A shelf that holds at least half of the shelf before it is left
out. The host sends that order with the shelves it orders, in one `HomePart::Shelves`, so a client never
reads an order against another answer's shelves.

### Playlists

A source's playlists stay that source's, and take only that source's songs. nori's own playlists hold
songs of any source and are kept on the device, in the profile's rows (`mixed_playlists.rs`). Each song is
kept whole, with its source, and is never indexed. They come first in the Playlists list.

- `PlaylistAt` says where a playlist is kept: in a source, or on the device. A client opens and plays a
  playlist by its id and `PlaylistAt` (`Client::read_playlist`, `Client::playlist_songs_at`).
- `Client::playlist_change` adds, moves, removes, renames and deletes, where the playlist is kept. A song of
  another source is not added to a source's playlist: the answer is `PlaylistChanged::Refused` with
  `PlaylistRefusal::OtherSource`, and nothing is sent. Each client says in words that the playlist is on
  that source and takes only its songs.
- `Client::playlist_choices` offers nori's own first, then every source's playlists that the account may
  change. Those that do not take the songs come last, with the same `refused`.
- `Client::playlist_create` keeps a new playlist where `Client::new_playlist_in` says: in the songs' one
  source when it makes playlists, else as nori's own. A new playlist with no songs yet goes to the group's
  first member that makes playlists.

A playlist pinned on the device is kept by the profile that keeps it and its id there
(`browse::playlist_pin`, `Core::pin_playlist`): a source's under that source, the profile's own and nori's
own under the profile open. A pin stored before pins named their profile pinned that id in every
profile, and reads as that id pinned in each saved profile.

The picker and playlist actions use `menus::playlist_editable`. The Subsonic provider reads
`readonly` from both `getPlaylists` and `getPlaylist`. The core keeps read-only playlists available
for browsing and playback. When a server returns Subsonic error 50 or HTTP 403 for an existing
playlist change, the provider returns `NetError::PlaylistReadOnly` so clients can explain the refusal.

### Songs in the queue

A queued song is its key: `ItemKey`, its source and its id (`crates/player/src/key.rs`). The playlist's
entries, the queue's song store, the engine's streams and plans, the planner's window and the downloads
all hold keys, so one id in two sources is two songs. A song of the profile's own source has `source`
None.

Each part goes to the song's source by its key:

- `Client::resolve` asks the source's client for the stream address, at that source's quality.
- Analyses, vocal curves and plays live in the source's rows. `db::Profile::rows` gives the connection
  for a source.
- A download's row is kept in its source's rows. `db::of_key!` and `db::key_params` find a key's row.
- Lyrics are looked up through the source's client. A scrobble and now playing go to the song's source.

A key becomes one string only where a value must cross as a string. Those are media3's item id, a
download's id, a cache key, the iPod's and the web's song ids, and a cover id of another source.
`ItemKey::text` writes it and `ItemKey::from_text` reads it. Only Android's `Library.coverUrl` splits one
too, and its twin holds it to the Rust. For the profile's own source the text is the id alone. Stream cache keys
(`stream_cache_key`), the saved queue and every stored row of a profile of one source keep the values
they had. A download is the exception: its file is named by its row (`Core::download_name`), the same in
a member's own profile and in its group.

Over FFI the key is a record (`source`, `id`). Kotlin builds it from a song's fields. It turns a list of
keys into media ids and back with `item_key_texts` and `item_keys_of`, one call per list. The iPod's and
the web's song rows carry the text as `key`, and the apps compare and send it as it is.

Other devices hear of the profile's own songs alone (`ItemKey::own_id`): the server's play queue, a
jam's lyrics and transitions. A queue's seals carry their source ([Favorite marks](#favorite-marks)).

### Covers

`Keyed::of_source` makes an item another source's. It sets `source`, and its `cover_art` becomes the
cover's key text (`ItemKey::text` of the source and the cover's id). It runs in `stamped` for a source's
pages, in `songs_of_source` for its songs, and in `items::song`, `items::album` and `items::artist` for
rows read from the database. So a cover id that goes on alone still names its source: a mix's tiles, the
queue's covers, the car's art, a download's notice. The profile's own covers keep their ids.

- `Core::cover_address` makes a cover's URL with the provider of the source the id names. The host's
  clients (the desktop app, the terminal app, the iPod app, the web) load every cover through it.
- Android builds URLs itself from `Core::cover_prefixes`, one prefix for each source. It splits the id at
  `CoverRules::source_mark` (`Library.coverUrl`, twin in `CoreTwins.kt`).
- A row keeps the cover's own id (`nori_model::cover_id`), and its `server` names the source.
- The cover cache keys a cover by its URL's host, path and id, so two servers' covers of one id are two
  covers. Two accounts of one server share their covers, as the server does.

### Favorite marks

Each source's core keeps this session's marks of its own items (`stars::Marks`). A client keeps none. It
asks the core: `Core::starred_in` for one item, `Core::seals` for a list. It asks again whenever
`StarsShown::moved` tells it the marks moved. So one id in two sources is two marks.

- `Client::star_in` marks the item in its source's core and tells the client at once. If the source
  refuses, the mark from before comes back, and the client is told again.
- A source's pages are laid over with that source's marks alone. A page kept for offline shows them too.
- `Core::starred_in` answers for one item. The desktop, terminal, web and iPod apps ask it for each row,
  and every client asks it for the player's seal. Android asks `Core::seals` for a whole list at once, off
  the UI thread, and again whenever it is told the marks moved.
- A queue restored at start holds each song's seal as it was when queued.
  `Client::queue_favourites` asks each source for its favorites and corrects the queued records of the
  songs sealed or unsealed elsewhere since (`Core::correct_queued`), then bumps the queue's revision so
  what holds its songs reads them again. A record, not a mark: a newer answer of the song's source still
  outranks it. A source whose list may be cut short (`Provider::lists_all_favorites` false: every
  plugin, since the plugin API says nothing of it) only seals; Subsonic and local files also unseal. The
  host calls it as it restores the queue, and Android's playback service does the same.
- The queue another device shows carries each song's `source` (`wire::Entry`). The device playing shows
  each seal as the song's source has it. A seal pressed for it elsewhere (`Op::Star`) and a like told to
  the devices nearby (`wire::LibraryMark`) name the source too, so it reaches that source
  (`Remote::star_where_playing`). A device of an older version names no source: its seal stars the song
  of the queue with that id, and nothing when songs of two sources there share it (`Remote::star_asked`).

### Remote control and jams

No one server has every member. So a group reaches other devices over the LAN alone (`Core::lan_only`),
as a profile with no server does. Jams open on the LAN door, and pairing is by
code or link. A guest reads through its host, across the host's sources. A queue sent to a controlled
device is refused while it holds another source's song (`Refusal::OtherSource`).

### One copy of an item

`nori_library::merged` decides when two sources' items are one, strictly: a wrong merge hides a song.

- Two songs are one when both have a MusicBrainz id and the ids match. Without an id on both, their title,
  artist and album must match, case and spaces aside. Their lengths must also be known and at most 2 s
  apart.
- Two albums are one on matching MusicBrainz ids. Otherwise their name and artist match, and their year
  and song count match where both give them.
- Two artists are one when their names match.

The listener's own library wins: the copy from a source that `Provider::holds` `SourceKind::Library` (a
Subsonic server) shows over a service's. A server's `ext-` item is a service's. Between two of a kind,
the first source's copy shows. Items that are not one both show, each with its own `source`.

In a group, every item shows the member it comes from, whether or not another member has it too. The
core sets `source_marked` on each item that shows its source (`merged::marked`): each with a source. It does so where it merges a list: `merged`,
`ListMerge::page`, a playlist of nori's own and the queue's view.

The mark is the source profile's circle, as the profile lists show it: its picture, icon, face or letter.
A client draws it small, in the bottom corner of the item's cover. It sits on a plate of the page's paper.
The plate is centred on the corner's arc, so its edge follows the corner. On a round cover, it sits inside
the edge. It never takes the accent. `settings::source_profile` names the saved profile of an item's
`source`.

| Client | The mark |
|---|---|
| Android | `SourceCorner` in `Cover` (`ui/Components.kt`) |
| The desktop app | the `Art` component's corner, its mark from the `SourceMarks` global |
| The iPod app | `CoverView.showSource`, from an item's `mark` |
| The terminal app | the source profile's letter before the name, as `‹N›` |

## What a client does

A client asks the core and draws the answer, the same way on every client.

- **The first screen** lists `Kinds::providers` in order. Below them, less prominently, it lists
  `nori_plugins::provider_offers`: providers that plugin repos offer and that are not on.
- **Adding a profile** is `providers::flow::AddFlow`. The client hands it each `AddEvent`, draws the
  `AddPage` that results, and does the `AddDo` it answers. Choosing an offered plugin opens its plugin
  page to install it, and choosing one that is off turns it on. A kind's `FirstStep` says whether its
  page is a form, a sign-in (`Account`), or nothing (`AddNow`). One profile is on its way at a time.
- **Logging in** is `providers::log_in`. It runs `Kinds::login_profile`, then `Kinds::check_profile`,
  and keeps the profile as its `settings::SignIn` says (`settings::servers_signed_in`): a profile added
  (the first run, Profiles' Add) is the one in use from then on; a saved profile's form saved (`Edited`)
  and a group's new member (`Member`) leave the one in use in use. Where the change reaches the profile in
  use (`settings::in_use_holds`: it is that profile or one of its group's members), the open session takes
  it in place (`Handle::profile_saved`): the platform's HTTP is taken anew (`Open::retake`), then the
  profile's account configured again or the member's source opened again in its place
  (`Core::open_source`). The engine is not stopped: a song already playing goes on over the connection it
  opened, and what is asked after goes as saved now. Stopping would gain nothing even when the account
  changed server or user, as the same queue would come back. A login to a saved server's address and user
  is that saved profile again. A login saves only what the form holds. The rest of a saved profile stays as it is saved
  at that moment: its music folders, bitrate cap, icon, account and scrobbling. Other pages
  change these while a profile's Edit form is open.
- **Opening a profile** asks `Kinds::waits` first, for a plugin's profile. It then calls
  `Core::configure_profile` and wraps the engine's byte source with `nori_engine::core::resolving`.
- **The account.** `Client::sign_in_due` says what to show once a profile opens or its account changes.
  After adding, it is the sign-in offer, and after adding as a guest, nothing. After the provider ended
  the session, it is the offer again, until the user stops the reminder. `providers::flow::SignInFlow`
  holds what shows, one dialog at a time.
- **Covers.** A client builds cover URLs from `Core::cover_prefixes`, with the id and size appended.
  A cover id of another source names that source and takes its prefix ([Covers](#covers)). Without a
  prefix, the client asks `Core::cover_address` for each cover.

### Signing in

Each `SignIn` way needs its own screen in every client:

- `SignIn::WebPage` opens a page of the app's own at `start_url`. The page reports each address it
  shows, with its cookies, to `Kinds::sign_in_done`, and each address it refuses to open, such as an
  OAuth redirect. Once that answers done, the cookies go to `Client::sign_in`.
- `SignIn::Code` shows the code large, with a button that opens its page in the system browser and one
  that copies it. `Client::sign_in_with_code` checks the code on its own thread
  (`providers::code::CodeSignIn`), and its events go to the flow. An expired code offers a new one.
- `SignIn::Paste` shows a box to paste into.

### Words for each kind

A client's only code for each provider is its words. Each client keeps one entry per kind:

| Client | Where |
|---|---|
| Android | `providerWords` in `android/app/src/main/kotlin/dev/nori/music/app/ui/Say.kt` |
| The desktop app | `words::provider` in `crates/desktop/src/words.rs` |
| The terminal app | `text::provider` in `crates/cli/src/text.rs` |
| The iPod app | `Say.provider` in `ios/Sources/Say.swift` |

## Local files

A local profile plays the music files on the device. Its provider answers every read from the offline
index, and a sync fills the index from the files. The crate `nori-local` finds the files, reads them and
builds the library. `providers/local/` keeps it in the index and answers the reads.

### Where the files come from

The client gives the core a `nori_local::Files`. It says where the files are (`MusicPlace`), lists them
and opens them. A song plays through the same opener (`SongFile`, the engine's `Source::Opened`), so a
browser's file plays as a file on disk does.

| Client | `Files` | `MusicPlace` |
|---|---|---|
| Android | `MediaLibrary` (MediaStore, behind the music permission) through `DeviceMusic` | `Device` |
| The desktop app, the terminal app | `Disk::folders`: the folders the profile names, at first this computer's Music folder (`nori_local::music_folder`) | `Folders` |
| The iPod app | `Disk::device`: the app's Documents folder, filled through file sharing | `Device` |
| The web client | `WebFiles` in `crates/web/src/files.rs`: the files of a folder the page picked, read with `FileReaderSync` | `Device` |

Adding a local profile asks nothing, so its kind's first step is `AddNow`. With `Folders`, `check` gives a
profile that names no folders the platform's own (`Files::default_folders`). Only a saved profile's form
shows `FormField::Folders`. In its sheet, the desktop app adds a folder through the system's folder picker
(`rfd`) and takes one off. Android asks for the music permission as the kind is chosen. The web page asks
for a folder, the only pick a browser forces.

A browser keeps no path. The page walks the folder and hands its `File`s to the worker
(`Nori::local_files`), each visit. With the File System Access API, the page keeps the folder's handle in
IndexedDB by the profile's id. At the next visit it reads the folder again if the browser still allows
it. Otherwise Home shows a row that asks for the folder again (`web/src/state/folder.svelte.ts`).

Sometimes the files can't be read at all: a folder is gone, a drive is unplugged, or the permission is
not given. Then `Files::list` returns None and the sync changes nothing. The library, its seals and its
plays stay until the files can be read again.

### A sync

`Client::sync_library` runs the scan in `providers/local/scan.rs`:

1. It lists the files and compares them with the `local_files` table: path, size and time. A file kept
   with the same size and time is not read again.
2. It reads each new or changed file with `nori_local::tags::read`. It reads the tags, the audio's
   length and format, and a fingerprint of the first audio packets. A file without audio that nori
   decodes is kept as left out. It is not read again until it changes.
3. When anything changed, `nori_local::group` builds the songs, albums and artists from every kept file.
   They replace what the index held. The seals are kept apart from the index, in `local_sealed`, and
   laid over it; a seal whose item is gone goes with it. It does the same when the index holds no
   song though files are kept: a repaired database leaves the index to fill again
   ([The app database](architecture.md#the-app-database)), and no file is read for it.

Nothing changed, nothing is written. A sync stopped between keeping the files it read and indexing them
is finished by the next, though no file changed since: keeping them forgets what the pictures and
playlists were, so the next sees a change. A local profile's rules have `rescans`, so the session syncs it each
time the profile opens and each time the app comes back into sight. The web syncs it as its folder is
handed over. Nothing watches the files. In a browser, the scan gives the worker's thread back every few
files, so pages and playback go on.

### A song's identity

A song is its row in `local_files` (`local-<row>`), not its path. A row is never given twice: the scan
numbers new rows past the highest the profile ever had (`local_rows` in `kv`), so plays and saved queues
of a deleted file never name another. A file that moved or was renamed is
known again by its fingerprint. The fingerprint hashes the audio packets, never the tags, so a file moved
and retagged at once is still the same song. Its plays, its seal and its AutoMix measurements stay. Two
copies of one recording are two songs. A file whose audio changed in a new place is a new song.

### Albums, covers and playlists

An album is its songs with one album name and album artist. Songs without an album artist are grouped by
their folder, and a folder named as a disc ("CD 2") counts as its parent. Songs of one such album by
different artists make a compilation. A folder's picture (`cover.jpg`, `folder.jpg` and the like) is its
album's cover, else the picture a file holds. A cover's address comes from `Files::cover_address`.
Natively it is `file://` and the path, which the cover loader reads in place (`nori_local::cover_bytes`).
In a browser it is a blob address of the picture. `.m3u` files are playlists, read only.

Android lists only music, as the music permission lets it read nothing else. MediaStore reads the rest
itself. An album with no picture of its own takes MediaStore's (`Files::album_art`), which comes from its
folder (`cover.jpg`, `folder.jpg`) where the files hold none. The app keeps it under `local-covers/`,
written whole. A picture the app fails to keep (a full disk) leaves its album without one: the sync goes
on, counts it (`IngestStats::pictures_failed`), and the next sync asks again. The platform is asked once per change of the
file it is asked of: a sync keeps each answer with that file's size and time (`local_found`), so a
rebuild for another file's change asks nothing. A folder picture changed alone shows once its album's
file changes.
MediaStore's playlists are the `.m3u` files in the music folders (`Files::playlists`). Other players ask for
more to read folder pictures: foobar2000 asks for `READ_MEDIA_IMAGES`, and Auxio reads folders the user
grants through the system's picker.

### What a local profile does not do

- It has no account, no downloads and no instant mix. Scrobbling accounts work, and nothing is scrobbled to a
  server.
- Remote control works. Songs never go to another device: `Refusal::DeviceFiles` refuses them, either
  way.
- A LAN jam's guest cannot listen along: the host resolves no stream for it.

### A server's local copy

A server profile can name folders on this computer that hold a copy of its music files: its
`SavedServer::folders`, the form's `FormField::LocalCopy`. The library, favorites, playlists and plays stay
the server's. Only where a song plays from changes: a song with a file in the copy plays from it, with
the server reachable or not, and is never fetched ahead. `crates/core/src/copies.rs` keeps it.

Only a computer's form asks for it (`Platform::honors`): its files are in folders the user names
(`MusicPlace::Folders`). Android, the iPod and the web read the device's music as a whole, so they ask
for no folders.

A scan matches each music file in the folders with the songs of the offline index. A file is a copy of a
song when its size and format are the song's, and either its path ends in the song's path on the server,
folder by folder, or its tags name the song: the same MusicBrainz recording where both name one, else the
same title and an artist the song credits. Where several songs' paths are the end of its path, the
longest is its song. A file that could still be several songs is none's, and they stream. Navidrome makes
its songs' paths up unless told to report the real ones, so there the tags decide. A file that no song's size and format fits is not read, and the tags
read are kept in `copy_tags` until their file changes. The matches are in `copy_songs`; the files that are
no song of the server are counted, and so are all its music files (`copy_strays` and `copy_files` in
`kv`). `IngestStats::copies` and `strays` say both, in the index's size and after a sync, with
`copy_of_songs` and `copy_files` to share them out of; `IngestStats::copy` gives each as a whole percent.

The scan runs after each sync of the server's index, as the profile opens or is saved, and as the app
comes back into sight, offline too (`Session::sync_copies`). Folders that can't be listed leave the copy
as the last scan found it, less what was in folders no longer named: their matches go as the profile is
configured, and the counts stand only for the folders they were counted in (`copy_folders` in `kv`). A
scan the session starts says so as it starts and ends (`Said::CopyScan`); while it runs, the client
reads how far it is each second (`Session::copy_scan`) and shows that where it shows the counts, then
reads the counts again. `Provider::file` gives a song's copy, so the engine plays it as it plays a local
profile's file (`Client::file_of`), and the prefetch list leaves it out.

## Add a provider

A provider for a service that nori does not ship is a plugin with a `provider` export. See
[Plugins](plugins.md).

To build a provider into nori:

1. In `crates/settings`, add a `ServerKind` variant. Give it the name its profiles are stored under, in
   `ServerKind::id` and `ServerKind::from_id`.
2. Write its `Provider` as one module under `crates/core/src/providers/`.
3. Add it to `Kinds::provider` and `Kinds::kinds`.
4. Put a wire format in a crate of its own, with no nori dependencies.
5. If not every client builds it, put it behind a `nori-core` feature.
6. Add its words to each client's table above.

The forms, sign-in, pages, playback and rules follow from what the provider answers. Nothing else
changes.

## Tests

- `providers/harness.rs` runs one scripted session per provider. It compares each step's pages,
  freshness and requests with a recorded transcript in `crates/core/tests/golden/`. `NORI_BLESS=1`
  records the transcript again.
- `providers/fake.rs` is a test-only provider that stands in for a third kind. Its tests search, open a
  page, play, show covers and sign in through the generic paths, with no provider named.

Run them with `cargo test -j4 -p nori-core`.
