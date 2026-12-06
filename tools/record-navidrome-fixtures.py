#!/usr/bin/env python3
"""Record the Navidrome fixtures of crates/core/src/providers/subsonic/fixtures.

Each fixture is one request and the answer a real Navidrome gave it: the native API's login and playlist
calls (`/auth/login`, `/api/playlist`) and Subsonic's getPlaylists. They are recorded from the local server
(tools/dev-server.sh, admin/admin, http://localhost:4533), which must be running, with its generated songs.

The tool makes a listener account and a few playlists (a public and a private smart playlist and a plain one
of the admin's, a plain one and a smart one of the listener's), records the calls, and removes all it made,
also when a call fails. Ids, tokens, salts, times and image hashes are replaced by stable values, so a
recording differs from the committed files only where Navidrome's answers changed.

Run it after a new Navidrome release, then review the diff:

    tools/record-navidrome-fixtures.py [out-dir]    # default: the fixtures folder
"""
import datetime
import hashlib
import json
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

SERVER = "http://localhost:4533"
ADMIN = "admin"
LISTENER = "nori-fixture"
FIXTURES = Path(__file__).resolve().parent.parent / "crates/core/src/providers/subsonic/fixtures"
# The server's times are whole seconds. Each call waits for the start of a second, so every call lands in
# the second the recording names, not where the machine's speed puts it, and a renewed token differs from
# the one it replaces.
SECOND_START = 0.2
SUBSONIC_SALT = "fixturesalt"
KEPT_HEADERS = ("content-type", "x-nd-authorization", "x-total-count", "x-ratelimit-limit")
# The recorded times start here.
EPOCH = datetime.datetime(2026, 1, 1)
TIME = re.compile(r"\b(20\d\d-\d\d-\d\dT\d\d:\d\d:\d\d)(\.\d+)?Z")
TIME_FORMAT = "%Y-%m-%dT%H:%M:%S"


def call(method, path, token=None, body=None):
    """One native API call: the status, the lowercased headers and the parsed body."""
    headers = {}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    if token is not None:
        headers["X-ND-Authorization"] = "Bearer " + token
    request = urllib.request.Request(SERVER + path, data=data, headers=headers, method=method)
    try:
        response = urllib.request.urlopen(request, timeout=60)
    except urllib.error.HTTPError as error:
        response = error
    text = response.read().decode()
    try:
        parsed = json.loads(text)
    except ValueError:
        parsed = text
    return response.status, {k.lower(): v for k, v in response.headers.items()}, parsed


def subsonic(user, password, endpoint, query=""):
    """One Subsonic call, signed with a token and a salt: the status, headers and parsed body."""
    token = hashlib.md5((password + SUBSONIC_SALT).encode()).hexdigest()
    return call("GET", f"/rest/{endpoint}?u={user}&t={token}&s={SUBSONIC_SALT}&v=1.16.1&c=nori&f=json{query}")


def subsonic_response(user, password, endpoint, query=""):
    return subsonic(user, password, endpoint, query)[2]["subsonic-response"]


def wait_for_second(seconds=1):
    """Waits until `seconds` whole seconds from now, just after a second began."""
    now = time.time()
    time.sleep(int(now) + seconds + SECOND_START - now)


def expect_ok(status, body):
    if status != 200:
        raise SystemExit(f"Navidrome answered {status}: {body}")


