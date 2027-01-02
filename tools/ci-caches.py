#!/usr/bin/env python3
"""Reclaim superseded Actions caches per ref and all merge caches of closed PRs.

  tools/ci-caches.py [--dry-run]     needs gh with actions:write and pull-requests:read
"""
import json
import re
import subprocess
import sys
from collections import Counter
from datetime import datetime, timedelta, timezone

MASTER = "refs/heads/master"
PULL = re.compile(r"refs/pull/([1-9][0-9]*)/merge")
# Gradle's action saves these under a hash of their contents on every run of master and never removes the
# old ones. A saved home names the ones it restores, so keep the pair a run in progress may still ask for.
GRADLE = re.compile(r"gradle-(home-v\d+\|[^|]*\|[^\[]*|(?:transforms|build-cache|kotlin-dsl|groovy-dsl|instrumented-jars|dependencies)-v\d+)")
# The core, APK and release homes refer to separate archives with only a content
# hash in the key. An older archive can still serve every run of one job.
GRADLE_SHARED = ("gradle-dependencies-", "gradle-transforms-", "gradle-build-cache-")
CANDIDATE = "refs/heads/candidate/"
CANDIDATE_UNUSED = timedelta(hours=6)
BRANCH_UNUSED = timedelta(days=1)
MASTER_UNUSED = timedelta(days=7)


def family(key):
    """What a cache replaces: the key without its hashes.
    cargo-cache ends with the Rust version hash and commit.
    Fixtures include the producer version and the hash of the inputs."""
    parts = key.split("-")
    if key.startswith("apt-tree-"):
        return None  # One per runner image. Two images are in use while GitHub rolls out the next.
    if key.startswith(("cargo-", "rust-fixtures-", "plugin-fixture-")):
        return "-".join(parts[:-2])
    if key.startswith("node-cache-") and "-npm-" in key:
        return key.rsplit("-", 1)[0]
    if key.startswith(("apt-", "dev-music-", "registry-", "nix-", "nextest-", "tested-", "macos-widgets-")):
        return "-".join(parts[:-1])
    return None


def closed_pr_refs(caches):
    """Recheck the current state in case a PR reopened while cleanup was queued."""
    closed = set()
    for ref in sorted({c["ref"] for c in caches}):
        match = PULL.fullmatch(ref)
        if match:
            path = "repos/{owner}/{repo}/pulls/" + match[1]
            state = subprocess.check_output(["gh", "api", path, "--jq", ".state"], text=True)
            if state.strip() == "closed":
                closed.add(ref)
    return closed


def deleted_candidates(caches):
    refs = {c["ref"] for c in caches if c["ref"].startswith(CANDIDATE)}
    if not refs:
        return set()
    live = subprocess.check_output([
        "gh", "api", "--paginate", "repos/{owner}/{repo}/git/matching-refs/heads/candidate/", "--jq", ".[].ref",
    ], text=True)
    return refs.difference(live.splitlines())


def stale(caches, now, closed=frozenset()):
    """The caches to delete."""
    newest = set()
    gradle = Counter()
    gone = []

    def priority(cache):
        if cache["key"].startswith(GRADLE_SHARED):
            return max(cache["createdAt"], cache["lastAccessedAt"])
        return cache["createdAt"]

    for c in sorted(caches, key=priority, reverse=True):
        ref = c["ref"]
        if ref in closed and (PULL.fullmatch(ref) or ref.startswith(CANDIDATE)):
            gone.append(c)
            continue
        # The web image now uses cargo-web-build. No workflow reads its old rust-cache archive.
        if c["key"].startswith("v0-rust-web-build-"):
            gone.append(c)
            continue
        # Candidate builds often duplicate an entire set of master caches for one experiment.
        unused = now - datetime.fromisoformat(c["lastAccessedAt"])
        limit = MASTER_UNUSED if ref == MASTER else BRANCH_UNUSED
        if ref.startswith(CANDIDATE):
            limit = CANDIDATE_UNUSED
        if unused > limit:
            gone.append(c)
            continue
        match = GRADLE.match(c["key"])
        if match:
            slot = (ref, match[1])
            gradle[slot] += 1
            keep = 3 if c["key"].startswith(GRADLE_SHARED) else 2
            if gradle[slot] > keep:
                gone.append(c)
        if ref != MASTER and not ref.startswith(CANDIDATE) and not PULL.fullmatch(ref):
            continue
        f = family(c["key"])
        if f is not None:
            slot = (ref, f)
            if slot in newest:
                gone.append(c)
            newest.add(slot)
    return gone


def main():
    dry = "--dry-run" in sys.argv[1:]
    out = subprocess.check_output(["gh", "cache", "list", "--limit", "1000", "--json", "id,key,ref,sizeInBytes,createdAt,lastAccessedAt"])
    caches = json.loads(out)
    closed = closed_pr_refs(caches) | deleted_candidates(caches)
    gone = stale(caches, datetime.now(timezone.utc), closed)
    failed = 0
    for c in gone:
        print(f"{'would delete' if dry else 'deleting'} {c['key']} ({c['ref']}, {c['sizeInBytes'] / 1e6:.0f} MB)")
        if not dry:
            result = subprocess.run(["gh", "cache", "delete", str(c["id"])], check=False)
            failed += result.returncode != 0
    if failed:
        sys.exit(f"Failed to delete {failed} of {len(gone)} caches")
    print(f"{sum(c['sizeInBytes'] for c in gone) / 1e9:.2f} GB in {len(gone)} caches")


if __name__ == "__main__":
    main()
