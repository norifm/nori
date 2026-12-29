"""Lightweight Music Server has no setup API for users or media libraries."""

import json
import os
import sqlite3
from contextlib import closing
from urllib.request import urlopen


def start(server):
    data = server.music.parent / "lms"
    data.mkdir()
    options = ("epoupon/lms:3.85.0", 5082, "--user", f"{os.getuid()}:{os.getgid()}",
               "-v", f"{data}:/var/lms")
    base = server.run(*options)

    # LMS serves a startup page while it creates the schema.
    def ready():
        with urlopen(f"{base}/rest/ping?f=json&v=1.16.1&c=fixture", timeout=5) as response:
            return b'"subsonic-response"' in response.read()

    server.wait_for(ready)
    # Close LMS's SQLite connection before writing through Docker Desktop's file share.
    server.stop()

    # The Subsonic password is an API key, independent of the web login.
    with closing(sqlite3.connect(data / "lms.db")) as db:
        db.executescript("""
            INSERT INTO user (
                id, version, type, login_name, bcrypt_round_count, password_salt, password_hash,
                subsonic_enable_transcoding_by_default, subsonic_default_transcode_format,
                subsonic_default_transcode_bitrate, subsonic_artist_list_mode, ui_theme,
                ui_artist_release_sort_method, ui_enable_inline_artist_relationships,
                ui_inline_artist_relationships, feedback_backends, scrobbling_backends,
                listenbrainz_token, lastfm_api_key, lastfm_api_secret, lastfm_session_key
            ) VALUES (1, 0, 1, 'fixture', 12, '', '', 0, 2, 128000, 0, 1, 0, 0, 0, 0, 0, '', '', '', '');
            INSERT INTO auth_token (version, domain, value, use_count, user_id)
                VALUES (0, 'subsonic', 'fixture-key', 0, 1);
            INSERT INTO media_library (version, path, name) VALUES (0, '/music', 'Fixture');
        """)
    base = server.run(*options)
    server.wait_for(ready)
    with urlopen(f"{base}/rest/startScan?u=fixture&p=fixture-key&v=1.16.1&c=fixture&f=json", timeout=10) as response:
        result = json.load(response)["subsonic-response"]
        if result["status"] != "ok":
            raise RuntimeError(result["error"])
    return base, "fixture", "fixture-key"
