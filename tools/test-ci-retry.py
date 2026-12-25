#!/usr/bin/env python3
"""Which runs are started again after GitHub had no runner for a job."""
from pathlib import Path
import json
import runpy
import unittest
from unittest.mock import patch

why_not = runpy.run_path(str(Path(__file__).with_name("ci-retry.py")))["why_not"]
NO_RUNNER = "The job was not acquired by Runner of type hosted even after multiple attempts"
REPLACED = "Canceling since a higher priority waiting request for checks-pull_request-1 exists"


def job(name, conclusion="success", runner=1):
    return dict(id=1, name=name, conclusion=conclusion, runner_id=runner)


class Retry(unittest.TestCase):
    def reason(self, jobs, note=NO_RUNNER, head="new", **run):
        def gh(command, text):
            return json.dumps([dict(message=note)] if "annotations" in command[-1] else
                              [dict(head=dict(sha=head))] if head else [])
        run = dict(event="pull_request", run_attempt=1, head_sha="new", head_branch="topic",
                   head_repository=dict(owner=dict(login="someone"))) | run
        with patch("subprocess.check_output", side_effect=gh):
            return why_not(run, jobs)

    dropped = [job("web"), job("nix", "skipped", 0), job("iphone", "cancelled", 0), job("CI", "failure")]

    def test_only_a_missing_mac(self):
        self.assertIsNone(self.reason(self.dropped))
        self.assertIsNone(self.reason(self.dropped, event="schedule", head=None))

    def test_a_real_failure_stays(self):
        self.assertIn("web", self.reason([job("web", "failure"), *self.dropped[1:]]))
        self.assertIn("iphone", self.reason([job("iphone", "cancelled"), job("CI", "failure")]))
        self.assertTrue(self.reason([job("web")]))

    def test_a_replaced_run_does_not_cancel_the_newer_one(self):
        self.assertTrue(self.reason(self.dropped, note=REPLACED))
        self.assertTrue(self.reason(self.dropped, head="newer"))
        self.assertTrue(self.reason(self.dropped, head=None))
        self.assertTrue(self.reason(self.dropped, head_repository=None))

    def test_it_gives_up(self):
        self.assertIsNone(self.reason(self.dropped, run_attempt=2))
        self.assertTrue(self.reason(self.dropped, run_attempt=3))


if __name__ == "__main__":
    unittest.main()
