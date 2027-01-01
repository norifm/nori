"""Which checks a complete PR needs, including changes before the latest push."""
from contextlib import chdir, redirect_stdout
import io
from pathlib import Path
import os
import re
import subprocess
import tempfile
import unittest
from unittest import mock

import ci_checks
from affected import affected, workspace
from ci_checks import ALL, CARGO_JOBS, changed_paths, plan, runner_jobs, select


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
        self.assertEqual(self.plan(test, "crates/testdir/src/lib.rs")[0], CARGO_JOBS)
        self.assertEqual(self.plan(test, "crates/cli/src/main.rs")[1], {"nori-cli", "nori-testdir"})

    def test_quick_checks_keep_other_clients_and_the_complete_change(self):
        self.assertEqual(runner_jobs(*self.plan("tools/smoke.sh")), ({"android"}, True))
        self.assertEqual(runner_jobs(*self.plan("web/compress.sh")), ({"web"}, True))
        self.assertEqual(runner_jobs(*self.plan("AGENTS.md")), (set(), False))
        self.assertEqual(runner_jobs(*self.plan("Cargo.lock")), (CARGO_JOBS, False))
        jobs = {"rust", "clippy", "web"}
        self.assertEqual(runner_jobs(*self.plan("web/compress.sh", "crates/cli/src/main.rs")), (jobs, False))

    def test_desktop_keeps_workspace_doctests_and_focuses_nextest(self):
        dirs = {f"crates/{name}/": f"nori-{name}" for name in ("desktop", "desktop-ui", "glsl", "cli")}
        users = {crate: set() for crate in dirs.values()}
        users["nori-desktop-ui"] = {"nori-desktop"}
        users["nori-glsl"] = {"nori-desktop"}
        jobs = {"desktop", "clippy", "rust"}
        for path in ["crates/desktop/src/main.rs", "crates/desktop-ui/ui/root.slint", "crates/glsl/glass.wgsl"]:
            with self.subTest(path=path):
                with mock.patch.object(ci_checks, "changed_paths", return_value=[path, "web/src/app.ts"]):
                    self.assertEqual(plan("base", dirs, users), (jobs | {"web"}, {"nori-testdir"}, False))
                with mock.patch.object(ci_checks, "changed_paths", return_value=[path, "crates/cli/src/main.rs"]):
                    self.assertEqual(plan("base", dirs, users), (jobs, {"nori-cli", "nori-testdir"}, False))

    def test_docs_and_forms_do_not_build_clients(self):
        forms = [".github/ISSUE_TEMPLATE/bug-report.yml", ".github/pull_request_template.md"]
        self.assertEqual(self.plan(*forms, "AGENTS.md", "crates/README.md", "docs/developers/testing.md")[0], set())
        docs = [f"docs/{i}.md" for i in range(301)]
        jobs, tests = self.plan(*forms, *docs, "crates/cli/src/main.rs")
        self.assertEqual(jobs, {"rust", "clippy"})
        self.assertEqual(tests, {"nori-cli", "nori-testdir"})

    def test_full_build_for_shared_inputs_or_missing_comparison(self):
        for path in ["Cargo.lock", ".github/workflows/checks.yml", ".github/actions/unknown/action.yml",
                     "tools/ci_checks.py", "tools/ci-mtime.py", "tools/ci-target.sh", "tools/ci-sweep.py"]:
            with self.subTest(path=path):
                self.assertEqual(self.plan(path), (CARGO_JOBS, None))
        self.assertEqual(select(changed_paths("0" * 40), {}, {}), (ALL, None))
        self.assertEqual(select(changed_paths(""), {}, {}), (ALL, None))

    def test_workflows_and_actions_only_select_their_consumers(self):
        for path, jobs in {
            ".github/workflows/release.yml": set(),
            ".github/workflows/prepare-release.yml": set(),
            ".github/workflows/caches.yml": set(),
            ".github/actions/release-key/action.yml": set(),
            ".github/actions/dist-cache/action.yml": set(),
            ".github/actions/dist-cache-save/action.yml": set(),
            ".github/workflows/nix.yml": {"nix"},
            "tools/ci_nix.py": {"nix"},
            ".github/workflows/android-tests.yml": {"android"},
            ".github/actions/android-toolchain/install.sh": {"android"},
            ".github/actions/web-toolchain/action.yml": {"web"},
            ".github/actions/wait-artifacts.sh": {"android"},
        }.items():
            with self.subTest(path=path):
                self.assertEqual(self.plan(path)[0], jobs)
                self.assertEqual(self.plan(path, "crates/cli/src/main.rs")[0], jobs | {"rust", "clippy"})

    def test_runner_inputs_keep_full_rust_coverage_and_unrelated_jobs(self):
        for path, jobs in {
            ".config/nextest.toml": {"rust", "desktop", "windows"},
            ".github/actions/nextest.sh": {"rust", "desktop", "windows"},
            ".github/actions/apt/action.yml": {"rust", "clippy", "desktop", "web", "android"},
            ".github/actions/apt/install.sh": {"rust", "clippy", "desktop", "web", "android"},
            "tools/tested.py": {"rust"},
        }.items():
            with self.subTest(path=path):
                self.assertEqual(self.plan(path), (jobs, None))
                self.assertEqual(self.plan(path, "crates/desktop/src/main.rs", "flake.lock"),
                                 (jobs | {"desktop", "clippy", "nix"}, None))
                self.assertEqual(self.plan(path, "Cargo.lock"), (CARGO_JOBS, None))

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
  nix:
    uses: ./.github/workflows/nix.yml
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
                (quick.replace("needs: [changes,", "needs: ["), (ALL - {"nix"}, None, False)),
                (quick.replace("cargo test", "cargo nextest run"), ({"rust"}, None, True)),
                (quick.replace("run: select", "run: select-all"), (ALL - {"nix"}, None, False)),
                ("env: {SHARED: 1}\n" + quick, (ALL - {"nix"}, None, False)),
                (quick.replace("  clippy:\n    steps:\n      - run: lint\n", ""), (ALL - {"nix"}, None, False)),
                ("permissions: {contents: read}\n" + quick, (ALL, None, False)),
                (quick.replace("nix.yml", "nix-all.yml"), ({"nix"}, {"nori-testdir"}, True)),
                (quick.replace("nix.yml", "nix-all.yml").replace("run: select", "run: select-all"), (ALL, None, False)),
            ]:
                with self.subTest(expected=expected):
                    workflow.write_text(contents)
                    git("add", ".")
                    git("commit", "-qm", "change")
                    self.assertEqual(plan("base", {}, {}), expected)
            Path("flake.lock").write_text("{}")
            workflow.write_text("env: {SHARED: 1}\n" + quick)
            git("add", ".")
            git("commit", "-qm", "both")
            self.assertEqual(plan("base", {}, {}), (ALL, None, False))

    def test_integration_test_edits_stop_at_the_owning_crate(self):
        self.assertEqual(self.plan("crates/engine/src/lib.rs")[0], CARGO_JOBS)
        test = "crates/engine/tests/playback.rs"
        self.assertEqual(self.plan(test, "docs/developers/testing.md"),
                         ({"rust", "clippy"}, {"nori-engine", "nori-testdir"}))
        self.assertEqual(self.plan(test, "crates/engine/src/lib.rs")[0], CARGO_JOBS)
        self.assertEqual(self.plan("crates/engine/src/tests/playback.rs")[0], CARGO_JOBS)

    def test_shared_test_helpers_and_fixtures_still_reach_other_crates(self):
        for path in ["crates/engine/tests/common/card.rs", "crates/engine/tests/data/song.wav"]:
            jobs, tests = self.plan(path)
            self.assertIn("nori-host", tests)
            self.assertIn("windows", jobs)
            self.assertFalse({"android", "iphone"} & jobs)

    def test_packaging_builds_only_when_needed(self):
        for path in ["flake.lock", "flake.nix", "packaging/nix/desktop.nix"]:
            self.assertEqual(self.plan(path)[0], {"nix"})
        self.assertEqual(self.plan("flake.lock", "Cargo.lock")[0], CARGO_JOBS | {"nix"})
        self.assertEqual(self.plan("macos/Widgets/build.py")[0], {"macos-widgets"})
        for path in ("tools/host-release/app.py", "tools/host-release/availability.c",
                     "tools/host-release/macos-entrypoint.sh", "macos/Assets.car", "docs/brand/nori-macos.png"):
            self.assertIn("macos-widgets", self.plan(path)[0], path)
        self.assertEqual(self.plan("iphone/Shared/Iconoir.swift")[0], {"iphone", "macos-widgets"})
        self.assertEqual(self.plan("iphone/Shared/Iconoir.swift", "Cargo.lock")[0], CARGO_JOBS | {"iphone", "macos-widgets"})
        for path in ["macos/Widgets/build.py", "android/app/src/main/res/font/inter.ttf"]:
            with self.subTest(path=path):
                self.assertEqual(self.plan(path, "Cargo.lock")[0], CARGO_JOBS | {"macos-widgets"})

    def test_the_web_image_leaves_out_only_crates_it_does_not_build(self):
        dirs, users = workspace()
        workflow = Path(__file__).parents[1].joinpath(".github/workflows/web.yml").read_text()
        left_out = re.findall(r"- '!(crates/[^/]+/)\*\*'", workflow)
        self.assertCountEqual(left_out, [path for path in dirs
                                         if not {"nori-web", "nori-web-codecs", "nori-web-letters", "nori-web-rhythm"} & affected([path + "src/lib.rs"], dirs, users)])

    def test_client_inputs_outside_cargo(self):
        for path in ["tools/test-avd.sh", "tools/emulator.sh"]:
            with self.subTest(path=path):
                self.assertIn("android", self.plan(path)[0])
        self.assertIn("desktop", self.plan("tools/touchpad-swipe.py")[0])
        self.assertIn("android", self.plan("crates/uniffi-bindgen/src/main.rs")[0])
        self.assertEqual(self.plan("web/src/page.svelte")[0], {"web"})
        self.assertIn("web", self.plan("tools/check.sh")[0])
        self.assertEqual(self.plan("iphone/App/Shell.swift")[0], {"iphone"})
        self.assertTrue({"web", "android", "desktop", "macos-widgets"} <= self.plan("android/app/src/main/res/font/a.ttf")[0])

    def test_master_includes_replaced_pushes_and_ignores_unrelated_successes(self):
        with tempfile.TemporaryDirectory() as work, chdir(work):
            git("init", "--quiet", "-b", "master")

            def commit(path):
                Path(path).write_text("changed")
                git("add", ".")
                git("commit", "-qm", path)
                return git("rev-parse", "HEAD")

            first = commit("first")
            checked = commit("checked")
            before = commit("flake.nix")
            head = commit("Cargo.lock")
            env = dict(GITHUB_EVENT_NAME="push", GITHUB_REF="refs/heads/master", BASE=before)
            runs = {"workflow_runs": [{"head_sha": sha} for sha in (head, "unrelated", first, checked)]}
            with mock.patch.object(ci_checks, "github", return_value=runs):
                base, earlier = ci_checks.comparison_range(env)
                self.assertEqual(earlier, [before])
                self.assertCountEqual(changed_paths(base), ["flake.nix", "Cargo.lock"])
            for response in (None, {}, {"workflow_runs": [{"head_sha": head}]}):
                with mock.patch.object(ci_checks, "github", return_value=response), redirect_stdout(io.StringIO()):
                    self.assertEqual(ci_checks.comparison_range(env), (None, []))
            with mock.patch.object(ci_checks, "github") as api:
                for override in (dict(GITHUB_REF="refs/heads/candidate/a"), dict(GITHUB_EVENT_NAME="pull_request"),
                                 dict(GITHUB_EVENT_NAME="workflow_dispatch", BASE="")):
                    other = env | override
                    self.assertEqual(ci_checks.comparison_range(other), (other["BASE"], []))
                api.assert_not_called()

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


