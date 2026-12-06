# Navidrome smart playlists, no jams, interface settings and columns

This plan covers four pieces of work, each its own PR that reaches Android, desktop and terminal in
the same change:

1. Smart playlists become Navidrome's. nori's own rules and their evaluator go.
2. Jams leave nori. Remote control stays, and works without octo-fiesta over the local network.
3. The Look settings gain library tabs, a start page, density, grid size, player controls, a format
   line, and Home sections that can be added and shaped.
4. The user chooses the columns song tables show.

The order is 4, 3, 2, 1. Parts 4 and 3 stand alone. Part 2 is a removal across every layer. Part 1
has the undocumented server routes and the largest removal of its own.

> **Scope change (2026-12-05).** The owner is removing the web client, the iOS app and the iPod
> before this plan continues (epic `nori-332`, P0). Every "client" below means Android, desktop and
> terminal only; the web and iPod tasks are closed and their code is deleted first. The website
> (`norifm/norifm.com`) is out of scope.

## Decisions

The owner settled these on 2026-12-05.

**Smart playlists**

- Only Navidrome profiles have smart playlists. Profiles on another Subsonic server, local files,
  plugin providers and groups have none.
- Saved definitions are dropped. There is no conversion to Navidrome rules.
- Smart playlists show under Playlists, marked, with **New smart playlist** there. They get no
  Library section of their own.
- nori lists the user's own smart playlists and every public one. Another user's is playable and
  read-only. An admin can edit whatever Navidrome lets an admin edit.
- The editor keeps today's shape: one top-level group, groups nested one level inside it, sort,
  limit or percent, and refresh delay. Deeper rules from Feishin or a `.nsp` file show read-only and
  survive a save.

**Jams**

- Jams are removed from the app completely, in every client: hosting, joining, listening along, and
  their screens, words, tools and docs.
- Remote control of the account's own devices stays, through the relay or the local network.

**Interface**

- The Look settings get every candidate in part 3, plus configurable Home sections.
- Home sections and Library sections are kept per profile.
- A playlist's **Pin** action adds or removes a Home section for it. Existing pins become sections,
  and `pinnedPlaylists` and the `Pinned` row go.
- Home sections are edited in Settings › Look › Home and from a menu on each section's title on Home.
- "For you" becomes a section like the others: movable, hideable, first by default.
- The format line shows under the full player's title only, off by default.

**Columns**

- Song tables share one set of columns. Each table leaves out the column its page is about.
- The default set is today's: number or cover, title, artist, album, time, the seal.
- On phones, the set chooses the line under a song's title: two details at most.
- Column heads sort on the desktop where the list can sort by the column (decided 2026-12-06; they
  first only labeled). A second click turns the way around.

## Part 1: Navidrome smart playlists

### Where things stand

- `crates/library/src/smart.rs` parses a JSON rule tree and compiles it into one SQL condition over
  `items` joined with `song_stats`. `crates/core/src/smart.rs` stores definitions in the
  `smart_playlists` table and evaluates pages of them on the device.
