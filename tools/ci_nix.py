"""Find successful Nix checks from same-repository PRs merged into master."""
import json
import os
import subprocess
import sys
import time


def github(path):
    result = subprocess.run(["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"],
                            capture_output=True, text=True, timeout=10, check=True)
    return json.loads(result.stdout)


def verified_checks(repository, sha, checks):
    """Use only GitHub's job metadata. No file produced by a PR enters the master build."""
    pulls = github(f"commits/{sha}/pulls")
    pull = next((p for p in pulls if p["merged_at"] and p["merge_commit_sha"] == sha
                 and p["base"]["ref"] == "master" and (p["head"]["repo"] or {}).get("full_name") == repository), None)
    if not pull:
        return set()

    head = pull["head"]["sha"]
    runs = github(f"actions/workflows/checks.yml/runs?event=pull_request&status=success&head_sha={head}&per_page=5")
    run = next((r for r in runs["workflow_runs"] if r["head_sha"] == head and r["event"] == "pull_request"
                and r["path"] == ".github/workflows/checks.yml" and r["conclusion"] == "success"
                and (r["head_repository"] or {}).get("full_name") == repository), None)
    if not run:
        return set()

    # The PR can have tested a different base. Compare each evaluated derivation, including its
    # package sources, dependencies and install checks, even when the head commit matches.
    jobs = github(f"actions/runs/{run['id']}/jobs?per_page=100")
    passed = {(job["name"], step["name"]) for job in jobs["jobs"]
              if job["conclusion"] == "success" and job["head_sha"] == head
              for step in job["steps"] if step["conclusion"] == "success"}
    ref = f"refs/pull/{pull['number']}/merge"
    return {entry["check"] for entry in checks
            if (f"nix / build ({entry['check']})", f"Verified {entry['hash']} on {ref}") in passed}


def plan(checks, env):
    if env.get("GITHUB_EVENT_NAME") != "push" or env.get("GITHUB_REF") != "refs/heads/master":
        return checks
    verified = set()
    # A pending push can be replaced by a later merge. Search the same range as
    # the selector, but bound API time on large batches and build any misses.
    deadline = time.monotonic() + 45
    try:
        for sha in [env["GITHUB_SHA"], *env.get("EARLIER_MERGES", "").split()]:
            verified.update(verified_checks(env["GITHUB_REPOSITORY"], sha, checks))
            if len(verified) == len(checks) or time.monotonic() >= deadline:
                break
    except (OSError, subprocess.SubprocessError, KeyError, TypeError, ValueError):
        print("::warning::Could not confirm Nix checks on merged PRs. Building unmatched packages.", file=sys.stderr)
    if verified:
        print("Verified by merged PRs:", ", ".join(sorted(verified)), file=sys.stderr)
    return [entry | {"verified": True} if entry["check"] in verified else entry for entry in checks]


if __name__ == "__main__":
    print(json.dumps(plan(json.load(sys.stdin), os.environ), separators=(",", ":")))
