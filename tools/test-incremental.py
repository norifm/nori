#!/usr/bin/env python3
"""Verify that cache cleanup preserves current rustc work products."""
import fcntl
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

from incremental import MAX_AGE, prune, size


def session(profile, crate, name, used):
    directory = profile / "incremental" / crate / f"s-{name}-0-cache"
    directory.mkdir(parents=True)
    (directory / "work.o").write_bytes(b"rustc work product")
    (directory.parent / f"s-{name}-0.lock").touch()
    os.utime(directory, (used, used))
    return directory


class Incremental(unittest.TestCase):
    def test_expiration_and_disk_limit(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp).resolve()
            debug = target / "debug"
            release = target / "aarch64-apple-darwin" / "release"
            now = time.time()
            superseded = session(debug, "first", "superseded", now - 60)
            current = session(debug, "first", "current", now)
            expired = session(release, "expired", "expired", now - MAX_AGE - 1)
            less_recent = session(release, "prior", "prior", now - 120)
            busy = session(target / "test", "busy", "busy", now - MAX_AGE - 1)
            binary = debug / "nori"
            binary.touch()

            with (target / "test" / ".cargo-build-lock").open("a+b") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                prune(target, limit=size(current), now=now)
                self.assertTrue(busy.is_dir())
            self.assertTrue(binary.is_file())
            self.assertTrue(current.is_dir())
            self.assertFalse(superseded.exists())
            self.assertFalse(expired.parent.exists())
            self.assertFalse(less_recent.parent.exists())
            prune(target, limit=size(current), now=now)
            self.assertFalse(busy.parent.exists())

    def test_next_cargo_edit_reuses_objects(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            (root / "Cargo.toml").write_text('[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n')
            (root / "src").mkdir()
            source = root / "src/lib.rs"
            source.write_text("pub fn value() -> u32 { 42 }\n")
            target = root / "target"
            tools = root / "tools"
            tools.mkdir()
            for name in ("with-resource.py", "incremental.py"):
                shutil.copyfile(Path(__file__).with_name(name), tools / name)
            env = dict(os.environ, CARGO_INCREMENTAL="1", CARGO_TARGET_DIR=str(target), RUSTC_WRAPPER="")
            env.pop("CARGO_BUILD_BUILD_DIR", None)
            command = [sys.executable, tools / "with-resource.py", "build", "cargo", "build", "--offline"]
            subprocess.run(command, cwd=root, env=env, check=True, capture_output=True)

            incrementals = target / "debug/incremental"
            before = next(incrementals.glob("probe-*/s-*/work-products.bin"))
            obsolete = session(target / "debug", before.parent.parent.name, "obsolete", time.time() - MAX_AGE - 1)
            # CI disables incremental compilation. Such a command has no new sessions to prune.
            subprocess.run(command, cwd=root, env=dict(env, CARGO_INCREMENTAL="0"), check=True, capture_output=True)
            self.assertTrue(obsolete.exists())
            objects = {path.stat().st_ino for path in before.parent.glob("*.o")}
            self.assertTrue(objects)
            subprocess.run(command, cwd=root, env=env, check=True, capture_output=True)
            self.assertTrue(before.exists())
            self.assertFalse(obsolete.exists())

            source.write_text("pub fn value() -> u32 { 42 }\n// An edit with unchanged code generation.\n")
            subprocess.run(command, cwd=root, env=env, check=True, capture_output=True)
            candidates = incrementals.glob("probe-*/s-*/*.o")
            self.assertTrue(any(path.parent != before.parent and path.stat().st_ino in objects for path in candidates))


if __name__ == "__main__":
    unittest.main()
