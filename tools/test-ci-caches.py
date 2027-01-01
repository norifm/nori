"""Which Actions caches can be replaced without dropping a job's only entry."""
from datetime import datetime, timedelta, timezone
from pathlib import Path
import runpy
import unittest
from unittest.mock import patch

policy = runpy.run_path(str(Path(__file__).with_name("ci-caches.py")))
stale = policy["stale"]


class CacheRetention(unittest.TestCase):
    def test_check_live_state_once_per_merge_ref(self):
        caches = [dict(ref=ref) for ref in (
            "refs/pull/42/merge", "refs/pull/42/merge", "refs/pull/43/merge",
            "refs/heads/master", "refs/pull/42/head", "refs/heads/refs/pull/42/merge",
        )]
        with patch("subprocess.check_output", side_effect=["closed\n", "open\n"]) as query:
            closed = policy["closed_pr_refs"](caches)
        self.assertEqual(closed, {"refs/pull/42/merge"})
        self.assertEqual([call.args[0][2] for call in query.call_args_list], [
            "repos/{owner}/{repo}/pulls/42", "repos/{owner}/{repo}/pulls/43",
        ])

    def test_replace_per_pr_and_job_while_the_pr_is_open(self):
        now = datetime.now(timezone.utc)

        def entry(ref, key, age):
            created = (now - timedelta(minutes=age)).isoformat()
            return dict(ref=ref, key=key, createdAt=created, lastAccessedAt=created)

        branch = "refs/pull/42/merge"
        older = [
            entry(branch, "cargo-desktop-test-Linux-X64-rust-abc", 9),
            entry(branch, "cargo-dist-android-arm64-v8a-Linux-X64-rust-abc.123.1", 8),
            entry(branch, "cargo-dist-android-arm64-v8a-Linux-X64-rust-def.124.1", 7),
            entry(branch, "nix-nori-desktop-old", 6),
            entry(branch, "nextest-windows-before", 3),
            entry(branch, "rust-fixtures-ffmpeg1-a", 20),
            entry(branch, "plugin-fixture-rust-tests-1-rustc1-a", 8),
        ]
        keep = [
            entry(branch, "cargo-desktop-test-Linux-X64-rust-def", 2),
            entry(branch, "cargo-dist-android-arm64-v8a-Linux-X64-rust-def.124.2", 1),
            entry(branch, "cargo-dist-android-x86_64-Linux-X64-rust-def.124.1", 1),
            entry(branch, "cargo-desktop-test-Windows-X64-rust-jkl", 4),
            entry(branch, "nix-nori-cli-other", 8),
            entry(branch, "nix-nori-desktop-current", 4),
            entry(branch, "nextest-windows-after", 1),
            entry(branch, "rust-fixtures-ffmpeg2-a", 7),
            entry(branch, "plugin-fixture-rust-tests-1-rustc2-b", 6),
            entry(branch, "plugin-fixture-rust-tests-2-rustc2-b", 2),
            entry(branch, "gradle-build-cache-v2-one", 8),
            entry(branch, "gradle-build-cache-v2-two", 4),
            entry(branch, "unknown-family-old", 7),
            entry(branch, "unknown-family-new", 3),
            entry("refs/pull/43/merge", older[0]["key"], 18),
            entry("refs/heads/master", older[0]["key"], 28),
        ]
        self.assertCountEqual(stale(older + keep, now), older)

    def test_gradle_keeps_the_two_newest_of_each_kind_and_job(self):
        now = datetime.now(timezone.utc)

        def entry(key, age, ref="refs/heads/master"):
            created = (now - timedelta(minutes=age)).isoformat()
            return dict(ref=ref, key=key, createdAt=created, lastAccessedAt=created)

        def three(kind, ref="refs/heads/master"):
            return [entry(f"{kind}{age}", age, ref) for age in (1, 2, 3)]

        kinds = ("gradle-kotlin-dsl-v2-", "gradle-home-v2|Linux-X64|debug[a]-", "gradle-home-v2|Linux-X64|android[b]-")
        groups = [three(kind) for kind in kinds] + [three(kinds[0], "refs/heads/candidate/a")]
        keep = [entry(f"{kind}{age}", age) for kind in ("gradle-wrapper-zips-v2-", "apt-tree-ubuntu26-X64-a-2026121") for age in (1, 2, 3)]
        self.assertCountEqual(stale(sum(groups, []) + keep, now), [group[2] for group in groups])

    def test_gradle_keeps_active_core_debug_and_release_archives_per_ref(self):
        now = datetime.now(timezone.utc)
        for kind in ("dependencies", "transforms", "build-cache"):
            entries = []
            for ref in ("refs/heads/master", "refs/heads/candidate/a"):
                for age in range(1, 5):
                    created = (now - timedelta(minutes=age)).isoformat()
                    entries.append(dict(ref=ref, key=f"gradle-{kind}-v2-{age}",
                                        createdAt=created, lastAccessedAt=created))
            self.assertCountEqual(stale(entries, now), [entries[3], entries[7]])
            # The core still uses an older archive after several APK builds.
            entries[3]["lastAccessedAt"] = now.isoformat()
            self.assertCountEqual(stale(entries, now), [entries[2], entries[7]])

    def test_close_reclaims_only_that_pr_including_caches_managed_by_other_actions(self):
        now = datetime.now(timezone.utc)
        branch = "refs/pull/42/merge"
        caches = [
            dict(ref=ref, key=key, createdAt=now.isoformat(), lastAccessedAt=now.isoformat())
            for ref in (branch, "refs/pull/420/merge", "refs/heads/master", "refs/heads/candidate/a")
            for key in ("gradle-home-v2-one", "node-cache-abc", "nix-nori-cli-abc", "other")
        ]
        self.assertCountEqual(stale(caches, now, closed={branch}), caches[:4])

    def test_reclaim_deleted_candidates_and_the_retired_web_cache(self):
        now = datetime.now(timezone.utc)
        entries = [
            dict(ref=ref, key=key, createdAt=now.isoformat(), lastAccessedAt=now.isoformat())
            for ref, key in [
                ("refs/heads/candidate/done", "cargo-web-build-Linux-ARM64-rust-a"),
                ("refs/heads/master", "v0-rust-web-build-Linux-x64-rust-a"),
                ("refs/heads/candidate/active", "cargo-web-build-Linux-ARM64-rust-a"),
                ("refs/heads/master", "cargo-web-build-Linux-ARM64-rust-a"),
            ]
        ]
        with patch("subprocess.check_output", return_value="refs/heads/candidate/active\n") as query:
            self.assertEqual(policy["deleted_candidates"](entries[-1:]), set())
            gone = policy["deleted_candidates"](entries)
            query.assert_called_once()
        self.assertCountEqual(stale(entries, now, gone), entries[:2])

    def test_idle_candidates_expire_before_active_branches_and_master(self):
        now = datetime.now(timezone.utc)
        entries = []
        for ref in ("refs/heads/candidate/bench", "refs/pull/42/merge", "refs/heads/master"):
            for key in ("gradle-transforms-v2-a", "cargo-workspace-lib-Linux-X64-rust-a", "node-cache-Linux-x64-npm-a"):
                created = (now - timedelta(hours=8)).isoformat()
                entries.append(dict(ref=ref, key=key, createdAt=created, lastAccessedAt=created))
        entries[0]["lastAccessedAt"] = now.isoformat()
        self.assertCountEqual(stale(entries, now), entries[1:3])

    def test_keep_each_architecture_and_shard_across_refreshes(self):
        now = datetime.now(timezone.utc)
        keys = [
            "node-cache-Linux-x64-npm-a", "cargo-workspace-engine-Linux-X64-rust-a",
            "node-cache-Linux-arm64-npm-a", "node-cache-Linux-x64-npm-b",
            "cargo-workspace-test-Linux-X64-rust-a", "cargo-workspace-lib-Linux-X64-rust-a",
            "cargo-workspace-engine-Linux-X64-rust-b",
        ]
        entries = [dict(ref="refs/heads/master", key=key, createdAt=(now - timedelta(minutes=len(keys) - i)).isoformat(),
                        lastAccessedAt=now.isoformat()) for i, key in enumerate(keys)]
        self.assertCountEqual(stale(entries, now), entries[:2])

    def test_only_older_copies_of_the_same_package_or_registry_expire(self):
        now = datetime.now(timezone.utc)

        def entry(key, minutes, ref="refs/heads/master"):
            created = (now - timedelta(minutes=minutes)).isoformat()
            return dict(ref=ref, key=key, createdAt=created, lastAccessedAt=created)

        caches = [
            entry("nix-nori-cli-old", 4),
            entry("registry-X64-old", 4),
            entry("macos-widgets-old", 4),
            entry("nextest-windows-old", 5),
            entry("plugin-fixture-rust-tests-1-rustc-old", 4),
            entry("nextest-windows-new", 3),
            entry("plugin-fixture-rust-tests-1-rustc-new", 2),
            entry("plugin-fixture-rust-tests-2-rustc-old", 6),
            entry("plugin-fixture-rust-lib-rustc-old", 6),
            entry("nix-nori-desktop-old", 6),
            entry("nix-nori-cli-new", 2),
            entry("registry-X64-new", 2),
            entry("macos-widgets-new", 2),
            entry("registry-ARM64-old", 6),
            entry("nix-nori-cli-old", 8, "refs/pull/42/merge"),
        ]
        self.assertCountEqual(stale(caches, now), caches[:5])


if __name__ == "__main__":
    unittest.main()
