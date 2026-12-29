from urllib.request import urlopen


def start(server):
    base = server.run(
        "ampache/ampache:7.10.7", 80,
        "-e", "DB_HOST=localhost", "-e", "DB_NAME=ampache",
        "-e", "MYSQL_USER=ampache", "-e", "MYSQL_PASS=fixture-pass",
        "-e", "AMPACHE_ADMIN_USER=admin", "-e", "AMPACHE_ADMIN_EMAIL=nori@example.com",
        "-e", "AMPACHE_ADMIN_PASSWORD=fixture-login",
    )

    def ready():
        # Apache answers "Disabled" while the installer is still running.
        with urlopen(f"{base}/rest/ping?u=admin&p=fixture-login&f=json&c=fixture&v=1.15.0", timeout=5) as response:
            return b'"subsonic-response"' in response.read()

    server.wait_for(ready)
    # Ampache proxies streams to itself. It must use port 80 inside the container.
    server.docker("exec", server.container, "sed", "-i", 's|^;local_web_path .*|local_web_path = "http://localhost"|',
                  "/var/www/config/ampache.cfg.php")
    cli = ("exec", "-u", "www-data", server.container, "php", "/var/www/bin/cli")
    server.docker(*cli, "run:addCatalog", "Music", "/music")
    server.docker(*cli, "run:updateCatalog", "-a", "Music")
    # Subsonic tokens use the fixture user's generated API key as the password.
    key = server.docker("exec", server.container, "mariadb", "-N", "ampache", "-e",
                        "SELECT apikey FROM user WHERE username='admin'")
    return base, "admin", key
