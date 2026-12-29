from urllib.request import urlopen


def start(server):
    # No Tidal account. The private endpoint must report the missing session.
    base = server.run("ghcr.io/frostplexx/subtidal:1.3.8", 8000, "--dns", "127.0.0.1",
                      "-e", "APP_USERNAME=fixture", "-e", "APP_PASSWORD=fixture-login", "-e", "APP_PORT=8000")

    def ready():
        with urlopen(f"{base}/rest/ping?u=fixture&p=fixture-login&f=json&c=fixture&v=1.15.0", timeout=5) as response:
            return b'"subsonic-response"' in response.read()

    server.wait_for(ready)
    return base, "fixture", "fixture-login"
