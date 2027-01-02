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
from unittest.mock import patch

from incremental import (IDLE_STAMP, KEEP_UNITS_FOR, MAX_AGE, STAMP, clean_idle, clean_worktree,
                         prune, prune_units, size, units)


def session(profile, crate, name, used):
    directory = profile / "incremental" / crate / f"s-{name}-0-cache"
    directory.mkdir(parents=True)
    (directory / "work.o").write_bytes(b"rustc work product")
    (directory.parent / f"s-{name}-0.lock").touch()
    os.utime(directory, (used, used))
    return directory


def unit(profile, crate, number, built, /, *, split=False, kind="lib", uses=(), **facts):
    """A compiled unit as Cargo leaves it, in the shared folders or (since 1.100) in one of its own.

    `uses` has the numbers of the units it was built with.
    """
    name = f"{number:016x}"
    folder = profile / "build" / crate / name / "fingerprint" if split else profile / ".fingerprint" / f"{crate}-{name}"
    folder.mkdir(parents=True)
    record = folder / f"{kind}-{crate}.json"
    deps = [[0, "dependency", False, other] for other in uses]
    record.write_text(json.dumps({"features": "[]", "path": 1, "profile": 1, "deps": deps, **facts}))
    record.with_suffix("").write_text(number.to_bytes(8, "little").hex())
    os.utime(record, (built, built))
    if split:
        output = folder.parent / "out" / f"lib{crate}-{name}.rlib"
    else:
        output = profile / "deps" / f"lib{crate}-{name}.rlib"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(b"compiled")
    (profile / ".cargo-lock").touch()
    return output


