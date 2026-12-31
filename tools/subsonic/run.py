#!/usr/bin/env python3
"""Exercise nori's Subsonic client against fresh servers with generated music."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from http.client import HTTPException
from importlib import import_module
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import traceback
from urllib.parse import urlencode
from urllib.request import urlopen


ROOT = Path(__file__).resolve().parents[2]
TEST = "subsonic::server"
SERVERS = ("navidrome", "gonic", "airsonic", "ampache", "lms", "supysonic", "octo", "subtidal")


def docker(*args):
    return subprocess.check_output(["docker", *args], text=True, timeout=300).strip()


class Server:
    docker = staticmethod(docker)

    def __init__(self, resources, music):
        self.resources = resources
        self.music = music

    def run(self, image, port, *options, command=()):
        self.container = docker("create", "-p", f"127.0.0.1::{port}", "-v", f"{self.music}:/music:ro",
                                *options, image, *command)
        self.resources.callback(docker, "rm", "-fv", self.container)
        docker("start", self.container)
        return "http://" + docker("port", self.container, str(port))

    def stop(self):
        docker("stop", self.container)

    def wait_for(self, predicate, timeout=90):
        end = time.monotonic() + timeout
        last = None
        while time.monotonic() < end:
            try:
                if predicate():
                    return
            except (OSError, HTTPException) as error:
                last = error
            if docker("inspect", "-f", "{{.State.Running}}", self.container) != "true":
                raise RuntimeError("Server exited during setup") from last
            time.sleep(0.5)
        raise TimeoutError(f"Server was not ready in {timeout}s") from last

    def track(self, library, artist, album, number, title):
        path = library / artist / album / f"{number:02} {title}.mp3"
        path.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i",
                        f"sine=frequency={330 * number}:duration=8", "-metadata", f"title={title}",
                        "-metadata", f"artist={artist}", "-metadata", f"album={album}",
                        "-metadata", f"track={number}", "-metadata", "genre=Rock", str(path)], check=True)
        return path


def build():
    # Cargo reports the executable even with a custom target dir.
    command = ["tools/with-resource.py", "build", "cargo", "test", "--locked", "-p", "nori-http",
               "--test", "http", "--no-run", "--message-format=json-render-diagnostics"]
    lines = subprocess.check_output(command, cwd=ROOT, text=True).splitlines()
    for line in lines:
        message = json.loads(line)
        binary = message.get("executable")
        if binary and message["target"]["name"] == "http":
            # libtest exits successfully even if a stale filter selects no tests.
            tests = subprocess.check_output([binary, "--list", "--ignored"], text=True)
            if f"{TEST}: test" not in tests.splitlines():
                raise RuntimeError(f"Missing integration test {TEST}")
            return binary
    raise RuntimeError("Cargo did not build the HTTP integration tests")


def check(name, build_result):
    print(f"Starting {name}", flush=True)
    with ExitStack() as resources:
        music = Path(resources.enter_context(tempfile.TemporaryDirectory())) / "music"
        server = Server(resources, music)
        track = server.track(music, "Nori Quartet", "Test Signals", 1, "Beacon")
        server.track(music, "Nori Quartet", "Test Signals", 2, "Lantern")
        base, user, password = import_module(name).start(server)
        query = urlencode(dict(u=user, p=password, v="1.15.0", c="fixture", f="json", query=""))

        def scanned():
            with urlopen(f"{base}/rest/search3?{query}", timeout=5) as response:
                result = json.load(response)["subsonic-response"]
            found = result.get("searchResult3") or {}
            return {"Beacon", "Lantern"} <= {song["title"] for song in found.get("song") or []}

        if name == "subtidal":
            print("Subtidal is ready for the sign-in check", flush=True)
        else:
            server.wait_for(scanned)
            print(f"{name} scanned the fixture", flush=True)
        if build_result is not None:
            binary = build_result.result()
            env = dict(os.environ, NORI_TEST_SERVER=name, NORI_TEST_URL=base, NORI_TEST_USER=user,
                       NORI_TEST_PASSWORD=password, NORI_TEST_TRACK=str(track))
            subprocess.run([binary, "--ignored", "--exact", TEST, "--nocapture"],
                           cwd=ROOT, env=env, timeout=180, check=True)


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--parallel", action="store_true", help="check two isolated servers at a time")
    parser.add_argument("--setup-only", action="store_true", help="check the fixtures without building or running nori")
    parser.add_argument("servers", nargs="*", metavar="SERVER", help=", ".join(SERVERS))
    options = parser.parse_args()
    for name in options.servers:
        if name not in SERVERS:
            parser.error(f"unknown server {name}")
    servers = options.servers or SERVERS
    if options.parallel and not options.servers:
        # Hide the JVM and database startup behind compilation.
        servers = sorted(servers, key=lambda name: name not in ("airsonic", "ampache"))
    failures = []
    with ThreadPoolExecutor(max_workers=1) as compiler:
        binary = None if options.setup_only else compiler.submit(build)
        if binary and not options.parallel:
            binary.result()
        # At most two live fixtures, even after the compiler finishes.
        with ThreadPoolExecutor(max_workers=2 if options.parallel else 1) as pool:
            checks = [(name, pool.submit(check, name, binary)) for name in servers]
            if binary:
                try:
                    binary.result()
                except Exception:
                    for _, pending in checks:
                        pending.cancel()
                    raise
            for name, result in checks:
                try:
                    result.result()
                except Exception:
                    failures.append(name)
                    traceback.print_exc()
    if failures:
        sys.exit("Failed servers: " + ", ".join(failures))
