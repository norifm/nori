# Control nori from a launcher or script

Open a profile in the macOS or Linux desktop app and turn on **Settings → Library → Local API**.
Run this Python 3 example to read listening time in milliseconds and play count on this device
over the last seven days. An empty history returns `{"data":{"ms":0,"plays":0}}`.

```python
import json
import os
import socket

with socket.socket(socket.AF_UNIX) as client:
    client.settimeout(15)
    client.connect(os.path.expanduser("~/.nori-api/active"))
    client.sendall(b'{"op":"week"}\n')
    print(json.load(client.makefile()))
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

## Live updates

On a separate connection, send the plain text line `watch-player` or `watch-outputs` followed
by a newline. Keep the write side open. Each `changed` line means to fetch fresh state on a new
connection. Close the watch when the view closes. Watching outputs keeps device discovery active.

See the [request handler](../../crates/desktop/src/local_api.rs) for the full response fields.
