#!/usr/bin/env python3
"""Check that the changed-test cache follows content through workspace dependencies."""
import hashlib
from pathlib import Path
import runpy
import unittest

test_keys = runpy.run_path(str(Path(__file__).with_name("check-changed.py")))["test_keys"]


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
