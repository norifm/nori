#!/usr/bin/env python3
"""Check which crates are built and when their cached tests expire."""
import hashlib
from pathlib import Path
import runpy
import unittest

from affected import affected, workspace

changed = runpy.run_path(str(Path(__file__).with_name("check-changed.py")))
test_keys = changed["test_keys"]


class BuildSelection(unittest.TestCase):
    def test_selected_clients_and_shared_features(self):
        graph = workspace()
        for path, expected in {
            "crates/cli/src/main.rs": "-p nori-cli -p nori-testdir",
            "crates/desktop/src/main.rs": "-p nori-desktop -p nori-testdir",
            "crates/desktop-ui/ui/app.slint": "-p nori-desktop -p nori-desktop-ui -p nori-testdir",
            "crates/android/src/lib.rs": "-p nori-android -p nori-testdir",
            "crates/host/src/lib.rs": "--workspace",
            "crates/sign-in-window/src/lib.rs": "--workspace",
            "Cargo.lock": "--workspace",
        }.items():
            with self.subTest(path=path):
                self.assertEqual(changed["build_flags"](affected([path], *graph)), expected.split())


class TestKeys(unittest.TestCase):
    def test_dependency_changes_invalidate_only_its_users_and_checkout_tests(self):
        deps = {"library": set(), "core": {"library"}, "engine": {"core"}, "unrelated": set(), "nori-testdir": set()}
        sources = {crate: hashlib.sha256(crate.encode()) for crate in deps}
        shared = hashlib.sha256(b"lockfile, configuration and compiler")
        checkout = hashlib.sha256(b"all checkout files")
        before = test_keys(shared, checkout, sources, deps, deps)
        sources["library"].update(b"edit")
        checkout.update(b"edit")
        after = test_keys(shared, checkout, sources, deps, deps)
        self.assertEqual({name for name in deps if before[name] != after[name]},
                         {"library", "core", "engine", "nori-testdir"})
        shared.update(b"new toolchain")
        updated = test_keys(shared, checkout, sources, deps, deps)
        self.assertTrue(all(after[name] != updated[name] for name in deps))


if __name__ == "__main__":
    unittest.main()
