#!/usr/bin/env python3
"""Pairing and profile sync against a real sync server (the self-hosted program of the neighbouring
nori-sync checkout, or NORI_SYNC_ROOT), with nori-cli --sync instances that have no screen.

    tools/sync-check.sh                      # builds what it needs, then runs this
    python3 tools/sync-check.py NORI_CLI SYNC_SERVER_BINARY [--fixture-port PORT]

It starts the server on a free local port, pairs two devices through it, syncs a profile both ways, stops
the server and sees both come back when it starts again, and makes a third device meet a full group
room, which it shows as a refusal. Two more pair both ways round: each shows its code once and takes the
other's once. On a server with an auth key, two devices join by the key alone and keep a lost one out. Then
two paired terminals with a profile of the fixture Navidrome
(tools/dev-server.sh, on localhost:4533) play and control each other: through the server, and directly
once the server is gone; a profile that does not sync offers no device. A terminal then hosts a jam there
that two others join, ask in and leave. An unpaired guest listens through Navidrome's public share
and follows the host to the next song and into a pause. A jam moves to its host's other device and back
while a guest listens. With --android SERIAL it pairs
the app on that device (its debug build, driven by tools/app.sh) into a group, syncs a profile with it,
and controls it from a terminal and back. With --web URL it runs web/check/sync.mjs against the web client
served there (web/serve.py beside the fixture Navidrome), which pairs a browser with terminals both ways
round, web/check/jam.mjs, where two browsers play on each other and jam, and web/check/jam-sync.mjs, which
measures what a jam's guest hears beside its host; --shots DIR keeps sync.mjs's
screenshots. It stops everything it started.
"""
from contextlib import ExitStack, closing
import json
import os
import queue
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import wave
import time
import urllib.parse
import urllib.request
from pathlib import Path

import msgpack

HERE = Path(__file__).resolve().parent
TEST_APP = "dev.nori.music.synctest"
passed, failed = 0, 0


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def wait_until(what, secs, cond):
    """cond() until it gives something true, for at most secs: that value, or None."""
    end = time.monotonic() + secs
    while True:
        v = cond()
        if v:
            return v
        if time.monotonic() >= end:
            print(f"     (waited {secs}s for {what})", file=sys.stderr)
            return None
        time.sleep(0.2)


def check(name, ok):
    global passed, failed
    if ok:
        passed += 1
        print(f"  PASS  {name}")
    else:
        failed += 1
        print(f"  FAIL  {name}")


