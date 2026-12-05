#!/usr/bin/env python3
"""The crates a change can affect, as `-p` flags for cargo: those it touches and all that depend on them.
`--touched` leaves the dependents out. `--tests` prints the crates as a nextest filter instead, for a run
that builds the whole workspace (the dependencies then have the features the cached build gave them) and
tests only these.

Reads changed paths on stdin. Prints nothing when the whole workspace needs running: no paths, a list
cut short, or a change every crate sees.
"""
import json
import subprocess
import sys

# GitHub's compare lists this many files at most.
LISTED = 300
# Seen by every crate.
EVERYWHERE = ("Cargo.", "vendor/", "wit/", ".cargo/", ".config/")
# Read by one crate's build or tests from outside it.
READ_BY = {
    "android/core/": "nori-android",
    "android/app/src/main/kotlin/": "nori-android",
    "android/app/src/main/assets/": "nori-settings",
    "android/app/src/main/res/font/": "nori-desktop",
    "docs/brand/": "nori-desktop",
}
# Its tests look at every crate.
ALWAYS = "nori-testdir"


def workspace():
    """Each member's directory, and who depends on whom: `{name: those depending on it}`."""
    meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version=1", "--no-deps"]))
    root = meta["workspace_root"].rstrip("/") + "/"
    dirs = {p["manifest_path"].removeprefix(root).removesuffix("Cargo.toml"): p["name"] for p in meta["packages"]}
    names = set(dirs.values())
    users = {n: set() for n in names}
    for p in meta["packages"]:
        for d in p["dependencies"]:
            if d["name"] in names:
                users[d["name"]].add(p["name"])
    return dirs, users


def changed_crates(paths, dirs):
    """The crates holding or reading a changed path, or None for all of them."""
    if not paths or len(paths) >= LISTED or any(p.startswith(EVERYWHERE) for p in paths):
        return None
    reads = {**dirs, **READ_BY}
    return {name for path in paths for prefix, name in reads.items() if path.startswith(prefix)}


def touched(paths, dirs):
    """The crates the change is in, or None for all of them."""
    crates = changed_crates(paths, dirs)
    return None if crates is None else crates | {ALWAYS}


def affected(paths, dirs, users):
    """The crates the change is in and all that depend on them, or None for all of them."""
    seen = changed_crates(paths, dirs)
    if seen is None:
        return None
    pending = list(seen)
    while pending:
        for user in users[pending.pop()] - seen:
            seen.add(user)
            pending.append(user)
    return seen | {ALWAYS}


if __name__ == "__main__":
    paths = [line.strip() for line in sys.stdin if line.strip()]
    dirs, users = workspace()
    crates = touched(paths, dirs) if "--touched" in sys.argv[1:] else affected(paths, dirs, users)
    if crates is not None and "--tests" in sys.argv[1:]:
        print(" | ".join(f"package({c})" for c in sorted(crates)))
    elif crates is not None:
        print(" ".join(f"-p {c}" for c in sorted(crates)))
