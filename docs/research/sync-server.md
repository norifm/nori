# Sync server: pairing, profile sync, remote control and jams

Internal planning note, not published. Written 2026-11-24 against `master` at `9c658784`, and revised
2026-12-09 after a second review (GPT Sol) and the owner's answers to it. It records the owner's
decisions and the research behind them. Parts marked **To test** depend on a check that has not run yet.
Part of it is built on the `sync-server` branch (PR #175): see [Status](#status).

## What this replaces

Remote control away from home and jams of a server profile go through a relay in the owner's octo-fiesta
fork (`noriRemote.*`, crates/core/src/remote.rs). Profiles without a server (YouTube Music, SoundCloud)
pair by code and work on the local network only (crates/remote/src/lan). Each device signs in to every
account by itself.

The sync server replaces the relay for every kind of profile. With it comes pairing for all devices and
profile sync between them.

## Goals

- Remote control works on every profile, away from home, with no modified server.
- Jams work with an unmodified Navidrome and an unmodified octo-fiesta, and on any OpenSubsonic server
  they fall back from one way to the next, so they practically always work. Never worse than the relay.
- The server reads nothing: every message is encrypted between devices.
- The server carries information only, never music.
- The public server stays free or close to free to run.

## Terms

| Term | Meaning |
|---|---|
| Sync server | The relay this note plans. One public instance run by nori, or a custom one |
| Group | The devices one person paired |
| Group key | The key all devices of a group hold. The server never has it |
| Group room | Where a group's devices meet on the server, named by a one-way fingerprint of the group key |
| Meeting room | A one-time room, open for about five minutes, that lets a new device into a group |
| Jam room | Where a jam's host and guests meet, with its key in the invite link after `#` |
| Kept copy | The group's profiles, encrypted with the group key, stored on the server if the group asked |

## Decisions

| Topic | Decision |
|---|---|
| Who runs it | nori runs one public server, the default, which settings can turn off or replace |
| Where a custom one runs | Cloudflare, or one container on the user's machine |
| What "my devices" means | Devices paired on purpose, by code or picked from the nearby list. No automatic discovery by account |
| How a pairing is confirmed | On both devices, with three music words made from both devices' keys |
| What pairing covers | Every profile |
| What syncs | Profiles with their sign-ins and plugins, not settings, local files profiles or downloads |
| Per profile | **Sync this profile** in the profile's Advanced settings, on by default |
| Removing a profile | Removes it on every paired device |
| Two changes to one profile | Like git: a change that builds on the latest applies; a real conflict keeps the newer and offers the other |
| Sign-ins that must not be copied | The plugin says so, the sign-in never leaves its device, and the other device signs in to the same account |
| Losing a device | **Reset pairing** leaves the group, with no remote removal and no key per device |
| Kept copy | Encrypted, the user's choice at the first pairing, with a switch beside the sync server setting |
| When a device is reachable | While nori runs: open, or playing in the background |
| Local network | Paired devices talk directly, and pair there without the server |
| The octo-fiesta relay | Removed from nori in the release that ships the sync server. Nothing fork-only replaces it |
| Who controls a jam | The host, whose key is in the invite; guests trust only what it signs |
| Jam music | Each guest gets it from the first way that works (see the order below), never through the sync server |
| Jam on Navidrome | One playlist and one share per jam, with guests getting the original file |
| Guest who cannot get the music | Requests only, with the reason; the host is told why |
| Finding a jam | Its link or QR code, or the nearby list when the host turned **Show to people nearby** on |
| Web client | A full paired member, trusted like any other; profiles a browser cannot play show as Unavailable |
| After the first stable release | Streaming from the host's device to a remote guest (P2P), and **Continue where you left off** |

## The sync server

It keeps rooms. A room holds the connections of its members and passes each message from one member to
the others. It answers time requests, so a jam's listeners share one clock. It serves the jam invite
page. It stores a group's kept copy when that group asked for one. It does nothing else.

It sees a member's network address while that member is connected, room names, how many members a room
has and when messages pass. It never sees names, songs, queues or sign-ins. It keeps no logs and stores
no network addresses. It counts connections and messages, so that the limits are seen coming.

### Limits

These keep it free to run and keep music off it.

- A message is at most about 64 KB.
- Messages and bytes per connection per minute are capped.
- A room holds at most about 20 members.
- A room with no member closes after a few minutes. A kept copy is deleted after some weeks without use.
- New rooms per network address per hour are capped, generously: a carrier or a campus puts thousands
  of people behind one address. The caps per room and per connection do the real work.

### One implementation, two shells

The room logic is one platform-free Rust crate: members, passing messages, the clock, the limits. It
reaches its platform through a small interface: connections, timers, the clock and a small store.

A Cloudflare room is unloaded from memory while idle, which is why an idle room costs nothing. So the
room logic keeps nothing in memory between messages: what it needs travels with each connection. A room
that never sleeps costs about 30 times more.

| Shell | Rooms | Store |
|---|---|---|
| Cloudflare | One Durable Object per room, with hibernating WebSockets | The object's own storage |
| Self-hosted | One process holding every room in memory | A file |

Checked on 2026-11-24 with a prototype run locally: the Cloudflare shell can be Rust (`worker` 0.9.0).
Hibernating connections, data kept with a connection, the automatic ping answer, alarms and storage
all exist there. The prototype is 162 KB of WebAssembly. A room that was unloaded carried on with its
members when the next message came.

### The protocol stays quiet

Cloudflare bills every incoming message and every connection. So nothing is sent on a timer: no
application heartbeat and no position updates. A watching device works out the position from the clock.
Keep-alives are WebSocket pings, which Cloudflare answers without waking the room and without charge.
A browser cannot send those, so the web client sends a short text message, which may count as a request.
Cloudflare closes connections when it updates its runtime, so clients reconnect quietly, after a random
short wait.

### Price to run

One paired user costs about 20 connections and a few hundred small messages a day. The path the owner
agreed to:

| Stage | Runs on | Cost |
|---|---|---|
| Start | Cloudflare free plan | $0, up to about 3,000 daily users by estimate |
| First day the free limit is hit | Cloudflare paid plan | $5 to $10 a month |
| Bill above about $20 a month | A rented server with the self-hosted shell | About $5 a month |

At the free limit the server refuses everything until midnight UTC. Clients treat a refusal as a normal
state: devices on one network keep working.

**To test:** whether Cloudflare counts 20 incoming messages as one request against the free daily limit
too. Its documents say so only for billing. If it does not, the free plan covers a few hundred devices.

**Tested (2026-12):** an idle connection stayed open for more than 29 minutes. Protocol pings are free and
leave the room asleep. The web client's text keep-alive gets its answer from `setWebSocketAutoResponse`,
which also leaves the room asleep. At the free daily limit Cloudflare shows its own 1027 page before the
Worker runs, so the server never sends `daily_limit`. Native clients read a 1027 answer as the daily
limit. The browser cannot see why a WebSocket failed, so the web client shows it as a server it can't reach.

## Pairing

The code holds nothing secret. A photographed or forwarded code lets nobody into the group, and it
cannot pull the new device into someone else's group either, because both devices confirm.

1. The new device makes a one-time lock and key, picks a random meeting room and waits there. It shows a
   code: the server's address, the room's name, its lock and its name.
2. A device that has the user's profiles scans the code, takes it as a pasted link, or picks the device
   from the nearby list.
3. The two devices exchange one-time public keys in the meeting room. Both screens show three words made
   from both keys and the meeting, so a device in the middle cannot show the same words.
4. The device with the profiles asks: "Give 'MacBook' your sign-ins for 3 profiles? *jazz · cello ·
   tempo*". The new device asks: "Join Pixel 8's devices? *jazz · cello · tempo*". Nothing moves until
   both say yes.
5. The group key goes sealed to the new device. It opens it, leaves the meeting room and joins the group
   room.
6. The device that confirmed shows one notice; the group's other devices show "New device paired".

The words come from a list of about 512 short music words: genres, instruments, tempo and dynamics
terms. Single words, English on every client, no two of them a letter or two apart (a test checks the
list). The words are checked within the code's five minutes, so an attacker gets one guess, not many.

With the sync server off or unreachable, two devices on one network still pair through the nearby list.
The same messages go directly between them over the local network, the way remote control talks there.
They then control each other on that network; sync and remote control away from it need the server.

The first pairing creates the group key on the device that has the profiles. It also asks whether to keep
an encrypted copy on the server, and says that nobody running the server can read it.

A code that nobody scanned within about five minutes is dead. The code carries the server's address, so
all devices of a group use one server.

The code reaches the other device in one of three ways:

| Way | How | Check |
|---|---|---|
| Camera | The device with profiles scans the QR code | The three words on both screens |
| Link | The user pastes the link, for devices without a camera | The three words on both screens |
| Local network | The pairing screen lists nori devices waiting to pair, by name | The three words on both screens |

The nearby list announces only a waiting device's name, with nothing derived from an account or a
password: a hash of one could be tested against guesses by anyone on a public network. A device
announces itself only while its own pairing screen is open, and the list shows only inside the pairing
screen. So no device is ever prompted by another: nothing can be sent to a device whose user did not
open pairing.

When the new device already belongs to a group, it leaves that group. The confirmation says so:
"MacBook will stop syncing with its 1 other device."

Settings list the group's devices with when each was last seen. With one shared key a device names
itself, so the list informs and does not prove.

A backup does not hold the pairing. After a restore, nori says that pairing was not restored and offers
**Pair a device**.

**Reset pairing** makes a new group key on that device. A confirmation says that the other devices keep
their data and only stop syncing with this one. The user then pairs again the devices they still have.
A lost device keeps the sign-ins it had: the screen says to change those passwords.

The research suggests a key per device, so that a lost device could be removed without pairing the rest
again. The owner chose one shared key for its simplicity, again after the second review: a stolen phone
is out of scope. The server holds nothing it could read, and storing anything there stays optional.

## Profile sync

Paired devices hold the same profiles. Each device keeps its own choice of which profile is open.

A synced profile has an identity of its own, apart from the profile's id on each device. Downloads,
history and the saved queue stay with the device's own profile.

- **What travels:** a profile's kind, name, address, sign-in, advanced options and sources, and which
  plugins it needs. A client certificate stays on its device.
- **Plugins a profile needs** show as a list with one **Install for all**. A repo the device has not
  added is named in the list ("from github.com/someone · new source"); installing adds it.
- **Sync this profile, off:** the profile lives on that device only. The other devices drop it.
- **A profile a device cannot play** is listed grayed as Unavailable (a plugin's profile in a browser).
  Every paired device gets the same profiles: there is no exception for a browser.
- **A server address changed on another device** drops this device's client certificate for that
  profile, and the profile asks once to pick it again.

### Merging

It works like git, per profile. Every change names the version it was based on.

- A change based on the latest version applies.
- Two changes based on the same version are a conflict. The newer one is kept, so sync never waits, and
  the other is kept beside it. "Your devices" says: "'Home' was changed on Pixel 8 and MacBook. Kept
  MacBook's." with **Use Pixel 8's**.
- Removed: a removal marker stays, so the profile does not come back from another device. A removal
  wins over an edit made without knowing of it. Then "Your devices" says: "'Home' was edited on Pixel 8
  after you removed it." with **Restore**.
- The whole profile is one value: address, user and sign-in change together, never field by field.
- Added on two devices while apart: both are kept.
- The first sync after pairing is a union of both lists. Two profiles are one when their kind, server
  address and user match, or their plugin's account identifier. When nori cannot tell (a home address on
  one device, a public one on the other), it shows both and offers **Merge**.
- A device keeps, unchanged, what it does not understand in a profile from a newer version of nori. When
  two devices cannot talk, each says which one needs an update.

Order comes from what each change was based on, never from a device's clock. Removing a profile asks
first, and says that it is removed from every paired device.

### Sign-ins that must not be copied

A provider plugin states how its sign-in behaves: it can be copied, or each device must sign in itself.
YouTube Music is the second kind. Its sign-in is a browser session that YouTube keeps replacing, and one
session used from several devices looks like a stolen one.

Such a profile syncs without the sign-in, which never leaves its device, the kept copy included. The
account's identifier and name do travel. The other device plays the profile without an account and shows
**Sign in** to that account. Only the same account is accepted there; another is signed out again, and
nori names the account it expected. The plugin gives a stable account identifier for that check, not
the display name.

**To test:** whether the SoundCloud plugin's sign-in survives being used from two devices. The
official SoundCloud sign-in does not, but the plugin uses the website's token.

### The kept copy

With no kept copy, a device catches up only when another device of the group runs nori at the same
time. With one, it catches up whenever it connects. The copy is the group's latest profiles, encrypted
with the group key, which never reaches the server: nobody running it can read the copy. The choice
belongs to the whole group and syncs like a profile.

- **Saving:** a save names the version of the copy it replaces. The server refuses one that names an
  older version; the device then merges with the newer copy and saves again. Two devices saving at once
  lose nothing.
- **Off:** turning it off deletes the copy and leaves a small marker in the room, so a device that was
  away does not save a new one.
- **Size:** one profile is well under 1 KB, so the server's frame limit holds dozens. Removal markers
  older than 90 days are dropped (a copy unused for 8 weeks is deleted anyway, so nothing older can bring
  a profile back). A copy still over the limit is not saved, the device says why, and live sync goes on.
  A copy is never split.

## Remote control

A device's player shows the group's other devices and plays on one of them, as today. The protocol is
the existing one (crates/remote/src/wire.rs), sealed with the group key. The group room carries it, or
two devices on one network exchange it directly.

- **Reachable:** while nori is open or playing. A phone paused in the background lets go after 15
  minutes and connects again when nori is opened or plays. A computer stays reachable while nori runs.
- **Keep-alive:** on a phone, it rides on the wake-ups the audio already causes. It never wakes the
  phone by itself.
- **A profile without its sign-in** on the receiving device plays without an account.
- **A profile that does not sync** is not offered for remote control. Local files profiles are among
  them.

## Jams

### Starting and joining

**Start a jam** opens a sheet with the jam's settings:

| Setting | Default | Shown |
|---|---|---|
| **Who can join**: **Anyone with the link** or **Ask me first** | Anyone with the link | Always |
| **Let guests listen along** | On | Always |
| **Show to people nearby** | Off | Always |
| **Allow remote songs** | Off | When the server is octo-fiesta |

The sheet says that guests stream from the host's server, at original quality, through a link that
works while the jam runs. Each setting stays changeable during the jam. **Start a jam** is grayed out,
with the reason, on a profile where no guest could get anything.

A guest joins in one of three ways:

- **The invite**, a link and a QR code to a page the sync server serves. The jam's key and the host's
  public key are after `#`, which a browser never sends. On the public server the link opens nori
  directly (Android App Links on `sync.norifm.com`, listing the signing fingerprint of each Android
  build, F-Droid's too). On a custom one the page has an **Open in nori** button.
- **Join a Jam…**, in every client: scan the code or paste the link.
- **Nearby**: with **Show to people nearby** on, the host announces the jam's name on the local network
  while it runs, and "Join a Jam…" lists it at the top for one tap.

### Who decides

The invite carries the host's public key. The host's device is the jam's authority: every action goes
to it, it checks the member's role, and it sends the result signed. Guests ignore what the host did not
sign, so a guest cannot act as the host.

| Can do | Guest | Admin | Host |
|---|---|---|---|
| Ask for a song | Yes | Yes, straight into the queue | Yes |
| Accept or refuse requests | | Yes | Yes |
| Let someone in under **Ask me first** | | Yes | Yes |
| Make someone admin or guest | | | Yes |
| Remove someone | | | Yes |

### The host stays connected

While the host plays, its keep-alives ride on the audio's wake-ups. While it hosts and is paused in the
background, it sends a keep-alive about once a minute, for at most 15 minutes, and guests see "Paused
by <host>". Nothing extra runs while not hosting. When the host is gone (closed nori, 15 minutes
paused, no connection) for 5 minutes, the jam ends for everyone, and its share is deleted or expires.

### A guest reads through the host

A guest's profile plays from the host's provider, as a LAN jam's guest does today (`HostedProvider`,
docs/research/jam-host-stream.md). Its searches and pages are requests the host's device answers. Over
the sync server they are jam messages. With **Allow remote songs** off, the host leaves provider songs
out of its answers.

