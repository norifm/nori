#!/usr/bin/env python3
"""The crates a change can affect, as `-p` flags for cargo: those it touches and all that depend on them.
`--tests` prints them as a nextest filter instead, for a run that builds the whole workspace (the
dependencies then have the features the cached build gave them) and tests only these.

Reads the complete list of changed paths on stdin. Prints nothing for an empty list or a change
that affects the whole workspace.
"""
import json
import subprocess
import sys

CHECKS = ".github/workflows/checks.yml"
# These actions have a single consumer in Checks, or run only during releases.
SCOPED_ACTIONS = (
    ".github/actions/android-toolchain/", ".github/actions/web-toolchain/", ".github/actions/release-key/",
    ".github/actions/dist-cache/", ".github/actions/dist-cache-save/",
)
EVERYWHERE = (
    "Cargo.", "vendor/", "wit/", ".cargo/", ".config/", ".github/actions/", CHECKS,
    "tools/affected.py", "tools/ci_checks.py", "tools/ci-mtime.py", "tools/ci-target.sh", "tools/ci-sweep.py", "tools/tested.py",
)
# Read by a crate's build or tests from outside it.
READ_BY = {
    "android/core/": ("nori-android",),
    "android/app/src/main/kotlin/": ("nori-android",),
    "android/app/src/main/assets/": ("nori-settings", "nori-desktop"),
    "android/app/src/main/res/font/": ("nori-desktop",),
    "crates/covers/testdata/": ("nori-mpris",),
    "crates/player/testdata/": ("nori-decode",),
    "docs/brand/": ("nori-desktop", "nori-cli"),
    "i18n/": ("nori-desktop", "nori-cli"),
    "support/worker/src/offered.json": ("nori-core",),
}
# Its tests look at every crate.
ALWAYS = "nori-testdir"


def checkout_only(path):
    """Files used only by the repository checks. Many crates depend on the testdir library."""
    return (path in ("AGENTS.md", "crates/README.md")
            or (path.startswith("crates/testdir/tests/") and path.endswith(".rs"))
            or (path.startswith("docs/developers/") and path.endswith(".md")))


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


def affected(paths, dirs, users):
    """The crates to run, or None for all of them."""
    if not paths or any(p.startswith(EVERYWHERE) and not p.startswith(SCOPED_ACTIONS) for p in paths):
        return None
    touched, tests = set(), set()
    for path in paths:
        if checkout_only(path):
            continue
        for directory, name in dirs.items():
            if not path.startswith(directory):
                continue
            # Other crates can read fixtures and include files from tests/common (e.g. host's virtual card).
            if path.startswith(directory + "tests/") and path.endswith(".rs") and "/tests/common/" not in path:
                tests.add(name)
            else:
                touched.add(name)
        touched.update(name for prefix, names in READ_BY.items() if path.startswith(prefix) for name in names)
    pending, seen = list(touched), set(touched)
    while pending:
        for user in users[pending.pop()] - seen:
            seen.add(user)
            pending.append(user)
    return seen | tests | {ALWAYS}


if __name__ == "__main__":
    crates = affected([line.strip() for line in sys.stdin if line.strip()], *workspace())
    if crates is not None and "--tests" in sys.argv[1:]:
        print(" | ".join(f"package({c})" for c in sorted(crates)))
    elif crates is not None:
        print(" ".join(f"-p {c}" for c in sorted(crates)))
