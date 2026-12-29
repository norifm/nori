from uuid import uuid4

import navidrome


def start(server):
    network = server.docker("network", "create", f"nori-octo-{uuid4().hex}")
    server.resources.callback(server.docker, "network", "rm", network)
    _, user, password = navidrome.start(server, "--network", network, "--network-alias", "library", second_library=False)

    # Octo requires a provider. Point its only one at a closed loopback port
    # and keep Docker's service discovery without an external DNS resolver.
    base = server.run(
        "ghcr.io/norifm/octo-fiesta@sha256:fa047990c1f76955eb1021f07c8f380de1672b3b7714c7b9b20104fc45b90912",
        8080, "--network", network, "--dns", "127.0.0.1",
        "-e", "Subsonic__Url=http://library:4533",
        "-e", "Subsonic__MusicService=Bridge", "-e", "Bridge__Url=http://127.0.0.1:9",
        "-e", "Subsonic__EnableExternalPlaylists=false", "-e", "Subsonic__ExternalSimilarArtists=false",
    )
    return base, user, password
