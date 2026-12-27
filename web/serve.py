#!/usr/bin/env python3
"""Serves web/dist and proxies Subsonic calls and jam media, so the page and the API share one origin
(no CORS). For development only: python3 web/serve.py [--port 8080] [--server http://localhost:4533]
[--log] [--kbps N] [--files-kbps N] [--delay MS] [--octo] [--sync http://localhost:3030]. --log prints each API request (endpoint, range,
status); --kbps sends the API's answers (songs) at most that fast, --files-kbps the client's own files, and
--delay waits before each API request, as a slow network would. --octo answers for part of a shared song as
octo-fiesta does: that part, labeled as the whole file. --sync carries a nori-sync server on this address, as
the container does: the page syncs there and opens jam invitations. /plugin-http carries a plugin's requests,
which browsers won't send themselves: it is what a server gives the page for plugins that reach other sites."""
import argparse
import http.server
import ipaddress
import json
import re
import socket
import threading
import time
import urllib.parse
import urllib.error
import urllib.request
from pathlib import Path

DIST = Path(__file__).resolve().parent / "dist"
TYPES = {".js": "text/javascript", ".wasm": "application/wasm", ".css": "text/css", ".html": "text/html", ".woff2": "font/woff2"}
# The twins web/build.sh writes, the best first.
ENCODINGS = (("br", ".br"), ("gzip", ".gz"))


def public_https(url):
    """Whether a plugin may reach `url`: HTTPS to public addresses only."""
    parts = urllib.parse.urlsplit(url)
    if parts.scheme != "https" or not parts.hostname:
        return False
    try:
        found = socket.getaddrinfo(parts.hostname, parts.port or 443, proto=socket.IPPROTO_TCP)
    except OSError:
        return False
    return all(ipaddress.ip_address(a[4][0]).is_global for a in found)


def jam_media(path):
    """The same signed media as web/docker/entrypoint.sh. The /share page itself opens the player."""
    return re.match(r"^/share/(?:[^/]+/m3u$|s/|img/)", path.split("?", 1)[0]) is not None