- `smart_defaults()` holds seven built-in templates. `smart/draft.rs` is the editor's flat form.
- Android (`ui/SmartScreens.kt`, `vm/SmartViewModels.kt`) has the list and the editor. The desktop and
  the terminal have neither (`crates/cli/src/app.rs:5308`: "The terminal has no smart playlists to
  edit").
- `LibrarySection::Smart` and `PageKind::Smart` (`crates/library/src/menus.rs`) give the page its menu.
- Smart playlists made on the server already show as read-only playlists (`Playlist::read_only`).

### What Navidrome offers

From [Navidrome's smart playlist docs](https://www.navidrome.org/docs/usage/features/smart-playlists/),
which mark the feature Beta:

- **Sources.** A smart playlist comes from a `.nsp` file found by the scan, or from a client that sends
  its rules through Navidrome's API. Rules sent by a client live in Navidrome's database, and no file
  is written. Navidrome's web UI has no rule editor. Feishin creates and edits rules.
- **Owner.** A client's smart playlist belongs to the user who made it. `public` shares it with every
  user. Rules on plays, ratings and loves read the owner's.
- **Groups.** The rules sit under one top-level group, `all` or `any`. The two can't share a level,
  so mixing them takes a nested group. The docs state no depth limit.
- **Conditions.** `{ "<operator>": { "<field>": value } }`. Dates are `"YYYY-MM-DD"`, booleans are
  unquoted.
- **Operators.** `is`, `isNot`, `gt`, `lt`, `contains`, `notContains`, `startsWith`, `endsWith`,
  `inTheRange` (two numbers or dates, inclusive), `before`, `after`, `inTheLast`, `notInTheLast`
  (days), `inPlaylist`, `notInPlaylist` (`{ "id": … }` or `{ "path": … }`), `isMissing`, `isPresent`
  (each takes a boolean that inverts it: `isMissing: { genre: false }` is `isPresent: { genre: true }`).
- **Fields.** About 70 named ones, from `title` to `library_id`: tags, file details, ReplayGain,
  the owner's `playcount`, `lastplayed`, `loved`, `rating`, album and artist aggregates, and
  MusicBrainz ids. Any imported tag not in the list works too, such as a custom tag.
- **Sort.** Comma-separated fields, each with `+` (ascending, the default) or `-` (descending), and
  `random`. The docs advise against `random` on large libraries. A top-level `order: "desc"` reverses
  every field.
- **Limits.** `limit` is a count. `limitPercent` (1 to 100) is a share of the matches, at least one.
- **Refresh.** Reading the playlist, from the UI or any Subsonic client, evaluates it again, at most
  every `SmartPlaylistRefreshDelay` (5 s by default). A `.nsp` file may set its own `refreshDelay`
  (`"12h"`, `"1d"`, `"1w"`, `"1d12h"`), a rolling window from the last evaluation. A rule change
  applies on the next read whatever the delay.
- **Track list.** Read-only: no adding, removing or reordering by hand.
- **Known limitation.** `contains` and `endsWith` may ignore some special characters, such as `_`.

The docs name no endpoint, method, body or login for a client's rules. Navidrome's OpenAPI spec
covers only its API v1 (`/api/v1`): server info, capabilities, and login with scoped Bearer grants.
It has no playlist operations, every operation is `alpha`, and the docs call it "not ready for
implementation yet". The routes Feishin uses are the native API's, documented only by the source.

### What the source shows

Read from Navidrome's master on 2026-12-05 (latest release v0.65.0): `core/playlists/`,
`server/nativeapi/`, `model/playlist.go`, `model/criteria/`, `server/auth.go`,
`server/subsonic/playlists.go`, `persistence/playlist_repository.go`.

**Login** (`server/auth.go`, `consts/consts.go`):

- `POST /auth/login` with JSON `{ "username", "password" }` answers the user and a JWT in `token`.
- Each native request sends it as `X-ND-Authorization: Bearer <token>`.
- Each answer carries a renewed token in the same header (`JWTRefresher`). The session lasts 48 hours
  from the last request (`DefaultSessionTimeout`). A password change ends it. A rejected token
  answers 401.

**Routes** (`server/nativeapi/native_api.go`, below `/api`):

| Route | What it does |
|---|---|
| `GET /api/playlist` | the playlists the user may see: public ones and their own, every one for an admin |
| `POST /api/playlist` | creates one from a JSON body (`Content-Type: application/json`), answers its `id` |
| `GET /api/playlist/{id}` | one playlist, with `rules` and `evaluatedAt` |
| `PUT /api/playlist/{id}` | changes only the fields the body names |
| `DELETE /api/playlist/{id}` | deletes it |

- A JSON body may be up to 4 MiB (`limitPlaylistJSON`).
- Creating takes only `name`, `comment`, `public` and `rules`. The server sets the owner to the user
  and ignores the rest (`savePlaylist`).
- Updating takes `name`, `comment`, `public`, `rules` and, for an admin, `ownerId`. Only the playlist's
  owner or an admin may update it. A new `rules` value makes the next read evaluate it again.
- The list's `smart` filter keeps playlists **without** rules (`smartPlaylistFilter`), as an
  "add to playlist" picker needs. nori reads the whole list and checks `rules` instead.

**The playlist record** (`model/playlist.go`): `id`, `name`, `comment`, `duration`, `size`,
`songCount`, `ownerName`, `ownerId`, `public`, `createdAt`, `updatedAt`, `rules`, `evaluatedAt`, and
more. A playlist is smart when `rules` holds an expression.

**Rules** (`model/criteria/`):

- The top-level keys are `all` or `any` (never both), `sort`, `order`, `limit`, `limitPercent`,
  `offset` and `refreshDelay`. A client's rules take every one of them, `refreshDelay` included.
- Operator and field names are case-insensitive. An unknown operator is an error, `invalid
  expression key` in the source.
- Flag values may be `true`, `"true"`, `1` or `0`; the server reads them as booleans.
- The fixed field table (`fields.go`) matches the docs. `genre`, `artist`, `albumartist`, `composer`
  and the other tags and roles aren't in it: the server adds them from its tag mappings and the
  artist roles it finds at start (`AddTagNames`, `AddRoles`). So which fields exist depends on the
  server, and no route lists them.
- `refreshDelay` is a duration string, written back as the server formats it.

**Subsonic answers** (`server/subsonic/playlists.go`): a smart playlist is `readonly: true`, with
`validUntil` (its last evaluation plus its refresh delay) once it was evaluated. A playlist the user
can't edit is `readonly` too, so `readonly` alone doesn't mark a smart playlist; `rules` in the native
list does.

### What step 0 recorded

Recorded from Navidrome 0.65.0 on 2026-12-05. The requests and answers are in
`crates/core/src/providers/subsonic/fixtures/`.

- The request's header is `Bearer <token>`. The answer's `X-ND-Authorization` is the bare token. A
  403, 404 or 422 carries one too; a 401 and the login answer don't. A token's times are whole seconds,
  so a renewed one can equal the one sent.
- A password change or a deleted user ends the token with the same 401, `Not authenticated`.
- `/auth/login` is rate limited (`x-ratelimit-limit: 5`).
- An unknown operator, both `all` and `any`, empty rules, a bad `refreshDelay` and a body that isn't
  JSON all answer 422 `{"error":"Invalid request payload"}`. Nothing names the cause.
- An unknown field or sort field is accepted: the condition matches nothing, and the sort falls back
  to the title. `limitPercent` over 100 is kept as 100. `rules: null` makes an ordinary playlist.
- Stored rules come back with operators lowercased, field names as sent, and `"false"` as `false`.
  `refreshDelay` is rewritten: `36h` as `1d12h`, `90m` as `1h30m0s`.
- Create answers the `id` alone. Update answers the whole record. `duration` has a fraction.
- `evaluatedAt` is null until the playlist's songs are first read (Subsonic `getPlaylist`, or the
  native `/tracks`), and again after a PUT with changed rules, while `songCount` keeps its old value.
  A PUT with the same rules keeps it. Listing playlists and reading the native record don't evaluate.
- Only the owner's read evaluates. Anyone else's, an admin's too, shows a public one its owner never
  read with no songs and no `validUntil`.
- Another user's private playlist answers 404. Updating or deleting a public one without the right
  answers 403.
- Subsonic leaves out `public` when false and `validUntil` before the first evaluation.

**`random` sort.** "Never played" on the dev library (42 songs, all matched): `getPlaylist` that
evaluates takes 18.0 ms median over 30 runs, sorted by title 17.5 ms, and one that doesn't evaluate
16 to 17 ms. The library is too small to say what `random` costs on a large one.

### Step 0: record the native API

1. Run `tools/dev-server.sh` and create, read, update and delete a smart playlist through the routes
   above with curl.
2. Save each request and answer as a fixture under `crates/core/src/providers/subsonic/fixtures/`,
   with a 401 and an `invalid expression key` answer among them.
3. Time the "Never played" template's `random` sort on a library of the dev server's largest size.

### Rust

**Session.** A new `providers/subsonic/native.rs` holds the native API session:

- It logs in with the profile's password over the client's `Transport`, the same pool as every other
  request.
- The token lives in memory only, in the `Client`. Each answer's `X-ND-Authorization` replaces it.
  A 401 logs in once more and repeats the request; a second 401 is an error.
- It exists only on a Navidrome profile. `wire.rs:87` already reads the server's name for itself.
  A new `ProfileRules::smart_playlists` says so.
- A profile signed in with an API key (`SavedServer::api_key`) has no password to log in with. Its
  smart playlists list and play through Subsonic, and its editor is off, with a note saying a
  password sign-in edits them.

**Rules model.** `crates/library/src/smart.rs` becomes a typed model of Navidrome's format:

- `Rules { group: Group, sort: Vec<SortKey>, order: Option<Order>, limit: Option<Limit>,
  refresh: Option<String> }`. `Limit` is `Count(u32)` or `Percent(u8)`. `SortKey` is a field or
  `Random`, with its direction. `refresh` is `refreshDelay` as the server wrote it. `public` belongs
  to the playlist, not its rules.
- `Group { all: bool, nodes }`, and a node is a condition or a group. The top level is one group, as
  Navidrome requires. The model reads any depth, since Navidrome states no limit.
- `Field` lists Navidrome's fixed fields (`model/criteria/fields.go`), each with its type (text,
  number, date, flag, playlist), and the tags and roles of Navidrome's default mappings: `genre`,
  `artist`, `albumartist`, `composer` and the rest. The editors read the list as data, so a new field
  is one line. `Field::Tag(String)` holds any other name, which the editor takes as typed text, since
  a server's own mappings can add tags no route lists.
