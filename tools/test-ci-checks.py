"""Which checks a complete PR needs, including changes before the latest push."""
from contextlib import chdir
from pathlib import Path
import subprocess
import tempfile
import unittest

from ci_checks import ALL, CLIENT_JOBS, changed_paths, plan, runner_jobs, select


def git(*args):
    return subprocess.check_output(["git", "-c", "user.name=Test", "-c", "user.email=test@example.com",
                                    "-c", "commit.gpgsign=false", *args], text=True).strip()


class Checks(unittest.TestCase):
    def plan(self, *paths):
        dirs = {f"crates/{name}/": f"nori-{name}" for name in
                ("engine", "host", "desktop", "android", "ios", "web", "cli", "testdir")}
        users = {crate: set() for crate in dirs.values()}
        users["nori-engine"] = {"nori-host", "nori-android"}
        users["nori-host"] = {"nori-ios", "nori-desktop", "nori-web"}
        users["nori-testdir"] = {"nori-engine"}
        return select(paths, dirs, users)

    def test_testdir_checks_do_not_change_its_library(self):
        test = "crates/testdir/tests/web_compress.rs"
        self.assertEqual(self.plan(test), ({"rust", "clippy"}, {"nori-testdir"}))
        self.assertEqual(self.plan(test, "crates/testdir/src/lib.rs")[0], CLIENT_JOBS)
        self.assertEqual(self.plan(test, "crates/cli/src/main.rs")[1], {"nori-cli", "nori-testdir"})

    def test_quick_checks_keep_other_clients_and_the_complete_change(self):
        self.assertEqual(runner_jobs(*self.plan("tools/smoke.sh")), ({"android"}, True))
        self.assertEqual(runner_jobs(*self.plan("web/compress.sh")), ({"web"}, True))
        self.assertEqual(runner_jobs(*self.plan("AGENTS.md")), (set(), False))
        self.assertEqual(runner_jobs(*self.plan("Cargo.lock")), (CLIENT_JOBS, False))
        jobs = {"rust", "clippy", "web"}
        self.assertEqual(runner_jobs(*self.plan("web/compress.sh", "crates/cli/src/main.rs")), (jobs, False))

    def test_docs_and_forms_do_not_build_clients(self):
        forms = [".github/ISSUE_TEMPLATE/bug-report.yml", ".github/pull_request_template.md"]
        self.assertEqual(self.plan(*forms, "AGENTS.md", "crates/README.md", "docs/developers/testing.md")[0], set())
        docs = [f"docs/{i}.md" for i in range(301)]
        jobs, tests = self.plan(*forms, *docs, "crates/cli/src/main.rs")
        self.assertEqual(jobs, {"rust", "clippy"})
        self.assertEqual(tests, {"nori-cli", "nori-testdir"})

    def test_full_build_for_shared_inputs_or_missing_comparison(self):
        for path in ["Cargo.lock", ".github/workflows/checks.yml", ".github/actions/apt/action.yml",
                     "tools/ci_checks.py", "tools/ci-mtime.py", "tools/ci-target.sh"]:
            with self.subTest(path=path):
                self.assertEqual(self.plan(path), (CLIENT_JOBS, None))
        self.assertEqual(select(changed_paths("0" * 40), {}, {}), (ALL, None))
        self.assertEqual(select(changed_paths(""), {}, {}), (ALL, None))

    def test_workflows_and_actions_only_select_their_consumers(self):
        for path, jobs in {
            ".github/workflows/release.yml": set(),
            ".github/workflows/prepare-release.yml": set(),
            ".github/workflows/caches.yml": set(),
            ".github/actions/release-key/action.yml": set(),
            ".github/workflows/nix.yml": {"nix"},
            ".github/workflows/android-tests.yml": {"android"},
            ".github/actions/android-toolchain/install.sh": {"android"},
            ".github/actions/web-toolchain/action.yml": {"web"},
        }.items():
            with self.subTest(path=path):
                self.assertEqual(self.plan(path)[0], jobs)
                self.assertEqual(self.plan(path, "crates/cli/src/main.rs")[0], jobs | {"rust", "clippy"})

    def test_workflow_edits_keep_the_rest_of_the_pr(self):
        with tempfile.TemporaryDirectory() as work, chdir(work):
            git("init", "--quiet", "-b", "master")
            workflow = Path(".github/workflows/checks.yml")
            workflow.parent.mkdir(parents=True)
            original = """jobs:
  changes:
    steps:
      - id: touched
        run: select
      - run: test
  web:
    steps:
      - run: build
  rust:
    steps:
      - run: cargo test
  clippy:
    steps:
      - run: lint
  ci:
    needs: [changes, web, rust, clippy]
"""
            workflow.write_text(original)
            git("add", ".")
            git("commit", "-qm", "base")
            git("tag", "base")
            Path(".github/workflows/release.yml").write_text("name: Release")
            Path("tools").mkdir()
            Path("tools/release.sh").write_text("echo release")
            quick = original.replace("run: test", "run: test\n      - run: python3 tools/test-release.py")
            for contents, expected in [
                (quick, (set(), {"nori-testdir"}, True)),
                (quick.replace("run: build", "run: bundle"), ({"web"}, {"nori-testdir"}, True)),
                (quick.replace("run: lint", "run: lint-all"), ({"clippy"}, {"nori-testdir"}, True)),
                (quick.replace("needs: [changes,", "needs: ["), (ALL, None, False)),
                (quick.replace("cargo test", "cargo nextest run"), ({"rust"}, None, True)),
                (quick.replace("run: select", "run: select-all"), (ALL, None, False)),
                ("env: {SHARED: 1}\n" + quick, (ALL, None, False)),
            ]:
                with self.subTest(expected=expected):
                    workflow.write_text(contents)
                    git("add", ".")
                    git("commit", "-qm", "change")
                    self.assertEqual(plan("base", {}, {}), expected)

    def test_integration_test_edits_stop_at_the_owning_crate(self):
        self.assertEqual(self.plan("crates/engine/src/lib.rs")[0], CLIENT_JOBS)
        test = "crates/engine/tests/playback.rs"
        self.assertEqual(self.plan(test, "docs/developers/testing.md"),
                         ({"rust", "clippy"}, {"nori-engine", "nori-testdir"}))
        self.assertEqual(self.plan(test, "crates/engine/src/lib.rs")[0], CLIENT_JOBS)
        self.assertEqual(self.plan("crates/engine/src/tests/playback.rs")[0], CLIENT_JOBS)

    def test_shared_test_helpers_and_fixtures_still_reach_other_crates(self):
        for path in ["crates/engine/tests/common/card.rs", "crates/engine/tests/data/song.wav"]:
            jobs, tests = self.plan(path)
            self.assertIn("nori-host", tests)
            self.assertIn("windows", jobs)
            self.assertFalse({"android", "iphone", "ipod"} & jobs)

    def test_packaging_builds_only_when_needed(self):
        for path in ["flake.lock", "flake.nix", "packaging/nix/desktop.nix"]:
            self.assertEqual(self.plan(path)[0], {"nix"})
        self.assertEqual(self.plan("flake.lock", "Cargo.lock")[0], CLIENT_JOBS | {"nix"})
        self.assertEqual(self.plan("macos/Widgets/build.py")[0], {"macos-widgets"})
        self.assertEqual(self.plan("iphone/Shared/Iconoir.swift")[0], {"iphone", "ipod", "macos-widgets"})
        for path in ["macos/Widgets/build.py", "iphone/Shared/Iconoir.swift", "android/app/src/main/res/font/inter.ttf"]:
            with self.subTest(path=path):
                self.assertEqual(self.plan(path, "Cargo.lock")[0], CLIENT_JOBS | {"macos-widgets"})

    def test_client_inputs_outside_cargo(self):
        for path in ["tools/test-avd.sh", "tools/emulator.sh"]:
            with self.subTest(path=path):
                self.assertIn("android", self.plan(path)[0])
        self.assertIn("desktop", self.plan("tools/touchpad-swipe.py")[0])
        self.assertIn("android", self.plan("crates/uniffi-bindgen/src/main.rs")[0])
        self.assertEqual(self.plan("web/src/page.svelte")[0], {"web"})
        self.assertIn("web", self.plan("tools/check.sh")[0])
        self.assertEqual(self.plan("ios/Sources/App.swift")[0], {"ipod"})
        self.assertEqual(self.plan("iphone/App/Shell.swift")[0], {"iphone"})
        self.assertTrue({"iphone", "ipod", "web", "android", "desktop", "macos-widgets"} <= self.plan("android/app/src/main/res/font/a.ttf")[0])

    def test_earlier_rename_still_counts_after_a_docs_only_push(self):
        with tempfile.TemporaryDirectory() as work, chdir(work):
            git("init", "--quiet", "-b", "master")
            Path("web").mkdir()
            Path("web/page.svelte").write_text("page")
            git("add", ".")
            git("commit", "-qm", "base")
            git("checkout", "-qb", "feature")
            git("mv", "web/page.svelte", "page.txt")
            git("commit", "-qm", "move")
            Path("README.md").write_text("docs")
            git("add", ".")
            git("commit", "-qm", "docs")
            git("checkout", "-q", "master")
            Path("unrelated").write_text("only on master")
            git("add", ".")
            git("commit", "-qm", "unrelated")
            base = git("rev-parse", "HEAD")
            git("merge", "-q", "--no-edit", "feature")
            paths = changed_paths(base)
            self.assertCountEqual(paths, ["web/page.svelte", "page.txt", "README.md"])
            self.assertEqual(self.plan(*paths)[0], {"web"})


if __name__ == "__main__":
    unittest.main()