### Where a guest's music comes from

Only standard servers, nothing fork-only. For each song a guest takes the first way that works:

| Order | Way | Works when |
|---|---|---|
| 1 | The host's device streams it (`HostedProvider`) | The guest is on the host's network. Any source, local files included |
| 2 | The guest's own account | The guest has an account on the host's server |
| 3 | A public address from the jam's share | Navidrome, also behind octo-fiesta: sharing on, the server reachable by the guest |
| 4 | The address the host sends, or the song's id looked up with the guest's plugin | A plugin's song, as the plugin declares (table below) |
| 5 | Nothing: requests only, with the reason | Always |

A guest can reach the sync server and still have no route to the music server. For example, if
the host uses a Tailscale address, the guest needs access to that address to use a Navidrome
share. The share lets the guest play without an account. It cannot give the guest a VPN route.

Keep the direct connection to the host on the local network. It lets a visitor listen even when
only the host has VPN access. Away from the host, a guest who cannot reach a stream can still
join the jam and request songs. The same rules apply to a self-hosted sync server.

- The first guest who cannot play tells the host's device, and the host sees "Guests can't reach your
  server" with the likely cause (a home-only address, sharing off).
- When the host's server address is a home-only one, the start sheet says so.
- A song that fails for a listening guest is skipped quietly for that guest, who stays in step; the
  queue marks it unavailable for them.