- `Op` lists the operators, and `ops_for(kind)` says which ones a type takes. `isMissing` and
  `isPresent` take a flag. `inPlaylist` and `notInPlaylist` take a playlist the editor picks, written
  as its `id`. A `path` read from the server is kept as it came.
- nori writes field names in lowercase, as the docs' field table does.
- A condition whose field or operator nori doesn't know is kept as raw JSON (`Node::Kept`) and shown
  read-only. Saving sends it back unchanged, so an edit in nori never drops a rule.
- `SmartProblem` keeps its job: the path of the node that is wrong and why.

`smart/draft.rs` keeps the editor's flat form and maps it to and from `Rules`. The draft holds the
top-level group and groups one level inside it. A group nested deeper is a `Node::Kept` in the draft:
shown read-only, its rules in a line, and sent back unchanged.

**Reading and playing.**

- The Playlists page reads the native list once per refresh, through the page store. Its answer says
  which playlists have rules and who owns each one. Smart rows are marked in the list and get
  `PageKind::Smart`.
- **Edit** shows on the user's own smart playlists, and on every one for an admin. Another user's
  public smart playlist plays and opens read-only, its rules shown.
- `LibrarySection::Smart` goes: smart playlists live under Playlists, as `LibrarySection::LISTED`
  already assumes. Plugins' `w::LibrarySection` mapping is checked for it first.