class Recorder:
    """The calls made as one user, the fixtures they make, and the real values to replace."""

    def __init__(self, admin_token):
        self.admin_token = admin_token
        self.fixtures = {}
        # Real value -> its stable replacement.
        self.stable = {}
        self.token = None
        self.token_label = None

    def native(self, method, path, body=None, token=None):
        """A call that is not recorded, as the admin unless a token is given."""
        status, _, answer = call(method, path, token or self.admin_token, body)
        expect_ok(status, answer)
        return answer

    def create_smart(self, name, stable, **fields):
        playlist = self.native("POST", "/api/playlist", {"name": name, **fields})["id"]
        self.stable[playlist] = stable
        return playlist

    def create_plain(self, user, password, name, stable, song):
        query = f"&name={urllib.parse.quote(name)}&songId={song}"
        playlist = subsonic_response(user, password, "createPlaylist", query)["playlist"]["id"]
        self.stable[playlist] = stable
        return playlist

    def record(
        self, name, method, path, token_label=None, token=None, body=None, subsonic_call=None, keep=None, seconds=1
    ):
        """Make the call, `seconds` after the last recorded one, and keep it as `name`; returns the status, the renewed token and the body."""
        wait_for_second(seconds)
        if subsonic_call:
            status, headers, answer = subsonic(*subsonic_call)
            path = f"/rest/{subsonic_call[2]}?v=1.16.1&c=nori&f=json"
        else:
            status, headers, answer = call(method, path, token, body)
        request = {"method": method, "path": path, "headers": {}}
        if token_label:
            request["headers"]["x-nd-authorization"] = "Bearer " + token_label
        if body is not None:
            request["headers"]["content-type"] = "application/json"
            request["body"] = body
        kept = {k: headers[k] for k in KEPT_HEADERS if k in headers}
        renewed = kept.get("x-nd-authorization")
        if renewed:
            assert renewed != token, f"{name}: the token was not renewed"
            self.stable[renewed] = "token-after-" + name
            kept["x-nd-authorization"] = "token-after-" + name
        if keep:
            answer = keep(answer)
            if "x-total-count" in kept:
                kept["x-total-count"] = str(len(answer))
        self.fixtures[name] = {"request": request, "response": {"status": status, "headers": kept, "body": answer}}
        return status, renewed, answer

    def step(self, name, method, path, body=None, seconds=1):
        """A recorded call as the listener; its renewed token is the one the next step carries."""
        status, renewed, answer = self.record(name, method, path, self.token_label, self.token, body, seconds=seconds)
        if renewed:
            self.token, self.token_label = renewed, "token-after-" + name
        return status, answer


def record_all(recorder, made):
    """Make the playlists (adding each to `made`) and record every call; the caller removes what was made."""
    admin = recorder.admin_token
    stable = recorder.stable
    wait_for_second()
    song = subsonic_response(
        ADMIN, ADMIN, "search3", "&query=Far%20Song%20One&songCount=1&artistCount=0&albumCount=0"
    )["searchResult3"]["song"][0]["id"]

    smart_rules = {"all": [{"is": {"genre": "Test"}}], "sort": "title", "limit": 3}
    public_smart = recorder.create_smart("Fixture public smart", "pl-public-smart", public=True, rules=smart_rules)
    private_smart = recorder.create_smart("Fixture private smart", "pl-private-smart", rules=smart_rules)
    public_list = recorder.create_plain(ADMIN, ADMIN, "Fixture public list", "pl-public-list", song)
    made += [public_smart, private_smart, public_list]
    recorder.native("PUT", f"/api/playlist/{public_list}", {"public": True})

    status, _, login = recorder.record(
        "login", "POST", "/auth/login", body={"username": LISTENER, "password": LISTENER}, seconds=2
    )
    assert status == 200, f"the listener cannot sign in: {login}"
    recorder.token, recorder.token_label = login["token"], "token-login"
    stable[login["token"]] = "token-login"
    stable[login["subsonicSalt"]] = "salt-listener"
    stable[login["subsonicToken"]] = "subsonic-token-listener"
    recorder.create_plain(LISTENER, LISTENER, "Fixture own list", "pl-own-list", song)

    rules = {
        "all": [
            {"is": {"genre": "Test"}},
            {"any": [{"is": {"loved": False}}, {"gt": {"rating": 3}}]},
            {"before": {"dateadded": "2100-01-01"}},
        ],
        "sort": "-duration,title",
        "limit": 5,
        "refreshDelay": "1d12h",
    }
    _, created = recorder.step(
        "create", "POST", "/api/playlist", {"name": "Fixture own smart", "comment": "recorded", "public": False, "rules": rules}
    )
    own_smart = created["id"]
    stable[own_smart] = "pl-own-smart"
    made.append(own_smart)

    # Smart playlists are evaluated when first read: the listener reads the admin's public one, the admin
    # reads both of its own, and the listener its own, so each fixture shows an evaluated playlist.
    for user, playlist in ((LISTENER, public_smart), (ADMIN, public_smart), (ADMIN, private_smart), (LISTENER, own_smart)):
        subsonic_response(user, user, "getPlaylist", f"&id={playlist}")
    recorder.step("get", "GET", f"/api/playlist/{own_smart}")
    recorder.step("list", "GET", "/api/playlist")
    assert len(recorder.fixtures["list"]["response"]["body"]) == 4, "the listener sees more than the fixture playlists"
    stable[admin] = "token-admin"
    recorder.record("list-admin", "GET", "/api/playlist", "token-admin", admin, keep=lambda l: [p for p in l if p["id"] in stable])
    recorder.record("subsonic-playlists", "GET", None, subsonic_call=(LISTENER, LISTENER, "getPlaylists"))
    recorder.step("get-hidden", "GET", f"/api/playlist/{private_smart}")
    # The committed fixtures' first update came two seconds after the call before it; tests pin the times.
    recorder.step("update-partial", "PUT", f"/api/playlist/{own_smart}", {"name": "Fixture renamed smart", "public": True}, seconds=2)
    recorder.step(
        "update-rules",
        "PUT",
        f"/api/playlist/{own_smart}",
        {"rules": {"any": [{"contains": {"title": "Song"}}], "sort": "random", "limitPercent": 50}},
    )
    recorder.step(
        "invalid-expression",
        "POST",
        "/api/playlist",
        {"name": "Fixture invalid", "rules": {"all": [{"sounds": {"title": "Song"}}]}},
    )
    recorder.record("unauthorized", "GET", "/api/playlist", "token-rejected", "token-rejected")
    recorder.step("delete", "DELETE", f"/api/playlist/{own_smart}")


