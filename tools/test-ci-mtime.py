#!/usr/bin/env python3
"""Unit tests for tools/ci-mtime.py with real Cargo freshness checks."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

SCRIPT = str(Path(__file__).with_name("ci-mtime.py"))
TARGET = str(Path(__file__).with_name("ci-target.sh").resolve())
ENV = {k: v for k, v in os.environ.items() if k != "CARGO_TARGET_DIR"} | {"RUSTC_WRAPPER": "", "CARGO_INCREMENTAL": "0"}


class CiMtime(unittest.TestCase):
    def run_in(self, cwd, *cmd):
        done = subprocess.run(cmd, cwd=cwd, env=ENV, capture_output=True, text=True)
        if done.returncode:
            raise AssertionError(f"{cmd} failed:\n{done.stdout}\n{done.stderr}")
        return done

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.repo = Path(self.dir.name) / "repo"
        (self.repo / "a/src").mkdir(parents=True)
        (self.repo / "b/src").mkdir(parents=True)
        (self.repo / "Cargo.toml").write_text('[workspace]\nmembers = ["a", "b"]\nresolver = "2"\n[profile.dev]\ndebug = false\n')
        (self.repo / "a/Cargo.toml").write_text('[package]\nname = "a"\nversion = "0.1.0"\nedition = "2021"\n')
        (self.repo / "a/src/lib.rs").write_text("pub fn a() -> u32 { 1 }\n")
        (self.repo / "b/Cargo.toml").write_text('[package]\nname = "b"\nversion = "0.1.0"\nedition = "2021"\n')
        (self.repo / "b/src/lib.rs").write_text("pub fn b() -> u32 { 2 }\n")
        (self.repo / ".gitignore").write_text("/target/\n")
        self.run_in(self.repo, "cargo", "generate-lockfile", "--offline")
        self.run_in(self.repo, "git", "init", "-q")
        self.run_in(self.repo, "git", "add", "-A")
        self.run_in(self.repo, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base")

    def tearDown(self):
        self.dir.cleanup()

    def compiled(self, cwd):
        done = self.run_in(cwd, "cargo", "build", "--workspace", "--offline", "-v")
        return sorted(line.split("--crate-name ", 1)[1].split()[0]
                      for line in done.stderr.splitlines() if "Running `" in line and "--crate-name " in line)

    @unittest.skipUnless(shutil.which("zstd"), "the Cargo cache uses zstd")
    def test_target_archive_keeps_cargo_fresh_but_excludes_test_fixtures(self):
        self.assertEqual(self.compiled(self.repo), ["a", "b"])
        tests = ["cargo", "test", "--workspace", "--lib", "--offline"]
        self.run_in(self.repo, *tests, "--no-run")
        target = self.repo / "target"
        fixtures = [target / "plugin-fixture/out", target / "test-fixtures/ffmpeg"]
        for directory in fixtures:
            directory.mkdir(parents=True)
            (directory / "sample").write_bytes(b"fixture")
        original = {p: (p.read_bytes(), p.stat().st_mtime_ns) for p in target.rglob("*.rmeta")}
        self.assertTrue(original)
        command = ["env", f"RUNNER_TEMP={self.dir.name}", "bash", TARGET]
        self.run_in(self.repo, *command, "save")
        shutil.rmtree(target)
        self.run_in(self.repo, *command, "restore")
        for path, expected in original.items():
            self.assertEqual((path.read_bytes(), path.stat().st_mtime_ns), expected)
        for directory in fixtures:
            self.assertFalse(directory.exists())
        self.assertEqual(self.compiled(self.repo), [])
        self.assertNotIn("Compiling ", self.run_in(self.repo, *tests).stderr)

    def test_unchanged_crate_stays_fresh_and_changed_crate_rebuilds(self):
        self.run_in(self.repo, "cargo", "build", "--workspace", "--offline")
        state = self.repo / "target/.ci-mtimes/state.json"
        self.run_in(self.repo, sys.executable, SCRIPT, "save", str(state))

        # Simulate a fresh CI checkout at the same path with newer file mtimes and a change in crate `b`.
        unchanged = self.repo / "a/src/lib.rs"
        original_ns = unchanged.stat().st_mtime_ns
        checkout_ns = time.time_ns() + 60_000_000_000
        (self.repo / "b/src/lib.rs").write_text("pub fn b() -> u32 { 3 }\n")
        self.run_in(self.repo, "git", "add", "b/src/lib.rs")
        self.run_in(self.repo, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "edit b")
        for p in self.repo.rglob("*"):
            if p.is_file() and ".git" not in p.parts and "target" not in p.parts:
                os.utime(p, ns=(checkout_ns, checkout_ns))

        self.run_in(self.repo, sys.executable, SCRIPT, "restore", str(state))
        self.assertEqual(unchanged.stat().st_mtime_ns, original_ns)
        self.assertEqual(self.compiled(self.repo), ["b"])

    def test_watched_directory_rebuilds_only_when_its_contents_change(self):
        src = self.repo / "a/src"
        (self.repo / "a/build.rs").write_text('fn main() { println!("cargo:rerun-if-changed=src"); }')
        nested = src / "inputs"
        nested.mkdir()
        (nested / "first").write_text("one")
        self.run_in(self.repo, "git", "add", "a")
        self.run_in(self.repo, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "watch src")
        state = self.repo / "target/state.json"
        self.compiled(self.repo)
        self.run_in(self.repo, sys.executable, SCRIPT, "save", str(state))

        # A fresh checkout gives even unchanged directories a new timestamp.
        for directory in (src, nested):
            os.utime(directory, None)
        self.run_in(self.repo, sys.executable, SCRIPT, "restore", str(state))
        self.assertEqual(self.compiled(self.repo), [])

        extra = nested / "second"
        for change in ("add", "edit", "delete"):
            with self.subTest(change=change):
                if change == "delete":
                    extra.unlink()
                else:
                    extra.write_text(change)
                self.run_in(self.repo, "git", "add", "-A")
                self.run_in(self.repo, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", change)
                for directory in (src, nested):
                    os.utime(directory, (1, 1))
                self.run_in(self.repo, sys.executable, SCRIPT, "restore", str(state))
                self.assertEqual(self.compiled(self.repo), ["a"])
                self.run_in(self.repo, sys.executable, SCRIPT, "save", str(state))

    def test_local_changes_exclude_their_ancestors_from_saved_timestamps(self):
        (self.repo / "a/src/local.rs").write_text("generated")
        (self.repo / "b/src/lib.rs").write_text("changed")
        state = self.repo / "target/state.json"
        self.run_in(self.repo, sys.executable, SCRIPT, "save", str(state))
        entries = json.loads(state.read_text())
        self.assertIn("a/src/lib.rs", entries)
        for path in ("a", "a/src", "b", "b/src", "b/src/lib.rs"):
            self.assertNotIn(path, entries)

    def test_older_commit_change_still_rebuilds(self):
        # Even if a branch edit has a timestamp OLDER than the saved cache, blob mismatch forces rebuild.
        self.run_in(self.repo, "cargo", "build", "--workspace", "--offline")
        state = self.repo / "target/.ci-mtimes/state.json"
        self.run_in(self.repo, sys.executable, SCRIPT, "save", str(state))

        old_ns = (self.repo / "b/src/lib.rs").stat().st_mtime_ns - 10_000_000_000
        (self.repo / "b/src/lib.rs").write_text("pub fn b() -> u32 { 99 }\n")
        self.run_in(self.repo, "git", "add", "b/src/lib.rs")
        self.run_in(self.repo, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "old edit")
        os.utime(self.repo / "b/src/lib.rs", ns=(old_ns, old_ns))

        self.run_in(self.repo, sys.executable, SCRIPT, "restore", str(state))
        self.assertEqual(self.compiled(self.repo), ["b"])

    def test_missing_or_unreadable_state_leaves_source_times_alone(self):
        state = self.repo / "state.json"
        source = self.repo / "a/src/lib.rs"
        os.utime(source, (1, 1))
        before = source.stat().st_mtime_ns
        for contents in (None, '{"a/src/lib.rs":'):
            with self.subTest(contents=contents):
                if contents is not None:
                    state.write_text(contents)
                self.run_in(self.repo, sys.executable, SCRIPT, "restore", str(state))
                self.assertEqual(source.stat().st_mtime_ns, before)

    def test_clock_skew_future_cache_still_rebuilds_changed_file(self):
        self.run_in(self.repo, "cargo", "build", "--workspace", "--offline")
        state = self.repo / "target/.ci-mtimes/state.json"
        self.run_in(self.repo, sys.executable, SCRIPT, "save", str(state))

        future_ns = time.time_ns() + 60_000_000_000
        for p in (self.repo / "target").rglob("*"):
            if p.is_file():
                os.utime(p, ns=(future_ns, future_ns))
        (self.repo / "b/src/lib.rs").write_text("pub fn b() -> u32 { 7 }\n")
        self.run_in(self.repo, "git", "add", "b/src/lib.rs")
        self.run_in(self.repo, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "skew")

        self.run_in(self.repo, sys.executable, SCRIPT, "restore", str(state))
        self.assertEqual(self.compiled(self.repo), ["b"])

    def test_artifacts_newer_than_the_saved_state_still_rebuild_a_changed_file(self):
        # A runner with a slow clock reused artifacts dated by a faster one, then saved its state.
        self.run_in(self.repo, "cargo", "build", "--workspace", "--offline")
        future_ns = time.time_ns() + 60_000_000_000
        for p in (self.repo / "target").rglob("*"):
            if p.is_file():
                os.utime(p, ns=(future_ns, future_ns))
        state = Path(self.dir.name) / "state.json"
        self.run_in(self.repo, sys.executable, SCRIPT, "save", str(state))
        (self.repo / "b/src/lib.rs").write_text("pub fn b() -> u32 { compile_error!(\"stale\") }\n")
        self.run_in(self.repo, "git", "add", "b/src/lib.rs")
        self.run_in(self.repo, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "broken")

        self.run_in(self.repo, sys.executable, SCRIPT, "restore", str(state))
        done = subprocess.run(["cargo", "build", "--workspace", "--offline"], cwd=self.repo, env=ENV, capture_output=True, text=True)
        self.assertNotEqual(done.returncode, 0, "the changed crate was not rebuilt")
        self.assertIn("stale", done.stderr)


if __name__ == "__main__":
    unittest.main()
