# Pairing and profile sync

`nori-sync` (`crates/sync`) pairs a person's devices into a group and keeps their profiles the same on
each of them. The devices of a group share one key. They talk through rooms on a sync server, and they
seal every message with the key, so the server passes on what it cannot read. The crate does no I/O: a
client hands it the platform's WebSockets and gives back what they hear. A device that never paired and was
given no [auth key](#a-server-with-an-auth-key), or has sync off, loads nothing, holds no key, and runs no thread, socket or timer.

The plan behind it, with the owner's decisions, is `docs/research/sync-server.md`.

## The parts

| File | What it holds |
|---|---|
| `room.rs` | The server as the crate sees it: the `Relay` trait, what the server says (`Heard`), refusals |
| `wire.rs` | The protocol's frames, close codes and room addresses, version 3 |
| `link.rs` | A `Relay` to a real server over the platform's WebSockets (`Link`, `Sockets`) |
| `syncing.rs` | A device's life with its server, the API every client calls (`Syncing`, `SyncClient`) |
| `presence.rs` | When a device holds its connection, and how its keep-alives go |
| `hub.rs` | A sync server in memory, for tests (the `testing` feature) |
| `keys.rs` | The group key, the room name, sealing, a new device's one-time lock |
| `words.rs` | The three words both screens show while pairing |
| `nearby.rs` | The announcements of a device waiting nearby and of a jam shown nearby, the platform's mDNS (`Nearby`), and the pairing doors |
| `pairing.rs` | The code, the new device's side (`Joining`), the other device's side (`Admitting`) |
| `short.rs` | The short code to type: its room, the key both devices agree on from it, and the link handed over under that key (`Showing`, `Seeking`) |
| `group.rs` | The group as a device keeps it, and where it is kept |
| `parting.rs` | What a device that left a group still has to tell it (`Parting`) |
| `auth.rs` | The auth keys of private servers, as a device keeps them |
| `home.rs` | How a device with an auth key finds its owner's group (`Home`) |
| `session.rs` | A paired device in its group's room (`Session`) |
| `jam.rs` | A jam's room: its key, its host's signing key, sealing and signing (`JamSeal`); a guest's key (`JamGuest`) and lock (`GuestLock`); the key its state is sealed with (`JamEpoch`) |
| `profile.rs` | A profile as it travels, and whose sign-in goes where |
| `book.rs` | The merge: sync identities, each profile's versions, conflicts, removal markers |

The core re-exports the crate as `nori_core::sync`. `Kinds::sync_here` gives a client its `Here`: the
profiles it plays, the kinds whose sign-in may be copied, and its installed plugins.

## The server contract

A `Relay` is one server. Every call returns at once, and the answers come back as `Heard`, in order. The
whole contract with the server is `PROTOCOL.md` in the server's project (`nori-sync`, its own
repository). `wire.rs` encodes it, and its tests pin the bytes.

- A room is named by 43 base64url characters. Whoever knows the name may join.
- A member gets a number when it joins, and hears who is there, who arrives and who leaves.
- A message goes to every other member or to one, and arrives unchanged with the sender's number. The
  relay has no message history. Clients still check for replay inside the encrypted channel.
- A meeting room holds two members, admits six joins over its life and closes after about five minutes. A group room may hold one kept
  copy. A save (`swap_copy`) names what it replaces: the copy by its SHA-256, nothing, or the off
  marker. The server refuses a save naming another copy than the one stored (`Heard::CopyChanged`).
  Turning the copy off (`copy_off`) deletes it and leaves the off marker, which refuses every save
  (`Heard::CopyOff`) until one names the marker and turns the copy on again. The first save sets a write
  secret that later requests present.
- The server answers time requests, in the room they were asked in.
- Any request can be refused (`Refusal`): a limit, the daily wall, the protocol version, a wrong write
  secret, a server down, a bug. A refusal is a normal state: the session reports it and goes
  on.

## The connection

`Link` is the `Relay` for a real server. Each room is one WebSocket, which the platform opens, reads and
writes through `Sockets`. Android uses OkHttp, the web worker the browser's WebSocket, and the desktop,
the terminal and the iPhone `nori-http`'s `WebSockets`.

Use HTTPS for a public relay. HTTP is available for local addresses, including private and shared
IPv4 ranges, local IPv6 addresses and names such as `nas.local`. Even with encrypted payloads, a
cleartext connection exposes the room name and the write secret for a kept copy. Use TLS on a
network you do not trust. A path prefix works. Credentials, queries and fragments are rejected.

- A connection has 15 seconds to deliver its welcome. Initial requests wait for that first welcome,
  up to 128 requests or 4 MiB. A reconnect drops stale commands and exchanges current state again.
  Time requests are stamped on send so the client can measure the round trip.
- A connection that drops comes back after a random wait of 1 to 5 s. The wait doubles while connecting
  fails, up to a minute on a computer and on a phone in use. On a phone in the background, and after a
  refusal, it grows up to 5 minutes. A welcome starts the waits again. Its members are told as having left.
  A connection that held for 30 seconds gets one earlier try first, after 100 to 600 ms: it was lost
  to its route or to a server restart. A server that welcomes and drops every time never gets it.
  A group with 16 or more connected devices uses the usual 1 to 5 seconds even after a healthy
  connection. Each device introduces itself to every other device. To spread the same burst
  when several apps start together, a device that saw at least 15 others in the last day waits
  between 100 ms and 5 seconds to reopen the group. Devices divide the window by member number
  after a drop or by recent device ID on startup. Each picks a random time in its share. No
  extra coordination message is needed. The client shows Connecting during that wait.
  A user command can still connect immediately. Pairing and jams skip this startup delay.
- A refusal waits with the time to try again, and a client shows it as `SyncState::Refused`. The daily
  wall waits until midnight UTC plus up to 30 minutes, too many rooms a minute, the rest the growing
  wait. Cloudflare's own page for a Worker past its daily requests (error 1027) counts as the daily wall
  too: `Ended::Status` carries the start of the refused upgrade's body. A browser cannot read that body,
  so the web client waits it out as a drop. A drop shows as `SyncState::Offline`. A version the
  server does not speak, a frame this version cannot read, and `bad_request` stop the room until it is
  joined again.
