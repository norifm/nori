# Providers

Implement `Provider` in `crates/core/src/providers/` to add a music source.
Clients use the same APIs to read a library, change favorites and resolve streams whether
the source is a server, a local folder or a plugin.

- [Add a provider](#add-a-provider) for the implementation checklist.
- [Cache and refresh pages](#what-the-core-does-for-every-provider) without losing offline results.
- [Route group requests](#a-group-of-profiles) to the account that owns each item.
- [Scan local files](#local-files) while preserving song IDs across renames.

An octo-fiesta `ext-` song belongs to a Subsonic profile. Requesting its stream starts a
download on the server. Never index these songs or open their streams during a library scan.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="diagrams/provider-read-dark.svg">
  <img alt="How a read reaches a provider" src="diagrams/provider-read.svg">
</picture>

## The providers

| Provider | Module | Purpose |
|---|---|---|
| `Subsonic` | `providers/subsonic/` | Server requests on every platform |
| `Jellyfin` | `providers/jellyfin/` | Jellyfin music libraries on every platform |
| `Local` | `providers/local/` | Music from [device storage](#where-the-files-come-from) |
| `PluginProvider` | `providers/plugin.rs` | Plugin sources on Android, iPhone, desktop and terminal |
| `HostedProvider` | `providers/hosted.rs` | Remote access to a LAN jam host's library |
| `Group` | `providers/group.rs` | Combined capabilities for [profile groups](#a-group-of-profiles) |

`PluginProvider` calls the plugin's `provider` export defined in `wit/plugin.wit`.
In the opposite direction, `providers/plugged.rs` exposes the active queue, library and
Subsonic API to plugins through `Kinds::open_client`.

For a LAN jam, `HostedProvider` forwards guest queries and stream lookups to the host.
The host resolves the request with its own provider. For a stream URL that carries the
host's account, including Jellyfin's, the host relays the audio. The guest never needs the
host's access token.

## The kinds a client offers

Share one `Kinds` instance across the client's open profiles. `Kinds::builtin` starts with
Subsonic and Jellyfin. Call `set_files` (or `set_device_music` in Kotlin) to register local storage.
`Kinds::with_plugins` adds running plugins that export `provider`.

Render `Kinds::providers` in the order returned. Use `Kinds::plugin_name` for plugin labels.

### Connect a Jellyfin server

Select **Jellyfin** and enter the server address, including any base path. Enter a username
and password, or leave both blank for Quick Connect and approve the code in another signed-in
Jellyfin client. The profile keeps the device session in its private credentials. Each synced
device signs in separately. The server and user IDs identify the library across session renewals.

Jellyfin accounts support favorites, playlists and playback reporting. Check the profile rules
before offering downloads or playlist cover uploads. Use `rules.subsonic` for operations that
require the Subsonic protocol, including server queue sync.

<a id="a-profile-whose-plugin-does-not-run-here"></a>

### Handle an unavailable plugin

Before opening a saved profile, call `Kinds::waits`. Display the action for the returned
`ProfileWait` in place of the unavailable profile. Retry when the plugin starts.

| `ProfileWait` | Action |
|---|---|
| `Install` | Install the missing plugin. |
| `Update` | Update to a version compatible with this build of nori. |
| `TurnOn` | Enable this plugin. |
| `PluginsOn` | Enable **All plugins**. |
| `NoPlugins` | Open the profile in a client that supports plugins. |

LAN guests always use `HostedProvider`, even when the host uses a plugin. If the host uses
a group, the guest retains the `group` kind but doesn't open the members locally.
`ItemKey::text` encodes the member in each item ID. `hosted::guest_song` and
`hosted::host_song` convert between guest and host representations.

`ServerKind::from_id` reads the stored kind `youtubeMusic` as a profile of the `fm.nori.youtube-music`
plugin, without its user name. The user signs in again through the plugin.

## What a provider answers

`Core::configure_profile` makes one provider instance per profile it opens. The instance can hold that
profile's state, such as a session or streams it resolved. Its methods get the `Client` they work
through. Many methods have defaults, so a provider writes only what it has.

| Method | What it answers |
|---|---|
| `info` | Profile form fields (`FieldSpec`) and sign-in methods (`SignIn`) |
| `ready` | Whether the form is ready to submit |
| `check` | The profile to save after server validation |
| `rules` | The profile's `ProfileRules`, also for a jam guest |
| `configure` | Set up the library key, rules and account for `Core` |
| `subsonic_api` | Whether the core can use Subsonic account operations |
| `favorites_here` | Whether to store unsupported favorites on this device |
| `keeps_favorites` | Whether the account can store favorites for this item type |
| `read` | Run a `Read` request and return an `Answer` |
| `read_in_parts` | Deliver partial results before returning the final answer (plugin `parts`) |
| `parse` | Convert `Answer::Raw` to a `Page` |
| `scope` | Additional dependencies for a result, such as selected music folders |
| `gone` | Whether an error means the item is gone |
| `write` | Apply a `Write` operation, such as a favorite or playlist edit |
| `stream` | A song's stream address and its cache key (`StreamTarget`) |
| `ahead` | How many songs past the next one may be fetched ahead |
| `cover_address` | A cover's URL at a size |
| `cover_prefix` | The start every cover URL shares, if any |
| `cover_sizes` | Available sizes for images served by URL |
| `resolver` | A `ResolveStream` that turns stream addresses into URLs |
| `file` | Local file to play in preference to a stream |
| `sync` | Fills the offline index from the source (`Client::sync_library`) |
| `sync_progress` | Progress of the current sync, if available |
| `library_state` | A cheap check for changes since the last index update |
| `sign_in_done` | Check the URL and cookies for a completed sign-in |
| `sign_in` | Sign in with credentials from the user or web page |
| `start_code` | A code that the user allows in a browser (`SignIn::Code`) |
| `check_code` | Check for approval and sign in when granted |
| `sign_out` | Signs the account out on this device |
| `account` | Current `AccountState` |
| `reminds_to_sign_in` | Whether the client reminds the user to sign in after the session ended |
| `stop_reminding` | Stops the reminder until the next ended session |
| `account_picture` | The signed-in account's picture |
| `account_id` | The signed-in account's stable id, which profile sync checks a sign-in against |
| `identities` | Who the account may act as, such as a Google account's YouTube channels |
| `choose_identity` | Switches the account to one of those identities |

Subsonic account operations such as queue sync require `subsonic_api`.
A provider can implement its own playlist, playback reporting and remote behavior.

### Streams that need resolving

If `stream` returns an indirect address, implement `ResolveStream`. Wrap the engine's
byte source with `nori_engine::core::resolving`. It requests a URL when opening the
stream and resolves the address again if the server refuses it.

- Use `live` for a continuous response body.
- Use `resolve_rest` for a single URL covering the remainder of a download.
- Use `parts` for incremental requests to a slow server (`StreamParts`).
- Override `resolve_at` when the next byte determines the URL, range limit or time until
  it opens. The loader waits off the provider thread and cancels that wait on a seek.

The [HLS reader](../../crates/engine/src/hls.rs) presents the segments of an HLS media
playlist as one stream.

## What the core does for every provider

The page cache in `crates/core/src/cache_policy.rs` handles refresh, persistence and
invalidation for every provider. Most reads stay fresh for two minutes.

1. `Client::read_stored` returns any cached value. Subsonic's `Answer::Raw` is parsed from disk.
   Structured `Page` responses live in memory, with selected pages also [saved on disk](#saved-pages).
2. `Client::read_fetch` queries the source and returns a replacement only if the result changed.
   `Client::read_each` combines both steps. With no cached result it can also deliver partial pages.
3. Apply this session's favorite changes to each result. Show additions and removals immediately,
   even before the server list reflects them.
4. After a write, `cache_policy::stale` invalidates related pages. Keep them available offline
   until a refresh succeeds.

Home merges updates into the existing layout so visible sections stay in place. Changing a
provider's `home_` selection starts a new feed. Drop the old feed from memory and disk and
ignore late responses for it.

<a id="the-offline-index-kept-up"></a>

### When to refresh the offline index

A full sync can cost about 100 requests for 50,000 tracks. Use `Client::sync_due` when the app
returns to the foreground or playback fails. The host checks from `in_sight` and the engine
error handler. Android uses `Nori.syncWhenDue`. Call `Client::sync_automatic` for these checks.
A group can rescan files without walking every server, and reads only the servers whose library changed. Offline or on a metered network, that
rescan uses the existing server indexes. An explicit refresh uses `Client::sync_library` for all members.

For indexed servers, compare `library_state` against the value in `kv` from the start of the
last full sync. Skip checks during sync and on metered networks. Check at most once an hour,
except after a playback failure (`Session::index_doubted`), while no full sync has finished, and
when the user pulls to refresh (`Client::sync_asked`). If the server is scanning,
retry later. A sync during a scan doesn't save a state snapshot.

Jellyfin checks the song count and the newest song's ID and ETag in each selected music
library. A full sync once a day or on a manual refresh catches edits to older tracks. It pages through
artists, albums and songs in all selected libraries before pruning missing entries. Indexing
reads metadata only. An interrupted or inconsistent page leaves the previous entries in place.

Subsonic combines `getScanStatus` with the newest album from `getAlbumList2`. Navidrome
provides a scan timestamp, which moves with every scheduled scan. When only that moved, the
library is read again at most once a day: a retag changes neither the count nor the newest album.

On Navidrome, an automatic sync first tries to read only what changed (`Provider::sync_changed`): every
album and artist record without songs (about a tenth of the full read), then the songs of the albums
whose record or stars differ from the index. The result must hold exactly the albums and artists listed
and as many songs as the server counts. Otherwise, and for anything removed, it reads the whole
library. Such a sync doesn't count as the daily full one, which still finds what an album's record
doesn't show, such as a corrected song title or a song's rating. A pull to refresh, an explicit refresh
and a song that would not play always read the whole library.

gonic provides a count and dates albums by file creation or modification
time. A move on the same disk can change gonic IDs without changing either signal. When a
Subsonic server omits the scan timestamp, a pull to refresh or a playback failure can trigger
a full sync on an unmetered connection once the index is a day old. Routine checks still
use the summary. Using the last
`search3` result as an additional signal would trigger unnecessary syncs because servers don't
guarantee stable ordering. [Local profiles](#local-files) rescan files separately.

A plugin can opt in with [`library-index`](plugin-reference.md#index-the-accounts-library).
Its online catalog can exceed the account library. Only a complete snapshot writes the
index, and the same transaction saves the revision. The host stages pages in a temporary
database while the plugin runs. After reopening offline, the account key is enough to
use the saved index. The web client does not open provider plugins.

### Saved pages

`Saved` persists album, artist, artist biography and playlist pages with a digest under a
`saved:` key in the `cache` table. Home uses `Home::saved_key`. On the first visit in a new
session, display the saved page and refresh once. Use `pages::row_keys` and `pages::newer_places`
to update changed rows.

Keep the most recent 200 pages per profile for up to 30 days. Ignore responses superseded by a
write. Signing out clears saved pages and Home. Removing a profile also removes its data.
Cached pages never populate search, library or autofill indexes.

When no answer arrives (offline, or the server is down) and no saved page exists, build album,
artist, song and playlist pages from the profile's offline index (`Client::indexed_page`, which
reuses the local profile's reads). Never keep these pages: the source's own answer replaces them
once it arrives. Playing an album or playlist (`read_now`) falls back the same way.

The index has no playlists of its own, so a server profile's sync keeps each playlist's page as
opening it would (`Client::index_playlists`), in the one copy that both opening and playing the
playlist offline read. A Subsonic server's pages are kept as it answered, with no age or count
limit. Each sync does this first, before the songs: it reads the playlist list, refetches
playlists whose `changed_ms` moved (all of them when the server doesn't say), and drops the pages
of playlists no longer listed. Keeping a playlist downloaded never uses this copy: when the
server can't be read, its downloads stay as they are.

### A playlist or an artist shown in parts

A provider can stream partial results through `Provider::read_in_parts`
(`parts.show-playlist` for plugins, `parts.show-search` for an artist). `Client::read_each` marks them
with `PlaylistDetail::filling` or `ArtistDetail::filling` and reports progress through `queue::Session::page_listed`. Never cache partial results.

If playback starts before loading finishes, `QueueChange::follows` defers autofill.
Call `Client::queue_follow` to wait for the pending request (`Client::turn`) or fetch the
remaining entries again if it already finished. Append new tracks in order or shuffle them among
unplayed tracks. Both the host and Android's `PlaybackService` apply `Followed::edit`.
Discard late results if the user has started a different queue.

### Favorites kept on this device

When an account can't store favorites, `ProfileRules::stars_here` tells `Client::star` to
save the item in `favorites_here`. Store enough information to display and open the item.
Merge server favorites first, then local favorites, removing duplicates.

After sign-in, send new favorites to the account unless `Provider::keeps_favorites` returns
false for that item type. Local favorites stay out of indexing and sync. Backups include
them, and removing the profile deletes them. See `crates/core/src/favorites.rs`.

The account's own playlists are sealed here in every profile, since no Subsonic server can
star a playlist. Such a row keeps no record: the seal marks the playlist wherever the source
lists it, and a playlist the source no longer lists drops out.

## Music of a public link

A nori link names an item by its id on the sharer's server and carries that server's public link.
`Client::shared_at` opens the profile's own copy where it has one, else what the public link plays
(`crates/core/src/share.rs`): a page with an id starting `share:`, whose songs play from the addresses the
link's server hands out. No provider is asked for these ids, and nothing of them is indexed, starred,
scrobbled or put in a playlist (`nori_model::is_shared`).

With no profile in use, a client puts a visitor's in use for the link (`share::visit`). It has no source and
goes once a profile is added, by sync or a backup too, or when the app starts again (`share::visit_over`); on
the web it lasts as long as its tab. Its Home and Library wait for a profile (`LibraryWait::Profile`) and offer adding one.

## A group of profiles

A group presents multiple libraries as one. For example, two servers may both have a song
with ID `42`. Selecting Favorite must update only the server that supplied the chosen song.
Preserve the `source` on every item, even if there's only one member at the moment.

### Membership and display

`ServerKind::Group` stores ordered members in `SavedServer::members`. A profile can belong to
one group at most. Groups cannot nest. For the picker, pass the saved profiles through
`Kinds::profile_roles` and then `settings::library_profiles`. In Settings, show each group
as one row. Open the group to manage its members. Each member keeps its own sign-in,
settings and icon. The terminal also lets users expand the row for account shortcuts.

A provider in the plugin manifest’s `Playback` category supplies matching audio only. It stays
editable in Settings and cannot be selected as a library. A group needs at least one library
to appear in the picker. In the group editor, list members under **Playback only** when
`PlaybackChoice::on` is true and under **Library** otherwise. Offer a role change only when
`PlaybackChoice::enabled` is true.

When adding a playback provider, offer the libraries from `providers::playback_targets`.
Call `providers::pair_playback` with the selected library. It adds the provider to an existing
group or creates one. Before pairing with the current library, save its queue and position
so the new group can start with the same songs and place.

Use `member_label` to distinguish accounts. It prefers a name, then an account (qualified by
host for duplicates), then a server address. Fall back to the provider label.
`group_line` omits redundant member lists. `member_under` supplies each member's subtitle.

- **Create or remove.** **New group** (`SettingsAction::NewGroup`) calls `settings::group_new`
  with the chosen name. Creating an empty group leaves playback alone. Removing a group releases
  its members. Removing a member updates the group through `settings::servers_removed`.
- **Move.** Use `providers::profile_places` in the profile editor, `profile_drop` for a drop on a row and
  `profile_slot` for a drop between rows. Dropping one ungrouped profile on another creates a
  group through `settings::servers_grouped`. Drop a profile on a group to add it. In the group,
  **Move out of group** puts a member immediately after the group it leaves. The terminal
  also supports `K`/`J` with `profile_moved_by` and `a` for the menu.
- **Reorder.** Pass the final zero-based index within the member's role to
  `settings::group_member_place`. It maps that row to the saved order, which can interleave
  both roles. Use the same profile roles for display and placement.
- **Confirm.** If the move empties groups, ask before removing the groups returned by
  `settings::profile_place_empties`. Cancel the move if the user declines or the affected
  groups change before confirmation. Apply `settings::servers_profile_placed` (host
  `profile_placed`). `settings::in_use_after` decides whether to update the open session,
  reopen it with different members or switch away from a removed group.

### Profile pictures

Use a platform photo or file picker, or a terminal path, for `ProfileIcon::Picture`.
`picture::profile_picture_kept` rejects inputs over 20 MB (`picture_read_most`), crops the
center square and saves a 256 px PNG. `settings::pictures` assigns a fresh suffix under
`pictures/` for each replacement. Read the URL with `core::covers::profile_picture`.
Web stores pictures in OPFS. Terminal displays the picture name.

Delete replaced files only after persisting the settings (`pictures_dropped`). Clean up orphaned
files at startup with `forget_unused_pictures` or `pictures_unused` on web. Include pictures in backups.

### Routing reads and writes

`Core::open_source` gives each member a separate `Core` and `Client`. Account data, favorites,
downloads, pending writes, scrobbling, caches and connection options stay with the member.
The group owns the listening session, queue, mixes, Home layout, recent searches and nori
playlists. `browse::group_rules` combines member capabilities.

The group reads its members' indexes. `Core::indexed_song_rows` keeps the server song and
omits its confirmed local copy. Unmatched files stay visible. A standalone local profile
still lists every file. `Core::members_found` merges local search
results. Offline search ends there (`SearchSession::typed_offline`). Home reads favorites through
`Client::mix_favourites_stored` and `mix_favourites_refresh`. Car lists use
`Client::cached_or_fetched_merged`.

`crates/core/src/sources.rs` routes requests by `source`. Standalone items use `None`.
In a group, `Client::in_source` rejects a missing source instead of guessing an account.
Apply the [connection options](writing-a-client.md#the-profiles-connection-options) of the
selected member.

| What | Where it goes |
|---|---|
| A list read (search, artists, playlists, favorites, genres, songs) | Every source, merged into one page |
| An album list, a page at a time | Every source, each read on from where it stopped (`merged::ListMerge`) |
| An artist's page | Its source, then the same artist in every other source, as one page |
| An item's own page (`read_each_in`, `read_now_in`, `PageAsk`, `Fetch`), a song's share link | The item's source |
| A playlist's page, songs and changes (`PlaylistAt`, `Client::playlist_change`) | Where the playlist is kept |
| A favorite (`star_in`) | The item's source |
| A song's stream, its resolver and how far ahead it is fetched | The song's source, or its file here ([A local copy](#a-local-copy)) |
| A play's scrobble and now playing | The song's source, and the scrobbling accounts of the profile that keeps it |
| What may be done with an item (`Core::rules_of`) | The item's source's rules |

### A local copy

A group of a server and a local profile plays the server's songs from the matching local files
(`crates/core/src/copies.rs`), whether the server is reachable or not, and never fetches them
ahead. The server's copy stays the one shown, so playlists, favorites and plays stay on the
server.

- `Client::file_of` falls back to `Client::copy_file`, so both players open the file as they open
  a local song, and `precache_targets` skips it. A file gone since the last scan (an unplugged
  drive) doesn't count, and the song streams.
- When a group plays a local folder or playlist entry directly, look up its confirmed server
  match for now playing and scrobbling. Respect both profiles' scrobbling preferences. Keep
  unmatched files and plays from a standalone local profile local.
- Match files to songs with `OneItem::same` ([One copy of an item](#one-copy-of-an-item)).
  `merged::file_ending` counts the trailing folders two paths share: a server gives the path inside
  its library (gonic starts it with its own name for the library folder), a device the full path.
  Accept a pair only when neither side shares more of its path with another candidate. Leave a song
  or file that could still be several unmatched; it streams.
- `Client::match_copies_again` reuses the previous result while the source IDs, roles and song revisions
  agree. Update the revision with changes to matching fields, additions and removals, including
  changes made while the group is closed. Store the song count and row range in the same
  transaction. For older indexes, collect them during the normal end-of-sync check for
  removed songs. Until then, query the rows directly.
- On the first sync of a server and folder, retain just file sizes, filenames, formats
  and recording IDs until both imports finish. Use a hash to find candidates, then
  verify the exact fields and reject duplicate keys on either side. Native builds
  can split a large scan across existing connections to the same SQLite WAL database
  and open temporary read-only connections for additional slices. The web client
  uses one reader. Verify both revisions again before saving the result. If the
  temporary buffers fill up, use the database matcher.
- SQLite can also prove a partial mirror directly when every song on one side has a
  unique file match. A match on size, format and filename beats
  a tag-only match. Ties and conflicting recording IDs still follow the full matching rules.
  For a verified mirror, use the size index in both directions at playback and keep no
  individual pairs. Otherwise store the resolved pairs in `copy_matches`. The revision
  records the last inserted row so additions can be checked against the other library
  in either sync order. An edit or deletion invalidates that cursor.
- Save the matching revisions and counts alongside the pairs in one transaction. `copy_rows`
  stores whichever set of local row IDs is smaller, matched or unmatched. A full mirror needs
  no rows there. Until the revisions agree, browse all songs so a stale match cannot hide a file.

### From 1.2.1

`settings::grouped` migrates the old `sources` list to a group containing the original profile
followed by its sources. Preserve the active selection and transfer the name to the group.
An unnamed group uses member labels. Copy any missing scrobbling accounts to each source.

Persist the new settings and `db::rows_grouped` changes in one transaction. Move queue state,
nori playlists, smart playlists, pending scrobbles, recent searches and lyric offsets to the
group. Qualify the original profile's song and cover IDs with its source. Legacy playlist
pins become seals kept on the device in the profiles and the group.

Member data stays with the members. Rebuild the mix board and autofill rotation. A group has
no server account for server history. Leave `host.beforeJam` pointing to the original profile.

### Rows kept per source

The `server` column stores the saved profile ID exposed to clients as `source`.
When reading a group, use `db::IN_PROFILE` to include members from the temporary table
on the profile connection. Preserve the originating source on songs, albums and artists.

| Data | Write to | Read from |
| --- | --- | --- |
| Plays | Track's source (`Session::source_opened`) | All members for history and stats |
| Downloads | Track's source, if its rules permit downloads | All members for the Downloads page |
| Mix exclusions | Track's source (`Core::mix_excluded_set`) | Only eligible sources participate in mixes (`db::IN_MIXES`) |

### Home

A group has one Home page. `home::home_woven` alternates library rows with shelves from
member feeds (`ProfileRules::feed`) and the shelves plugins add. It skips a feed shelf that repeats
at least half the previous one or a library row, but never a plugin's. Send the shelves and their order together in `HomePart::Shelves` so a delayed update
can't pair one response's order with another response's content.

### Playlists

A server playlist accepts songs from that server. A playlist stored on this device can mix
sources. The latter appears first in **Playlists**. `mixed_playlists.rs` stores the complete
song record and its source under the current profile, outside the search index.

- Open and play a playlist with both its ID and `PlaylistAt`, which identifies the source or
  device (`Client::read_playlist`, `Client::playlist_songs_at`).
- Use `Client::playlist_change` to edit it. If someone tries to add a song from another
  source to a server playlist, the core returns `PlaylistChanged::Refused` with
  `PlaylistRefusal::OtherSource` before sending a request. Tell the listener which source
  owns the playlist and why the song can't go there.
- `Client::playlist_choices` lists device playlists first, then editable source playlists.
  Incompatible playlists come last with the reason in `refused`.
- `Client::playlist_create` uses `Client::new_playlist_in` to select a destination. If all
  songs belong to one source that can create playlists, use that source. Otherwise, save
  on the device. For an empty playlist in a group, try the first member that can create one.

A Subsonic server can't favorite a playlist. A seal on the account's own playlist, or on a
device playlist, is kept on the device instead (see [Favorites kept on this device](#favorites-kept-on-this-device)).
A seal on someone else's playlist that the account can save to its library goes to the account.
`Client::seals_playlist_here` decides. Either way the client calls the usual favorite action,
and the core marks listed playlists with `starred` and `starred_at`. Under the Favorite order,
sealed playlists lead **Library › All**, the Playlists page and Home's playlists row
(`Core::home_playlists`).

Playlist pins from earlier versions move once into the favorites kept on the device, in their order,
when the settings open or an older backup is restored (`settings::pinned_playlists`).

The picker and playlist actions use `menus::playlist_editable`. The Subsonic provider reads
`readonly` from both `getPlaylists` and `getPlaylist`. The core keeps read-only playlists available
for browsing and playback. When a server returns Subsonic error 50 or HTTP 403 for an existing
playlist change, the provider returns `NetError::PlaylistReadOnly` so clients can explain the refusal.

### Songs in the queue

Use `ItemKey { source, id }` (`crates/player/src/key.rs`) to look up a recording.
Use the queue index or sequence to identify an occurrence. Two sources can reuse an ID,
and a listener can queue the same recording twice. Preserve keys across playlist entries,
the queue store, engine streams, transition plans, planner windows and downloads.

Route stream resolution (`Client::resolve`), lyrics, scrobbles and now-playing updates to
the track's source. Use that source's quality settings. For analyses, vocal curves, history
and downloads, use `db::Profile::rows` with `db::of_key!` or `db::key_params`.

| Boundary | Representation |
| --- | --- |
| FFI | Pass `source` and `id` as fields. Kotlin converts whole lists with `item_key_texts` and `item_keys_of`. |
| Media3, cache, download IDs | Use `ItemKey::text` and `ItemKey::from_text`. Preserve the original ID for the profile's own tracks. |
| iPhone and web | Treat `key` as an opaque string. |
| Download filenames | Call `Core::download_name`. The same file must work in the source profile and its group. |
| Server queue, jam lyrics and transitions | Use `ItemKey::own_id` for the profile's own songs. [Favorites](#favorite-marks) also carry the source. |

### Covers

Two servers can use the same cover ID. Keep the original ID and `server` in storage
(`nori_model::cover_id`). For items from another source, `Keyed::of_source` encodes the
source into `cover_art` with `ItemKey::text`. Do this for page results (`stamped`),
track lists (`songs_of_source`) and database rows (`items::song`, `items::album`,
`items::artist`). That way a notification or car display can resolve the image from the ID alone.

- Host clients use `Core::cover_address` to select the provider and build the URL.
- Android's `Library.coverUrl` splits the ID at `CoverRules::source_mark` and selects
  a prefix from `Core::cover_prefixes`. Check the matching test in `CoreTwins.kt`.
- Include host, path and ID in the cover cache key. Accounts on the same server can share
  artwork. Different servers must keep separate entries.

### Favorite marks

Keep favorite state in the owning source's `stars::Marks`. Read it with `Core::starred_in` or
batch a list with `Core::seals`. Android batches off the UI thread. Refresh when
`StarsShown::moved` fires. These overrides apply to cached pages too.

`Client::star_in` updates the state optimistically. If the provider rejects the change, the
core restores the previous value and notifies the client again.

**Restored queues can contain stale favorites.** At startup the host and Android playback service
call `Client::queue_favourites`. `Core::correct_queued` updates the saved records and increments
the queue revision. A newer source response or a user's action takes precedence.

- Subsonic and local files return complete lists. An absent song is no longer a favorite.
- A plugin may return only part of its list (`Provider::lists_all_favorites` is false).
  Mark listed songs as favorites, but leave absent songs unchanged.
- If a source is unreachable, keep the saved state. `queue_favourites_missed` retries failed
  sources when connectivity returns.

### Remote control and jams

Include the source in `wire::Entry`, `Op::Star` and `wire::LibraryMark` so
`Remote::star_where_playing` updates the right account. Older clients omit the source.
`Remote::star_asked` accepts their request only if the queue identifies a single source for
that ID. If two accounts share the ID, ignore the request.

Paired devices use their sync group for remote control. A grouped profile names songs from
its first account like that account's own songs (`Naming` in `remote.rs`). Other sources
keep their identifiers so a transfer can report `Refusal::OtherSource`. Jams use the sync
server for control or the LAN listener when sync is off. Guests stream separately.

### One copy of an item

Use `nori_library::merged` to remove duplicates. A false match hides a track, so keep
both entries when the available metadata can't establish a match.

| Item | Match when both have MusicBrainz IDs | Fallback |
| --- | --- | --- |
| Song | Same ID | Same file: the same name, size and format, from two sources ([A local copy](#a-local-copy)). Else the same title, artist and album ignoring case and spacing, both durations known and within two seconds. |
| Album | Same ID | Same name and artist. Compare year and track count when both sources supply them. |
| Artist | Same name | Same name |

Prefer a server's library copy (`SourceKind::Library`), then a local profile's
(`SourceKind::Device`), then a service result. Treat `ext-` items as service results. Break ties
by member order.

Mark every sourced item in a group, even when it has no duplicate. Use `merged::marked`
for merged lists, `ListMerge::page`, device playlists and the queue. Resolve the saved
profile with `settings::source_profile` when `source_marked` is set.

Show the profile picture, icon or initial at the bottom corner of the cover. Use the
page background behind it and keep it inside circular artwork.

| Client | The mark |
|---|---|
| Android | `SourceCorner` in `Cover` (`ui/Components.kt`) |
| The desktop app | the `Art` component's corner, its mark from the `SourceMarks` global |
| The iPhone app | `Cover` source mark, from an item's `mark` |
| The terminal app | the source profile's letter before the name, as `‹N›` |

## What a client does

1. List `Kinds::providers` first, followed by inactive plugin sources from
   `nori_plugins::provider_offers`.
2. Feed each `AddEvent` to `providers::flow::AddFlow`. Render the resulting `AddPage` and run
   the requested `AddDo`. Install or enable a plugin if needed. `FirstStep` selects a form,
   an account sign-in or immediate creation (`AddNow`). Process one addition at a time.
3. `providers::log_in` calls `Kinds::login_profile` and `Kinds::check_login`. Save with
   `settings::servers_signed_in`. A new profile becomes active. Editing a profile or adding a
   group member preserves the active selection. Signing in to an existing address and username
   reuses the saved profile.
4. If `settings::in_use_holds` includes the edited profile, call `Handle::profile_saved`.
   Rebuild HTTP configuration with `Open::retake` and reconfigure the account or reopen the
   member with `Core::open_source`. Existing audio continues on its original connection.
   Only update fields present in the form. Another screen may have edited folders, bitrate,
   icons, account data or scrobbling while the form was open.
5. Check `Kinds::waits`, call `Core::configure_profile` and wrap the byte source with
   `nori_engine::core::resolving`. Use `Client::sign_in_due` and `providers::flow::SignInFlow`
   for sign-in prompts. Skip the prompt after explicit guest access and respect dismissed reminders.
   When a profile joins `ProfileRules::needs_account`, its provider refuses to play without an account
   (`source` answered `unauthorized` while signed out): show `Client::sign_in_offer` of that profile once.

For covers, append the ID and size to the matching `Core::cover_prefixes` entry.
Fall back to `Core::cover_address` if there's no prefix. See [Covers](#covers).

### Signing in

Render the method the provider requests.

| Method | Client behavior |
| --- | --- |
| `SignIn::WebPage` | Open `start_url`. Report navigations with cookies and blocked redirects to `Kinds::sign_in_done`. On completion, pass the cookies to `Client::sign_in`. |
| `SignIn::Code` | Show the code with copy and browser actions. Forward events from `Client::sign_in_with_code` (`providers::code::CodeSignIn`) to the flow. Offer a replacement when the code expires. |
| `SignIn::Paste` | Provide a text field for the copied session. |

<a id="words-for-each-kind"></a>

### Provider labels

Each client supplies translated labels for the provider kinds it supports.

| Client | Where |
|---|---|
| Android | `providerWords` in `android/app/src/main/kotlin/dev/nori/music/app/ui/Say.kt` |
| The desktop app | `words::provider` in `crates/desktop/src/words.rs` |
| The terminal app | `text::provider` in `crates/cli/src/text.rs` |
| The iPhone app | `Say.provider` in `iphone/App/Core/Say.swift` |

## Local files

A local profile reads the offline index. During sync, `nori-local` finds and reads music
files. `providers/local/` updates the index and handles library queries.

### Where the files come from

Implement `nori_local::Files` to list and open files and report their location (`MusicPlace`).
Playback uses the same opener through `SongFile` and the engine's `Source::Opened`, including
for files selected in a browser.

| Client | `Files` | `MusicPlace` |
|---|---|---|
| Android | `MediaLibrary` (MediaStore, behind the music permission) through `DeviceMusic` | `Device` |
| The desktop app, the terminal app | `Disk::folders`: the folders the profile names, at first this computer's Music folder (`nori_local::music_folder`) | `Folders` |
| The iPhone app | `Disk::device`: the app's Documents folder, filled through file sharing | `Device` |
| The web client | `WebFiles` in `crates/web/src/files.rs`: the files of a folder the page picked, read with `FileReaderSync` | `Device` |

Local profiles need no credentials, so the first setup step is `AddNow`.

- Desktop and terminal use `Files::default_folders` if the profile specifies no folders.
  `FormField::Folders` appears when editing a saved profile. The desktop app uses `rfd` to
  add a folder and lets the user remove folders from the list.
- Android requests music permission when the user selects **Local files**.
- A browser passes `File` objects to the worker through `Nori::local_files` on each visit.
  Where supported, the File System Access API lets the page save a folder handle in
  IndexedDB under the profile ID. Reuse it if permission still holds. Otherwise ask the
  user to select the folder again on Home (`web/src/state/folder.svelte.ts`).

If a folder disappears, a drive disconnects or permission is denied, `Files::list` returns
`None`. Leave the existing index, favorites and history intact. An inaccessible folder is
different from an empty folder.

### A sync

`Client::sync_automatic` runs `providers/local/scan.rs` when the profile opens or the client
returns to the foreground (`rescans`). Web scans when the user supplies a folder and yields
periodically so the worker can handle playback. No filesystem watcher runs between scans.

1. Compare paths, sizes and modification times with `local_files`. Skip unchanged files.
2. For each new or changed file, `nori_local::tags::read` extracts tags, duration, format and
   an audio fingerprint. Remember unsupported files until they change.
3. If anything changed, rebuild the index with `nori_local::group`. Reapply favorites from
   `local_sealed` and discard favorites for deleted items. Rebuild an empty index after
   [database recovery](architecture.md#the-app-database) from saved metadata without rereading audio.

An unchanged scan performs no writes. Saving file metadata invalidates picture and playlist
state so the next scan can finish indexing after an interruption.

### A song's identity

The song ID is `local-<row>`. `local_rows` in `kv` tracks the highest ID ever assigned so a new
file can't inherit a deleted track's history or queue entries. Fingerprinting audio packets
instead of tags lets a move and a tag edit preserve play history, favorites and AutoMix results.
Two copies are separate tracks. Changed audio at a new path gets a new ID.

### Albums, covers and playlists

Group tracks by album name and album artist. If the album artist is missing, use the
folder instead. Treat disc folders such as `CD 2` as part of their parent. Multiple track
artists in one such album indicate a compilation.

Prefer a folder image such as `cover.jpg` or `folder.jpg` over embedded art.
`Files::cover_address` returns a `file://` URL for native clients (`nori_local::cover_bytes`)
or a blob URL in the browser. The scanner follows M3U files until the first edit. Edits keep a
profile-local copy under the same playlist ID. Deleting a scanned list hides that path in the
profile. Neither action writes to the original file.

### Android album art

Android's music permission covers audio files. Use MediaStore for folder art
(`Files::album_art`) and playlists (`Files::playlists`). If an album has no embedded
picture, save MediaStore's image under `local-covers/`. A failed write increments
`IngestStats::pictures_failed`. Continue the sync and retry the picture next time.

`local_found` caches the MediaStore result with the music file's size and modification time.
Changing another track doesn't trigger a fresh lookup for this file. If you replace only
`cover.jpg`, the old art can remain until a music file in the album changes.

### What a local profile does not do

- Local profiles have no server account, downloads or instant mix. You can still add a
  separate scrobbling account.
- You can control playback remotely. Queue transfers involving device files fail with
  `Refusal::DeviceFiles` in either direction.
- Guests in a LAN jam can't listen along because the host has no stream URL for local files.

## A plugin's songs in a jam

A jam's guest away from the host's network gets a plugin provider's songs as the plugin's manifest
declares (`guest_streams`, see the [plugin reference](plugin-reference.md)). `Kinds::guest_streams` reads
the declaration of an installed plugin; the host says it to its guests in `JamMusic::plugin`.
`GuestStreams::source` (`crates/remote/src/jam.rs`) then decides, for one guest, where each song comes
from (`GuestSource`):

| Declared | On the host's network | Away, the plugin runs on the guest | Away, it does not |
|---|---|---|---|
| `SameNetwork` | `Host` | `RequestsOnly` | `RequestsOnly` |
| `HostAddress` | `Host` | `HostAddress`, then the guest's lookup | `HostAddress` |
| `GuestLookup` | `Host` | `Lookup` | `RequestsOnly` |

`Host` is through the host's LAN door, as a LAN jam's guest plays (`HostedProvider`). In a jam on the
sync server, the host resolves each `HostAddress` song once it nears and says the address with the
song's parts; the guest's own lookup uses its plugin's provider and resolver (`sync.md`, Jams).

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
6. Add translated labels to each client's provider table.

Check sign-in, browsing and playback in each supported client. The shared provider supplies
the form fields and rules for all three.

## Tests

- `providers/harness.rs` runs one scripted session per provider. It compares each step's pages,
  freshness and requests with a recorded transcript in `crates/core/tests/golden/`. `NORI_BLESS=1`
  records the transcript again.
- `providers/fake.rs` is a test-only provider that stands in for a third kind. Its tests search, open a
  page, play, show covers and sign in through the generic paths, with no provider named.

Run them with `cargo test -p nori-core`.