def handler(server, log, kbps, files_kbps, delay_ms=0, octo=False, sync=None):
    class Handler(http.server.SimpleHTTPRequestHandler):
        encoding = None

        def end_headers(self):
            # A new build is seen at the next load.
            self.send_header("Cache-Control", "no-cache")
            if self.encoding:
                self.send_header("Content-Encoding", self.encoding)
                self.send_header("Vary", "Accept-Encoding")
            super().end_headers()

        def translate_path(self, path):
            file = Path(super().translate_path(path))
            # The pages a jam invitation and a nori link open are the player's, as its hosts serve them.
            if path.split("?")[0].split("#")[0] in ("/jam", "/share"):
                file = DIST / "index.html"
            if file.is_dir():
                file /= "index.html"
            accepted = self.headers.get("Accept-Encoding", "")
            for encoding, suffix in ENCODINGS:
                twin = file.with_name(file.name + suffix)
                if encoding in accepted and twin.is_file():
                    self.encoding = encoding
                    return str(twin)
            return str(file)

        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=str(DIST), **kwargs)

        def copyfile(self, source, outputfile):
            self.paced(source.read, outputfile.write, files_kbps)

        def paced(self, read, write, kbps):
            started, sent = time.monotonic(), 0
            try:
                while chunk := read(16 * 1024):
                    write(chunk)
                    sent += len(chunk)
                    if kbps:
                        time.sleep(max(0.0, started + sent * 8 / (kbps * 1000) - time.monotonic()))
            except (BrokenPipeError, ConnectionResetError):
                pass

        def guess_type(self, path):
            file = Path(path).with_suffix("") if self.encoding else Path(path)
            return TYPES.get(file.suffix, super().guess_type(path))

        def do_GET(self):
            if self.path.startswith("/plugin-http"):
                return self.plugin_http()
            if self.path.startswith(("/rest/", "/nori/")) or jam_media(self.path):
                return self.forward()
            if sync and self.path.startswith("/room/"):
                return self.room()
            if sync and self.path == "/nori-config.json":
                return self.config()
            super().do_GET()

        def do_POST(self):
            if self.path.startswith("/plugin-http"):
                return self.plugin_http()
            self.forward()

        do_PUT = do_PATCH = do_DELETE = lambda self: self.plugin_http()

        def do_HEAD(self):
            if self.path.startswith("/plugin-http"):
                return self.plugin_http()
            if jam_media(self.path):
                return self.forward()
            super().do_HEAD()

        def config(self):
            data = json.dumps({"syncServer": True}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def room(self):
            """The sync server's WebSocket: this request as it came, then the bytes both ways until either ends."""
            self.close_connection = True
            at = urllib.parse.urlsplit(sync)
            with socket.create_connection((at.hostname, at.port or 80)) as there:
                there.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                there.sendall(f"{self.requestline}\r\n{self.headers}".encode())

                def pass_on(source, sink):
                    try:
                        while data := source(64 * 1024):
                            sink.sendall(data)
                        sink.shutdown(socket.SHUT_WR)
                    except OSError:
                        pass

                back = threading.Thread(target=pass_on, args=(there.recv, self.connection), daemon=True)
                back.start()
                pass_on(self.rfile.read1, there)
                back.join()

        def plugin_http(self):
            query = urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query, keep_blank_values=True)
            if "ping" in query:
                self.send_response(204)
                self.send_header("X-Plugin-Http", "1")
                self.end_headers()
                return
            length = int(self.headers.get("Content-Length") or 0)
            body = self.rfile.read(length) if length else None
            # A custom header: another site's page can't send one without a preflight, which fails here.
            sent = self.headers.get("X-Plugin-Headers")
            url = query.get("to", [""])[0]
            if sent is None or not public_https(url):
                self.send_error(403)
                return
            request = urllib.request.Request(url, data=body, headers=dict(json.loads(sent)), method=self.command)
            try:
                answer = urllib.request.urlopen(request, timeout=60)
            except urllib.error.HTTPError as e:
                answer = e
            except OSError:
                self.send_error(502)
                return
            data = answer.read()
            self.send_response(answer.status)
            for k, v in answer.headers.items():
                if k.lower() not in ("transfer-encoding", "connection", "content-encoding", "content-length", "set-cookie"):
                    self.send_header(k, v)
            # Marks the answer as the asked site's, not a page of a server without this route.
            self.send_header("X-Plugin-Http", "1")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(data)

        def forward(self):
            length = int(self.headers.get("Content-Length") or 0)
            body = self.rfile.read(length) if length else None
            keep = {k: v for k, v in self.headers.items() if k.lower() in ("range", "content-type", "accept", "x-nd-authorization", "origin")}
            request = urllib.request.Request(server + self.path, data=body, headers=keep, method=self.command)
            time.sleep(delay_ms / 1000)
            try:
                answer = urllib.request.urlopen(request, timeout=60)
            except urllib.error.HTTPError as e:
                answer = e
            mislabeled = octo and answer.status == 206 and jam_media(self.path)
            self.send_response(200 if mislabeled else answer.status)
            for k, v in answer.headers.items():
                if mislabeled and k.lower() == "content-range":
                    continue
                if k.lower() in ("content-type", "content-range", "content-length", "accept-ranges", "cache-control", "last-modified", "etag", "access-control-allow-origin", "access-control-expose-headers"):
                    self.send_header(k, v)
            if answer.headers.get("Content-Length") is None:
                self.send_header("Connection", "close")
                self.close_connection = True
            self.end_headers()
            if log:
                # Signed media paths contain the access token even without a query string.
                path = "/share/…" if jam_media(self.path) else self.path.split("?")[0]
                print(f"{time.time():.2f}", self.command, path, self.headers.get("Range") or "", answer.status, flush=True)
            # Passed on as it comes, so a song streams.
            self.paced(answer.read1, self.wfile.write, kbps)

        def log_message(self, *args):
            pass

    return Handler


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8080)
    parser.add_argument("--server", default="http://localhost:4533")
    parser.add_argument("--log", action="store_true")
    parser.add_argument("--kbps", type=int, default=0)
    parser.add_argument("--files-kbps", type=int, default=0)
    parser.add_argument("--delay", type=int, default=0)
    parser.add_argument("--octo", action="store_true")
    parser.add_argument("--sync")
    a = parser.parse_args()
    print(f"http://localhost:{a.port} (API from {a.server})", flush=True)
    # Home asks for its covers all at once; Python's default listen queue of 5 drops some.
    http.server.ThreadingHTTPServer.request_queue_size = 256
    http.server.ThreadingHTTPServer(("127.0.0.1", a.port), handler(a.server.rstrip("/"), a.log, a.kbps, a.files_kbps, a.delay, a.octo, a.sync)).serve_forever()


if __name__ == "__main__":
    main()
