# Control nori from a launcher or script

Open a profile in the macOS or Linux desktop app and turn on **Settings → Devices → Local API**.
Run this Python 3 example to read listening time in milliseconds and play count on this device
over the last seven days. An empty history returns `{"data":{"ms":0,"plays":0}}`.

```python
import json
import os
import socket

def request(op, **fields):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(15)
        client.connect(os.path.expanduser("~/.nori-api/active"))
        client.sendall((json.dumps({"op": op, **fields}) + "\n").encode())
        with client.makefile() as reply:
            return json.load(reply)

print(request("week"))
```

Local API starts off. Enabling it lets **any process running as your user** read your library,
listening history and device names, control playback, and edit favorites and playlists.
It opens a Unix socket in a private directory. It does not open a network port. Requests can
still use your configured music services. Turn off Local API or close the profile to disconnect.
**Remote control and jams** is a separate setting for playback across devices.

## Requests

Open a new connection to `~/.nori-api/active` for each request. Send one UTF-8 JSON object
ending in a newline (16 KiB maximum including the newline). Read until EOF. Expect either
`{"data": ...}` or `{"error": "message"}`. A successful action returns `{"data":true}`.
If the connection drops, refresh the state before trying an edit again.

| `op` | Other fields | Result or action |
| --- | --- | --- |
| `now` | | Song, playing and buffering flags, device and position in milliseconds |
| `control` | `action` | `play`, `pause`, `toggle`, `next` or `previous` |
| `quick` | | Up to nine favorite playlists and recent albums |
| `search` | `query` | Songs, albums, artists and playlists |
| `openArtist` | Song `id`, optional `activation` | Bring nori forward and open the song's artist page |
| `openAlbum` | Song `id`, optional `activation` | Bring nori forward and open the song's album page |
| `play` | `id`, `mode` | `play`, `next` or `enqueue` |
| `queue` | Optional `start` | Up to 200 rows, current entry, total, revision and page offsets |
| `edit` | `revision`, `index`, `action` | `jump`, `remove`, `up` or `down` |
| `favorite` | Song `id`, boolean `on` | Set favorite status |
| `playlists` | | Editable playlists |
| `add` | Song `id`, playlist ID in `playlist` | Add a song |
| `devices` | | Output IDs, names and active state |
| `output` | `id` | Switch output. The empty string selects this computer |
| `week` | | Listening time (`ms`) and `plays` |
| `history` | Optional `after` | Most recent plays first. Pass `next` as `after` until null |

Treat music IDs as temporary. For example, send `{"op":"search","query":"Casiopea"}`,
then use a returned item's `id` in `{"op":"play","id":"…","mode":"next"}`.
Refresh the results if the selection expires. Queue edits need the row's `index` and the
response's `revision` because two rows can contain the same song.

## Open a song's artist or album

Use the `request` function above with a song from `now`, `queue`, `history` or `search`.
For example, with a song playing or paused, choose one of the two calls below.

```python
song = request("now")["data"]["song"]
if song:
    print(request("openArtist", id=song["id"]))
    # print(request("openAlbum", id=song["id"]))
```

Both operations leave playback and the queue alone. A reply of `{"data":true}` means nori
accepted the request. The page loads in the app.

On Wayland, a launcher can pass its fresh `XDG_ACTIVATION_TOKEN` as `activation` to request
focus. Without a token, nori shows a hidden window and asks the compositor for attention.
The compositor decides whether to grant focus.

Pass the temporary song ID exactly as returned. It identifies the source even when two
servers use the same song ID. A raw server ID, an expired selection, a non-song ID or an
unavailable source returns an error. If the song lacks the requested link, nori returns
an error without guessing from its artist or album name.

## Live updates

On a separate connection, send the plain text line `watch-player` or `watch-outputs` followed
by a newline. Keep the write side open. Each `changed` line means to fetch fresh state on a new
connection. Close the watch when the view closes. Watching outputs keeps device discovery active.

See the [request handler](../../crates/desktop/src/local_api.rs) for the full response fields.
