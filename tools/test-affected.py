#!/usr/bin/env python3
"""tools/affected.py: its modes over a small graph, and its output over the real workspace."""
import importlib.util
from pathlib import Path
import subprocess
import sys
import unittest

SCRIPT = Path(__file__).with_name("affected.py")
spec = importlib.util.spec_from_file_location("affected", SCRIPT)
affected = importlib.util.module_from_spec(spec)
spec.loader.exec_module(affected)

NAMES = ("library", "core", "android", "desktop", "desktop-ui", "settings", "testdir")
DIRS = {f"crates/{n}/": f"nori-{n}" for n in NAMES}
# core uses library, android uses core, desktop uses desktop-ui, and library's tests use testdir.
USERS = {name: set() for name in DIRS.values()} | {
    "nori-library": {"nori-core"},
    "nori-core": {"nori-android"},
    "nori-desktop-ui": {"nori-desktop"},
    "nori-testdir": {"nori-library"},
}


def crates(*names):
    return {f"nori-{n}" for n in names}


class Modes(unittest.TestCase):
    def test_touched_and_affected_crates(self):
        # changed path, touched, affected
        cases = [
            ("crates/library/src/lib.rs", crates("library", "testdir"), crates("library", "core", "android", "testdir")),
            ("crates/desktop/src/main.rs", crates("desktop", "testdir"), crates("desktop", "testdir")),
            ("crates/desktop-ui/ui/app.slint", crates("desktop-ui", "testdir"), crates("desktop-ui", "desktop", "testdir")),
            ("android/app/src/main/res/font/inter.ttf", crates("desktop", "testdir"), crates("desktop", "testdir")),
            ("android/app/src/main/assets/licenses.json", crates("settings", "testdir"), crates("settings", "testdir")),
            # The crate that always runs brings none of its users with it.
            ("docs/developers/building.md", crates("testdir"), crates("testdir")),
            # Tooling and workflows are no crate's input.
            ("tools/affected.py", crates("testdir"), crates("testdir")),
            (".github/workflows/checks.yml", crates("testdir"), crates("testdir")),
            ("crates/testdir/src/lib.rs", crates("testdir"), crates("testdir", "library", "core", "android")),
        ]
        for path, touched, reached in cases:
            with self.subTest(path):
                self.assertEqual(affected.touched([path], DIRS), touched)
                self.assertEqual(affected.affected([path], DIRS, USERS), reached)

    def test_every_crate(self):
        cases = {
            "no paths": [],
            "a list cut short": [f"docs/{i}.md" for i in range(affected.LISTED)],
            "a manifest": ["crates/library/src/lib.rs", "Cargo.lock"],
        }
        for case, paths in cases.items():
            with self.subTest(case):
                self.assertIsNone(affected.touched(paths, DIRS))
                self.assertIsNone(affected.affected(paths, DIRS, USERS))


class Workspace(unittest.TestCase):
    def run_script(self, path, *flags):
        done = subprocess.run([sys.executable, str(SCRIPT), *flags], input=path + "\n", capture_output=True,
                              text=True, check=True, cwd=SCRIPT.parent.parent)
        return done.stdout.strip()

    def test_a_library_change_touches_it_and_reaches_its_users(self):
        path = "crates/library/src/lib.rs"
        self.assertEqual(self.run_script(path, "--touched"), "-p nori-library -p nori-testdir")
        reached = self.run_script(path).split()[1::2]
        self.assertLessEqual({"nori-library", "nori-core", "nori-android", "nori-testdir"}, set(reached))
        self.assertNotIn("nori-player", reached)
        self.assertEqual(self.run_script(path, "--touched", "--tests"), "package(nori-library) | package(nori-testdir)")

    def test_every_crate_prints_nothing(self):
        for flags in ((), ("--touched",), ("--tests",)):
            with self.subTest(flags):
                self.assertEqual(self.run_script("Cargo.toml", *flags), "")


if __name__ == "__main__":
    unittest.main()
