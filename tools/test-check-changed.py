#!/usr/bin/env python3
"""Check which crates are built and when their cached tests expire."""
import hashlib
import os
from pathlib import Path
import runpy
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import MagicMock, patch

from affected import affected, workspace

changed = runpy.run_path(str(Path(__file__).with_name("check-changed.py")))
test_keys = changed["test_keys"]


class BuildSelection(unittest.TestCase):
    def test_selected_clients_and_shared_features(self):
        graph = workspace()
        for path, expected in {
            "crates/testdir/tests/web_compress.rs": "-p nori-testdir",
            "crates/testdir/src/lib.rs": "--workspace",
            "crates/cli/src/main.rs": "-p nori-cli -p nori-testdir",
            "crates/desktop/src/main.rs": "-p nori-desktop -p nori-testdir",
            "crates/desktop-ui/ui/app.slint": "-p nori-desktop -p nori-desktop-ui -p nori-testdir",
            "crates/android/src/lib.rs": "-p nori-android -p nori-testdir",
            "crates/host/src/lib.rs": "--workspace",
            "crates/sign-in-window/src/lib.rs": "--workspace",
            "Cargo.lock": "--workspace",
        }.items():
            with self.subTest(path=path):
                self.assertEqual(changed["build_flags"](affected([path], *graph), graph[1]), expected.split())

    def test_integration_tests_keep_features_enabled_by_other_crates(self):
        graph = workspace()
        selected = affected(["crates/engine/tests/core.rs"], *graph)
        tree = "nori-engine v1.0 (/a path/engine)|core,testing\nnori-host v1.0|desktop\n"
        with patch("subprocess.check_output", return_value=tree):
            self.assertEqual(changed["build_flags"](selected, graph[1]),
                             ["-p", "nori-engine", "-p", "nori-testdir", "--features",
                              "nori-engine/core,nori-engine/testing"])
        with patch("subprocess.check_output", return_value=""):
            self.assertEqual(changed["build_flags"](selected, graph[1]), ["--workspace"])

    def test_unified_features_need_no_wider_build(self):
        graph = workspace()
        selected = affected(["crates/engine/tests/core.rs"], *graph)
        with patch.dict(os.environ, CARGO_RESOLVER_FEATURE_UNIFICATION="workspace"):
            self.assertEqual(changed["build_flags"](selected, graph[1]), ["-p", "nori-engine", "-p", "nori-testdir"])
            self.assertEqual(changed["build_flags"](None, graph[1]), ["--workspace"])


class Checks(unittest.TestCase):
    def test_a_failure_in_either_check_fails_the_run(self):
        def run(tests, clippy):
            def cargo(command, **_):
                return subprocess.CompletedProcess(command, tests if command[:3] == ["cargo", "nextest", "run"] else 0)

            lint = MagicMock()
            lint.wait.return_value = clippy
            with TemporaryDirectory() as scratch, patch("subprocess.run", side_effect=cargo), \
                 patch("subprocess.Popen", return_value=lint):
                return changed["run_checks"](["--workspace"], [], Path(scratch))

        self.assertEqual([run(0, 0), run(100, 0), run(0, 101), run(100, 101)], [0, 100, 101, 100])


class TestKeys(unittest.TestCase):
    def test_checkout_edits_only_expire_the_checkout_tests(self):
        packages = {"crates/cli/": "nori-cli", "crates/testdir/": "nori-testdir"}
        deps = {"nori-cli": {"nori-testdir"}, "nori-testdir": set()}

        def keys(path):
            with patch("subprocess.check_output", return_value=os.fsencode(path)):
                return test_keys(*changed["file_fingerprints"](packages, ["--workspace"]), deps, deps)

        before = keys("")
        for path in ("docs/developers/testing.md", "AGENTS.md", "crates/README.md", "crates/testdir/tests/main.rs"):
            with self.subTest(path=path):
                after = keys(path)
                self.assertEqual(before["nori-cli"], after["nori-cli"])
                self.assertNotEqual(before["nori-testdir"], after["nori-testdir"])
        for path in ("docs/brand/nori.ico", "Cargo.lock", "crates/testdir/src/lib.rs", "crates/cli/src/main.rs"):
            with self.subTest(path=path):
                self.assertNotEqual(before["nori-cli"], keys(path)["nori-cli"])

    def test_invocation_ids_can_change_but_build_and_test_inputs_matter(self):
        def key(**env):
            with patch.dict(os.environ, env), patch("subprocess.check_output", return_value=b""):
                return changed["file_fingerprints"]({}, ["--workspace"])[0].digest()

        old = key(CODEX_TOOL_CALL_ID="a", CLAUDE_CODE_SESSION_ID="a", OLDPWD="/a", SHLVL="1")
        self.assertEqual(old, key(CODEX_TOOL_CALL_ID="b", CLAUDE_CODE_SESSION_ID="b", OLDPWD="/b", SHLVL="2"))
        self.assertNotEqual(key(RUSTFLAGS="-Copt-level=1"), key(RUSTFLAGS="-Copt-level=2"))
        self.assertNotEqual(key(NORI_TUI_DUMP="one"), key(NORI_TUI_DUMP="two"))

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
