def start(server):
    base = server.run(
        "docker.io/sentriz/gonic:v0.23.0", 80,
        # Gonic requires a writable playlist directory even on the first scan.
        "--tmpfs", "/playlists",
        "-e", "GONIC_SCAN_AT_START_ENABLED=true",
    )
    return base, "admin", "admin"
