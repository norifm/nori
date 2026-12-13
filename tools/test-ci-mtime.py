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
RMETA = str(Path(__file__).with_name("ci-rmeta.py"))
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

    def test_metadata_round_trip_keeps_cargo_fresh(self):
        self.assertEqual(self.compiled(self.repo), ["a", "b"])
        deps = self.repo / "target/debug/deps"
        original = {p: (p.read_bytes(), p.stat().st_mtime_ns) for p in deps.glob("*.rmeta")}
        self.assertTrue(original)
        self.run_in(self.repo, sys.executable, RMETA, "pack")
        for path, (data, _) in original.items():
            if data in path.with_suffix(".rlib").read_bytes():
                self.assertFalse(path.exists())
        self.run_in(self.repo, sys.executable, RMETA, "restore")
        for path, expected in original.items():
            self.assertEqual((path.read_bytes(), path.stat().st_mtime_ns), expected)
        self.assertEqual(self.compiled(self.repo), [])

    def test_only_exact_embedded_metadata_is_reused(self):
        deps = self.repo / "target/wasm32-unknown-unknown/debug/deps"
        deps.mkdir(parents=True)
        data = b"rust" * 100
        for name in ("only", "partial", "same"):
            (deps / f"lib{name}.rmeta").write_bytes(data)
        (deps / "libpartial.rlib").write_bytes(data[:-1] + b"x")
        (deps / "libsame.rlib").write_bytes(b"prefix" + data + b"more")
        self.run_in(self.repo, sys.executable, RMETA, "pack")
        self.assertEqual((deps / "libonly.rmeta").read_bytes(), data)
        self.assertEqual((deps / "libpartial.rmeta").read_bytes(), data)
        self.assertFalse((deps / "libsame.rmeta").exists())
        (deps / "libsame.rlib").write_bytes(b"prefix" + b"x" * len(data))
        self.run_in(self.repo, sys.executable, RMETA, "restore")
        self.assertFalse((deps / "libsame.rmeta").exists())
        self.assertFalse((deps / "libsame.rlib").exists())

    def test_unchanged_crate_stays_fresh_and_changed_crate_rebuilds(self):
        self.run_in(self.repo, "cargo", "build", "--workspace", "--offline")
        state = self.repo / "target/.ci-mtimes/state.json"
        self.run_in(self.repo, sys.executable, SCRIPT, "save", str(state))

        # Simulate a fresh CI checkout at the same path with newer file mtimes and a change in crate `b`.
        time.sleep(0.05)
        (self.repo / "b/src/lib.rs").write_text("pub fn b() -> u32 { 3 }\n")
        self.run_in(self.repo, "git", "add", "b/src/lib.rs")
        self.run_in(self.repo, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "edit b")
        for p in self.repo.rglob("*"):
            if p.is_file() and ".git" not in p.parts and "target" not in p.parts:
                os.utime(p, None)

        self.run_in(self.repo, sys.executable, SCRIPT, "restore", str(state))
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

    def test_missing_state_is_a_no_op(self):
        self.run_in(self.repo, sys.executable, SCRIPT, "restore", str(self.repo / "target/.ci-mtimes/missing.json"))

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


if __name__ == "__main__":
    unittest.main()
