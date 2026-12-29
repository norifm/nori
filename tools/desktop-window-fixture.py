"""A loopback Subsonic server for desktop-window-check.sh: one album to play, and enough to fill a page."""

import io
import json
import math
import struct
import sys
import wave
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit


work = Path(sys.argv[1])
seconds = 120
audio = io.BytesIO()
with wave.open(audio, "wb") as wav:
    wav.setparams((1, 2, 16000, 0, "NONE", ""))
    cycle = struct.pack("<32h", *(int(2000 * math.sin(math.tau * i / 32)) for i in range(32)))
    wav.writeframes(cycle * (500 * seconds))
track = audio.getvalue()
song = dict(id="tone", title="Tone", artist="nori", albumId="window", album="Window",
            duration=seconds, suffix="wav", contentType="audio/wav", size=len(track))
album = dict(id="window", name="Window", artist="nori", songCount=1, song=[song])
# The Albums page, long enough to scroll.
albums = [dict(id=f"album{i}", name=f"Album {i}", artist="nori", songCount=1) for i in range(300)]


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        url = urlsplit(self.path)
        method, query = url.path, parse_qs(url.query)
        if method == "/rest/stream":
            return self.stream()
        if method == "/rest/ping":
            # The desktop checks the server once the profile is open.
            (work / "ready").touch()
        response = {"status": "ok", "version": "1.16.1"}
        if method == "/rest/getAlbum":
            response["album"] = album
        elif method == "/rest/getSong":
            response["song"] = song
        elif method == "/rest/search3":
            # The top result leaves its section. Keep a second song for Down to visit before Albums.
            top = dict(song, id="window-song", title="Window")
            response["searchResult3"] = {"album": [album], "song": [top, song]}
        elif method == "/rest/getAlbumList2":
            offset, size = int(query.get("offset", ["0"])[0]), int(query.get("size", ["10"])[0])
            response["albumList2"] = {"album": albums[offset:offset + size]}
        body = json.dumps({"subsonic-response": response}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def stream(self):
        # The engine can read the WAV in byte ranges.
        start, end = 0, len(track)
        if "Range" in self.headers:
            first, last = self.headers["Range"][6:].split("-")
            start = int(first)
            if last:
                end = min(end, int(last) + 1)
            if start >= end:
                return self.send_error(416)
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{end - 1}/{len(track)}")
        else:
            self.send_response(200)
        self.send_header("Content-Type", "audio/wav")
        self.send_header("Content-Length", str(end - start))
        self.end_headers()
        self.wfile.write(memoryview(track)[start:end])


with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
    (work / "url").write_text(f"http://127.0.0.1:{server.server_port}")
    server.serve_forever()
