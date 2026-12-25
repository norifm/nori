#!/usr/bin/env python3
"""Run a workflow again when all it lacks is a Mac.

GitHub cancels a job that got no runner within about 15 minutes, which on December 24 and 25 happened to 55 of
135 Mac jobs. Nothing starts those again by itself.

  tools/ci-retry.py [--dry-run] RUN_ID     needs gh with actions:write, checks:read and pull-requests:read
"""
import json
import subprocess
import sys

ATTEMPTS = 3
# Fails whenever another job of Checks did not succeed.
SUMMARY = "CI"


def github(path):
    return json.loads(subprocess.check_output(["gh", "api", "repos/{owner}/{repo}/" + path], text=True))


def dropped(job):
    """GitHub gave this job no runner. A job a newer commit replaced looks the same but for its annotation."""
    if job["conclusion"] != "cancelled" or job["runner_id"]:
        return False
    return any("not acquired by Runner" in note["message"] for note in github(f"check-runs/{job['id']}/annotations"))


def current(run):
    """Whether the run is for what its PR holds now. Run again, an outdated one would cancel the newer run."""
    if run["event"] != "pull_request":
        return True
    if not run["head_repository"]:
        return False
    head = f"{run['head_repository']['owner']['login']}:{run['head_branch']}"
    found = subprocess.check_output(["gh", "api", "--method", "GET", "repos/{owner}/{repo}/pulls",
                                     "-f", "state=open", "-f", f"head={head}"], text=True)
    return any(pull["head"]["sha"] == run["head_sha"] for pull in json.loads(found))


def why_not(run, jobs):
    if run["run_attempt"] >= ATTEMPTS:
        return f"this was attempt {run['run_attempt']}"
    lacking = [job for job in jobs if job["conclusion"] not in ("success", "skipped", "neutral") and job["name"] != SUMMARY]
    if not lacking:
        return "no job is missing"
    for job in lacking:
        if not dropped(job):
            return f"{job['name']} ended as {job['conclusion']}"
    if not current(run):
        return "its PR has moved on or is closed"
    return None


def main(arguments):
    dry = "--dry-run" in arguments
    number = next(argument for argument in arguments if argument != "--dry-run")
    run = github(f"actions/runs/{int(number)}")
    jobs = github(f"actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs?per_page=100")["jobs"]
    reason = why_not(run, jobs)
    if reason:
        print(f"Not running {run['id']} again: {reason}")
        return
    print(f"Running the jobs of {run['id']} that got no runner again")
    if not dry:
        subprocess.check_call(["gh", "run", "rerun", str(run["id"]), "--failed"])


if __name__ == "__main__":
    main(sys.argv[1:])