class SupersededUnits(unittest.TestCase):
    def test_older_dependency_hashes_go_and_everything_else_stays(self):
        now = time.time()
        old = now - KEEP_UNITS_FOR - 60
        for split in (False, True):
            with self.subTest(split=split), tempfile.TemporaryDirectory() as tmp:
                debug = Path(tmp).resolve() / "debug"
                gone = [unit(debug, "core", n, old - n, split=split) for n in (2, 3, 4)]
                kept = [unit(debug, "core", 1, old, split=split)]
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

    def test_an_older_unit_in_use_stays(self):
        now = time.time()
        old = now - KEEP_UNITS_FOR - 60
        for split in (False, True):
            with self.subTest(split=split), tempfile.TemporaryDirectory() as tmp:
                debug = Path(tmp).resolve() / "debug"
                # The app and a build script each have their own "shared", built with their own "base".
                kept = [unit(debug, "base", 1, old - 9, split=split), unit(debug, "base", 2, old, split=split),
                        unit(debug, "shared", 3, old - 9, split=split, uses=[1]),
                        unit(debug, "shared", 4, old, split=split, uses=[2]),
                        unit(debug, "script", 5, old, split=split, uses=[3])]
                gone = [unit(debug, "base", 6, old - 20, split=split),
                        unit(debug, "script", 7, old - 20, split=split, uses=[6])]
                prune_units(debug.parent, now=now)
                self.assertEqual([path for path in kept if not path.is_file()], [])
                self.assertEqual([path for path in gone if path.exists()], [])

    def test_incremental_data_goes_with_its_units(self):
        now = time.time()
        old = now - KEEP_UNITS_FOR - 60
        with tempfile.TemporaryDirectory() as tmp:
            debug = Path(tmp).resolve() / "debug"
            for number, kind in enumerate(("lib", "test-lib", "lib"), 1):
                unit(debug, "nori-core", number, old - number, kind=kind)
            sessions = [session(debug, f"{crate}-{number}", "used", old - number).parent
                        for crate in ("nori_core", "gone") for number in (1, 2, 3)]
            sessions.append(session(debug, "fresh-1", "used", now).parent)
            for folder in sessions[:-1]:
                os.utime(folder, (old - int(folder.name[-1]),) * 2)
            prune_units(debug.parent, now=now)
            self.assertEqual([folder.name for folder in sessions if folder.exists()],
                             ["nori_core-1", "nori_core-2", "gone-1", "gone-2", "gone-3", "fresh-1"])

    def test_incremental_flavors_share_a_hash_and_keep_each_profile(self):
        now = time.time()
        old = now - KEEP_UNITS_FOR - 60
        with tempfile.TemporaryDirectory() as tmp:
            debug = Path(tmp).resolve() / "debug"
            paths = {}
            for number, profile in ((1, 1), (2, 2), (3, 1)):
                built = old - number
                unit(debug, "nori-player", number, built, profile=profile, split=True)
                for flavor in ("main", "lto"):
                    path = session(debug, f"nori_player-{number}-{flavor}", "used", built)
                    os.utime(path.parent, (built, built))
                    paths[number, flavor] = path
            unknown = session(debug, "nori_player-4-unknown", "used", 1)
            os.utime(unknown.parent, (1, 1))
            extra = paths[3, "main"].parent / "s-some-other-data"
            extra.mkdir()
            os.utime(extra, (1, 1))
            os.utime(extra.parent, (old - 3, old - 3))
            prune(debug.parent, now=now)
            prune_units(debug.parent, now=now)
            for (number, flavor), path in paths.items():
                self.assertEqual(path.exists(), number != 3, path)
            self.assertTrue(extra.exists())
            self.assertTrue(unknown.exists())
            # No superseded fingerprints remain, even if another old cache appears.
            orphan = session(debug, "nori_player-5-main", "used", 1)
            os.utime(orphan.parent, (1, 1))
            prune_units(debug.parent, now=now)
            self.assertTrue(orphan.exists())

    def test_older_retained_profile_prevents_ambiguous_removal(self):
        with tempfile.TemporaryDirectory() as tmp:
            debug = Path(tmp).resolve() / "debug"
            for number, profile in ((1, 2), (2, 1), (3, 1)):
                unit(debug, "probe", number, number, profile=profile)
                path = session(debug, f"probe-{number}-main", "used", number)
                os.utime(path.parent, (number, number))
            prune_units(debug.parent)
            self.assertEqual(len(list((debug / "incremental").iterdir())), 3)

    def test_cleanup_skips_unmarked_and_linked_directories(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            target = root / "target"
            unmarked = target / "custom"
            foreign = session(unmarked, "probe-1", "old", 1)
            (unmarked / ".cargo-other-lock").touch()
            external = root / "external"
            outputs = [unit(external, "probe", n, n) for n in (1, 2)]
            cache = session(external, "probe-1", "old", 1)
            os.utime(cache.parent, (1, 1))
            (target / "linked").symlink_to(external)
            debug = target / "debug"
            for n in (1, 2):
                unit(debug, "probe", n, n, split=True)
            for name in ("incremental", "deps"):
                (debug / name).symlink_to(external / name)
            prune(target)
            prune_units(target)
            self.assertTrue(foreign.exists())
            self.assertFalse((unmarked / ".cargo-lock").exists())
            self.assertFalse((unmarked / ".cargo-build-lock").exists())
            self.assertTrue(cache.exists())
            self.assertTrue(all(path.exists() for path in outputs))

    def test_an_unrecognized_unit_is_left_alone(self):
        with tempfile.TemporaryDirectory() as tmp:
            debug = Path(tmp).resolve() / "debug"
            first = unit(debug, "probe", 1, 1, split=True)
            unit(debug, "probe", 2, 2, split=True)
            unknown = first.parent.parent.with_name("experiment")
            first.parent.parent.rename(unknown)
            prune_units(debug.parent)
            self.assertTrue((unknown / "out" / first.name).exists())

    def test_a_profile_in_use_is_left_alone(self):
        with tempfile.TemporaryDirectory() as tmp:
            debug = Path(tmp).resolve() / "debug"
            outputs = [unit(debug, "core", n, n) for n in range(1, 5)]
            with (debug / ".cargo-lock").open("a+b") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                prune_units(debug.parent)
                self.assertTrue(all(path.is_file() for path in outputs))
            prune_units(debug.parent)
            self.assertEqual([path.is_file() for path in outputs], [False, False, False, True])

    def test_idle_sweep_retries_busy_profiles_then_only_expires_sessions(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp).resolve()
            debug = target / "debug"
            old = time.time() - 3 * KEEP_UNITS_FOR
            replaced = unit(debug, "core", 1, old)
            current = unit(debug, "core", 2, old + 1)
            (target / STAMP).touch()
            os.utime(target / STAMP, (old, old))
            with (debug / ".cargo-lock").open("a+b") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                clean_idle(target)
                self.assertTrue(replaced.exists())
            clean_idle(target)
            self.assertFalse(replaced.exists())

            swept = old + 2 * KEEP_UNITS_FOR - 60
            os.utime(target / IDLE_STAMP, (swept, swept))
            expired = session(debug, "core-1", "expired", time.time() - MAX_AGE - 1)
            with patch("incremental.units", side_effect=AssertionError("reread unchanged fingerprints")):
                clean_idle(target)
            self.assertFalse(expired.exists())

            # A local build makes the next idle sweep necessary again.
            unit(debug, "core", 3, swept)
            os.utime(target / IDLE_STAMP, (swept, swept))
            os.utime(target / STAMP, (swept, swept))
            clean_idle(target)
            self.assertFalse(current.exists())

    def test_a_build_cleans_idle_worktrees(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve() / "main"
            (root / "src").mkdir(parents=True)
            (root / "src/lib.rs").touch()
            (root / "Cargo.toml").write_text('[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n')

            def git(*command):
                subprocess.run(["git", "-c", "user.name=nori", "-c", "user.email=nori@localhost", *command],
                               cwd=root, check=True, capture_output=True)

            git("init")
            git("add", ".")
            git("commit", "-m", "probe")
            now = time.time()
            outputs = {}
            # `other` was not built through the queue: its folder may be somebody's own.
            for name, cleaned in (("idle", now - KEEP_UNITS_FOR - 60), ("busy", now - 60),
                                  ("other", None), ("linked", None)):
                git("worktree", "add", str(root.parent / name))
                target = root.parent / name / "target"
                outputs[name] = [unit(target / "debug", "core", n, n) for n in (1, 2)]
                if cleaned:
                    (target / STAMP).touch()
                    os.utime(target / STAMP, (cleaned, cleaned))
            # A link must not opt another checkout in or modify an unrelated file.
            external = root.parent / "notes"
            external.write_text("notes")
            os.utime(external, (1, 1))
            (root.parent / "linked" / "target" / STAMP).symlink_to(external)
            clean_worktree(root)
            self.assertEqual(external.stat().st_mtime, 1)
            self.assertEqual({name: [path.is_file() for path in paths] for name, paths in outputs.items()},
                             {"idle": [False, True], "busy": [True, True], "other": [True, True],
                              "linked": [True, True]})


class Incremental(unittest.TestCase):
    def test_expiration_and_disk_limit(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp).resolve()
            debug = target / "debug"
            release = target / "aarch64-apple-darwin" / "release"
            now = time.time()
            superseded = session(debug, "first-1", "superseded", now - 60)
            current = session(debug, "first-1", "current", now)
            expired = session(release, "expired-1", "expired", now - MAX_AGE - 1)
            less_recent = session(release, "prior-1", "prior", now - 120)
            busy = session(target / "test", "busy-1", "busy", now - MAX_AGE - 1)
            for profile in (debug, release):
                (profile / ".cargo-lock").touch()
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
            for name in ("with-resource.py", "incremental.py", "sccache_roots.py", "warm_target.py", "ci-mtime.py"):
                shutil.copyfile(Path(__file__).with_name(name), tools / name)
            # TMPDIR: a queue of its own, not a turn behind the machine's builds.
            env = dict(os.environ, CARGO_INCREMENTAL="1", CARGO_TARGET_DIR=str(target), RUSTC_WRAPPER="", TMPDIR=str(root))
            env.pop("CARGO_BUILD_BUILD_DIR", None)
            env.pop("NORI_HELD_RESOURCES", None)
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
            record = next(path for _, _, folder in units(root / "target/debug") for path in folder.glob("lib-*.json"))
            facts = json.loads(record.read_text())
            os.utime(record, (1, 1))
            for number in (1, 2):
                unit(root / "target/debug", "probe", number, 2, **{**facts, "deps": []})
            self.assertFalse(build())
            prune_units(root / "target")
            self.assertFalse(record.exists())
            self.assertTrue(build())
            self.assertFalse(build())


if __name__ == "__main__":
    unittest.main()