- A smart playlist plays and pages like any other playlist: `getPlaylist`, kept by
  `cache_policy.rs`, shown offline from the saved page. Navidrome evaluates it.

**Writing.** `Core` gains `smart_create(name, rules)`, `smart_update(id, name, rules)` and
`smart_delete(id)`, each one native API call. Each marks the playlist pages stale, as other playlist
writes do. Offline, the call fails: rules are not queued in `pending`, since the server must accept
them before the list can show them.

**Templates.** `smart_defaults()` returns Navidrome rules. The templates map as follows:

| Template | Rules |
|---|---|
| Most played | `playcount gt 0`, sort `-playcount`, limit 100 |
| Recently played | `lastplayed inTheLast 30`, sort `-lastplayed`, limit 100 |
| Recently added | `dateadded inTheLast 90`, sort `-dateadded`, limit 200 |
| Never played | `playcount is 0`, sort `random`, limit 100 (the docs advise against `random` on large libraries; step 0 times it on the dev library) |
| Top rated | `rating gt 3`, sort `-rating`, limit 200 |
| Forgotten favorites | `loved is true` and `lastplayed notInTheLast 180`, sort `lastplayed`, limit 100 |
| Long tracks | `duration gt 600`, sort `-duration`, limit 100 |

A template is stored on the server only when the user saves it.