- A meeting room's end (`room_closed`) is `Heard::Closed`.
- A keep-alive goes out after 50 seconds of silence, or after 100 seconds with only outgoing
  traffic. If the socket has not answered within 12 seconds, the next keep-alive wake closes it
  and starts normal recovery. A network change (Android's callback, the iPhone's reachability, a browser's `online` event, a computer's address list
  through `nori-host`'s `netwatch`, which also covers waking from sleep onto the network) ends
  a transport backoff early and probes apparently open sockets on active devices. So does opening
  the app on a phone (`Syncing::foreground`), whose connection may have died in a pocket. Neither
  overrides a server refusal.
- A profile edit probes the connection only when a peer is present or the group keeps a copy.
  A kept-copy change or unpair request probes immediately. A press for another device
  (`Syncing::acted`) ends a transport backoff at once. The command goes first on an open connection.
  A matching reply within 100 ms saves a separate probe. Otherwise the probe uses the remaining
  time in the original deadline. Neither unrelated traffic nor another press extends that deadline.
  The probe's deadline has a timer of its own, also on a phone whose keep-alives ride on the audio.
  Edits share a single probe. Its timeout starts at twice the connection setup time, then
  tracks four round trips, bounded between 750 ms and 6 seconds. If the probe expires,
  the first retry waits 25 to 125 ms. Further failures use the normal backoff.
  A pong only proves the route works. A removal still waits for the relay's committed handoff.

`Syncing` runs a device's life with the link. It starts when the device is paired and sync is on, or a
pairing starts. It then makes its executor and one task, which sleeps until the next thing due: a
reconnect, a keep-alive, letting go. Sockets' frames are handled on the thread that reads them, under
one lock, in order. What sync brings is kept in the settings at once, so a second change never starts
from a list the client has not saved yet. `ProfilesSynced` tells the client which profiles went and
whether the one in use changed. Profile changes made here reach it through `Settings::watch_profiles`,
however the client saved them. Each client gives sync the same `Settings` its session uses. A second
handle over the database keeps its own copy and writes it back over sync's changes.

### When a device is connected

| Device | Connected | Keep-alive |
|---|---|---|
| A computer (desktop, terminal, web) | While nori runs | A timer of its own |
| A phone (Android, iPhone), in the foreground | Yes | A timer of its own |
| A phone playing in the background | Yes | When the audio wakes the device (`Syncing::woke`) |
| A phone paused in the background | 15 minutes, or until the connection drops | None |

So nothing of sync's ticks while music plays with the screen off. The engine calls `woke` at each of its
wakes, which the audio already causes. It sends a ping only when one is due. A phone that let go
(`SyncState::Resting`) connects again when nori is opened or plays. If Android freezes a paused
app, the 15-minute timer can run late. A frozen app sends no keep-alives and can close the socket
only when the OS lets it run again.

A device that sleeps or loses its network closes nothing. The self-hosted relay pings a silent one after
100 seconds in a jam and after five minutes in a group, and drops it without an answer. A paused phone
is woken by that at most twice before it lets go. Cloudflare can keep such a connection open, so a
paired device may still be listed after it went to sleep, and a jam's guests check for themselves
([Presence](#presence)).

## The keys

| Purpose | Primitive | Crate |
|---|---|---|
| The group key | 256 random bits | `getrandom` |
| The group room's name | HKDF-SHA256 of the key | `hkdf`, `sha2` |
| What the group's devices say, its parts, and the kept copy or note of departures | XChaCha20-Poly1305 under a key from HKDF | `chacha20poly1305` |
| The kept copy's write secret | HKDF-SHA256 of the key | `hkdf` |
| The room and write secret of the note of departures | HKDF-SHA256 of the key | `hkdf` |
| The group key sent to a new device | HPKE (RFC 9180): X25519, HKDF-SHA256, ChaCha20-Poly1305 | `hpke`, `x25519-dalek` |
| The commitment and the three words | SHA-256 of their parts, each after its length | `sha2` |
| The kept copy's name on the server | SHA-256 of the sealed copy | `sha2` |
| An auth key's pass, and its home room's name, seal and write secret | HKDF-SHA256 of the key | `hkdf` |
| A short code's room | SHA-256 of its first four characters | `sha2` |
| The key two devices agree on from a short code | SPAKE2 over Ed25519, each side's proof HKDF-SHA256 of it, compared in constant time | `spake2`, `hkdf`, `subtle` |
| The pairing link handed over for a short code | XChaCha20-Poly1305 under a key from HKDF | `chacha20poly1305` |

Each use of the key gets its own derived key. A seal opens only as what it was sealed as: a message does
not open as a kept copy. The HPKE context names the meeting room and the lock, so a sealed key opens
only in the meeting it was sent to.

The words come from `words.txt`: 512 short music words (genres, instruments, tempo and dynamics terms).
No two are within two letters' change of each other. Three words are 27 bits, made from both devices'
one-time keys and names, the meeting and the new device's nonce. That needs no slow hash: the device
with the profiles commits to its key before it hears the nonce, so neither device, nor a server in the
middle, can search for keys that read as the same words. An attacker gets one guess. The words are
English on every client, so two screens in different languages still compare.

## Pairing

The code includes the device name and meeting address. Anyone who sees it can try to join.
Compare all three words on both screens before accepting. A different set of words means cancel
and start again. Each device also closes its pairing attempt after five minutes on its own
monotonic clock, even if the relay stops responding.

Either device can show or take the code, even before adding a profile. When one device has a
group, that group stays. If the scanner is
new, it sends its own offer (`Request`) after checking the meeting. The display admits it over the
same connection, with the original deadline. A device alone after a reset can also join this way.

When both devices have peers on the same relay, both screens ask **Merge**. This gives every device
in both groups access to the combined synced profiles and shared sign-ins. Cancel on either device
before both approvals to keep the groups separate. Each approval must match the words on its screen. The ordinary Join
and Pair actions cannot approve a merge. Once both approve, closing the screen only dismisses
progress. The scanner waits for the device ID it assigned to arrive in its group before reporting
success. If confirmation times out, check **Your devices** before trying again.

The scanner's group keeps its room and backup setting. The other group uses the relay's committed
handoff to deliver that room's key to each enrolled installation, including offline ones when they
reconnect. Update those clients too, since an older client cannot read a merge handoff. Fresh member
IDs prevent an earlier departure from blocking a device's return. The groups bring their current
profiles. A deletion in one group cannot erase a surviving copy in the other. The handoff carries
the moving group's deletion and merge markers, so an offline member cannot bring back a removed
profile. A surviving profile records the deletion in its history and keeps its original edit stamp
so a rename made offline still wins over an older copy. Between different relays,
pairing still moves only the device showing the code and warns about the peers it leaves.

For a new device showing the code, the exchange proceeds as follows.

1. The new device starts `Joining`. It makes a one-time lock, joins a random meeting room and asks the
   server's time. It then shows the code (`PairingView::Code`), without words.
2. The device with the profiles reads the code with `Admitting::read`: scanned, pasted, or from a
   nearby device (`Came`). It joins the meeting room and asks the server's time there. It refuses a
   code past its expiry. It also refuses a code whose new device left the room (`Gone`): the code was
   used, or its pairing stopped. Both come before any question. When a connection drops, it asks the
   time again on the next one. The question must come within 20 seconds of the code: a device that says
   nothing by then answers `Gone`, a server out of reach `Server { Unavailable }`.
3. The two exchange one-time keys in the meeting room. The device with the profiles makes a lock of its
   own and commits to its key and name (`Commit`). The new device answers with a random nonce
   (`Nonce`). The device with the profiles then reveals its key and name, sealed to the new device's
   lock (`Reveal`). Both now make the same three words.
4. The device with the profiles answers a `Confirmation` for the user. It names the new device, the
   profiles it receives and the group it leaves, shows the words, and asks about a kept copy at the
   first pairing. The new device shows `PairingView::Join`: the other device's name and the same words.
   Each user compares the words and says yes; a device that said yes waits for the other
   (`PairingView::Waiting`).
5. The new device's yes goes to the other sealed from its lock (`Accept`, `pair_join`). Only after both
   yeses does `admit` seal the group key from the revealed key to the new device's lock and send it
   (`Welcome`). The key goes with the group's devices it knows, itself among them, the new device's
   id in the group, and its profiles as they are now, when they fit in one frame; more come through
   sync. The device lists the new device at once. Its client hears `SyncEvent::NewDevice`,
   the one notice of the pairing there. It answers `Gone` when the new device left. At the first
   pairing, `admit_first` makes the group first.
6. The new device opens it (`JoinStep::Paired`). `Welcomed::join` says goodbye to its old group, if any.
   It keeps the device's profile sync and stores the new group. It takes the profiles that came with the
   key, and a profile on both devices takes the sending device's sync identity. So two devices paired
   without the server control each other on their network at once.
7. The new device joins the group room. Its proofs say that it is new while that session lasts. A
   device reports `NewDevice` for a new device it has not seen yet. So a device that reaches the room
   late reports it too. The device that sent the key lists it already. The new device reports none of
   the devices the key came with.

The code is one link, also the QR code's text:

```text
nori://pair#v=<version>&s=<server>&r=<meeting room>&l=<lock>&n=<name>&k=<p|d|t|v|b>&p=<s|a>&e=<expiry>[&g=<devices>&t=<tag>[&m=1]]
```

Version 3 identifies the binary pairing exchange. A scanner seeing a different version asks for an
update before connecting. `m=1` offers a merge on the group's relay.
`s` and `n` are base64url text. `k` says what the device is, for its icon: a phone, a computer, a
terminal or a TV. `p` says whether the device plays plugins' profiles. `e` is the server's
time in Unix ms when the code dies, five minutes after it was made. `g` and `t` come from a device in a
group: its other devices, and a tag made from that group's key and the lock. A device of the same group
reads the tag and answers `AlreadyPaired`. The tag tells nothing about the key.

Every refusal is a `PairingRefused`. The new device refuses these keys, and goes on waiting after the
first two:

- `Tampered`: changed on the way, or sealed for another meeting.
- `Spent`: a key after the one that paired it.
- `Expired`: a key after five minutes by its own clock.

The other device refuses a code that does not read (`NotACode`), one from a newer nori (`Newer`) and one
from 1.3.7 or older (`Older`). It refuses a dead code (`Expired`) and a used one (`Gone`). It also
answers `Gone` when the new device left before the key was sent. `is_pairing_code` tells a client
whether a link opened from outside the app is a pairing link. It says yes to one that pairing refuses,
so the pairing screen can say why.

### A short code to type

A TV or a terminal has no camera, and a link is long to type. So the code screen also shows a
short code beside the QR code, such as `K7M-2QX-9HD` (`PairingView::Code { short }`). The device with
the profiles takes it where it takes a link (`pair_take`), with spaces, dashes and either case. The
short code carries nothing itself: it only finds the device showing it, which hands over its link.
Pairing then goes on from the link, the three words included. On a TV and the terminal it is the
main way in.

The nine characters come from 31 letters and digits without 0, O, 1, I and L. The first four name a
meeting room on the server (`short.rs`); the last five never leave the two devices. In that room the
typing device and the showing device run SPAKE2 with the whole code as the password, and each proves
it holds the same key before anything else is said. Only then does the showing device send its link,
sealed under that key.

- The room's name comes from the first four characters alone. A name from the whole code would let
  the server try every code offline.
- SPAKE2 gives a device or a server in the middle one guess per run, and a wrong guess teaches nothing
  to try offline. The showing device throws its code away after every attempt, right or wrong, and
  shows a new one; the typing device hears `WrongCode`. After six rooms it shows no short code; the
  link and QR code go on working. So one pairing allows six guesses out of about 28.6 million.
- The server admits six joins to a meeting room over its life, so nobody can keep a room busy by
  joining it again and again.
- Both devices need the same sync server. The typing device looks on its own `syncServer`, the
  server a new code is made on. A code that finds nobody there in 15 seconds answers
  `NoDevice { server }`, naming that server. A room already holding two devices answers `Gone`.
- A short code dies with its pairing code, five minutes after it was made. The showing device leaves
  its room once a key arrives through the link, so a later typing device finds nobody.

What it does not stop: someone who reads the first four characters can join the room and keep it busy
until the showing device closes it, and pairing by the link still works then. No one outside the
project has reviewed this design or its use of SPAKE2.

This is the only pairing. Older versions paired devices one by one on the local network, without a sync
server. Those pairings are forgotten when the settings open (`remotePaired` and `remoteLanSecret` in
`app_kv`).

### A device waiting nearby

The third way a code travels is the local network (`nearby.rs`). It works only between pairing screens:

- While the new device shows its code, it announces it as an mDNS service, `_nori-pair._tcp`. The TXT
  record holds the code and nothing derived from an account or a password: a hash of one could be
  tested against guesses by anyone on the network.
- While a pairing screen is open (`pair_look`), the device looks for such services and lists every one
  by the name in its code (`nearby`).
- The user picks one, and the screen takes its code with `pair_take(link, Came::Nearby)`. Both devices
  confirm the words, as for a pasted link.

The two meet on the server while sync is on. With sync off, or when the server refuses or cannot be
reached before the meeting begins, they meet through the displaying device's pairing door instead
(`PairingDoor` in `crates/remote/src/lan/pairing.rs`). The door opens while this device offers its code
and closes when pairing ends; its port rides in the announcement, and the addresses mDNS resolved
ride in `nearby_found`. The scanning device posts pairing's messages there
(`pairing_exchange`, IPv4 only), the door answers with what the display says, and a door that no
longer answers ends the pairing (`Gone`). The scanner asks the door again each second while waiting
for the other device. The door admits anyone: pairing's messages are made to
cross a relay nobody trusts, and both users compare the words. Once paired, the two control each other
on that network; sync and remote control away from it need the server.

Nothing is announced or looked for outside a pairing screen, so no device is prompted by another. The
client hands sync its mDNS as a `Nearby` (`announce` and `browse` for each `NearbyService`); the door is
the same Rust on every client. The desktop and the terminal use mdns-sd (`nori_host::sync::computer`),
Android NsdManager (`sync/NsdNearby.kt`), and the iPhone Bonjour (`iphone/App/Core/Bonjour.swift`, over
`nori_ios_sync_on_nearby`). A browser has no local network and lists nothing.

### A server with an auth key

A self-hosted server can have an auth key (`PROTOCOL.md`, A private server). It keeps strangers off, and
it lets its owner's devices find each other with no pairing: a device given the server's address and the
key is in the group, also while the others are off.

The key names a home room on the server. Its kept copy holds the group's key, sealed with a secret made
from the auth key, so the server reads none of it. A device looks there over a connection of its own
(`home.rs`), once when it gets the key, and again when the group's key changes and once a week:

| The home room | A device in no group | A device in a group |
|---|---|---|
| Says nothing | Makes a group and names it there | Names its group there |
| Names a group | Reads that group's kept copy and joins it | Stays in its own. If the key was just typed, it joins the group named and brings its profiles |

A pairing on such a server hands the auth key over with the group key, and only between devices that
confirmed each other. A group on another server moves to this one as each of its devices gets the key.
Jam guests need no key: the server lets them into a jam that a member opened.

The keys are in `app_kv` under `syncAuth`, by server, never in a backup or a log. Unpairing forgets them,
as the device would otherwise come straight back. A lost device still has the key, so the owner changes it
on the server and the other devices first and unpairs the lost one after. The clients say so when
they ask before unpairing.

A wrong or missing key is `Refusal::AuthKey`. The last character checks the others, so
`set_auth_key` turns down a mistyped key before anything connects.

## The group on a device

`Kept` holds the group (`Group`) and the profile sync (`Book`). The app saves it as MessagePack in the database's
`app_kv` table under `syncGroup`, beside the saved profiles and their sign-ins. It has the same
protection as they do: the app's own storage on each platform.

Nori's backup includes only the pairing status. After restoring to an unpaired device, the client
offers **Pair a device**. Android excludes the database and its SQLite sidecars from automatic
backups and device transfers. Use Nori's backup to move settings to a new phone.

The group holds the key, the server, this device's id and name, and the kept copy's choice. It also
lists the devices it saw, with when each was last seen. A device names itself, so the list informs and does not prove.

### Live messages

On each connection, each device generates a random 128-bit sender ID. For every other member it
sends a fresh encrypted challenge. A valid proof echoes that challenge and names the receiver's
current sender ID. Only then does the receiver accept that peer's profile changes or playback
commands. Directed messages name their recipient and every message carries an increasing sequence
number. A duplicate, an older sequence or a message from a previous connection is ignored.

After that exchange, devices speak only the binary encoding in
[`compact.rs`](../../crates/sync/src/session/compact.rs). The encrypted payload starts with
`0xd2`, flags, a big-endian sequence number, the sender token and, for a directed message,
the target token. The body uses MessagePack with named fields so a reader can retain
unknown profile fields. Catalog replies omit fields that the reader restores by default.
An explicit zero album count survives because the default is unknown. Catalog replies and
edits can use zlib, one independent stream per message. Playback states outside jams and
queue pages also use it. The receiver checks the connection
and sequence before inflating and caps decoded bytes. Profile credentials, keys and a jam's
share addresses never enter the compressor.

The initial exchange, direct LAN messages, and the encrypted copy use named MessagePack fields.
[Nori pack](../../crates/pack) reads and writes those messages and the existing saved records.
[Catalog lists](../../crates/remote/src/wire/rows.rs) store queue entries, songs, albums, artists,
playlists and genres with a version and a presence mask per row. Keep the bit assignments stable and
change the version if their meaning changes. The reader also accepts earlier lists of named
records. External JSON representations stay the same.

Update both ends together for paired remote control, direct LAN and jam catalog reads.
Remote control encodes every message in binary before taking the sync lock. A routing byte
identifies library requests, replies and data eligible for compression. Only requests can go
to another profile's library. The reader checks the tag against the decoded message outside
the lock. A reply is always directed. A library retries with fewer rows if the whole binary
reply exceeds 512 KiB.

When a device reads an old copy, it replaces it only if the server still holds that version.
An unreadable copy stays intact. The relay handles opaque frames and connection events.

Upgrade paired devices together before leaving a group or transferring a jam. Live sync needs version 5
of the encrypted group messages. Version 4 introductions get a binary update notice without
exchanging profiles. Older JSON introductions are ignored. Saved copies keep version 4.
Existing JSON records remain readable and migrate on the next save.
Jam hosts and guests also need the same message format. The relay protocol
has its own version. Clients request `v=3` and check the welcome before sending queued messages.
Direct LAN profile exchanges accept only greetings and profile changes. They use the profile
merge rules to handle duplicates.

Choose **Unpair** beside a device in **Your devices** to cut off future sync. The device doing
the removal must be connected. The selected device can be offline. Open the updated app once on
every device you want to keep so it can share its public key. If the encrypted copy is off,
bring the remaining devices online together so they learn about any newly paired devices.

Each installation keeps a private key in its local pairing record. Pairing exchanges the public
keys. Older pairings pin the first key received in an authenticated exchange. Encrypted greetings
and the optional encrypted copy carry the device list. On removal, the sender creates a fresh
group key, seals it separately to every remaining device with authenticated HPKE and encrypts the
handoff under the old group key. Only the relay's committed handoff moves clients to the new room
and changes their LAN and library keys. An offline device follows it on reconnect. The relay
keeps the handoff for 400 days after the last connection to the old room, far longer than a kept
copy. After it expires, pair that device again.

The removed device finds no key of its own in the handoff. It keeps its profiles, music and the
identities of libraries held elsewhere. It leaves the room and stays idle until paired again.
Deleting a profile while unpaired affects only this device. Pairing again brings back any
profiles the group still shares, including their positions in groups on the removed device.
The notice names the device that removed it (`SyncEvent::Unpaired`), even after an offline removal.
It survives restart until the user closes it or pairs again (`Syncing::unpaired_by`). Closing the
notice leaves the device unpaired.

**Unpair this device** tells the connected devices with a message. For those that are away, the device
that left writes it where they read it when they are back (`parting.rs`). Moving to another group does
the same. It writes in two places:

- A note in a second room, whose name and write secret also come from the group key. The note holds only
  the IDs of devices that left, sealed with that key. It stays when the encrypted copy is turned off or
  runs out.
- The encrypted copy, if the group keeps one: the device marks itself as gone there. Older versions of
  nori read that too.

With a copy, devices read who left from the copy. Without one, a device reads the note when it joins the
group's room and one of the devices it knows is missing there, which costs one short connection. A copy says whether its writer had read the note
(`noted`). Where it had not, as after a copy went missing or when an older nori saved it, the next reader
looks at the note and saves the copy again.

What is left to say is in `app_kv` under `syncPartings`, apart from the group, and has a connection of its
own to the server the group was on. It is therefore finished after a restart, in a group on another server
and in no group. For a private server it holds the access value derived from the auth key, not the key,
until it is done. A try lasts up to a minute. The next follows after ten minutes, then ever later up to
six hours. A phone starts one only while nori is open. The server deletes a copy or a note 8 weeks after
the last connection to its room, and the device that left gives up after as long. A device away for longer
may keep listing the one that left: unpair it there.

A paired device is trusted to add or remove other devices. This cannot undo earlier access,
erase downloads, or invalidate sign-ins already copied to the lost device. Revoke exposed sign-ins
at their providers. If an unknown device joined, start a new group on a trusted device. The relay can observe traffic timing, sizes and room membership.
It can also withhold data or serve an old, valid copy to a device with no newer local history.

A message larger than the server passes (`PAYLOAD_MOST`, its 64 KiB frame less a message's head) goes
in parts, each sealed apart (`Sealed::Part`) with the message's random id, its index and how many there
are. The server passes a sender's frames in order, so a device takes a member's parts in order and
drops the message when one is missing; a later message comes whole again. A message taken in parts is
at most 4 MiB, what the server passes from one device in a minute. A queue handed over with more songs than
fit goes as the part around the one playing (`remote::fitted`).

`Session::reset` is Unpair this device: the device says goodbye, makes a new key and starts a group of its
own. Its profiles and their sync stay. `reset_notice` gives the confirmation its data: how many devices
stop syncing with this one, and which profiles' sign-ins they hold.

## Profile sync

A synced profile has a sync identity, the same on every device. Each device keeps its own id for the
profile, so its downloads, history and queue stay with it.

### What travels

A profile travels as named fields (`server_json` in `nori-settings`). Its local ID,
folder paths, client certificate, proxy, Wi-Fi only and **Sync this profile** switch stay on the device,
and so does [an address of its own](#a-devices-own-address). Local files
and profile groups have no sign-in. Omitting empty sign-in fields on every client lets a browser
and a native client recognize an unchanged profile when reconnecting.

A sign-in (`user`, `password`, `apiKey`) travels to every paired device when the sending provider
permits copying it. The pairing prompt counts all synced profiles, including those the new device
cannot play. A profile identifies any plugin it needs. If that service requires a separate sign-in
on each device, the profile can carry the account's stable identifier and display name so nori
can ask for the right account.

A picked picture goes beside its profile as a PNG of up to 64 KiB, a larger one at half its size. A
plugin's name goes in the profile, for the devices that can't run the plugin. A device fills either in
without a new version when the other side has the same version and lacks it. A whole state, a pairing's
welcome and an edit of anything else only name a picture; a device that lacks it gets it next, through a
door on the network a few at a time. A client is told again then, so a circle must not remember that its
picture wasn't there. A kept copy too large with its pictures leaves them out.

A device keeps what a newer nori added, unchanged: unknown keys in the profile and beside it. Settings,
local data and downloads never travel. Jam guests' profiles never sync.

### Versions and merge

A running client reads the current profiles and applies a merge in one settings edit. A form
can finish while an incoming change is being decoded. Writing an earlier snapshot of the whole
list would undo that edit, even on an unrelated profile. Relay and LAN replies use the same path.
The client sends messages and saves the sync book after releasing the settings lock.

The merge is git's. Each version of a profile has a `Stamp`: a counter that moves past the highest one
the device has seen, then the device's id to settle a tie. No wall clock orders anything. Each version
names the versions it was made over (`Shared::base`, the latest 32). The rules:

- A profile added on two devices while apart is kept on both.
- The profile list has its own version. Moving a profile and renaming it elsewhere both take
  effect. For concurrent moves, the list with the higher stamp wins. It names profiles and groups
  by sync identity. Each device fills only the synced positions, leaving private profiles in place
  and keeping its active profile. A move preserves the shared slots of profiles switched off locally
  or still on the way.
- A change made over the version a device holds lays over it.
- Two changes made over one version are a conflict. The one with the higher stamp is kept, whole: a
  profile is one value, never merged field by field. The other is set aside, and every device that sees
  the conflict tells its user (`SyncEvent::Conflict`: "“Home” was changed on Pixel 8 and MacBook. Kept
  MacBook’s."). Use the other (`Syncing::use_other`) lays the set-aside side over the kept one as a new
  change, which every device then takes.
- A removed profile leaves a marker, so it does not come back from another device. The marker names
  the version removed. A device sends its marker over a change that did not know it, whatever their
  counters, so the marker also replaces that change in the kept copy. Sync this profile turned on again
  after removing it elsewhere is made over the marker, so it comes back everywhere. A change made without knowing the removal loses to it and is set aside
  (`SyncEvent::RemovedWhileChanged`); Restore (`use_other` again) brings it back as a new change. A
  change made after hearing of the removal, such as the profile added again, is a profile of its own.
- A marker is dropped after 90 days, by the clock of the device that made it. A device away longer
  may bring the profile back.
- Matching server profiles share a kind, address and user. Plugin profiles merge by account only
  when their providers name the same account and their sync identities originated on different
  devices. The device that made an older profile adds its origin after an update. Two channels added
  together stay separate (`Shared::beside`). A confirmed sign-in merges matching profiles immediately.
  Resuming sync also checks for matches saved before the last disconnect.
- At pairing the sending device's identity wins. Later merges keep the lower sync identity.
  Each device keeps its current sign-in, then prefers the profile added there. The open profile
  follows the merge. The history, favorites and playlists made under the other ID move to the one
  kept (`db::merge_server`). The other profile goes, unless it has downloads: then it stays available
  with sync off.
- A group names its members by their sync identities. Each device translates those into local IDs
  as the profiles arrive. When two members merge, their groups keep one entry at the first
  position either occupied. An open group reloads when a member changes.
- Two profiles with one kind and user at two addresses may be one. That is when one address is reached
  only at home, or is the other's second address. `Session::offers` lists them. `merge` makes one of them
  on every device, and each device keeps the profile its user added there, at the address it already
  used. The other address fills in a blank second address, except one that names the device itself
  (`localhost`). `Syncing::merge` keeps the one in use here, else the first (`MergeOffer::kept`).
  `keep_apart` stops the offer.

Before connecting, a device takes in edits made while sync was off. One that finds none of its synced
profiles in its settings has lost them, as after a repair, and takes them from the group instead of
removing them there. Verified peers with matching
versions skip the full exchange. When the versions differ, each answers with what it holds newer.

### A device's own address

One server can have a different address on each device, such as a home address on a computer and a public
one on a phone. With `SavedServer::own_address`, both addresses of a profile stay on this device and the
rest of it syncs. The device still sends the address the others use, from its record of the profile.

Before a client saves a profile's form, `Syncing::asks_address` says whether the form gives the profile an
address the other devices do not have. The client then asks who uses it:

- **This device only** sets `own_address`.
- **All devices** clears it. The change carries its version in `Shared::moved`, and a device with an address
  of its own takes the new one the first time it hears of that version. Any other change leaves its address
  alone.

A profile's proxy and Wi-Fi only never leave their device, because they describe its network.

### Sync this profile

`SavedServer::sync_off` keeps a profile on its device only. Before a client turns it off, `synced`
says whether to ask about the other devices, and `Session::sync_off` takes the answer. With the answer
yes, the profile is removed there. Otherwise the others keep it, and what they say about it stops
reaching this device. `synced` also tells the removal confirmation that the profile goes from every
paired device.

### Sign-ins that are not copied

A provider says how its sign-in behaves in `ProviderInfo::sign_in_copy`. Subsonic servers are `Copied`.
A plugin's provider says it in its manifest, and is `EachDevice` when it says nothing. Such a profile
syncs without its sign-in, and each device keeps its own. After a sign-in, the client calls
`Client::synced_sign_in` with the name the sign-in gave. It passes `Client::account_id` and the name to
`Syncing::signed_in`, which checks the account against the one the profile syncs with:

| `SignInCheck` | When |
|---|---|
| `Accepted` | The same account, or the first one named, which becomes the profile's with its name |
| `OtherAccount { name }` | The provider could not confirm the expected account, `name` |
| `Unchecked` | Neither the profile nor the provider names an account |

`synced_sign_in` signs another account out again at once. If two offline devices first sign in with
different accounts, the losing profile stays on that device with sync off, preserving its downloads
and plugin session. The synced account gets a fresh local profile ID and requires its own sign-in.
An unchecked sign-in is allowed only while the profile has no known account.

The open client identifies pre-pairing sessions through `Syncing::unnamed_accounts` even with remote
control off. A profile with a proxy or Wi-Fi only waits until it opens. If another device names the
account first, the original session stays under its own ID with sync off. Only a matching provider
answer can restore it to the synced profile. Reconnecting can retry a lookup after ten minutes
without a timer.

### Plugins a profile needs

`Syncing::needed_plugins` lists the plugins the synced profiles play from that this device runs plugins
for and does not have, once each. A client shows them with one Install, which calls
`Kinds::install_needed`. It installs each from the repo it came from on the other device, adding that repo
first when it is missing. Once a version was signed, it installs only a version signed by the same key. A
plugin installed from a file there has no repo, and Install passes it over. The list changes with the
profiles (`SyncClient::profiles`) and the plugins installed here.

### Every paired device is trusted alike

Every device of the group gets every profile with its copied sign-in, including a browser,
which plays servers only (`Plays::Servers`). It lists a plugin's profile, which waits as
`ProfileWait::NoPlugins`. A sign-in that is not copied stays on its device, and the account check above
holds everywhere.

A client certificate is a file on its device. When another device's change gives this one another primary or
secondary server address, this device drops the profile's certificate and asks the user to choose one again (`SyncEvent::CertificateDropped`).

### What the devices are called

A device says its own name, which the system gives it. `Syncing::rename_device` chooses another for any
device of the group, on any of them. The choice belongs to the group (`Group::names`) and carries a version
like a profile's, and the newer one wins. It travels in each introduction, as `Said::Names` the moment it is
made, and in the kept copy. Taking a name back is a choice too: its version stays, or a device that was away
would bring the name back.

A renamed device introduces itself by its new name, with its own beside it, so a nori that knows no chosen
names shows it as well. A device that leaves takes its name along to the next group.

`Seen::name` is what a list shows. A rename field starts from `chosen_name` and shows `own_name` while empty.
Remote control asks `Syncing::name_given`, because what a device last said of itself may be the name it had before.

### The kept copy

When the group chose to keep one, the copy is the group's whole state, sealed with the key. A device
reads it when it joins the room, before it saves one. Each save names the copy it replaces, so a save
made over a copy another device replaced meanwhile is refused; the device then reads the copy, merges
it, and saves again. A copy older than what the device holds changes nothing, and the device writes
back what is newer.

A device editing a profile tells its peers when it is saving that edit. They apply the live change
without each uploading another copy. They read the copy before writing next, or if any of the writers
leaves first. The reader fills in missing edits if a writer disconnected mid-save. Edits made while
that read is in flight share its reply. Direct exchanges, replies during catch-up and older senders
make no such promise.

A save the server turns away because it is busy or past its daily limit is tried again after a minute,
then after twice as long each time, up to an hour. The user is told once.

If the copy fails authentication, cannot be decoded or requires a newer reader, local edits leave
it intact. The device retries the read on reconnect. Explicitly switching off the kept copy still
requests its deletion.

Turning the choice off deletes the copy and leaves the server's off marker, so a device that has not
heard yet cannot save one back. A device reads the copy when it joins with the choice off too: a copy
still there, whose own choice is not newer, was turned off where the server never heard, and the device
requests deletion only if the stored bytes still match the SHA-256 it read. A conflict triggers a new read.
Only an explicit request to turn the copy back on can replace the marker.
The relay returns the opt-out marker on a read. A peer’s request against a different marker
cannot clear it. The device remembers it across restarts and
shows the switch off. Turning the switch on names that exact marker, or the hash of the off
choice’s counter and device ID if the relay is unreachable. During repeated offline toggles, the device
remembers which earlier opt-outs it explicitly reversed until the relay answers. A retry cannot replace a
later opt-out, even if an earlier save succeeded and its reply was lost. The choice syncs like a profile, and the newer choice wins.
A copy larger than the server takes (1 MiB by default, `COPY_BYTES`)
is not saved, and the device tells its user once (`SyncEvent::CopyTooLarge`).

## Remote control

Open **Devices** from the player. Select the local device at the top to choose its speakers
or bring playback back from another device. Jam guests can choose their own speakers.
Use **Manage devices** to pair another device. A plugin that controls the current
headphones opens from their row. The [picker](../../crates/core/src/places.rs)
keeps the order within each group while it is open. Give it the previous order, including
hidden rows, and discard that order when the picker closes.

When moving playback to a speaker through another device, let the core coordinate the cast.
The destination needs the incoming queue before it can cast. The current player keeps its
cast until the move succeeds so a refusal leaves the listener on the original speaker.

My devices, for remote control, are the group's devices that have the same synced profile open. The
protocol is remote control's own (`crates/remote/src/wire.rs`, `GroupSaid`). The device that plays keeps
the queue and has the last word. The others send it commands and show its state. The queue it played
before stays there too. Its state offers it (`DeviceState::previous`) and the others send
`Op::RestoreQueue` only on such an offer, which an older device never makes. The core's
`Remote` speaks it (`crates/core/src/remote.rs`). Sync carries it in the group room as one more kind of
message, `Said::Remote`, sealed like the rest and named with the profile's sync identity. The codec uses the message
type to restrict compression to catalog data and playback. The remote handles the contents.

A remote attaches to its client's `Syncing` with `remote_open`, for the profile it was made for. Sync
then tells it, through `RemoteRoom`:

| Call | When |
|---|---|
| `ready` | A peer answered its challenge and can receive the current playback state |
| `in_room(Entered)` | The device is in the group room, and the profile syncs |
| `in_room(Renamed)` | The profile's sync identity changed, as when two profiles merge at a pairing |
| `in_room(Dropped)` | The connection dropped and is coming back by itself |
| `in_room(Left)` | The profile stopped syncing, the device left or rekeyed the group, or a phone let go |
| `heard` | A device with the same sync identity open said something |
| `left` | That device's connection ended. It may be back in a moment |
| `gone` | That device left the group |
| `keyed` | `lan_secret` changed |
| `clock_changed` | The first time reply arrived or a faster reply improved the estimate |

When the remote enters, it announces itself (`GroupSaid::Here`) to peers that can already hear
it and asks for their state. A peer still joining gets the current state from `ready`. If all peers
are joining, the initial broadcast can be skipped. The player remembers which playback sequence
it sent each device at introduction. When that device first announces itself, the player sends
any newer state. While nobody reads its state, the player only marks it out of date
(`Remote::read_now`) and makes it when a device asks (`Remote::freshen`). A profile that opens later can still ask explicitly for the current state.

When renamed, the remote announces itself again and keeps the devices it heard. They hear it
once their own identity changes too. Leaving the room removes all devices heard there. A change
of key updates LAN admission and discovery.

A reconnect takes a second or two, and happens on every network change and whenever the server
restarts. The remote rides through it. After `in_room(Dropped)` or a device's `left`, the devices
concerned stay listed as last heard for 10 seconds (`AWAY_US`), out of reach. A device controlled
stays the one controlled, paused or playing. Each must say `Here` again to stay: back in the room,
it has at least 3 seconds to. A device that said `Gone` or left the group goes at once.

A command through the room has an answer (`Body::Ack`). Until it comes, the remote keeps the command
and says it again when the device's `Here` gives it a route again. The device takes a command it
already has only once (`Inner::taken`), so saying it twice is safe. A command for a device in reach
is given up after 3 seconds, as its foresight is. One for a device away waits for it to be back or
go, and shows as foreseen meanwhile. So a press on a connection that died silently arrives about a
second later, and a press during a reconnect arrives after it.

A computer that sleeps can keep its connection, and the sync server need not notice. One that lets a
command run out is treated as if it had left: listed for 10 more seconds, then gone, with the controls
back on this device. Any word of it brings it back. The same goes for one nearby: a command its door
does not take within 3 seconds goes through the room, and is awaited there (`Remote::door_shut`).

Commands carry the time they were said; at a door, that is when the request was signed. A device that
wakes acknowledges playback commands older than 30 seconds without carrying them out, so a laptop does
not start to play when it is opened (`Remote::outlived`). A late favorite still counts. Wall clocks can
be wrong, so a sender is judged by how far behind its clock stood at its last command.

`remote_say` sends whether a remote is attached or not, so a stopped remote's `Gone` still goes. Each
`Here` and `Gone` carries the remote's `instance`. A remote made again at once, for another profile, may
be heard before its predecessor's last word, and the older word then counts for nothing.

Only synced profiles have a shared identity. In a group, queue entries and cover requests name the
member by that identity. The receiver maps it to its own profile ID before looking up the item. Two
servers can give unrelated songs the same ID. A transfer with an unknown source must fail before
the sender pauses.

### Leaving a device that plays

`Remote::disconnect` lets go of the device controlled and leaves it playing. The local player shows its own queue
again, paused, and both devices can play at once. Neither takes up the other's playback by itself anymore,
whichever is opened or stops first. `Remote::connect` joins them again, from either side, and so does picking the
device. Neither replaces the queue of a disconnected device that plays.

Each device keeps the choice over a restart (`crates/core/src/remote/apart.rs`) and publishes its side in
`DeviceState::apart`, so it needs no message of its own and works at a door as in the group's room. A count tells
the newer of two choices, and stays once they are connected again, so a late word cannot part them. An older nori says nothing and
may still follow the other device.

`RemoteDevice::page` says what a device's page in the picker offers. There is none while a jam or a queue is on
its way between the two.

### Devices on different profiles

Each device chooses its own profile. Opening another one changes nothing on the others.

A device on a different profile advertises when playback starts and stops. Selecting a playing
device opens its profile here. Selecting an idle device or handing off to it asks it to open our
profile first (`Said::Switch`). In both directions `ActiveProfile::Switched` tells the client to
reopen the profile. The handoff waits up to 20 seconds for its remote to appear (`SWITCH_WAIT_US`).

### Local files on another device

Keep the owning Android or desktop app open with remote control enabled. It can have any profile
open. Its other local-files profiles are opened when a paired device with one of them open first asks,
and close with its remote (`crates/core/src/remote/shelves.rs`). It tells such a device what it holds,
and at which doors, with `GroupSaid::Library`. A device in the browser holds no files, so it never does.
Each owner advertises its catalog by shared source identity,
independently of its LAN addresses. Other paired devices prefer a direct read. If that path
is unavailable, they can browse, search and fetch thumbnails through the encrypted group room.
Only the owner can answer. A catalog request names a read and a source, never a path or audio
range. The receiver accepts a response only from the selected device for a pending read.

Profiles marked **On another device** keep their folders and scans on that device. If it is
unavailable, **Your devices** opens the connection controls. A returning owner makes the
reader recheck the pages it has open, including changes made while it was away.

In a browser with Data Saver, choose **Connect** on the library page. The player module
handles remote reads, so the smaller startup module cannot browse the other device on its
own. Connecting loads the player without starting playback or asking for a local folder.

An unanswered catalog read retries once after three seconds. A disconnect cancels pending
reads. The owner bounds concurrent reads and limits each relayed page to 512 KiB of uncompressed
MessagePack. Local thumbnails use opaque IDs and are at most 24 KiB. Jam guests use the
Jam's separate admission and read path.

Favorites and playlists stay beside the files. A paired device reads them on demand, so library
size never counts against the kept copy. The owner returns up to 500 items per page across
songs, albums and artists, fewer for long tags. The Albums filter asks only for favorite albums.
Library → All asks for at most 20 favorite songs and, in Favorites order, 20 favorite albums.
The artist shelf asks for 20 names when sorting by name, shuffling or when there are no
artist plays on the reader. For an order that depends on local plays, the reader ranks the
complete artist index itself. The owner uses the reader's shuffle seed and the same sort
keys. Neither device sends its listening history. A partial answer never replaces the
complete list of marks on the reading device.

Artist, genre and playlist indexes travel in groups of up to 2,048 records. Albums, artist
details and playlist contents use up to 500 records at a time. Long tags can shorten a page.
The cursor identifies the order as well as the next position. If the owner rescans an index
midway, the reader discards the partial result and starts over once. Playlist pages preserve
repeated entries. The picker sends selected row numbers and gets one bit per selection per
playlist. An older owner can still answer the original read without a selection.

On a long read, either device can approach the relay's per-connection frame or byte limit.
Each uses the limits in its welcome and counts binary sends on that socket, leaving room
for controls. If the next compressed page would take the owner over budget, it returns a
short wait time. The reader resumes at the same offsets. This applies only to selected
reads over the relay. The owner queues no data and runs no timer for a waiting reader.

When rechecking a complete favorites list, the reader sends the version it still has in memory.
An unchanged list gets a short confirmation. For a small edit the owner sends only the changed
range in each category. It remembers one change and at most 16,384 row fingerprints per open
library, shared by all readers. A larger list, an older version or an edit that would resend
more than 64 records can use the regular pages. A change between pages restarts the read once
to avoid hiding or repeating a song. Closing the profile drops the in-memory versions.

A like or playlist edit goes to the owner in one request. On confirmation, a known song enters
or leaves the displayed favorites without another read of the list. A playlist's own favorite
mark stays on the device that set it. Requests to the owner's LAN door and their answers are named
MessagePack, compressed from 512 bytes when that saves space. The owner recognizes a repeated write.
The reader checks the size of the sealed POST body before falling back to the group for a large batch.
In a group, each door names only the
local sources it serves, so the reader can choose the right computer even without the relay.

Moving or removing a song sends its position and a short version of the displayed order.
In the same transaction the owner checks the order and edits the matching entry, preserving
repeated tracks and files temporarily missing from the index. If the order has changed, reopen
the playlist before trying again. A confirmed edit also updates a matching open page.

Once the
owner could have received a nonrepeatable write, the reader waits for confirmation and
never sends it down a second route.
A jam guest sees neither the private lists nor the owner's favorites.

The paired-library tests in [remote.rs](../../crates/core/tests/remote.rs) count the sealed frames
in both directions. A like takes about 200 bytes plus a 170-byte reply. Adding 1,000 songs takes
about 3.9 KB. Moving one song in a 1,052-song playlist takes about 420 bytes including the
reply. Opening 5,000 favorite songs takes ten requests and ten replies, about 389 KB in all.
When the owner returns, validating the same list takes about 420 bytes. In this test, adding
or removing one favorite on the owner while away takes less than 1 KB to catch up.

Audio goes directly to the owning device in seekable 256 KiB blocks. The relay never carries
audio, including on self-hosted servers. For a transfer, open the library on the receiving
device first. A recent direct read of each local source in the queue is required. Browsing
over sync does not establish an audio route.

### The quiet rule

Remote control sends playback updates only when something changes.

- The device that serves says `Here`, with its state, when more than time changed: a song, play or
  pause, a seek, the queue, the volume. That is one message a song while music plays on.
- A device that watches says nothing. It runs the playhead on by the sync server's clock. Each device
  asks for the server clock once it has another device in the room. A lone device waits for the
  first peer to arrive without starting a timer. If the first round trip exceeds 20 ms, it asks
  twice more and uses the fastest reply (`Syncing::server_clock`). Waiting for that first reply keeps
  a single delayed packet from holding up all three samples. A moving playhead carries the offset
  in `DeviceState::sync_us`. A stationary playhead needs no correction when a better clock sample
  arrives. Clocks drift apart, so a sample older than ten minutes is taken again beside the next message
  sent or heard, with no timer. On one network the exchanges with the player's door place the playhead
  instead (`Inner::player_offset`): they take a few milliseconds there and back.
  Listening along in a jam uses a separate clock.
- A command and its answer are a message each. A device that opens a mirror asks the queue's pages once.
  After an edit it asks for one more, naming the revision it has (`Op::Page::since`), and is told what
  changed in place of the page's rows (`Edited`), with a digest of the whole queue. It keeps the result
  only if its own digest is the same. After a large edit such as shuffling, with an older device, or on
  any difference, it asks all pages again. Until the queue is whole, it shows the one from before, with
  the revision its places are of.
- The queue of a player that drops out is kept, and asked about in the same way when the player returns with
  the same instance. It does not show again before the digest confirms it, so a heart or a tag changed
  meanwhile has all pages read again.
- The player states say nothing of this: a player looks at its whole queue only when a mirroring device asks.
- Other profiles need to know whether a device is playing. When every peer supports it, a message
  reaching the whole group carries this bit alongside the player state. This includes a message
  directed to the only other device. Otherwise the player sends the update separately within 50 ms.
  An older peer gets the separate update immediately.

A controller can reconnect halfway through a song and get a position from the start of the song.
It uses the player's timestamp (`at_us`) and both clock offsets to show what the listener hears now.
If the clock arrives later, the player publishes its offset and the controller corrects the position
without waiting for another song. A pause or buffering holds the position, even during a handoff.
A pause takes effect on the controller immediately. If the host fades out, the controller gets
the final position when the output stops.

The player queues updates in sequence order. A controller ignores an older update from the same
player, even while looking for a device to follow.

The player sends playback updates through the sync server when a paired device with the same
profile open cannot get them directly. A jam host waits for admission before sharing playback
state with a guest. While anyone is waiting or has yet to introduce themselves, the host sends
each admitted guest an individual update. Once the whole room can listen, one broadcast reaches
everyone. [Audio takes a separate path](#how-a-guest-gets-the-music). It never crosses the sync relay.

The simulated hour in [the remote tests](../../crates/core/tests/remote.rs) starts counting
once the controller shows the first of 20 songs. It receives 19 song changes. Each
device also asks for the server's clock four times, beside one of those. A pause and resume on the player add two messages. The 21 encrypted updates total about 62 KB for the
test queue of 200 songs. Each state includes a window of up to 51 songs, omits default fields
and compresses the rest. The test stops counting before the queue ends. Commands from a
controller, their answers and the final position after a fade can add messages.

For [Cloudflare request estimates](https://developers.cloudflare.com/durable-objects/platform/pricing/),
count each connection and alarm, then divide incoming WebSocket messages by 20. Add browser
and Android text keepalives to the message count. They can run up to 72 times an hour per
idle connection. Native WebSocket protocol pings are free. The dashboard can show the full
message count. Check daily quotas, active duration and storage separately.

### On one network

Two of my devices on one network talk through each other's LAN door (`crates/remote/src/lan`). They use
the server only for what the door does not take. A door admits and announces by `lan_secret`, a key
derived from the group key and the profile's sync identity. So a device of another group, or with another
profile open, neither reaches the door nor lists it. A device alone in its group has no `lan_secret`: it
opens no door, announces nothing and looks for nobody until another device pairs. A jam opens its host's
door by itself.

- A command goes to the door first, and through the group room when the door does not take it.
- A state goes to a device through the door while that device polls this one's door
  (`Door::polling`). The others hear it through the server: reaching another's door does not mean it
  reaches this one's.
- The first successful poll starts a direct profile exchange (`Syncing::direct_hello`,
  `direct_heard`). The editor also sends changes directly. A device can still look connected to
  the server after losing internet access while its local door works. When a change reaches
  another device through a group broadcast, that device forwards it only to nearby players
  outside the room. A private reply, a change received directly or a restored copy can contain
  information the other players missed. Each of those still reaches every nearby player.

When the devices lack a shared clock, the controller uses the times the door received and answered each poll.
These timestamps (`Answer::timing_us`) let it subtract the time the door held the poll.
This takes no extra requests. If the picker closes and opens again, the controller ignores replies
from the old poll. If the door goes away, the controller keeps the last position and playback
status while the player stays in the group.

The web client has no door. It always goes through the server.

Android 17 asks the user before an app reaches the local network. The app asks once the phone is paired
(`sync/LocalNetwork.kt`), and a pairing screen asks when it opens. Refused, mDNS finds nothing and doors
do not answer, so everything goes through the server.

## Jams

A jam meets in a room of its own on the sync server, so its guests need no account, no pairing and no
octo-fiesta. With sync off, a profile without a server (plugins, local files, a group) opens the jam on
the host's LAN door instead. The room is in `crates/sync/src/jam.rs` and `Syncing::jam_open`; what its members
say is `JamSaid` (`crates/remote/src/wire.rs`), and the core's side is `crates/core/src/remote/room.rs`.

### The invite and the keys

The host makes a jam key and an ed25519 key pair. The jam key names the room and seals every message in
it. The invite link carries the server, the jam key and the host's public key (`nori://jam?s=…&k=…&h=…`,
or the web page with the same after `#`), short enough for the QR code. The host signs what it says
with its private key, and a guest believes only what the pinned public key signed: a guest can't speak
as the host. The server reads nothing.

The server numbers each connection in the room and delivers a message addressed to a member only to
that connection. It numbers from the start again once the room empties, and it sees every message, so
the keys treat it as an attacker. Each time the host enters the room it starts a session with a random
nonce (`JamSession`) and forgets which guest each number was. Each word the host signs names its own
number, its session and the next of a sequence that only grows for the jam's life (`SignedAs`); a
guest drops a word whose number is not the connection that sent it, or that is not newer than the last
it took. The host takes each word and queues its message under one lock, so its words leave in the
order of their sequence. Another in the room can't say the host's earlier words again: no state rolls back, and no
guest's way to the host moves. A new connection takes the first signed word it hears, so one that gets
the host's old number can show it a stale state until the host's next word, which is newer.

A guest is an ed25519 key of its own (`JamGuest`), kept in the app database beside its device id, so
it is the same member when it comes back; its member id is the public key. It signs every word it
says with that key over the room, its number there, the host's session and a sequence of its own that
only grows, so a word holds on no other connection, nor on one the server numbers alike after the
room empties or the host comes back. The host binds a number to an id by the `Hello` that id signed in
its session now, and takes from that number only words the same key signed, newer than the last:
the server can't make one guest's word another's (an admin's request), nor say a guest's word again.
Roles, admission and being sent out go with the id. The `Hello` also names the guest's lock
(`GuestLock`, an X25519 key made each time it enters the room), and what the host tells one guest
alone (the epoch key, its door key, the pages it reads) is sealed to that lock with HPKE, inside the
host's signature: wherever the server passes it, no one else with the invite reads it, nor takes the
epoch key told to another. A word named to one guest goes only to the number that guest has now: an
answer that took long, its guest gone, is said to no one.

Public Jam links open `https://app.nori.fm/jam`. The fragment names the relay
(`https://sync.nori.fm`), the key and the host. Older links to the public relay redirect to the
player, with the browser carrying the fragment across. A self-hosted relay keeps its own address.
The player only joins automatically when the invitation names its configured relay. It removes the
fragment from browser history and opens the queue without asking for a music account.

Android verifies the public player and relay domains and their legacy aliases with their `/.well-known/assetlinks.json`. Keep the signing
fingerprints and package names in the web deployment and the relay in sync. The web player's
**Open in nori** passes the invitation to the native app using `nori://jam`.

The desktop app takes `nori://jam`, `nori://pair` and `nori://share` links as Android does: an invitation
joins the jam, a pairing code opens Pair a device, where both users still compare the words, and a link
to a song, album or playlist opens it. The Windows installer,
the Linux desktop file and the macOS bundle register the scheme. On Windows and Linux the system starts
nori with the link as its argument, and a running app gets it through the single-instance hand-off
(`crates/host/src/desktop/instance.rs`). macOS sends the app an Apple event
(`crates/desktop/src/macos_links.rs`). A build run without installing, such as an AppImage or the
portable ZIP, registers nothing, so its user pastes the link.

A guest opens the invite as a profile of its own (`nori-jam-room`), with no sign-in, and enters the room.
The core joins the room when that profile's remote starts.

### Who decides

The host keeps the jam's state (members, requests, the queue) and says it whenever it changes, once
to the whole room (`JamSaid::Members`, the state following the word as bytes), sealed again with the
jam's epoch key (`JamEpoch`). The messages use named MessagePack fields. Update the host and guests together. Nori compresses the state
(`pack_state`). Every guest let in reads the whole state, so compressing it tells none of them more. A jam's
hour of 20 songs weighs about 62 KB sealed, where JSON weighed 291 KB (`a_jams_hour_stays_small`). A
state larger than the server's message (`JAM_MOST`) leaves out the songs farthest from the one playing
until it fits; guests page the rest. Each guest
let in is told that key in a message addressed to it alone (`JamSaid::Key`); when the host sends a
guest out, and each time it enters the room again, it makes a new key and tells it to the rest, so
what a guest sent out still holds opens nothing newer. One in the room that never said who it is, or one sent out that comes back, reads no
state. A guest that hears state sealed with a key it lacks (the server refused or lost its `Key`) asks
for it (`JamSaid::NoKey`), at most every 30 seconds for one epoch, and reads that state once it
comes. The host says `JamSaid::Here` to the room when it enters and to each one that enters after it; a
guest answers each with its `Hello`, and sends its requests to the host, which answers each. Roles are the remote's: the host promotes and sends out; an admin accepts
and refuses requests. With Ask me first on, a guest waits outside until the host or an admin lets it in
(`Op::Admit`). Only the host enforces it: a guest waiting is told, alone, only that it waits and who
decides (`jam::seen_waiting`), not the queue, the members or the requests, and gets no pages or songs.
A host on the web answers its guests' reads as a native host does.

On a Subsonic profile the guest browses albums, artists, songs and genres, searches, and reads lyrics
and thumbnails through the host. The server needs no jam endpoints. The host accepts a fixed set of
catalog reads and strips file paths, ratings and play history. Across providers, only public
playlists appear in guest search or open by ID.
The guest cannot supply a URL to fetch. The cover loader asks for one thumbnail size and keeps the
result in memory for the session.

A guest reads a cover from the host's server itself where it can (`Remote::cover_addresses`): with its own
account on that server, then at the share's public address, which Navidrome gives for the songs of the
share. The host sends only the other covers through the room. A server that does not answer is left out until the network changes.

The host encodes a catalog page once and seals one or more consecutive `PagePart` messages
to the requesting guest. A refusal still uses `JamSaid::Page`, and guests can read inline pages from
older hosts. Only outstanding reads can receive data. A gap, duplicate offset or room change cancels
the read. The limits live in [room.rs](../../crates/core/src/remote/room.rs).

**Auto-accept song requests** applies to new requests from admitted guests. Pending requests still
need a decision and external songs still need permission. In terminal jam settings, use `a` for
auto-accept and `f` for **Ask me first**.

### The host's other devices

A jam goes with the playback. Picking another paired device while hosting makes that device the host:
the same invite, members, roles, requests and settings, and no guest joins again. So does pulling the
playback to this device, or moving it between two others from a third (`Op::Transfer`).

What makes a device the host is the host's private key, the jam key and the jam's state, the same things
`hostedJam` keeps. They travel as `Op::Replace::jam`. A LAN door between paired devices is plain HTTP, so
the packet is always sealed first, with a key of the group's for that profile, target device and command
(`HandoffKey`). It opens on no other device. Requests at a door can be recorded and sent again, so the
packet says when the offer lapses, and a device remembers the offers it took (`takenJams`), across restarts,
until each lapsed. It checks both before it touches its queue. An offer is dated by the sync server's clock,
and by the wall clock only where the device that makes it does not know that one. A device that does not
know the clock an offer is dated by refuses it, and one that cannot remember another offer does too.

There is one host at a time. Each turn at hosting is a generation, and the numbers of the words the host
signs start with it (`kept_jam::first`), so guests and hosts alike take the newer host's word:

- The device that takes the jam hosts it two generations on. If it refuses, or does not take it within the
  time a command gets, the old host goes one further and says so in the jam's room (`offer_failed`). A late
  taker hears that and lets go.
- A restart counts below the generation. A host that comes back never passes one that took the jam since.
- A new turn, or a restart, is in the database before a word is said with its numbers. An app that ends
  right after would otherwise come back with older ones, and nobody would hear it. The write is waited for
  in a task, with no lock held.
- The old host keeps the jam, paused, until it hears the new one in the jam's room. Out of that room it
  goes by the receipt the new host shows with its state (`JamDesk::taken`). The receipt is made with the
  group's key and names the jam, the generation and the command. A state that only shows a jam proves
  nothing: it may be another one, and the answers of a LAN door are not signed.
- A host that hears a newer word than its own lets the jam go and pauses (`other_host`). It answers an
  older one with `Here`, and then the other lets go. A host lets go, or claims the jam, under the lock that
  numbers its words. It never does both.
- A host tells a guest nothing until it says hello, so a lost `Here` would leave both waiting. The host
  greets those who did not answer again, four times in half a minute (`greet_again`). No timer stays once
  everyone did. A guest also says hello to a host it does not know at that host's next word.

A device sends commands to another's door as signed requests. In the answer to a poll it sends only the
queue it was asked for, so any other command in an answer is refused (`Via::Peer`).

A device says it can take a jam with `DeviceState::takes_jam`. The user is told why a jam can't move
(`Refusal`): the other device is too old, it hosts a jam itself, or the jam is on this device's LAN door,
whose address is in the invite.

A paired device showing the hosting device acts as its host. It gets the members, requests and settings
with the state (`JamState::desk`), and admits, promotes, sends out, changes settings and ends the jam with
`Op::JamSet`, `Op::JamEnd` and the member commands. `JamView::device` names the device that hosts. Guests'
copies carry none of this, and the host refuses these commands from any member, an admin too.

Paired controllers include the Jam session from the host's state with their commands. It follows
the Jam across devices, so a delayed decision cannot approve a request with the same number in
a replacement Jam. Older controllers omit the session. While a handoff is pending, the host
keeps new decisions and sends them to the new host or applies them locally if the move fails.

### Presence

Nothing runs on a device that is not in a jam. The host's room keeps its connection on the audio's
wakes, as a paired device does. Paused with the app out of sight, the host sends its own keep-alive
about once a minute for at most 15 minutes, then lets the connection go. A guest that hears nothing of
its host for 5 minutes (the host left the room and did not come back) ends the jam; so does the host.
`JamView::host_gone` stays false for the first 3 seconds, and a page a guest asks for meanwhile waits for
the host, so a short reconnect shows nowhere.

A host that sleeps or whose tab is frozen stays in the room, silent. A guest knows when it should hear
from its host: when the song playing ends, and after its own request. If nothing comes, it asks once
(`JamSaid::There`) and takes a host that does not answer for gone. The question waits in the host's
socket, so the answer brings the jam back when the host wakes. Song requests made meanwhile are kept,
playback commands are not carried out late. A paused host is not asked, and a host that speaks on time costs
no message (`Remote::watch_host`).

Quitting nori or opening another profile ends a hosted jam at once. A host whose app went without a word
(a crash, a phone ending it, a browser tab loaded again or gone to another page) comes back to its jam when nori starts with the
same profile (`remote/kept_jam.rs`): the same invite, admitted guests, roles, requests and settings. The
keys and that state are in the app database's `app_kv` table under `hostedJam`, a secret of this device
as the pairing record is. The host's words and state keys are numbered on from its last start,
because guests drop a number they heard. A jam nobody is
in any more comes back only within 15 minutes. A jam another device took does not come back here.

The host starts measuring the room clock when the first guest is admitted. Guests waiting for
approval do not start these measurements. Each listening guest starts when they turn on listening.
After the initial burst, they each measure every three minutes. The host skips samples when alone
and starts fresh after a missed interval. A brief gap between guests keeps the same schedule.
Reconnecting starts the measurements again. A guest that lost a reply during startup can begin
listening as soon as its clock settles.
The guest's queue and player use the same timestamp, even when a seek arrives late.
If the host skips or seeks by more than half a second while the guest prepares audio, the guest
replaces the pending start. When the host first hears the new audio, it sends a fresh position.
For small corrections on the same song at the same speed, the guest moves the start time
without reopening the stream. If the guest wakes a few milliseconds late, it skips the expired
frames before fading in. The player reports playback only once the output clock advances.
During a crossfade the guest keeps mixing while the host plays either entry. A skip to a third
entry ends the mix on the guest too.

### How a guest gets the music

The host's songs reach each guest the first way that works:

1. The guest is on the host's network: it streams through the host's device. The host opens its LAN
   door for the jam and says its addresses in `JamMusic::door`. Each guest that says hello is told,
   in a message addressed to it alone (`JamSaid::Door`), its own key: `lan::door_key` of a secret only
   the host holds and the guest's id in the room. The guest joins the door once, as that id and signed
   with that key, and asks `noriRemote.source` for each song. Members' ids are no credential: a guest
   sent out cannot join under another's. The door lets in only a guest the jam has let in; sending a
   guest out revokes its key there, and the jam's end closes the door. A profile whose songs have no address (a server's
   stream, a plugin's file) answers with the door's `noriRemote.audio`, which serves the bytes in
   ranges. Native guests can also reach the host over an existing point-to-point tunnel when
   both peers use shared address space (`100.64.0.0/10`). The guest checks the system route and
   requires the host to authenticate its reply to the signed join. The door uses HTTP, so privacy
   for the audio on that route depends on the network or tunnel.
2. The guest tries its own saved profiles on the same server in order. A refused account does not
   prevent the next one from working. Credentials stay on the guest's device.
3. A Subsonic host's Navidrome shares the current and next song publicly (`jam-share.md`), or a plugin
   host says the addresses its plugin resolves (`HostAddress`): the guest plays those. The host
   resolves them on a thread of the jam's own, one song after another, never the remote's.
4. The plugin runs on the guest's device too (`GuestLookup`, or `HostAddress` as a fallback): the guest
   looks the song up with it. A guest without it sees `JamView::needs_plugin`, the plugin's name as the
   host says it in `JamPlugin::name`; it installs the plugin only from the default repository or one
   it added.
5. None: the guest only asks for songs.

When the main address works only at home, a host with a public HTTPS second address gives
guests that address first. Only the public `/share/` path moves between the configured addresses.
The host can keep reading the playlist over its local connection. A guest with its own account
builds authenticated requests from its own saved profile.

If a stream fails to open, the guest tries the next route immediately. A timeout, connection
failure or server error on the last route keeps the loader's normal retries. A refusal on the
last route skips the song. If the source changes after playback begins, the player opens the
new stream at the current song position with a fresh decoder and cache entry. The same byte
offset can mean different things in a transcode and an original file.

A share can arrive after the host starts a song. When its address arrives, a guest that had no
stream joins at the host's current position. A network change, a new door key or turning listening
back on lets the guest try failed routes again. A routine state update only retries a share when
its address changes. The queue index distinguishes a repeated song from an earlier copy still on
screen.

A guest's next song is fetched ahead as any next song is; songs further ahead are never fetched or
resolved, so a provider's server downloads nothing the jam may not play.

The first guest that can't get the music tells the host why (`Unreachable`: the server only works at
home, sharing is off, no answer, only the host's network, or no plugin). The host shows it to its listeners through `JamView::guests`,
unless every guest let in listens through its door;
`JamStart::Unsupported` says when no guest could get anything. A song that fails for one guest is
skipped for that guest alone (`JamView::unplayable`). The core gives enums; every client words them.

Each client draws a jam from `JamView` the same way: one row in the devices, which opens it, and nothing in
the queue. `JamView::note` is the one line under that row,
the one that matters most (`JamNote`: waiting to be let in, the host gone, paused by the host, the host's
plugin needed away from its network, or for the host why guests can't listen). `JamView::admits` says whether this device lets in who knocks under Ask
me first (`knocking`): the host and its admins. `JamView::lists_people` says whether to show who joined: a
guest waiting outside does not know. `JamView::call` is who waits for this device to decide (`JamCall`:
someone knocking, or a song asked for); the devices list says it in place of how many joined. `JamView::asked`
is everyone who waits and was not listed on this device's screen yet: the first floats over whatever is on
it, with a yes and a no, and a tap on it opens the jam. The card answers with `Remote::jam_answer`, which
drops an answer to a call that only just took the place of another under the finger. While a client lists
everyone who waits, as the jam's own page does, it calls `Remote::jam_seen`, and those are not floated again.
Someone new also reaches `RemoteShown::jam_called`, once, for the notification Android and the iPhone post
while the app is out of sight; a song asked for while others wait is no news there. Kotlin reaches the view's
words through `jam_note`, `jam_admits`,
`jam_lists_people` and `jam_call`. `Core::library_waits` says why a page of the library can't be read yet: its files are
on another device, or the host has yet to let this guest in. Show that instead of the page, and read the
page once it is over.
The start sheet sets Ask me first, listening along, remote songs and Show to people nearby before the
jam starts; the client sets them on the jam it just opened, before anyone has the invite. Remote songs
come from octo-fiesta's providers. `Remote::jam_remote_songs_offered` checks the server's root once
per session. Guest browse results can also reveal provider songs over either transport. Neither check
requests a stream.

While music plays, an existing audio wake on the host renews the share after ten minutes.
A failed renewal waits at least a minute for another wake. Pausing adds no timer. The share
expires after 30 minutes without renewal. The host deletes it when the jam ends.

### Nearby

**Show to people nearby** is a choice of each jam, off when it starts (`Remote::jam_nearby`,
`JamView::nearby`). While it is on and the jam runs, the host's sync announces the jam as a
`_nori-jam._tcp` service (`NearbyService::Jam`): the host device's name and the invite link, nothing
from an account or a password. Anyone on the network can join it, as anyone with the link can.
The output picker and **Join a Jam** look for these while open
(`Syncing::jam_look`). The picker shows the first result and **Join a Jam** lists them all.
Ending the jam or turning the choice off withdraws it. A browser can neither announce nor
look on the local network.
On Android 17, Join a Jam asks for the local network
first, as a pairing screen does; refused, it finds nothing and the camera and a pasted link remain.

A jam one of the user's own devices hosts needs no switch: the host names its invite in the group's
encrypted room (`Syncing::jam_hosted`), and the other devices list it first in `nearby_jams`, on the web
too, for as long as it runs. It joins as any guest does.

## Links to a song, album or playlist

The share sheet's **Open in nori** makes a link that opens the item in the receiver's nori
(`crates/core/src/share.rs`). The switch is on until someone turns it off in the sheet, which is the only
place it is set (`shareInNori`). Off, the sheet gives the server's own public link, as before.

```
https://<page>/share#t=<s|a|p>&i=<id>&n=<name>[&u=<public link>]
nori://share?t=<s|a|p>&i=<id>&n=<name>[&u=<public link>]
```

`<page>` is where a jam invite's page is (`nori_remote::link_pages`): the public player for the public
sync server, otherwise the sync server's own address. The link names the kind, the id, the name and the
server's public link when the server made one. A server that makes no public link still gets a nori
link, without `u`. Everything sits after `#`, so no server learns what a link names, and making the link
asks the sync server nothing.

Anyone can write such a link. `Shared::parse` refuses an unknown kind, an empty id and values that are
too long, and it keeps `u` only when it is an `http` or `https` address that is not itself a link nori
opens. The pages show every value as text. [The sync server's page](https://github.com/norifm/nori-sync/blob/main/PROTOCOL.md#the-share-page)
and the web player offer **Open in nori** and, with `u`, **Play in the browser**. Both pages try the
installed app by themselves where a browser stays silent when no app takes the link
(`web/src/state/handover.ts` holds the rule and the browsers it was checked in).

A client gives a link from outside to `Client::shared_at`, or to `shared_elsewhere` when no profile is
open:

| Answer | What the client does |
|---|---|
| `Here` | Opens the album or playlist page in that source. A song opens its album |
| `Elsewhere` with a public link | Opens it in the browser and says the item isn't in this library |
| `Elsewhere` without one | Says the item isn't in this library |

`Here` means the open profile holds an item with that id and the same name, compared without case or
surrounding space. An id alone is not enough, because two servers number their items alike. A group
asks each member. The lookup is one read by id per source, answered from the kept page when there is one.

A web host serves the player at `/share` exactly. Navidrome's own shares live under `/share/`.

## What a client does

The client owns the sockets, the screens and the words. It makes one `Syncing` when the app starts,
with its `Sockets`, its `SyncClient` and its `Reach`, and calls these:

| Moment | Call |
|---|---|
| A socket heard a frame, or ended | `frame`, `ended` |
| The `sync` or `syncServer` setting changed | `settings_changed` |
| nori came on screen or left it, started or stopped playing | `foreground`, `playing` |
| The playback engine wakes on any client | `woke` for background keep-alives and jam share renewal |
| A screen shows where sync stands | `state` (`SyncState`) |
| Pairing on the new device | `pair_show`, then `pairing` shows the code |
| A link opened from outside the app | `is_pairing_code`, then the pairing screen takes it. `nori_core::share::is_share_link`, then [the item opens](#links-to-a-song-album-or-playlist) |
| Pairing on the other device | `pair_take`, then `pairing` asks to confirm, `pair_confirm` |
| Pairing on the new device, once the other took its code | `pairing` shows `Join`, `pair_join` |
| A conflict's or a removal's notice | Its button calls `use_other` |
| Stopping a pairing | `pair_cancel` |
| The device list | `devices` |
| The kept copy switch | `keeps_copy`, `keep_copy` |
| The sync server's auth key, shown and typed | `auth_key`, `set_auth_key`, which answers whether it was a whole key |
| Unpair another device | Confirm the selected name, then call `remove_device` with its ID. Wait for the list to change. |
| Unpair this device | `reset_notice`, then `reset` |
| Merge offers | `offers`, `merge`, `keep_apart` |
| Sync this profile | `synced`, `sync_off` |
| A sign-in to a profile | `Client::synced_sign_in` |
| Plugins the profiles need | `needed_plugins`, then `Kinds::install_needed` |
| A pairing screen opened or closed | `pair_look`, then `nearby` lists the waiting devices |
| Devices or Join a Jam opened or closed | `jam_look`, then `nearby_jams` lists the jams shown nearby |
| Show to people nearby, on the jam's sheet | `Remote::jam_nearby`; `JamView::nearby` says whether it is on |
| A session's remote control | Hand the `Syncing` to the session (`nori_host::session::Open::sync`, Android's `Remote` constructor) |

`SyncClient` hears what to do:

- `profiles`: sync changed the saved profiles. Forget a removed profile's rows, and open the profile in
  use again when it changed. A device of the group can also ask this one to open a profile.
- `event`: something to word.
- `changed`: `state`, `pairing` or `devices` changed. A device that came online or left counts.

These calls never come while sync holds its lock, so they may call it back. None comes before
`Syncing::new` returns.

### Each client

| Client | Sockets | Reach | Where it is made | Its calls |
|---|---|---|---|---|
| Android | OkHttp, `Http.sockets` (the one pool, no profile's TLS) | Phone | `sync/Sync.kt`, started in `Nori.warmUp` | uniffi, and `RustPlayerJni.syncWakes` lends the engine's wakes |
| Desktop | `nori_http::WebSockets` | Computer | `App::sync` in `crates/desktop/src/app.rs` | Rust |
| Terminal | `nori_http::WebSockets` | Computer | `Runner::sync` in `crates/cli/src/runner.rs`, and `nori-cli --sync` (`sync_control.rs`) for scripts | Rust |
| iPhone | `nori_http::WebSockets` | Phone | `crates/ios/src/sync.rs` | `nori_ios_sync_*` in `nori_ios.h` |
| Web | The browser's WebSocket in the worker | Computer | `crates/web/src/sync.rs` | The worker's `sync_*` calls |

The keep-alive differs where the platform forces it. `nori-http` sends a WebSocket ping. OkHttp sends
pings only on a timer of its own, and a browser cannot send them. So Android and the web send the text
`ping`, which the server answers with `pong`.

`nori-http`'s sockets go through the proxy the environment names (`HTTPS_PROXY`, `ALL_PROXY`, and
`NO_PROXY`), by CONNECT, with ureq's TLS and Mozilla's roots. A profile's proxy, certificate and
self-signed switch do not apply: the sync server is no profile's server.

On a browser reload, the startup worker reads the saved group immediately and gives the
player 750 ms to take over its connection. If the tab stays on the startup worker, it joins
the group itself. The player, new pairings and user commands skip that wait.

A client tells sync whether nori is on screen and playing. Android does it from `MainActivity` and the
playback service. The iPhone does it from its foreground and background calls and its engine's state.

Every client has the pairing screens: Your devices, Pair a device, Sync this profile and the merge
offers. Their first run ends with Pair a device while the device is in no group:
`setup_steps(_, pairs)` makes `SetupStep::Pair` its last step. The sync server shows with it, as Your
devices has it. In no group, Pair a device offers the address and the auth key under its code, for a device
that joins by them alone. Their welcome offers Pair a device too, so a new device can take its profiles
from another before it has any.

The sync server is one of two, picked by name: nori's or the user's own. `Syncing::server_in_use` says which
a screen shows. A server of the user's own counts once its address is in, so a screen keeps that pick to
itself until then. `use_own_server` takes the address and auth key as typed and says which of them doesn't
read. While the group has other devices, its server is `fixed`: the screens show it alone. A device alone in
its group takes the group to the server picked next, with a new key. If the previous server is
offline, the device saves the cleanup request and retries when it can reach that server.

The switch for the encrypted copy shows before any pairing too. `Syncing::keep_copy` keeps the answer in
`syncKeepCopy` for a group this device starts, and turns the copy of the group it is in on or off.

The terminal's screens are `crates/cli/src/pairing.rs` (what it shows, and the sheet's stage for each
`PairingView`), Your devices in `settings_view.rs` and the sheet in `ui.rs`. It draws the QR code in half
blocks, as the jam invite does, and copies the link through the terminal itself (OSC 52). Its Join a jam
sheet lists the jams nearby above the link (↑ ↓ and enter), and the jam's settings turn Show to people
nearby on and off (`n`).

The web client's are `pages/Devices.svelte`, `ui/PairDevice.svelte` and `ui/SyncServer.svelte` over
`state/sync.svelte.ts`, which reads the worker's `sync_state` again whenever sync says something changed.
A browser has no local network, so its sheet lists no device waiting nearby. It runs no plugins, so Your
devices lists none that profiles need. A plugin's profile shows as unavailable there.

The iPhone's are in `iphone/App/Settings/Devices.swift` over `nori_ios_sync_*`. Its Settings › Devices leads to Your
devices, and a swipe on a profile sets Sync this profile. Its Bonjour lists devices waiting nearby.

After the update that made devices pair, the app asks once, as it opens, to pair this device: which sync
server, the encrypted copy, and Pair a device or Later. The migration decides who is asked and records
`syncV2Notice` before dropping the old LAN keys: a device that paired, hosted a Jam or saved the profile to
return to after joining one, and any with remote control on and a Subsonic profile. Devices signed in to one
server found each other without pairing and left no other trace. Remote control was on by default, so
some who never used it are asked too. A device already in a group is not. Closing the app without answering
asks again at the next start.
Existing sync groups keep their keys. Update the relay to protocol v3 before updating clients.
Music servers need no changes.

A paired device uses its group's server. The `syncServer` setting names the server a new code is made
on: nori's own unless another is named. The first pairing makes the group on the server picked on the
device that lets the other in, or on the code's when it picked none: a new device names nori's until its
user says otherwise. With `sync` off, nothing connects and pairing answers
`SyncOff`.

## Tests

`cargo test -j4 -p nori-sync` runs two or three devices through the in-memory hub. The tests pair them,
sync them, and move the server's clock by hand, with no network and no sleeping. `syncing/tests.rs` runs
whole devices, each on a simulated executor, through a stand-in server that speaks the protocol over
the hub (`HubSockets`). They pair, sync both ways, lose a socket with and without a close
event, move between networks and meet the daily wall. A phone
playing with the screen off has no timer waiting. Other crates' tests use `hub.rs` through the
`testing` feature. `nori-backup` does, and `crates/core/tests/remote.rs` runs remote control through it,
counting binary messages sent to the relay (`HubSockets::sent`) separately from keepalives.

`short/tests.rs` runs the short code's threat cases: a wrong code, a replayed message, a server that
swaps or changes messages, a second device racing the first, an expired code, the rotation cap and the
hub's join limit. `tools/sync-check.sh` pairs two terminals by a typed short code, then checks a wrong
code and a code nobody shows through the real server.

Run `cargo test -j4 -p nori-core --test core remote::paired_files_browse_play_seek` to exercise
the same library over a direct connection and the encrypted relay. The test refuses direct
reads, drops the first large response, varies latency and verifies that the owner keeps playing
when a transfer cannot reach the files. This models application message loss and connection
failures. TCP handles individual packet retransmissions below the WebSocket interface.
