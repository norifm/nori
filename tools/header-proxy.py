#!/usr/bin/env python3
"""A proxy in front of a Subsonic server that lets requests through by one header, as a reverse proxy
asking for a token does.

    tools/header-proxy.py <port> <upstream> '<Name>: <value>' [--refuse]

A request carrying the header with that value goes through; any other is answered 403. With --refuse it is
the other way round: a request carrying the header at all is refused, the rest go through. Each request is
one line on stdout, `OK|REFUSED <method> <path> [id=<id>]`. tools/feature-e2e.sh's group-headers section
puts a group's two members behind one of each and reads the lines: each member's requests carry its own
headers and no other's.
"""
import argparse
import http.client
import threading
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

cli = argparse.ArgumentParser(description="A proxy that lets requests through by one header.")
cli.add_argument("port", type=int)
cli.add_argument("upstream")
cli.add_argument("header", help="'Name: value'")
cli.add_argument("--refuse", action="store_true", help="refuse the requests that carry the header instead")
ARGS = cli.parse_args()
UP = urllib.parse.urlsplit(ARGS.upstream)
NAME, VALUE = (part.strip() for part in ARGS.header.split(":", 1))
said = threading.Lock()


class Proxy(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def relay(self, method):
        n = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(n) if n else None
        carried = self.headers.get(NAME)
        passes = carried is None if ARGS.refuse else carried == VALUE
        url = urllib.parse.urlsplit(self.path)
        song = urllib.parse.parse_qs(url.query).get("id", [""])[0]
        with said:
            print("OK" if passes else "REFUSED", method, url.path + (f" id={song}" if song else ""), flush=True)
        if not passes:
            self.send_response(403)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        c = http.client.HTTPConnection(UP.hostname, UP.port or 80, timeout=120)
        c.request(method, self.path, body=body, headers={k: v for k, v in self.headers.items() if k.lower() not in ("host", "connection")})
        r = c.getresponse()
        data = r.read()
        c.close()
        self.send_response(r.status)
        for k, v in r.getheaders():
            if k.lower() not in ("transfer-encoding", "connection", "content-length"):
                self.send_header(k, v)
        # A HEAD's answer states the length of the body it leaves out.
        self.send_header("Content-Length", r.getheader("Content-Length", "0") if method == "HEAD" else str(len(data)))
        self.end_headers()
        if method == "HEAD":
            return
        try:
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError):
            self.close_connection = True

    def do_GET(self):
        self.relay("GET")

    def do_HEAD(self):
        self.relay("HEAD")

    def do_POST(self):
        self.relay("POST")


if __name__ == "__main__":
    ThreadingHTTPServer.daemon_threads = True
    ThreadingHTTPServer(("127.0.0.1", ARGS.port), Proxy).serve_forever()
