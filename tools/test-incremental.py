#!/usr/bin/env python3
"""Verify that cache cleanup preserves current rustc work products."""
import fcntl
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

from incremental import KEEP_UNITS_FOR, MAX_AGE, prune, prune_units, size, units


def session(profile, crate, name, used):
    directory = profile / "incremental" / crate / f"s-{name}-0-cache"
    directory.mkdir(parents=True)
    (directory / "work.o").write_bytes(b"rustc work product")
    (directory.parent / f"s-{name}-0.lock").touch()
    os.utime(directory, (used, used))
    return directory


def unit(profile, crate, number, built, /, *, split=False, kind="lib", **facts):
    """A compiled unit as Cargo leaves it, in the shared folders or (since 1.100) in one of its own."""
    name = f"{number:016x}"
    folder = profile / "build" / crate / name / "fingerprint" if split else profile / ".fingerprint" / f"{crate}-{name}"
    folder.mkdir(parents=True)
    record = folder / f"{kind}-{crate}.json"
    record.write_text(json.dumps({"features": "[]", "path": 1, "profile": 1, "deps": [[number]], **facts}))
    os.utime(record, (built, built))
    if split:
        output = folder.parent / "out" / f"lib{crate}-{name}.rlib"
    else:
        output = profile / "deps" / f"lib{crate}-{name}.rlib"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(b"compiled")
    return output


class SupersededUnits(unittest.TestCase):
    def test_older_dependency_hashes_go_and_everything_else_stays(self):
        now = time.time()
        old = now - KEEP_UNITS_FOR - 60
        for split in (False, True):
            with self.subTest(split=split), tempfile.TemporaryDirectory() as tmp:
                debug = Path(tmp).resolve() / "debug"
                gone = [unit(debug, "core", n, old - n, split=split) for n in (3, 4)]
                kept = [unit(debug, "core", n, old - n, split=split) for n in (1, 2)]
                # Other features, another version, the test build and a fresh unit are all still needed.
                kept += [unit(debug, "core", 5, old - 9, split=split, features='["ffi"]'),
                         unit(debug, "core", 6, old - 9, split=split, path=2),
                         unit(debug, "core", 7, old - 9, split=split, kind="test-lib")]
                kept += [unit(debug, "fresh", 10 + n, now - n, split=split) for n in range(4)]
                script = debug / "build" / f"core-{3:016x}"
                if not split:
                    script.mkdir(parents=True)

                prune_units(debug.parent, now=now)
                self.assertEqual([path for path in kept if not path.is_file()], [])
                self.assertEqual([path for path in gone if path.exists()], [])
                self.assertFalse(script.exists())
                self.assertEqual(len(list(units(debug))), len(kept))

    def test_a_profile_in_use_is_left_alone(self):
        with tempfile.TemporaryDirectory() as tmp:
            debug = Path(tmp).resolve() / "debug"
            outputs = [unit(debug, "core", n, n) for n in range(1, 5)]
            with (debug / ".cargo-lock").open("a+b") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                prune_units(debug.parent)
                self.assertTrue(all(path.is_file() for path in outputs))
            prune_units(debug.parent)
            self.assertEqual([path.is_file() for path in outputs], [False, False, True, True])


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

    def test_cargo_rebuilds_a_removed_unit(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            (root / "Cargo.toml").write_text('[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n'
                                             '[features]\na = []\nb = []\n')
            (root / "src").mkdir()
            (root / "src/lib.rs").write_text("")
            env = dict(os.environ, CARGO_TARGET_DIR=str(root / "target"), RUSTC_WRAPPER="")
            env.pop("CARGO_BUILD_BUILD_DIR", None)

            def build(*flags):
                out = subprocess.run(["cargo", "build", "--offline", *flags], cwd=root, env=env, check=True,
                                     capture_output=True, text=True).stderr
                return "Compiling" in out

            self.assertTrue(build())
            record = next(path for _, folder in units(root / "target/debug") for path in folder.glob("lib-*.json"))
            facts = json.loads(record.read_text())
            os.utime(record, (1, 1))
            for number in (1, 2):
                unit(root / "target/debug", "probe", number, 2, **{**facts, "deps": [[number]]})
            self.assertFalse(build())
            prune_units(root / "target")
            self.assertFalse(record.exists())
            self.assertTrue(build())
            self.assertFalse(build())


if __name__ == "__main__":
    unittest.main()