**Removed.**

- The SQL compiler and evaluator in `smart.rs`, `Core::smart_list`, `smart_save`, `smart_page`,
  `smart_evaluate`, `downloaded_for`.
- The `smart_playlists` table: a migration drops it. `repair.rs` and `db/src/lib.rs` stop listing it.
- `LibrarySizes::smart_songs`, and the `lower_text` SQL function if nothing else uses it.
- Their tests, and `SmartPlaylist::json` as a stored string (rules cross the FFI as JSON still,
  because uniffi records can't nest themselves).

The index stays: search, the songs list, mixes and autofill read it.

### Clients

Every client gets the smart rows under Playlists, **New smart playlist** there, the page, and the
editor, in Android's structure:

- Android: `SmartScreens.kt` and `SmartViewModels.kt` move to the Navidrome model and fields.
- Desktop and terminal: the screens are built. The terminal's editor is a form of rows, as its
  other settings pages are.

The words for every field and operator live in each client. Profiles without Navidrome show no smart
playlist entry anywhere.

### Tests

- A table test that every example in Navidrome's smart playlist docs reads and writes back unchanged.
- A rule with an unknown field survives an edit and a save.
- In the fake server harness (`providers/harness.rs`): login, a 401 followed by one new login, a
  second 401 as an error, and create, update and delete against the step 0 fixtures.
- Only a Navidrome profile offers **New smart playlist** and marks smart rows.
- **Edit** is offered on the user's own smart playlist and, for an admin, on another user's; never
  for a non-admin on another user's, nor on an API-key profile.
- A rule nested two levels deep stays read-only in the draft and comes back unchanged after a save.
- A `feature-e2e.sh` section against the dev Navidrome: create from a template, play it, edit it,
  delete it.

### Costs and limits

- One login per session, and only after a smart playlist is opened or edited.
- An API-key profile can't edit rules, since the native API logs in only with a password.
- A list is as fresh as Navidrome's refresh delay allows.
- Rules on plays, ratings and loves read the playlist owner's, so another user's public smart
  playlist reflects that user's listening, not yours.
- Navidrome marks the feature Beta, and its rule routes are undocumented. A Navidrome release can
  change them, so the fixture tests from step 0 run against each new release of the dev server.
- Rules on this device's own plays (skip count, plays heard here) and on downloads go, with nori's
  evaluator.

### Docs to update

`docs/developers/architecture.md` (the app database's tables), `docs/developers/providers.md` (the
Navidrome native session), and the user docs' smart playlist page in `norifm/norifm.com`.

## Part 2: Remove jams

Jams leave nori: hosting, joining, listening along and every screen for them, in every client. Remote
control of the account's own devices stays, through the relay where the server has one and over the
local network without it.

### Where things stand

- **Remote control already works without octo-fiesta.** Devices on the same network find each other
  by mDNS, sign with the account's credential and reach each other's door. The relay is a fallback
  (`crates/core/src/remote.rs:3868`, `:4202`). Nothing about remote control changes here beyond a test
  that pins this down.
- **Jams reach every layer.** About 60 files mention them:
  - `crates/remote`: `jam.rs` (members, requests, roles), the jam parts of `wire.rs`, `lan.rs`
    (`member_secret`, `guest_secret`) and `lan/door.rs` (the `Asker` callback, `noriRemote.read`,
    `noriRemote.source`), `DeviceKind::Guest`, `device.rs`'s `is_jam`.
  - `crates/core`: about 350 lines' worth of `remote.rs` (hosting, guest state, `JamStart`,
    `JamError`, `JamControls`, `jam_open`, `jam_join`), `jam_pick.rs`, `providers/hosted.rs` (the
    LAN guest's provider), the guest branch of `ProfileRules` and `lan_only`'s jam uses.
  - `crates/engine`: listen-along, `engine/follow.rs` and `Lead`/`Followed`, and the guests' half of
    `tests/along.rs`.
  - Shared crates: `QueueOrigin::Jam` (`crates/model`), the jam rule in `crates/queue/src/autofill.rs`,
    the guest branches of `crates/library/src/menus.rs` and `browse.rs`.
  - `crates/host`: `lib.rs`, `session.rs`, `remote.rs`, `player.rs`, `tests/lan_jam.rs`.
  - Clients: Android `ui/Jam.kt`, `RemoteScreens.kt`, `PlayerScreen.kt`, `RemoteViewModel.kt`,
    `Remotes.kt`, `PlaybackService.kt`, `PlayerConnection.kt`, `RustPlayer.kt`, the jam strings in every
    language; the desktop's `jam.rs`, `app.rs`, `words.rs` and `app.slint`; the terminal's `app.rs`,
    `ui.rs`, `runner.rs`, `backend.rs`, `text.rs`.
  - Tooling: `tools/jam-host.py`, `tools/jam-guest.py`, `tools/jam-server.sh` and the jam sections of
    `tools/feature-e2e.sh`.
  - Docs: `docs/developers/architecture.md`, `providers.md`, `testing.md`, and
    `docs/research/jam-host-stream.md`.
- **Two things stay.** The engine's `Event::Placed` and the clock exchange (`crates/remote/src/clock.rs`)
  also serve remote control: a device mirroring the active one shows its playhead by them. The
  `remoteControl` setting stays, and reading the old `jam` key into it (`settings.rs:1756`) stays too.

### The plan

1. **Pin remote control down first.** A core test: a plain Navidrome profile, the relay `Unsupported`,
   two devices on one network list each other, and one transfers playback to and controls the other.
   It must pass before and after the removal.
2. **Remove from the protocol up.** In `crates/remote`: `jam.rs`, the jam frames of `wire.rs`, the
   jam parts of `lan.rs`, the door's `Asker` and its two routes, `DeviceKind::Guest`. The door keeps
   serving paired devices and the account's devices. `nori-remote` still builds `no_std` (the
   riscv32 check in the commands).
