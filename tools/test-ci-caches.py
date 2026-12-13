"""Which Actions caches can be replaced without dropping a job's only entry."""
from datetime import datetime, timedelta, timezone
from pathlib import Path
import runpy
import unittest

stale = runpy.run_path(str(Path(__file__).with_name("ci-caches.py")))["stale"]


class CacheRetention(unittest.TestCase):
    def test_only_older_copies_of_the_same_package_or_registry_expire(self):
        now = datetime.now(timezone.utc)

        def entry(key, minutes, ref="refs/heads/master"):
            created = (now - timedelta(minutes=minutes)).isoformat()
            return dict(ref=ref, key=key, createdAt=created, lastAccessedAt=created)

        caches = [
            entry("nix-nori-cli-old", 4),
            entry("registry-X64-old", 4),
            entry("nextest-windows-old", 5),
            entry("plugin-fixture-rust-tests-1-rustc-old", 4),
            entry("nextest-windows-new", 3),
            entry("plugin-fixture-rust-tests-1-rustc-new", 2),
            entry("plugin-fixture-rust-tests-2-rustc-old", 6),
            entry("plugin-fixture-rust-lib-rustc-old", 6),
            entry("nix-nori-desktop-old", 6),
            entry("nix-nori-cli-new", 2),
            entry("registry-X64-new", 2),
            entry("registry-ARM64-old", 6),
            entry("nix-nori-cli-old", 8, "refs/pull/42/merge"),
        ]
        self.assertCountEqual(stale(caches, now), caches[:4])


if __name__ == "__main__":
    unittest.main()
