#!/usr/bin/env python3
"""Reclaim superseded Actions caches per ref and all merge caches of closed PRs.

  tools/ci-caches.py [--dry-run]     needs gh with actions:write and pull-requests:read
"""
import json
import re
import subprocess
import sys
from datetime import datetime, timedelta, timezone

MASTER = "refs/heads/master"
PULL = re.compile(r"refs/pull/([1-9][0-9]*)/merge")
# Caches their own actions look after.
OWN = ("gradle-", "node-cache-")
BRANCH_UNUSED = timedelta(days=1)
MASTER_UNUSED = timedelta(days=7)


def family(key):
    """What a cache replaces: the key without its hashes. rust-cache ends a key with the Rust
    environment and lockfile hashes. cargo-cache ends with the Rust version hash and commit.
    Fixtures include the producer version and the hash of the inputs."""
    parts = key.split("-")
    if key.startswith(("v0-rust-", "cargo-", "rust-fixtures-", "plugin-fixture-")):
        return "-".join(parts[:-2])
    if key.startswith(("apt-", "ipod-", "dev-music-", "registry-", "nix-", "nextest-")):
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


def stale(caches, now, closed=frozenset()):
    """The caches to delete."""
    newest = set()
    gone = []
    for c in sorted(caches, key=lambda c: c["createdAt"], reverse=True):
        ref = c["ref"]
        if ref in closed and PULL.fullmatch(ref):
            gone.append(c)
            continue
        if c["key"].startswith(OWN):
            continue
        unused = now - datetime.fromisoformat(c["lastAccessedAt"])
        if unused > (MASTER_UNUSED if ref == MASTER else BRANCH_UNUSED):
            gone.append(c)
            continue
        if ref != MASTER and not ref.startswith("refs/heads/candidate/") and not PULL.fullmatch(ref):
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
    gone = stale(caches, datetime.now(timezone.utc), closed_pr_refs(caches))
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