class RepeatedMacJobs(unittest.TestCase):
    DIRS = {"crates/ios/": "nori-ios", "crates/player/": "nori-player", "crates/cli/": "nori-cli",
            "crates/testdir/": "nori-testdir"}
    USERS = {"nori-ios": set(), "nori-player": {"nori-ios"}, "nori-cli": set(), "nori-testdir": set()}

    def test_the_record_follows_every_file_that_selects_the_job(self):
        with tempfile.TemporaryDirectory() as directory, chdir(directory):
            git("init", "-q")

            def records(**files):
                for name, text in files.items():
                    path = Path(name.replace("__", "/"))
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(text)
                git("add", "-A")
                git("commit", "-q", "--allow-empty", "-m", "change")
                return ci_checks.fingerprints(self.DIRS, self.USERS)

            first = records(**{"crates__player__lib.rs": "a", "iphone__App.swift": "a", "macos__Widgets__W.swift": "a"})
            self.assertEqual(records(), first)
            unrelated = {"crates__cli__main.rs": "a", "README.md": "a", "crates__player__tests__t.rs": "a",
                         "crates__player__lib.rs": "b", "Cargo.lock": "b", "tools__iphone.sh": "b"}
            self.assertEqual(records(**unrelated), first)
            for name in ("iphone__App.swift", "iphone__App__nori_ios.h", "tools__host-release__iphone-swift.sh"):
                before = records()
                after = records(**{name: "b"})
                self.assertNotEqual(after["iphone"], before["iphone"], name)
                self.assertEqual(after["macos-widgets"], before["macos-widgets"], name)
            before = records()
            after = records(**{"macos__Widgets__W.swift": "b"})
            self.assertEqual(after["iphone"], before["iphone"])
            self.assertNotEqual(after["macos-widgets"], before["macos-widgets"])
            after, before = records(**{".github__workflows__checks.yml": "b"}), after
            self.assertTrue(all(after[job] != before[job] for job in ci_checks.MAC_JOBS))

    def test_widget_passes_follow_their_own_job_and_shared_settings(self):
        with tempfile.TemporaryDirectory() as directory, chdir(directory):
            git("init", "-q")
            path = Path(ci_checks.CHECKS)
            path.parent.mkdir(parents=True)

            def record(web="first", widgets="build", shared="old"):
                path.write_text(f"""env: {{TOOL: {shared}}}
jobs:
  changes:
    steps: [{{id: touched}}]
  web:
    steps: [{{run: {web}}}]
  macos-widgets:
    steps: [{{run: {widgets}}}]
  iphone:
    steps: [{{run: ipa}}]
""")
                git("add", ".")
                git("commit", "-qm", "change")
                return ci_checks.fingerprints(self.DIRS, self.USERS)["macos-widgets"]

            first = record()
            self.assertEqual(first, record(web="second"))
            self.assertNotEqual(first, record(widgets="rebuild"))
            self.assertNotEqual(first, record(shared="new"))

    def repeated(self, artifact=None):
        run = {"head_repository_id": 1, "repository_id": 1}
        artifacts = [{"name": "passed", "expired": False, "workflow_run": run} | artifact] if artifact is not None else []
        with mock.patch.object(ci_checks, "github", lambda path: {"artifacts": artifacts}):
            return ci_checks.repeated({"macos-widgets", "rust"}, {"macos-widgets": "passed"})

    def test_only_this_repositorys_live_record_counts(self):
        self.assertEqual(self.repeated({}), {"macos-widgets"})
        self.assertEqual(self.repeated(), set())
        self.assertEqual(self.repeated({"expired": True}), set())
        self.assertEqual(self.repeated({"name": "passed-too"}), set())
        self.assertEqual(self.repeated({"workflow_run": {"head_repository_id": 2, "repository_id": 1}}), set())

    def test_automatic_iphone_checks_follow_the_native_sources(self):
        for path in ("iphone/App/Settings/Settings.swift", "iphone/Widgets/Player.swift",
                     "iphone/Sound/NoriAudio.m", "iphone/Compiled/app/Metadata.appintents/extract.actionsdata",
                     "tools/host-release/iphone-swift.sh",
                     "tools/host-release/apple-tools.sh"):
            with self.subTest(path=path), mock.patch.object(ci_checks, "changed_paths", return_value=[path, "Cargo.lock"]):
                self.assertIn("iphone", plan("base", self.DIRS, self.USERS)[0])
        with mock.patch.object(ci_checks, "changed_paths", return_value=["Cargo.lock", "iphone/Resources/es.lproj/InfoPlist.strings"]):
            self.assertNotIn("iphone", plan("base", self.DIRS, self.USERS)[0])
        self.assertIn("iphone", plan(None, self.DIRS, self.USERS)[0])

    def test_iphone_sources_must_pass_before_being_skipped(self):
        with mock.patch.dict(os.environ, GITHUB_EVENT_NAME="pull_request"), \
                mock.patch.object(ci_checks, "has_passed", return_value=False):
            self.assertEqual(ci_checks.to_run({"iphone"}, {"iphone": "new"}), {"iphone"})
        with mock.patch.dict(os.environ, GITHUB_EVENT_NAME="workflow_dispatch"), \
                mock.patch.object(ci_checks, "has_passed", return_value=True):
            self.assertEqual(ci_checks.to_run({"iphone"}, {"iphone": "passed"}), {"iphone"})

    def test_a_failed_lookup_runs_the_job(self):
        failed = subprocess.CompletedProcess([], 1, "", "HTTP 502")
        with mock.patch.object(ci_checks.subprocess, "run", return_value=failed), \
                mock.patch.dict(os.environ, GITHUB_EVENT_NAME="pull_request"), \
                mock.patch("sys.stdout", new_callable=io.StringIO) as log:
            jobs = ci_checks.to_run({"macos-widgets"}, {"macos-widgets": "passed"})
        self.assertEqual(jobs, {"macos-widgets"})
        self.assertIn("::warning::", log.getvalue())
        self.assertIn("HTTP 502", log.getvalue())


if __name__ == "__main__":
    unittest.main()
