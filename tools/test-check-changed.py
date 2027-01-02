#!/usr/bin/env python3
"""Check which crates are built and when their cached tests expire."""
from contextlib import chdir
from functools import partial
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import MagicMock, patch
import xml.etree.ElementTree as ET

from affected import ALWAYS, EVERYWHERE, READ_BY, affected, workspace
import tested

changed = runpy.run_path(str(Path(__file__).with_name("check-changed.py")))


def rust_sources():
    paths = tested.git_paths("ls-files", "--cached", "--others", "--exclude-standard", "crates/*.rs")
    return (path for path in paths if Path(path).is_file())


class BuildSelection(unittest.TestCase):
    def setUp(self):
        # Exercise the stable resolver even from a shell set up for nightly. The unified case opts in.
        self.enterContext(patch.dict(os.environ))
        os.environ.pop("CARGO_RESOLVER_FEATURE_UNIFICATION", None)

    def test_selected_clients_and_shared_features(self):
        graph = workspace()
        for path, expected in {
            "crates/testdir/tests/web_compress.rs": "-p nori-testdir",
            "crates/testdir/src/lib.rs": "--workspace",
            "crates/cli/src/main.rs": "-p nori-cli -p nori-testdir",
            "crates/desktop/src/main.rs": "-p nori-desktop -p nori-testdir",
            "crates/desktop-ui/ui/app.slint": "-p nori-desktop -p nori-desktop-ui -p nori-testdir",
            "crates/words/src/lib.rs": "--workspace",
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
            def cargo(command, **options):
                if "binaries-only" in command:
                    options["stdout"].write(b"{}")
                return subprocess.CompletedProcess(command, 0)

            lint = MagicMock()
            lint.wait.return_value = clippy
            with TemporaryDirectory() as scratch, patch("subprocess.run", side_effect=cargo), \
                 patch("subprocess.Popen", return_value=lint), patch("tested.run", return_value=tests):
                return changed["run_checks"](["--workspace"], {"nori-core"}, lambda listing: listing, Path(scratch))

        self.assertEqual([run(0, 0), run(100, 0), run(0, 101), run(100, 101)], [0, 100, 101, 100])


class Queue(unittest.TestCase):
    """Only a run with something left to check waits for the machine."""

    def run_main(self, saved, **env):
        main = changed["main"]
        inputs = MagicMock(sources={})
        inputs.key.side_effect = lambda name, *_: f"{name} now"
        checks, queue = MagicMock(return_value=0), MagicMock(side_effect=SystemExit)
        with patch.dict(main.__globals__, run_checks=checks, git_paths=lambda *_: [], affected=lambda *_: {"nori-cli", ALWAYS}), \
             patch("subprocess.check_output", return_value="base\n"), patch("tested.store"), \
             patch.dict(main.__globals__, workspace=lambda: ({}, {"nori-cli": set(), ALWAYS: set()})), \
             patch("tested.Inputs.with_tools", return_value=inputs), patch("tested.load", return_value=saved), \
             patch("os.execv", queue), patch.dict(os.environ, {"NORI_HELD_RESOURCES": "", "NORI_RETEST": "", **env}):
            try:
                code = main()
            except SystemExit:
                code = None
        return code, checks.called, queue.called

    def test_a_verified_tree_returns_without_the_queue(self):
        passed = {"nori-cli": "nori-cli now", ALWAYS: f"{ALWAYS} now"}
        self.assertEqual(self.run_main(passed), (0, False, False))
        # One key that differs queues, and so does asking for the tests again.
        self.assertEqual(self.run_main({**passed, ALWAYS: "before"}), (None, False, True))
        self.assertEqual(self.run_main(passed, NORI_RETEST="1"), (None, False, True))

    def test_its_turn_runs_the_checks(self):
        self.assertEqual(self.run_main({}, NORI_HELD_RESOURCES="build"), (0, True, False))

    def test_the_key_is_the_same_in_and_out_of_the_queue(self):
        def keys(held):
            with patch.dict(os.environ, NORI_HELD_RESOURCES=held):
                return changed["environment"](), changed["environment"](changed["READ_BY_TESTS"])
        self.assertEqual(keys(""), keys("build"))


class TestKeys(unittest.TestCase):
    PACKAGES = {"crates/cli/": "nori-cli", "crates/core/": "nori-core", "crates/plugin-sdk/": "nori-plugin-sdk",
                "crates/testdir/": "nori-testdir"}
    DEPENDENCIES = {"nori-cli": {"nori-core", "nori-testdir"}, "nori-core": {"nori-plugin-sdk"},
                    "nori-plugin-sdk": set(), "nori-testdir": set()}

    def expired(self, path, files):
        """The crates whose key over `files` changes with the file at `path`."""
        def keys(paths):
            with patch("tested.git_paths", return_value=paths):
                inputs = tested.Inputs(self.PACKAGES, [])
            return {name: inputs.key(name, self.DEPENDENCIES, getattr(inputs, files)) for name in self.DEPENDENCIES}
        with TemporaryDirectory() as root, chdir(root):
            absent = keys([])
            file = Path(path)
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(b"first")
            before = keys([path])
            file.write_bytes(b"other")
            after = keys([path])
        added = {name for name in absent if absent[name] != before[name]}
        edited = {name for name in before if before[name] != after[name]}
        self.assertEqual(added, edited, "changing a file must invalidate the same keys as adding it")
        return edited

    @unittest.skipUnless(shutil.which("ruby"), "workflow parsing requires Ruby")
    def test_ci_reuses_programs_across_unrelated_job_edits(self):
        path = Path(".github/workflows/checks.yml")

        def keys(web="bundle", rust="test", tool="stable"):
            path.write_text(f"""env: {{TOOL: {tool}}}
jobs:
  changes:
    steps: [{{id: touched}}]
  web:
    steps: [{{run: {web}}}]
  rust:
    steps: [{{run: {rust}}}]
""")
            inputs = tested.Inputs(self.PACKAGES, [])
            return {name: inputs.key(name, self.DEPENDENCIES, inputs.read) for name in self.DEPENDENCIES}

        with TemporaryDirectory() as root, chdir(root), patch.dict(os.environ, NORI_TESTED="tested.json"), \
                patch("tested.git_paths", return_value=[str(path)]):
            path.parent.mkdir(parents=True)
            before, after = keys(), keys(web="changed")
            self.assertEqual({name for name in before if before[name] != after[name]}, {ALWAYS})
            for changed in (keys(rust="changed"), keys(tool="nightly")):
                self.assertTrue(all(before[name] != changed[name] for name in before))

    def test_an_edit_expires_the_crates_that_build_with_it(self):
        everything = set(self.DEPENDENCIES)
        for path, crates in {
            "docs/developers/testing.md": {"nori-testdir"},
            "AGENTS.md": {"nori-testdir"},
            "crates/testdir/tests/main.rs": {"nori-testdir"},
            "tools/check.sh": {"nori-testdir"},
            "docs/brand/nori.ico": {"nori-cli", "nori-testdir"},
            "support/worker/src/offered.json": {"nori-core", "nori-cli", "nori-testdir"},
            "crates/testdir/src/lib.rs": {"nori-cli", "nori-testdir"},
            "crates/cli/src/main.rs": {"nori-cli", "nori-testdir"},
            "crates/core/src/lib.rs": {"nori-cli", "nori-core", "nori-testdir"},
            "crates/cli/Cargo.toml": everything,
            "Cargo.lock": everything,
        }.items():
            with self.subTest(path=path):
                self.assertEqual(self.expired(path, "sources"), crates)

    def test_a_program_depends_on_the_files_its_tests_read_and_not_on_sources(self):
        for path, crates in {
            "crates/core/src/lib.rs": {"nori-testdir"},
            "crates/core/tests/golden/shelves.txt": {"nori-cli", "nori-core", "nori-testdir"},
            # Tests compile the plugin fixture with this one.
            "crates/plugin-sdk/src/lib.rs": {"nori-cli", "nori-core", "nori-plugin-sdk", "nori-testdir"},
        }.items():
            with self.subTest(path=path):
                self.assertEqual(self.expired(path, "read"), crates)

    def test_every_file_read_from_outside_a_crate_is_known(self):
        packages, users = workspace()
        dependencies = tested.dependencies_of(users)

        def below(name):
            seen, unseen = set(), {name}
            while unseen:
                crate = unseen.pop()
                seen.add(crate)
                unseen |= dependencies[crate] - seen
            return seen

        unknown = set()
        for source in rust_sources():
            home, crate = next((entry for entry in packages.items() if source.startswith(entry[0])), (None, None))
            if crate in (None, ALWAYS):
                continue
            for named in re.findall(r'"(?:\{\}/|/)?((?:\.\./)+[\w./-]+)', Path(source).read_text()):
                for start in (Path(source).parent, home):
                    path = os.path.relpath(os.path.join(start, named))
                    if path.startswith(home) or not Path(path).is_file():
                        continue
                    owner = next((name for folder, name in packages.items() if path.startswith(folder)), None)
                    readers = {name for prefix, names in READ_BY.items() if path.startswith(prefix) for name in names}
                    if not (path.startswith(EVERYWHERE) or owner in below(crate) or readers & below(crate)):
                        unknown.add((crate, path))
        self.assertEqual(unknown, set(), "add them to READ_BY in tools/affected.py")

    def test_invocation_ids_can_change_but_build_and_test_inputs_matter(self):
        def key(**env):
            with patch.dict(os.environ, env):
                return changed["environment"]()

        old = key(CODEX_TOOL_CALL_ID="a", CLAUDE_CODE_SESSION_ID="a", PWD="/a", CARGO_MAKEFLAGS="a", NEXTEST_TEST_THREADS="4")
        self.assertEqual(old, key(CODEX_TOOL_CALL_ID="b", CLAUDE_CODE_SESSION_ID="b", PWD="/b", CARGO_MAKEFLAGS="b", NEXTEST_TEST_THREADS="9"))
        self.assertNotEqual(key(RUSTFLAGS="-Copt-level=1"), key(RUSTFLAGS="-Copt-level=2"))
        self.assertNotEqual(key(NORI_TUI_DUMP="one"), key(NORI_TUI_DUMP="two"))

    def test_every_variable_a_test_can_read_is_in_its_programs_key(self):
        listed = changed["READ_BY_TESTS"]

        def key(**env):
            with patch.dict(os.environ, env):
                return changed["environment"](listed)

        self.assertEqual(key(MCP_ANY="1", PATH="/a"), key(MCP_ANY="2", PATH="/b"))
        self.assertNotEqual(key(NORI_TUI_DUMP="one"), key(NORI_TUI_DUMP="two"))
        # Build script inputs affect the binary itself. Helpers also read Cargo's
        # target and output paths. with_tools covers the tools in PATH.
        known = ("OUT_DIR", "PATH", "PROFILE", "TARGET", *listed, *changed["SESSION"])
        read = {name for source in rust_sources() if Path(source).name != "build.rs"
                for name in re.findall(r'\bvar(?:_os)?\(\s*"(\w+)"', Path(source).read_text())}
        self.assertGreater(len(read), 20)
        self.assertEqual({name for name in read if not name.startswith(known)}, set(),
                         "add them to READ_BY_TESTS in tools/check-changed.py")


@unittest.skipUnless(shutil.which("cargo-nextest"), "needs nextest")
class Programs(unittest.TestCase):
    """A real workspace of a library and two programs above it, one of which calls it."""

    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.write("Cargo.toml", "[workspace]\nresolver = '2'\nmembers = ['low', 'user', 'other']\n")
        self.write("low/Cargo.toml", "[package]\nname = 'low'\nedition = '2021'\n")
        self.write("low/src/lib.rs", "pub fn two() -> u32 { 2 }\n")
        for name in ("user", "other"):
            self.write(f"{name}/Cargo.toml", f"[package]\nname = '{name}'\nedition = '2021'\n[dependencies]\nlow = {{ path = '../low' }}\n")
        self.write("other/src/lib.rs", "pub use low;\n#[test]\nfn fine() {}\n")
        self.write("user/src/lib.rs", "#[test]\nfn counts() { assert_eq!(low::two(), 2) }\n#[test]\nfn fine() {}\n")

    def write(self, path, text):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def check(self):
        """Builds and tests. Returns the exit code and the programs that ran."""
        cargo = partial(subprocess.run, cwd=self.root, check=True, capture_output=True,
                        env=dict(os.environ, RUSTC_WRAPPER="", CARGO_INCREMENTAL="0"))
        metadata, binaries = self.root / "metadata.json", self.root / "binaries.json"
        metadata.write_bytes(cargo(["cargo", "metadata", "--offline", "--format-version=1", "--no-deps"]).stdout)
        binaries.write_bytes(cargo(["cargo", "nextest", "list", "--offline", "--workspace", "--list-type", "binaries-only",
                                    "--message-format", "json"]).stdout)
        (self.root / ".config").mkdir(exist_ok=True)
        shutil.copy(".config/nextest.toml", self.root / ".config")
        with patch("tested.git_paths", return_value=[]):
            inputs = tested.Inputs({f"{name}/": name for name in ("low", "user", "other")}, [])
        keys = tested.program_keys(json.loads(binaries.read_text()), inputs, {"low": set(), "user": {"low"}, "other": {"low"}})
        report = self.root / "target/nextest/default/junit.xml"
        report.unlink(missing_ok=True)
        here = os.getcwd()
        os.chdir(self.root)
        try:
            code = tested.run(metadata, binaries, keys, self.root / "passed.json", ["--status-level", "none", "--final-status-level", "none"])
        finally:
            os.chdir(here)
        ran = {suite.get("name") for suite in ET.parse(report).getroot().iter("testsuite")} if report.exists() else set()
        return code, ran

    def prepare_ci(self):
        subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=self.root, check=True)
        for script in ("tested.py", "affected.py"):
            self.write("tools/" + script, Path("tools", script).read_text())
        self.write(".config/nextest.toml", Path(".config/nextest.toml").read_text())
        self.write(".gitignore", "target/\n")
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)

    @unittest.skipUnless(shutil.which("jq") and shutil.which("bash"), "CI target selection needs bash and jq")
    def test_full_shards_cover_each_program_once(self):
        self.write("other/Cargo.toml", "[package]\nname = 'nori-mix'\nedition = '2021'\n[features]\nserde = []\n")
        self.write("other/src/lib.rs", '#[cfg(all(test, not(feature = "serde")))] compile_error!("missing serde");\n#[test] fn mix() {}')
        self.write("user/Cargo.toml", "[package]\nname = 'nori-player'\nedition = '2021'\n[features]\nneural-beats = []\n")
        self.write("user/src/lib.rs", '#[cfg(all(test, not(feature = "neural-beats")))] compile_error!("missing beats");\n#[test] fn play() {}')
        self.write("low/tests/engine.rs", "#[test] fn plays() {}")
        self.write("user/tests/pipeline.rs", "#[test] fn decodes() {}")
        self.write("user/tests/neural_memory.rs", "#[test] fn bounded() {}")
        self.prepare_ci()
        programs = [{"low::engine"}, {"nori-player::neural_memory"}, {"low"},
                    {"nori-mix", "nori-player", "nori-player::pipeline"}]
        for shard, expected in enumerate(programs, 1):
            env = dict(os.environ, RUSTC_WRAPPER="", RUNNER_TEMP=str(self.root), NORI_TEST_SHARD=str(shard),
                       NORI_WORKSPACE_CHECKS="docs" if shard == 3 else "", NORI_FOCUSED="", NORI_TESTED=str(self.root / f"passed-{shard}.json"))
            result = subprocess.run(["bash", Path(".github/actions/nextest.sh").resolve(), "--workspace",
                                     "--offline"], env=env, cwd=self.root, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(set(tested.load(env["NORI_TESTED"])), expected)
            self.assertEqual("Doc-tests" in result.stderr, shard == 3)

    @unittest.skipUnless(shutil.which("jq") and shutil.which("bash"), "CI target selection needs bash and jq")
    def test_focused_shards_keep_the_selected_programs_and_leave_unrelated_tests_unbuilt(self):
        self.write("user/src/main.rs", "fn main() {}\n#[test] fn args() {}")
        self.write("user/tests/start.rs", "#[test] fn starts() {}")
        self.write("user/tests/pipeline.rs", "#[test] fn decodes() {}")
        self.write("other/tests/engine.rs", 'compile_error!("engine has its own shard");')
        self.write("other/tests/unrelated.rs", 'compile_error!("not selected");')
        self.write("other/src/main.rs", 'compile_error!("not selected");')
        self.prepare_ci()
        for shard, expected in [("2", {"user::start", "user::pipeline", "user::bin/user"}), ("3", {"user"})]:
            env = dict(os.environ, RUSTC_WRAPPER="", RUNNER_TEMP=str(self.root), NORI_TEST_SHARD=shard,
                       NORI_FOCUSED="package(user)", NORI_TESTED=str(self.root / f"passed-{shard}.json"))
            subprocess.run(["bash", Path(".github/actions/nextest.sh").resolve(), "--workspace",
                            "--offline", "-E", env["NORI_FOCUSED"]], env=env, cwd=self.root, check=True)
            self.assertEqual(set(tested.load(env["NORI_TESTED"])), expected)

    @unittest.skipUnless(shutil.which("jq") and shutil.which("bash"), "CI target selection needs bash and jq")
    def test_workspace_checks_are_required_even_after_the_binary_passed(self):
        self.write("other/Cargo.toml", "[package]\nname = 'nori-mix'\nedition = '2021'\n")
        self.write("other/src/lib.rs", "#[test] fn mix() {}")
        self.write("user/tests/start.rs", "#[test] fn starts() {}")
        self.write("user/examples/example.rs", "fn main() {}")
        self.prepare_ci()

        def check(mode):
            env = dict(os.environ, RUSTC_WRAPPER="", RUNNER_TEMP=str(self.root), NORI_TEST_SHARD="2",
                       NORI_TESTED=str(self.root / "passed.json"), NORI_WORKSPACE_CHECKS=mode)
            return subprocess.run(["bash", Path(".github/actions/nextest.sh").resolve(), "--workspace", "--offline"],
                                  env=env, cwd=self.root, capture_output=True, text=True)

        passed = check("examples-and-docs")
        self.assertEqual(passed.returncode, 0, passed.stderr)
        self.write("user/examples/example.rs", 'compile_error!("broken example");')
        self.assertNotEqual(check("examples-and-docs").returncode, 0)
        self.assertNotEqual(check("examples").returncode, 0)
        self.assertEqual(check("docs").returncode, 0)
        self.write("other/src/lib.rs", "//! ```\n//! assert!(false);\n//! ```\n")
        self.assertNotEqual(check("docs").returncode, 0)

    def test_only_programs_that_changed_or_failed_run_again(self):
        self.assertEqual(self.check(), (0, {"user", "other"}))
        self.assertEqual(self.check(), (0, set()))
        self.write("low/src/lib.rs", "pub fn two() -> u32 { 3 }\n")
        self.assertEqual(self.check(), (100, {"user"}))
        self.assertEqual(self.check(), (100, {"user"}), "a failure is never recorded")
        # Back at the sources that passed.
        self.write("low/src/lib.rs", "pub fn two() -> u32 { 2 }\n")
        self.assertEqual(self.check(), (0, set()))
        # Beside a failure, a program that passed stays passed.
        self.write("other/src/lib.rs", "pub use low;\n#[test]\nfn fine() { assert!(low::two() > 1) }\n")
        self.write("low/src/lib.rs", "pub fn two() -> u32 { 4 }\n")
        self.assertEqual(self.check(), (100, {"user", "other"}))
        self.assertEqual(self.check(), (100, {"user"}))


if __name__ == "__main__":
    unittest.main()
