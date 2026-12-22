#!/usr/bin/env python3
"""Run the changed crates' tests and Clippy through the shared build queue."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from affected import ALWAYS, affected, workspace
import tested
from tested import git_paths

# These name the terminal, agent session or call, or the place in the build queue. With them in the key, no
# result outlived its session.
SESSION = ("AI_AGENT", "CARGO_MAKEFLAGS", "CLAUDE", "CODEX_", "GIT_EDITOR", "ITERM_", "NEXTEST_TEST_THREADS", "OLDPWD",
           "PWD", "SHLVL", "SSH_", "T3CODE_", "TERM_", "TMUX", "XPC_", "__CF")


def build_flags(selected, users):
    if selected is not None and os.environ.get("CARGO_RESOLVER_FEATURE_UNIFICATION") == "workspace":
        return [flag for name in sorted(selected) for flag in ("-p", name)]
    # Shared changes use the workspace feature set. A client on its own can reuse its normal build.
    if selected is None or {"nori-cli", "nori-desktop"} <= selected:
        return ["--workspace"]
    flags = [flag for name in sorted(selected) for flag in ("-p", name)]
    # An integration test can require a feature normally enabled by a consumer, such as engine/core.
    isolated = [name for name in sorted(selected - {ALWAYS}) if users[name] - selected]
    if isolated:
        tree = subprocess.check_output(["cargo", "tree", "--workspace", "--depth", "0", "--prefix", "none",
                                        "--format", "{p}|{f}"], text=True)
        active = {line.split(" ", 1)[0]: line.rsplit("|", 1)[1] for line in tree.splitlines() if "|" in line}
        if any(name not in active for name in isolated):
            return ["--workspace"]
        features = [f"{name}/{f}" for name in isolated for f in active[name].split(",") if f]
        if features:
            flags.extend(["--features", ",".join(features)])
    return flags


def environment():
    return sorted((k, v) for k, v in os.environ.items() if not k.startswith(SESSION))


def run_checks(build, crates, keys, scratch, again=False):
    """Test `crates` with Clippy beside: building the tests needs Cargo's lock, but running them doesn't."""
    clippy = ["cargo", "clippy", *build, "--all-targets", "--", "-D", "warnings"]
    if not crates:
        return subprocess.run(clippy).returncode
    metadata, binaries = scratch / "metadata.json", scratch / "binaries.json"
    with metadata.open("wb") as out:
        subprocess.run(["cargo", "metadata", "--format-version=1", "--all-features", "--no-deps"], stdout=out, check=True)
    with binaries.open("wb") as out:
        built = subprocess.run(["cargo", "nextest", "list", *build, "--list-type", "binaries-only",
                                "--message-format", "json"], stdout=out)
    if built.returncode:
        return built.returncode
    with (scratch / "clippy.log").open("w+") as log:
        lint = subprocess.Popen(clippy, stdout=log, stderr=subprocess.STDOUT)
        ran = tested.run(metadata, binaries, keys(json.loads(binaries.read_text())), tested.RECORD, again=again)
        linted = lint.wait()
        log.seek(0)
        print(log.read(), end="", flush=True)
    return ran or linted


def main():
    packages, users = workspace()
    dependencies = tested.dependencies_of(users)
    base = subprocess.check_output(["git", "merge-base", "origin/master", "HEAD"], text=True).strip()
    changes = git_paths("diff", "--name-only", "--no-renames", base)
    changes += git_paths("ls-files", "--others", "--exclude-standard")
    if {"CHANGELOG.md", "Cargo.lock"} & set(changes):
        # The Flatpak's release list and offline sources, and F-Droid's notes, are made from these; a release
        # checks they match.
        subprocess.check_call([sys.executable, "tools/flatpak.py", "--sync-metainfo", "--generate-sources"],
                              stdout=subprocess.DEVNULL)
        subprocess.check_call([sys.executable, "tools/fdroid.py", "--sync-changelogs"], stdout=subprocess.DEVNULL)
        stale = git_paths("diff", "--name-only", "--", "packaging/linux", "packaging/flatpak")
        stale += git_paths("ls-files", "--modified", "--deleted", "--others", "--exclude-standard", "--",
                           "fastlane/metadata/android/en-US/changelogs")
        if stale:
            print("Regenerated from CHANGELOG.md and Cargo.lock, commit them too: " + " ".join(stale), flush=True)
    selected = affected(changes, packages, users)
    build = build_flags(selected, users)
    selected = set(packages.values()) if selected is None else selected
    cache = Path("build/changed-tests.json")
    again = os.getenv("NORI_RETEST") == "1"

    def read():
        inputs = tested.Inputs.with_tools(packages, environment())
        return inputs, {name: inputs.key(name, dependencies, inputs.sources, json.dumps(build).encode()) for name in selected}

    inputs, stamps = read()
    saved = {} if again else tested.load(cache)
    pending = {name for name in selected if saved.get(name) != stamps[name]}
    if pending != selected:
        print(f"Reused passing tests for {len(selected - pending)} crates", flush=True)

    def keys(listing):
        return tested.program_keys(listing, inputs, dependencies, pending)

    with tempfile.TemporaryDirectory(prefix="nori-check-") as scratch:
        code = run_checks(build, pending, keys, Path(scratch), again)
    if code == 0 and pending:
        # An edit made while the tests ran belongs to the next check.
        now = read()[1]
        tested.store(cache, saved | {name: stamp for name, stamp in stamps.items() if now[name] == stamp})
    return code


if __name__ == "__main__":
    sys.exit(main())