3. **Remove from the core and the engine.** Everything in `remote.rs` that hosts, joins or follows a
   jam; `jam_pick.rs`; `providers/hosted.rs`; the guest kind of `ProfileRules` and of the menus and
   browse rules; `QueueOrigin::Jam` and its autofill rule; the engine's follow mode
   (`engine/follow.rs`, `Lead`, `Followed`, `core::follow`) and the `lead` callback in the host and
   `crates/android/src/player.rs`. `lan_only()` stays only where remote control uses it.
4. **Read what older versions stored.**
   - A saved queue whose origin is `Jam` reads as a queue with no origin.
   - A saved jam guest profile (an `api_key` starting `nori-jam-lan-`, or a guest profile left by a
     relay jam) is dropped as the profiles load, and the profile it stood in for opens instead.
   - The stored format tests cover both, with `NORI_BLESS=1` for the intended change.
5. **Remove from every client** in the same change: the screens, sheets, rows, menus, notes, strings
   (every language), `nori://jam` link handling, and the player controls a guest saw. The devices
   sheet keeps its device list, transfer, pairing and outputs.
6. **Remove the tooling and update the docs.** Delete the three jam tools and the jam sections of
   `feature-e2e.sh`; delete `docs/research/jam-host-stream.md`; take jams out of
   `architecture.md`, `providers.md` and `testing.md`; remove the user docs' jam
   page in `norifm/norifm.com`. The Layout table's `remote` row in `CLAUDE.md` says "remote control:
   one protocol over octo-fiesta's relay or the LAN door".

### Costs and limits

- octo-fiesta's relay keeps its jam endpoints; nori stops calling them. Removing them there is a change
  in octo-fiesta's repository, outside this plan.
- An older nori can still invite a newer one to a jam. The newer one doesn't recognize the
  `nori://jam` link and says so as for any link it can't open.
- The release notes say jams are gone, since the changelog only lists `feat`, `fix` and `perf`
  subjects: the commit is `feat: jams are removed`, so it shows.

### Tests

