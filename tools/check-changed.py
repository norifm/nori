#!/usr/bin/env python3
"""Run the changed crates' tests and Clippy through the shared build queue."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile

from affected import ALWAYS, affected, checkout_only, workspace

# These name the terminal, agent session or call. With them in the key, no result outlived its session.
SESSION = ("AI_AGENT", "CLAUDE", "CODEX_", "GIT_EDITOR", "ITERM_", "OLDPWD", "SHLVL", "SSH_", "T3CODE_",
           "TERM_", "TMUX", "XPC_", "__CF")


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


def git_paths(*args):
    return [os.fsdecode(p) for p in subprocess.check_output(["git", *args, "-z"]).split(b"\0") if p]


def add_file(digest, path):
    digest.update(os.fsencode(path) + b"\0")
    path = Path(path)
    try:
        mode = path.lstat().st_mode
        if stat.S_ISLNK(mode):
            digest.update(os.fsencode(os.readlink(path)) + b"\0")
        if path.is_file():
            digest.update(mode.to_bytes(4, "little"))
            digest.update(hashlib.sha256(path.read_bytes()).digest())
    except FileNotFoundError:
        pass


def fingerprints(packages, build):
    # Read the checkout while the tools start. Hash their replies in a fixed order.
    commands = (["rustc", "-vV"], ["cargo", "-vV"], ["cargo", "nextest", "--version"],
                ["rustup", "target", "list", "--installed"], ["ffmpeg", "-version"])
    with ThreadPoolExecutor(max_workers=4) as pool:
        versions = [pool.submit(subprocess.check_output, cmd, stderr=subprocess.DEVNULL)
                    for cmd in commands if shutil.which(cmd[0])]
        shared, tree, crate_files = file_fingerprints(packages, build)
    for version in versions:
        shared.update(version.result() + b"\0")
    return shared, tree, crate_files


def file_fingerprints(packages, build):
    # Every manifest can affect feature unification, including in an unrelated crate.
    shared = hashlib.sha256()
    tree = hashlib.sha256()
    crate_files = {name: hashlib.sha256() for name in packages.values()}
    for path in sorted(set(git_paths("ls-files", "--cached", "--others", "--exclude-standard"))):
        if checkout_only(path):
            add_file(tree, path)
            continue
        crate = next((name for directory, name in packages.items() if path.startswith(directory)), None)
        digest = crate_files[crate] if crate and Path(path).name != "Cargo.toml" else shared
        add_file(digest, path)
    for name, digest in sorted(crate_files.items()):
        tree.update(name.encode() + b"\0" + digest.digest())

    cargo_home = Path(os.getenv("CARGO_HOME", Path.home() / ".cargo"))
    for cargo_dir in dict.fromkeys([*(p / ".cargo" for p in Path.cwd().parents), cargo_home]):
        for name in ("config", "config.toml"):
            add_file(shared, cargo_dir / name)
    environment = sorted((k, v) for k, v in os.environ.items() if not k.startswith(SESSION))
    shared.update(json.dumps([build, environment]).encode())
    return shared, tree, crate_files


def test_keys(shared, tree, crate_files, dependencies, selected):
    keys = {}
    for name in sorted(selected):
        digest = shared.copy()
        if name == ALWAYS:
            digest.update(tree.digest())
        else:
            unseen, seen = {name}, set()
            while unseen:
                dep = unseen.pop()
                seen.add(dep)
                unseen.update(dependencies[dep] - seen)
            for dep in sorted(seen):
                digest.update(dep.encode() + b"\0" + crate_files[dep].digest())
        keys[name] = digest.hexdigest()
    return keys


def run_checks(build, tests, scratch):
    """Clippy runs beside the tests: building them needs Cargo's lock, but running them doesn't."""
    clippy = ["cargo", "clippy", *build, "--all-targets", "--", "-D", "warnings"]
    if tests is None:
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
        tested = subprocess.run(["cargo", "nextest", "run", "--cargo-metadata", metadata, "--binaries-metadata", binaries,
                                 "--no-tests=pass", *tests])
        linted = lint.wait()
        log.seek(0)
        print(log.read(), end="", flush=True)
    return tested.returncode or linted


def main():
    packages, users = workspace()
    dependencies = {name: set() for name in users}
    for dep, dependents in users.items():
        for name in dependents:
            dependencies[name].add(dep)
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

    def keys():
        return test_keys(*fingerprints(packages, build), dependencies, selected)

    stamps, saved = {}, {}
    if os.getenv("NORI_RETEST") != "1":
        try:
            stamps = keys()
        except (OSError, subprocess.SubprocessError) as error:
            print(f"Test cache unavailable: {error}", file=sys.stderr, flush=True)
        try:
            previous = json.loads(cache.read_text())
            if isinstance(previous, dict):
                saved = previous
        except (OSError, ValueError):
            pass
    pending = selected - {name for name, key in stamps.items() if saved.get(name) == key}
    if pending != selected:
        print(f"Reused passing tests for {len(selected - pending)} crates", flush=True)
    tests = None
    if pending:
        tests = [] if pending == set(packages.values()) else ["-E", " | ".join(f"package({name})" for name in sorted(pending))]
    with tempfile.TemporaryDirectory(prefix="nori-check-") as scratch:
        code = run_checks(build, tests, Path(scratch))
    if code == 0 and pending and stamps:
        try:
            current = keys()
            saved.update({name: stamps[name] for name in pending if stamps[name] == current[name]})
            cache.parent.mkdir(parents=True, exist_ok=True)
            tmp = cache.with_suffix(".tmp")
            tmp.write_text(json.dumps(saved) + "\n")
            tmp.replace(cache)
        except (OSError, subprocess.SubprocessError) as error:
            print(f"Test cache unavailable: {error}", file=sys.stderr, flush=True)
    return code


if __name__ == "__main__":
    sys.exit(main())