def make_stable(fixtures, stable):
    """The fixtures with ids, tokens and times replaced; image hashes follow the server's drawing."""
    parse = lambda text: datetime.datetime.strptime(text, TIME_FORMAT)
    first = min(parse(m.group(1)) for m in TIME.finditer(json.dumps(fixtures)))
    shift = EPOCH - first
    replacements = sorted(stable, key=len, reverse=True)

    def shifted(match):
        fraction = ".123456789" if match.group(2) else ""
        return (parse(match.group(1)) + shift).strftime(TIME_FORMAT) + fraction + "Z"

    def walk(value):
        if isinstance(value, dict):
            out = {}
            for key, item in value.items():
                if key == "imageHash" and item:
                    item = "imagehash"
                elif key == "thumbHash" and item:
                    item = "thumbhash"
                elif key == "dominantColor" and item:
                    item = "#000000"
                elif key == "coverArt" and isinstance(item, str):
                    item = re.sub(r"_[0-9a-f]+$", "_imagehash", item)
                out[key] = walk(item)
            return out
        if isinstance(value, list):
            return [walk(item) for item in value]
        if isinstance(value, str):
            for real in replacements:
                value = value.replace(real, stable[real])
            return TIME.sub(shifted, value)
        return value

    return walk(fixtures)


def main():
    out_dir = Path(sys.argv[1]) if len(sys.argv) > 1 else FIXTURES
    try:
        status, _, admin = call("POST", "/auth/login", body={"username": ADMIN, "password": ADMIN})
    except urllib.error.URLError as error:
        raise SystemExit(f"no Navidrome at {SERVER} ({error.reason}): start tools/dev-server.sh")
    expect_ok(status, admin)
    recorder = Recorder(admin["token"])
    recorder.stable[admin["id"]] = "user-admin"
    recorder.stable[admin["subsonicSalt"]] = "salt-admin"

    listener = recorder.native(
        "POST", "/api/user", {"userName": LISTENER, "name": "Nori Fixture", "password": LISTENER, "isAdmin": False}
    )
    recorder.stable[listener["id"]] = "user-listener"
    made = []
    try:
        record_all(recorder, made)
    finally:
        for playlist in made:
            call("DELETE", f"/api/playlist/{playlist}", recorder.admin_token)
        call("DELETE", f"/api/user/{listener['id']}", recorder.admin_token)

    out_dir.mkdir(parents=True, exist_ok=True)
    for name, fixture in make_stable(recorder.fixtures, recorder.stable).items():
        prefix = "" if name.startswith("subsonic") else "native-"
        with open(out_dir / f"{prefix}{name}.json", "w") as out:
            json.dump(fixture, out, indent=2)
            out.write("\n")


if __name__ == "__main__":
    main()