- The remote-control test from step 1, before and after.
- The stored format tests for a `Jam` queue and a jam guest profile.
- `crates/core/tests/remote.rs` and `crates/engine/tests/along.rs` lose their jam cases; their remote
  control and `Event::Placed` cases stay and pass.
- `cargo +nightly check -p nori-remote --no-default-features --target riscv32imafc-unknown-none-elf`.
- The remote-control sections of `feature-e2e.sh` on a device.

## Part 3: Interface settings

### The settings

The app-wide settings are each one `StoredPrefs` field with its `#[setting(...)]` line, a row on the
Look page in `crates/settings/src/settings_pages.rs`, an `INDEX` entry, and words in every client.
The stored format test is blessed once (`NORI_BLESS=1`).

| Key | Values | Default | What it changes |
|---|---|---|---|
| `startPage` | Home, Library, Last page | Home | the page the app opens on |
| `density` | Comfortable, Compact | Comfortable | row heights and the gaps between cards |
| `gridSize` | Small, Medium, Large | Medium | the narrowest card a grid lays out |
| `playerControls` | an ordered list of the full player's secondary controls | today's set and order | which of them show, and in what order |
| `formatLine` | on, off | off | a line under the full player's title: codec, bit rate, sample rate |

- `playerControls` names the controls the full player has when the work starts. They are read from
  `PlayerScreen.kt` then, so the enum matches what exists.
- `density` and `gridSize` are enums in Rust. Each client maps them to its own sizes: Android's
  `ui/Design.kt`, the desktop's `Frame`, the terminal's row spacing.

### Library sections, per profile

The Library page's sections and their order become the profile's own: a `library_sections` field on
`SavedServer`, beside its other per-profile values (`music_folder_ids`, `scrobblers`). It is an ordered
list of `LibrarySection`; unlisted ones are hidden. A new profile starts with `LibrarySection::LISTED`.

- `library_sections_shown(offered)` (`crates/library/src/browse.rs:198`) takes the profile's list too.
  A section the profile doesn't offer stays hidden whatever the list says.
- Settings › Look › Library sections edits the open profile's list, as the Home page edits its Home.

### Home sections

**Where things stand.** `homeRows` (`crates/settings/src/settings.rs:997`) is an ordered list of eight
fixed `HomeRow`s, shown or hidden on the Home rows page. "For you" (the mixes) always comes first.
`Pinned` is kept only where an install already shows it.

**The plan.** `homeRows` gives way to a `home_sections` field on `SavedServer`, so each profile keeps
its own Home. It is a list of sections:

- `HomeSection { kind, layout, size }`.
- `kind` holds today's rows except `Pinned`, and adds `ForYou` (the favorites tile and the mixes),
  `Playlist { key: ItemKey }`, `Genre { name }` and `Decade { start }`. A kind with a parameter may
  appear more than once. `ForYou` is first in a new profile's Home.
- `layout` is `Shelf` (scrolls sideways), `Grid` (wraps, two rows) or `Rows` (songs as rows, offered
  only for kinds that hold songs).
- `size` is how many items the section asks for: 10, 20 or 40.
- At most 16 sections, so a refresh of Home stays a bounded number of reads.

**Reads.** `home_rows_shown`, `home_shelves` and `HomeKept` (`crates/core/src/home.rs`) read sections.
`Playlist` reads `PlaylistById`, `Genre` reads `AlbumList` with its genre, and `Decade` reads
`AlbumsByYear`. Each is a kept read, so Home keeps its whole first frame from what the device holds.

**Pins become sections.** A playlist's **Pin** action adds a `Playlist` section for it to its
profile's Home, at the end, and **Unpin** removes it. `pinnedPlaylists`, `pins_toggled`,
`home_pinned` and the `Pinned` row go.

**Moving to the new form.** When the settings open in the new version:

- Every profile's `home_sections` starts from the old app-wide `homeRows`, each row with its default
  layout and size, and `ForYou` first. So every Home looks as it did.
- A `Pinned` row is replaced by one `Playlist` section per pinned playlist of that profile, in pin
  order, where the row stood.
- Each pin becomes a section of the profile it names (`ItemKey` carries the profile).
- `homeRows` and `pinnedPlaylists` are dropped after that. The stored format test covers the old form
  read once and the new form.