- In a profile group, songs guests cannot get are grayed out in their search and queue.
- After the first stable release, streaming from the host's device to a remote guest (P2P) comes in
  before requests only. See [After the first stable release](#after-the-first-stable-release).

A plugin states which of the two plugin rows it is. A guest installs a plugin only from the default
repo or one they added, never from an address the host names. Joining says that the plugin is installed
for the jam, and it stays installed afterwards. A guest who cannot get the music still joins, sees
the queue and asks for songs. A sheet says why they cannot listen when they try.

Checked on 2026-11-24 from two networks in one country:

| Plugin | An address fetched elsewhere | So |
|---|---|---|
| YouTube Music | Works for 6 hours | The host sends the address, and the guest's plugin is the fallback |
| SoundCloud | Dies after about 5 minutes | The guest looks the song up with the plugin |

A YouTube address names the network address of the device that asked for it, but YouTube did not enforce
that. It could start to without warning. Another country is untested.

### A jam on Navidrome

1. The host's app makes a playlist named `nori-jam-<hash>` and one share of it. nori hides playlists
   with that name.
2. The host keeps the current song and the next song on the playlist. The share follows the playlist.
3. The host matches each link by the song ID that Navidrome puts in it.
   It sends the address and cover to guests with the queue index. The same song can appear twice.
4. The share expires 30 minutes ahead. The host extends it while the jam runs, only on the wake-ups the
   audio already causes. A host that crashed leaves it open for at most those 30 minutes. A removed
   guest keeps what it already loaded, as with any link.
5. A provider song being prepared shows as preparing in the queue, for the host and the guests.
6. When the jam ends, the host's app deletes the share and the playlist. A playlist left behind by an
   app that died is deleted when nori next starts.

Details the research found:

- A share names the address Navidrome believes it has, which can be an internal one. The host builds
  each address from its own profile's address and the share's path.
- `getAlbumInfo2` gives public cover addresses. Guests fetch covers from the server. For a song with no
  such address, the host sends a small picture through the jam.
- Guests get the original file. The standard `createShare` call cannot ask for another quality.
- Navidrome before 0.63.0 has sharing off unless the admin turned it on. The host is told to turn it on
  to host jams.
- Deleting a share lets a running stream finish and refuses new requests.

### Playing a shared song

A guest plays a shared song as nori plays any stream, starting where it needs to. When the host's server
is octo-fiesta, the guest fetches each song whole from the start. Asked for the middle of such a file,
octo-fiesta sends the middle labeled as the whole. That was checked on the original and on the fork.

### A guest in a browser

A browser lets the web client fetch a shared song and its cover from Navidrome. It hides the header
that says which part of the file came back. The web client needs that header for any start past the
beginning, which joining mid-song is. So for a share address the web client takes the start to be the
byte it asked for. Navidrome exposing that header would be a one-line change to offer upstream.

### Provider songs

When the host accepts a provider song, the app adds it to the jam playlist with its `ext-` id. The
original octo-fiesta then downloads it into the library, in either of its storage modes, waits for the
scan and adds the library song. The song is ready before its turn. When that fails, guests skip the
song.

Checked on 2026-11-24 with real YouTube Music songs, on the original octo-fiesta (`fe01a58`) and on the
fork, with Navidrome 0.64.2. A provider server for the test is at `/Users/pilif/projects/octo-ytmusic`.

| What | Result |
|---|---|
| Accepts that worked | 26 of 26 |
| Time for one accept | 2 to 5 s, or about 30 s within 30 s of the one before |
| The share after an accept | Lists the song at once |
| A guest's stream from Navidrome | Whole file, and parts of it, without an account |
| The end of the jam | A running stream finishes, a new request gets 404 |

Rules the check gives:

- The call that adds a provider song can take long. The app allows 150 s for it. octo-fiesta starts at
  most one library scan per 30 s, and the call waits for the scan.
- Error 70 means the song arrived but the scan was missed. That happens when another scan is running
  inside those 30 s. The app tries once more after about 35 s. A second failure makes guests skip the song.
- Error 10 means the provider failed. Guests skip the song, and the host is told.
- octo-fiesta's library scan must be on, which is its default.
- With octo-fiesta set to download whole albums, accepting one song downloads its album.

### The clock

The sync server answers time requests. Each listener measures its distance to that clock when it joins
and again every few minutes.

## Moving from the relay

One release ships everything in this note but the last section, profile sync included, and removes the
relay from nori at once. Nothing fork-only replaces it: jams use only the ways a standard server offers.
The release waits until a checklist passes on every client: pairing, remote control, jams over each way
a guest gets music, and the notice after updating.

After the update the device list says once that devices pair by code, once per device. On an
octo-fiesta server that still has the relay, it adds that nori no longer uses it and that octo-fiesta
can be updated. The fork drops its relay in a release of its own. Old and new versions of nori do not
control each other.

## After the first stable release

Planned, not built for the first stable release:

- **Streaming from the host's device to a remote guest (P2P).** WebRTC, with the sync server only
  introducing the two devices and no relay for audio. It comes in before requests only, for a host
  whose server a guest cannot reach (home-only, a VPN, gonic or LMS, local files). Guests fetch whole
  songs ahead, so the host wakes once per song. It needs a STUN server (a public one, or the Docker
  shell's own), it shows each side's network address to the other, and it fails behind some carriers'
  NAT, where requests only stays.
- **Continue where you left off.** On a Navidrome or OpenSubsonic profile nori saves the queue to the
  server (`savePlayQueue`) when playback pauses, the app leaves the screen or the song changes, never on
  a timer. On a plugin's profile the last queue (the 500 songs around the current one) travels with
  the profile through sync. Opening nori where a newer queue came from elsewhere offers "Continue from
  MacBook · 2 min ago" (the server names the app that saved it); it never switches by itself. A switch,
  **Save the queue for other devices**, is on by default. The server keeps one queue per user, so the
  most recent player wins, as in other Subsonic apps; the same song twice is resumed by position.

## To test before building

| Check | Decides | Result |
|---|---|---|
| The SoundCloud sign-in on two devices | Whether it can be copied | Needs the owner's account |
| The 20-to-1 rule on Cloudflare's free daily limit | The free plan's size | Open |
| Cloudflare's idle time before it closes a connection | The keep-alive interval | Over 29 minutes |
| Whether Cloudflare's hard daily limit refuses before the server can send `daily_limit` | How a client tells a full server from a broken one | It does: 1027 page, read by native clients |

The steps are in `checks.md` (see Research).

## Status

On the `sync-server` branch (PR #175), rebased onto `master` on 2026-12-09:

| Built | Still to do |
|---|---|
| The server (norifm/nori-sync, live at `sync.norifm.com`): versioned kept copy, its off marker, App Links | Swift build of the iPod client (Docker) |
| Pairing confirmed on both devices, music words, the nearby list by name, pairing without the server | A native read of the Spanish and Polish words |
| Git-like merge, conflict notices, a removal's Restore | |
| Jams over the sync server: the sealed room, the host's key and signatures, admins, Ask me first | |
| Device checks on the sync server: `nori-cli --sync` jam peers, `web/check/jam.mjs` | |
| The guest's music in order: host's door, own account, the Navidrome share, plugins, requests only | |
| Start-a-jam sheet, Join a Jam, nearby jams, App Links, the notice for octo-fiesta's relay | |

## Open points

- Which of a plugin's own settings belong to a profile and sync with it.
- Two changes to offer the original octo-fiesta, neither required. One answers requests for part of a
  file correctly on forwarded addresses. The other resolves `ext-` ids in `createShare`.

## Research

Three reports from 2026-11-24 are kept outside the repository, at
`/Users/pilif/tmp/nori-sync-research/`.
`checks.md` holds the checks run for this note and the steps for the three that need an account.
`sync-server-research.md` compares the design with Signal, WhatsApp, Spotify Connect, Syncthing and
others, with sources. `octo-fiesta-remote-songs.md` traces provider songs in octo-fiesta and records the
share-link checks run against Navidrome 0.64.2.

The second round, 2026-12-08:

- A review of this note and the branch by GPT Sol found the one-sided pairing check, the password-derived
  nearby tag, the kept copy's lost saves, a guest able to act as the host, a share left open for hours
  after a crash, and the clock deciding merges. Each is answered above.
- Other apps compared again: every mainstream app finds your devices through the account (Spotify,
  Jellyfin, Plex), and groups are found through the server, the same Wi-Fi or a QR code. The owner kept
  pairing by code: once per device, and nothing to find by account.
- Checked on Navidrome 0.64.2 with a second, non-admin user: another user's public playlist and its
  comment are visible, a private one is not, and neither can be edited. Chat is not implemented.
  Navidrome's plugins cannot answer requests from apps, so a plugin cannot give guests a key or a stream.
