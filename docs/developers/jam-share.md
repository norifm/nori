# How a Jam delivers audio

Each listener automatically uses the first working route when they choose to listen along.
If other routes fail, the app asks the listener **Use P2P for this Jam?** Accepting asks the host for permission.
The host’s answer applies to all listeners who need P2P in this Jam. Each listener decides separately.
Both devices wait for permission before discovering addresses. Joining and requesting songs work without P2P.

- A matching saved profile plays from the listener’s own server account. The provider and server base must
  match, including any reverse proxy path. The listener signs requests with the saved profile’s own address.
- A listener without access can request a share. Navidrome can share a playlist or individual tracks.
  Airsonic-Advanced can expose a signed stream in a track’s public player. A public web page alone is
  insufficient. Older listeners still get a share without requesting it.
- The local network can carry audio when both devices can reach each other.
- A [private sync server](https://github.com/norifm/nori-sync#relay-jam-audio) can serve audio.
  The host checks membership and the queue sequence before authorizing a range. With a matching
  Subsonic or Jellyfin login, the relay fetches the original audio itself. It sees the profile
  addresses, song ID and audio. Otherwise the host uploads encrypted bytes and includes the key
  in each listener’s private reply. Both routes use short-lived tickets. Listeners asking for the
  same range within 30 seconds can reuse one transfer.
- For Subsonic or Jellyfin, edit the host’s profile and open **Advanced** to provide a separate Jam guest
  username and password. Leave both blank to disable this fallback. Use a restricted account with its own
  password and an HTTPS server address. The credentials stay on this hosting device during profile sync.
  An admitted listener can request a reusable Subsonic token or Jellyfin session. Removing someone from
  a Jam cannot revoke access they already received. Disable the guest account and revoke its sessions on
  the server to cut off access.
- With WebRTC, each listener requests byte ranges from the host over a separate data channel.
  Each active listener costs host upload. The two devices can see each other’s IP addresses.

Opening a link or scanning a QR code uses the host’s sync server for that Jam, even with device sync
off. It leaves the listener’s pairing and server settings alone. The public sync service carries
encrypted messages for playback timing and connection setup. It has no audio endpoint.

WebRTC uses STUN for address discovery. Set `NORI_JAM_STUN` at build time to a self-hosted STUN URI or
an empty string for host candidates only. The default is `stun:stun.cloudflare.com:3478`. There is no TURN
relay. Some networks will allow requests only. Plugin playback still follows the plugin’s declared policy.

On native clients, [nori-peer](../../crates/peer/src/native.rs) supplies UDP sockets, STUN
discovery and timers to str0m. A blocked STUN server leaves local addresses usable. The web
client uses the browser's data channel. Both send ordered 16 KiB frames on negotiated channel 0.

The resolver and its connection lifetime live in `crates/core/src/remote/room.rs` and its submodules.
Range requests use queue sequences. All routes feed the same playback clock, including after a seek.

## Navidrome playlist shares

A jam's guests on a Navidrome profile get the music straight from the host's server, with no account. The
host's app keeps one hidden playlist and one public share of it for the jam, and tells the guests each
song's public address. This page is for the people who wire jams to it. The share is in
`crates/core/src/jam_share.rs`, and the Subsonic calls it makes are in
`crates/core/src/providers/subsonic/sharing.rs`.

### The moments of a jam

The jam drives one `JamShare` from the host's `Client`. Each moment is one call:

| Moment | Call | What the server gets |
|---|---|---|
| Remote control starts on the profile | `Client::clean_jam_leftovers` | Delete this device's unfinished shares and playlists |
| A listener needs a share | `Client::start_jam_share` | A ping, a playlist named `nori-jam-<8 hex>`, and one share of it |
| A song becomes current or next | `JamShare::add` | The song added to the end of the playlist |
| A song leaves those two slots | `JamShare::remove` | One copy of the song taken out of the playlist |
| The host's audio wakes | `JamShare::woke` | The share's expiry extended, at most once per 10 minutes |
| The jam ends | `JamShare::end` | The share and the playlist deleted |

The jam numbers its queue entries, and `add` and `remove` take that number. What becomes of each entry
comes back to the jam's `JamShareHeard` as a `JamShareEvent`:

- `Song { entry, state }`: the entry is `Preparing`, `Ready` with its address and cover address, or
  `Skipped` with a `Skip` reason. The share tells an entry again only when its state changed.
- `Fetch { how }`: how guests fetch the songs, told once, from the first song shared. See
  [How a guest fetches](#how-a-guest-fetches).

The core says no words. The jam's clients word the states and the reasons.

## Starting

`start_jam_share` pings the server first. If the answer's `type` is not `navidrome`, the start returns
`ShareError::NotNavidrome` and makes nothing. The ping passes through octo-fiesta to the Navidrome
behind it, so a profile on octo-fiesta counts as Navidrome.

A Navidrome with sharing off answers the share calls with HTTP 501. The start then deletes its playlist
and returns `ShareError::Off`. Its `off_by_default` is true when the server is older than 0.63.0, where
sharing is off unless the admin turned it on. The jam can then tell the host what to do.

The share lasts 30 minutes. Only the host's audio extends it: on a wake of the audio at least 10 minutes
after the last extension, `woke` extends it to 30 minutes from then. So a host that died or stopped
playing leaves the share open for at most 30 minutes. No timer runs, and a profile that never hosts a
jam sends no request.

## Addresses and covers

A share names the address that Navidrome believes it has. Behind octo-fiesta, that is the address
octo-fiesta uses to reach Navidrome, which guests cannot reach. So the share keeps only the path from
`/share/` on, and puts it after the profile's first address (`Client::public_address`).

After each change to the playlist, the share reads the share's public `m3u` list. Each address ends in
Navidrome's token, whose claims name the song it streams (`id`). The share tells a song's address only
when the token names that song, so an address never goes to the wrong song, whatever order the list
has. One lock keeps the share's own edits and reads in order.

A song's address holds the share's expiry as it was when the address was made. So after each extension
the share tells every entry's new address. An address that a guest holds stays good for 20 more minutes.

A cover address comes from `getAlbumInfo2`, asked once per album and put after the profile's address in
the same way. An album with no public cover gives `cover: None`, and the jam sends a small picture instead.

## Provider songs

`add` with a provider's song adds its `ext-` id to the playlist. In answer, octo-fiesta
downloads the song into the library, waits for the library scan, and adds the library song. The entry is
`Preparing` meanwhile. Afterwards `getSong` on the `ext-` id gives the library song, which is shared like
any other.

Only add a provider's song that the host accepted: adding it makes the server download it.

| octo-fiesta answers | The share does |
|---|---|
| OK | Shares the library song |
| Error 70: the song arrived, but no scan listed it | Adds it once more after 35 s, then skips it with `Skip::NotInLibrary` |
| Error 10: the provider failed | Skips it with `Skip::ProviderFailed` |
| No answer within 150 s, or anything else | Skips it with `Skip::Failed` |

The 35 s wait is for octo-fiesta's next scan. The 150 s cover the download and octo-fiesta's wait for the scan, which it starts at most once every
30 s. In a run with YouTube Music songs, an add took 2 to 4 s, or about 32 s inside the 30 s of another.

## Ending and leftovers

`end` stops updates and deletes the share and playlist. A stream already open can finish.
New requests for the share get 404. If Navidrome finishes creating a share after its jam ends,
nori deletes it even if the host has already started another jam.

The profile database records each playlist and share under the device that created it. The record
stays until both are gone. When remote control starts, `clean_jam_leftovers` reads this device's
records before it can host again. It removes those shares and playlists in the background.
Other clients can host their own jams on the same account.

## Hidden playlists

No list of playlists shows a jam's playlist. The Subsonic answer to `getPlaylists` leaves out every
playlist whose name starts with `nori-jam-` (`jam_share::is_jam_playlist`). Every client lists playlists
through `Read::PlaylistList`. So the playlists page, Home's shelves, the add-to-playlist picker and the
car leave it out, on every client.

## How a guest fetches

Through octo-fiesta, a request for part of a shared song gets that part as if it were the whole
file: status 200, and no `Content-Range`. Straight from Navidrome, it gets a correct 206. So the
host asks its own server: from the first song it shares, it asks for one byte (`Range: bytes=0-0`).

| Answer | `GuestFetch` |
|---|---|
| 206 | `FromAnyByte` |
| 200 with the whole file: a server that ignores ranges | `FromAnyByte` |
| 200 with one byte: a part labeled as the whole file | `WholeFromStart` |

nori has no other sign of octo-fiesta.

A guest that is told `WholeFromStart` answers true from `ByteSource::whole` for the host's addresses.
The engine then asks for such a song from its start only. It reads forward to where the song is wanted,
as it does with a server that ignores ranges. `Filling` does this for every client's loader, the web's too. The
fetch-ahead (`crates/engine/src/ahead.rs`) leaves such a song half way rather than ask for its rest, and
the player goes on with it. `Resolving` passes the question on to the byte source it wraps.

A browser hides `Content-Range` on an answer from another origin, which a share address is. The web
client reads each answer with `nori_engine::answer_span`. A 206 without a readable range starts at the
byte asked for, and the song's length is that byte plus `Content-Length`.

## Tests

`crates/core/src/jam_share/tests.rs` runs the share against an in-memory Navidrome, alone or behind
octo-fiesta, on a simulated clock (`nori_tasks::Native::simulated`). The engine's test
`a_song_opened_mid_way_plays_from_there_however_ranges_are_answered` plays a song opened mid-way from a
server that keeps ranges, ignores them, or labels a part as the whole file.
