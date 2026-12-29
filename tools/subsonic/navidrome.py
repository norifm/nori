import json
from urllib.request import Request, urlopen


def start(server, *options, second_library=True):
    mount = ()
    if second_library:
        other = server.music.parent / "other"
        server.track(other, "Second Quartet", "Other Signals", 1, "Lighthouse")
        mount = ("-v", f"{other}:/other:ro")
    base = server.run("deluan/navidrome:0.65.0", 4533, *options, *mount)

    def ready():
        with urlopen(base + "/ping", timeout=3) as response:
            return response.status == 200

    server.wait_for(ready)
    headers = {"Content-Type": "application/json"}
    with urlopen(Request(base + "/auth/createAdmin", b'{"username":"admin","password":"admin"}', headers), timeout=10) as response:
        token = json.load(response)["token"]

    expected = {"Beacon", "Lantern"}
    if second_library:
        # Creating the library starts a scan.
        headers["x-nd-authorization"] = "Bearer " + token
        with urlopen(Request(base + "/api/library", b'{"name":"Other","path":"/other"}', headers), timeout=10):
            pass
        expected.add("Lighthouse")

    def scanned():
        auth = "u=admin&p=admin&c=fixture&v=1.15.0&f=json"
        with urlopen(f"{base}/rest/search3?{auth}&query=", timeout=5) as response:
            found = json.load(response)["subsonic-response"].get("searchResult3") or {}
        if {song["title"] for song in found.get("song") or []} != expected:
            return False
        # Songs become searchable before the artist index is ready.
        with urlopen(f"{base}/rest/getScanStatus?{auth}", timeout=5) as response:
            return json.load(response)["subsonic-response"]["scanStatus"]["scanning"] is False

    server.wait_for(scanned)
    return base, "admin", "admin"
