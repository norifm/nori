"""A merged PR can supply a Nix result only for the package it actually verified."""
import io
import subprocess
import unittest
from contextlib import redirect_stderr
from unittest.mock import patch

import ci_nix


class DependencyArchives(unittest.TestCase):
    def test_only_the_requested_archive_from_checks_on_master_is_shared(self):
        repository = "norifm/nori"
        entry = dict(check="nori-desktop", deps="abc", ui="xyz")
        source = dict(id=45, head_branch="master", head_sha="sha", repository_id=1, head_repository_id=1)
        artifact = dict(name="nix-deps-nori-desktop-abc", id=67, workflow_run=source, expired=False)
        run = dict(event="push", head_branch="master", head_sha="sha", path=".github/workflows/checks.yml",
                   repository={"full_name": repository}, head_repository={"full_name": repository})

        def lookup(layer="deps"):
            with patch.object(ci_nix, "github", side_effect=[{"artifacts": [artifact]}, run]):
                return ci_nix.dependency_archive(entry, repository, layer)

        self.assertEqual(lookup(), {"run": 45, "archive": 67})
        with patch.dict(artifact, name="nix-ui-nori-desktop-xyz"):
            self.assertEqual(lookup("ui"), {"run": 45, "archive": 67})
            self.assertEqual(lookup(), {})
            with patch.dict(run, event="pull_request"):
                self.assertEqual(lookup("ui"), {})
        self.assertEqual(lookup("ui"), {})
        for record, changes in [
            (artifact, dict(expired=True, name="nix-deps-nori-desktop-old", workflow_run=None)),
            (source, dict(head_branch="topic", repository_id=None, head_repository_id=2, head_sha="old")),
            (run, dict(event="pull_request", head_branch="topic", path=".github/workflows/other.yml",
                       head_repository={"full_name": "fork/nori"}, repository={"full_name": "other/repo"})),
        ]:
            for field, value in changes.items():
                with self.subTest(field=field, value=value), patch.dict(record, {field: value}):
                    self.assertEqual(lookup(), {})
        with patch.object(ci_nix, "github", side_effect=subprocess.TimeoutExpired("gh", 10)), redirect_stderr(io.StringIO()):
            self.assertEqual(ci_nix.dependency_archive(entry, repository), {})


class MergedPackages(unittest.TestCase):
    def setUp(self):
        repo = {"full_name": "norifm/nori"}
        self.env = dict(GITHUB_REPOSITORY=repo["full_name"], GITHUB_SHA="merge", GITHUB_EVENT_NAME="push",
                        GITHUB_REF="refs/heads/master")
        self.pull = dict(number=123, merged_at="2026-12-28", merge_commit_sha="merge", base={"ref": "master"},
                         head={"sha": "tip", "repo": repo})
        self.workflow = dict(id=45, head_sha="tip", head_repository=repo, event="pull_request",
                             path=".github/workflows/checks.yml", conclusion="success")
        self.step = dict(name="Verified abc on refs/pull/123/merge", conclusion="success")
        self.job = dict(name="nix / build (nori-cli)", head_sha="tip", steps=[self.step], conclusion="success")
        self.checks = [dict(check="nori-cli", hash="abc"), dict(check="nori-desktop", hash="changed")]

    def plan(self, **env):
        responses = [[self.pull], {"workflow_runs": [self.workflow]}, {"jobs": [self.job]}]
        with patch.object(ci_nix, "github", side_effect=responses):
            return ci_nix.plan(self.checks, self.env | env)

    def test_only_the_matching_derivation_is_reused(self):
        self.job["steps"].append(dict(name="Verified changed on refs/pull/123/merge", conclusion="success"))
        self.assertEqual(self.plan(), [dict(check="nori-cli", hash="abc", verified=True), self.checks[1]])

    def test_replaced_push_supplies_only_its_matching_package(self):
        # The newest merge did not run Nix. Only the earlier CLI check still matches.
        responses = [[], [self.pull], {"workflow_runs": [self.workflow]}, {"jobs": [self.job]}]
        env = self.env | dict(GITHUB_SHA="newest", EARLIER_MERGES="merge")
        with patch.object(ci_nix, "github", side_effect=responses) as api:
            self.assertEqual(ci_nix.plan(self.checks, env),
                             [dict(check="nori-cli", hash="abc", verified=True), self.checks[1]])
            self.assertEqual(api.call_args_list[1].args, ("commits/merge/pulls",))

    def test_stop_after_every_package_matches(self):
        with patch.object(ci_nix, "verified_checks", return_value={"nori-cli", "nori-desktop"}) as verify:
            result = ci_nix.plan(self.checks, self.env | dict(EARLIER_MERGES="unused"))
            verify.assert_called_once_with("norifm/nori", "merge", self.checks)
            self.assertTrue(all(entry["verified"] for entry in result))

    def test_partial_match_survives_timeout_and_unknown_packages_still_build(self):
        env = self.env | dict(EARLIER_MERGES="earlier")
        with patch.object(ci_nix, "verified_checks", side_effect=[{"nori-cli"}, subprocess.TimeoutExpired("gh", 10)]), \
                redirect_stderr(io.StringIO()):
            self.assertEqual(ci_nix.plan(self.checks, env),
                             [dict(check="nori-cli", hash="abc", verified=True), self.checks[1]])
        with patch.object(ci_nix, "verified_checks", return_value=set()) as verify, \
                patch.object(ci_nix.time, "monotonic", side_effect=[0, 46]):
            self.assertEqual(ci_nix.plan(self.checks, env), self.checks)
            verify.assert_called_once()

    def test_wrong_source_or_incomplete_evidence_requires_a_build(self):
        for record, changes in [
            (self.pull, dict(merged_at=None, merge_commit_sha="older")),
            (self.pull["head"], dict(repo={"full_name": "fork/nori"})),
            (self.workflow, dict(head_sha="older", event="push", conclusion="failure", path="other.yml")),
            (self.workflow, dict(head_repository={"full_name": "fork/nori"})),
            (self.job, dict(head_sha="older", conclusion="cancelled", steps=[])),
            (self.step, dict(conclusion="skipped")),
        ]:
            for field, value in changes.items():
                with self.subTest(field=field, value=value), patch.dict(record, {field: value}):
                    self.assertEqual(self.plan(), self.checks)
        for name in ("Verified old on refs/pull/123/merge", "Verified abc on refs/pull/999/merge"):
            with patch.dict(self.step, name=name):
                self.assertEqual(self.plan(), self.checks)

    def test_only_master_pushes_consult_prior_runs_and_api_failure_is_a_miss(self):
        with patch.object(ci_nix, "github", side_effect=subprocess.TimeoutExpired("gh", 10)) as api:
            for env in [dict(GITHUB_REF="refs/heads/candidate/a"), dict(GITHUB_EVENT_NAME="workflow_dispatch"),
                        dict(GITHUB_EVENT_NAME="pull_request")]:
                self.assertEqual(ci_nix.plan(self.checks, self.env | env), self.checks)
            api.assert_not_called()
            # Keep the simulated outage from annotating a successful Actions run.
            with redirect_stderr(io.StringIO()) as diagnostics:
                self.assertEqual(ci_nix.plan(self.checks, self.env), self.checks)
            self.assertIn("::warning::", diagnostics.getvalue())
            api.assert_called_once_with("commits/merge/pulls")


if __name__ == "__main__":
    unittest.main()