**Editing.** Both places edit the open profile's Home, in every client:

- Settings › Look › Home, which replaces the Home rows page:
  - Drag to reorder. Hidden sections sit under the shown ones, as today.
  - **Add section** picks a kind, then its playlist, genre or decade.
  - Each section's own page sets its layout and size, and removes it.
- On Home, a menu on each section's title: **Move up**, **Move down**, **Layout**, **Size**, **Hide**.
  The desktop opens it with a right click or the title's "…"; Android with a long press;
  the terminal with its menu key.

### Tests

- Each new setting changes what its consumer returns: `library_sections_shown` with a reordered and
  shortened list, `home_shelves` with each new kind and layout.
- An old `homeRows` value reads as the same Home in every profile, `ForYou` first.
- An old `Pinned` row becomes the profile's pinned playlists as sections, in its place and pin order.
- **Pin** and **Unpin** add and remove the playlist's section in its own profile only.
- Two profiles keep different Homes and Library sections.
- The Look page lists the new rows for each `SettingsClient` (`settings_pages.rs` tests).
- TestBackend screens for the terminal's Home and Library with a changed order.

## Part 4: Table columns

### Where things stand

- The desktop's `SongLine` (`crates/desktop-ui/ui/app.slint:3527`) splits the width left beside the
  cover, the marks and the time 40, 30 and 30 % between title, artist and album.
- Android shows a song as a title and a line under it. The terminal draws its own lines.
- The `Song` record already carries year, genre, suffix, bit rate, sampling rate, bit depth, user
  rating, starred, created, play count, played, BPM, channel count and size.

### The plan

**Rust**, in a new `nori_library::columns`:

- `SongColumn`: title, artist, album, album artist, year, genre, time, plays, rating, format, added,
  last played, BPM, favorite.
- `songColumns` setting: an ordered list. Unlisted columns are hidden. Title can't be hidden. One set
  serves every song table. The default is title, artist, album, time, favorite.
- A row's leading slot is not a column: each client draws the track number on an album page and the
  cover everywhere else (the terminal a number on every page).
- `columns_for(page, chosen)` leaves out the column a page is about: album on an album page, artist on
  an artist page. Tables stay one set without repeating the page's subject.
- `column_shares(columns)` gives each text column its share of the free width, and fixed columns
  their size class. The desktop sizes columns from it, so the hard-coded splits go.
- `cell(song, column)` returns typed data (`Text`, `Seconds`, `Count`, `Date`, `Rating`,
  `Format { codec, kbps }`). Each client turns it into words, the same in each ("FLAC 1411", a date
  as its day, a rating as "4/5").
- `row_details(chosen, page)` gives the line under a song's title on a phone: the first
  two chosen columns after the title that `columns_for` keeps.
- Column heads sort on the desktop (`served_*_heads`, `*_clicked`, `*_sorted` in `columns.rs`); the
  sort menus stay where a phone has them.

**Clients:**

- Desktop: a right click on the column heads opens a checklist. Look gets a Columns sub-page
  to reorder them and go back to the defaults.
- Terminal: the same sub-page in `crates/cli/src/settings_view.rs`, and its song lines draw the chosen
  columns as far as the width allows.
- Android: the same setting chooses what the line under a song's title shows
  (`row_details`), two details at most. An Android window wide enough for a table draws the desktop's
  table.

### Tests

- `columns_for` leaves out the page's own column on album, artist and playlist pages.
- `column_shares` sums to the free width for any chosen set.
- A table test of `cell` for each column, including songs with missing fields.
- `row_details` gives at most two details and skips the page's own column.
- Desktop: a snapshot test of a table with a changed set. Terminal:
  TestBackend screens.

## Checks for each batch

- Each commit: `tools/check.sh`.
- Once per batch, before pushing: `tools/check.sh land`, and the `--only` sections each part touches.

## Open questions

Step 0 of part 1 answers this; none needs the owner:

- How long the "Never played" template's `random` sort takes on a large library (the dev library's 42
  songs show no cost).