class Server:
    """The self-hosted sync server, with the limits the check needs."""

    def __init__(self, binary, port, data, members):
        self.binary, self.port, self.data, self.members, self.proc = binary, port, data, members, None
        self.auth_hash = None

    def new_auth_key(self):
        """An auth key, which the server asks for from its next start."""
        made = subprocess.run([self.binary, "auth-key"], capture_output=True, text=True, timeout=10).stdout
        self.auth_hash = re.search(r"NORI_SYNC_AUTH_HASH=([0-9a-f]{64})", made)[1]
        return re.search(r"\b(?:[2-9A-Z]{5}-){4}[2-9A-Z]{5}\b", made)[0]

    def start(self):
        env = dict(os.environ, NORI_SYNC_BIND="127.0.0.1", NORI_SYNC_PORT=str(self.port), NORI_SYNC_DATA=str(self.data),
                   NORI_SYNC_MAX_MEMBERS=str(self.members), NORI_SYNC_ROOMS_PER_MINUTE="1000")
        env.pop("NORI_SYNC_AUTH_HASH", None)
        if self.auth_hash:
            env["NORI_SYNC_AUTH_HASH"] = self.auth_hash
        self.proc = subprocess.Popen([self.binary], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
        up = wait_until("the sync server", 30, lambda: self.answers())
        if not up:
            sys.exit("the sync server did not start")

    def answers(self):
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{self.port}/", timeout=1) as response:
                return response.read().split() == [b"nori-sync", b"v3"]
        except OSError:
            return False

    def keeps_a_copy(self):
        """Whether a room's file holds a group's copy: one only opened is some 40 bytes."""
        return any(room.stat().st_size > 128 for room in Path(self.data).glob("*.room"))

    def stop(self):
        if self.proc:
            self.proc.terminate()
            self.proc.wait(10)
            self.proc = None


class Device:
    """One nori-cli --sync, its answers read as they come."""

    def __init__(self, cli, data, name):
        self.name = name
        self.proc = subprocess.Popen([cli, "--sync", "--data", str(data), "--name", name], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
        self.answers, self.told = queue.Queue(), []
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.proc.stdout:
            line = line.rstrip("\n")
            if line.startswith("told "):
                self.told.append(line[5:])
            else:
                self.answers.put(line)

    def ask(self, command):
        self.proc.stdin.write(command + "\n")
        self.proc.stdin.flush()
        try:
            return self.answers.get(timeout=20)
        except queue.Empty:
            sys.exit(f"{self.name} did not answer {command.split()[0]}")

    def state(self):
        return self.ask("state").split(" ", 1)[1]

    def until(self, what, secs, command, pattern):
        """Asks command until its answer matches pattern; the match or None, saying the last answer."""
        last = [""]

        def matched():
            last[0] = self.ask(command)
            return re.search(pattern, last[0])
        found = wait_until(f"{self.name}: {what}", secs, matched)
        if not found:
            print(f"     ({self.name} last said: {last[0]})", file=sys.stderr)
        return found

    def heard(self, song, *, after_ms=0):
        """Check that the expected file advances on this player, even if its display mirrors another."""
        title = song["title"]
        playing = rf"^output Playing (\d+) {re.escape(song['id'])} heard=true shown=\d+ fading=false bytes={song['size']}$"
        first = self.until(title, 20, "output", playing)
        if not first:
            return False

        def advanced():
            sample = re.match(playing, self.ask("output"))
            return sample and int(sample[1]) >= max(after_ms, int(first[1])) + 250

        return wait_until(f"{self.name} playing {title}", 10, advanced)

    def follows(self, host, song, after_ms):
        """Compare two playing outputs on the same machine after a discontinuity."""
        playing = rf"^output Playing (\d+) {re.escape(song['id'])} heard=true at_us=(\d+)$"
        gaps = []

        def measured():
            leading = re.match(playing, host.ask("output at"))
            following = re.match(playing, self.ask("output at"))
            if not leading or int(leading[1]) < after_ms or not following or int(following[1]) < after_ms:
                # Once playback starts, a dropout also fails the measurement.
                return bool(gaps)
            # Project both positions to the same instant at normal playback speed.
            elapsed_ms = (int(following[2]) - int(leading[2])) / 1000
            gaps.append(round(int(following[1]) - int(leading[1]) - elapsed_ms))
            return len(gaps) == 12

        complete = wait_until(f"{self.name} to follow {host.name}", 15, measured)
        worst = max(map(abs, gaps), default=0)
        print(f"     (guest minus host {gaps} ms, worst {worst} ms)")
        return complete and len(gaps) == 12 and worst <= 15

    def quit(self):
        if self.proc.poll() is not None:
            return
        try:
            self.proc.stdin.write("quit\n")
            self.proc.stdin.flush()
            self.proc.wait(10)
        except (OSError, subprocess.TimeoutExpired):
            self.proc.kill()


FIXTURE = "http://localhost:4533"


def fixture_up():
    try:
        with socket.create_connection(("127.0.0.1", urllib.parse.urlsplit(FIXTURE).port), timeout=1):
            return True
    except OSError:
        return False


def fixture_api(op, **params):
    query = urllib.parse.urlencode(dict(u="admin", p="admin", v="1.16.1", c="e2e", f="json", **params))
    with urllib.request.urlopen(f"{FIXTURE}/rest/{op}?{query}", timeout=10) as r:
        answer = json.load(r)["subsonic-response"]
    if answer["status"] != "ok":
        sys.exit(f"fixture Navidrome failed {op}")
    return answer


def fixture_song(title):
    result = fixture_api("search3", query=title, artistCount=0, albumCount=0)["searchResult3"]
    for song in result.get("song", []):
        if song["title"] == title:
            return song
    sys.exit(f"missing fixture song {title} (tools/dev-server.sh)")


def jam_shares():
    shares = fixture_api("getShares").get("shares", {}).get("share", [])
    return {s["id"] for s in shares if s.get("description", "").startswith("nori-jam-")}


def jam_playlists():
    items = fixture_api("getPlaylists").get("playlists") or {}
    return {p["id"]: p["songCount"] for p in items.get("playlist", []) if p["name"].startswith("nori-jam-")}


def pairing_code(device, *, short=False):
    """The code `device` shows. The link can be ready before the relay offers the short code."""
    pattern = r"^pairing Code \S+ (\S+)$" if short else r"^pairing Code (\S+)(?: \S+)?$"
    shown = re.match(pattern, device.ask("code")) or device.until("a short code" if short else "a code", 20, "pairing", pattern)
    return shown and shown[1]


def typed(short):
    """A short code as someone types it: small letters, spaces between the groups."""
    return short.lower().replace("-", " ")


def pair(old, new, by_short=False):
    """new shows a code, old takes it (its link, or its short code typed), and both confirm; whether both say so."""
    code = pairing_code(new, short=by_short)
    if not code:
        return False
    old.ask(f"take {typed(code) if by_short else code}")
    asked = old.until("what to confirm", 20, "pairing", r"^pairing Confirm .*words: (\[[^]]+\])")
    if not asked:
        return False
    join = new.until("the question", 20, "pairing", r"^pairing Join (\S+ \S+ \S+) ")
    if not join or join[1].split() != json.loads(asked[1]):
        return False
    old.ask("confirm keep")
    new.ask("join")
    return bool(new.until("paired", 20, "pairing", r"^pairing Paired$") and old.until("sent", 20, "pairing", r"^pairing Sent$"))


def main():
    global FIXTURE
    args = sys.argv[1:]
    def option(name):
        if name not in args:
            return None
        at = args.index(name)
        value = args[at + 1]
        del args[at:at + 2]
        return value
    android, web, shots = option("--android"), option("--web"), option("--shots")
    # Run the same checks through a local octo-fiesta in front of the fixture.
    port = option("--fixture-port")
    if port:
        FIXTURE = f"http://localhost:{int(port)}"
        if not fixture_up():
            sys.exit("fixture port is not listening")
    if android and not fixture_up():
        sys.exit("Android playback needs the local fixture (tools/dev-server.sh)")
    if len(args) != 2:
        sys.exit("usage: sync-check.py NORI_CLI SYNC_SERVER_BINARY [--fixture-port PORT] [--android SERIAL] [--web URL [--shots DIR]]")
    cli, server_binary = args
    work = Path(tempfile.mkdtemp(prefix="nori-sync-check."))
    port = free_port()
    server = Server(server_binary, port, work / "server", members=2)
    devices = []
    try:
        server.start()
        address = f"http://127.0.0.1:{port}"
        pixel, mac = Device(cli, work / "pixel", "Pixel"), Device(cli, work / "mac", "Mac")
        devices += [pixel, mac]
        for d in devices:
            d.ask(f"server {address}")
        pixel.ask("add Home http://music.example admin secret")
        check("two devices pair through the server", pair(pixel, mac))
        check("both are connected", pixel.until("connected", 20, "state", "Connected") and mac.until("connected", 20, "state", "Connected"))
        check("the new device has the profile", mac.until("the profile", 20, "profiles", r"^profiles Home$"))
        check("each lists the other online", pixel.until("the Mac online", 20, "devices", r"Mac:online") and mac.until("the Pixel online", 20, "devices", r"Pixel:online"))
        mac.ask("rename Home Music")
        check("a change on the new device reaches the first", pixel.until("the rename", 20, "profiles", r"^profiles Music$"))
        pixel.ask("add Work http://work.example me pw")
        check("and one on the first reaches the new one", mac.until("the new profile", 20, "profiles", r"^profiles Music,Work$"))
        server.stop()
        check("a dropped connection waits quietly", pixel.until("waiting", 20, "state", r"Offline") and mac.until("waiting", 20, "state", r"Offline"))
        pixel.ask("rename Work Office")
        server.start()
        check("and comes back by itself", pixel.until("back", 60, "state", "Connected") and mac.until("back", 60, "state", "Connected"))
        check("the other device catches up on the offline edit", mac.until("the offline rename", 20, "profiles", r"^profiles Music,Office$"))
        check("no drop was told as an event", not any("Refused" in t for t in pixel.told + mac.told))
        mac.ask("remove Office")
        check("after it, sync goes on", pixel.until("the removal", 20, "profiles", r"^profiles Music$"))
        ipad = Device(cli, work / "ipad", "iPad")
        devices.append(ipad)
        ipad.ask(f"server {address}")
        check("a third device pairs", pair(pixel, ipad))
        check("and shows the full group room as a refusal", ipad.until("refused", 20, "state", r"Refused \{ refused: Limit"))
        for d in (pixel, mac, ipad):
            d.quit()
        server.stop()
        check_both_ways(cli, server_binary, work, devices)
        check_group_merge(cli, server_binary, work)
        check_short(cli, server_binary, work, devices)
        check_auth_key(cli, server_binary, work, devices)
        check_removal(cli, server_binary, work, devices)
        check_files(cli, server_binary, work, devices)
        if web:
            check_web(cli, server_binary, work, web, shots)
        if not fixture_up():
            print("  NOTE  remote control and jam playback need the fixture Navidrome (tools/dev-server.sh)")
        else:
            remote = Server(server_binary, free_port(), work / "server-remote", members=20)
            server = remote
            remote.start()
            address = f"http://127.0.0.1:{remote.port}"
            desk, laptop = Device(cli, work / "desk", "Desk"), Device(cli, work / "laptop", "Laptop")
            devices += [desk, laptop]
            check_remote(desk, laptop, remote, address)
            check_jam(cli, address, work, devices, remote)
            check_jam_moves(cli, address, work, devices)
            if android:
                laptop.quit()
                check_android(android, desk, remote, address, work / "desk")
    finally:
        for d in devices:
            d.quit()
        server.stop()
        shutil.rmtree(work, ignore_errors=True)
    print(f"sync check: {passed} passed, {failed} failed")
    sys.exit(1 if failed else 0)


def check_both_ways(cli, server_binary, work, devices):
    """Two terminals pair, then pair again the other way round: the one that took a code shows its own."""
    server = Server(server_binary, free_port(), work / "server-ways", members=4)
    server.start()
    try:
        first, second = Device(cli, work / "first", "First"), Device(cli, work / "second", "Second")
        devices += [first, second]
        for d in (first, second):
            d.ask(f"server http://127.0.0.1:{server.port}")
        first.ask("add Home http://music.example admin secret")
        check("the first terminal takes the second's code", pair(first, second))
        check("the second has the profile", second.until("the profile", 20, "profiles", r"^profiles Home$"))
        second.ask("reset")
        # A code shown before the first hears the departure would invite the second back into its group.
        check("after Reset pairing each is alone", all(d.until("alone", 20, "devices", r"^devices $") for d in (second, first)))
        check("the second types the first's short code", pair(second, first, by_short=True))
        check("and both list each other", first.until("the second", 20, "devices", r"Second:online") and second.until("the first", 20, "devices", r"First:online"))
        # Who uses another address of the profile: this device only, then all devices.
        check("another address asks who uses it", first.ask("address Home http://10.0.0.2:4533 here").endswith("asks=true"))
        first.ask("rename Home House")
        check("the profile's other changes still sync", second.until("the rename", 20, "profiles", r"^profiles House$"))
        check("an address for one device stays there", second.ask("address House").startswith("address http://music.example - "))
        first.ask("address House http://nas.example all")
        check("one for all devices reaches the other", second.until("the address", 20, "address House", r"^address http://nas\.example - "))
        # One server added on each device at another address, merged.
        first.ask("add Lan http://192.168.1.5:4533 ann secret")
        second.ask("add Public https://public.example ann secret")
        check("both have both", first.until("both", 20, "profiles", r"Public") and second.until("both", 20, "profiles", r"Lan"))
        second.ask("merge")
        check("merging leaves one", first.until("one", 20, "profiles", r"^profiles (?!.*Lan).*Public|^profiles (?!.*Public).*Lan"))
        name = "Public" if "Public" in first.ask("profiles") else "Lan"
        check("each goes on at its own address, with the other second",
              first.until("its own", 20, f"address {name}", r"^address http://192\.168\.1\.5:4533 https://public\.example ")
              and second.until("its own", 20, f"address {name}", r"^address https://public\.example http://192\.168\.1\.5:4533 "))
    finally:
        server.stop()


def check_group_merge(cli, server_binary, work):
    """Two groups approve a merge, then an offline member comes back after the relay restarts."""
    server = Server(server_binary, free_port(), work / "server-merge", members=6)
    server.start()
    group = []
    try:
        for name in ("Mac", "Stable", "PC", "Nightly"):
            d = Device(cli, work / f"merge-{name}", name)
            group.append(d)
            d.ask(f"server http://127.0.0.1:{server.port}")
        mac, stable, pc, nightly = group
        mac.ask("add Home http://music.example admin secret")
        pc.ask("add Work http://work.example me pw")
        pc.ask("add Old http://old.example me pw")
        if not (pair(mac, stable) and pair(pc, nightly) and nightly.until("the old profile", 20, "profiles", r"Old")):
            return check("two independent groups pair", False)
        nightly.quit()
        pc.ask("remove Old")
        code = pairing_code(pc)
        if not code:
            return check("the grouped PC shows a code", False)
        mac.ask(f"take {code}")
        prompt = r"^pairing Merge (\S+ \S+ \S+) "
        left, right = (d.until("merge approval", 20, "pairing", prompt) for d in (mac, pc))
        if not left or not right or left[1] != right[1]:
            return check("both groups see the same merge words", False)
        mac.ask(f"merge-groups {left[1]}")
        check("one approval leaves the groups separate", mac.ask("profiles") == "profiles Home" and pc.ask("profiles") == "profiles Work")
        pc.ask(f"merge-groups {right[1]}")
        check("both confirm the handoff", all(d.until("paired", 20, "pairing", r"^pairing Paired$") for d in (mac, pc)))
        server.stop()
        server.start()
        group[-1] = Device(cli, work / "merge-Nightly", "Nightly")
        check("all four reconnect after a relay restart", wait_until("both groups", 40, lambda: all(d.ask("devices").count(":online") == 3 for d in group)))

        def same_order():
            order = mac.ask("profiles")
            return order in ("profiles Home,Work", "profiles Work,Home") and all(d.ask("profiles") == order for d in group)

        check("the offline member follows the shared order without reviving a deletion", wait_until("profile order", 20, same_order))
    finally:
        for d in group:
            d.quit()
        server.stop()


def check_short(cli, server_binary, work, devices):
    """Typed short codes: a wrong one is refused and the showing terminal shows a new one; one nobody shows
    names the server it tried."""
    server = Server(server_binary, free_port(), work / "server-short", members=4)
    server.start()
    address = f"http://127.0.0.1:{server.port}"
    try:
        shows, types = Device(cli, work / "shows", "Shows"), Device(cli, work / "types", "Types")
        devices += [shows, types]
        for d in (shows, types):
            d.ask(f"server {address}")
        types.ask("add Home http://music.example admin secret")
        first = pairing_code(shows, short=True)
        check("the code screen shows a short code", first)
        if not first:
            return
        # The same room, another secret: the last letter changed.
        wrong = first[:-1] + ("2" if first[-1] != "2" else "3")
        types.ask(f"take {typed(wrong)}")
        check("a wrong short code is refused", types.until("the refusal", 20, "pairing", r"Refused \{ reason: WrongCode"))
        again = shows.until("a new short code", 20, "pairing", r"^pairing Code \S+ (?!" + re.escape(first) + r"$)(\S+)$")
        check("and the showing terminal shows a new one", again)
        shows.ask("cancel")
        if again:
            types.ask(f"take {typed(again.group(1))}")
            check("a short code nobody shows names the server it tried", types.until("nobody there", 30, "pairing", r"NoDevice \{ server: \"" + re.escape(address)))
    finally:
        server.stop()


def check_auth_key(cli, server_binary, work, devices):
    """A server with an auth key: it lets nobody in without, a device given it is in the group with no
    pairing and no other device on, and a lost device is out for good once the key changed."""
    server = Server(server_binary, free_port(), work / "server-auth", members=4)
    key = server.new_auth_key()
    server.start()

    def start(name):
        device = Device(cli, work / ("auth-" + name), name)
        devices.append(device)
        device.ask(f"server http://127.0.0.1:{server.port}")
        return device
    try:
        first = start("First")
        first.ask("add Home http://music.example admin secret")
        first.ask("code")
        check("a private server refuses a device without its key", first.until("the refusal", 20, "pairing", r"Refused \{ reason: Server \{ reason: AuthKey"))
        first.ask("cancel")
        check("a mistyped key is told apart", first.ask(f"auth-key {key[:-1]}") == "auth-key false")
        check("the first device takes the key", first.ask(f"auth-key {key}") == "auth-key true")
        check("and is on the server", first.until("connected", 20, "state", "Connected"))
        check("which keeps its copy", wait_until("the copy", 20, server.keeps_a_copy))
        first.quit()
        second = start("Second")
        check("a second one, typing it its own way", second.ask(f"auth-key {typed(key)}") == "auth-key true")
        check("has the profile while the first is off", second.until("the profile", 20, "profiles", r"^profiles Home$"))
        first = start("First")
        check("they see each other", first.until("the second", 20, "devices", r"Second:online") and second.until("the first", 20, "devices", r"First:online"))
        second.ask("rename Home Music")
        check("and sync", first.until("the rename", 20, "profiles", r"^profiles Music$"))
        lost = start("Lost")
        lost.ask(f"auth-key {key}")
        check("a third joins too", lost.until("the profile", 20, "profiles", r"^profiles Music$") and first.until("the third", 20, "devices", r"Lost:online"))
        # Lost: the server gets a new key first, then the devices still here, and one of them unpairs it.
        server.stop()
        key = server.new_auth_key()
        server.start()
        check("with another key on the server, every device is out", all(d.until("the refusal", 60, "state", r"refused: AuthKey") for d in (first, second, lost)))
        for d in (first, second):
            d.ask(f"auth-key {key}")
        check("those given it are back together", first.until("the second", 30, "devices", r"Second:online") and second.until("the first", 30, "devices", r"First:online"))
        target = first.until("the lost device's ID", 20, "device-ids", r'([a-zA-Z0-9_-]+) "Lost"')
        check("one unpairs the lost device", target and first.ask(f"unpair {target[1]}") == "unpair true")
        check("the other stays", first.until("the lost one gone", 30, "devices", r"^devices Second:online$") and second.until("the lost one gone", 30, "devices", r"^devices First:online$"))
        first.ask("rename Music Private")
        check("and goes on syncing", second.until("the rename", 20, "profiles", r"^profiles Private$"))
        check("the lost one hears none of it", re.search("refused: AuthKey", lost.ask("state")) and lost.ask("profiles") == "profiles Music")
        third = start("Third")
        third.ask(f"auth-key {key}")
        check("a new device finds the group under its new key", third.until("the profile", 20, "profiles", r"^profiles Private$"))
        if fixture_up():
            third.ask("set autoFill OFF")
            third.ask(f"add Fixture {FIXTURE} admin admin")
            third.ask("open")
            third.ask("play Long Track 04")
            link = re.match(r"^jam link (\S+)$", third.ask("jam host"))
            guest = Device(cli, work / "auth-guest", "Guest")
            devices.append(guest)
            check("a jam's guest needs no key", link and guest.ask(f"jam join {link.group(1)}") == "jam joined" and guest.until("the queue", 20, "jam view", r"queue=Long Track 04"))
            third.ask("jam end")
    finally:
        server.stop()


def check_removal(cli, server_binary, work, devices):
    """The last device to join removes an offline founder. Restart the relay before either peer returns."""
    server = Server(server_binary, free_port(), work / "remove-server", members=4)
    server.start()
    try:
        def start(name):
            device = Device(cli, work / ("remove-" + name), name)
            devices.append(device)
            device.ask(f"server http://127.0.0.1:{server.port}")
            return device
        first, second, third = map(start, ("First", "Second", "Third"))
        first.ask("add Home http://music.example admin secret")
        if not (pair(first, second) and pair(second, third)):
            check("three devices pair for remote removal", False)
            return
        target = third.until("the founder ID", 20, "device-ids", r'([a-zA-Z0-9_-]+) "First"')
        check("the newest device knows the founder", target)
        if not target:
            return
        first.quit()
        second.quit()
        check("remove an offline device", third.ask(f"unpair {target[1]}") == "unpair true")
        check("only the chosen device disappears", third.until("retirement", 20, "devices", "^devices Second:offline$"))
        server.stop()
        server.start()
        first, second = start("First"), start("Second")
        check("after restart the removed device is alone", first.until("isolated", 20, "devices", "^devices $"))
        check("the other offline device rejoins", third.until("rejoined", 30, "devices", "^devices Second:online$"))
        third.ask("rename Home Private")
        check("only the remaining device gets the change", second.until("rename", 20, "profiles", "^profiles Private$") and first.ask("profiles") == "profiles Home")
    finally:
        server.stop()


def check_files(cli, server_binary, work, devices):
    """A desk's local files on a paired laptop: what the laptop likes and the playlist it makes are kept on
    the desk, through the server, and the laptop reads the desk's favorites and playlists."""
    music = work / "music"
    music.mkdir()
    for title in ("Morning Light", "River Song", "Night Drive", "Silver Rain"):
        with wave.open(str(music / f"{title}.wav"), "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(8000)
            w.writeframes(bytes(16000))
    server = Server(server_binary, free_port(), work / "server-files", members=2)
    server.start()
    address = f"http://127.0.0.1:{server.port}"
    desk, laptop = Device(cli, work / "files-desk", "Desk"), Device(cli, work / "files-laptop", "Laptop")
    devices += [desk, laptop]
    try:
        for d in (desk, laptop):
            d.ask(f"server {address}")
        desk.ask(f"files Records {music}")
        check("a desk with local files pairs a laptop", pair(desk, laptop))
        check("the laptop has the desk's library", laptop.until("the library", 20, "profiles", r"^profiles Records$"))
        check("the desk opens its files", desk.ask("open").startswith("open Records"))
        check("the desk likes one of them", desk.until("the files read", 20, "like Morning Light", r"^like Morning Light$"))
        check("the laptop opens the desk's library", laptop.ask("open").startswith("open Records"))
        check("and reads the desk's favorites", laptop.until("the desk's like", 30, "favorites", r"^favorites Morning Light$"))
        laptop.ask("like Night Drive")
        check("a like on the laptop is kept on the desk", desk.until("the laptop's like", 30, "favorites", r"Night Drive"))
        check("a playlist made on the laptop", laptop.ask("playlist Evening Silver Rain") == "playlist Evening 1")
        check("is the desk's", desk.until("the playlist", 30, "playlists", r"Evening:1"))
        check("and the laptop lists it", laptop.until("the playlist", 30, "playlists", r"Evening:1"))
    finally:
        desk.quit()
        laptop.quit()
        server.stop()


def check_web(cli, server_binary, work, url, shots):
    """The browser at `url` pairs with terminals both ways round (web/check/sync.mjs); two browsers there
    play on each other and jam (web/check/jam.mjs), and a jam's guest hears it in step (web/check/jam-sync.mjs)."""
    server = Server(server_binary, free_port(), work / "server-web", members=10)
    server.start()
    private = Server(server_binary, free_port(), work / "server-web-auth", members=10)
    key = private.new_auth_key()
    private.start()
    try:
        if shots:
            Path(shots).mkdir(parents=True, exist_ok=True)
        (work / "music" / "Tour.m3u").write_text("#EXTM3U\nMorning Light.wav\nNight Drive.wav\nSilver Rain.wav\n", encoding="utf-8")
        ran = subprocess.run(
            ["node", str(HERE.parent / "web/check/sync.mjs"), url, cli, f"http://127.0.0.1:{server.port}", *([shots] if shots else [])],
            env=dict(os.environ, NORI_CHECK_MUSIC=str(work / "music"), NORI_CHECK_PRIVATE=f"http://127.0.0.1:{private.port} {key}"), timeout=600,
        )
        check("the browser pairs and syncs with terminals (web/check/sync.mjs)", ran.returncode == 0)
        ran = subprocess.run(["node", str(HERE.parent / "web/check/jam.mjs"), url, f"http://127.0.0.1:{server.port}"], timeout=900)
        check("two browsers play on each other and jam (web/check/jam.mjs)", ran.returncode == 0)
        # The same page and music on the sync server's own address, where an invite opens in a new browser.
        port = free_port()
        page = subprocess.Popen([sys.executable, str(HERE.parent / "web/serve.py"), "--port", str(port), "--server", url, "--sync", f"http://127.0.0.1:{server.port}"], stdout=subprocess.DEVNULL)
        try:
            def serving():
                if page.poll() is not None:
                    sys.exit(f"web/serve.py exited with {page.returncode}")
                try:
                    with urllib.request.urlopen(f"http://127.0.0.1:{port}/nori-config.json", timeout=1) as response:
                        return json.load(response).get("syncServer") is True
                except OSError:
                    return False

            if not wait_until("the web app with sync enabled", 20, serving):
                return check("web/serve.py serves the jam checks", False)
            for scene, what in (("mix", "through a mix, a seek and a skip"), ("move", "while it moves between the host's devices")):
                ran = subprocess.run(["node", str(HERE.parent / "web/check/jam-sync.mjs"), scene, f"http://localhost:{port}/"], timeout=300)
                check(f"a jam's guest hears it in step {what} (web/check/jam-sync.mjs)", ran.returncode == 0)
        finally:
            page.terminate()
            page.wait()
    finally:
        server.stop()
        private.stop()


def playing(device, where, state):
    """Whether device's player shows `where` (here, or another device's name) `state` (playing, paused)."""
    return lambda: re.match(rf"now {where} {state}", device.ask("now"))


def check_remote(desk, laptop, server, address):
    """Two paired terminals: the desk plays, the laptop sees it, controls it and moves the music to itself,
    through the server and then directly; a profile that does not sync offers no device."""
    for d in (desk, laptop):
        d.ask(f"server {address}")
    desk.ask(f"add Home {FIXTURE} admin admin")
    check("two terminals pair for remote control", pair(desk, laptop))
    check("the profile synced", laptop.until("the profile", 20, "profiles", r"^profiles Home$"))
    for d in (desk, laptop):
        d.ask("set autoFill OFF")
        check(f"{d.name} opens its profile", d.ask("open").startswith("open Home"))
    # Hand off from the middle of a queue, far enough in to detect a restart.
    current, following = fixture_song("Long Track 05"), fixture_song("Long Track 06")
    desk.ask("play Long Track 04")
    desk.ask("enqueue Long Track 05")
    desk.ask("enqueue Long Track 06")
    desk.ask("next")
    check("the desk plays the second song", desk.heard(current))
    desk.ask("seek 30000")
    check("the desk reaches the seek position", desk.heard(current, after_ms=30000))
    laptop.ask("remote watch on")
    check("the laptop sees the desk playing", laptop.until("the desk", 30, "remote devices", r"devices [^|]*:playing Long Track"))
    laptop.ask("remote send * pause")
    check("the laptop pauses it", wait_until("the desk paused", 20, playing(desk, "here", "paused")))
    laptop.ask("remote pick *")
    laptop.ask("remote watch off")
    check("and shows it as the device playing", wait_until("the mirror", 20, lambda: re.match(r"now (?!here)\S.* paused", laptop.ask("now"))))
    laptop.ask("remote send * play")
    check("plays it again", wait_until("the desk playing again", 20, playing(desk, "here", "playing")))
    laptop.ask("remote pick here")
    check("the laptop continues the same song past the seek", laptop.heard(current, after_ms=30000))
    check("the desk stops its own output", desk.until("the old player to pause", 10, "output", r"^output Paused \d+ \S+ heard=false "))
    check("the desk hands over and follows the laptop", wait_until("the desk following", 20, lambda: re.match(r"now (?!here)\S.* playing", desk.ask("now"))))
    laptop.ask("next")
    check("the next queued song came with it", laptop.heard(following))
    check("on one network the devices find each other directly", desk.until("nearby", 60, "remote devices", r"\(nearby\)"))
    server.stop()
    check("both lose the server", desk.until("offline", 20, "state", r"Offline") and laptop.until("offline", 20, "state", r"Offline"))
    desk.ask("remote watch on")
    desk.ask("remote send * pause")
    check("without it the desk pauses the laptop through its door", wait_until("the laptop paused", 20, playing(laptop, "here", "paused")))
    desk.ask("remote send * play")
    check("and plays it again", wait_until("the laptop playing", 20, playing(laptop, "here", "playing")))
    desk.ask("rename Home Records")
    check("profile sync goes through the door too", laptop.until("the rename", 30, "profiles", r"^profiles Records$"))
    server.start()
    check("both come back to the server", desk.until("back", 60, "state", "Connected") and laptop.until("back", 60, "state", "Connected"))
    laptop.ask("local Records")
    check("a profile that does not sync offers no device", desk.until("the laptop gone", 30, "remote devices", r"^remote devices $"))


def check_jam(cli, address, work, devices, remote):
    """Two guests join the jam. One listens through Navidrome's public share and requests a song.
    The host accepts that song, refuses a provider request, promotes the guests and ends the jam."""
    host, gus, dee = Device(cli, work / "jam-host", "Mac Host"), Device(cli, work / "gus", "Gus"), Device(cli, work / "dee", "Dee")
    devices += [host, gus, dee]
    host.ask(f"server {address}")
    host.ask("set autoFill OFF")
    host.ask(f"add Home {FIXTURE} admin admin")
    host.ask("open")
    host.ask("play Long Track 04")
    host.ask("enqueue Long Track 05")
    first, second = fixture_song("Long Track 04"), fixture_song("Long Track 05")
    before = jam_shares()
    link = re.match(r"^jam link (\S+)$", host.ask("jam host"))
    check("a terminal hosts a jam on the sync server", link and link.group(1).startswith(f"{address}/jam#s="))
    if not link:
        return
    try:
        check("hosting alone creates no public share", jam_shares() == before)
        check("the guest is unpaired and has no music account", gus.ask("devices") == "devices " and gus.ask("profiles") == "profiles ")
        check("a guest joins with its link", gus.ask(f"jam join {link.group(1)} {FIXTURE}") == "jam joined")
        check("and sees the host's queue", gus.until("the queue", 20, "jam view", r"queue=Long Track 04\|Long Track 05 now=playing Long Track 04"))
        check("the guest browses the host's songs without server credentials", re.fullmatch(r"songs [1-9]\d*", gus.ask("jam songs")))
        check("the guest searches through the host", "Long Track 05" in gus.ask("jam search Long Track 05"))
        check("the host lists it", host.until("Gus", 20, "jam view", r"members=Mac Host:Host,Gus:Guest "))
        gus.ask("jam listen on")
        check("Navidrome creates a share for the listener", wait_until("a new jam share", 15, lambda: jam_shares() - before))
        check("the guest plays Long Track 04 from the public share", gus.heard(first))
        host.ask("seek 45000")
        check("after a seek the guest plays within 15 ms of the host", gus.follows(host, first, 45000))
        host.ask("next")
        check("the guest follows the host to Long Track 05", gus.heard(second))
        host.ask("pause")
        paused = rf"^output Paused (\d+) {re.escape(second['id'])} heard=false shown=(\d+) fading=false "
        check("the host pauses the guest's output", gus.until("paused", 20, "output", paused))
        stopped = host.until("the end of the fade", 10, "output", paused)

        def at_rest():
            guest = re.match(paused, gus.ask("output"))
            return guest and abs(int(guest[2]) - int(stopped[1])) <= 5

        check("the guest shows where the host's fade stopped", stopped and wait_until("the final paused position", 10, at_rest))
        remote.stop()
        host.ask("seek 30000")
        host.ask("resume")
        remote.start()
        check("after a relay restart the guest rejoins at the new position", gus.follows(host, second, 30000))
        gus.ask(f"jam ask {fixture_song('Far Song Two')['id']} Far Song Two")
        check("its request reaches the host", host.until("the request", 20, "jam view", r"pending=Far Song Two from Gus "))
        host.ask("jam accept")
        check("accepted, the guest sees it in the queue, by it", gus.until("accepted", 20, "jam view", r"Far Song Two by Gus"))
        check("the second guest joins and sees the queue", dee.ask(f"jam join {link.group(1)}") == "jam joined"
              and dee.until("the queue", 20, "jam view", r"queue=Long"))
        # Both requests use the same connection. Silence alone could mean the guest disconnected.
        dee.ask("jam ask ext-e2e-refused Refused provider request")
        dee.ask(f"jam ask {fixture_song('Far Song One')['id']} Far Song One")
        seen = host.until("the next request", 20, "jam view", r"Far Song One from Dee")
        check("only the library request gets through while remote songs are off", seen and "Refused provider request" not in seen.string)
        host.ask("jam admins on")
        check("the host makes its guests admins", gus.until("admin", 20, "jam view", r"Gus:Admin"))
        gus.ask("jam end")
        check("a guest that leaves is gone from the host", host.until("Gus gone", 20, "jam view", r"members=Mac Host:Host,Dee:Admin "))
    finally:
        host.ask("jam end")
        check("the host removes the jam share", wait_until("share removal", 15, lambda: not (jam_shares() - before)))
    check("the host's end reaches the guests", dee.until("over", 20, "jam view", r"^jam none$"))
    gus.quit()

    # Stop the host without letting it run its normal shutdown path.
    existing = jam_playlists().keys()
    link = re.match(r"^jam link (\S+)$", host.ask("jam host"))
    if not link or dee.ask(f"jam join {link.group(1)} {FIXTURE}") != "jam joined":
        host.ask("jam end")
        return check("a guest joins the next jam", False)
    dee.ask("jam listen on")
    shared = wait_until("another shared song", 15, lambda: {p for p, count in jam_playlists().items() if p not in existing and count})
    if not shared:
        host.ask("jam end")
        check("the next jam shares its music", False)
        return
    abandoned = jam_shares() - before
    host.proc.kill()
    host.proc.wait(10)
    dee.quit()
    reopened = Device(cli, work / "jam-host", "Mac Host")
    devices.append(reopened)
    reopened.ask("open")
    check("reopening after a crash deletes the share and playlist", abandoned and wait_until(
        "crash cleanup", 15, lambda: not (jam_shares() & abandoned or jam_playlists().keys() & shared)))
    reopened.quit()


def saved_song(data):
    """The id of the song in the queue saved under `data` that plays next time, or None."""
    with closing(sqlite3.connect(f"file:{data / 'nori.db'}?mode=ro", uri=True)) as db:
        # Take one snapshot while the host is saving. A moved song keeps its row ID.
        db.execute("BEGIN")
        for server, queue, stamp, at in db.execute("""
            SELECT server, value, stamp, song_index FROM kv JOIN queue_place USING(server) WHERE key='queue'
        """):
            saved = msgpack.unpackb(queue)
            if stamp != saved["stamp"]:
                continue
            for first, count in saved["rows"]:
                if at < count:
                    row = db.execute("SELECT song_id FROM queue_songs WHERE server=? AND id=?", (server, first + at)).fetchone()
                    return row and row[0]
                at -= count
    return None


def check_jam_moves(cli, address, work, devices):
    """A jam goes with the playback to its host's other paired device and back, the guest staying in and
    listening, and the device that showed the host acts as the host meanwhile."""
    desk, laptop, guest = Device(cli, work / "moves-desk", "Moves Desk"), Device(cli, work / "moves-laptop", "Moves Laptop"), Device(cli, work / "moves-guest", "Gil")
    devices += [desk, laptop, guest]
    for d in (desk, laptop):
        d.ask(f"server {address}")
        d.ask("set autoFill OFF")
    desk.ask(f"add Home {FIXTURE} admin admin")
    check("the jam's two devices pair", pair(desk, laptop) and laptop.until("the profile", 20, "profiles", r"^profiles Home$"))
    for d in (desk, laptop):
        d.ask("open")
    first, second = fixture_song("Long Track 04"), fixture_song("Long Track 05")
    desk.ask("play Long Track 04")
    desk.ask("enqueue Long Track 05")
    link = re.match(r"^jam link (\S+)$", desk.ask("jam host"))
    check("the desk hosts a jam", link)
    if not link:
        return
    check("a guest joins it", guest.ask(f"jam join {link.group(1)} {FIXTURE}") == "jam joined" and guest.until("the queue", 20, "jam view", r"host=Moves Desk .*now=playing Long Track 04"))
    guest.ask("jam listen on")
    check("and listens", guest.heard(first))
    desk.ask("seek 20000")
    check("the desk reaches the seek position", desk.heard(first, after_ms=20000))
    desk.ask("remote watch on")
    check("the desk sees the laptop", desk.until("the laptop", 30, "remote devices", r"devices \S"))
    # The decoder need not have answered the seek before the handoff starts.
    desk.ask("seek 40000")
    desk.ask("remote pick *")
    check("the laptop takes the latest seek with the jam", laptop.heard(first, after_ms=40000))
    check("and hosts the jam, the guest still in it", guest.until("the new host", 20, "jam view", r"host=Moves Laptop .*Gil:Guest.*now=playing Long Track 04"))
    check("the desk stops its own output", desk.until("the old player to pause", 10, "output", r"^output Paused \d+ \S+ heard=false "))
    laptop.ask("next")
    check("the guest hears the new host's next song", guest.heard(second))
    guest.ask(f"jam ask {fixture_song('Far Song Two')['id']} Far Song Two")
    check("the desk sees a request as the host does", desk.until("the request", 20, "jam view", r"pending=Far Song Two from Gil "))
    desk.ask("jam accept")
    check("and accepts it", guest.until("accepted", 20, "jam view", r"Far Song Two by Gil"))
    check("it keeps the queue it plays", wait_until("the queue on disk", 10, lambda: saved_song(work / "moves-laptop") == second["id"]))
    laptop.proc.kill()
    laptop.proc.wait(10)
    laptop = Device(cli, work / "moves-laptop", "Moves Laptop")
    devices.append(laptop)
    laptop.ask("open")
    check("the new host's app dies and comes back with the jam", laptop.until("the jam", 30, "jam view", r"host=Moves Laptop .*Gil:Guest"))
    laptop.ask("resume")
    check("the guest follows it again", guest.until("playing again", 30, "jam view", r"host=Moves Laptop .*now=playing Long Track 05"))
    check("the laptop plays again", laptop.heard(second))
    # It shows the laptop still, or its own queue again if it saw it go.
    desk.ask("remote pick *")
    check("the desk shows the laptop", wait_until("the mirror", 20, playing(desk, r"(?!here)\S.*", "playing")))
    desk.ask("remote pick here")
    check("the jam comes back to the desk with the music", desk.heard(second) and guest.until("the first host", 20, "jam view", r"host=Moves Desk .*Gil:Guest"))
    check("one host only", laptop.until("no jam of its own", 20, "output", r"^output Paused "))
    desk.ask("jam end")
    check("its end reaches the guest", guest.until("over", 20, "jam view", r"^jam none$"))
    for d in (desk, laptop, guest):
        d.quit()


def app(serial, *words):
    out = subprocess.run([str(HERE / "app.sh"), *words], env=dict(os.environ, ANDROID_SERIAL=serial, NORI_PKG=TEST_APP), capture_output=True, text=True, timeout=60)
    return out.stdout.strip()


class TestPorts:
    """adb drops all reverse forwards on reconnect. Keep only the ones this test owns."""

    def __init__(self, serial):
        self.adb = ["adb", "-s", serial, "reverse"]
        self.ports = {}

    def listed(self):
        lines = subprocess.check_output([*self.adb, "--list"], text=True).splitlines()
        return {parts[-2]: parts[-1] for line in lines if len(parts := line.split()) >= 2}

    def add(self, host, device):
        answer = subprocess.check_output([*self.adb, "--no-rebind", f"tcp:{device}", f"tcp:{host}"], text=True)
        device = device or int(answer.strip())
        self.ports[device] = host
        return device

    def restore(self):
        current = self.listed()
        for device, host in self.ports.items():
            if current.get(f"tcp:{device}") != f"tcp:{host}":
                print(f"     (restoring lost adb forward on port {device})", file=sys.stderr)
                self.add(host, device)

    def close(self):
        current = self.listed()
        for device, host in self.ports.items():
            if current.get(f"tcp:{device}") == f"tcp:{host}":
                subprocess.run([*self.adb, "--remove", f"tcp:{device}"], check=True)


def check_android(serial, desk, server, address, data):
    """Install a disposable test build beside the listener's app, then remove only our installation."""
    adb = ["adb", "-s", serial]
    build = HERE.parent / "android/app/build/outputs/apk/debug"
    metadata = json.loads((build / "output-metadata.json").read_text())
    if metadata["applicationId"] != TEST_APP:
        sys.exit("Build the isolated debug APK with -PsyncTest before testing Android")
    if subprocess.run([*adb, "shell", "pm", "path", TEST_APP], capture_output=True).stdout.strip():
        sys.exit(f"{TEST_APP} is already installed on {serial}. Choose a clean test device.")
    with ExitStack() as cleanup:
        ports = TestPorts(serial)
        cleanup.callback(ports.close)
        for url in (address, FIXTURE):
            port = urllib.parse.urlsplit(url).port
            ports.add(port, port)
        subprocess.run([*adb, "install", str(build / "app-debug.apk")], check=True)
        cleanup.callback(subprocess.run, [*adb, "uninstall", TEST_APP], check=True)
        check_app(serial, desk, server, address, data, ports)


def check_app(serial, desk, server, address, data, ports):
    def run(*words):
        ports.restore()
        return app(serial, *words)

    def app_playing(playing):
        return lambda: f'"playing":{"true" if playing else "false"}' in run("state")

    run("start")
    run("sync", "server", address)
    run("sync", "code")
    code = wait_until("the app's code", 30, lambda: re.search(r"(nori://pair#\S+) (\S+)", run("sync", "pairing")))
    check("the app shows a code and a short code", code)
    if not code:
        return
    # The desk types the app's short code, as a person would read it off the phone.
    desk.ask(f"take {typed(code.group(2))}")
    asked = desk.until("what to confirm", 30, "pairing", r"Confirm")
    desk.ask("confirm")
    wait_until("the app's question", 30, lambda: "Join" in run("sync", "pairing"))
    run("sync", "join")
    check("the app pairs into the group", asked and wait_until("paired", 30, lambda: "Paired" in run("sync", "pairing")))
    check("the app is connected", wait_until("connected", 30, lambda: "Connected" in run("sync", "state")))
    check("the app has the group's profile", wait_until("profiles", 30, lambda: "Records" in run("sync", "profiles")))
    run("set", "remoteControl", "true")
    run("play", "search:Long Track 01")
    check("the app plays the synced profile", wait_until("the app playing", 60, app_playing(True)))
    desk.ask("remote watch on")
    # A physical phone can also be found by multicast. On the emulator the relay must carry it.
    via = r"(?![^|]*nearby)" if serial.startswith("emulator-") else ""
    check("the desk sees the app playing", desk.until("the app", 30, "remote devices", rf"devices {via}[^|]*:playing Long Track"))
    desk.ask("remote send * pause")
    check("the desk pauses the app", wait_until("the app paused", 20, app_playing(False)))
    desk.ask("remote send * play")
    check("and plays it again", wait_until("the app playing again", 20, app_playing(True)))
    desk.ask("remote pick *")
    desk.ask("remote watch off")
    desk.ask("remote pick here")
    check("the desk moves the music to itself", wait_until("the desk playing", 30, playing(desk, "here", "playing")))
    check("and the app hands it over, following the desk", wait_until("the app following", 20, lambda: re.search(r'"playingOn":"[^"]+"', run("state"))))
    # The emulator hears no multicast from here: the app is handed the desk's door as mDNS has it.
    resolved = subprocess.run([sys.executable, str(HERE / "mdns-door.py"), str(data / "nori.db")], capture_output=True, text=True)
    check("the desk announces its door", resolved.returncode == 0)
    if resolved.returncode != 0:
        return
    door = json.loads(resolved.stdout)["door"]
    if not serial.startswith("emulator-"):
        # A USB phone has no emulator shortcut to the host. Forward the announced socket.
        _, port, txt = door.split("|", 2)
        forwarded = ports.add(int(port), 0)
        door = f"127.0.0.1|{forwarded}|{txt}"
    server.stop()
    # Discovery can arrive as the listener is still starting. Repeat the announcement
    # until the app reports the desk playing over a direct connection.
    def nearby():
        if run("remote", "watch", "on") != "ok" or run("remote", "found", door) != "found":
            return False
        return "(nearby): playing" in run("remote", "devices")

    found = wait_until("nearby", 30, nearby)
    check("without the server the app finds the desk at its door", found)
    if not found:
        return
    run("remote", "watch", "off")
    run("remote", "pick", "here")
    check("and takes the music back through it", wait_until("the app playing", 30, app_playing(True)))
    check("the desk hands it over", wait_until("the desk following", 20, lambda: not re.match(r"now here playing", desk.ask("now"))))
    server.start()


if __name__ == "__main__":
    main()
